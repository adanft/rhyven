use super::model::{DelayAction, ScreenshotFocus, ScreenshotModel, Target};
use super::ui::theme::Colors;
use super::ui::{
    layout::{CropFrame, Layout},
    theme,
};
use crate::runtime::overlay::{
    OverlayIconGlyph, OverlayImage, OverlayScene, OverlayText, TextCursorMapRequest,
};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, InputViewport, LineMetrics, Rect, RoundedRect,
    TextAlignment, TextConstraint, TextCursorMap, TextInput, TextOverflow, TextStyle, ToggleSwitch,
};

pub(super) const FALLBACK_TEXT_METRICS: LineMetrics = LineMetrics {
    ascender: 12.0,
    descender: -4.0,
    line_height: 16.0,
};

type DelayEditor = (
    Option<Rect>,
    Vec<OverlayText>,
    Vec<RoundedRect>,
    Vec<RoundedRect>,
    Option<TextCursorMapRequest>,
);

use crate::theme::Theme;

#[cfg(test)]
pub(crate) fn scene(
    model: ScreenshotModel,
    theme: &Theme,
    width: i32,
    height: i32,
) -> OverlayScene {
    let mut delay_input = TextInput::default();
    let _ = delay_input.insert(&model.delay_seconds.to_string());
    scene_with_delay_value_metrics(
        &model,
        theme,
        DelayField {
            input: Some(&delay_input),
            ..DelayField::default()
        },
        width,
        height,
    )
}

/// Everything the delay field needs to draw itself: its text, the shaped map that positions a
/// caret in that text, the metrics its viewport is measured against, and whether the caret is on
/// this blink.
///
/// Grouped because they are one subject. Passed separately they were four of this function's
/// arguments and read as unrelated knobs, when in fact none of them means anything without the
/// others.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DelayField<'a> {
    pub input: Option<&'a TextInput>,
    pub cursor_map: Option<&'a TextCursorMap>,
    pub value_metrics: Option<LineMetrics>,
    pub caret_visible: bool,
}

pub(super) fn scene_with_delay_value_metrics(
    model: &ScreenshotModel,
    theme: &Theme,
    delay: DelayField<'_>,
    width: i32,
    height: i32,
) -> OverlayScene {
    let layout = Layout::centered(width, height);
    let colors = Colors::resolve(&theme.palette);
    let fallback_input = TextInput::default();
    let delay_input = delay.input.unwrap_or(&fallback_input);
    let delay_cursor_map = delay.cursor_map;
    let delay_value_metrics = delay.value_metrics;
    let caret_visible = delay.caret_visible;
    let mut panel = RoundedRect::new(
        layout.modal,
        CornerRadii::all(theme::PANEL_RADIUS),
        colors.panel,
    );
    panel.border = Some(Border {
        width: 2.0,
        color: colors.border,
    });
    let preview = RoundedRect::new(
        layout.image,
        CornerRadii::all(theme::PREVIEW_RADIUS),
        colors.field,
    );
    let mut shapes = vec![panel, preview];
    let images = vec![OverlayImage {
        source: "/home/dioby/Wallpapers/ign_megumin_dark.png".into(),
        pixels: None,
        bounds: layout.image,
        corner_radius: theme::PREVIEW_RADIUS,
    }];
    for card in layout.targets {
        let selected = model.target == card.target;
        let mut choice = RoundedRect::new(
            card.bounds,
            CornerRadii::all(theme::CARD_RADIUS),
            if selected || model.hovered_target == Some(card.target) {
                colors.field
            } else {
                colors.panel
            },
        );
        if selected {
            choice.border = Some(Border {
                width: 2.0,
                color: colors.field_border_focused,
            });
        }
        shapes.push(choice);
    }
    let mut delay_field = RoundedRect::new(
        layout.delay,
        CornerRadii::all(theme::FIELD_RADIUS),
        colors.field,
    );
    if model.focus == ScreenshotFocus::Delay {
        delay_field.border = Some(Border {
            width: theme::FIELD_BORDER_WIDTH,
            color: colors.field_border_focused,
        });
    }
    shapes.push(delay_field);
    let hovered_delay_circle = model
        .hovered_delay_action
        .map(|action| delay_hover_circle(layout.delay, action));
    if let Some(circle) = hovered_delay_circle {
        shapes.push(RoundedRect::new(
            circle,
            CornerRadii::all(effective_pill_radius(circle)),
            colors.field_border,
        ));
    }
    let cursor_switch = ToggleSwitch::new(
        layout.cursor_switch,
        model.include_cursor,
        colors.field_border_focused,
        colors.field,
        colors.panel,
        colors.cursor_switch_thumb_off,
    );
    shapes.extend([cursor_switch.track, cursor_switch.thumb]);
    let delay_viewport = layout
        .delay_input()
        .viewport(delay_value_metrics.unwrap_or(FALLBACK_TEXT_METRICS));
    let style = |size, color| TextStyle::new(FontStack::UI, size, color);
    let target_content = |target| match target {
        Target::All => ("󰍺", "All"),
        Target::Monitor => ("󰍹", "Monitor"),
        Target::Window => ("󰙀", "Window"),
        Target::Area => ("󰆞", "Area"),
    };
    let mut text = vec![
        OverlayText::new(
            "Cursor",
            (layout.cursor_label.x, layout.cursor_label.y + 12.0),
            style(16.0, colors.text),
        ),
        OverlayText::new(
            "Delay",
            (layout.delay_label.x, layout.delay_label.y + 12.0),
            style(16.0, colors.text),
        ),
        OverlayText::new(
            model.delay_seconds.to_string(),
            (delay_viewport.clip_bounds.x, delay_viewport.baseline_y),
            style(16.0, colors.text),
        ),
    ];
    text[1].constraint = Some(TextConstraint {
        maximum_width: layout.delay_label.width,
        maximum_lines: 1,
        alignment: TextAlignment::Start,
        overflow: TextOverflow::Clip,
    });
    if model.focus == ScreenshotFocus::Delay {
        text.pop();
    } else {
        text[2].constraint = Some(TextConstraint {
            maximum_width: delay_viewport.clip_bounds.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::Clip,
        });
    }
    let mut icon_glyphs = Vec::with_capacity(layout.targets.len() + 2);
    for card in layout.targets {
        let (glyph, label) = target_content(card.target);
        let mut label_text = OverlayText::new(
            label,
            (card.label_bounds.x, card.label_bounds.y + 12.0),
            style(16.0, colors.text),
        );
        label_text.constraint = Some(TextConstraint {
            maximum_width: card.label_bounds.width,
            maximum_lines: 1,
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
                    colors.field_border_focused
                } else {
                    colors.target_icon
                },
            ),
        });
    }
    icon_glyphs.extend([
        OverlayIconGlyph {
            content: "".into(),
            visual_bounds: layout.delay_decrement_icon,
            style: TextStyle::new(FontStack::SYMBOLS, 20.0, colors.text),
        },
        OverlayIconGlyph {
            content: "".into(),
            visual_bounds: layout.delay_increment_icon,
            style: TextStyle::new(FontStack::SYMBOLS, 20.0, colors.text),
        },
    ]);
    let (editor_clip, clipped_text, underlays, editor_overlays, text_cursor_map) = delay_editor(
        model,
        delay_input,
        delay_cursor_map,
        layout,
        delay_value_metrics,
        caret_visible,
        colors,
    );
    OverlayScene {
        shapes,
        images,
        text,
        icon_glyphs,
        editor_clip,
        clipped_text,
        underlays,
        editor_overlays,
        overlays: crop_overlay(layout.crop_frame(), colors),
        text_cursor_map,
        ..OverlayScene::default()
    }
}

fn crop_overlay(crop: CropFrame, colors: Colors) -> Vec<RoundedRect> {
    let mut shapes = Vec::with_capacity(13);
    for (index, bounds) in crop.scrims.into_iter().enumerate() {
        let radii = match index {
            0 => CornerRadii {
                top_left: theme::PREVIEW_RADIUS,
                top_right: theme::PREVIEW_RADIUS,
                bottom_right: 0.0,
                bottom_left: 0.0,
            },
            2 => CornerRadii {
                top_left: 0.0,
                top_right: 0.0,
                bottom_right: theme::PREVIEW_RADIUS,
                bottom_left: theme::PREVIEW_RADIUS,
            },
            _ => CornerRadii::all(0.0),
        };
        shapes.push(RoundedRect::new(bounds, radii, colors.crop_scrim));
    }
    let mut selection = RoundedRect::new(crop.bounds, CornerRadii::all(0.0), Color::TRANSPARENT);
    selection.border = Some(Border {
        width: 1.0,
        color: colors.border,
    });
    shapes.push(selection);
    for handle in crop.handles {
        shapes.push(RoundedRect::new(
            handle,
            CornerRadii::all(handle.width * 0.5),
            colors.field_border_focused,
        ));
    }
    shapes
}

fn delay_editor(
    model: &ScreenshotModel,
    delay_input: &TextInput,
    delay_cursor_map: Option<&TextCursorMap>,
    layout: Layout,
    metrics: Option<LineMetrics>,
    caret_visible: bool,
    colors: Colors,
) -> DelayEditor {
    if model.focus != ScreenshotFocus::Delay {
        return (None, Vec::new(), Vec::new(), Vec::new(), None);
    }
    let viewport = layout
        .delay_input()
        .viewport(metrics.unwrap_or(FALLBACK_TEXT_METRICS));
    let map =
        delay_cursor_map.filter(|map| map.valid_for(delay_input.text(), delay_input.revision()));
    let offset = centered_delay_offset(viewport, delay_input, map);
    let caret_x = map
        .and_then(|map| map.caret_x(delay_input.cursor()))
        .unwrap_or(0.0);
    let mut underlays = Vec::new();
    if let Some(selection) = delay_input.selection()
        && let Some(intervals) = map.and_then(|map| map.selection_intervals(selection))
    {
        for interval in intervals {
            if interval.end > interval.start {
                underlays.push(editor_line_rect(
                    viewport,
                    viewport.clip_bounds.x + offset + interval.start,
                    interval.end - interval.start,
                    2.0,
                    colors.field_border,
                ));
            }
        }
    }
    let overlays = caret_visible
        .then(|| {
            editor_line_rect(
                viewport,
                viewport.clip_bounds.x + offset + caret_x,
                1.5,
                0.0,
                colors.text,
            )
        })
        .into_iter()
        .collect();
    let style = TextStyle::new(FontStack::UI, 16.0, colors.text);
    let mut editor_text = OverlayText::new(
        delay_input.text(),
        (viewport.clip_bounds.x, viewport.baseline_y),
        style,
    );
    editor_text.constraint = Some(TextConstraint {
        maximum_width: viewport.clip_bounds.width,
        maximum_lines: 1,
        alignment: TextAlignment::Center,
        overflow: TextOverflow::Clip,
    });
    let mut map_text = OverlayText::new(
        delay_input.text(),
        (viewport.clip_bounds.x, viewport.baseline_y),
        style,
    );
    map_text.constraint = editor_text.constraint;
    (
        Some(viewport.clip_bounds),
        vec![editor_text],
        underlays,
        overlays,
        Some(TextCursorMapRequest {
            text: map_text,
            revision: delay_input.revision(),
            selection: delay_input.selection(),
        }),
    )
}

pub(super) fn centered_delay_offset(
    viewport: InputViewport,
    delay_input: &TextInput,
    map: Option<&TextCursorMap>,
) -> f32 {
    let Some(map) = map else {
        return 0.0;
    };
    let advance = map.caret_x(delay_input.text().len()).unwrap_or(0.0);
    ((viewport.clip_bounds.width - advance).max(0.0)) * 0.5
}

fn editor_line_rect(
    viewport: crate::shared::ui::InputViewport,
    x: f32,
    width: f32,
    radius: f32,
    color: Color,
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

fn effective_pill_radius(bounds: Rect) -> f32 {
    theme::FIELD_RADIUS.min(bounds.width.min(bounds.height) * 0.5)
}

fn delay_hover_circle(delay: Rect, action: DelayAction) -> Rect {
    const HOVER_CIRCLE_DIAMETER: f32 = 40.0;
    const HOVER_CIRCLE_INSET: f32 = 2.0;

    let x = match action {
        DelayAction::Decrement => delay.x + HOVER_CIRCLE_INSET,
        DelayAction::Increment => {
            delay.x + delay.width - HOVER_CIRCLE_INSET - HOVER_CIRCLE_DIAMETER
        }
    };
    Rect::new(
        x,
        delay.y + HOVER_CIRCLE_INSET,
        HOVER_CIRCLE_DIAMETER,
        HOVER_CIRCLE_DIAMETER,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn scene_renders_the_local_preview_image_with_its_own_radius() {
        let layout = Layout::centered(1280, 720);
        let scene = scene(ScreenshotModel::default(), &Theme::DEFAULT, 1280, 720);

        assert_eq!(scene.images.len(), 1);
        assert_eq!(
            scene.images[0].source,
            std::path::PathBuf::from("/home/dioby/Wallpapers/ign_megumin_dark.png")
        );
        assert_eq!(scene.images[0].bounds, layout.image);
        assert_eq!(scene.images[0].corner_radius, super::theme::PREVIEW_RADIUS);
    }

    use super::{Colors, DelayField, FALLBACK_TEXT_METRICS, scene, scene_with_delay_value_metrics};
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: Colors = Colors::resolve(&Theme::DEFAULT.palette);
    use crate::{
        features::screenshot::model::{ScreenshotFocus, ScreenshotModel, Target},
        features::screenshot::ui::layout::Layout,
        runtime::overlay::OverlayScene,
        shared::ui::{
            Border, CornerRadii, CursorStop, LineMetrics, TextAlignment, TextCursorMap, TextInput,
        },
    };

    #[test]
    fn scene_uses_the_reference_panel_tokens_without_header_copy() {
        let scene = scene(ScreenshotModel::default(), &Theme::DEFAULT, 1920, 1080);
        assert!(scene.shapes.first().is_some_and(|shape| shape.border
            == Some(Border {
                width: 2.0,
                color: COLORS.border,
            })));
        assert!(!scene.text.iter().any(|text| matches!(
            text.content.as_str(),
            "Screenshot options" | "Choose local intent only. No capture will start."
        )));
        for label in ["All", "Monitor", "Window", "Area", "Cursor", "Delay", "0"] {
            assert!(scene.text.iter().any(|text| text.content == label));
        }
        assert_eq!(scene.images.len(), 1);
        assert_eq!(scene.shapes[1].fill, COLORS.field);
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
    fn crop_overlay_is_present_for_every_target() {
        let layout = Layout::centered(1280, 720);
        let crop = layout.crop_frame();
        for target in [Target::All, Target::Monitor, Target::Window, Target::Area] {
            let scene = scene(
                ScreenshotModel {
                    target,
                    ..ScreenshotModel::default()
                },
                &Theme::DEFAULT,
                1280,
                720,
            );

            assert_eq!(scene.overlays.len(), 13);
            assert_eq!(scene.images.len(), 1);
            assert_eq!(scene.images[0].bounds, layout.image);
            assert!(
                crop.scrims
                    .iter()
                    .all(|scrim| { scene.overlays.iter().any(|shape| shape.bounds == *scrim) })
            );
            assert!(scene.overlays.iter().any(|shape| {
                shape.bounds == crop.bounds
                    && shape.border
                        == Some(Border {
                            width: 1.0,
                            color: COLORS.border,
                        })
            }));
            assert!(crop.handles.iter().all(|handle| {
                scene.overlays.iter().any(|shape| {
                    shape.bounds == *handle
                        && shape.fill == COLORS.field_border_focused
                        && shape.border.is_none()
                })
            }));
            assert!(scene.shapes.iter().all(|shape| {
                shape.bounds != crop.bounds
                    && !crop.scrims.contains(&shape.bounds)
                    && !crop.handles.contains(&shape.bounds)
            }));
        }
    }

    #[test]
    fn delay_uses_an_unbordered_pill_field_with_numeric_only_symbol_actions() {
        let layout = crate::features::screenshot::ui::layout::Layout::centered(1920, 1080);
        let scene = scene(
            ScreenshotModel {
                delay_seconds: 99,
                ..ScreenshotModel::default()
            },
            &Theme::DEFAULT,
            1920,
            1080,
        );
        let delay_field = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.delay)
            .unwrap();

        assert_eq!(delay_field.fill, COLORS.field);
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
            scene.icon_glyphs[..4]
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
        let neutral_scene = scene(ScreenshotModel::default(), &Theme::DEFAULT, 1920, 1080);
        let focused_scene = scene(
            ScreenshotModel {
                focus: ScreenshotFocus::Delay,
                ..ScreenshotModel::default()
            },
            &Theme::DEFAULT,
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
        assert_eq!(border_for(&focused_scene), COLORS.field_border_focused);
    }

    #[test]
    fn focused_delay_uses_the_editor_layers_and_requests_a_cursor_map() {
        let model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            ..ScreenshotModel::default()
        };
        let mut delay_input = TextInput::default();
        let _ = delay_input.insert("05");
        let scene = scene_with_delay_value_metrics(
            &model,
            &Theme::DEFAULT,
            DelayField {
                input: Some(&delay_input),
                cursor_map: None,
                value_metrics: Some(LineMetrics {
                    ascender: 12.0,
                    descender: -4.0,
                    line_height: 16.0,
                }),
                caret_visible: true,
            },
            1920,
            1080,
        );
        let layout = crate::features::screenshot::ui::layout::Layout::centered(1920, 1080);

        assert_eq!(scene.editor_clip, Some(layout.delay_input().text_bounds()));
        assert_eq!(scene.clipped_text.len(), 1);
        assert_eq!(scene.clipped_text[0].content, "05");
        assert_eq!(
            scene.clipped_text[0].constraint.as_ref().unwrap().alignment,
            crate::shared::ui::TextAlignment::Center
        );
        assert_eq!(scene.editor_overlays.len(), 1);
        assert_eq!(scene.overlays.len(), 13);
        assert!(
            scene
                .overlays
                .iter()
                .any(|shape| shape.bounds == layout.crop_frame().bounds)
        );
        assert!(scene.text.iter().all(|text| text.content != "0"));
        assert!(scene.text_cursor_map.is_some());
    }

    #[test]
    fn delay_editor_uses_only_a_map_matching_its_draft_revision() {
        let model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            ..ScreenshotModel::default()
        };
        let mut delay_input = TextInput::default();
        let _ = delay_input.insert("12");
        let _ = delay_input.apply(crate::shared::ui::EditAction::SelectAll);
        let map = TextCursorMap::from_shaped(
            delay_input.revision(),
            delay_input.text().len(),
            vec![
                CursorStop {
                    byte: 0,
                    strong_x: 0.0,
                    visual_left: 0,
                    visual_right: 1,
                },
                CursorStop {
                    byte: 2,
                    strong_x: 10.0,
                    visual_left: 0,
                    visual_right: 2,
                },
            ],
            vec![0, 2],
            Some(0..2),
            vec![0.0..10.0],
        );
        let valid = scene_with_delay_value_metrics(
            &model,
            &Theme::DEFAULT,
            DelayField {
                input: Some(&delay_input),
                cursor_map: Some(&map),
                value_metrics: None,
                caret_visible: true,
            },
            1920,
            1080,
        );
        let stale = TextCursorMap::from_shaped(0, 2, Vec::new(), vec![0, 2], None, Vec::new());
        let invalid = scene_with_delay_value_metrics(
            &model,
            &Theme::DEFAULT,
            DelayField {
                input: Some(&delay_input),
                cursor_map: Some(&stale),
                value_metrics: None,
                caret_visible: true,
            },
            1920,
            1080,
        );

        assert_eq!(valid.underlays.len(), 1);
        assert!(invalid.underlays.is_empty());
        let viewport = Layout::centered(1920, 1080)
            .delay_input()
            .viewport(FALLBACK_TEXT_METRICS);
        assert_eq!(
            valid.clipped_text[0].constraint.unwrap().alignment,
            TextAlignment::Center
        );
        assert_eq!(valid.underlays[0].bounds.x, viewport.clip_bounds.x + 7.0);
        assert_eq!(
            valid.editor_overlays[0].bounds.x,
            viewport.clip_bounds.x + 17.0
        );
        assert_eq!(invalid.editor_overlays[0].bounds.x, viewport.clip_bounds.x);
    }

    #[test]
    fn cursor_switch_reflects_the_model_without_textual_state() {
        let layout = crate::features::screenshot::ui::layout::Layout::centered(600, 400);
        let on_scene = scene(ScreenshotModel::default(), &Theme::DEFAULT, 600, 400);
        let off_scene = scene(
            ScreenshotModel {
                include_cursor: false,
                ..ScreenshotModel::default()
            },
            &Theme::DEFAULT,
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
                    || (shape.bounds.width == layout.cursor_switch.height - 2.0
                        && shape.bounds.height == layout.cursor_switch.height - 2.0)
            })
            .collect::<Vec<_>>();
        let off_switch = off_scene
            .shapes
            .iter()
            .filter(|shape| {
                shape.bounds == layout.cursor_switch
                    || (shape.bounds.width == layout.cursor_switch.height - 2.0
                        && shape.bounds.height == layout.cursor_switch.height - 2.0)
            })
            .collect::<Vec<_>>();
        assert_eq!(on_switch[0].bounds, layout.cursor_switch);
        assert_eq!(on_switch[0].fill, COLORS.field_border_focused);
        assert_eq!(off_switch[0].fill, COLORS.field);
        assert_eq!(on_switch[1].fill, COLORS.panel);
        assert_eq!(off_switch[1].fill, COLORS.cursor_switch_thumb_off);
        assert_eq!(on_switch[0].border, None);
        assert_eq!(off_switch[0].border, None);
        assert!(on_switch[1].bounds.x > off_switch[1].bounds.x);
    }

    #[test]
    fn cursor_focus_adds_no_outline_shape() {
        let unfocused_scene = scene(ScreenshotModel::default(), &Theme::DEFAULT, 600, 400);
        let focused_scene = scene(
            ScreenshotModel {
                focus: ScreenshotFocus::Cursor,
                ..ScreenshotModel::default()
            },
            &Theme::DEFAULT,
            600,
            400,
        );

        assert_eq!(focused_scene.shapes, unfocused_scene.shapes);
    }

    #[test]
    fn target_cards_use_reference_selected_and_unselected_states() {
        let model = ScreenshotModel {
            target: crate::features::screenshot::model::Target::Window,
            ..ScreenshotModel::default()
        };
        let scene = scene(model, &Theme::DEFAULT, 600, 400);

        assert_eq!(
            scene
                .icon_glyphs
                .iter()
                .take(4)
                .map(|glyph| glyph.content.as_str())
                .collect::<Vec<_>>(),
            ["󰍺", "󰍹", "󰙀", "󰆞"]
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
        assert_eq!(scene.shapes[4].fill, COLORS.field);
        assert_eq!(
            scene.shapes[4].border.unwrap().color,
            COLORS.field_border_focused
        );
        assert!(
            scene.shapes[2..6]
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != 2)
                .all(|(_, shape)| shape.fill == COLORS.panel)
        );
        assert_eq!(
            scene.icon_glyphs[2].style.color,
            COLORS.field_border_focused
        );
        assert!(
            scene.icon_glyphs[..4]
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != 2)
                .all(|(_, glyph)| glyph.style.color == COLORS.target_icon)
        );
    }

    #[test]
    fn target_selection_wins_over_hover_and_stepper_hover_preserves_focus_border_and_glyphs() {
        use crate::features::screenshot::model::{DelayAction, Target};
        let layout = crate::features::screenshot::ui::layout::Layout::centered(1920, 1080);
        let selected_scene = scene(
            ScreenshotModel {
                target: Target::Window,
                hovered_target: Some(Target::Window),
                ..ScreenshotModel::default()
            },
            &Theme::DEFAULT,
            1920,
            1080,
        );

        let selected = selected_scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.targets[2].bounds)
            .unwrap();
        assert_eq!(selected.fill, COLORS.field);
        assert_eq!(
            selected.border,
            Some(Border {
                width: super::theme::FIELD_BORDER_WIDTH,
                color: COLORS.field_border_focused,
            })
        );
        let default_scene = scene(ScreenshotModel::default(), &Theme::DEFAULT, 1920, 1080);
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
                    focus: ScreenshotFocus::Delay,
                    hovered_delay_action: Some(action),
                    ..ScreenshotModel::default()
                },
                &Theme::DEFAULT,
                1920,
                1080,
            );
            let action_hover = action_scene
                .shapes
                .iter()
                .find(|shape| {
                    shape.fill == COLORS.field_border
                        && shape.border.is_none()
                        && shape.bounds.x == expected_x + 2.0
                })
                .unwrap();
            let delay_field = action_scene
                .shapes
                .iter()
                .find(|shape| shape.bounds == layout.delay)
                .unwrap();
            assert_eq!(action_hover.bounds.width, 40.0);
            assert_eq!(action_hover.bounds.height, 40.0);
            assert_eq!(action_hover.radii, CornerRadii::all(20.0));
            assert_eq!(action_hover.bounds.y, layout.delay.y + 2.0);
            assert_eq!(
                action_hover.bounds.y + action_hover.bounds.height,
                layout.delay.y + layout.delay.height - 2.0
            );
            assert_eq!(action_hover.bounds.x, expected_x + 2.0);
            assert_eq!(
                action_hover.bounds.x + action_hover.bounds.width,
                expected_x + layout.delay.height - 2.0
            );
            assert_eq!(
                (
                    action_hover.bounds.x + action_hover.bounds.width * 0.5,
                    action_hover.bounds.y + action_hover.bounds.height * 0.5,
                ),
                match action {
                    DelayAction::Decrement => (
                        layout.delay_decrement_icon.x + layout.delay_decrement_icon.width * 0.5,
                        layout.delay_decrement_icon.y + layout.delay_decrement_icon.height * 0.5,
                    ),
                    DelayAction::Increment => (
                        layout.delay_increment_icon.x + layout.delay_increment_icon.width * 0.5,
                        layout.delay_increment_icon.y + layout.delay_increment_icon.height * 0.5,
                    ),
                },
                "{action:?} hover must preserve its glyph center"
            );
            assert!(
                action_hover.bounds.x >= layout.delay.x + 2.0
                    && action_hover.bounds.x + action_hover.bounds.width
                        <= layout.delay.x + layout.delay.width - 2.0
                    && action_hover.bounds.y >= layout.delay.y + 2.0
                    && action_hover.bounds.y + action_hover.bounds.height
                        <= layout.delay.y + layout.delay.height - 2.0,
                "{action:?} hover must leave the focused border visible"
            );
            assert_eq!(
                delay_field.border,
                Some(Border {
                    width: super::theme::FIELD_BORDER_WIDTH,
                    color: COLORS.field_border_focused,
                })
            );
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
            &Theme::DEFAULT,
            1920,
            1080,
        );
        let hovered = hovered_scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.targets[1].bounds)
            .unwrap();
        assert_eq!(hovered.fill, COLORS.field);
        assert_eq!(hovered.border, None);
        assert!(
            !hovered_scene
                .shapes
                .iter()
                .any(|shape| shape.fill == COLORS.field_border && shape.border.is_none())
        );
    }

    #[test]
    fn delay_value_and_editor_share_the_input_viewport() {
        let metrics = LineMetrics {
            ascender: 11.0,
            descender: -4.0,
            line_height: 18.0,
        };
        let layout = crate::features::screenshot::ui::layout::Layout::centered(1920, 1080);
        let unfocused_model = ScreenshotModel::default();
        let focused_model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            ..ScreenshotModel::default()
        };
        let mut delay_input = TextInput::default();
        let _ = delay_input.insert("0");
        let unfocused_scene = scene_with_delay_value_metrics(
            &unfocused_model,
            &Theme::DEFAULT,
            DelayField {
                input: Some(&delay_input),
                cursor_map: None,
                value_metrics: Some(metrics),
                caret_visible: false,
            },
            1920,
            1080,
        );
        let focused_scene = scene_with_delay_value_metrics(
            &focused_model,
            &Theme::DEFAULT,
            DelayField {
                input: Some(&delay_input),
                cursor_map: None,
                value_metrics: Some(metrics),
                caret_visible: false,
            },
            1920,
            1080,
        );
        let viewport = layout.delay_input().viewport(metrics);
        let displayed = unfocused_scene
            .text
            .iter()
            .find(|text| text.content == "0")
            .unwrap();
        let editor = &focused_scene.clipped_text[0];

        assert_eq!(
            displayed.baseline,
            (viewport.clip_bounds.x, viewport.baseline_y)
        );
        assert_eq!(editor.baseline, displayed.baseline);
        assert_eq!(focused_scene.editor_clip, Some(viewport.clip_bounds));
        assert_eq!(editor.constraint, displayed.constraint);
        assert_eq!(displayed.constraint.unwrap().maximum_width, 24.0);
    }
}
