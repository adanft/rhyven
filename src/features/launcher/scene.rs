//! Derived launcher scene helpers.

use super::feature::LauncherView;
use super::ui::theme;
use super::ui::theme::Colors;
use crate::runtime::overlay::editor;
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayScene, OverlayText,
};
use crate::shared::ui::{
    FontStack, LineMetrics, Modal, Rect, TextAlignment, TextConstraint, TextOverflow, TextStyle,
    field,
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
    let search_input = panel
        .search_input(view.width, view.height)
        .focused(view.field_focused);
    let grid = view.app_grid();
    let apps = view.visible_apps();
    let metrics = LineMetrics {
        ascender: theme::APP_CARD_LABEL_SIZE * 0.75,
        descender: -theme::APP_CARD_LABEL_SIZE * 0.25,
        line_height: theme::APP_CARD_LABEL_SIZE,
    };
    // Under the panel and before anything else: the wash is what parts a floating panel from the
    // desktop behind it, and it dims in the shell's one scrim role rather than in one of its own.
    let mut shapes = vec![
        Modal::backdrop(
            Rect::new(0.0, 0.0, view.width as f32, view.height as f32),
            &view.theme.palette,
        ),
        panel_shape,
        search_input.rounded_rect(&view.theme.palette),
    ];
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
            tints: Vec::new(),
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
            pixels: None,
            bounds: content.icon_bounds,
            clip: None,
            fallback,
        });
    }
    // A search that matches nothing says so in the middle of the grid, both ways — a silently
    // empty panel under a live search field reads as broken rather than as narrow.
    if apps.is_empty() {
        text.push(OverlayText {
            content: crate::shared::i18n::tr(view.language, "No Applications").into(),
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
            tints: Vec::new(),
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
    let mut scene = OverlayScene {
        shapes,
        text,
        icon_glyphs: vec![OverlayIconGlyph {
            content: "\u{f002}".into(),
            visual_bounds: search_input
                .icon_bounds()
                .expect("the launcher's field keeps a slot for its magnifier"),
            // The same tone the placeholder wears. The magnifier is a label for the field, not a
            // control in it, and an accent would make it the loudest thing on a panel whose
            // subject is the grid below.
            style: TextStyle::new(
                FontStack::SYMBOLS,
                field::ICON_SIZE,
                colors.input_placeholder,
            ),
        }],
        icons,
        icon_requests,
        ..OverlayScene::default()
    };
    // Drawn into the scene rather than assembled beside it, because the field is the one part of
    // this panel that four other panels also have — and one drawing of it is what keeps them from
    // behaving differently.
    if let Some(viewport) = view.search_viewport() {
        editor::compose(
            &mut scene,
            editor::Editor {
                viewport,
                query: view.query,
                cursor_map: view.cursor_map,
                caret_visible,
                placeholder: crate::shared::i18n::tr(view.language, "Search..."),
                size: field::TEXT_SIZE,
                colors: editor::EditorColors {
                    text: colors.input_text,
                    placeholder: colors.input_placeholder,
                    selection: colors.input_selection,
                    selected_text: colors.input_selected_text,
                    caret: colors.input_caret,
                },
            },
        );
    }
    scene
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::launcher::feature::LauncherFeature;
    use crate::platform::apps::AppEntry;
    use crate::runtime::overlay::{OverlayFeature, TextLineMetricsFeedback};
    use crate::shared::ui::{CornerRadii, CursorStop, FontWeight, TextCursorMap};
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
    fn the_launcher_dims_the_screen_in_the_shells_one_scrim_role() {
        // The panel drew straight onto the desktop before this, so it had nothing behind it to
        // stand against. The wash it stands on now is the shell's, not one of its own.
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(super::super::feature::LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        supply_search_line_metrics(&mut feature);
        let palette = feature.view().theme.palette;
        let composed = scene(feature.view(), false);

        assert_eq!(
            composed.shapes[0],
            Modal::backdrop(Rect::new(0.0, 0.0, 1280.0, 720.0), &palette)
        );
        assert_eq!(composed.shapes[0].fill, palette.scrim);
        // And the panel still stands on it rather than being covered by it.
        assert_eq!(
            composed.shapes[1].bounds,
            super::super::ui::Panel::launcher().bounds(1280, 720)
        );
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
    fn the_launcher_field_is_the_shells_one_field() {
        // Not a lookalike built from the same numbers: the height, the pill, the size the text is
        // set in and the tone the well takes all come from `shared::ui::field`, so this panel
        // cannot drift away from the other three without failing here.
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(super::super::feature::LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        supply_search_line_metrics(&mut feature);
        let search = super::super::ui::Panel::launcher()
            .search_input(1280, 720)
            .focused(true);
        let palette = feature.view().theme.palette;
        let composed = scene(feature.view(), true);
        let well = composed
            .shapes
            .iter()
            .find(|shape| shape.bounds == search.bounds)
            .expect("the field's own well");

        assert_eq!(search.bounds.height, field::HEIGHT);
        assert_eq!(well.radii, CornerRadii::all(field::RADIUS));
        assert_eq!(well.border, None);
        assert_eq!(well.fill, field::fill(true, &palette));
        assert_eq!(composed.clipped_text[0].style.size, field::TEXT_SIZE);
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
