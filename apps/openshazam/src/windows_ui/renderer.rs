#![deny(unsafe_op_in_unsafe_fn)]

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::artwork_pipeline::artwork_pixels_row_stride;
use super::composition_history_rows::HistoryRowVisualData;
use super::composition_history_text::HistoryTextRow;
use super::composition_scene::{AnimationSnapshot, CompositionScene};
use super::internal_log::{log_internal_error, log_internal_failure};
#[cfg(test)]
pub(super) use super::text_layout::measure_directwrite_text_layout;
use super::text_layout::TextLayout;
use super::{
    aspect_fit_rect, bgra_buffer_layout, composition_scale_for_dpi, create_popup_arrow_geometry,
    create_popup_outline_geometry, create_ui_icon_bitmap, d2d_color, d2d_color_from_system,
    fallback_match_artwork_rect, gradient_origin_transform, header_fill_scope,
    history_artwork_frame, history_content_height, history_first_insert_progress, history_row_top,
    history_text_rects, history_title_color, localized_ui_text, native_icon_layout, no_match_copy,
    overlay_surface_error, popup_base_color, popup_outline_center, rect, result_artwork_rect,
    result_details_rects, result_gradient_colors, result_overlay_failure_matches,
    result_overlay_identity_matches_phase, result_overlay_motion_animation, result_panel_draw_top,
    result_panel_top_at, set_internal_ui_error, should_replace_cached_artwork,
    status_text_progress, timeout_copy, ui_language, AppState, Arc, ArrowEdge, CachedArtworkBitmap,
    CaptureMode, Color, CompositionRasterTarget, Compositor, Error, FeedbackState, GetClientRect,
    HashMap, HeaderFillScope, HistoryCompositionKey, HistoryMutationEvent, ID2D1Bitmap,
    ID2D1DeviceContext, ID2D1Factory, ID2D1Geometry, ID2D1Layer, ID2D1LinearGradientBrush,
    ID2D1RenderTarget, ID2D1SolidColorBrush, IDWriteFactory, IDWriteTextFormat, Instant, Interface,
    MainPhase, Matrix3x2, RefCell, ResultOverlayContentKey, ResultOverlayIdentity,
    ResultOverlayMotionKey, StatusCycle, Theme, Track, UiErrorText, UiLanguage, UiTextKey, Vector2,
    WindowKind, COMPOSITION_RESULT_CARD_ENABLED, CONTENT_HEIGHT, CONTENT_WIDTH,
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_COMBINE_MODE_INTERSECT,
    D2D1_COMBINE_MODE_UNION, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_LAYER_OPTIONS_NONE, D2D1_PIXEL_FORMAT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D_RECT_F,
    D2D_SIZE_U, DWRITE_MEASURING_MODE_NATURAL, DXGI_FORMAT_B8G8R8A8_UNORM, EMPTY_HISTORY_ROW_TOPS,
    FALLBACK_MATCH_DARK_PIXELS, FALLBACK_MATCH_LIGHT_PIXELS, HISTORY_HEIGHT,
    HISTORY_INSERT_TRANSITION, HISTORY_ROW_HEIGHT, HISTORY_ROW_PITCH, HWND, MAIN_WINDOW_HEIGHT,
    POPUP_ARROW_HEIGHT, RECT, RESULT_ARTWORK_CORNER_RADIUS, RESULT_CLOSE_ICON_PIXELS,
    SETTINGS_ICON_PIXELS, TOP_HEIGHT, WHITE_CLOSE_ICON_PIXELS,
};

pub(super) fn is_device_lost_hresult(code: windows::core::HRESULT) -> bool {
    matches!(
        code.0 as u32,
        0x8899_000C | 0x887A_0005 | 0x887A_0006 | 0x887A_0007 | 0x887A_0020
    )
}

struct Palette {
    white: ID2D1SolidColorBrush,
    white_ink: ID2D1SolidColorBrush,
    black: ID2D1SolidColorBrush,
    title: ID2D1SolidColorBrush,
    subtitle: ID2D1SolidColorBrush,
    result_label: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    button: ID2D1SolidColorBrush,
    separator: ID2D1SolidColorBrush,
    skeleton: ID2D1SolidColorBrush,
    result_top: ID2D1LinearGradientBrush,
    result_bottom: ID2D1LinearGradientBrush,
    listening: ID2D1LinearGradientBrush,
    listening_bottom: ID2D1LinearGradientBrush,
    empty_overlay: ID2D1LinearGradientBrush,
}

struct CachedResultPanelBitmap {
    key: ResultOverlayContentKey,
    bitmap: ID2D1Bitmap,
    pixels: Arc<[u8]>,
}

fn history_content_fingerprint(app: &AppState, dpi: u32, language: UiLanguage) -> u64 {
    let mut hasher = DefaultHasher::new();
    dpi.hash(&mut hasher);
    language.id().hash(&mut hasher);
    app.theme_generation.hash(&mut hasher);
    app.scroll_offset.to_bits().hash(&mut hasher);
    app.hovered_row.hash(&mut hasher);
    for track in &app.history {
        track.display_id.hash(&mut hasher);
        track.title.hash(&mut hasher);
        track.artist.hash(&mut hasher);
        track.recognized_date_label.hash(&mut hasher);
        if let Some((_, artwork)) = app.artwork_resources.get(&track.display_id) {
            artwork.width.hash(&mut hasher);
            artwork.height.hash(&mut hasher);
            artwork.fingerprint.hash(&mut hasher);
        } else {
            0u8.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn header_gradient_colors(theme: Theme, phase: &MainPhase, edge: ArrowEdge) -> [(u8, u8, u8); 2] {
    if matches!(phase, MainPhase::NoMatch { .. } | MainPhase::Offline { .. }) {
        return result_gradient_colors(theme, edge);
    }

    let colors = match theme {
        Theme::Light => [(0, 103, 255), (3, 187, 255)],
        Theme::Dark => [(0, 0, 0), (55, 66, 73)],
    };
    match edge {
        ArrowEdge::Top => colors,
        ArrowEdge::Bottom => [colors[1], colors[0]],
    }
}

// Keep each layer explicit: collapsing these into one flag would make fallback
// selection harder to audit when a Composition visual is temporarily missing.
#[allow(clippy::too_many_arguments)]
pub(super) fn composition_frame_fallback_required(
    phase: &MainPhase,
    has_history: bool,
    first_insert_fade_active: bool,
    header_active: bool,
    controls_active: bool,
    skeleton_active: bool,
    history_active: bool,
    status_active: bool,
    feedback_active: bool,
    result_panel_active: bool,
) -> bool {
    let controls_required = matches!(
        phase,
        MainPhase::Ready
            | MainPhase::Starting { .. }
            | MainPhase::Cancelling { .. }
            | MainPhase::Listening { .. }
            | MainPhase::Matched { .. }
            | MainPhase::Error { .. }
    );
    let status_required = matches!(
        phase,
        MainPhase::Ready
            | MainPhase::Starting { .. }
            | MainPhase::Cancelling { .. }
            | MainPhase::Listening { .. }
            | MainPhase::Matched { .. }
            | MainPhase::Error { .. }
    );
    let feedback_required = matches!(phase, MainPhase::Error { .. } | MainPhase::Timeout { .. });
    let history_ready = if has_history {
        history_active && (!first_insert_fade_active || skeleton_active)
    } else {
        skeleton_active
    };

    !header_active
        || (controls_required && !controls_active)
        || !history_ready
        || (status_required && !status_active)
        || (feedback_required && !feedback_active)
        || !result_panel_active
}

fn solid(
    target: &ID2D1RenderTarget,
    color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) -> windows::core::Result<ID2D1SolidColorBrush> {
    // SAFETY: `color` lives for the synchronous call and `target` is the live
    // render target owned by this renderer.
    unsafe { target.CreateSolidColorBrush(&color, None) }
}

fn gradient(
    target: &ID2D1RenderTarget,
    colors: [windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F; 2],
    start: Vector2,
    end: Vector2,
) -> windows::core::Result<ID2D1LinearGradientBrush> {
    use windows::Win32::Graphics::Direct2D::Common::D2D1_GRADIENT_STOP;
    use windows::Win32::Graphics::Direct2D::{
        D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    };

    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: colors[0],
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: colors[1],
        },
    ];
    // SAFETY: The complete two-stop array remains live through this call.
    let collection = unsafe {
        target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
    };
    let properties = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: start,
        endPoint: end,
    };
    // SAFETY: The properties and stop collection remain alive for the call.
    unsafe { target.CreateLinearGradientBrush(&properties, None, &collection) }
}

fn create_palette(
    target: &ID2D1RenderTarget,
    theme: Theme,
    system_foreground: Color,
) -> windows::core::Result<Palette> {
    let (subtitle, skeleton, separator) = match theme {
        Theme::Light => (
            d2d_color(148, 148, 148, 1.0),
            d2d_color(230, 234, 237, 0.75),
            d2d_color(0, 0, 0, 0.098),
        ),
        Theme::Dark => (
            d2d_color(212, 212, 212, 1.0),
            d2d_color(55, 66, 73, 0.8),
            d2d_color(255, 255, 255, 0.098),
        ),
    };
    let (background_red, background_green, background_blue) = popup_base_color(theme);
    let background = d2d_color(background_red, background_green, background_blue, 1.0);
    let white = solid(target, background)?;
    let white_ink = solid(target, d2d_color(255, 255, 255, 1.0))?;
    let black = solid(target, d2d_color(30, 30, 30, 1.0))?;
    let title = solid(target, history_title_color(theme))?;
    let subtitle = solid(target, subtitle)?;
    // UI-223: Result title and artist follow the active system foreground;
    // history title/subtitle brushes remain independent appearance tokens.
    let result_label = solid(target, d2d_color_from_system(system_foreground))?;
    let accent_color = if theme == Theme::Light {
        d2d_color(0, 136, 255, 1.0)
    } else {
        d2d_color(80, 80, 80, 1.0)
    };
    let accent = solid(target, accent_color)?;
    let button = solid(target, d2d_color(0, 136, 255, 1.0))?;
    let separator = solid(target, separator)?;
    let skeleton = solid(target, skeleton)?;
    let result_top_colors =
        result_gradient_colors(theme, ArrowEdge::Top).map(|(r, g, b)| d2d_color(r, g, b, 1.0));
    let result_bottom_colors =
        result_gradient_colors(theme, ArrowEdge::Bottom).map(|(r, g, b)| d2d_color(r, g, b, 1.0));
    let result_top = gradient(
        target,
        result_top_colors,
        Vector2 { X: 190.0, Y: 0.0 },
        Vector2 {
            X: 190.0,
            Y: TOP_HEIGHT as f32,
        },
    )?;
    let result_bottom = gradient(
        target,
        result_bottom_colors,
        Vector2 { X: 190.0, Y: 0.0 },
        Vector2 {
            X: 190.0,
            Y: TOP_HEIGHT as f32,
        },
    )?;
    let listening = match theme {
        Theme::Light => gradient(
            target,
            [d2d_color(0, 103, 255, 1.0), d2d_color(3, 187, 255, 1.0)],
            Vector2 { X: 190.0, Y: 0.0 },
            Vector2 {
                X: 190.0,
                Y: TOP_HEIGHT as f32,
            },
        )?,
        Theme::Dark => gradient(
            target,
            [d2d_color(0, 0, 0, 1.0), d2d_color(55, 66, 73, 1.0)],
            Vector2 { X: 190.0, Y: 0.0 },
            Vector2 {
                X: 190.0,
                Y: TOP_HEIGHT as f32,
            },
        )?,
    };
    // The taskbar-facing lower arrow uses the native popup orientation reversed.
    let listening_bottom = match theme {
        Theme::Light => gradient(
            target,
            [d2d_color(3, 187, 255, 1.0), d2d_color(0, 103, 255, 1.0)],
            Vector2 { X: 190.0, Y: 0.0 },
            Vector2 {
                X: 190.0,
                Y: TOP_HEIGHT as f32,
            },
        )?,
        Theme::Dark => gradient(
            target,
            [d2d_color(55, 66, 73, 1.0), d2d_color(0, 0, 0, 1.0)],
            Vector2 { X: 190.0, Y: 0.0 },
            Vector2 {
                X: 190.0,
                Y: TOP_HEIGHT as f32,
            },
        )?,
    };
    let overlay_colors = match theme {
        Theme::Light => [
            d2d_color(255, 255, 255, 0.90),
            d2d_color(255, 255, 255, 0.0),
        ],
        Theme::Dark => [d2d_color(0, 0, 0, 0.90), d2d_color(0, 0, 0, 0.0)],
    };
    let empty_overlay = gradient(
        target,
        overlay_colors,
        Vector2 {
            X: 190.0,
            Y: TOP_HEIGHT as f32,
        },
        Vector2 {
            X: 190.0,
            Y: TOP_HEIGHT as f32 + HISTORY_HEIGHT as f32,
        },
    )?;
    Ok(Palette {
        white,
        white_ink,
        black,
        title,
        subtitle,
        result_label,
        accent,
        button,
        separator,
        skeleton,
        result_top,
        result_bottom,
        listening,
        listening_bottom,
        empty_overlay,
    })
}

pub(super) struct Renderer {
    factory: ID2D1Factory,
    write_factory: IDWriteFactory,
    rendering_context: ID2D1DeviceContext,
    target: ID2D1RenderTarget,
    settings_icon: ID2D1Bitmap,
    white_close_icon: ID2D1Bitmap,
    result_close_icon: ID2D1Bitmap,
    fallback_match_artwork: Option<(ID2D1Bitmap, ID2D1Bitmap)>,
    palette: Palette,
    text: TextLayout,
    language: UiLanguage,
    dpi: u32,
    theme_generation: u64,
    composition: Option<CompositionScene>,
    status_text_composition_enabled: bool,
    history_text_composition_enabled: bool,
    history_rows_composition_enabled: bool,
    header_controls_composition_enabled: bool,
    history_skeleton_layer: Option<ID2D1Layer>,
    artwork_layer: Option<ID2D1Layer>,
    artwork_geometries: [(u32, ID2D1Geometry); 2],
    artwork_bitmaps: RefCell<HashMap<u64, CachedArtworkBitmap>>,
    popup_outline: RefCell<Option<(ArrowEdge, u32, ID2D1Geometry)>>,
    popup_header: RefCell<Option<(ArrowEdge, u32, ID2D1Geometry)>>,
    composition_header: RefCell<Option<(ArrowEdge, u32, ID2D1Geometry)>>,
    result_panel_bitmap: Option<CachedResultPanelBitmap>,
    feedback_composition_enabled: bool,
    feedback_composition_failure_reported: bool,
    result_panel_bitmap_failure_key: Option<ResultOverlayContentKey>,
    history_overlay_failure_transition: Option<Instant>,
    history_scroll_overlay_failure: Option<Instant>,
    history_content_pixels: Option<(Vec<u8>, D2D_SIZE_U)>,
    history_content_fingerprint: Option<u64>,
    result_overlay_content_key: Option<ResultOverlayContentKey>,
    result_overlay_failure_key: Option<ResultOverlayContentKey>,
    result_overlay_motion_key: Option<ResultOverlayMotionKey>,
    result_overlay_failure_reported: bool,
}

impl Renderer {
    pub(super) fn status_text_composition_enabled(&self) -> bool {
        self.status_text_composition_enabled
    }

    #[allow(clippy::too_many_arguments)] // A window render target needs all three existing native factories and the target state.
    /// # Safety
    /// `hwnd` must be a live window on the calling UI thread, and each supplied
    /// Direct2D/DirectWrite/Composition factory must be valid for that thread.
    #[deny(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn new(
        hwnd: HWND,
        factory: ID2D1Factory,
        write_factory: IDWriteFactory,
        compositor: Compositor,
        dpi: u32,
        arrow_edge: ArrowEdge,
        arrow_center: f32,
        theme_generation: u64,
        theme: Theme,
        system_foreground: Color,
        kind: WindowKind,
        animate_startup_logo: bool,
    ) -> windows::core::Result<Self> {
        // SAFETY: The caller establishes a live UI-thread HWND and valid COM
        // factories. All COM out-parameters and backing pixel buffers below
        // remain alive for their synchronous calls; returned interfaces are
        // owned by the resulting Renderer.
        unsafe {
            let mut client = RECT::default();
            GetClientRect(hwnd, &mut client)?;
            let dpi = dpi.max(96);
            let size = D2D_SIZE_U {
                width: (client.right - client.left).max(1) as u32,
                height: (client.bottom - client.top).max(1) as u32,
            };
            let composition = if kind == WindowKind::Main {
                Some(CompositionScene::new(
                    hwnd,
                    size,
                    &factory,
                    &write_factory,
                    &compositor,
                    theme,
                    arrow_edge,
                    arrow_center,
                    dpi,
                    animate_startup_logo,
                )?)
            } else {
                None
            };
            let rendering_context = composition
                .as_ref()
                .ok_or_else(|| {
                    Error::new(
                        windows::core::HRESULT(0x80004005u32 as i32),
                        "The main analysis window requires a Composition rendering device",
                    )
                })?
                .create_rendering_context()?;
            rendering_context.SetDpi(dpi as f32, dpi as f32);
            let target: ID2D1RenderTarget = rendering_context.cast()?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let settings_icon = create_ui_icon_bitmap(&target, SETTINGS_ICON_PIXELS, 32, 32)?;
            let white_close_icon = create_ui_icon_bitmap(&target, WHITE_CLOSE_ICON_PIXELS, 24, 24)?;
            let result_close_icon =
                create_ui_icon_bitmap(&target, &RESULT_CLOSE_ICON_PIXELS, 24, 24)?;
            let fallback_match_artwork = if kind == WindowKind::Main {
                Some((
                    create_ui_icon_bitmap(&target, FALLBACK_MATCH_LIGHT_PIXELS, 262, 262)?,
                    create_ui_icon_bitmap(&target, FALLBACK_MATCH_DARK_PIXELS, 262, 262)?,
                ))
            } else {
                None
            };
            let palette = create_palette(&target, theme, system_foreground)?;
            let text = TextLayout::new(&write_factory)?;
            let history_skeleton_layer = if kind == WindowKind::Main {
                Some(target.CreateLayer(None)?)
            } else {
                None
            };
            let artwork_layer = target.CreateLayer(None)?;
            let artwork_geometries = [
                (
                    150,
                    factory
                        .CreateRoundedRectangleGeometry(
                            &windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                                rect: rect(0.0, 0.0, 150.0, 150.0),
                                radiusX: RESULT_ARTWORK_CORNER_RADIUS,
                                radiusY: RESULT_ARTWORK_CORNER_RADIUS,
                            },
                        )?
                        .cast()?,
                ),
                (
                    65,
                    factory
                        .CreateRoundedRectangleGeometry(
                            &windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                                rect: rect(0.0, 0.0, 65.0, 65.0),
                                radiusX: 4.0,
                                radiusY: 4.0,
                            },
                        )?
                        .cast()?,
                ),
            ];
            Ok(Self {
                factory,
                write_factory,
                rendering_context,
                target,
                settings_icon,
                white_close_icon,
                result_close_icon,
                fallback_match_artwork,
                palette,
                text,
                language: ui_language(),
                dpi,
                theme_generation,
                composition,
                status_text_composition_enabled: false,
                history_text_composition_enabled: false,
                history_rows_composition_enabled: false,
                header_controls_composition_enabled: false,
                history_skeleton_layer,
                artwork_layer: Some(artwork_layer),
                artwork_geometries,
                artwork_bitmaps: RefCell::new(HashMap::new()),
                popup_outline: RefCell::new(None),
                popup_header: RefCell::new(None),
                composition_header: RefCell::new(None),
                result_panel_bitmap: None,
                feedback_composition_enabled: false,
                feedback_composition_failure_reported: false,
                result_panel_bitmap_failure_key: None,
                history_overlay_failure_transition: None,
                history_scroll_overlay_failure: None,
                history_content_pixels: None,
                history_content_fingerprint: None,
                result_overlay_content_key: None,
                result_overlay_failure_key: None,
                result_overlay_motion_key: None,
                result_overlay_failure_reported: false,
            })
        }
    }

    fn result_overlay_content_key(
        &self,
        app: &AppState,
        edge: ArrowEdge,
    ) -> Option<ResultOverlayContentKey> {
        let identity = match &app.phase {
            MainPhase::Matched { track, .. } => ResultOverlayIdentity::Matched {
                display_id: track.display_id,
                title: track.title.clone(),
                artist: track.artist.clone(),
                artwork_url: track.artwork_url.clone(),
                hq_artwork_url: track.hq_artwork_url.clone(),
                artwork: app
                    .artwork_resources
                    .get(&track.display_id)
                    .map(|(source, pixels)| (*source, pixels.bgra.len(), pixels.fingerprint)),
            },
            MainPhase::NoMatch { entered_at, .. } => ResultOverlayIdentity::NoMatch {
                entered_at: *entered_at,
                offline: false,
            },
            MainPhase::Offline { entered_at, .. } => ResultOverlayIdentity::NoMatch {
                entered_at: *entered_at,
                offline: true,
            },
            _ => return None,
        };
        Some(ResultOverlayContentKey {
            identity,
            theme_generation: app.theme_generation,
            dpi: self.dpi,
            edge,
            language: ui_language(),
        })
    }

    pub(super) fn result_overlay_matches_current(&self, app: &AppState) -> bool {
        let Some(key) = self.result_overlay_content_key.as_ref() else {
            return false;
        };
        if key.theme_generation != app.theme_generation
            || key.dpi != self.dpi
            || key.edge != app.arrow_edge
            || key.language != ui_language()
        {
            return false;
        }
        let current_artwork = match &app.phase {
            MainPhase::Matched { track, .. } => app
                .artwork_resources
                .get(&track.display_id)
                .map(|(source, pixels)| (*source, pixels.bgra.len(), pixels.fingerprint)),
            _ => None,
        };
        result_overlay_identity_matches_phase(&key.identity, &app.phase, current_artwork)
    }

    fn cached_result_panel_bitmap(&self, key: &ResultOverlayContentKey) -> Option<&ID2D1Bitmap> {
        self.result_panel_bitmap
            .as_ref()
            .filter(|cached| cached.key == *key)
            .map(|cached| &cached.bitmap)
    }

    /// # Safety
    /// This must run on the renderer's owning UI thread while its D2D target is
    /// alive; the source pixels and properties passed to CreateBitmap stay
    /// readable until that synchronous COM call returns.
    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn ensure_result_panel_bitmap(
        &mut self,
        app: &AppState,
        key: &ResultOverlayContentKey,
    ) -> windows::core::Result<()> {
        // SAFETY: Renderer targets are thread-affine and the bitmap byte layout
        // is validated before its pointer is passed to Direct2D.
        unsafe {
            if self.cached_result_panel_bitmap(key).is_some() {
                return Ok(());
            }

            let (pixels, width, height) = self.rasterize_result_panel(app)?;
            let (row_stride, expected_len) =
                bgra_buffer_layout(width, height).ok_or_else(|| {
                    Error::new(
                        windows::core::HRESULT(0x8007_0057u32 as i32),
                        "Result card bitmap dimensions are invalid or too large",
                    )
                })?;
            if pixels.len() != expected_len {
                return Err(Error::new(
                    windows::core::HRESULT(0x8007_0057u32 as i32),
                    "Result card bitmap buffer length does not match its dimensions",
                ));
            }
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi as f32,
                dpiY: self.dpi as f32,
            };
            let bitmap = self.target.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(pixels.as_ptr().cast()),
                row_stride,
                &properties,
            )?;
            self.result_panel_bitmap = Some(CachedResultPanelBitmap {
                key: key.clone(),
                bitmap,
                pixels: Arc::from(pixels),
            });
            Ok(())
        }
    }

    /// # Safety
    /// This must run on the renderer's owning UI thread with a live DC target
    /// and raster surface; the helper restores the main surface before return.
    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn rasterize_result_panel(
        &mut self,
        app: &AppState,
    ) -> windows::core::Result<(Vec<u8>, u32, u32)> {
        let scale = composition_scale_for_dpi(self.dpi);
        let width = (CONTENT_WIDTH as f32 * scale).ceil() as u32;
        let height = (TOP_HEIGHT as f32 * scale).ceil() as u32;
        // SAFETY: The renderer and Composition device remain on their owning
        // UI STA, and drawing is paired before the GPU staging bitmap is mapped.
        let pixels = unsafe {
            self.rasterize_on_composition_device(
                D2D_SIZE_U { width, height },
                |renderer| match &app.phase {
                    MainPhase::Matched { track, .. } => {
                        renderer.draw_result_panel(app, track, 0.0, app.arrow_edge, false)
                    }
                    MainPhase::NoMatch { .. } => {
                        renderer.draw_no_match_panel(0.0, false, app.arrow_edge, false)
                    }
                    MainPhase::Offline { .. } => {
                        renderer.draw_no_match_panel(0.0, true, app.arrow_edge, false)
                    }
                    _ => Err(Error::new(
                        windows::core::HRESULT(0x80070057_u32 as i32),
                        "Cannot rasterize a result card outside a result phase",
                    )),
                },
            )?
        };
        Ok((pixels, width, height))
    }

    /// Render a cached snapshot into a bitmap on the same D2D device as the
    /// Composition scene, then read it only when an animation snapshot changes.
    ///
    /// # Safety
    /// Must run on the renderer's UI STA; the callback may use only this
    /// renderer's device-compatible Direct2D resources.
    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn rasterize_on_composition_device(
        &mut self,
        size: D2D_SIZE_U,
        draw: impl FnOnce(&mut Self) -> windows::core::Result<()>,
    ) -> windows::core::Result<Vec<u8>> {
        // SAFETY: Caller preserves this renderer's UI-thread and COM ownership.
        unsafe {
            let raster = CompositionRasterTarget::new(&self.rendering_context, size, self.dpi)?;
            raster
                .context
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let previous_target = self.target.clone();
            self.target = raster.context.cast()?;
            self.target.BeginDraw();
            raster.clear();
            let draw_result = draw(self);
            let end_result = self.target.EndDraw(None, None);
            self.target = previous_target;
            draw_result?;
            end_result?;
            raster.read_pixels()
        }
    }

    /// # Safety
    /// `hwnd` must be the live owner of this renderer and this call must run on
    /// the renderer's UI thread.
    #[deny(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn on_size(&mut self, hwnd: HWND) {
        // SAFETY: The HWND and Composition surfaces belong to this renderer.
        unsafe {
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() {
                let size = D2D_SIZE_U {
                    width: (client.right - client.left).max(1) as u32,
                    height: (client.bottom - client.top).max(1) as u32,
                };
                if let Some(composition) = self.composition.as_mut() {
                    if let Err(error) = composition.resize_frame(size) {
                        log_internal_failure("graphics.frame_resize_failed", &error);
                    }
                }
            }
        }
    }

    /// # Safety
    /// `hwnd` must own this renderer and `app` must be the live UI state on the
    /// same thread; renderer COM resources are thread-affine.
    #[deny(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn on_dpi_changed(&mut self, dpi: u32, hwnd: HWND, app: &mut AppState) {
        // SAFETY: The caller guarantees the HWND, AppState, and renderer belong
        // to the current UI thread; D2D/Composition operations use those live
        // objects and do not pump the window message loop.
        unsafe {
            self.dpi = dpi.max(96);
            self.target.SetDpi(self.dpi as f32, self.dpi as f32);
            if let Some(composition) = self.composition.as_mut() {
                if let Err(error) = composition.set_dpi(self.dpi) {
                    set_internal_ui_error(
                        app,
                        "ui.composition_dpi_update_failed",
                        Some(error.code().0),
                        UiErrorText::Internal,
                    );
                }
            }
            self.on_size(hwnd);
            if let Ok(palette) = create_palette(&self.target, app.theme, app.system_foreground) {
                self.palette = palette;
                self.theme_generation = app.theme_generation;
                if let Some(scene) = self.composition.as_mut() {
                    if let Err(error) = scene.set_theme(app.theme) {
                        log_internal_failure("graphics.theme_update_failed", &error);
                    }
                }
            }
        }
    }

    unsafe fn refresh_theme_if_needed(&mut self, app: &AppState) {
        if self.theme_generation != app.theme_generation {
            if let Ok(palette) = create_palette(&self.target, app.theme, app.system_foreground) {
                self.palette = palette;
                self.theme_generation = app.theme_generation;
                if let Some(scene) = self.composition.as_mut() {
                    if let Err(error) = scene.set_theme(app.theme) {
                        log_internal_failure("graphics.theme_update_failed", &error);
                    }
                }
            }
        }
    }

    unsafe fn refresh_language_if_needed(&mut self) {
        let language = ui_language();
        if self.language == language {
            return;
        }
        if self.text.refresh(&self.write_factory).is_ok() {
            self.language = language;
        }
    }

    unsafe fn prepare_history_rows_overlay(
        &mut self,
        app: &AppState,
        body_top: f32,
        now: Instant,
    ) -> bool {
        let inserting = app.history_transition.is_some_and(|transition| {
            matches!(
                transition.event,
                HistoryMutationEvent::Insert { index: 0, .. }
            ) && now.saturating_duration_since(transition.started_at) < HISTORY_INSERT_TRANSITION
        });
        if app.history.is_empty() || inserting || self.composition.is_none() {
            if let Some(scene) = self.composition.as_mut() {
                let _ = scene.history_rows.hide();
            }
            self.history_rows_composition_enabled = false;
            return false;
        }

        let rows = app
            .history
            .iter()
            .enumerate()
            .map(|(index, track)| HistoryRowVisualData {
                display_id: track.display_id,
                artwork: app
                    .artwork_resources
                    .get(&track.display_id)
                    .map(|(_, pixels)| pixels),
                hovered: app.hovered_row == Some(index),
            })
            .collect::<Vec<_>>();
        let Some(scene) = self.composition.as_mut() else {
            self.history_rows_composition_enabled = false;
            return false;
        };
        // SAFETY: Scene resources and the AppState pixel buffers are live on
        // the owning UI STA for this synchronous visual update.
        let result = unsafe {
            scene.history_rows.update(
                &scene.compositor,
                &scene.result_overlay._graphics_device,
                &rows,
                app.theme,
                self.dpi,
                body_top,
                app.scroll_offset,
                app.history_scroll_animation,
                now,
            )
        };
        match result {
            Ok(()) => true,
            Err(error) => {
                let _ = scene.history_rows.hide();
                self.history_rows_composition_enabled = false;
                log_internal_failure("history.rows_composition_failed", &error);
                false
            }
        }
    }

    unsafe fn prepare_history_text_overlay(&mut self, app: &AppState, now: Instant) -> bool {
        // The insertion surface already contains the complete transitioning
        // history snapshot. Hide the settled text layer during that interval
        // so it cannot paint stale rows over the moving snapshot.
        let inserting = app.history_transition.is_some_and(|transition| {
            matches!(
                transition.event,
                HistoryMutationEvent::Insert { index: 0, .. }
            ) && now.saturating_duration_since(transition.started_at) < HISTORY_INSERT_TRANSITION
        });
        if app.history.is_empty() || inserting || self.composition.is_none() {
            if let Some(scene) = self.composition.as_mut() {
                let _ = scene.history_text_overlay.hide();
            }
            self.history_text_composition_enabled = false;
            return false;
        }

        let mut rows = Vec::with_capacity(app.history.len());
        for (index, track) in app.history.iter().enumerate() {
            let metrics = match self.text.history_metrics(&self.write_factory, track) {
                Ok(metrics) => metrics,
                Err(error) => {
                    if let Some(scene) = self.composition.as_mut() {
                        let _ = scene.history_text_overlay.hide();
                    }
                    self.history_text_composition_enabled = false;
                    log_internal_failure("history.text_measure_failed", &error);
                    return false;
                }
            };
            let top = index as f32 * HISTORY_ROW_PITCH;
            let text = history_text_rects(
                top,
                metrics.title.height,
                metrics.artist.height,
                metrics.date.height,
            );
            rows.push(HistoryTextRow {
                title: &track.title,
                artist: &track.artist,
                date: &track.recognized_date_label,
                title_rect: text.title,
                artist_rect: text.artist,
                date_rect: text.date,
                artwork_rect: history_artwork_frame(top),
                show_music_note: !app.artwork_resources.contains_key(&track.display_id),
            });
        }

        let mut hasher = DefaultHasher::new();
        app.theme_generation.hash(&mut hasher);
        self.dpi.hash(&mut hasher);
        self.language.id().hash(&mut hasher);
        for row in &rows {
            row.title.hash(&mut hasher);
            row.artist.hash(&mut hasher);
            row.date.hash(&mut hasher);
            row.show_music_note.hash(&mut hasher);
        }
        let fingerprint = hasher.finish();
        let content_height = history_content_height(rows.len());
        let Some(scene) = self.composition.as_mut() else {
            self.history_text_composition_enabled = false;
            return false;
        };
        // SAFETY: The scene, graphics device, DirectWrite factory, and text
        // rows are all live on this renderer's owning UI STA for this sync draw.
        let result = unsafe {
            scene.history_text_overlay.update(
                &scene.compositor,
                &scene.result_overlay._graphics_device,
                &self.write_factory,
                &rows,
                fingerprint,
                content_height,
                app.theme,
                self.language,
                self.dpi,
            )
        };
        match result {
            Ok(()) => {
                self.history_text_composition_enabled = true;
                true
            }
            Err(error) => {
                let _ = scene.history_text_overlay.hide();
                self.history_text_composition_enabled = false;
                log_internal_failure("history.text_composition_failed", &error);
                false
            }
        }
    }

    unsafe fn prepare_history_scroll_overlay(&mut self, app: &AppState, body_top: f32) -> bool {
        // SAFETY: This renderer and its Composition/Direct2D resources are
        // confined to the UI thread for the duration of the offscreen pass.
        unsafe {
            if self.history_rows_composition_enabled {
                if let Some(scene) = self.composition.as_mut() {
                    let _ = scene.history_scroll_overlay.hide();
                }
                if app.history_scroll_animation.is_some() {
                    return false;
                }
                let fingerprint = history_content_fingerprint(app, self.dpi, self.language);
                if self.history_content_fingerprint == Some(fingerprint) {
                    return false;
                }
                return match self.rasterize_history_scroll_snapshot(
                    app,
                    app.scroll_offset.max(0.0),
                    HISTORY_HEIGHT as f32,
                ) {
                    Ok((pixels, size)) => {
                        self.history_content_pixels = Some((pixels, size));
                        self.history_content_fingerprint = Some(fingerprint);
                        false
                    }
                    Err(error) => {
                        self.history_content_pixels = None;
                        self.history_content_fingerprint = None;
                        log_internal_error("history.insert_snapshot_failed", Some(error.code().0));
                        false
                    }
                };
            }
            if app.history.is_empty() || app.history_transition.is_some() {
                if let Some(scene) = self.composition.as_mut() {
                    let _ = scene.history_scroll_overlay.hide();
                }
                self.history_scroll_overlay_failure = None;
                if app.history.is_empty() {
                    self.history_content_pixels = None;
                    self.history_content_fingerprint = None;
                }
                return false;
            }
            let Some(animation) = app.history_scroll_animation else {
                let fingerprint = history_content_fingerprint(app, self.dpi, self.language);
                if let Some(scene) = self.composition.as_mut() {
                    if let Err(error) = scene.history_scroll_overlay.hide() {
                        log_internal_failure("history.settled_overlay_hide_failed", &error);
                    }
                }
                self.history_scroll_overlay_failure = None;
                if self.history_content_fingerprint == Some(fingerprint) {
                    return false;
                }

                // Keep a CPU snapshot for the one-row insertion transition,
                // but leave settled rows to the base frame. The scroll layer
                // can be transparent on some Composition surfaces even when
                // its hit-test state is valid.
                return match self.rasterize_history_scroll_snapshot(
                    app,
                    app.scroll_offset.max(0.0),
                    HISTORY_HEIGHT as f32,
                ) {
                    Ok((pixels, size)) => {
                        self.history_content_pixels = Some((pixels, size));
                        self.history_content_fingerprint = Some(fingerprint);
                        false
                    }
                    Err(error) => {
                        self.history_content_pixels = None;
                        self.history_content_fingerprint = None;
                        log_internal_failure("history.scroll_snapshot_failed", &error);
                        false
                    }
                };
            };
            if self.history_scroll_overlay_failure == Some(animation.started_at) {
                return false;
            }
            if let Some(scene) = self.composition.as_mut() {
                if scene.history_scroll_overlay.matches(animation.started_at) {
                    return scene
                        .history_scroll_overlay
                        .set_viewport(self.dpi, body_top)
                        .is_ok();
                }
            }

            let now = Instant::now();
            let low = animation.from_offset.min(animation.to_offset).max(0.0);
            let high = animation.from_offset.max(animation.to_offset).max(0.0);
            let content_height = HISTORY_HEIGHT as f32 + (high - low);
            // Normal wheel gestures need at most a little more than one viewport.
            // Bound allocation for unusual system wheel settings; the Direct2D
            // path remains the safe fallback for unusually large jumps.
            if !content_height.is_finite() || content_height > HISTORY_HEIGHT as f32 * 4.0 {
                self.history_scroll_overlay_failure = Some(animation.started_at);
                return false;
            }

            let result = (|| -> windows::core::Result<()> {
                let (pixels, size) =
                    self.rasterize_history_scroll_snapshot(app, low, content_height)?;
                let (compositor, graphics_device) = {
                    let scene = self.composition.as_ref().ok_or_else(|| {
                        Error::new(
                            windows::core::HRESULT(0x80004005_u32 as i32),
                            "Windows Composition is unavailable for history scrolling",
                        )
                    })?;
                    (
                        scene.compositor.clone(),
                        scene.result_overlay._graphics_device.clone(),
                    )
                };
                let scene = self.composition.as_mut().ok_or_else(|| {
                    Error::new(
                        windows::core::HRESULT(0x80004005_u32 as i32),
                        "Windows Composition was released before history animation",
                    )
                })?;
                scene
                    .history_scroll_overlay
                    .set_viewport(self.dpi, body_top)?;
                scene.history_scroll_overlay.upload_and_start(
                    &compositor,
                    &graphics_device,
                    &pixels,
                    size,
                    content_height,
                    low,
                    animation,
                    now,
                )
            })();

            match result {
                Ok(()) => {
                    self.history_scroll_overlay_failure = None;
                    true
                }
                Err(error) => {
                    if let Some(scene) = self.composition.as_mut() {
                        let _ = scene.history_scroll_overlay.hide();
                    }
                    self.history_content_pixels = None;
                    self.history_content_fingerprint = None;
                    self.history_scroll_overlay_failure = Some(animation.started_at);
                    log_internal_failure("history.scroll_composition_failed", &error);
                    false
                }
            }
        }
    }
    pub(super) fn history_scroll_composition_active(&self) -> bool {
        self.composition
            .as_ref()
            .is_some_and(|scene| scene.history_scroll_overlay.active())
    }

    unsafe fn prepare_history_overlay(
        &mut self,
        app: &AppState,
        body_top: f32,
        now: Instant,
    ) -> bool {
        let transition = app.history_transition.filter(|transition| {
            matches!(
                transition.event,
                HistoryMutationEvent::Insert { index: 0, .. }
            ) && now.saturating_duration_since(transition.started_at) < HISTORY_INSERT_TRANSITION
        });
        let Some(transition) = transition else {
            if let Some(scene) = self.composition.as_mut() {
                let _ = scene.history_overlay.hide();
            }
            self.history_overlay_failure_transition = None;
            return false;
        };
        if app.history_scroll_animation.is_some() {
            self.history_overlay_failure_transition = Some(transition.started_at);
            return false;
        }
        let key = HistoryCompositionKey {
            started_at: transition.started_at,
            scroll_offset_bits: app.scroll_offset.to_bits(),
            hovered_row: app.hovered_row,
            theme_generation: app.theme_generation,
            edge: app.arrow_edge,
        };
        let (matches, stale_transition) = self
            .composition
            .as_ref()
            .map(|scene| {
                (
                    scene.history_overlay.matches_key(key),
                    scene.history_overlay.has_transition(transition.started_at),
                )
            })
            .unwrap_or_default();
        if matches {
            return true;
        }
        if stale_transition {
            if let Some(scene) = self.composition.as_mut() {
                let _ = scene.history_overlay.hide();
            }
            self.history_overlay_failure_transition = Some(transition.started_at);
            return false;
        }
        if self.history_overlay_failure_transition == Some(transition.started_at) {
            return false;
        }

        let result = (|| -> windows::core::Result<()> {
            let row_pixels = unsafe { self.rasterize_history_insert_row(app)? };
            let first_insert = matches!(
                transition.event,
                HistoryMutationEvent::Insert {
                    index: 0,
                    previous_count: 0,
                }
            );
            let (previous_pixels, previous_size) =
                if let Some((pixels, size)) = self.history_content_pixels.as_ref() {
                    (pixels.as_slice(), *size)
                } else if first_insert {
                    (
                        &[][..],
                        D2D_SIZE_U {
                            width: 1,
                            height: 1,
                        },
                    )
                } else {
                    return Err(Error::new(
                        windows::core::HRESULT(0x80004005_u32 as i32),
                        "The history transition requires the previous Composition snapshot",
                    ));
                };
            let scene = self.composition.as_mut().ok_or_else(|| {
                Error::new(
                    windows::core::HRESULT(0x80004005_u32 as i32),
                    "The history transition requires Windows Composition",
                )
            })?;
            unsafe {
                scene.history_overlay.capture_and_animate(
                    &scene.compositor,
                    previous_pixels,
                    previous_size,
                    &row_pixels,
                    body_top,
                    self.dpi,
                    transition,
                    key,
                    now,
                )
            }
        })();
        match result {
            Ok(()) => {
                self.history_overlay_failure_transition = None;
                true
            }
            Err(error) => {
                if let Some(scene) = self.composition.as_mut() {
                    let _ = scene.history_overlay.hide();
                }
                self.history_overlay_failure_transition = Some(transition.started_at);
                log_internal_error("history.composition_update_failed", Some(error.code().0));
                false
            }
        }
    }

    /// # Safety
    /// The renderer's COM resources must remain valid on their owning UI
    /// thread, and no other thread may draw through this renderer concurrently.
    pub(super) unsafe fn draw(
        &mut self,
        app: &AppState,
        kind: WindowKind,
    ) -> windows::core::Result<bool> {
        // SAFETY: Renderer construction and the window dispatch path preserve
        // COM thread affinity and resource lifetime across this synchronous frame.
        unsafe {
            self.refresh_theme_if_needed(app);
            self.refresh_language_if_needed();
            let body_top = if app.arrow_edge == ArrowEdge::Top {
                POPUP_ARROW_HEIGHT as f32
            } else {
                0.0
            };
            self.feedback_composition_enabled = false;
            if kind == WindowKind::Main {
                if let Some(scene) = self.composition.as_mut() {
                    let feedback_state = match &app.phase {
                        MainPhase::Error { message, .. } => FeedbackState::Error(message),
                        MainPhase::Timeout { .. } => FeedbackState::Timeout,
                        _ => FeedbackState::Hidden,
                    };
                    match scene.update_feedback(
                        &self.write_factory,
                        feedback_state,
                        app.theme,
                        body_top,
                        self.dpi,
                    ) {
                        Ok(()) => {
                            self.feedback_composition_enabled = true;
                            self.feedback_composition_failure_reported = false;
                        }
                        Err(error) => {
                            if !self.feedback_composition_failure_reported {
                                log_internal_failure(
                                    "graphics.feedback_composition_failed",
                                    &error,
                                );
                                self.feedback_composition_failure_reported = true;
                            }
                        }
                    }
                }
            }
            let popup_outline = if kind == WindowKind::Main {
                Some(self.popup_outline(app)?)
            } else {
                None
            };
            if let (Some(scene), Some(outline)) =
                (self.composition.as_mut(), popup_outline.as_ref())
            {
                scene.update_popup_clip(outline, app.arrow_edge, app.arrow_center)?;
            }
            let header_geometry = if kind == WindowKind::Main && self.composition.is_some() {
                Some(self.composition_header(app)?)
            } else {
                None
            };
            let composition_header_active = if let (Some(scene), Some(geometry)) =
                (self.composition.as_mut(), header_geometry.as_ref())
            {
                let center = popup_outline_center(app.arrow_center);
                let colors = header_gradient_colors(app.theme, &app.phase, app.arrow_edge);
                match scene.update_header_fill(
                    geometry,
                    (app.arrow_edge, center.to_bits()),
                    colors,
                    body_top,
                ) {
                    Ok(()) => true,
                    Err(error) => {
                        log_internal_failure("graphics.header_update_failed", &error);
                        false
                    }
                }
            } else {
                false
            };
            let (settings_icon_visible, cancel_icon_visible) = match &app.phase {
                MainPhase::Ready | MainPhase::Matched { .. } | MainPhase::Error { .. } => {
                    (true, false)
                }
                MainPhase::Starting { .. }
                | MainPhase::Cancelling { .. }
                | MainPhase::Listening { .. } => (false, true),
                MainPhase::NoMatch { .. }
                | MainPhase::Offline { .. }
                | MainPhase::Timeout { .. } => (false, false),
            };
            self.header_controls_composition_enabled =
                if let Some(scene) = self.composition.as_mut() {
                    match scene.update_header_controls(
                        settings_icon_visible,
                        cancel_icon_visible,
                        app.arrow_edge,
                        body_top,
                        self.dpi,
                    ) {
                        Ok(()) => true,
                        Err(error) => {
                            log_internal_failure("graphics.header_controls_failed", &error);
                            false
                        }
                    }
                } else {
                    false
                };
            let now = Instant::now();
            let first_history_insert_fade = app.history_transition.filter(|transition| {
                matches!(
                    transition.event,
                    HistoryMutationEvent::Insert {
                        index: 0,
                        previous_count: 0,
                    }
                ) && history_first_insert_progress(Some(*transition), now)
                    .is_some_and(|progress| progress < 1.0)
            });
            let composition_skeleton_active = if kind == WindowKind::Main {
                self.composition
                    .as_mut()
                    .map(|scene| {
                        let visible = app.history.is_empty();
                        match scene.update_skeleton_visibility(
                            visible,
                            first_history_insert_fade,
                            now,
                        ) {
                            Ok(active) => active,
                            Err(error) => {
                                log_internal_failure("history.placeholder_update_failed", &error);
                                false
                            }
                        }
                    })
                    .unwrap_or(false)
            } else {
                false
            };
            let (history_rows_ready, history_text_ready) = if kind == WindowKind::Main {
                let rows_ready = self.prepare_history_rows_overlay(app, body_top, now);
                let text_ready = self.prepare_history_text_overlay(app, now);
                (rows_ready, text_ready)
            } else {
                (false, false)
            };
            if history_rows_ready != history_text_ready {
                if let Some(scene) = self.composition.as_mut() {
                    if history_rows_ready {
                        let _ = scene.history_rows.hide();
                    }
                    if history_text_ready {
                        let _ = scene.history_text_overlay.hide();
                    }
                }
            }
            let history_rows_composition_active = history_rows_ready && history_text_ready;
            self.history_rows_composition_enabled = history_rows_composition_active;
            self.history_text_composition_enabled = history_rows_composition_active;
            let history_insert_composition_active =
                kind == WindowKind::Main && self.prepare_history_overlay(app, body_top, now);
            let history_scroll_composition_active =
                kind == WindowKind::Main && self.prepare_history_scroll_overlay(app, body_top);
            let history_composition_active = history_rows_composition_active
                || history_insert_composition_active
                || history_scroll_composition_active;
            let panel_top = if kind == WindowKind::Main {
                match &app.phase {
                    MainPhase::Matched { .. }
                    | MainPhase::NoMatch { .. }
                    | MainPhase::Offline { .. } => {
                        result_panel_top_at(&app.phase, body_top, Instant::now())
                    }
                    _ => None,
                }
            } else {
                None
            };
            let overlay_key = (kind == WindowKind::Main)
                .then(|| self.result_overlay_content_key(app, app.arrow_edge))
                .flatten();
            if panel_top.is_some() {
                if let Some(key) = overlay_key.as_ref() {
                    if self.result_panel_bitmap_failure_key.as_ref() != Some(key)
                        && self.cached_result_panel_bitmap(key).is_none()
                    {
                        match self.ensure_result_panel_bitmap(app, key) {
                            Ok(()) => self.result_panel_bitmap_failure_key = None,
                            Err(error) => {
                                self.result_panel_bitmap_failure_key = Some(key.clone());
                                log_internal_error(
                                    "result.bitmap_cache_failed",
                                    Some(error.code().0),
                                );
                            }
                        }
                    }
                }
            }
            let result_panel_cache = overlay_key.as_ref().and_then(|key| {
                self.result_panel_bitmap
                    .as_ref()
                    .filter(|cached| cached.key == *key)
            });
            let result_panel_bitmap = result_panel_cache.map(|cached| cached.bitmap.clone());
            let result_panel_pixels = result_panel_cache.map(|cached| Arc::clone(&cached.pixels));
            let overlay_motion = (kind == WindowKind::Main)
                .then(|| result_overlay_motion_animation(&app.phase, Instant::now()))
                .flatten();
            let overlay_motion_key = overlay_motion.as_ref().map(|motion| motion.key.clone());
            let overlay_motion_changed = COMPOSITION_RESULT_CARD_ENABLED
                && self.result_overlay_motion_key != overlay_motion_key;
            if kind == WindowKind::Main
                && self.result_overlay_failure_key.is_some()
                && (panel_top.is_none()
                    || self.composition.is_none()
                    || !result_overlay_failure_matches(
                        self.result_overlay_failure_key.as_ref(),
                        overlay_key.as_ref(),
                    ))
            {
                self.result_overlay_failure_key = None;
                self.result_overlay_failure_reported = false;
            }
            let overlay_failure_latched = kind == WindowKind::Main
                && result_overlay_failure_matches(
                    self.result_overlay_failure_key.as_ref(),
                    overlay_key.as_ref(),
                );
            let composition_cache_ready = COMPOSITION_RESULT_CARD_ENABLED
                && self.composition.is_some()
                && result_panel_pixels.is_some()
                && panel_top.is_some()
                && !overlay_failure_latched;
            let composition_frame_fallback = composition_frame_fallback_required(
                &app.phase,
                !app.history.is_empty(),
                first_history_insert_fade.is_some(),
                composition_header_active,
                self.header_controls_composition_enabled,
                composition_skeleton_active,
                history_composition_active,
                self.status_text_composition_enabled,
                self.feedback_composition_enabled,
                panel_top.is_none() || composition_cache_ready,
            );
            let composition_cache_hit = composition_cache_ready
                && overlay_key
                    .as_ref()
                    .is_some_and(|key| self.result_overlay_content_key.as_ref() == Some(key));
            // The Composition surface contains the unmasked card pixels; the
            // shared scene root supplies the popup's outer antialiased clip.
            let result_panel_draw_top = result_panel_draw_top(panel_top, composition_cache_ready);
            if let Some(scene) = self.composition.as_mut() {
                scene.set_base_frame_visible(composition_frame_fallback)?;
            }
            if composition_frame_fallback {
                self.draw_on_composition_frame(|renderer| {
                    let clear = d2d_color(0, 0, 0, 0.0);
                    renderer.target.Clear(Some(&clear));
                    let draw_result = match kind {
                        WindowKind::Main => renderer.draw_main(
                            app,
                            composition_header_active,
                            composition_skeleton_active,
                            result_panel_draw_top,
                            history_insert_composition_active,
                            history_scroll_composition_active,
                            result_panel_bitmap.as_ref(),
                        ),
                    };
                    draw_result
                })?;
            }
            if kind == WindowKind::Main {
                let mut overlay_error = None;
                let mut overlay_update_failed = false;
                if let Some(scene) = self.composition.as_mut() {
                    let overlay_update = if !COMPOSITION_RESULT_CARD_ENABLED {
                        if self.result_overlay_content_key.is_some()
                            || self.result_overlay_motion_key.is_some()
                        {
                            scene.result_overlay.hide()
                        } else {
                            Ok(())
                        }
                    } else if overlay_failure_latched {
                        Ok(())
                    } else if result_panel_pixels.is_some() {
                        scene.update_result_overlay(
                            result_panel_pixels.as_deref(),
                            (composition_cache_ready && !composition_cache_hit).then_some(body_top),
                            panel_top,
                            body_top,
                            self.dpi,
                            app.arrow_edge,
                            overlay_motion.as_ref(),
                            overlay_motion_changed,
                        )
                    } else {
                        scene.update_result_overlay(
                            None,
                            None,
                            None,
                            body_top,
                            self.dpi,
                            app.arrow_edge,
                            None,
                            overlay_motion_changed,
                        )
                    };
                    match overlay_update {
                        Ok(()) => {
                            if overlay_failure_latched {
                                self.result_overlay_content_key = None;
                                self.result_overlay_motion_key = None;
                            } else {
                                self.result_overlay_failure_key = None;
                                self.result_overlay_content_key = if composition_cache_ready {
                                    panel_top.and(overlay_key.clone())
                                } else {
                                    None
                                };
                                self.result_overlay_motion_key = if COMPOSITION_RESULT_CARD_ENABLED
                                {
                                    overlay_motion_key.clone()
                                } else {
                                    None
                                };
                            }
                        }
                        Err(error) => {
                            // The cached card surface failed to update. Redraw
                            // the card into the Composition base frame so it
                            // stays visible while the fallback path is active.
                            let _ = scene.result_overlay.hide();
                            self.result_overlay_content_key = None;
                            self.result_overlay_failure_key = overlay_key.clone();
                            self.result_overlay_motion_key = None;
                            overlay_update_failed = true;
                            overlay_error = Some(error);
                        }
                    }
                    // Clip tagging visuals at the fallback card's moving top edge;
                    // hiding the full group made the gear and button disappear
                    // until the card had completely left the header.
                    let fallback_panel_top = if COMPOSITION_RESULT_CARD_ENABLED {
                        result_overlay_failure_matches(
                            self.result_overlay_failure_key.as_ref(),
                            overlay_key.as_ref(),
                        )
                        .then_some(panel_top)
                        .flatten()
                    } else {
                        panel_top
                    };
                    if let Err(error) =
                        scene.set_result_fallback_tagging_clip(fallback_panel_top, body_top)
                    {
                        if overlay_error.is_none() {
                            overlay_error =
                                Some(overlay_surface_error("FallbackTaggingClip", error));
                        }
                    }
                } else {
                    self.result_overlay_content_key = None;
                    self.result_overlay_failure_key = None;
                    self.result_overlay_motion_key = None;
                }
                if overlay_update_failed {
                    self.redraw_main_dynamic_fallback(
                        app,
                        composition_header_active,
                        composition_skeleton_active,
                        panel_top,
                        history_insert_composition_active,
                        history_scroll_composition_active,
                    )?;
                }
                if let Some(error) = overlay_error {
                    if !self.result_overlay_failure_reported {
                        log_internal_error("result.overlay_update_failed", Some(error.code().0));
                        self.result_overlay_failure_reported = true;
                    }
                } else {
                    self.result_overlay_failure_reported = false;
                }
            }
            Ok(history_composition_active
                && (first_history_insert_fade.is_none() || composition_skeleton_active))
        }
    }

    /// Draw a full UI frame directly into the CompositionDrawingSurface.
    /// The returned device context is valid only until the paired EndDraw.
    ///
    /// # Safety
    /// Must run on the Composition scene's owning UI STA.
    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_on_composition_frame(
        &mut self,
        draw: impl FnOnce(&mut Self) -> windows::core::Result<()>,
    ) -> windows::core::Result<()> {
        let drawing = self.composition.as_ref().ok_or_else(|| {
            Error::new(
                windows::core::HRESULT(0x80004005u32 as i32),
                "The analysis UI has no Composition drawing surface",
            )
        })?;
        // SAFETY: Composition drawing is performed on the scene's creating UI STA.
        let drawing = unsafe { drawing.begin_frame_draw()? };
        let context = drawing.context();
        unsafe {
            context.SetDpi(self.dpi as f32, self.dpi as f32);
            let offset = drawing.offset();
            let pixels_to_dips = 96.0 / self.dpi as f32;
            context.SetTransform(&Matrix3x2 {
                M11: 1.0,
                M22: 1.0,
                M31: offset.x as f32 * pixels_to_dips,
                M32: offset.y as f32 * pixels_to_dips,
                ..Default::default()
            });
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        let previous_target = self.target.clone();
        self.target = context.cast()?;
        let draw_result = draw(self);
        self.target = previous_target;
        // SAFETY: This method owns the successful BeginDraw and closes the
        // surface before returning or propagating a rendering error.
        let end_result = unsafe { drawing.end() };
        draw_result?;
        end_result
    }

    unsafe fn redraw_main_dynamic_fallback(
        &mut self,
        app: &AppState,
        composition_header_active: bool,
        composition_skeleton_active: bool,
        panel_top: Option<f32>,
        history_insert_composition_active: bool,
        history_scroll_composition_active: bool,
    ) -> windows::core::Result<()> {
        // SAFETY: This runs synchronously on the renderer's owning UI thread.
        unsafe {
            if let Some(scene) = self.composition.as_mut() {
                scene.set_base_frame_visible(true)?;
            }
            let result_panel_bitmap = self
                .result_overlay_content_key(app, app.arrow_edge)
                .and_then(|key| self.cached_result_panel_bitmap(&key))
                .cloned();
            self.draw_on_composition_frame(|renderer| {
                let clear = d2d_color(0, 0, 0, 0.0);
                renderer.target.Clear(Some(&clear));
                renderer.draw_main(
                    app,
                    composition_header_active,
                    composition_skeleton_active,
                    panel_top,
                    history_insert_composition_active,
                    history_scroll_composition_active,
                    result_panel_bitmap.as_ref(),
                )
            })
        }
    }

    pub(super) fn set_popup_opacity(&mut self, opacity: u8) -> windows::core::Result<()> {
        if let Some(scene) = self.composition.as_mut() {
            scene.root.SetOpacity(f32::from(opacity) / 255.0)?;
        }
        Ok(())
    }

    pub(super) fn update_composition(
        &mut self,
        snapshot: AnimationSnapshot,
    ) -> windows::core::Result<()> {
        if let Some(scene) = self.composition.as_mut() {
            match scene.update(snapshot) {
                Ok(()) => self.status_text_composition_enabled = true,
                Err(error) => {
                    let _ = scene.hide_status_text();
                    self.status_text_composition_enabled = false;
                    return Err(error);
                }
            }
        } else {
            self.status_text_composition_enabled = false;
        }
        Ok(())
    }

    pub(super) fn start_startup_logo(&mut self) -> windows::core::Result<bool> {
        let Some(scene) = self.composition.as_mut() else {
            return Ok(true);
        };
        scene.start_startup_logo()?;
        Ok(scene.startup_logo_complete())
    }

    pub(super) fn startup_logo_incomplete(&self) -> bool {
        self.composition
            .as_ref()
            .is_some_and(|scene| !scene.startup_logo_complete())
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn fill_rect(&self, area: D2D_RECT_F, brush: &ID2D1SolidColorBrush) {
        // SAFETY: The target and brush are owned COM interfaces used only on
        // this renderer's UI thread; `area` remains live through the call.
        unsafe { self.target.FillRectangle(&area, brush) };
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn fill_gradient_rect(
        &self,
        area: &D2D_RECT_F,
        brush: &ID2D1LinearGradientBrush,
        top: f32,
    ) -> windows::core::Result<()> {
        // SAFETY: The brush/target belong to this renderer and the borrowed
        // rectangle/transform values stay alive for each synchronous COM call.
        unsafe {
            brush.SetTransform(&gradient_origin_transform(top));
            self.target.FillRectangle(area, brush);
            brush.SetTransform(&gradient_origin_transform(0.0));
        }
        Ok(())
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn fill_gradient_geometry(
        &self,
        geometry: &ID2D1Geometry,
        brush: &ID2D1LinearGradientBrush,
        top: f32,
    ) -> windows::core::Result<()> {
        // SAFETY: The geometry, brush, and target are live COM references owned
        // by this renderer and are used synchronously on its UI thread.
        unsafe {
            brush.SetTransform(&gradient_origin_transform(top));
            self.target.FillGeometry(geometry, brush, None);
            brush.SetTransform(&gradient_origin_transform(0.0));
        }
        Ok(())
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn text(
        &self,
        value: &str,
        area: D2D_RECT_F,
        format: &IDWriteTextFormat,
        brush: &ID2D1SolidColorBrush,
    ) {
        if value.is_empty() {
            return;
        }
        let content: Vec<u16> = value.encode_utf16().collect();
        // SAFETY: UTF-16 storage, text format, rectangle, brush, and target all
        // remain valid for the synchronous Direct2D DrawText call.
        unsafe {
            self.target.DrawText(
                &content,
                format,
                &area,
                brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn with_result_header_clip(
        &self,
        body_top: f32,
        draw: impl FnOnce() -> windows::core::Result<()>,
    ) -> windows::core::Result<()> {
        // SAFETY: The renderer's target is inside an active draw session. The
        // clip rectangle is stack-owned through Push, and Pop balances Push even
        // when the drawing closure reports an error.
        unsafe {
            self.target.PushAxisAlignedClip(
                &rect(
                    0.0,
                    body_top,
                    CONTENT_WIDTH as f32,
                    body_top + TOP_HEIGHT as f32,
                ),
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            let result = draw();
            self.target.PopAxisAlignedClip();
            result
        }
    }

    #[allow(clippy::too_many_arguments)] // These flags and snapshots describe independent overlay states for one draw pass.
    unsafe fn draw_main(
        &self,
        app: &AppState,
        composition_header_active: bool,
        composition_skeleton_active: bool,
        result_panel_draw_top: Option<f32>,
        history_insert_composition_active: bool,
        history_scroll_composition_active: bool,
        result_panel_bitmap: Option<&ID2D1Bitmap>,
    ) -> windows::core::Result<()> {
        // SAFETY: The caller has begun a draw pass on this renderer's UI-thread
        // target; every brush, geometry, bitmap, and layer is renderer-owned or
        // borrowed from AppState for the duration of this synchronous pass.
        unsafe {
            let arrow_top = app.arrow_edge == ArrowEdge::Top;
            let body_top = if arrow_top {
                POPUP_ARROW_HEIGHT as f32
            } else {
                0.0
            };
            let body_bottom = body_top + CONTENT_HEIGHT as f32;
            let bg = if app.theme == Theme::Light {
                &self.palette.white
            } else {
                &self.palette.black
            };

            // Composition supplies the rounded popup fill below this
            // transparent frame. Preserve the Direct2D fill only when the
            // Composition scene could not be created, so the fallback remains
            // opaque and visually complete.
            if self.composition.is_none() {
                self.target.FillRectangle(
                    &rect(0.0, 0.0, CONTENT_WIDTH as f32, MAIN_WINDOW_HEIGHT as f32),
                    bg,
                );
            }
            if !composition_header_active {
                match app.phase {
                    // UI-156: the tagging view owns this gradient from its initial
                    // Ready state onward. Listening and Auto use the same colors;
                    // result and NoMatch panels are separate overlays below.
                    MainPhase::Ready
                    | MainPhase::Starting { .. }
                    | MainPhase::Cancelling { .. }
                    | MainPhase::Error { .. }
                    | MainPhase::Timeout { .. }
                    | MainPhase::Matched { .. } => {
                        if header_fill_scope(app.arrow_edge) == HeaderFillScope::HeaderAndArrow {
                            self.fill_gradient_geometry(
                                &self.popup_header(app)?,
                                &self.palette.listening,
                                body_top,
                            )?;
                        } else {
                            self.fill_gradient_rect(
                                &rect(
                                    0.0,
                                    body_top,
                                    CONTENT_WIDTH as f32,
                                    body_top + TOP_HEIGHT as f32,
                                ),
                                &self.palette.listening_bottom,
                                body_top,
                            )?;
                        }
                    }
                    MainPhase::Listening { .. } => {
                        if header_fill_scope(app.arrow_edge) == HeaderFillScope::HeaderAndArrow {
                            self.fill_gradient_geometry(
                                &self.popup_header(app)?,
                                &self.palette.listening,
                                body_top,
                            )?;
                        } else {
                            self.fill_gradient_rect(
                                &rect(
                                    0.0,
                                    body_top,
                                    CONTENT_WIDTH as f32,
                                    body_top + TOP_HEIGHT as f32,
                                ),
                                &self.palette.listening_bottom,
                                body_top,
                            )?;
                        }
                    }
                    MainPhase::NoMatch { .. } | MainPhase::Offline { .. } => {
                        let result_gradient = if app.arrow_edge == ArrowEdge::Top {
                            &self.palette.result_top
                        } else {
                            &self.palette.result_bottom
                        };
                        if header_fill_scope(app.arrow_edge) == HeaderFillScope::HeaderAndArrow {
                            self.fill_gradient_geometry(
                                &self.popup_header(app)?,
                                result_gradient,
                                body_top,
                            )?;
                        } else {
                            self.fill_gradient_rect(
                                &rect(
                                    0.0,
                                    body_top,
                                    CONTENT_WIDTH as f32,
                                    body_top + TOP_HEIGHT as f32,
                                ),
                                result_gradient,
                                body_top,
                            )?;
                        }
                    }
                }
            }

            let history_top = body_top + TOP_HEIGHT as f32;
            let history_rect = rect(
                0.0,
                history_top,
                CONTENT_WIDTH as f32,
                history_top + HISTORY_HEIGHT as f32,
            );
            let clip = rect(0.0, history_top, CONTENT_WIDTH as f32, body_bottom);
            self.target.PushAxisAlignedClip(
                &clip,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            let now = Instant::now();
            if app.history.is_empty() {
                if !composition_skeleton_active {
                    self.draw_skeleton(history_rect);
                }
            } else if !composition_skeleton_active {
                if let Some(progress) = history_first_insert_progress(app.history_transition, now) {
                    self.draw_skeleton_with_opacity(history_rect, 1.0 - progress);
                }
            }
            self.draw_history(
                app,
                history_top,
                now,
                history_insert_composition_active,
                history_scroll_composition_active,
            )?;
            self.target.PopAxisAlignedClip();

            match &app.phase {
                MainPhase::Ready => self.draw_ready(app, body_top),
                MainPhase::Starting { mode, .. } => {
                    self.draw_capture_pending(body_top, *mode, false);
                    self.draw_cancel_button(body_top, app.arrow_edge);
                }
                MainPhase::Cancelling { mode, .. } => {
                    self.draw_capture_pending(body_top, *mode, true);
                    self.draw_cancel_button(body_top, app.arrow_edge);
                }
                MainPhase::Listening { mode, .. } => {
                    self.draw_listening_status(app, body_top, *mode);
                    self.draw_cancel_button(body_top, app.arrow_edge);
                }
                MainPhase::Matched { ref track, .. } => {
                    // `taggingDidFinish` calls stopTagging before presenting the
                    // independent result card. The ready-state settings control
                    // therefore remains in the background while the card enters,
                    // holds, and slides away; the result overlay covers only the
                    // portion currently occupied by the card.
                    self.draw_ready(app, body_top);
                    if let Some(top) = result_panel_draw_top {
                        self.with_result_header_clip(body_top, || {
                            if let Some(bitmap) = result_panel_bitmap {
                                self.draw_result_panel_bitmap(bitmap, top);
                                self.draw_result_close_icon(top, app.arrow_edge);
                                Ok(())
                            } else {
                                self.draw_result_panel(app, track, top, app.arrow_edge, true)
                            }
                        })?;
                    }
                }
                MainPhase::NoMatch { .. } => {
                    if let Some(top) = result_panel_draw_top {
                        self.with_result_header_clip(body_top, || {
                            if let Some(bitmap) = result_panel_bitmap {
                                self.draw_result_panel_bitmap(bitmap, top);
                                self.draw_result_close_icon(top, app.arrow_edge);
                                Ok(())
                            } else {
                                self.draw_no_match_panel(top, false, app.arrow_edge, true)
                            }
                        })?;
                    }
                }
                MainPhase::Offline { .. } => {
                    if let Some(top) = result_panel_draw_top {
                        self.with_result_header_clip(body_top, || {
                            if let Some(bitmap) = result_panel_bitmap {
                                self.draw_result_panel_bitmap(bitmap, top);
                                self.draw_result_close_icon(top, app.arrow_edge);
                                Ok(())
                            } else {
                                self.draw_no_match_panel(top, true, app.arrow_edge, true)
                            }
                        })?;
                    }
                }
                MainPhase::Error { ref message, .. } => {
                    self.draw_ready(app, body_top);
                    if !self.feedback_composition_enabled {
                        self.draw_error_banner(message, body_top);
                    }
                }
                MainPhase::Timeout { .. } => {
                    if !self.feedback_composition_enabled {
                        self.draw_timeout_dialog(body_top);
                    }
                }
            }
            Ok(())
        }
    }

    /// Returns one cached union geometry for the rounded panel and its tray
    /// arrow. A single outer contour keeps the translucent DWM edge continuous
    /// and avoids independently rasterized edges where the arrow meets panel.
    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn popup_outline(&self, app: &AppState) -> windows::core::Result<ID2D1Geometry> {
        // SAFETY: The Direct2D factory is owned by this UI-thread renderer and
        // the resulting geometry is retained as a reference-counted COM object.
        unsafe {
            let center = popup_outline_center(app.arrow_center);
            let key = (app.arrow_edge, center.to_bits());
            if let Some((edge, center_bits, geometry)) = self.popup_outline.borrow().as_ref() {
                if *edge == key.0 && *center_bits == key.1 {
                    return Ok(geometry.clone());
                }
            }
            let geometry = create_popup_outline_geometry(&self.factory, app.arrow_edge, center)?;
            *self.popup_outline.borrow_mut() = Some((key.0, key.1, geometry.clone()));
            Ok(geometry)
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn popup_header(&self, app: &AppState) -> windows::core::Result<ID2D1Geometry> {
        // SAFETY: Path geometry/sink objects are created from this renderer's
        // live UI-thread factory, and every borrowed point remains live through
        // its synchronous COM call; the sink is closed before return.
        unsafe {
            let half = 10.0f32;
            let center = app
                .arrow_center
                .clamp(half + 4.0, CONTENT_WIDTH as f32 - half - 4.0);
            let key = (app.arrow_edge, center.to_bits());
            if let Some((edge, center_bits, geometry)) = self.popup_header.borrow().as_ref() {
                if *edge == key.0 && *center_bits == key.1 {
                    return Ok(geometry.clone());
                }
            }

            let body_top = if app.arrow_edge == ArrowEdge::Top {
                POPUP_ARROW_HEIGHT as f32
            } else {
                0.0
            };
            let header = self.factory.CreatePathGeometry()?;
            let header_sink = header.Open()?;
            header_sink.BeginFigure(
                Vector2 {
                    X: 0.0,
                    Y: body_top,
                },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            header_sink.AddLine(Vector2 {
                X: CONTENT_WIDTH as f32,
                Y: body_top,
            });
            header_sink.AddLine(Vector2 {
                X: CONTENT_WIDTH as f32,
                Y: body_top + TOP_HEIGHT as f32,
            });
            header_sink.AddLine(Vector2 {
                X: 0.0,
                Y: body_top + TOP_HEIGHT as f32,
            });
            header_sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            header_sink.Close()?;

            // Merge the colored header and arrow so their shared edge is
            // rasterized only once. The popup layer applies the outer contour once.
            let header_with_arrow =
                if header_fill_scope(app.arrow_edge) == HeaderFillScope::HeaderAndArrow {
                    let arrow = self.popup_arrow_geometry(app.arrow_edge, center)?;
                    self.combine_geometry(&header, &arrow, D2D1_COMBINE_MODE_UNION)?
                } else {
                    header.cast()?
                };
            *self.popup_header.borrow_mut() = Some((key.0, key.1, header_with_arrow.clone()));
            Ok(header_with_arrow)
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn composition_header(&self, app: &AppState) -> windows::core::Result<ID2D1Geometry> {
        // SAFETY: Both cached geometries and the factory belong to this
        // renderer on its creating UI thread; the returned COM reference owns
        // the completed intersection geometry.
        unsafe {
            let center = popup_outline_center(app.arrow_center);
            let key = (app.arrow_edge, center.to_bits());
            if let Some((edge, center_bits, geometry)) = self.composition_header.borrow().as_ref() {
                if *edge == key.0 && *center_bits == key.1 {
                    return Ok(geometry.clone());
                }
            }
            let header = self.popup_header(app)?;
            let outline = self.popup_outline(app)?;
            let geometry = self.combine_geometry(&header, &outline, D2D1_COMBINE_MODE_INTERSECT)?;
            *self.composition_header.borrow_mut() = Some((key.0, key.1, geometry.clone()));
            Ok(geometry)
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn popup_arrow_geometry(
        &self,
        edge: ArrowEdge,
        center: f32,
    ) -> windows::core::Result<ID2D1Geometry> {
        // SAFETY: The factory belongs to this renderer and the helper closes
        // its geometry sink before returning an owned COM geometry.
        unsafe { create_popup_arrow_geometry(&self.factory, edge, center) }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn combine_geometry(
        &self,
        first: &ID2D1Geometry,
        second: &ID2D1Geometry,
        mode: windows::Win32::Graphics::Direct2D::D2D1_COMBINE_MODE,
    ) -> windows::core::Result<ID2D1Geometry> {
        // SAFETY: All geometries and the factory are live COM references on the
        // same UI thread; the combine sink is closed before its geometry escapes.
        unsafe {
            let combined = self.factory.CreatePathGeometry()?;
            let sink = combined.Open()?;
            first.CombineWithGeometry(second, mode, None, 0.25, &sink)?;
            sink.Close()?;
            combined.cast()
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_ready(&self, app: &AppState, body_top: f32) {
        // SAFETY: These helpers draw into the active renderer target using
        // resources owned by this renderer on its UI thread.
        unsafe {
            self.draw_status_text(app, body_top);
            self.draw_settings_icon(body_top, app.arrow_edge);
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_status_text(&self, app: &AppState, body_top: f32) {
        // SAFETY: The renderer target, brushes, and text formats remain alive
        // for these synchronous drawing calls inside the active D2D draw pass.
        unsafe {
            if self.status_text_composition_enabled {
                return;
            }
            let area = rect(
                8.0,
                body_top + 141.0,
                CONTENT_WIDTH as f32 - 8.0,
                body_top + 160.0,
            );
            let Some(status) = app.status_alternator else {
                self.text(
                    localized_ui_text(UiTextKey::Ready, ui_language()),
                    area,
                    &self.text.styles.centered_title,
                    &self.palette.white_ink,
                );
                return;
            };
            let language = ui_language();
            let (first, second) = match status.cycle {
                StatusCycle::Ready => (
                    localized_ui_text(UiTextKey::Ready, language),
                    localized_ui_text(UiTextKey::AutoStartStatus, language),
                ),
                StatusCycle::Auto => (
                    localized_ui_text(UiTextKey::AutoOn, language),
                    localized_ui_text(UiTextKey::AutoTurnOff, language),
                ),
            };
            let current = if status.first { first } else { second };
            let Some(started_at) = status.transition_started_at else {
                self.text(
                    current,
                    area,
                    &self.text.styles.centered_title,
                    &self.palette.white_ink,
                );
                return;
            };
            let progress = status_text_progress(started_at, Instant::now());
            let previous = if status.first { second } else { first };
            let line_height = area.bottom - area.top;
            self.target.PushAxisAlignedClip(
                &area,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            self.text(
                previous,
                rect(
                    area.left,
                    area.top - line_height * progress,
                    area.right,
                    area.bottom - line_height * progress,
                ),
                &self.text.styles.centered_title,
                &self.palette.white_ink,
            );
            self.text(
                current,
                rect(
                    area.left,
                    area.top + line_height * (1.0 - progress),
                    area.right,
                    area.bottom + line_height * (1.0 - progress),
                ),
                &self.text.styles.centered_title,
                &self.palette.white_ink,
            );
            self.target.PopAxisAlignedClip();
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_listening_status(&self, app: &AppState, body_top: f32, mode: CaptureMode) {
        // SAFETY: The active renderer target, brush, and text formats are owned
        // by this renderer and remain live during this UI-thread draw pass.
        unsafe {
            if mode == CaptureMode::Auto {
                self.draw_status_text(app, body_top);
                return;
            }
            if self.status_text_composition_enabled {
                return;
            }
            self.text(
                localized_ui_text(UiTextKey::Listening, ui_language()),
                rect(
                    8.0,
                    body_top + 141.0,
                    CONTENT_WIDTH as f32 - 8.0,
                    body_top + 160.0,
                ),
                &self.text.styles.centered_title,
                &self.palette.white_ink,
            );
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_capture_pending(&self, body_top: f32, mode: CaptureMode, cancelling: bool) {
        // SAFETY: Draw into this renderer's active target with owned text and brush resources.
        unsafe {
            if self.status_text_composition_enabled {
                return;
            }
            let key = if cancelling {
                UiTextKey::Cancelling
            } else {
                UiTextKey::Starting
            };
            let label = if mode == CaptureMode::Auto && !cancelling {
                "Auto Shazam"
            } else {
                localized_ui_text(key, ui_language())
            };
            self.text(
                label,
                rect(
                    10.0,
                    body_top + 142.0,
                    CONTENT_WIDTH as f32 - 10.0,
                    body_top + 170.0,
                ),
                &self.text.styles.centered_title,
                &self.palette.white_ink,
            );
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_cancel_button(&self, body_top: f32, edge: ArrowEdge) {
        // SAFETY: The target and cached close icon are live COM resources owned
        // by this renderer and used on its UI thread.
        unsafe {
            if self.header_controls_composition_enabled {
                return;
            }
            let [left, top, right, bottom] = native_icon_layout(body_top, edge).cancel_visual;
            let destination = rect(left, top, right, bottom);
            self.target.DrawBitmap(
                &self.white_close_icon,
                Some(&destination),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_settings_icon(&self, body_top: f32, edge: ArrowEdge) {
        // SAFETY: The target and cached settings icon are live COM resources
        // owned by this renderer and used on its UI thread.
        unsafe {
            if self.header_controls_composition_enabled {
                return;
            }
            let [left, top, right, bottom] = native_icon_layout(body_top, edge).settings_visual;
            let destination = rect(left, top, right, bottom);
            self.target.DrawBitmap(
                &self.settings_icon,
                Some(&destination),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_skeleton(&self, history: D2D_RECT_F) {
        // SAFETY: Brushes and target belong to this renderer; each local
        // geometry value is borrowed only for its synchronous drawing call.
        unsafe {
            for top in EMPTY_HISTORY_ROW_TOPS {
                let row_top = history.top + top;
                let art = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                    rect: rect(10.0, row_top + 13.0, 75.0, row_top + 78.0),
                    radiusX: 4.0,
                    radiusY: 4.0,
                };
                self.target
                    .FillRoundedRectangle(&art, &self.palette.skeleton);
                self.fill_rect(
                    rect(85.0, row_top + 25.0, 257.0, row_top + 36.0),
                    &self.palette.skeleton,
                );
                self.fill_rect(
                    rect(85.0, row_top + 45.0, 224.0, row_top + 54.0),
                    &self.palette.skeleton,
                );
                self.fill_rect(
                    rect(85.0, row_top + 63.0, 161.0, row_top + 70.0),
                    &self.palette.skeleton,
                );
                self.fill_rect(
                    rect(
                        10.0,
                        row_top + 92.0,
                        CONTENT_WIDTH as f32 - 10.0,
                        row_top + 93.0,
                    ),
                    &self.palette.separator,
                );
            }
            self.target
                .FillRectangle(&history, &self.palette.empty_overlay);
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_skeleton_with_opacity(&self, history: D2D_RECT_F, opacity: f32) {
        // SAFETY: The renderer owns the target/layer and runs this helper on
        // the serialized UI-thread drawing pass.
        unsafe {
            let opacity = opacity.clamp(0.0, 1.0);
            if opacity >= 1.0 {
                self.draw_skeleton(history);
                return;
            }
            if opacity <= 0.0 {
                return;
            }
            let Some(layer) = self.history_skeleton_layer.as_ref() else {
                self.draw_skeleton(history);
                return;
            };
            let parameters = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS {
                contentBounds: history,
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2 {
                    M11: 1.0,
                    M22: 1.0,
                    ..Default::default()
                },
                opacity,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            self.target.PushLayer(&parameters, layer);
            self.draw_skeleton(history);
            self.target.PopLayer();
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_track_artwork(
        &self,
        app: &AppState,
        track: &Track,
        destination: D2D_RECT_F,
        side: f32,
    ) -> bool {
        // SAFETY: Artwork bytes remain owned by AppState through this call and
        // their pixel dimensions/stride are validated before CreateBitmap.
        // The target and bitmap cache are used on the renderer's UI thread.
        unsafe {
            let Some((source, pixels)) = app.artwork_resources.get(&track.display_id) else {
                return false;
            };
            let Some(row_stride) = artwork_pixels_row_stride(pixels) else {
                return false;
            };
            let mut bitmaps = self.artwork_bitmaps.borrow_mut();
            let replace_cached = bitmaps.get(&track.display_id).is_none_or(|cached| {
                should_replace_cached_artwork(
                    Some((
                        cached.source,
                        cached.width,
                        cached.height,
                        cached.fingerprint,
                    )),
                    *source,
                    pixels.width,
                    pixels.height,
                    pixels.fingerprint,
                )
            });
            if replace_cached {
                let properties = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                };
                let Ok(bitmap) = self.target.CreateBitmap(
                    D2D_SIZE_U {
                        width: pixels.width,
                        height: pixels.height,
                    },
                    Some(pixels.bgra.as_ptr().cast()),
                    row_stride,
                    &properties,
                ) else {
                    return false;
                };
                let bytes = pixels.bgra.len();
                bitmaps.insert(
                    track.display_id,
                    CachedArtworkBitmap {
                        source: *source,
                        width: pixels.width,
                        height: pixels.height,
                        byte_len: bytes,
                        fingerprint: pixels.fingerprint,
                        bitmap,
                    },
                );
                const BITMAP_CACHE_LIMIT: usize = 24 * 1024 * 1024;
                while bitmaps
                    .values()
                    .map(|cached| cached.byte_len)
                    .sum::<usize>()
                    > BITMAP_CACHE_LIMIT
                {
                    let oldest = bitmaps
                        .keys()
                        .copied()
                        .filter(|display_id| *display_id != track.display_id)
                        .min();
                    let Some(oldest) = oldest else { break };
                    bitmaps.remove(&oldest);
                }
            }
            let Some(cached) = bitmaps.get(&track.display_id) else {
                return false;
            };
            let image_rect = aspect_fit_rect(destination, cached.width, cached.height);
            self.draw_artwork_bitmap(&cached.bitmap, destination, image_rect, side)
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_fallback_match_artwork(&self, theme: Theme, frame: D2D_RECT_F) {
        // SAFETY: Both fallback bitmaps and the target are owned by this
        // renderer and remain alive for their synchronous draw call.
        unsafe {
            let Some((light, dark)) = self.fallback_match_artwork.as_ref() else {
                return;
            };
            let bitmap = match theme {
                Theme::Light => light,
                Theme::Dark => dark,
            };
            // CoreUI stores this match placeholder as a 262px @2x image (131pt).
            // NSImageCell uses AspectFit and centers that intrinsic size in the
            // 150pt album-art view; retain the transparent margin and alpha mask.
            let image_rect = fallback_match_artwork_rect(frame);
            let _ = self.draw_artwork_bitmap(bitmap, frame, image_rect, 150.0);
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_artwork_bitmap(
        &self,
        bitmap: &ID2D1Bitmap,
        frame: D2D_RECT_F,
        image_rect: D2D_RECT_F,
        side: f32,
    ) -> bool {
        // SAFETY: The bitmap, mask, layer, and target are reference-counted COM
        // objects owned by this renderer and used on its UI thread; local layer
        // parameters and rectangles outlive each synchronous call.
        unsafe {
            let Some(layer) = self.artwork_layer.as_ref() else {
                return false;
            };
            let mask = &self.artwork_geometries[if side > 100.0 { 0 } else { 1 }].1;
            let parameters = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS {
                contentBounds: frame,
                geometricMask: std::mem::ManuallyDrop::new(Some(mask.clone())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2 {
                    M11: 1.0,
                    M22: 1.0,
                    M31: frame.left,
                    M32: frame.top,
                    ..Default::default()
                },
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            self.target.PushLayer(&parameters, layer);
            self.target.DrawBitmap(
                bitmap,
                Some(&image_rect),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
            self.target.PopLayer();
            true
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_history(
        &self,
        app: &AppState,
        history_top: f32,
        now: Instant,
        insert_composition_active: bool,
        scroll_composition_active: bool,
    ) -> windows::core::Result<()> {
        // SAFETY: The active D2D target and all row resources belong to this
        // UI-thread renderer; AppState/history are borrowed for the draw only.
        unsafe {
            // Render settled rows into the base frame. The dedicated Composition
            // surface owns only an active scroll or insertion transition, so an
            // invisible/stale overlay can never make hit-testable rows disappear.
            if self.history_rows_composition_enabled {
                return Ok(());
            }
            if scroll_composition_active
                || (insert_composition_active && app.history_transition.is_some())
            {
                return Ok(());
            }
            for (index, track) in app.history.iter().enumerate() {
                let top = history_row_top(
                    index,
                    app.history_transition,
                    history_top,
                    app.scroll_offset,
                    now,
                );
                if top + HISTORY_ROW_HEIGHT < history_top
                    || top > history_top + HISTORY_HEIGHT as f32
                {
                    continue;
                }
                self.draw_history_row(
                    app,
                    index,
                    track,
                    top,
                    self.history_text_composition_enabled,
                )?;
            }
            Ok(())
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn draw_history_row(
        &self,
        app: &AppState,
        index: usize,
        track: &Track,
        top: f32,
        suppress_text: bool,
    ) -> windows::core::Result<()> {
        // SAFETY: Track/AppState strings and artwork remain live during the
        // synchronous D2D calls, and all target/brush resources are renderer-owned.
        unsafe {
            let row = rect(0.0, top, CONTENT_WIDTH as f32, top + HISTORY_ROW_HEIGHT);
            let text_metrics = self.text.history_metrics(&self.write_factory, track)?;
            let text_rects = history_text_rects(
                top,
                text_metrics.title.height,
                text_metrics.artist.height,
                text_metrics.date.height,
            );
            if app.hovered_row == Some(index) {
                self.fill_rect(row, &self.palette.skeleton);
            }
            let artwork = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                // UI-144 image padding belongs to primary-action icons, not album art.
                rect: history_artwork_frame(top),
                radiusX: 4.0,
                radiusY: 4.0,
            };
            self.target
                .FillRoundedRectangle(&artwork, &self.palette.result_top);
            let artwork_drawn =
                self.draw_track_artwork(app, track, history_artwork_frame(top), 65.0);
            if !suppress_text && !artwork_drawn {
                self.text(
                    "\u{266b}",
                    history_artwork_frame(top),
                    &self.text.styles.centered_title,
                    &self.palette.white_ink,
                );
            }
            if !suppress_text {
                self.text(
                    &track.title,
                    text_rects.title,
                    &self.text.styles.title,
                    &self.palette.title,
                );
                self.text(
                    &track.artist,
                    text_rects.artist,
                    &self.text.styles.subtitle,
                    &self.palette.subtitle,
                );
                self.text(
                    &track.recognized_date_label,
                    text_rects.date,
                    &self.text.styles.date,
                    &self.palette.subtitle,
                );
            }
            self.fill_rect(
                rect(10.0, top + 88.0, 370.0, top + HISTORY_ROW_HEIGHT),
                &self.palette.separator,
            );
            let _recognized_age = track.recognized_at.elapsed();
            Ok(())
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn rasterize_history_insert_row(
        &mut self,
        app: &AppState,
    ) -> windows::core::Result<Vec<u8>> {
        // SAFETY: The renderer target is UI-thread-affine and the first track
        // remains borrowed for the complete synchronous offscreen raster pass.
        unsafe {
            let track = app.history.first().ok_or_else(|| {
                Error::new(
                    windows::core::HRESULT(0x80070057_u32 as i32),
                    "Cannot rasterize an empty history row",
                )
            })?;
            self.rasterize_history_row(app, 0, track)
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn rasterize_history_row(
        &mut self,
        app: &AppState,
        index: usize,
        track: &Track,
    ) -> windows::core::Result<Vec<u8>> {
        let scale = composition_scale_for_dpi(self.dpi);
        let size = D2D_SIZE_U {
            width: (CONTENT_WIDTH as f32 * scale).ceil() as u32,
            height: (HISTORY_ROW_PITCH * scale).ceil() as u32,
        };
        // SAFETY: The UI thread owns all renderer and Composition resources.
        unsafe {
            self.rasterize_on_composition_device(size, |renderer| {
                renderer.draw_history_row(app, index, track, 0.0, false)
            })
        }
    }

    #[deny(unsafe_op_in_unsafe_fn)]
    unsafe fn rasterize_history_scroll_snapshot(
        &mut self,
        app: &AppState,
        origin_offset: f32,
        content_height: f32,
    ) -> windows::core::Result<(Vec<u8>, D2D_SIZE_U)> {
        let scale = composition_scale_for_dpi(self.dpi);
        let size = D2D_SIZE_U {
            width: (CONTENT_WIDTH as f32 * scale).ceil().max(1.0) as u32,
            height: (content_height * scale).ceil().max(1.0) as u32,
        };
        let visible_end = origin_offset + content_height;
        let first = (origin_offset.max(0.0) / HISTORY_ROW_PITCH).floor() as usize;
        let last = (visible_end.max(0.0) / HISTORY_ROW_PITCH)
            .ceil()
            .min(app.history.len() as f32) as usize;
        // SAFETY: The UI thread owns all renderer and Composition resources.
        let pixels = unsafe {
            self.rasterize_on_composition_device(size, |renderer| {
                for index in first..last {
                    let track = &app.history[index];
                    let row_top = index as f32 * HISTORY_ROW_PITCH - origin_offset;
                    if row_top + HISTORY_ROW_HEIGHT < 0.0 || row_top > content_height {
                        continue;
                    }
                    renderer.draw_history_row(app, index, track, row_top, false)?;
                }
                Ok(())
            })?
        };
        Ok((pixels, size))
    }

    unsafe fn draw_result_panel(
        &self,
        app: &AppState,
        track: &Track,
        top: f32,
        edge: ArrowEdge,
        draw_close_icon: bool,
    ) -> windows::core::Result<()> {
        // SAFETY: The caller is inside an active UI-thread draw pass and all
        // drawing resources are owned by this renderer or borrowed for this pass.
        unsafe {
            let panel = rect(0.0, top, CONTENT_WIDTH as f32, top + TOP_HEIGHT as f32);
            let gradient = if edge == ArrowEdge::Top {
                &self.palette.result_top
            } else {
                &self.palette.result_bottom
            };
            self.fill_gradient_rect(&panel, gradient, top)?;
            let details = self
                .text
                .result_details_metrics(&self.write_factory, track)?;
            let detail_rects =
                result_details_rects(top, edge, details.title_height, details.artist_height);
            // The image view is 150×150pt and clips at radius5. The native
            // placeholder has its own centered 131pt intrinsic image size and
            // alpha, so do not paint an opaque square under it.
            let artwork_frame = result_artwork_rect(top, edge);
            if !self.draw_track_artwork(app, track, artwork_frame, 150.0) {
                self.draw_fallback_match_artwork(app.theme, artwork_frame);
            }
            let details_clip = rect(
                detail_rects.title.left,
                artwork_frame.top,
                detail_rects.title.right,
                artwork_frame.bottom,
            );
            self.target
                .PushAxisAlignedClip(&details_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.text(
                &track.title,
                detail_rects.title,
                &self.text.styles.result_title,
                &self.palette.result_label,
            );
            self.text(
                &track.artist,
                detail_rects.artist,
                &self.text.styles.result_artist,
                &self.palette.result_label,
            );
            self.target.PopAxisAlignedClip();
            if draw_close_icon {
                self.draw_result_close_icon(top, edge);
            }
            Ok(())
        }
    }

    unsafe fn draw_result_panel_bitmap(&self, bitmap: &ID2D1Bitmap, top: f32) {
        // SAFETY: The bitmap and target are live Direct2D objects owned by or
        // borrowed into the current renderer draw pass on its UI thread.
        unsafe {
            let destination = rect(0.0, top, CONTENT_WIDTH as f32, top + TOP_HEIGHT as f32);
            self.target.DrawBitmap(
                bitmap,
                Some(&destination),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    unsafe fn draw_no_match_panel(
        &self,
        top: f32,
        offline: bool,
        edge: ArrowEdge,
        draw_close_icon: bool,
    ) -> windows::core::Result<()> {
        // SAFETY: The caller is inside an active UI-thread draw pass and the
        // target's brushes/text formats remain owned by this renderer.
        unsafe {
            let panel = rect(0.0, top, CONTENT_WIDTH as f32, top + TOP_HEIGHT as f32);
            let gradient = if edge == ArrowEdge::Top {
                &self.palette.result_top
            } else {
                &self.palette.result_bottom
            };
            self.fill_gradient_rect(&panel, gradient, top)?;
            let (title, body) = no_match_copy(offline, ui_language());
            self.text(
                title,
                rect(15.0, top + 55.0, 365.0, top + 84.0),
                &self.text.styles.centered_heavy,
                &self.palette.title,
            );
            self.text(
                body,
                rect(15.0, top + 84.0, 365.0, top + 110.0),
                &self.text.styles.centered_body,
                &self.palette.subtitle,
            );
            let button = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                rect: rect(90.0, top + 120.0, 290.0, top + 150.0),
                radiusX: 16.0,
                radiusY: 16.0,
            };
            self.target
                .FillRoundedRectangle(&button, &self.palette.accent);
            self.text(
                localized_ui_text(UiTextKey::TryAgain, ui_language()),
                rect(90.0, top + 120.0, 290.0, top + 150.0),
                &self.text.styles.button,
                &self.palette.white_ink,
            );
            if draw_close_icon {
                self.draw_result_close_icon(top, edge);
            }
            Ok(())
        }
    }

    unsafe fn draw_result_close_icon(&self, body_top: f32, edge: ArrowEdge) {
        // SAFETY: The close bitmap and Direct2D target remain valid for this
        // synchronous call on the renderer's owning UI thread.
        unsafe {
            let [left, top, right, bottom] = native_icon_layout(body_top, edge).result_close_visual;
            let destination = rect(left, top, right, bottom);
            self.target.DrawBitmap(
                &self.result_close_icon,
                Some(&destination),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    unsafe fn draw_error_banner(&self, message: &str, body_top: f32) {
        // SAFETY: The target and all drawing resources are renderer-owned and
        // the message is borrowed only for this synchronous UI-thread pass.
        unsafe {
            let banner = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                rect: rect(40.0, body_top + 72.0, 340.0, body_top + 105.0),
                radiusX: 8.0,
                radiusY: 8.0,
            };
            self.target
                .FillRoundedRectangle(&banner, &self.palette.button);
            self.text(
                message,
                rect(50.0, body_top + 73.0, 330.0, body_top + 104.0),
                &self.text.styles.centered_body,
                &self.palette.white_ink,
            );
        }
    }

    unsafe fn draw_timeout_dialog(&self, body_top: f32) {
        // SAFETY: All COM drawing resources are valid and UI-thread-affine for
        // the duration of this synchronous dialog render.
        unsafe {
            let (description, dismiss, restart) = timeout_copy(ui_language());
            let dialog = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                rect: rect(24.0, body_top + 48.0, 356.0, body_top + 168.0),
                radiusX: 10.0,
                radiusY: 10.0,
            };
            self.target
                .FillRoundedRectangle(&dialog, &self.palette.white);
            self.text(
                description,
                rect(42.0, body_top + 60.0, 338.0, body_top + 116.0),
                &self.text.styles.centered_body,
                &self.palette.title,
            );
            let restart_button = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                rect: rect(70.0, body_top + 126.0, 190.0, body_top + 160.0),
                radiusX: 7.0,
                radiusY: 7.0,
            };
            self.target
                .FillRoundedRectangle(&restart_button, &self.palette.accent);
            let dismiss_button = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                rect: rect(200.0, body_top + 126.0, 310.0, body_top + 160.0),
                radiusX: 7.0,
                radiusY: 7.0,
            };
            self.target
                .DrawRoundedRectangle(&dismiss_button, &self.palette.subtitle, 1.0, None);
            self.text(
                restart,
                rect(70.0, body_top + 126.0, 190.0, body_top + 160.0),
                &self.text.styles.button,
                &self.palette.white_ink,
            );
            self.text(
                dismiss,
                rect(200.0, body_top + 126.0, 310.0, body_top + 160.0),
                &self.text.styles.button,
                &self.palette.title,
            );
        }
    }
}
