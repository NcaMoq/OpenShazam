#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(test)]
use super::overlay_surface_error;
use super::{
    bgra_buffer_layout, composition_history_viewport_offset,
    composition_texture_upload::upload_bgra, history_scroll_easing, history_scroll_offset_at,
    remaining_cubic_easing, HistoryScrollAnimation, CONTENT_WIDTH, HISTORY_HEIGHT,
    HISTORY_SCROLL_TRANSITION,
};
use std::time::Instant;
use windows::{
    core::{Error, Interface, HSTRING},
    Foundation::TimeSpan,
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    Win32::{
        Graphics::Direct2D::Common::D2D_SIZE_U,
        System::WinRT::Composition::ICompositionDrawingSurfaceInterop,
    },
    UI::Composition::{
        CompositionBitmapInterpolationMode, CompositionBorderMode, CompositionDrawingSurface,
        CompositionGraphicsDevice, CompositionStretch, CompositionSurfaceBrush, Compositor,
        ContainerVisual, SpriteVisual,
    },
};
use windows_numerics::{Vector2, Vector3};

/// A bounded history viewport snapshot is hosted on a Composition drawing
/// surface. The surface remains the visible list at rest and during wheel
/// scrolling; Composition moves the needed span at display refresh rate.
/// This avoids missing tiles and per-row alignment drift from virtual surfaces.
pub(super) struct CompositionHistoryScrollOverlay {
    viewport: ContainerVisual,
    group: ContainerVisual,
    sprite: SpriteVisual,
    surface: Option<CompositionDrawingSurface>,
    interop: Option<ICompositionDrawingSurfaceInterop>,
    brush: Option<CompositionSurfaceBrush>,
    surface_size: Option<D2D_SIZE_U>,
    last_pixels: Vec<u8>,
    active_started_at: Option<Instant>,
    visible: bool,
}

impl CompositionHistoryScrollOverlay {
    pub(super) fn new(
        compositor: &Compositor,
        dpi: u32,
        body_top: f32,
    ) -> windows::core::Result<Self> {
        let viewport = compositor.CreateContainerVisual()?;
        viewport.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: HISTORY_HEIGHT as f32,
        })?;
        viewport.SetBorderMode(CompositionBorderMode::Soft)?;
        let clip = compositor.CreateInsetClipWithInsets(0.0, 0.0, 0.0, 0.0)?;
        viewport.SetClip(&clip)?;
        viewport.SetOffset(composition_history_viewport_offset(dpi, body_top))?;
        viewport.SetOpacity(0.0)?;

        let group = compositor.CreateContainerVisual()?;
        group.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: 1.0,
        })?;
        group.SetBorderMode(CompositionBorderMode::Soft)?;
        group.SetOpacity(1.0)?;
        let sprite = compositor.CreateSpriteVisual()?;
        sprite.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: 1.0,
        })?;
        sprite.SetBorderMode(CompositionBorderMode::Soft)?;
        group.Children()?.InsertAtTop(&sprite)?;
        viewport.Children()?.InsertAtTop(&group)?;

        Ok(Self {
            viewport,
            group,
            sprite,
            surface: None,
            interop: None,
            brush: None,
            surface_size: None,
            last_pixels: Vec::new(),
            active_started_at: None,
            visible: false,
        })
    }

    pub(super) fn viewport(&self) -> &ContainerVisual {
        &self.viewport
    }

    pub(super) fn active(&self) -> bool {
        self.visible
    }

    pub(super) fn matches(&self, started_at: Instant) -> bool {
        self.active() && self.active_started_at == Some(started_at)
    }

    pub(super) fn set_viewport(&self, dpi: u32, body_top: f32) -> windows::core::Result<()> {
        self.viewport
            .SetOffset(composition_history_viewport_offset(dpi, body_top))
    }

    #[allow(clippy::too_many_arguments)]
    /// # Safety
    /// Must be called on the UI STA that owns `compositor` and
    /// `graphics_device`; `pixels` must remain readable for the duration of
    /// the synchronous copy into the Composition surface.
    pub(super) unsafe fn upload_and_start(
        &mut self,
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        pixels: &[u8],
        size: D2D_SIZE_U,
        content_height: f32,
        origin_offset: f32,
        animation: HistoryScrollAnimation,
        now: Instant,
    ) -> windows::core::Result<()> {
        unsafe { self.upload_snapshot(compositor, graphics_device, pixels, size, true)? };

        self.group.StopAnimation(&HSTRING::from("Offset.Y"))?;
        self.group.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: content_height,
        })?;
        self.sprite.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: content_height,
        })?;
        let current_offset = history_scroll_offset_at(animation, now).0;
        let initial_y = origin_offset - current_offset;
        let target_y = origin_offset - animation.to_offset;
        self.group.SetOffset(Vector3 {
            X: 0.0,
            Y: initial_y,
            Z: 0.0,
        })?;
        self.group.SetOpacity(1.0)?;
        self.viewport.SetOpacity(1.0)?;
        self.visible = true;

        let elapsed = now.saturating_duration_since(animation.started_at);
        let progress =
            (elapsed.as_secs_f64() / HISTORY_SCROLL_TRANSITION.as_secs_f64()).clamp(0.0, 1.0);
        if progress >= 1.0 {
            self.group.SetOffset(Vector3 {
                X: 0.0,
                Y: target_y,
                Z: 0.0,
            })?;
        } else {
            let curve = history_scroll_easing();
            let remaining_easing = remaining_cubic_easing(progress, curve).unwrap_or(curve);
            let easing = compositor.CreateCubicBezierEasingFunction(
                Vector2 {
                    X: remaining_easing.x1 as f32,
                    Y: remaining_easing.y1 as f32,
                },
                Vector2 {
                    X: remaining_easing.x2 as f32,
                    Y: remaining_easing.y2 as f32,
                },
            )?;
            let remaining = HISTORY_SCROLL_TRANSITION.saturating_sub(elapsed);
            let keyframe = compositor.CreateScalarKeyFrameAnimation()?;
            keyframe.SetDuration(TimeSpan {
                Duration: (remaining.as_nanos() / 100).min(i64::MAX as u128) as i64,
            })?;
            keyframe.InsertKeyFrameWithEasingFunction(1.0, target_y, &easing)?;
            self.group
                .StartAnimation(&HSTRING::from("Offset.Y"), &keyframe)?;
        }
        self.active_started_at = Some(animation.started_at);
        self.visible = true;
        Ok(())
    }

    /// Upload a viewport snapshot through the same path used for scroll frames.
    ///
    /// # Safety
    /// Must be called on the UI STA that owns `compositor` and
    /// `graphics_device`; `pixels` must remain readable through the upload.
    #[cfg(test)]
    pub(super) unsafe fn upload_static_snapshot(
        &mut self,
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        pixels: &[u8],
        size: D2D_SIZE_U,
        body_top: f32,
        dpi: u32,
    ) -> windows::core::Result<()> {
        unsafe { self.upload_snapshot(compositor, graphics_device, pixels, size, false)? };
        self.set_viewport(dpi, body_top)?;
        self.group
            .StopAnimation(&HSTRING::from("Offset.Y"))
            .map_err(|error| overlay_surface_error("HistoryScroll.StopStaticAnimation", error))?;
        self.group.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: HISTORY_HEIGHT as f32,
        })?;
        self.sprite.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: HISTORY_HEIGHT as f32,
        })?;
        self.group.SetOffset(Vector3::default())?;
        self.group.SetOpacity(1.0)?;
        self.viewport.SetOpacity(1.0)?;
        self.active_started_at = None;
        self.visible = true;
        Ok(())
    }

    /// # Safety
    /// The caller must use the Composition STA that owns this surface.
    unsafe fn upload_snapshot(
        &mut self,
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        pixels: &[u8],
        size: D2D_SIZE_U,
        force_upload: bool,
    ) -> windows::core::Result<()> {
        let (_, expected) = bgra_buffer_layout(size.width, size.height).ok_or_else(|| {
            Error::new(
                windows::core::HRESULT(0x8007_0057u32 as i32),
                "The history snapshot dimensions are invalid or too large",
            )
        })?;
        if pixels.len() != expected {
            return Err(Error::new(
                windows::core::HRESULT(0x80070057_u32 as i32),
                "The history snapshot has an unexpected pixel buffer size",
            ));
        }
        let surface_matches = self
            .surface_size
            .is_some_and(|existing| existing.width == size.width && existing.height == size.height);
        let (surface, interop, brush) = if surface_matches {
            (
                self.surface
                    .as_ref()
                    .expect("surface size tracks its surface")
                    .clone(),
                self.interop
                    .as_ref()
                    .expect("surface size tracks its interop")
                    .clone(),
                self.brush
                    .as_ref()
                    .expect("surface size tracks its brush")
                    .clone(),
            )
        } else {
            let surface = graphics_device.CreateDrawingSurface(
                windows::Foundation::Size {
                    Width: size.width as f32,
                    Height: size.height as f32,
                },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            )?;
            let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
            let brush = compositor.CreateSurfaceBrushWithSurface(&surface)?;
            brush.SetStretch(CompositionStretch::Fill)?;
            brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
            (surface, interop, brush)
        };
        let content_changed = force_upload || self.last_pixels != pixels || !surface_matches;
        if content_changed {
            // SAFETY: `pixels` is a complete checked BGRA image. The shared
            // uploader writes it without resampling and handles surface offsets.
            unsafe {
                upload_bgra(
                    &interop,
                    pixels,
                    size.width,
                    size.height,
                    "HistoryScrollSnapshot.Upload",
                )?;
            }
            self.last_pixels.clear();
            self.last_pixels.extend_from_slice(pixels);
        }
        self.sprite.SetBrush(&brush)?;
        self.surface = Some(surface);
        self.interop = Some(interop);
        self.brush = Some(brush);
        self.surface_size = Some(size);
        Ok(())
    }

    pub(super) fn hide(&mut self) -> windows::core::Result<()> {
        self.group.StopAnimation(&HSTRING::from("Offset.Y"))?;
        self.viewport.SetOpacity(0.0)?;
        self.visible = false;
        self.active_started_at = None;
        Ok(())
    }
}
