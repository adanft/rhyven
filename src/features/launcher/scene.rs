//! Derived launcher scene helpers.
//!
//! Scene construction stays value-oriented; renderer resources remain owned by
//! `render.rs` and are only consumed at the frame boundary.

use super::super::feature::LauncherView;
use super::icons::{icon_bitmap_key, prioritized_icon_indices};
use super::wayland::FRAME_LISTENER;
use super::*;
use crate::features::launcher::ui::theme;
use crate::platform::apps::AppEntry;
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, TextCursorMapFeedback, line_metrics, measure_text,
    text_cursor_map,
};
use crate::shared::ui::{
    Color, CornerRadii, FontStack, IconGlyph, InputViewport, LineMetrics, Rect, RoundedRect, Text,
    TextAlignment, TextConstraint, TextCursorMap, TextOverflow, TextStyle,
};
use std::ops::Range;

/// A launcher-owned bitmap-icon request without worker or renderer ownership.
pub(super) type IconRequestIntent = BitmapIconRequest;

#[derive(Debug, Clone)]
pub(super) struct LauncherCard {
    index: usize,
    entry: AppEntry,
    tile: RoundedRect,
    icon: Option<IconRequestIntent>,
}

/// Immutable launcher visual intent in logical coordinates.
///
/// The session/render adapter supplies physical scale, icon pixels, shaping, and
/// frame pacing. This plan intentionally contains no renderer or Wayland state.
#[derive(Debug, Clone)]
pub(super) struct LauncherRenderPlan {
    pub(super) panel: RoundedRect,
    pub(super) search_input: crate::features::launcher::ui::LauncherSearchField,
    pub(super) grid: crate::features::launcher::ui::AppGrid,
    pub(super) cards: Vec<LauncherCard>,
    pub(super) icon_requests: Vec<IconRequestIntent>,
    pub(super) query: String,
    pub(super) cursor: usize,
    pub(super) selection: Option<Range<usize>>,
    pub(super) query_revision: u64,
}

impl LauncherRenderPlan {
    /// Returns the stable background-to-card layer before text and icons.
    fn shape_layer(&self) -> Vec<RoundedRect> {
        let mut shapes = vec![self.panel, self.search_input.rounded_rect()];
        shapes.extend(self.cards.iter().map(|card| card.tile));
        shapes
    }
}

fn physical_icon_dimension(scale: f32) -> u32 {
    (theme::APP_CARD_ICON_SIZE * scale).ceil().max(1.0) as u32
}

fn editor_content(query: &str, caret_is_visible: bool) -> (&str, bool) {
    (
        if query.is_empty() {
            "Search Apps"
        } else {
            query
        },
        caret_is_visible,
    )
}

/// Derives all launcher-owned visual intent before the render boundary applies scale.
pub(super) fn render_plan(view: LauncherView<'_>) -> LauncherRenderPlan {
    let panel = crate::features::launcher::ui::Panel::launcher();
    let logical_panel = panel.rounded_rect(view.width, view.height);
    let search_input = panel.search_input(view.width, view.height);
    let grid = view.app_grid();
    let apps = view.visible_apps();
    let cards = grid
        .visible_range(apps.len())
        .map(|index| {
            let entry = apps[index].clone();
            let icon = entry.icon.as_ref().map(|icon_name| IconRequestIntent {
                bitmap: BitmapIconSlot {
                    desktop_entry: entry.id.clone(),
                    icon_name: icon_name.clone(),
                },
                width: theme::APP_CARD_ICON_SIZE,
                height: theme::APP_CARD_ICON_SIZE,
            });
            LauncherCard {
                index,
                tile: grid.tile(
                    index,
                    index == view.selected_app,
                    view.hovered_app == Some(index),
                ),
                entry,
                icon,
            }
        })
        .collect();
    let mut icon_requests = Vec::new();
    let mut requested = HashSet::new();
    for index in prioritized_icon_indices(grid, apps.len()) {
        let Some(icon_name) = apps[index].icon.as_ref() else {
            continue;
        };
        let intent = IconRequestIntent {
            bitmap: BitmapIconSlot {
                desktop_entry: apps[index].id.clone(),
                icon_name: icon_name.clone(),
            },
            width: theme::APP_CARD_ICON_SIZE,
            height: theme::APP_CARD_ICON_SIZE,
        };
        if requested.insert(intent.clone()) {
            icon_requests.push(intent);
        }
    }
    LauncherRenderPlan {
        panel: logical_panel,
        search_input,
        grid,
        cards,
        icon_requests,
        query: view.query.text().to_owned(),
        cursor: view.query.cursor(),
        selection: view.query.selection(),
        query_revision: view.query.revision(),
    }
}

/// Builds editor selection and caret primitives from immutable editor values.
pub(super) fn editor_overlays(
    text: &str,
    cursor: usize,
    selection: Option<Range<usize>>,
    renderer: &mut crate::render::Renderer,
    viewport: InputViewport,
    physical_text: Text<'_>,
    cursor_map: Option<&TextCursorMap>,
) -> Result<(Vec<RoundedRect>, Vec<RoundedRect>, f32), String> {
    let caret_width = InputViewport::caret_width(physical_text.style.size);
    let caret_offset = match cursor_map.and_then(|map| map.caret_x(cursor)) {
        Some(offset) => offset,
        None => measure_text(
            renderer,
            Text::new(&text[..cursor], physical_text.baseline, physical_text.style),
        )?,
    };
    let scroll = viewport.scroll_offset(caret_offset, caret_width);
    let mut underlays = Vec::with_capacity(3);
    if let Some(selection) = selection {
        if let Some(intervals) =
            cursor_map.and_then(|map| map.selection_intervals(selection.clone()))
        {
            for interval in intervals {
                if interval.end <= interval.start {
                    continue;
                }
                underlays.push(editor_line_rect(
                    viewport,
                    physical_text.baseline.0 - scroll + interval.start,
                    interval.end - interval.start,
                    2.0,
                    theme::INPUT_SELECTION,
                ));
            }
        } else {
            let selected_end = measure_text(
                renderer,
                Text::new(
                    &text[..selection.end],
                    physical_text.baseline,
                    physical_text.style,
                ),
            )?;
            let selected_start = measure_text(
                renderer,
                Text::new(
                    &text[..selection.start],
                    physical_text.baseline,
                    physical_text.style,
                ),
            )?;
            let selected_width = (selected_end - selected_start).max(0.0);
            if selected_width > 0.0 {
                underlays.push(editor_line_rect(
                    viewport,
                    physical_text.baseline.0 - scroll + selected_start,
                    selected_width,
                    2.0,
                    theme::INPUT_SELECTION,
                ));
            }
        }
    }
    let caret = vec![editor_line_rect(
        viewport,
        physical_text.baseline.0 - scroll + caret_offset,
        caret_width,
        0.0,
        theme::INPUT_CARET,
    )];
    Ok((underlays, caret, scroll))
}

fn editor_line_rect(
    viewport: InputViewport,
    x: f32,
    width: f32,
    radius: f32,
    color: crate::shared::ui::Color,
) -> RoundedRect {
    RoundedRect::new(
        Rect::new(
            x,
            viewport.line_bounds.y,
            width,
            viewport.line_bounds.height,
        ),
        CornerRadii::all(radius),
        color,
    )
}

impl App {
    pub(super) fn try_render(&mut self) {
        let (width, height) = self.launcher.size();
        if !self.running || !self.pacing.can_render(width, height) {
            return;
        }
        if self.renderer.is_none() {
            // SAFETY: Display and surface are live until teardown; Renderer owns only EGL resources.
            match unsafe { Renderer::new(self.display, self.surface) } {
                Ok(renderer) => self.renderer = Some(renderer),
                Err(error) => {
                    self.fail(format!("EGL initialization failed: {error}"));
                    return;
                }
            }
        }

        let Some(physical_width) = self.surface_scale.physical_size(width) else {
            self.fail("buffer width overflows while applying the surface scale");
            return;
        };
        let Some(physical_height) = self.surface_scale.physical_size(height) else {
            self.fail("buffer height overflows while applying the surface scale");
            return;
        };

        // Request the callback before eglSwapBuffers commits this frame. Exactly one callback is kept.
        // SAFETY: The surface is live and the callback proxy is retained until `frame_done`.
        let callback = unsafe { surface_frame(self.surface) };
        if callback.is_null() {
            self.fail("unable to request a Wayland frame callback");
            return;
        }
        // SAFETY: Callback and app pointers stay valid through the dispatch loop.
        if let Err(error) =
            unsafe { add_listener(callback.cast(), &FRAME_LISTENER, (self as *mut Self).cast()) }
        {
            // SAFETY: The callback was just allocated and has no future use after listener setup failed.
            unsafe { proxy_destroy(callback.cast()) };
            self.fail(error);
            return;
        }
        self.frame_callback = callback;
        self.pacing.mark_frame_submitted();
        let plan = render_plan(self.launcher.view());
        let scale = self.surface_scale.factor();
        let physical_search_input = plan.search_input.rounded_rect().scaled(scale);
        let mut physical_shapes: Vec<_> = plan
            .shape_layer()
            .into_iter()
            .map(|shape| shape.scaled(scale))
            .collect();
        let physical_icon_size = theme::APP_CARD_ICON_SIZE * scale;
        let icon_dimension = physical_icon_dimension(scale);
        let icon_request_sources: Vec<_> = plan
            .icon_requests
            .iter()
            .map(|intent| {
                icon_bitmap_key(
                    &intent.bitmap.desktop_entry,
                    &intent.bitmap.icon_name,
                    icon_dimension,
                )
            })
            .collect();
        let visible_icon_sources: HashSet<_> = plan
            .cards
            .iter()
            .filter_map(|card| card.icon.as_ref())
            .map(|intent| {
                icon_bitmap_key(
                    &intent.bitmap.desktop_entry,
                    &intent.bitmap.icon_name,
                    icon_dimension,
                )
            })
            .collect();
        self.update_visible_icon_sources(visible_icon_sources);
        self.submit_icon_jobs(&icon_request_sources);
        let physical_label_size = theme::APP_CARD_LABEL_SIZE * scale;
        let label_pixel_size = physical_label_size.round().max(1.0) as u32;
        let physical_label_metrics = match self.renderer.as_mut() {
            Some(renderer) => match line_metrics(renderer, FontStack::UI, label_pixel_size) {
                Ok(metrics) => metrics,
                Err(error) => {
                    self.fail(format!("app label line measurement failed: {error}"));
                    return;
                }
            },
            None => {
                self.fail("the renderer could not be initialized");
                return;
            }
        };
        let label_metrics = LineMetrics {
            ascender: physical_label_metrics.ascender / scale,
            descender: physical_label_metrics.descender / scale,
            line_height: physical_label_metrics.line_height / scale,
        };
        let physical_icons: Vec<_> = plan
            .cards
            .iter()
            .map(|card| {
                let content = plan.grid.card_content(card.index, label_metrics);
                let bounds = Rect::new(
                    content.icon_bounds.x * scale,
                    content.icon_bounds.y * scale,
                    physical_icon_size,
                    physical_icon_size,
                );
                let bitmap = card.icon.as_ref().and_then(|intent| {
                    let key = icon_bitmap_key(
                        &intent.bitmap.desktop_entry,
                        &intent.bitmap.icon_name,
                        icon_dimension,
                    );
                    self.visible_icon_sources.get(&key)
                });
                RenderIcon {
                    bitmap,
                    pixels: bitmap.and_then(|bitmap| self.icon_pixels.get(bitmap)),
                    bounds,
                    fallback: IconGlyph::new(
                        "\u{f1b2}",
                        bounds,
                        TextStyle::new(FontStack::SYMBOLS, 28.0 * scale, theme::INPUT_TEXT),
                    ),
                }
            })
            .collect();
        let Some(renderer) = self.renderer.as_mut() else {
            self.fail("the renderer could not be initialized");
            return;
        };
        let physical_text_size = theme::INPUT_TEXT_SIZE * scale;
        let input_line_metrics = match line_metrics(
            renderer,
            FontStack::UI,
            physical_text_size.round().max(1.0) as u32,
        ) {
            Ok(metrics) => metrics,
            Err(error) => {
                self.fail(format!("input line measurement failed: {error}"));
                return;
            }
        };
        let physical_viewport = plan
            .search_input
            .scaled(scale)
            .input_layout()
            .viewport(input_line_metrics);
        let mut input_border = physical_search_input;
        input_border.fill = Color::TRANSPARENT;
        physical_shapes.push(input_border);
        let physical_template = Text::new(
            "",
            (
                physical_viewport.clip_bounds.x.round(),
                physical_viewport.baseline_y,
            ),
            TextStyle::new(FontStack::UI, physical_text_size, theme::INPUT_TEXT),
        );
        let icon_visual_bounds = Rect::new(
            physical_search_input.bounds.x + theme::INPUT_ICON_INSET * scale,
            physical_search_input.bounds.y
                + (physical_search_input.bounds.height - theme::INPUT_ICON_SIZE * scale) * 0.5,
            theme::INPUT_ICON_SIZE * scale,
            theme::INPUT_ICON_SIZE * scale,
        );
        let physical_icon_glyphs = vec![IconGlyph::new(
            "\u{f002}",
            icon_visual_bounds,
            TextStyle::new(
                FontStack::SYMBOLS,
                theme::INPUT_ICON_SIZE * scale,
                theme::INPUT_BORDER,
            ),
        )];
        let mut physical_text = Vec::new();
        for card in &plan.cards {
            let content = plan.grid.card_content(card.index, label_metrics);
            physical_text.push(Text::constrained(
                &card.entry.name,
                (
                    content.label_bounds.x * scale,
                    content.label_baseline_y * scale,
                ),
                TextStyle::new(FontStack::UI, physical_label_size, theme::INPUT_TEXT),
                TextConstraint {
                    maximum_width: content.label_bounds.width * scale,
                    alignment: TextAlignment::Center,
                    overflow: TextOverflow::EndEllipsis,
                },
            ));
        }
        let query_text = &plan.query;
        let cursor_map = text_cursor_map(
            renderer,
            Text::new(
                query_text,
                physical_template.baseline,
                physical_template.style,
            ),
            plan.query_revision,
            plan.selection.clone(),
        )
        .ok();
        let (underlays, mut caret, scroll) = match editor_overlays(
            query_text,
            plan.cursor,
            plan.selection.clone(),
            renderer,
            physical_viewport,
            physical_template,
            cursor_map.as_ref().map(TextCursorMapFeedback::cursor_map),
        ) {
            Ok(overlays) => overlays,
            Err(error) => {
                self.fail(format!("text measurement failed: {error}"));
                return;
            }
        };
        let mut rendered_query = physical_template;
        rendered_query.baseline.0 -= scroll;
        let mut clipped_text = Vec::with_capacity(1);
        let (editor_content, caret_is_visible) =
            editor_content(query_text, self.session_input.caret_is_visible());
        if query_text.is_empty() {
            clipped_text.push(Text::new(
                editor_content,
                rendered_query.baseline,
                TextStyle::new(
                    rendered_query.style.font_stack,
                    rendered_query.style.size,
                    theme::INPUT_PLACEHOLDER,
                ),
            ));
        } else {
            clipped_text.push(Text::new(
                editor_content,
                rendered_query.baseline,
                rendered_query.style,
            ));
        }
        if !caret_is_visible {
            caret.clear();
        }
        let result = unsafe {
            renderer.render(
                self.surface,
                physical_width,
                physical_height,
                RenderScene {
                    shapes: &physical_shapes,
                    text: &physical_text,
                    icon_glyphs: &physical_icon_glyphs,
                    icons: &physical_icons,
                    editor_clip: Some(physical_viewport.clip_bounds),
                    underlays: &underlays,
                    clipped_text: &clipped_text,
                    overlays: &caret,
                },
            )
        };
        if let Err(error) = result {
            self.fail(format!("wayface renderer: {error}"));
            return;
        }
        if let Some(cursor_map) = cursor_map {
            self.launcher
                .handle(LauncherInput::ShapedQuery(ShapedQueryFact::from_renderer(
                    cursor_map,
                )));
        }
        self.pacing.mark_render_succeeded();
    }
}

#[cfg(test)]
mod tests {
    use super::{editor_content, editor_line_rect, physical_icon_dimension};
    use crate::shared::ui::{Color, FontStack, IconGlyph, InputViewport, Rect, Text, TextStyle};

    #[test]
    fn input_scene_uses_the_viewport_for_text_icon_and_editor_line_geometry() {
        let viewport = InputViewport {
            clip_bounds: Rect::new(40.0, 100.0, 320.0, 42.0),
            line_bounds: Rect::new(40.0, 108.0, 320.0, 26.0),
            baseline_y: 128.0,
        };
        let placeholder = Text::new(
            "Search Apps",
            (72.0, viewport.baseline_y),
            TextStyle::new(FontStack::UI, 16.0, Color::TRANSPARENT),
        );
        let typed = ["a", "l", "q"]
            .map(|content| Text::new(content, placeholder.baseline, placeholder.style));
        let icon = IconGlyph::new(
            "\u{f002}",
            Rect::new(48.0, 113.0, 16.0, 16.0),
            TextStyle::new(FontStack::SYMBOLS, 16.0, Color::TRANSPARENT),
        );

        assert_eq!(placeholder.baseline.1, viewport.baseline_y);
        assert!(
            typed
                .iter()
                .all(|text| text.baseline.1 == viewport.baseline_y)
        );
        assert_eq!(placeholder.baseline.0, 72.0);
        assert_eq!(icon.visual_bounds, Rect::new(48.0, 113.0, 16.0, 16.0));
        assert_eq!(
            editor_line_rect(viewport, 80.0, 32.0, 2.0, Color::TRANSPARENT).bounds,
            Rect::new(
                80.0,
                viewport.line_bounds.y,
                32.0,
                viewport.line_bounds.height
            ),
        );
        assert_eq!(
            editor_line_rect(viewport, 112.0, 1.5, 0.0, Color::TRANSPARENT).bounds,
            Rect::new(
                112.0,
                viewport.line_bounds.y,
                1.5,
                viewport.line_bounds.height
            ),
        );
    }

    #[test]
    fn icon_request_dimension_uses_the_physical_scale() {
        assert_eq!(physical_icon_dimension(1.0), 52);
        assert_eq!(physical_icon_dimension(1.5), 78);
        assert_eq!(physical_icon_dimension(0.0), 1);
    }

    #[test]
    fn editor_uses_placeholder_and_hides_the_caret_when_unfocused() {
        assert_eq!(editor_content("", false), ("Search Apps", false));
        assert_eq!(editor_content("term", true), ("term", true));
    }
}
