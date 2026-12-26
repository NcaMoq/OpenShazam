#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(test)]
use super::bgra_buffer_layout;
use super::{composition_scale_for_dpi, overlay_surface_error};
#[cfg(test)]
use windows::Win32::Graphics::Direct2D::{Common::D2D_RECT_U, ID2D1Bitmap1};
use windows::{
    core::Interface,
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    Win32::{
        Foundation::{POINT, SIZE},
        Graphics::Direct2D::ID2D1DeviceContext,
        System::WinRT::Composition::ICompositionDrawingSurfaceInterop,
    },
    UI::Composition::{
        CompositionBitmapInterpolationMode, CompositionBorderMode, CompositionDrawingSurface,
        CompositionGraphicsDevice, CompositionStretch, CompositionSurfaceBrush, Compositor,
        SpriteVisual,
    },
};
use windows_numerics::{Vector2, Vector3};

/// Owns the full analysis-window image as a Composition surface. Direct2D is
/// retained only as the rasterizer that writes the existing pixel-identical
/// frame into this surface; the window itself is never painted by D2D/GDI.
pub(super) struct CompositionFrame {
    _surface: CompositionDrawingSurface,
    interop: ICompositionDrawingSurfaceInterop,
    _brush: CompositionSurfaceBrush,
    pub(super) visual: SpriteVisual,
    width: u32,
    height: u32,
    dpi: u32,
    #[cfg(test)]
    pixels: Vec<u8>,
}

pub(super) struct CompositionFrameDrawing {
    interop: ICompositionDrawingSurfaceInterop,
    context: ID2D1DeviceContext,
    offset: POINT,
    ended: bool,
}

impl CompositionFrameDrawing {
    pub(super) fn context(&self) -> &ID2D1DeviceContext {
        &self.context
    }

    pub(super) fn offset(&self) -> POINT {
        self.offset
    }

    /// Finish the active Composition surface draw. Dropping without calling
    /// this method still pairs BeginDraw/EndDraw to keep the compositor usable.
    pub(super) unsafe fn end(mut self) -> windows::core::Result<()> {
        self.ended = true;
        // SAFETY: This session owns the successful BeginDraw call and ends it
        // exactly once on the surface's creating UI STA.
        unsafe { self.interop.EndDraw() }
            .map_err(|error| overlay_surface_error("Frame.EndDraw", error))
    }
}

impl Drop for CompositionFrameDrawing {
    fn drop(&mut self) {
        if !self.ended {
            // SAFETY: This guard is owned by the renderer on the creating UI
            // thread and pairs the successful BeginDraw call exactly once.
            let _ = unsafe { self.interop.EndDraw() };
            self.ended = true;
        }
    }
}

impl CompositionFrame {
    pub(super) fn new(
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        width: u32,
        height: u32,
        dpi: u32,
    ) -> windows::core::Result<Self> {
        let width = width.max(1);
        let height = height.max(1);
        let surface = graphics_device.CreateDrawingSurface(
            windows::Foundation::Size {
                Width: width as f32,
                Height: height as f32,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        let brush = compositor.CreateSurfaceBrushWithSurface(&surface)?;
        brush.SetStretch(CompositionStretch::Fill)?;
        brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
        let visual = compositor.CreateSpriteVisual()?;
        let dpi = dpi.max(96);
        let scale = composition_scale_for_dpi(dpi);
        visual.SetSize(Vector2 {
            X: width as f32 / scale,
            Y: height as f32 / scale,
        })?;
        visual.SetBorderMode(CompositionBorderMode::Soft)?;
        visual.SetBrush(&brush)?;

        Ok(Self {
            _surface: surface,
            interop,
            _brush: brush,
            visual,
            width,
            height,
            dpi,
            #[cfg(test)]
            pixels: Vec::new(),
        })
    }

    pub(super) fn set_root_offset(&self, root_offset: Vector3) -> windows::core::Result<()> {
        // Counter the parent's pixel-snap translation so the pre-rasterized
        // frame remains aligned with the HWND's physical pixel origin.
        self.visual.SetOffset(Vector3 {
            X: -root_offset.X,
            Y: -root_offset.Y,
            Z: 0.0,
        })
    }

    /// Begin drawing directly into the Composition surface. The returned
    /// Direct2D context is an interop context owned by Composition and must not
    /// outlive the matching EndDraw.
    pub(super) unsafe fn begin_draw(&self) -> windows::core::Result<CompositionFrameDrawing> {
        let mut offset = POINT::default();
        // SAFETY: This surface is owned by the current Composition STA and the
        // offset output remains writable for the synchronous interop call.
        let context = unsafe {
            self.interop
                .BeginDraw::<ID2D1DeviceContext>(None, &mut offset)
        }
        .map_err(|error| overlay_surface_error("Frame.BeginDraw", error))?;
        Ok(CompositionFrameDrawing {
            interop: self.interop.clone(),
            context,
            offset,
            ended: false,
        })
    }

    pub(super) unsafe fn resize(
        &mut self,
        width: u32,
        height: u32,
        dpi: u32,
    ) -> windows::core::Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        let dpi = dpi.max(96);
        if self.width == width && self.height == height && self.dpi == dpi {
            return Ok(());
        }
        let dimensions_changed = self.width != width || self.height != height;
        // SAFETY: The surface is owned by this frame and resized only on the
        // Composition STA that created it.
        if dimensions_changed {
            // SAFETY: The surface is owned by this frame and resized only on
            // the Composition STA that created it.
            unsafe {
                self.interop.Resize(SIZE {
                    cx: width as i32,
                    cy: height as i32,
                })
            }
            .map_err(|error| overlay_surface_error("Frame.Resize", error))?;
        }
        self.width = width;
        self.height = height;
        self.dpi = dpi;
        let scale = composition_scale_for_dpi(dpi);
        self.visual.SetSize(Vector2 {
            X: width as f32 / scale,
            Y: height as f32 / scale,
        })?;
        #[cfg(test)]
        if dimensions_changed {
            self.pixels.clear();
        }
        Ok(())
    }

    /// Upload a complete premultiplied BGRA frame. Identical frames are not
    /// copied again, so Composition keeps its previous GPU surface untouched
    /// during UI-thread invalidations that do not change visible pixels.
    #[cfg(test)]
    pub(super) unsafe fn update(
        &mut self,
        source: &[u8],
        width: u32,
        height: u32,
    ) -> windows::core::Result<bool> {
        if self.width != width || self.height != height {
            // SAFETY: `resize` preserves the same STA ownership requirement.
            unsafe { self.resize(width, height, self.dpi)? };
        }
        let (stride, expected_len) = bgra_buffer_layout(width, height).ok_or_else(|| {
            overlay_surface_error(
                "Frame.Update",
                windows::core::Error::new(
                    windows::core::HRESULT(0x80070057u32 as i32),
                    "Composition frame dimensions are invalid",
                ),
            )
        })?;
        if source.len() != expected_len {
            return Err(overlay_surface_error(
                "Frame.Update",
                windows::core::Error::new(
                    windows::core::HRESULT(0x80070057u32 as i32),
                    "Composition frame byte length does not match its dimensions",
                ),
            ));
        }
        if self.pixels == source {
            return Ok(false);
        }
        self.pixels
            .try_reserve_exact(expected_len.saturating_sub(self.pixels.len()))
            .map_err(|_| {
                overlay_surface_error(
                    "Frame.Update",
                    windows::core::Error::new(
                        windows::core::HRESULT(0x8007000eu32 as i32),
                        "Unable to allocate the Composition frame comparison buffer",
                    ),
                )
            })?;
        let mut offset = POINT::default();
        // SAFETY: This surface belongs to the current UI STA, and `offset` is
        // writable through the synchronous BeginDraw call.
        let context = unsafe {
            self.interop
                .BeginDraw::<ID2D1DeviceContext>(None, &mut offset)
        }
        .map_err(|error| overlay_surface_error("Frame.BeginDraw", error))?;
        let draw_result = (|| -> windows::core::Result<()> {
            let target: ID2D1Bitmap1 = unsafe { context.GetTarget()?.cast()? };
            let target_size = unsafe { target.GetPixelSize() };
            let left = u32::try_from(offset.x).map_err(|_| {
                overlay_surface_error(
                    "Frame.BeginDrawOffset",
                    windows::core::Error::new(
                        windows::core::HRESULT(0x80070057u32 as i32),
                        "Composition frame target returned a negative horizontal offset",
                    ),
                )
            })?;
            let top = u32::try_from(offset.y).map_err(|_| {
                overlay_surface_error(
                    "Frame.BeginDrawOffset",
                    windows::core::Error::new(
                        windows::core::HRESULT(0x80070057u32 as i32),
                        "Composition frame target returned a negative vertical offset",
                    ),
                )
            })?;
            let right = left.checked_add(width).ok_or_else(|| {
                overlay_surface_error(
                    "Frame.TargetSize",
                    windows::core::Error::new(
                        windows::core::HRESULT(0x80070057u32 as i32),
                        "Composition frame target horizontal bounds overflow",
                    ),
                )
            })?;
            let bottom = top.checked_add(height).ok_or_else(|| {
                overlay_surface_error(
                    "Frame.TargetSize",
                    windows::core::Error::new(
                        windows::core::HRESULT(0x80070057u32 as i32),
                        "Composition frame target vertical bounds overflow",
                    ),
                )
            })?;
            if right > target_size.width || bottom > target_size.height {
                return Err(overlay_surface_error(
                    "Frame.TargetSize",
                    windows::core::Error::new(
                        windows::core::HRESULT(0x80070057u32 as i32),
                        format!(
                            "Composition frame pixels at ({left}, {top}) exceed target dimensions {}x{}",
                            target_size.width, target_size.height
                        ),
                    ),
                ));
            }
            let destination = D2D_RECT_U {
                left,
                top,
                right,
                bottom,
            };
            // The active Composition target is already the destination surface.
            // Copy validated premultiplied BGRA directly into it, avoiding an
            // intermediate D2D bitmap and a second resampling pass.
            unsafe { target.CopyFromMemory(Some(&destination), source.as_ptr().cast(), stride) }
                .map_err(|error| overlay_surface_error("Frame.CopyFromMemory", error))?;
            Ok(())
        })();
        // SAFETY: EndDraw must pair every successful BeginDraw, including a
        // failed bitmap upload/draw operation.
        let end_result = unsafe { self.interop.EndDraw() };
        draw_result?;
        end_result.map_err(|error| overlay_surface_error("Frame.EndDraw", error))?;
        self.pixels.clear();
        self.pixels.extend_from_slice(source);
        Ok(true)
    }
}
