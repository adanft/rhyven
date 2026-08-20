//! Derived launcher scene helpers.

use super::feature::LauncherView;
use super::ui::theme;
use super::ui::theme::Colors;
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
/// The size the empty-grid line is stated in.
const EMPTY_LABEL_SIZE: f32 = 14.0;

/// Immutable launcher visual intent in logical coordinates.
pub(super) fn scene(view: LauncherView<'_>, caret_visible: bool) -> OverlayScene {
    let colors = Colors::resolve(&view.theme.palette);
    let panel = super::ui::Panel::launcher();
    let panel_shape = panel.rounded_rect(view.width, view.height, colors);
    let search_input = panel.search_input(view.width, view.height);
    let grid = view.app_grid();
    let apps = view.visible_apps();
    let metrics = LineMetrics {
        ascender: theme::APP_CARD_LABEL_SIZE * 0.75,
        descender: -theme::APP_CARD_LABEL_SIZE * 0.25,
        line_height: theme::APP_CARD_LABEL_SIZE,
    };
    let mut shapes = vec![panel_shape, search_input.rounded_rect(colors)];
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
        let selected = index == view.selected_app;
        let hovered = view.hovered_app == Some(index);
        // Read once and handed to both the label and the fallback glyph, so the two can never
        // contrast against different assumptions about what is behind them.
        let ink = super::ui::tile_ink(selected, hovered, colors);
        shapes.push(grid.tile(index, selected, hovered, colors));
        text.push(OverlayText {
            content: app.name.clone(),
            baseline: (content.label_bounds.x, content.label_baseline_y),
            // The reference's card label uses Medium rather than the heavier Semibold.
            style: TextStyle::new(FontStack::UI, theme::APP_CARD_LABEL_SIZE, ink)
                .with_weight(crate::shared::ui::FontWeight::Medium),
            constraint: Some(TextConstraint {
                maximum_width: content.label_bounds.width,
                maximum_lines: 1,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            }),
        });
        let fallback = OverlayIconGlyph {
            content: "\u{f1b2}".into(),
            visual_bounds: content.icon_bounds,
            style: TextStyle::new(FontStack::SYMBOLS, 28.0, ink),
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
    // A search that matches nothing says so in the middle of the grid, both ways — a silently
    // empty panel under a live search field reads as broken rather than as narrow.
    if apps.is_empty() {
        text.push(OverlayText {
            content: "No Applications".into(),
            baseline: (
                grid.bounds.x,
                grid.bounds.y + grid.bounds.height * 0.5 + EMPTY_LABEL_SIZE * 0.35,
            ),
            style: TextStyle::new(FontStack::UI, EMPTY_LABEL_SIZE, colors.input_placeholder),
            constraint: Some(TextConstraint {
                maximum_width: grid.bounds.width,
                maximum_lines: 1,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::Clip,
            }),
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
    let query = view.query.text();
    let cursor_map = view
        .cursor_map
        .filter(|map| map.valid_for(query, view.query.revision()));
    let caret_x = cursor_map
        .and_then(|map| map.caret_x(view.query.cursor()))
        .unwrap_or(0.0);
    let caret_width = 1.5;
    let (editor_clip, clipped_text, underlays, editor_overlays, text_cursor_map) =
        view.search_viewport().map_or_else(
            || (None, Vec::new(), Vec::new(), Vec::new(), None),
            |viewport| {
                let scroll = (caret_x + caret_width - viewport.clip_bounds.width).max(0.0);
                let mut underlays = Vec::new();
                if let Some(selection) = view.query.selection()
                    && let Some(intervals) =
                        cursor_map.and_then(|map| map.selection_intervals(selection))
                {
                    for interval in intervals {
                        if interval.end > interval.start {
                            underlays.push(editor_line_rect(
                                viewport,
                                viewport.clip_bounds.x - scroll + interval.start,
                                interval.end - interval.start,
                                2.0,
                                colors.input_selection,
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
                            colors.input_caret,
                        )
                    })
                    .into_iter()
                    .collect();
                let editor_text = OverlayText::new(
                    // The same words the wallpaper and theme pickers use, and the same the
                    // reference uses in all three. A field that is named differently on every
                    // panel makes the reader check what this one searches, which is the one
                    // thing a search field never has to explain.
                    if query.is_empty() { "Search..." } else { query },
                    (viewport.clip_bounds.x - scroll, viewport.baseline_y),
                    TextStyle::new(
                        FontStack::UI,
                        theme::INPUT_TEXT_SIZE,
                        if query.is_empty() {
                            colors.input_placeholder
                        } else {
                            colors.input_text
                        },
                    ),
                );
                let text_cursor_map = (!query.is_empty()).then_some(TextCursorMapRequest {
                    text: OverlayText::new(
                        query,
                        (viewport.clip_bounds.x, viewport.baseline_y),
                        TextStyle::new(FontStack::UI, theme::INPUT_TEXT_SIZE, colors.input_text),
                    ),
                    revision: view.query.revision(),
                    selection: view.query.selection(),
                });
                (
                    Some(viewport.clip_bounds),
                    vec![editor_text],
                    underlays,
                    overlays,
                    text_cursor_map,
                )
            },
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
            // The same tone the placeholder wears. The magnifier is a label for the field, not a
            // control in it, and an accent would make it the loudest thing on a panel whose
            // subject is the grid below.
            style: TextStyle::new(
                FontStack::SYMBOLS,
                theme::INPUT_ICON_SIZE,
                colors.input_placeholder,
            ),
        }],
        icons,
        images: Vec::new(),
        icon_requests,
        editor_clip,
        clipped_text,
        underlays,
        editor_overlays,
        overlays: Vec::new(),
        text_cursor_map,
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
    use crate::platform::apps::AppEntry;
    use crate::runtime::overlay::{OverlayFeature, TextLineMetricsFeedback};
    use crate::shared::ui::{CursorStop, FontWeight, TextCursorMap};
    use std::path::PathBuf;

    fn app() -> AppEntry {
        AppEntry {
            comment: String::new(),
            id: "org.example.Terminal.desktop".into(),
            name: "Terminal".into(),
            generic_name: String::new(),
            exec: Some(vec!["terminal".into()]),
            terminal: false,
            dbus_activatable: false,
            icon: None,
            working_dir: None,
            desktop_path: PathBuf::from("terminal.desktop"),
            keywords: String::new(),
        }
    }

    fn supply_search_line_metrics(feature: &mut LauncherFeature) {
        feature.text_line_metrics_feedback(TextLineMetricsFeedback {
            metrics: crate::shared::ui::LineMetrics {
                ascender: 15.0,
                descender: -4.0,
                line_height: 19.0,
            },
        });
    }

    #[test]
    fn an_empty_grid_says_so_in_its_own_middle() {
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(super::super::feature::LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        supply_search_line_metrics(&mut feature);
        let composed = scene(feature.view(), false);

        let empty = composed
            .text
            .iter()
            .find(|text| text.content == "No Applications")
            .expect("an empty grid states itself");
        // Centered in the grid, both ways: the constraint centers it across the grid's width,
        // and the baseline sits at the grid's vertical middle.
        let grid = feature.view().app_grid();
        assert_eq!(empty.baseline.0, grid.bounds.x);
        assert!(empty.baseline.1 > grid.bounds.y + grid.bounds.height * 0.4);
        assert!(empty.baseline.1 < grid.bounds.y + grid.bounds.height * 0.6);
    }

    #[test]
    fn app_card_labels_use_the_reference_medium_weight() {
        let mut feature = LauncherFeature::new(vec![app()]);
        feature.handle(super::super::feature::LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        supply_search_line_metrics(&mut feature);

        let composed = scene(feature.view(), false);
        let label = composed
            .text
            .iter()
            .find(|text| text.content == "Terminal")
            .expect("the visible app has a card label");

        assert_eq!(label.style.weight, FontWeight::Medium);
    }

    #[test]
    fn scene_keeps_icon_requests_declarative_and_bounded_to_the_visible_window() {
        let mut feature = LauncherFeature::new(Vec::new());
        supply_search_line_metrics(&mut feature);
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
        supply_search_line_metrics(&mut feature);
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
        assert_eq!(scene.editor_overlays.len(), 1);
        assert!(scene.editor_overlays[0].bounds.x > scene.editor_clip.unwrap().x);
        assert!(scene.clipped_text[0].baseline.0 < scene.editor_clip.unwrap().x);
    }

    #[test]
    fn scene_uses_the_feature_search_viewport() {
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(super::super::feature::LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        supply_search_line_metrics(&mut feature);

        let viewport = feature.view().search_viewport().unwrap();
        let scene = scene(feature.view(), true);

        assert_eq!(scene.editor_clip, Some(viewport.clip_bounds));
        assert_eq!(scene.clipped_text[0].baseline.1, viewport.baseline_y);
        assert_eq!(scene.editor_overlays[0].bounds.y, viewport.line_bounds.y);
    }
}
