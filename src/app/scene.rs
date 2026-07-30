//! Derived launcher scene helpers.
//!
//! Scene construction stays value-oriented; renderer resources remain owned by
//! `render.rs` and are only consumed at the frame boundary.

use super::*;
use crate::app::icons::{icon_bitmap_key, prioritized_icon_indices};
use crate::app::wayland::FRAME_LISTENER;
use crate::render::Renderer;
use crate::ui::{
    CornerRadii, FontFamily, InputViewport, LineMetrics, Rect, RoundedRect, Text, theme,
    truncate_label,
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
) -> Result<(Vec<RoundedRect>, Vec<RoundedRect>, f32), String> {
    let caret_width = InputViewport::caret_width(physical_text.size);
    let caret_offset = renderer.measure_text(Text::new(
        &text[..cursor],
        physical_text.family,
        physical_text.baseline,
        physical_text.size,
        physical_text.color,
    ))?;
    let scroll = viewport.scroll_offset(caret_offset, caret_width);
    let mut underlays = Vec::with_capacity(3);
    if let Some(selection) = selection {
        let selected_width = renderer.measure_text(Text::new(
            &text[selection.start..selection.end],
            physical_text.family,
            physical_text.baseline,
            physical_text.size,
            physical_text.color,
        ))?;
        if selected_width > 0.0 {
            let selected_start = renderer.measure_text(Text::new(
                &text[..selection.start],
                physical_text.family,
                physical_text.baseline,
                physical_text.size,
                physical_text.color,
            ))?;
            underlays.push(RoundedRect::new(
                Rect::new(
                    physical_text.baseline.0 - scroll + selected_start,
                    viewport.line_bounds.y,
                    selected_width,
                    viewport.line_bounds.height,
                ),
                CornerRadii::all(2.0),
                theme::INPUT_SELECTION,
            ));
        }
    }
    let caret = vec![RoundedRect::new(
        Rect::new(
            physical_text.baseline.0 - scroll + caret_offset,
            viewport.line_bounds.y,
            caret_width,
            viewport.line_bounds.height,
        ),
        CornerRadii::all(0.0),
        theme::INPUT_CARET,
    )];
    Ok((underlays, caret, scroll))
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

        let Some(physical_width) = self.width.checked_mul(self.buffer_scale) else {
            self.fail("buffer width overflows while applying the output scale");
            return;
        };
        let Some(physical_height) = self.height.checked_mul(self.buffer_scale) else {
            self.fail("buffer height overflows while applying the output scale");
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
        let mut physical_shapes = vec![
            logical_panel.scaled(self.buffer_scale as f32),
            logical_search_input
                .rounded_rect()
                .scaled(self.buffer_scale as f32),
        ];
        physical_shapes.extend(
            rendered_apps
                .iter()
                .map(|(_, _, _, _, tile)| tile.scaled(self.buffer_scale as f32)),
        );
        let buffer_scale = self.buffer_scale;
        let scale = buffer_scale as f32;
        let physical_icon_size = theme::APP_CARD_ICON_SIZE * scale;
        let icon_dimension = physical_icon_size.round() as u32;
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
            Some(renderer) => match renderer.line_metrics(FontFamily::SystemUi, label_pixel_size) {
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
                    fallback: Text::new(
                        "\u{f1b2}",
                        FontFamily::SymbolsNerd,
                        (bounds.x + 13.0 * scale, bounds.y + 39.0 * scale),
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
        let pixel_size = physical_text_size.round().max(1.0) as u32;
        let line_metrics = match renderer.line_metrics(FontFamily::SystemUi, pixel_size) {
            Ok(metrics) => metrics,
            Err(error) => {
                self.fail(format!("font line measurement failed: {error}"));
                return;
            }
        };
        let physical_viewport = logical_search_input
            .scaled(scale)
            .input_layout()
            .viewport(line_metrics);
        let physical_template = Text::new(
            "",
            FontFamily::SystemUi,
            (
                physical_viewport.clip_bounds.x,
                physical_viewport.baseline_y,
            ),
            physical_text_size,
            theme::INPUT_TEXT,
        );
        let mut app_labels = Vec::with_capacity(rendered_apps.len());
        for (index, _, name, _, _) in &rendered_apps {
            let content = logical_grid.card_content(*index, label_metrics);
            let label =
                match truncate_label(name, content.label_bounds.width * scale, |candidate| {
                    renderer.measure_text(Text::new(
                        candidate,
                        FontFamily::SystemUi,
                        (0.0, 0.0),
                        physical_label_size,
                        theme::INPUT_TEXT,
                    ))
                }) {
                    Ok(label) => label,
                    Err(error) => {
                        self.fail(format!("app label measurement failed: {error}"));
                        return;
                    }
                };
            let label_width = match renderer.measure_text(Text::new(
                &label,
                FontFamily::SystemUi,
                (0.0, 0.0),
                physical_label_size,
                theme::INPUT_TEXT,
            )) {
                Ok(width) => width,
                Err(error) => {
                    self.fail(format!("app label measurement failed: {error}"));
                    return;
                }
            };
            app_labels.push((label, label_width));
        }
        let mut physical_text = vec![Text::new(
            "\u{f002}",
            FontFamily::SymbolsNerd,
            (
                (logical_search_input.bounds.x + theme::INPUT_ICON_INSET) * scale,
                physical_viewport.baseline_y,
            ),
            theme::INPUT_ICON_SIZE * scale,
            theme::INPUT_BORDER,
        )];
        for ((index, _, _, _, _), (label, label_width)) in rendered_apps.iter().zip(&app_labels) {
            let content = logical_grid.card_content(*index, label_metrics);
            physical_text.push(Text::new(
                label,
                FontFamily::SystemUi,
                (
                    content.label_bounds.x * scale
                        + (content.label_bounds.width * scale - label_width) * 0.5,
                    content.label_baseline_y * scale,
                ),
                physical_label_size,
                theme::INPUT_TEXT,
            ));
        }
        let query_text = self.query.text();
        let query_cursor = self.query.cursor();
        let query_selection = self.query.selection();
        let (underlays, mut caret, scroll) = match editor_overlays(
            query_text,
            query_cursor,
            query_selection,
            renderer,
            physical_viewport,
            physical_template,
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
