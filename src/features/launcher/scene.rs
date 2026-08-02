//! Derived launcher scene helpers.

use super::feature::LauncherView;
use super::ui::theme;
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayScene, OverlayText,
    TextCursorMapRequest,
};
use crate::shared::ui::{
    CornerRadii, FontStack, LineMetrics, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};
use std::collections::HashSet;

const ICON_PREFETCH_ROWS: usize = 1;

/// Immutable launcher visual intent in logical coordinates.
pub(super) fn scene(view: LauncherView<'_>, caret_visible: bool) -> OverlayScene {
    let panel = super::ui::Panel::launcher();
    let panel_shape = panel.rounded_rect(view.width, view.height);
    let search_input = panel.search_input(view.width, view.height);
    let grid = view.app_grid();
    let apps = view.visible_apps();
    let metrics = LineMetrics {
        ascender: theme::APP_CARD_LABEL_SIZE * 0.75,
        descender: -theme::APP_CARD_LABEL_SIZE * 0.25,
        line_height: theme::APP_CARD_LABEL_SIZE,
    };
    let mut shapes = vec![panel_shape, search_input.rounded_rect()];
    let mut text = Vec::new();
    let mut icons = Vec::new();
    let visible = grid.visible_range(apps.len());
    for (index, app) in apps
        .iter()
        .enumerate()
        .take(visible.end)
        .skip(visible.start)
    {
        let content = grid.card_content(index, metrics);
        shapes.push(grid.tile(
            index,
            index == view.selected_app,
            view.hovered_app == Some(index),
        ));
        text.push(OverlayText {
            content: app.name.clone(),
            baseline: (content.label_bounds.x, content.label_baseline_y),
            style: TextStyle::new(FontStack::UI, theme::APP_CARD_LABEL_SIZE, theme::INPUT_TEXT),
            constraint: Some(TextConstraint {
                maximum_width: content.label_bounds.width,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            }),
        });
        let fallback = OverlayIconGlyph {
            content: "\u{f1b2}".into(),
            visual_bounds: content.icon_bounds,
            style: TextStyle::new(FontStack::SYMBOLS, 28.0, theme::INPUT_TEXT),
        };
        icons.push(OverlayIcon {
            bitmap: app.icon.as_ref().map(|icon_name| BitmapIconSlot {
                desktop_entry: app.id.clone(),
                icon_name: icon_name.clone(),
            }),
            bounds: content.icon_bounds,
            fallback,
        });
    }
    let mut icon_requests = Vec::new();
    let mut requested = HashSet::new();
    let end = visible
        .end
        .saturating_add(grid.columns.saturating_mul(ICON_PREFETCH_ROWS))
        .min(apps.len());
    for app in apps.iter().take(end).skip(visible.start) {
        let Some(icon_name) = app.icon.as_ref() else {
            continue;
        };
        let request = BitmapIconRequest {
            bitmap: BitmapIconSlot {
                desktop_entry: app.id.clone(),
                icon_name: icon_name.clone(),
            },
            width: theme::APP_CARD_ICON_SIZE,
            height: theme::APP_CARD_ICON_SIZE,
        };
        if requested.insert(request.clone()) {
            icon_requests.push(request);
        }
    }
    let viewport = search_input.input_layout().viewport(LineMetrics {
        ascender: theme::INPUT_TEXT_SIZE * 0.75,
        descender: -theme::INPUT_TEXT_SIZE * 0.25,
        line_height: theme::INPUT_TEXT_SIZE,
    });
    let query = view.query.text();
    let cursor_map = view
        .cursor_map
        .filter(|map| map.valid_for(query, view.query.revision()));
    let caret_x = cursor_map
        .and_then(|map| map.caret_x(view.query.cursor()))
        .unwrap_or(0.0);
    let caret_width = 1.5;
    let scroll = (caret_x + caret_width - viewport.clip_bounds.width).max(0.0);
    let mut underlays = Vec::new();
    if let Some(selection) = view.query.selection()
        && let Some(intervals) = cursor_map.and_then(|map| map.selection_intervals(selection))
    {
        for interval in intervals {
            if interval.end > interval.start {
                underlays.push(editor_line_rect(
                    viewport,
                    viewport.clip_bounds.x - scroll + interval.start,
                    interval.end - interval.start,
                    2.0,
                    theme::INPUT_SELECTION,
                ));
            }
        }
    }
    let overlays = caret_visible
        .then(|| {
            editor_line_rect(
                viewport,
                viewport.clip_bounds.x - scroll + caret_x,
                caret_width,
                0.0,
                theme::INPUT_CARET,
            )
        })
        .into_iter()
        .collect();
    let editor_text = OverlayText::new(
        if query.is_empty() {
            "Search Apps"
        } else {
            query
        },
        (viewport.clip_bounds.x - scroll, viewport.baseline_y),
        TextStyle::new(
            FontStack::UI,
            theme::INPUT_TEXT_SIZE,
            if query.is_empty() {
                theme::INPUT_PLACEHOLDER
            } else {
                theme::INPUT_TEXT
            },
        ),
    );
    OverlayScene {
        shapes,
        text,
        icon_glyphs: vec![OverlayIconGlyph {
            content: "\u{f002}".into(),
            visual_bounds: crate::shared::ui::Rect::new(
                search_input.bounds.x + theme::INPUT_ICON_INSET,
                search_input.bounds.y + (search_input.bounds.height - theme::INPUT_ICON_SIZE) * 0.5,
                theme::INPUT_ICON_SIZE,
                theme::INPUT_ICON_SIZE,
            ),
            style: TextStyle::new(
                FontStack::SYMBOLS,
                theme::INPUT_ICON_SIZE,
                theme::INPUT_BORDER,
            ),
        }],
        icons,
        icon_requests,
        editor_clip: Some(viewport.clip_bounds),
        clipped_text: vec![editor_text.clone()],
        underlays,
        overlays,
        text_cursor_map: (!query.is_empty()).then_some(TextCursorMapRequest {
            text: OverlayText::new(
                query,
                (viewport.clip_bounds.x, viewport.baseline_y),
                TextStyle::new(FontStack::UI, theme::INPUT_TEXT_SIZE, theme::INPUT_TEXT),
            ),
            revision: view.query.revision(),
            selection: view.query.selection(),
        }),
    }
}

fn editor_line_rect(
    viewport: crate::shared::ui::InputViewport,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::launcher::feature::LauncherFeature;
    use crate::shared::ui::{CursorStop, TextCursorMap};

    #[test]
    fn scene_keeps_icon_requests_declarative_and_bounded_to_the_visible_window() {
        let feature = LauncherFeature::new(Vec::new());
        let scene = scene(feature.view(), true);
        assert!(scene.icons.is_empty());
        assert_eq!(scene.icon_requests.len(), 0);
    }

    #[test]
    fn shaped_editor_geometry_positions_caret_selection_and_scroll() {
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(super::super::feature::LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        feature.handle(super::super::feature::LauncherInput::Key(
            crate::platform::xkb::KeyInput::Text("abcdef".into()),
        ));
        feature.handle(super::super::feature::LauncherInput::Key(
            crate::platform::xkb::KeyInput::Action(crate::platform::xkb::KeyAction::SelectAll),
        ));
        feature.handle(super::super::feature::LauncherInput::ShapedQuery(
            super::super::feature::ShapedQueryFact::from_cursor_map(TextCursorMap::from_shaped(
                feature.view().query.revision(),
                6,
                vec![
                    CursorStop {
                        byte: 0,
                        strong_x: 0.0,
                        visual_left: 0,
                        visual_right: 1,
                    },
                    CursorStop {
                        byte: 6,
                        strong_x: 900.0,
                        visual_left: 0,
                        visual_right: 6,
                    },
                ],
                vec![0, 6],
                Some(0..6),
                vec![100.0..900.0],
            )),
        ));
        let scene = scene(feature.view(), true);
        assert_eq!(scene.underlays.len(), 1);
        assert_eq!(scene.overlays.len(), 1);
        assert!(scene.overlays[0].bounds.x > scene.editor_clip.unwrap().x);
        assert!(scene.clipped_text[0].baseline.0 < scene.editor_clip.unwrap().x);
    }
}
