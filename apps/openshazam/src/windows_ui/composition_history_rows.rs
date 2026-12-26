#![deny(unsafe_op_in_unsafe_fn)]

use super::{
    aspect_fit_rect, composition_color, composition_history_viewport_offset, history_scroll_easing,
    history_scroll_offset_at, rect, remaining_cubic_easing, ArtworkPixels, CompositionBorderMode,
    CompositionImage, HistoryScrollAnimation, Theme, Vector2, CONTENT_WIDTH, HISTORY_ARTWORK_LEFT,
    HISTORY_ARTWORK_SIZE, HISTORY_ARTWORK_TOP, HISTORY_HEIGHT, HISTORY_ROW_HEIGHT,
    HISTORY_ROW_PITCH, HISTORY_SCROLL_TRANSITION,
};
use std::{collections::HashMap, time::Instant};
use windows::{
    core::HSTRING,
    Foundation::TimeSpan,
    UI::Composition::{
        CompositionColorBrush, CompositionGeometricClip, CompositionGraphicsDevice,
        CompositionRoundedRectangleGeometry, Compositor, ContainerVisual, SpriteVisual,
    },
};
use windows_numerics::Vector3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ArtworkKey {
    width: u32,
    height: u32,
    fingerprint: u128,
}

pub(super) struct HistoryRowVisualData<'a> {
    pub(super) display_id: u64,
    pub(super) artwork: Option<&'a ArtworkPixels>,
    pub(super) hovered: bool,
}

struct HistoryRowVisual {
    visual: ContainerVisual,
    hover_visual: SpriteVisual,
    hover_brush: CompositionColorBrush,
    hover_visible: bool,
    separator_brush: CompositionColorBrush,
    artwork_frame_brush: CompositionColorBrush,
    _artwork_frame_geometry: CompositionRoundedRectangleGeometry,
    _artwork_clip: CompositionGeometricClip,
    artwork_viewport: ContainerVisual,
    artwork: Option<CompositionImage>,
    artwork_key: Option<ArtworkKey>,
}

impl HistoryRowVisual {
    fn new(compositor: &Compositor, theme: Theme) -> windows::core::Result<Self> {
        let visual = compositor.CreateContainerVisual()?;
        visual.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: HISTORY_ROW_HEIGHT,
        })?;
        visual.SetBorderMode(CompositionBorderMode::Soft)?;

        let hover_brush = compositor.CreateColorBrushWithColor(hover_color(theme))?;
        let hover_visual = compositor.CreateSpriteVisual()?;
        hover_visual.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: HISTORY_ROW_HEIGHT,
        })?;
        hover_visual.SetBrush(&hover_brush)?;
        hover_visual.SetOpacity(0.0)?;

        let separator_brush = compositor.CreateColorBrushWithColor(separator_color(theme))?;
        let separator = compositor.CreateSpriteVisual()?;
        separator.SetSize(Vector2 { X: 360.0, Y: 3.0 })?;
        separator.SetOffset(Vector3 {
            X: 10.0,
            Y: 88.0,
            Z: 0.0,
        })?;
        separator.SetBrush(&separator_brush)?;

        let artwork_frame_brush =
            compositor.CreateColorBrushWithColor(artwork_frame_color(theme))?;
        let artwork_frame_geometry: CompositionRoundedRectangleGeometry =
            compositor.CreateRoundedRectangleGeometry()?;
        artwork_frame_geometry.SetSize(Vector2 {
            X: HISTORY_ARTWORK_SIZE,
            Y: HISTORY_ARTWORK_SIZE,
        })?;
        artwork_frame_geometry.SetCornerRadius(Vector2 { X: 4.0, Y: 4.0 })?;
        artwork_frame_geometry.SetOffset(Vector2 {
            X: HISTORY_ARTWORK_LEFT,
            Y: HISTORY_ARTWORK_TOP,
        })?;
        let artwork_frame_shape =
            compositor.CreateSpriteShapeWithGeometry(&artwork_frame_geometry)?;
        artwork_frame_shape.SetFillBrush(&artwork_frame_brush)?;
        let artwork_frame_visual = compositor.CreateShapeVisual()?;
        artwork_frame_visual.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: HISTORY_ROW_HEIGHT,
        })?;
        artwork_frame_visual
            .Shapes()?
            .Append(&artwork_frame_shape)?;

        let artwork_viewport = compositor.CreateContainerVisual()?;
        artwork_viewport.SetSize(Vector2 {
            X: HISTORY_ARTWORK_SIZE,
            Y: HISTORY_ARTWORK_SIZE,
        })?;
        artwork_viewport.SetOffset(Vector3 {
            X: HISTORY_ARTWORK_LEFT,
            Y: HISTORY_ARTWORK_TOP,
            Z: 0.0,
        })?;
        artwork_viewport.SetBorderMode(CompositionBorderMode::Soft)?;
        let artwork_clip_geometry: CompositionRoundedRectangleGeometry =
            compositor.CreateRoundedRectangleGeometry()?;
        artwork_clip_geometry.SetSize(Vector2 {
            X: HISTORY_ARTWORK_SIZE,
            Y: HISTORY_ARTWORK_SIZE,
        })?;
        artwork_clip_geometry.SetCornerRadius(Vector2 { X: 4.0, Y: 4.0 })?;
        let artwork_clip = compositor.CreateGeometricClipWithGeometry(&artwork_clip_geometry)?;
        artwork_viewport.SetClip(&artwork_clip)?;

        let children = visual.Children()?;
        children.InsertAtTop(&hover_visual)?;
        children.InsertAtTop(&separator)?;
        children.InsertAtTop(&artwork_frame_visual)?;
        children.InsertAtTop(&artwork_viewport)?;

        Ok(Self {
            visual,
            hover_visual,
            hover_brush,
            hover_visible: false,
            separator_brush,
            artwork_frame_brush,
            _artwork_frame_geometry: artwork_frame_geometry,
            _artwork_clip: artwork_clip,
            artwork_viewport,
            artwork: None,
            artwork_key: None,
        })
    }

    fn set_theme(&self, theme: Theme) -> windows::core::Result<()> {
        self.hover_brush.SetColor(hover_color(theme))?;
        self.separator_brush.SetColor(separator_color(theme))?;
        self.artwork_frame_brush
            .SetColor(artwork_frame_color(theme))
    }

    fn set_hovered(&mut self, hovered: bool) -> windows::core::Result<()> {
        if self.hover_visible != hovered {
            self.hover_visual
                .SetOpacity(if hovered { 1.0 } else { 0.0 })?;
            self.hover_visible = hovered;
        }
        Ok(())
    }

    /// # Safety
    /// The graphics device and the supplied pixels must be live on the scene's
    /// creating UI STA for the duration of the synchronous surface upload.
    unsafe fn update_artwork(
        &mut self,
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        pixels: Option<&ArtworkPixels>,
    ) -> windows::core::Result<()> {
        let key = pixels.map(|pixels| ArtworkKey {
            width: pixels.width,
            height: pixels.height,
            fingerprint: pixels.fingerprint,
        });
        if self.artwork_key == key {
            return Ok(());
        }

        self.artwork_viewport.Children()?.RemoveAll()?;
        self.artwork = None;
        if let Some(pixels) = pixels {
            let fit = aspect_fit_rect(
                rect(0.0, 0.0, HISTORY_ARTWORK_SIZE, HISTORY_ARTWORK_SIZE),
                pixels.width,
                pixels.height,
            );
            let width = fit.right - fit.left;
            let height = fit.bottom - fit.top;
            // SAFETY: The surface upload is synchronous and the caller keeps
            // the source pixel allocation alive on the owning UI STA.
            let mut image = unsafe {
                CompositionImage::new(
                    compositor,
                    graphics_device,
                    &pixels.bgra,
                    pixels.width,
                    pixels.height,
                    width,
                    height,
                )?
            };
            image.set_position(fit.left, fit.top)?;
            image.set_visible(true)?;
            self.artwork_viewport
                .Children()?
                .InsertAtTop(image.visual())?;
            self.artwork = Some(image);
        }
        self.artwork_key = key;
        Ok(())
    }
}

pub(super) struct CompositionHistoryRows {
    viewport: ContainerVisual,
    content: ContainerVisual,
    rows_layer: ContainerVisual,
    rows: HashMap<u64, HistoryRowVisual>,
    order: Vec<u64>,
    theme: Theme,
    content_height: f32,
    scroll_started_at: Option<Instant>,
    last_scroll_offset: f32,
}

impl CompositionHistoryRows {
    pub(super) fn new(
        compositor: &Compositor,
        theme: Theme,
        dpi: u32,
        body_top: f32,
    ) -> windows::core::Result<Self> {
        let viewport = compositor.CreateContainerVisual()?;
        viewport.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: HISTORY_HEIGHT as f32,
        })?;
        viewport.SetClip(&compositor.CreateInsetClipWithInsets(0.0, 0.0, 0.0, 0.0)?)?;
        viewport.SetBorderMode(CompositionBorderMode::Soft)?;
        viewport.SetOffset(composition_history_viewport_offset(dpi, body_top))?;
        viewport.SetOpacity(0.0)?;

        let content = compositor.CreateContainerVisual()?;
        content.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: 1.0,
        })?;
        content.SetBorderMode(CompositionBorderMode::Soft)?;
        let rows_layer = compositor.CreateContainerVisual()?;
        rows_layer.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: 1.0,
        })?;
        rows_layer.SetBorderMode(CompositionBorderMode::Soft)?;
        content.Children()?.InsertAtTop(&rows_layer)?;
        viewport.Children()?.InsertAtTop(&content)?;

        Ok(Self {
            viewport,
            content,
            rows_layer,
            rows: HashMap::new(),
            order: Vec::new(),
            theme,
            content_height: 0.0,
            scroll_started_at: None,
            last_scroll_offset: 0.0,
        })
    }

    pub(super) fn viewport(&self) -> &ContainerVisual {
        &self.viewport
    }

    pub(super) fn content(&self) -> &ContainerVisual {
        &self.content
    }

    pub(super) fn hide(&mut self) -> windows::core::Result<()> {
        self.content.StopAnimation(&HSTRING::from("Offset.Y"))?;
        self.viewport.SetOpacity(0.0)?;
        self.scroll_started_at = None;
        Ok(())
    }

    pub(super) fn set_viewport(&self, dpi: u32, body_top: f32) -> windows::core::Result<()> {
        self.viewport
            .SetOffset(composition_history_viewport_offset(dpi, body_top))
    }

    /// # Safety
    /// All Composition interfaces and artwork pixel buffers must remain live
    /// on this overlay's creating UI STA for the complete update.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn update(
        &mut self,
        compositor: &Compositor,
        graphics_device: &CompositionGraphicsDevice,
        rows: &[HistoryRowVisualData<'_>],
        theme: Theme,
        dpi: u32,
        body_top: f32,
        scroll_offset: f32,
        animation: Option<HistoryScrollAnimation>,
        now: Instant,
    ) -> windows::core::Result<()> {
        if rows.is_empty() {
            return self.hide();
        }
        self.set_viewport(dpi, body_top)?;
        if self.theme != theme {
            self.theme = theme;
            for row in self.rows.values() {
                row.set_theme(theme)?;
            }
        }

        let order = rows.iter().map(|row| row.display_id).collect::<Vec<_>>();
        let order_changed = self.order != order;
        let live_ids = order
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>();
        self.rows.retain(|id, _| live_ids.contains(id));

        for row_data in rows {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.rows.entry(row_data.display_id)
            {
                entry.insert(HistoryRowVisual::new(compositor, theme)?);
            }
            let row = self
                .rows
                .get_mut(&row_data.display_id)
                .expect("history row was inserted before updating");
            row.set_hovered(row_data.hovered)?;
            // SAFETY: `row_data.artwork` remains borrowed from AppState for
            // this synchronous surface upload on the UI thread.
            unsafe { row.update_artwork(compositor, graphics_device, row_data.artwork)? };
        }

        if order_changed {
            let children = self.rows_layer.Children()?;
            children.RemoveAll()?;
            for id in &order {
                if let Some(row) = self.rows.get(id) {
                    children.InsertAtTop(&row.visual)?;
                }
            }
            self.order = order;
        }

        let content_height = rows.len() as f32 * HISTORY_ROW_PITCH - 2.0;
        self.content.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: content_height,
        })?;
        self.rows_layer.SetSize(Vector2 {
            X: CONTENT_WIDTH as f32,
            Y: content_height,
        })?;
        for (index, row_data) in rows.iter().enumerate() {
            if let Some(row) = self.rows.get(&row_data.display_id) {
                row.visual.SetOffset(Vector3 {
                    X: 0.0,
                    Y: index as f32 * HISTORY_ROW_PITCH,
                    Z: 0.0,
                })?;
            }
        }
        self.content_height = content_height;
        self.update_scroll(compositor, animation, scroll_offset, now)?;
        self.viewport.SetOpacity(1.0)?;
        Ok(())
    }

    fn update_scroll(
        &mut self,
        compositor: &Compositor,
        animation: Option<HistoryScrollAnimation>,
        scroll_offset: f32,
        now: Instant,
    ) -> windows::core::Result<()> {
        match animation {
            Some(animation) if self.scroll_started_at != Some(animation.started_at) => {
                self.content.StopAnimation(&HSTRING::from("Offset.Y"))?;
                let (current_offset, _) = history_scroll_offset_at(animation, now);
                self.content.SetOffset(Vector3 {
                    X: 0.0,
                    Y: -current_offset,
                    Z: 0.0,
                })?;
                let elapsed = now.saturating_duration_since(animation.started_at);
                let progress = (elapsed.as_secs_f64() / HISTORY_SCROLL_TRANSITION.as_secs_f64())
                    .clamp(0.0, 1.0);
                if progress >= 1.0 {
                    self.content.SetOffset(Vector3 {
                        X: 0.0,
                        Y: -animation.to_offset,
                        Z: 0.0,
                    })?;
                } else {
                    let curve = history_scroll_easing();
                    let remaining_curve = remaining_cubic_easing(progress, curve).unwrap_or(curve);
                    let easing = compositor.CreateCubicBezierEasingFunction(
                        Vector2 {
                            X: remaining_curve.x1 as f32,
                            Y: remaining_curve.y1 as f32,
                        },
                        Vector2 {
                            X: remaining_curve.x2 as f32,
                            Y: remaining_curve.y2 as f32,
                        },
                    )?;
                    let remaining = HISTORY_SCROLL_TRANSITION.saturating_sub(elapsed);
                    let keyframe = compositor.CreateScalarKeyFrameAnimation()?;
                    keyframe.SetDuration(TimeSpan {
                        Duration: (remaining.as_nanos() / 100).min(i64::MAX as u128) as i64,
                    })?;
                    keyframe.InsertKeyFrameWithEasingFunction(
                        1.0,
                        -animation.to_offset,
                        &easing,
                    )?;
                    self.content
                        .StartAnimation(&HSTRING::from("Offset.Y"), &keyframe)?;
                }
                self.scroll_started_at = Some(animation.started_at);
                self.last_scroll_offset = animation.to_offset;
            }
            Some(_) => {}
            None => {
                self.content.StopAnimation(&HSTRING::from("Offset.Y"))?;
                if self.scroll_started_at.is_some() || self.last_scroll_offset != scroll_offset {
                    self.content.SetOffset(Vector3 {
                        X: 0.0,
                        Y: -scroll_offset,
                        Z: 0.0,
                    })?;
                }
                self.scroll_started_at = None;
                self.last_scroll_offset = scroll_offset;
            }
        }
        Ok(())
    }
}

fn artwork_frame_color(theme: Theme) -> windows::UI::Color {
    match theme {
        Theme::Light => composition_color(255, 188, 205, 216),
        Theme::Dark => composition_color(255, 55, 66, 73),
    }
}

fn hover_color(theme: Theme) -> windows::UI::Color {
    match theme {
        Theme::Light => composition_color(191, 230, 234, 237),
        Theme::Dark => composition_color(204, 55, 66, 73),
    }
}

fn separator_color(theme: Theme) -> windows::UI::Color {
    match theme {
        Theme::Light => composition_color(25, 0, 0, 0),
        Theme::Dark => composition_color(25, 255, 255, 255),
    }
}
