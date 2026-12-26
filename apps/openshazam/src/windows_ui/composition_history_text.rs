#![deny(unsafe_op_in_unsafe_fn)]

use super::{
    composition_pixel_size, create_text_format_with_locale, d2d_color, directwrite_locale,
    overlay_surface_error, rect, Theme, UiLanguage, CONTENT_WIDTH,
};
use windows::{
    core::{Error, Interface},
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    Win32::{
        Foundation::{POINT, SIZE},
        Graphics::{
            Direct2D::{
                Common::D2D_SIZE_U, ID2D1DeviceContext, D2D1_DRAW_TEXT_OPTIONS_CLIP,
                D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
            },
            DirectWrite::{
                IDWriteFactory, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_DEMI_BOLD,
                DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
            },
        },
        System::WinRT::Composition::ICompositionDrawingSurfaceInterop,
    },
    UI::Composition::{
        CompositionDrawingSurface, CompositionGraphicsDevice, CompositionStretch,
        CompositionSurfaceBrush, Compositor, ContainerVisual, SpriteVisual,
    },
};
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone)]
pub(super) struct HistoryTextRow<'a> {
    pub(super) title: &'a str,
    pub(super) artist: &'a str,
    pub(super) date: &'a str,
    pub(super) title_rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    pub(super) artist_rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    pub(super) date_rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    pub(super) artwork_rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    pub(super) show_music_note: bool,
}

/// Composition surface for history text. Rows stay in one cached surface and
/// a Composition offset moves the list, keeping the text on the same refresh
/// clock as the artwork and hit-test model.
pub(super) struct CompositionHistoryTextOverlay {
    sprite: SpriteVisual,
    surface: Option<CompositionDrawingSurface>,
    interop: Option<ICompositionDrawingSurfaceInterop>,
    brush: Option<CompositionSurfaceBrush>,
    surface_size: Option<D2D_SIZE_U>,
    content_height: f32,
    fingerprint: Option<u64>,
}

impl CompositionHistoryTextOverlay {
    pub(super) fn new(
        compositor: &Compositor,
        shared_content: &ContainerVisual,
    ) -> windows::core::Result<Self> {
        let sprite = compositor.CreateSpriteVisual()?;
        sprite.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: 1.0,
        })?;
        sprite.SetOpacity(0.0)?;
        // The row artwork and its text must share a single scrolled visual.
        // Keeping the text as a sibling viewport allowed their Composition
        // animations to start on different frames and left artwork behind.
        shared_content.Children()?.InsertAtTop(&sprite)?;

        Ok(Self {
            sprite,
            surface: None,
            interop: None,
            brush: None,
            surface_size: None,
            content_height: 0.0,
            fingerprint: None,
        })
    }

    pub(super) fn hide(&mut self) -> windows::core::Result<()> {
        self.sprite.SetOpacity(0.0)
    }

    /// # Safety
    /// Must run on the owning UI STA. `rows` must remain readable for the
    /// synchronous DirectWrite drawing pass.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn update(
        &mut self,
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        write_factory: &IDWriteFactory,
        rows: &[HistoryTextRow<'_>],
        fingerprint: u64,
        content_height: f32,
        theme: Theme,
        language: UiLanguage,
        dpi: u32,
    ) -> windows::core::Result<()> {
        if rows.is_empty() || content_height <= 0.0 {
            return self.hide();
        }
        self.sprite.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: content_height,
        })?;

        if self.fingerprint != Some(fingerprint) || self.content_height != content_height {
            // SAFETY: The drawing surface and Write factory belong to this UI
            // STA; the row strings are retained for this synchronous draw.
            unsafe {
                self.draw_text_surface(
                    compositor,
                    graphics_device,
                    write_factory,
                    rows,
                    content_height,
                    theme,
                    language,
                    dpi,
                )?;
            }
            self.fingerprint = Some(fingerprint);
            self.content_height = content_height;
        }

        self.sprite.SetOpacity(1.0)
    }

    /// # Safety
    /// `graphics_device` and the surface interop must remain live on their
    /// creating UI STA for the complete draw operation.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_text_surface(
        &mut self,
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        write_factory: &IDWriteFactory,
        rows: &[HistoryTextRow<'_>],
        content_height: f32,
        theme: Theme,
        language: UiLanguage,
        dpi: u32,
    ) -> windows::core::Result<()> {
        let scale = dpi.max(96) as f32 / 96.0;
        let size = D2D_SIZE_U {
            width: composition_pixel_size(CONTENT_WIDTH as f32, dpi).ok_or_else(|| {
                Error::new(
                    windows::core::HRESULT(0x80070057u32 as i32),
                    "History text surface width is invalid",
                )
            })?,
            height: composition_pixel_size(content_height, dpi).ok_or_else(|| {
                Error::new(
                    windows::core::HRESULT(0x80070057u32 as i32),
                    "History text surface height is invalid",
                )
            })?,
        };
        if let Some(existing) = self.surface_size {
            if existing != size {
                if let Some(interop) = self.interop.as_ref() {
                    // SAFETY: The interop surface belongs to this overlay and
                    // is resized only on the creating UI STA.
                    unsafe {
                        interop.Resize(SIZE {
                            cx: size.width as i32,
                            cy: size.height as i32,
                        })
                    }
                    .map_err(|error| overlay_surface_error("HistoryText.Resize", error))?;
                }
            }
        }
        let (surface, interop, brush) = if self.surface_size.is_some() {
            (
                self.surface
                    .as_ref()
                    .expect("surface size tracks its drawing surface")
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
            (surface, interop, brush)
        };

        let mut offset = POINT::default();
        // SAFETY: The Composition surface is owned by this instance and used
        // only on the thread that created its interop interface.
        let context = unsafe { interop.BeginDraw::<ID2D1DeviceContext>(None, &mut offset) }
            .map_err(|error| overlay_surface_error("HistoryText.BeginDraw", error))?;
        let draw_result = (|| -> windows::core::Result<()> {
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
            }

            let title_format = create_text_format_with_locale(
                write_factory,
                14.0 * scale,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                directwrite_locale(language),
            )?;
            let artist_format = create_text_format_with_locale(
                write_factory,
                12.0 * scale,
                DWRITE_FONT_WEIGHT_DEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                directwrite_locale(language),
            )?;
            let date_format = create_text_format_with_locale(
                write_factory,
                10.0 * scale,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                directwrite_locale(language),
            )?;
            let note_format = create_text_format_with_locale(
                write_factory,
                16.0 * scale,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                directwrite_locale(language),
            )?;
            let (title_color, subtitle_color) = match theme {
                Theme::Light => (d2d_color(0, 0, 0, 0.847), d2d_color(148, 148, 148, 1.0)),
                Theme::Dark => (
                    d2d_color(255, 255, 255, 0.847),
                    d2d_color(212, 212, 212, 1.0),
                ),
            };
            let title_brush = unsafe { context.CreateSolidColorBrush(&title_color, None)? };
            let subtitle_brush = unsafe { context.CreateSolidColorBrush(&subtitle_color, None)? };
            let note_color = d2d_color(255, 255, 255, 1.0);
            let note_brush = unsafe { context.CreateSolidColorBrush(&note_color, None)? };

            for row in rows {
                if row.show_music_note {
                    let area = scaled_rect(row.artwork_rect, scale);
                    let note: Vec<u16> = "\u{266b}".encode_utf16().collect();
                    unsafe {
                        context.DrawText(
                            &note,
                            &note_format,
                            &area,
                            &note_brush,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                }
                draw_text(
                    &context,
                    row.title,
                    scaled_rect(row.title_rect, scale),
                    &title_format,
                    &title_brush,
                );
                draw_text(
                    &context,
                    row.artist,
                    scaled_rect(row.artist_rect, scale),
                    &artist_format,
                    &subtitle_brush,
                );
                draw_text(
                    &context,
                    row.date,
                    scaled_rect(row.date_rect, scale),
                    &date_format,
                    &subtitle_brush,
                );
            }
            Ok(())
        })();
        // SAFETY: Pair every successful BeginDraw even when DirectWrite fails.
        let end_result = unsafe { interop.EndDraw() };
        draw_result?;
        end_result.map_err(|error| overlay_surface_error("HistoryText.EndDraw", error))?;

        self.sprite.SetBrush(&brush)?;
        self.surface = Some(surface);
        self.interop = Some(interop);
        self.brush = Some(brush);
        self.surface_size = Some(size);
        Ok(())
    }
}

fn scaled_rect(
    area: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    scale: f32,
) -> windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
    rect(
        area.left * scale,
        area.top * scale,
        area.right * scale,
        area.bottom * scale,
    )
}

fn draw_text(
    context: &ID2D1DeviceContext,
    value: &str,
    area: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    format: &windows::Win32::Graphics::DirectWrite::IDWriteTextFormat,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
) {
    if value.is_empty() {
        return;
    }
    let content: Vec<u16> = value.encode_utf16().collect();
    unsafe {
        context.DrawText(
            &content,
            format,
            &area,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}
