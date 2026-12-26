#![deny(unsafe_op_in_unsafe_fn)]

use super::{
    composition_button_pixel_snap_offset, composition_color, composition_scale_for_dpi,
    create_text_format_with_locale, d2d_color, directwrite_locale, history_title_color,
    popup_base_color, timeout_copy, ui_language, CompositionBorderMode, CompositionColorBrush,
    CompositionSpriteShape, CompositionSurfaceBrush, Compositor, ContainerVisual, IDWriteFactory,
    IDWriteTextFormat, ShapeVisual, SpriteVisual, Theme, UiLanguage, Vector2, CONTENT_WIDTH,
};
use windows::{
    core::Interface,
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    Win32::{
        Foundation::{POINT, SIZE},
        Graphics::{
            Direct2D::{
                ID2D1DeviceContext, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
            },
            DirectWrite::{
                DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            },
        },
        System::WinRT::Composition::ICompositionDrawingSurfaceInterop,
    },
    UI::{
        Color,
        Composition::{
            CompositionBitmapInterpolationMode, CompositionDrawingSurface,
            CompositionGraphicsDevice, CompositionRoundedRectangleGeometry, CompositionStretch,
        },
    },
};
use windows_numerics::{Matrix3x2, Vector2 as NumericsVector2, Vector3 as NumericsVector3};

const FEEDBACK_SURFACE_HEIGHT: f32 = 180.0;

pub(super) enum FeedbackState<'a> {
    Hidden,
    Error(&'a str),
    Timeout,
}

struct FeedbackTextSurface {
    _surface: CompositionDrawingSurface,
    interop: ICompositionDrawingSurfaceInterop,
    _brush: CompositionSurfaceBrush,
    visual: SpriteVisual,
    dpi: u32,
    language: UiLanguage,
    theme: Theme,
    message: Option<String>,
    formats: FeedbackTextFormats,
}

struct FeedbackTextFormats {
    body: IDWriteTextFormat,
    button: IDWriteTextFormat,
}

impl FeedbackTextFormats {
    fn new(
        factory: &IDWriteFactory,
        dpi: u32,
        language: UiLanguage,
    ) -> windows::core::Result<Self> {
        let scale = composition_scale_for_dpi(dpi.max(96));
        let locale = directwrite_locale(language);
        Ok(Self {
            body: create_text_format_with_locale(
                factory,
                12.0 * scale,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                locale,
            )?,
            button: create_text_format_with_locale(
                factory,
                13.0 * scale,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                locale,
            )?,
        })
    }
}

impl FeedbackTextSurface {
    /// # Safety
    /// `compositor`, `graphics_device`, and `write_factory` must belong to the
    /// current UI STA and remain usable for the lifetime of the surface.
    unsafe fn new(
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        write_factory: &IDWriteFactory,
        dpi: u32,
        language: UiLanguage,
        theme: Theme,
    ) -> windows::core::Result<Self> {
        let dpi = dpi.max(96);
        let size = feedback_surface_size(dpi)?;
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
        let visual = compositor.CreateSpriteVisual()?;
        visual.SetSize(NumericsVector2 {
            X: CONTENT_WIDTH as f32,
            Y: FEEDBACK_SURFACE_HEIGHT,
        })?;
        visual.SetBrush(&brush)?;
        visual.SetOpacity(1.0)?;
        Ok(Self {
            _surface: surface,
            interop,
            _brush: brush,
            visual,
            dpi,
            language,
            theme,
            message: None,
            formats: FeedbackTextFormats::new(write_factory, dpi, language)?,
        })
    }

    unsafe fn update(
        &mut self,
        write_factory: &IDWriteFactory,
        message: Option<&str>,
        theme: Theme,
        language: UiLanguage,
        dpi: u32,
    ) -> windows::core::Result<()> {
        let dpi = dpi.max(96);
        let message_changed = self.message.as_deref() != message;
        let dpi_changed = self.dpi != dpi;
        let language_changed = self.language != language;
        let theme_changed = self.theme != theme;
        if !message_changed && !dpi_changed && !language_changed && !theme_changed {
            return Ok(());
        }
        if dpi_changed {
            let size = feedback_surface_size(dpi)?;
            // SAFETY: This object owns the surface and all calls stay on its
            // creating UI STA.
            unsafe {
                self.interop.Resize(SIZE {
                    cx: size.width as i32,
                    cy: size.height as i32,
                })?;
            }
            self.dpi = dpi;
        }
        if dpi_changed || language_changed {
            self.formats = FeedbackTextFormats::new(write_factory, dpi, language)?;
            self.language = language;
        }
        self.theme = theme;

        let mut offset = POINT::default();
        // SAFETY: The surface is owned by this object and all drawing happens
        // on its creating UI STA.
        let context = unsafe {
            self.interop
                .BeginDraw::<ID2D1DeviceContext>(None, &mut offset)
        }?;
        let draw_result = (|| -> windows::core::Result<()> {
            let scale = composition_scale_for_dpi(dpi);
            let title_color = history_title_color(theme);
            // SAFETY: `context` is active for this surface draw. Every string,
            // rectangle, format, and brush is kept alive through DrawText.
            unsafe {
                context.SetDpi(96.0, 96.0);
                context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                context.SetTransform(&Matrix3x2 {
                    M11: 1.0,
                    M22: 1.0,
                    M31: offset.x as f32,
                    M32: offset.y as f32,
                    ..Default::default()
                });
                context.Clear(Some(&d2d_color(0, 0, 0, 0.0)));
                let white = context.CreateSolidColorBrush(&d2d_color(255, 255, 255, 1.0), None)?;
                let title = context.CreateSolidColorBrush(&title_color, None)?;
                if let Some(message) = message {
                    draw_text(
                        &context,
                        message,
                        &self.formats.body,
                        &white,
                        [50.0, 73.0, 330.0, 104.0],
                        scale,
                    )?;
                }
                let (description, dismiss, restart) = timeout_copy(language);
                draw_text(
                    &context,
                    description,
                    &self.formats.body,
                    &title,
                    [42.0, 60.0, 338.0, 116.0],
                    scale,
                )?;
                draw_text(
                    &context,
                    restart,
                    &self.formats.button,
                    &white,
                    [70.0, 126.0, 190.0, 160.0],
                    scale,
                )?;
                draw_text(
                    &context,
                    dismiss,
                    &self.formats.button,
                    &title,
                    [200.0, 126.0, 310.0, 160.0],
                    scale,
                )?;
            }
            Ok(())
        })();
        // SAFETY: Pair every successful BeginDraw, including a draw failure.
        let end_result = unsafe { self.interop.EndDraw() };
        draw_result?;
        end_result?;
        self.message = message.map(str::to_owned);
        Ok(())
    }
}

pub(super) struct CompositionFeedback {
    root: ContainerVisual,
    banner_visual: ShapeVisual,
    dialog_visual: ShapeVisual,
    dialog_brush: CompositionColorBrush,
    restart_brush: CompositionColorBrush,
    dismiss_brush: CompositionColorBrush,
    dismiss_stroke_brush: CompositionColorBrush,
    error_brush: CompositionColorBrush,
    text: FeedbackTextSurface,
    theme: Theme,
    dpi: u32,
    body_top: f32,
    state_key: FeedbackStateKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FeedbackStateKey {
    Hidden,
    Error(String),
    Timeout,
}

impl CompositionFeedback {
    /// # Safety
    /// The graphics and text factories must be valid on the current UI STA.
    pub(super) unsafe fn new(
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        write_factory: &IDWriteFactory,
        theme: Theme,
        dpi: u32,
    ) -> windows::core::Result<Self> {
        let root = compositor.CreateContainerVisual()?;
        root.SetSize(NumericsVector2 {
            X: CONTENT_WIDTH as f32,
            Y: FEEDBACK_SURFACE_HEIGHT,
        })?;
        root.SetBorderMode(CompositionBorderMode::Soft)?;

        let banner_visual = compositor.CreateShapeVisual()?;
        banner_visual.SetSize(NumericsVector2 {
            X: CONTENT_WIDTH as f32,
            Y: FEEDBACK_SURFACE_HEIGHT,
        })?;
        banner_visual.SetBorderMode(CompositionBorderMode::Soft)?;
        banner_visual.SetOpacity(0.0)?;

        let dialog_visual = compositor.CreateShapeVisual()?;
        dialog_visual.SetSize(NumericsVector2 {
            X: CONTENT_WIDTH as f32,
            Y: FEEDBACK_SURFACE_HEIGHT,
        })?;
        dialog_visual.SetBorderMode(CompositionBorderMode::Soft)?;
        dialog_visual.SetOpacity(0.0)?;

        let error_brush =
            compositor.CreateColorBrushWithColor(composition_feedback_color(255, 0, 136, 255))?;
        let dialog_brush = compositor.CreateColorBrushWithColor(dialog_color(theme))?;
        let restart_brush = compositor.CreateColorBrushWithColor(restart_color(theme))?;
        let dismiss_brush = compositor.CreateColorBrushWithColor(composition_color(0, 0, 0, 0))?;
        let dismiss_stroke_brush = compositor.CreateColorBrushWithColor(subtitle_color(theme))?;

        let banner = rounded_shape(compositor, [40.0, 72.0, 340.0, 105.0], 8.0, &error_brush)?;
        banner_visual.Shapes()?.Append(&banner)?;

        let dialog = rounded_shape(compositor, [24.0, 48.0, 356.0, 168.0], 10.0, &dialog_brush)?;
        dialog_visual.Shapes()?.Append(&dialog)?;
        let restart = rounded_shape(compositor, [70.0, 126.0, 190.0, 160.0], 7.0, &restart_brush)?;
        dialog_visual.Shapes()?.Append(&restart)?;
        let dismiss = rounded_shape(
            compositor,
            [200.0, 126.0, 310.0, 160.0],
            7.0,
            &dismiss_brush,
        )?;
        dismiss.SetStrokeBrush(&dismiss_stroke_brush)?;
        dismiss.SetStrokeThickness(1.0)?;
        dialog_visual.Shapes()?.Append(&dismiss)?;

        let text = unsafe {
            FeedbackTextSurface::new(
                compositor,
                graphics_device,
                write_factory,
                dpi,
                ui_language(),
                theme,
            )?
        };
        root.Children()?.InsertAtTop(&banner_visual)?;
        root.Children()?.InsertAtTop(&dialog_visual)?;
        root.Children()?.InsertAtTop(text.visual())?;
        Ok(Self {
            root,
            banner_visual,
            dialog_visual,
            dialog_brush,
            restart_brush,
            dismiss_brush,
            dismiss_stroke_brush,
            error_brush,
            text,
            theme,
            dpi: dpi.max(96),
            body_top: f32::NAN,
            state_key: FeedbackStateKey::Hidden,
        })
    }

    pub(super) fn visual(&self) -> &ContainerVisual {
        &self.root
    }

    pub(super) unsafe fn update(
        &mut self,
        write_factory: &IDWriteFactory,
        state: FeedbackState<'_>,
        theme: Theme,
        body_top: f32,
        dpi: u32,
    ) -> windows::core::Result<()> {
        let language = ui_language();
        let dpi = dpi.max(96);
        let state_key = match state {
            FeedbackState::Hidden => FeedbackStateKey::Hidden,
            FeedbackState::Error(message) => FeedbackStateKey::Error(message.to_owned()),
            FeedbackState::Timeout => FeedbackStateKey::Timeout,
        };
        let message = match state {
            FeedbackState::Error(message) => Some(message),
            _ => None,
        };
        if self.theme != theme {
            self.dialog_brush.SetColor(dialog_color(theme))?;
            self.restart_brush.SetColor(restart_color(theme))?;
            self.dismiss_brush.SetColor(composition_color(0, 0, 0, 0))?;
            self.dismiss_stroke_brush.SetColor(subtitle_color(theme))?;
            self.error_brush
                .SetColor(composition_feedback_color(255, 0, 136, 255))?;
            self.theme = theme;
        }
        if self.body_top != body_top || self.dpi != dpi {
            let root_snap = composition_button_pixel_snap_offset(dpi, body_top);
            self.root.SetOffset(NumericsVector3 {
                X: -root_snap.X,
                Y: -root_snap.Y,
                Z: 0.0,
            })?;
            self.banner_visual.SetOffset(NumericsVector3 {
                X: 0.0,
                Y: body_top,
                Z: 0.0,
            })?;
            self.dialog_visual.SetOffset(NumericsVector3 {
                X: 0.0,
                Y: body_top,
                Z: 0.0,
            })?;
            self.text.set_offset(body_top)?;
            self.body_top = body_top;
            self.dpi = dpi;
        }
        let state_changed = self.state_key != state_key;
        if state_changed {
            self.banner_visual
                .SetOpacity(if matches!(state, FeedbackState::Error(_)) {
                    1.0
                } else {
                    0.0
                })?;
            self.dialog_visual
                .SetOpacity(if matches!(state, FeedbackState::Timeout) {
                    1.0
                } else {
                    0.0
                })?;
            self.state_key = state_key;
        }
        if state_changed || self.text.needs_refresh(message, theme, language, dpi) {
            unsafe {
                self.text
                    .update(write_factory, message, theme, language, dpi)?;
            }
        }
        Ok(())
    }
}

impl FeedbackTextSurface {
    fn visual(&self) -> &SpriteVisual {
        &self.visual
    }

    fn set_offset(&self, body_top: f32) -> windows::core::Result<()> {
        self.visual.SetOffset(NumericsVector3 {
            X: 0.0,
            Y: body_top,
            Z: 0.0,
        })
    }

    fn needs_refresh(
        &self,
        message: Option<&str>,
        theme: Theme,
        language: UiLanguage,
        dpi: u32,
    ) -> bool {
        self.message.as_deref() != message
            || self.language != language
            || self.dpi != dpi.max(96)
            || theme != self.theme
    }
}

fn rounded_shape(
    compositor: &Compositor,
    bounds: [f32; 4],
    radius: f32,
    brush: &CompositionColorBrush,
) -> windows::core::Result<CompositionSpriteShape> {
    let geometry: CompositionRoundedRectangleGeometry =
        compositor.CreateRoundedRectangleGeometry()?;
    geometry.SetSize(Vector2 {
        X: bounds[2] - bounds[0],
        Y: bounds[3] - bounds[1],
    })?;
    geometry.SetCornerRadius(Vector2 {
        X: radius,
        Y: radius,
    })?;
    geometry.SetOffset(Vector2 {
        X: bounds[0],
        Y: bounds[1],
    })?;
    let shape = compositor.CreateSpriteShapeWithGeometry(&geometry)?;
    shape.SetFillBrush(brush)?;
    Ok(shape)
}

fn feedback_surface_size(
    dpi: u32,
) -> windows::core::Result<windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U> {
    let scale = composition_scale_for_dpi(dpi.max(96));
    let width = (CONTENT_WIDTH as f32 * scale).ceil();
    let height = (FEEDBACK_SURFACE_HEIGHT * scale).ceil();
    if !width.is_finite()
        || !height.is_finite()
        || width < 1.0
        || height < 1.0
        || width > i32::MAX as f32
        || height > i32::MAX as f32
    {
        return Err(windows::core::Error::new(
            windows::core::HRESULT(0x80070057_u32 as i32),
            "Composition feedback surface dimensions are invalid",
        ));
    }
    Ok(windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
        width: width as u32,
        height: height as u32,
    })
}

fn draw_text(
    context: &ID2D1DeviceContext,
    value: &str,
    format: &IDWriteTextFormat,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    bounds: [f32; 4],
    scale: f32,
) -> windows::core::Result<()> {
    let text: Vec<u16> = value.encode_utf16().collect();
    let area = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
        left: bounds[0] * scale,
        top: bounds[1] * scale,
        right: bounds[2] * scale,
        bottom: bounds[3] * scale,
    };
    // SAFETY: The UTF-16 buffer, format, brush, and rectangle remain live
    // through the synchronous draw call.
    unsafe {
        context.DrawText(
            &text,
            format,
            &area,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
    Ok(())
}

fn composition_feedback_color(alpha: u8, red: u8, green: u8, blue: u8) -> Color {
    composition_color(alpha, red, green, blue)
}

fn dialog_color(theme: Theme) -> Color {
    let (red, green, blue) = popup_base_color(theme);
    composition_color(255, red, green, blue)
}

fn restart_color(theme: Theme) -> Color {
    if theme == Theme::Light {
        composition_color(255, 0, 136, 255)
    } else {
        composition_color(255, 80, 80, 80)
    }
}

fn subtitle_rgb(theme: Theme) -> (u8, u8, u8) {
    match theme {
        Theme::Light => (148, 148, 148),
        Theme::Dark => (212, 212, 212),
    }
}

fn subtitle_color(theme: Theme) -> Color {
    let (red, green, blue) = subtitle_rgb(theme);
    composition_color(255, red, green, blue)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_feedback_geometry_preserves_native_bounds() {
        assert_eq!(FEEDBACK_SURFACE_HEIGHT, 180.0);
        assert_eq!(CONTENT_WIDTH as f32, 380.0);
    }
}
