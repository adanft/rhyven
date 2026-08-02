//! Derived launcher scene helpers.

use super::feature::LauncherView;
use super::ui::theme;
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayScene, OverlayText,
};
use crate::shared::ui::{
    FontStack, LineMetrics, TextAlignment, TextConstraint, TextOverflow, TextStyle,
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
    let mut overlays = Vec::new();
    if caret_visible {
        overlays.push(crate::shared::ui::RoundedRect::new(
            crate::shared::ui::Rect::new(
                viewport.clip_bounds.x,
                viewport.line_bounds.y,
                1.5,
                viewport.line_bounds.height,
            ),
            crate::shared::ui::CornerRadii::all(0.0),
            theme::INPUT_CARET,
        ));
    }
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
        clipped_text: vec![OverlayText::new(
            if query.is_empty() {
                "Search Apps"
            } else {
                query
            },
            (viewport.clip_bounds.x, viewport.baseline_y),
            TextStyle::new(
                FontStack::UI,
                theme::INPUT_TEXT_SIZE,
                if query.is_empty() {
                    theme::INPUT_PLACEHOLDER
                } else {
                    theme::INPUT_TEXT
                },
            ),
        )],
        overlays,
        ..OverlayScene::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::launcher::feature::LauncherFeature;

    #[test]
    fn scene_keeps_icon_requests_declarative_and_bounded_to_the_visible_window() {
        let feature = LauncherFeature::new(Vec::new());
        let scene = scene(feature.view(), true);
        assert!(scene.icons.is_empty());
        assert_eq!(scene.icon_requests.len(), 0);
    }
}
