#![deny(unsafe_op_in_unsafe_fn)]

use super::{bgra_buffer_layout, composition_texture_upload::upload_bgra};
use windows::{
    core::Interface,
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    Win32::System::WinRT::Composition::ICompositionDrawingSurfaceInterop,
    UI::Composition::{
        CompositionDrawingSurface, CompositionGraphicsDevice, CompositionStretch,
        CompositionSurfaceBrush, Compositor, SpriteVisual,
    },
};
use windows_numerics::{Vector2, Vector3};

/// A small pixel asset presented as its own Composition sprite. The supplied
/// pixels are uploaded once to a drawing surface; subsequent positioning and
/// visibility changes stay entirely in the Composition visual tree.
pub(super) struct CompositionImage {
    _surface: CompositionDrawingSurface,
    _brush: CompositionSurfaceBrush,
    visual: SpriteVisual,
    visible: bool,
}

impl CompositionImage {
    /// # Safety
    /// Must run on the UI STA that owns `compositor` and `graphics_device`.
    pub(super) unsafe fn new(
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        pixels: &[u8],
        width: u32,
        height: u32,
        logical_width: f32,
        logical_height: f32,
    ) -> windows::core::Result<Self> {
        let (_, expected_len) = bgra_buffer_layout(width, height).ok_or_else(|| {
            windows::core::Error::new(
                windows::core::HRESULT(0x80070057_u32 as i32),
                "Composition image dimensions are invalid",
            )
        })?;
        if pixels.len() != expected_len {
            return Err(windows::core::Error::new(
                windows::core::HRESULT(0x80070057_u32 as i32),
                "Composition image pixel length does not match its dimensions",
            ));
        }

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
        brush.SetBitmapInterpolationMode(
            windows::UI::Composition::CompositionBitmapInterpolationMode::Linear,
        )?;

        // SAFETY: The surface and pixels are live on the creating STA, and
        // `upload_bgra` pairs its BeginDraw/EndDraw and validates the texture.
        unsafe { upload_bgra(&interop, pixels, width, height, "Image.Upload")? };

        let visual = compositor.CreateSpriteVisual()?;
        visual.SetSize(Vector2 {
            X: logical_width,
            Y: logical_height,
        })?;
        visual.SetBrush(&brush)?;
        visual.SetOpacity(0.0)?;
        Ok(Self {
            _surface: surface,
            _brush: brush,
            visual,
            visible: false,
        })
    }

    pub(super) fn visual(&self) -> &SpriteVisual {
        &self.visual
    }

    pub(super) fn set_position(&self, x: f32, y: f32) -> windows::core::Result<()> {
        self.visual.SetOffset(Vector3 { X: x, Y: y, Z: 0.0 })
    }

    pub(super) fn set_visible(&mut self, visible: bool) -> windows::core::Result<()> {
        if self.visible == visible {
            return Ok(());
        }
        self.visual.SetOpacity(if visible { 1.0 } else { 0.0 })?;
        self.visible = visible;
        Ok(())
    }
}
