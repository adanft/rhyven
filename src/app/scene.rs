//! Derived launcher scene helpers.
//!
//! Scene construction stays value-oriented; renderer resources remain owned by
//! `render.rs` and are only consumed at the frame boundary.

use super::*;
use crate::app::icons::{icon_bitmap_key, prioritized_icon_indices};
use crate::app::wayland::FRAME_LISTENER;
use crate::render::Renderer;
use crate::ui::{
    Color, CornerRadii, FontFamily, IconGlyph, InputViewport, LineMetrics, Rect, RoundedRect, Text,
    TextAlignment, TextConstraint, TextCursorMap, TextOverflow, theme,
};
use std::ops::Range;

/// Builds editor selection and caret primitives from immutable editor values.
pub(super) fn editor_overlays(
    text: &str,
    cursor: usize,
    selection: Option<Range<usize>>,
    renderer: &mut Renderer,
    viewport: InputViewport,
    physical_text: Text<'_>,
    cursor_map: Option<&TextCursorMap>,
) -> Result<(Vec<RoundedRect>, Vec<RoundedRect>, f32), String> {
    let caret_width = InputViewport::caret_width(physical_text.size);
    let caret_offset = match cursor_map.and_then(|map| map.caret_x(cursor)) {
        Some(offset) => offset,
        None => renderer.measure_text(Text::new(
            &text[..cursor],
            physical_text.family,
            physical_text.baseline,
            physical_text.size,
            physical_text.color,
        ))?,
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
            let selected_end = renderer.measure_text(Text::new(
                &text[..selection.end],
                physical_text.family,
                physical_text.baseline,
                physical_text.size,
                physical_text.color,
            ))?;
            let selected_start = renderer.measure_text(Text::new(
                &text[..selection.start],
                physical_text.family,
                physical_text.baseline,
                physical_text.size,
                physical_text.color,
            ))?;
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
    color: crate::ui::Color,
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
        if !self.running || !self.dirty || !self.frame_ready || self.width <= 0 || self.height <= 0
        {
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

        let Some(physical_width) = self.surface_scale.physical_size(self.width) else {
            self.fail("buffer width overflows while applying the surface scale");
            return;
        };
        let Some(physical_height) = self.surface_scale.physical_size(self.height) else {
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
        self.frame_ready = false;
        let logical_panel = self.panel.rounded_rect(self.width, self.height);
        let logical_search_input = self.panel.search_input(self.width, self.height);
        let logical_grid = self.app_grid();
        let apps = self.visible_apps();
        let rendered_apps: Vec<_> = logical_grid
            .visible_range(apps.len())
            .map(|index| {
                (
                    index,
                    apps[index].id.clone(),
                    apps[index].name.clone(),
                    apps[index].icon.clone(),
                    logical_grid.tile(
                        index,
                        index == self.selected_app,
                        self.hovered_app == Some(index),
                    ),
                )
            })
            .collect();
        let scale = self.surface_scale.factor();
        let physical_search_input = logical_search_input.rounded_rect().scaled(scale);
        let mut physical_shapes = vec![logical_panel.scaled(scale), physical_search_input];
        physical_shapes.extend(
            rendered_apps
                .iter()
                .map(|(_, _, _, _, tile)| tile.scaled(scale)),
        );
        let physical_icon_size = theme::APP_CARD_ICON_SIZE * scale;
        let icon_dimension = physical_icon_size.ceil().max(1.0) as u32;
        let visible_range = logical_grid.visible_range(apps.len());
        let mut visible_icon_sources = HashSet::new();
        let mut icon_request_sources = Vec::new();
        let mut requested_icon_sources = HashSet::new();
        for index in prioritized_icon_indices(logical_grid, apps.len()) {
            let Some(icon_name) = apps[index].icon.as_deref() else {
                continue;
            };
            let key = icon_bitmap_key(apps[index], icon_name, icon_dimension);
            if visible_range.contains(&index) {
                visible_icon_sources.insert(key.clone());
            }
            if requested_icon_sources.insert(key.clone()) {
                icon_request_sources.push(key);
            }
        }
        self.update_visible_icon_sources(visible_icon_sources);
        self.submit_icon_jobs(&icon_request_sources);
        let physical_label_size = theme::APP_CARD_LABEL_SIZE * scale;
        let label_pixel_size = physical_label_size.round().max(1.0) as u32;
        let physical_label_metrics = match self.renderer.as_mut() {
            Some(renderer) => {
                match renderer.line_metrics(FontFamily::SfProDisplayMedium, label_pixel_size) {
                    Ok(metrics) => metrics,
                    Err(error) => {
                        self.fail(format!("app label line measurement failed: {error}"));
                        return;
                    }
                }
            }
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
        let physical_icons: Vec<_> = rendered_apps
            .iter()
            .map(|(index, desktop_entry, _, icon_name, _)| {
                let content = logical_grid.card_content(*index, label_metrics);
                let bounds = Rect::new(
                    content.icon_bounds.x * scale,
                    content.icon_bounds.y * scale,
                    physical_icon_size,
                    physical_icon_size,
                );
                let bitmap = icon_name.as_ref().and_then(|icon_name| {
                    self.visible_icon_sources.iter().find(|identity| {
                        identity.desktop_entry == *desktop_entry && identity.icon_name == *icon_name
                    })
                });
                RenderIcon {
                    bitmap,
                    pixels: bitmap.and_then(|bitmap| self.icon_pixels.get(bitmap)),
                    bounds,
                    fallback: IconGlyph::new(
                        "\u{f1b2}",
                        FontFamily::SymbolsNerd,
                        bounds,
                        28.0 * scale,
                        theme::INPUT_TEXT,
                    ),
                }
            })
            .collect();
        let Some(renderer) = self.renderer.as_mut() else {
            self.fail("the renderer could not be initialized");
            return;
        };
        let physical_text_size = theme::INPUT_TEXT_SIZE * scale;
        let query_text = self.query.text();
        let input_line_metrics = match renderer.line_metrics(
            FontFamily::SfProDisplayMedium,
            physical_text_size.round().max(1.0) as u32,
        ) {
            Ok(metrics) => metrics,
            Err(error) => {
                self.fail(format!("input line measurement failed: {error}"));
                return;
            }
        };
        let physical_viewport = logical_search_input
            .scaled(scale)
            .input_layout()
            .viewport(input_line_metrics);
        let mut input_border = physical_search_input;
        input_border.fill = Color::TRANSPARENT;
        physical_shapes.push(input_border);
        let physical_template = Text::new(
            "",
            FontFamily::SfProDisplayMedium,
            (
                physical_viewport.clip_bounds.x.round(),
                physical_viewport.baseline_y,
            ),
            physical_text_size,
            theme::INPUT_TEXT,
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
            FontFamily::SymbolsNerd,
            icon_visual_bounds,
            theme::INPUT_ICON_SIZE * scale,
            theme::INPUT_BORDER,
        )];
        let mut physical_text = Vec::new();
        for (index, _, name, _, _) in &rendered_apps {
            let content = logical_grid.card_content(*index, label_metrics);
            physical_text.push(Text::constrained(
                name,
                FontFamily::SfProDisplayMedium,
                (
                    content.label_bounds.x * scale,
                    content.label_baseline_y * scale,
                ),
                physical_label_size,
                theme::INPUT_TEXT,
                TextConstraint {
                    maximum_width: content.label_bounds.width * scale,
                    alignment: TextAlignment::Center,
                    overflow: TextOverflow::EndEllipsis,
                },
            ));
        }
        let query_cursor = self.query.cursor();
        let query_selection = self.query.selection();
        let query_revision = self.query.revision();
        let cursor_map = renderer
            .text_cursor_map(
                Text::new(
                    query_text,
                    physical_template.family,
                    physical_template.baseline,
                    physical_template.size,
                    physical_template.color,
                ),
                query_revision,
                query_selection.clone(),
            )
            .ok();
        let (underlays, mut caret, scroll) = match editor_overlays(
            query_text,
            query_cursor,
            query_selection,
            renderer,
            physical_viewport,
            physical_template,
            cursor_map.as_ref(),
        ) {
            Ok(overlays) => overlays,
            Err(error) => {
                self.fail(format!("text measurement failed: {error}"));
                return;
            }
        };
        self.cursor_map = cursor_map;
        let mut rendered_query = physical_template;
        rendered_query.baseline.0 -= scroll;
        let mut clipped_text = Vec::with_capacity(1);
        if query_text.is_empty() {
            clipped_text.push(Text::new(
                "Search Apps",
                rendered_query.family,
                rendered_query.baseline,
                rendered_query.size,
                theme::INPUT_PLACEHOLDER,
            ));
        } else {
            clipped_text.push(Text::new(
                query_text,
                rendered_query.family,
                rendered_query.baseline,
                rendered_query.size,
                rendered_query.color,
            ));
        }
        if !self.input_timing.caret_is_visible() {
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
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use super::editor_line_rect;
    use crate::ui::{Color, FontFamily, IconGlyph, InputViewport, Rect, Text};

    #[test]
    fn input_scene_uses_the_viewport_for_text_icon_and_editor_line_geometry() {
        let viewport = InputViewport {
            clip_bounds: Rect::new(40.0, 100.0, 320.0, 42.0),
            line_bounds: Rect::new(40.0, 108.0, 320.0, 26.0),
            baseline_y: 128.0,
        };
        let placeholder = Text::new(
            "Search Apps",
            FontFamily::SfProDisplayMedium,
            (72.0, viewport.baseline_y),
            16.0,
            Color::TRANSPARENT,
        );
        let typed = ["a", "l", "q"].map(|content| {
            Text::new(
                content,
                placeholder.family,
                placeholder.baseline,
                placeholder.size,
                placeholder.color,
            )
        });
        let icon = IconGlyph::new(
            "\u{f002}",
            FontFamily::SymbolsNerd,
            Rect::new(48.0, 113.0, 16.0, 16.0),
            16.0,
            Color::TRANSPARENT,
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
}
