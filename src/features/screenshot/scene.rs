use super::model::{DelayAction, ScreenshotFocus, ScreenshotModel, Target};
use super::ui::{layout::Layout, theme};
use crate::runtime::overlay::{OverlayIconGlyph, OverlayScene, OverlayText};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, LineMetrics, Rect, RoundedRect, TextAlignment,
    TextConstraint, TextOverflow, TextStyle, ToggleSwitch, stable_baseline_in_box,
};

const FALLBACK_TEXT_METRICS: LineMetrics = LineMetrics {
    ascender: 12.0,
    descender: -4.0,
    line_height: 16.0,
};

#[cfg(test)]
pub(crate) fn scene(model: ScreenshotModel, width: i32, height: i32) -> OverlayScene {
    scene_with_delay_value_metrics(model, width, height, None)
}

pub(super) fn scene_with_delay_value_metrics(
    model: ScreenshotModel,
    width: i32,
    height: i32,
    delay_value_metrics: Option<LineMetrics>,
) -> OverlayScene {
    let layout = Layout::centered(width, height);
    let mut panel = RoundedRect::new(
        layout.modal,
        CornerRadii::all(theme::PANEL_RADIUS),
        theme::PANEL,
    );
    panel.border = Some(Border {
        width: 2.0,
        color: theme::BORDER,
    });
    let preview = RoundedRect::new(
        layout.image,
        CornerRadii::all(theme::PREVIEW_RADIUS),
        theme::FIELD,
    );
    let mut shapes = vec![panel, preview];
    for card in layout.targets {
        let selected = model.target == card.target;
        let mut choice = RoundedRect::new(
            card.bounds,
            CornerRadii::all(theme::CARD_RADIUS),
            if selected || model.hovered_target == Some(card.target) {
                theme::FIELD
            } else {
                theme::PANEL
            },
        );
        if selected {
            choice.border = Some(Border {
                width: 2.0,
                color: theme::FIELD_BORDER_FOCUSED,
            });
        }
        shapes.push(choice);
    }
    let mut delay_field = RoundedRect::new(
        layout.delay,
        CornerRadii::all(theme::FIELD_RADIUS),
        theme::FIELD,
    );
    if model.focus == ScreenshotFocus::Delay {
        delay_field.border = Some(Border {
            width: theme::FIELD_BORDER_WIDTH,
            color: theme::FIELD_BORDER_FOCUSED,
        });
    }
    shapes.push(delay_field);
    let hovered_delay_circle = model
        .hovered_delay_action
        .map(|action| delay_hover_circle(layout.delay, action));
    if let Some(circle) = hovered_delay_circle {
        shapes.push(RoundedRect::new(
            circle,
            CornerRadii::all(effective_pill_radius(layout.delay)),
            theme::FIELD_BORDER,
        ));
    }
    let cursor_switch = ToggleSwitch::new(
        layout.cursor_switch,
        model.include_cursor,
        theme::FIELD_BORDER_FOCUSED,
        theme::FIELD,
        theme::PANEL,
        theme::CURSOR_SWITCH_THUMB_OFF,
    );
    if model.focus == ScreenshotFocus::Cursor {
        let outline_offset = 4.0;
        let mut focus_outline = RoundedRect::new(
            crate::shared::ui::Rect::new(
                layout.cursor_switch.x - outline_offset,
                layout.cursor_switch.y - outline_offset,
                layout.cursor_switch.width + outline_offset * 2.0,
                layout.cursor_switch.height + outline_offset * 2.0,
            ),
            CornerRadii::all((layout.cursor_switch.height + outline_offset * 2.0) * 0.5),
            Color::TRANSPARENT,
        );
        focus_outline.border = Some(Border {
            width: theme::FIELD_BORDER_WIDTH,
            color: theme::FIELD_BORDER_FOCUSED,
        });
        shapes.push(focus_outline);
    }
    shapes.extend([cursor_switch.track, cursor_switch.thumb]);
    let style = |size, color| TextStyle::new(FontStack::UI, size, color);
    let target_content = |target| match target {
        Target::All => ("󰍺", "All"),
        Target::Monitor => ("󰍹", "Monitor"),
        Target::Window => ("", "Window"),
        Target::Area => ("", "Area"),
    };
    let mut text = vec![
        OverlayText::new(
            "Cursor",
            (layout.cursor_label.x, layout.cursor_label.y + 12.0),
            style(16.0, theme::TEXT),
        ),
        OverlayText::new(
            "Delay",
            (layout.delay_label.x, layout.delay_label.y + 12.0),
            style(16.0, theme::TEXT),
        ),
        OverlayText::new(
            model.delay_seconds.to_string(),
            (
                layout.delay_value.x,
                stable_baseline_in_box(
                    layout.delay,
                    delay_value_metrics.unwrap_or(FALLBACK_TEXT_METRICS),
                ),
            ),
            style(16.0, theme::TEXT),
        ),
    ];
    text[1].constraint = Some(TextConstraint {
        maximum_width: layout.delay_label.width,
        alignment: TextAlignment::Start,
        overflow: TextOverflow::Clip,
    });
    text[2].constraint = Some(TextConstraint {
        maximum_width: layout.delay_value.width,
        alignment: TextAlignment::Center,
        overflow: TextOverflow::Clip,
    });
    let mut icon_glyphs = Vec::with_capacity(layout.targets.len() + 2);
    for card in layout.targets {
        let (glyph, label) = target_content(card.target);
        let mut label_text = OverlayText::new(
            label,
            (card.label_bounds.x, card.label_bounds.y + 12.0),
            style(16.0, theme::TEXT),
        );
        label_text.constraint = Some(TextConstraint {
            maximum_width: card.label_bounds.width,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::Clip,
        });
        text.push(label_text);
        icon_glyphs.push(OverlayIconGlyph {
            content: glyph.into(),
            visual_bounds: card.icon_bounds,
            style: TextStyle::new(
                FontStack::SYMBOLS,
                36.0,
                if model.target == card.target {
                    theme::FIELD_BORDER_FOCUSED
                } else {
                    theme::TEXT
                },
            ),
        });
    }
    icon_glyphs.extend([
        OverlayIconGlyph {
            content: "".into(),
            visual_bounds: layout.delay_decrement_icon,
            style: TextStyle::new(FontStack::SYMBOLS, 20.0, theme::TEXT),
        },
        OverlayIconGlyph {
            content: "".into(),
            visual_bounds: layout.delay_increment_icon,
            style: TextStyle::new(FontStack::SYMBOLS, 20.0, theme::TEXT),
        },
    ]);
    OverlayScene {
        shapes,
        text,
        icon_glyphs,
        ..OverlayScene::default()
    }
}

fn effective_pill_radius(bounds: Rect) -> f32 {
    theme::FIELD_RADIUS.min(bounds.width.min(bounds.height) * 0.5)
}

fn delay_hover_circle(delay: Rect, action: DelayAction) -> Rect {
    let diameter = delay.height;
    let x = match action {
        DelayAction::Decrement => delay.x,
        DelayAction::Increment => delay.x + delay.width - diameter,
    };
    Rect::new(x, delay.y, diameter, diameter)
}

#[cfg(test)]
mod tests {
    use super::{scene, scene_with_delay_value_metrics};
    use crate::{
        features::screenshot::model::{ScreenshotFocus, ScreenshotModel},
        runtime::overlay::OverlayScene,
        shared::ui::{Border, Color, CornerRadii, LineMetrics, stable_baseline_in_box},
    };

    #[test]
    fn scene_uses_the_reference_panel_tokens_without_header_copy() {
        let scene = scene(ScreenshotModel::default(), 1920, 1080);
        assert!(scene.shapes.first().is_some_and(|shape| shape.border
            == Some(Border {
                width: 2.0,
                color: super::theme::BORDER,
            })));
        assert!(!scene.text.iter().any(|text| matches!(
            text.content.as_str(),
            "Screenshot options" | "Choose local intent only. No capture will start."
        )));
        for label in ["All", "Monitor", "Window", "Area", "Cursor", "Delay", "0"] {
            assert!(scene.text.iter().any(|text| text.content == label));
        }
        assert!(scene.images.is_empty());
        assert_eq!(scene.shapes[1].fill, super::theme::FIELD);
        assert_eq!(
            scene.shapes[0].radii,
            CornerRadii::all(super::theme::PANEL_RADIUS)
        );
        assert_eq!(
            scene.shapes[1].radii,
            CornerRadii::all(super::theme::PREVIEW_RADIUS)
        );
        assert_ne!(scene.shapes[0].radii, scene.shapes[1].radii);
    }

    #[test]
    fn delay_uses_an_unbordered_pill_field_with_numeric_only_symbol_actions() {
        let layout = crate::features::screenshot::ui::layout::Layout::centered(1920, 1080);
        let scene = scene(
            ScreenshotModel {
                delay_seconds: 99,
                ..ScreenshotModel::default()
            },
            1920,
            1080,
        );
        let delay_field = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.delay)
            .unwrap();

        assert_eq!(delay_field.fill, super::theme::FIELD);
        assert_eq!(delay_field.bounds.width, 128.0);
        assert_eq!(
            delay_field.radii,
            CornerRadii::all(super::theme::FIELD_RADIUS)
        );
        assert_eq!(delay_field.border, None);
        assert_eq!(
            scene
                .icon_glyphs
                .iter()
                .skip(4)
                .map(|glyph| glyph.content.as_str())
                .collect::<Vec<_>>(),
            ["", ""]
        );
        assert!(
            scene
                .icon_glyphs
                .iter()
                .skip(4)
                .all(|glyph| { glyph.style.font_stack == crate::shared::ui::FontStack::SYMBOLS })
        );
        assert_eq!(
            scene.icon_glyphs[4].visual_bounds,
            layout.delay_decrement_icon
        );
        assert_eq!(
            scene.icon_glyphs[5].visual_bounds,
            layout.delay_increment_icon
        );
        assert_eq!(layout.delay_value.width, 24.0);
        assert!(scene.text.iter().any(|text| {
            text.content == "99"
                && text.constraint.is_some_and(|constraint| {
                    constraint.alignment == crate::shared::ui::TextAlignment::Center
                        && constraint.maximum_width == layout.delay_value.width
                })
        }));
    }

    #[test]
    fn delay_field_uses_the_accent_border_only_while_tab_focused() {
        let layout = crate::features::screenshot::ui::layout::Layout::centered(1920, 1080);
        let neutral_scene = scene(ScreenshotModel::default(), 1920, 1080);
        let focused_scene = scene(
            ScreenshotModel {
                focus: ScreenshotFocus::Delay,
                ..ScreenshotModel::default()
            },
            1920,
            1080,
        );
        let border_for = |scene: &OverlayScene| {
            scene
                .shapes
                .iter()
                .find(|shape| shape.bounds == layout.delay)
                .and_then(|shape| shape.border)
                .unwrap()
                .color
        };

        assert_eq!(
            neutral_scene
                .shapes
                .iter()
                .find(|shape| shape.bounds == layout.delay)
                .and_then(|shape| shape.border),
            None
        );
        assert_eq!(
            border_for(&focused_scene),
            super::theme::FIELD_BORDER_FOCUSED
        );
    }

    #[test]
    fn cursor_switch_reflects_the_model_without_textual_state() {
        let layout = crate::features::screenshot::ui::layout::Layout::centered(600, 400);
        let on_scene = scene(ScreenshotModel::default(), 600, 400);
        let off_scene = scene(
            ScreenshotModel {
                include_cursor: false,
                ..ScreenshotModel::default()
            },
            600,
            400,
        );

        assert!(
            !on_scene
                .text
                .iter()
                .any(|text| matches!(text.content.as_str(), "On" | "Off"))
        );
        let on_switch = on_scene
            .shapes
            .iter()
            .filter(|shape| {
                shape.bounds == layout.cursor_switch
                    || shape.bounds.height == layout.cursor_switch.height
            })
            .collect::<Vec<_>>();
        let off_switch = off_scene
            .shapes
            .iter()
            .filter(|shape| {
                shape.bounds == layout.cursor_switch
                    || shape.bounds.height == layout.cursor_switch.height
            })
            .collect::<Vec<_>>();
        assert_eq!(on_switch[0].bounds, layout.cursor_switch);
        assert_eq!(on_switch[0].fill, super::theme::FIELD_BORDER_FOCUSED);
        assert_eq!(off_switch[0].fill, super::theme::FIELD);
        assert_eq!(on_switch[1].fill, super::theme::PANEL);
        assert_eq!(off_switch[1].fill, super::theme::CURSOR_SWITCH_THUMB_OFF);
        assert_eq!(on_switch[0].border, None);
        assert_eq!(off_switch[0].border, None);
        assert!(on_switch[1].bounds.x > off_switch[1].bounds.x);
    }

    #[test]
    fn cursor_focus_adds_the_reference_accent_outline() {
        let layout = crate::features::screenshot::ui::layout::Layout::centered(600, 400);
        let scene = scene(
            ScreenshotModel {
                focus: ScreenshotFocus::Cursor,
                ..ScreenshotModel::default()
            },
            600,
            400,
        );
        let outline = scene
            .shapes
            .iter()
            .find(|shape| {
                shape.bounds.x == layout.cursor_switch.x - 4.0
                    && shape.bounds.y == layout.cursor_switch.y - 4.0
                    && shape.bounds.width == layout.cursor_switch.width + 8.0
                    && shape.bounds.height == layout.cursor_switch.height + 8.0
            })
            .unwrap();

        assert_eq!(outline.fill, Color::TRANSPARENT);
        assert_eq!(
            outline.border,
            Some(Border {
                width: super::theme::FIELD_BORDER_WIDTH,
                color: super::theme::FIELD_BORDER_FOCUSED,
            })
        );
    }

    #[test]
    fn target_cards_use_reference_selected_and_unselected_states() {
        let model = ScreenshotModel {
            target: crate::features::screenshot::model::Target::Window,
            ..ScreenshotModel::default()
        };
        let scene = scene(model, 600, 400);

        assert_eq!(
            scene
                .icon_glyphs
                .iter()
                .take(4)
                .map(|glyph| glyph.content.as_str())
                .collect::<Vec<_>>(),
            ["󰍺", "󰍹", "", ""]
        );
        assert!(scene.icon_glyphs.iter().take(4).all(|glyph| {
            glyph.style.font_stack == crate::shared::ui::FontStack::SYMBOLS
                && glyph.style.size == 36.0
                && glyph.visual_bounds.width == 52.0
                && glyph.visual_bounds.height == 52.0
        }));
        for label in ["All", "Monitor", "Window", "Area"] {
            assert!(scene.text.iter().any(|text| {
                text.content == label
                    && text.style.size == 16.0
                    && text.constraint.is_some_and(|constraint| {
                        constraint.alignment == crate::shared::ui::TextAlignment::Center
                    })
            }));
        }
        assert_eq!(
            scene.shapes[2..6]
                .iter()
                .filter(|shape| shape.border.is_some())
                .count(),
            1
        );
        assert!(
            scene.shapes[2..6]
                .iter()
                .all(|shape| shape.radii == CornerRadii::all(super::theme::CARD_RADIUS))
        );
        assert_eq!(scene.shapes[4].fill, super::theme::FIELD);
        assert_eq!(
            scene.shapes[4].border.unwrap().color,
            super::theme::FIELD_BORDER_FOCUSED
        );
        assert!(
            scene.shapes[2..6]
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != 2)
                .all(|(_, shape)| shape.fill == super::theme::PANEL)
        );
        assert_eq!(
            scene.icon_glyphs[2].style.color,
            super::theme::FIELD_BORDER_FOCUSED
        );
        assert!(
            scene
                .icon_glyphs
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != 2)
                .all(|(_, glyph)| glyph.style.color == super::theme::TEXT)
        );
    }

    #[test]
    fn target_selection_wins_over_hover_and_stepper_hover_only_changes_background() {
        use crate::features::screenshot::model::{DelayAction, Target};
        let layout = crate::features::screenshot::ui::layout::Layout::centered(1920, 1080);
        let selected_scene = scene(
            ScreenshotModel {
                target: Target::Window,
                hovered_target: Some(Target::Window),
                ..ScreenshotModel::default()
            },
            1920,
            1080,
        );

        let selected = selected_scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.targets[2].bounds)
            .unwrap();
        assert_eq!(selected.fill, super::theme::FIELD);
        assert_eq!(
            selected.border,
            Some(Border {
                width: super::theme::FIELD_BORDER_WIDTH,
                color: super::theme::FIELD_BORDER_FOCUSED,
            })
        );
        let default_scene = scene(ScreenshotModel::default(), 1920, 1080);
        assert_eq!(
            default_scene.icon_glyphs[4].visual_bounds,
            crate::shared::ui::Rect::new(layout.delay.x + 12.0, layout.delay.y + 12.0, 20.0, 20.0,)
        );
        assert_eq!(
            default_scene.icon_glyphs[5].visual_bounds,
            crate::shared::ui::Rect::new(
                layout.delay.x + layout.delay.width - 32.0,
                layout.delay.y + 12.0,
                20.0,
                20.0,
            )
        );
        assert_eq!(layout.delay_decrement.width, 52.0);
        assert_eq!(layout.delay_decrement.height, 44.0);
        assert_eq!(layout.delay_increment.width, 52.0);
        assert_eq!(layout.delay_increment.height, 44.0);
        for (action, expected_x) in [
            (DelayAction::Decrement, layout.delay.x),
            (
                DelayAction::Increment,
                layout.delay.x + layout.delay.width - layout.delay.height,
            ),
        ] {
            let action_scene = scene(
                ScreenshotModel {
                    hovered_delay_action: Some(action),
                    ..ScreenshotModel::default()
                },
                1920,
                1080,
            );
            let action_hover = action_scene
                .shapes
                .iter()
                .find(|shape| shape.fill == super::theme::FIELD_BORDER && shape.border.is_none())
                .unwrap();
            let delay_field = action_scene
                .shapes
                .iter()
                .find(|shape| shape.bounds == layout.delay)
                .unwrap();
            assert_eq!(action_hover.bounds.height, layout.delay.height);
            assert_eq!(action_hover.bounds.y, layout.delay.y);
            assert_eq!(
                action_hover.bounds.y + action_hover.bounds.height,
                layout.delay.y + layout.delay.height
            );
            assert_eq!(
                action_hover.sanitized().radii,
                delay_field.sanitized().radii
            );
            assert_eq!(action_hover.bounds.x, expected_x);
            assert_eq!(
                [
                    action_scene.icon_glyphs[4].visual_bounds,
                    action_scene.icon_glyphs[5].visual_bounds,
                ],
                [
                    default_scene.icon_glyphs[4].visual_bounds,
                    default_scene.icon_glyphs[5].visual_bounds,
                ],
                "{action:?} hover must not move either delay glyph"
            );
        }

        let hovered_scene = scene(
            ScreenshotModel {
                hovered_target: Some(Target::Monitor),
                ..ScreenshotModel::default()
            },
            1920,
            1080,
        );
        let hovered = hovered_scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.targets[1].bounds)
            .unwrap();
        assert_eq!(hovered.fill, super::theme::FIELD);
        assert_eq!(hovered.border, None);
        assert!(
            !hovered_scene
                .shapes
                .iter()
                .any(|shape| shape.fill == super::theme::FIELD_BORDER && shape.border.is_none())
        );
    }

    #[test]
    fn delay_value_centers_the_renderer_line_box_in_the_stepper_field() {
        let metrics = LineMetrics {
            ascender: 11.0,
            descender: -4.0,
            line_height: 18.0,
        };
        let layout = crate::features::screenshot::ui::layout::Layout::centered(1920, 1080);
        let scene =
            scene_with_delay_value_metrics(ScreenshotModel::default(), 1920, 1080, Some(metrics));
        let value = scene.text.iter().find(|text| text.content == "0").unwrap();

        assert_eq!(value.baseline.0, layout.delay_value.x);
        assert_eq!(
            value.baseline.1,
            stable_baseline_in_box(layout.delay, metrics)
        );
        assert_eq!(
            value.baseline.1 - metrics.ascender,
            layout.delay.y + (layout.delay.height - metrics.line_height) * 0.5
        );
        assert_eq!(value.constraint.unwrap().maximum_width, 24.0);
    }
}
