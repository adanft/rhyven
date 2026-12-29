//! Drawing for the screenshot tool.
//!
//! Three rows and nothing else. Every control says its state with a fill: a chosen target, a
//! chosen delay and a thrown switch are all "this one, not the others", and saying that three
//! different ways would make the panel harder to read than the thing it is about.

use super::model::{DELAY_OPTIONS, Focus, ScreenshotModel, Target};
use super::ui::layout::{self, Layout};
use super::ui::theme::Colors;
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Modal, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};
use crate::theme::Theme;

/// The mark heading each settings row.
const TIMER_GLYPH: &str = "\u{e385}";
const CURSOR_GLYPH: &str = "\u{ec5c}";

/// The glyph and the word one capture target is known by.
const fn target_content(target: Target) -> (&'static str, &'static str) {
    match target {
        Target::All => ("\u{F037A}", "All"),
        Target::Monitor => ("\u{F0379}", "Monitor"),
        Target::Window => ("\u{ebee}", "Window"),
        Target::Area => ("\u{F019E}", "Area"),
    }
}

/// Draws the panel.
///
/// `cursor_thrown` is how far the cursor switch's knob is across, from fully off to fully on.
/// Passed in rather than derived from the model: what the switch is set to is a fact about the
/// capture, and where its knob is right now is a fact about this frame.
#[cfg(test)]
pub(crate) fn scene(
    model: &ScreenshotModel,
    cursor_thrown: f32,
    current: &Theme,
    width: i32,
    height: i32,
) -> OverlayScene {
    scene_in(
        model,
        cursor_thrown,
        current,
        crate::shared::i18n::Language::En,
        width,
        height,
    )
}

pub(crate) fn scene_in(
    model: &ScreenshotModel,
    cursor_thrown: f32,
    current: &Theme,
    language: crate::shared::i18n::Language,
    width: i32,
    height: i32,
) -> OverlayScene {
    let layout = Layout::centered(width, height);
    let colors = Colors::resolve(&current.palette);
    // Under the panel and before anything else: the wash is what parts a floating panel from the
    // desktop behind it, and it dims in the shell's one scrim role rather than in one of its own.
    let mut shapes = vec![
        Modal::backdrop(
            Rect::new(0.0, 0.0, width as f32, height as f32),
            &current.palette,
        ),
        RoundedRect::new(
            layout.modal,
            CornerRadii::all(layout::PANEL_RADIUS),
            colors.panel,
        ),
    ];
    let mut text = Vec::new();

    for card in layout.targets {
        let chosen = model.target == card.target;
        let hovered = model.hovered_target == Some(card.target);
        let (fill, ink) = colors
            .choice
            .paint(chosen, hovered, Color::TRANSPARENT, colors.text);
        let mut shape = RoundedRect::new(card.bounds, CornerRadii::all(layout::CARD_RADIUS), fill);
        if model.focus == Focus::Targets && chosen {
            shape.border = Some(Border {
                width: 2.0,
                color: colors.focus,
            });
        }
        shapes.push(shape);
        let (glyph, name) = target_content(card.target);
        text.push(centered(
            glyph,
            card.icon_bounds,
            card.icon_bounds.y + card.icon_bounds.height * 0.5 + layout.target_icon_size * 0.35,
            layout.target_icon_size,
            FontStack::SYMBOLS,
            // At rest the mark is quieter than its word: a row of four full-strength glyphs
            // reads as four things lit up rather than four things to choose between.
            if chosen || hovered { ink } else { colors.icon },
        ));
        text.push(centered(
            crate::shared::i18n::tr(language, name),
            card.label_bounds,
            card.label_bounds.y + layout.target_label_size,
            layout.target_label_size,
            FontStack::UI,
            ink,
        ));
    }

    append_row(
        &mut text,
        layout.delay_row,
        TIMER_GLYPH,
        crate::shared::i18n::tr(language, "Timer"),
        colors,
    );
    for (index, option) in layout.delays.iter().copied().enumerate() {
        let chosen = model.delay == index;
        let hovered = model.hovered_delay == Some(index);
        let (fill, ink) = colors
            .choice
            .paint(chosen, hovered, Color::TRANSPARENT, colors.text);
        let mut shape = RoundedRect::new(option, CornerRadii::all(option.height * 0.5), fill);
        if model.focus == Focus::Delay && chosen {
            shape.border = Some(Border {
                width: 2.0,
                color: colors.focus,
            });
        }
        shapes.push(shape);
        text.push(centered(
            &DELAY_OPTIONS[index].to_string(),
            option,
            option.y + option.height * 0.5 + layout.delay_label_size * 0.35,
            layout.delay_label_size,
            FontStack::UI,
            ink,
        ));
    }

    append_row(
        &mut text,
        layout.cursor_row,
        CURSOR_GLYPH,
        crate::shared::i18n::tr(language, "Cursor"),
        colors,
    );
    let (track, thumb) = colors.choice.paint(
        model.include_cursor,
        model.hovered_switch,
        colors.track_off,
        colors.choice.ink,
    );
    let mut cursor_track = RoundedRect::new(
        layout.cursor_switch,
        CornerRadii::all(layout::SWITCH_RADIUS),
        track,
    );
    if model.focus == Focus::Cursor {
        cursor_track.border = Some(Border {
            width: 2.0,
            color: colors.focus,
        });
    }
    shapes.push(cursor_track);
    let knob = layout.cursor_knob(cursor_thrown);
    shapes.push(RoundedRect::new(
        knob,
        CornerRadii::all(knob.height * 0.5),
        thumb,
    ));

    OverlayScene {
        shapes,
        text,
        ..OverlayScene::default()
    }
}

/// The mark and word that head one settings row.
///
/// Text only. A row is a caption for the controls beside it, never a control itself, so it has no
/// state to show and draws no shape — and because no row is ever the focused one, there is nothing
/// for a ring to point at either. Every key here belongs to a row already.
fn append_row(
    text: &mut Vec<OverlayText>,
    row: super::ui::layout::SettingRow,
    glyph: &str,
    name: &str,
    colors: Colors,
) {
    text.push(centered(
        glyph,
        row.icon,
        row.icon.y + row.icon.height * 0.5 + layout::ROW_ICON_GLYPH_SIZE * 0.35,
        layout::ROW_ICON_GLYPH_SIZE,
        FontStack::SYMBOLS,
        colors.icon,
    ));
    let mut label = centered(
        name,
        row.label,
        row.label.y + layout::ROW_LABEL_TEXT_SIZE,
        layout::ROW_LABEL_TEXT_SIZE,
        FontStack::UI,
        colors.text,
    );
    if let Some(constraint) = label.constraint.as_mut() {
        constraint.alignment = TextAlignment::Start;
    }
    // Row names carry their rows, the weight the reference gives them.
    label.style = label
        .style
        .with_weight(crate::shared::ui::FontWeight::Semibold);
    text.push(label);
}

fn centered(
    content: &str,
    within: Rect,
    baseline: f32,
    size: f32,
    font: FontStack,
    color: Color,
) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (within.x, baseline),
        style: TextStyle::new(font, size, color),
        constraint: Some(TextConstraint {
            maximum_width: within.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: Colors = Colors::resolve(&Theme::DEFAULT.palette);
    /// The whole surface every test here draws on, which is also what the backdrop covers.
    const SURFACE: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);

    /// The panel with its switch at rest, which is where every frame but the hundred and twenty
    /// milliseconds after a press finds it.
    fn drawn(model: &ScreenshotModel) -> OverlayScene {
        thrown(model, f32::from(u8::from(model.include_cursor)))
    }

    fn thrown(model: &ScreenshotModel, cursor_thrown: f32) -> OverlayScene {
        scene(model, cursor_thrown, &Theme::DEFAULT, 1920, 1080)
    }

    #[test]
    fn the_panel_stands_on_the_backdrop_and_carries_no_outline() {
        let scene = drawn(&ScreenshotModel::default());
        let panel = scene.shapes[1];

        assert_eq!(panel.bounds, Layout::centered(1920, 1080).modal);
        assert_eq!(panel.fill, COLORS.panel);
        // It is the deepest surface on the screen and sits on the wallpaper; depth is what tells
        // it from what is behind it.
        assert_eq!(panel.border, None);
    }

    #[test]
    fn the_tool_dims_the_screen_in_the_shells_one_scrim_role() {
        for theme in crate::theme::Catalogue::built_in().themes() {
            let palette = theme.palette();
            let scene = scene(
                &ScreenshotModel::default(),
                0.0,
                &Theme {
                    palette,
                    ..Theme::DEFAULT
                },
                1920,
                1080,
            );

            assert_eq!(scene.shapes[0], Modal::backdrop(SURFACE, &palette));
            assert_eq!(scene.shapes[0].fill, palette.scrim, "{}", theme.key());
        }
    }

    #[test]
    fn only_the_chosen_target_is_filled() {
        let scene = drawn(&ScreenshotModel::default());
        let layout = Layout::centered(1920, 1080);

        for card in layout.targets {
            let shape = scene
                .shapes
                .iter()
                .find(|shape| shape.bounds == card.bounds)
                .expect("every target draws a shape");
            let expected = if card.target == Target::All {
                COLORS.choice.selected
            } else {
                Color::TRANSPARENT
            };
            assert_eq!(shape.fill, expected);
        }
    }

    #[test]
    fn hover_outranks_the_choice_on_a_target_and_on_a_delay() {
        let model = ScreenshotModel {
            hovered_target: Some(Target::All),
            hovered_delay: Some(0),
            ..Default::default()
        };
        let scene = drawn(&model);
        let layout = Layout::centered(1920, 1080);

        // Both are the chosen one AND the hovered one; the pointer is the more recent statement.
        for bounds in [layout.targets[0].bounds, layout.delays[0]] {
            let shape = scene
                .shapes
                .iter()
                .find(|shape| shape.bounds == bounds)
                .expect("the control draws a shape");
            assert_eq!(shape.fill, COLORS.choice.hover);
        }
    }

    #[test]
    fn every_delay_option_is_drawn_with_its_own_number() {
        let scene = drawn(&ScreenshotModel::default());

        for seconds in DELAY_OPTIONS {
            assert!(
                scene
                    .text
                    .iter()
                    .any(|text| text.content == seconds.to_string()),
                "the row offers {seconds}"
            );
        }
    }

    #[test]
    fn the_switch_says_its_state_with_both_its_track_and_its_knob() {
        let layout = Layout::centered(1920, 1080);
        let mut model = ScreenshotModel::default();

        let off = drawn(&model);
        let off_track = off
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.cursor_switch)
            .expect("the switch draws a track");
        assert_eq!(off_track.fill, COLORS.track_off);
        assert!(
            off.shapes
                .iter()
                .any(|shape| shape.bounds == layout.cursor_knob(0.0))
        );

        model.include_cursor = true;
        let on = drawn(&model);
        let on_track = on
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.cursor_switch)
            .expect("the switch draws a track");
        assert_eq!(on_track.fill, COLORS.choice.selected);
        // The knob moves as well as the track recolouring: one of the two alone would leave the
        // control saying its state in a way somebody could miss.
        assert!(
            on.shapes
                .iter()
                .any(|shape| shape.bounds == layout.cursor_knob(1.0))
        );
        assert_ne!(layout.cursor_knob(1.0), layout.cursor_knob(0.0));
    }

    #[test]
    fn hovering_the_cursor_switch_changes_its_fill_not_its_position_or_focus() {
        let layout = Layout::centered(1920, 1080);
        for on in [false, true] {
            for focus in [Focus::Targets, Focus::Cursor] {
                let model = ScreenshotModel {
                    include_cursor: on,
                    hovered_switch: true,
                    focus,
                    ..ScreenshotModel::default()
                };
                let scene = drawn(&model);
                let track = scene
                    .shapes
                    .iter()
                    .find(|s| s.bounds == layout.cursor_switch)
                    .unwrap();
                assert_eq!(track.fill, COLORS.choice.hover);
                assert_eq!(track.border.is_some(), focus == Focus::Cursor);
                let knob = layout.cursor_knob(f32::from(u8::from(on)));
                assert!(
                    scene
                        .shapes
                        .iter()
                        .any(|s| s.bounds == knob && s.fill == COLORS.choice.ink)
                );
            }
        }
    }

    #[test]
    fn the_knob_slides_across_rather_than_appearing_at_the_other_end() {
        // A control whose only moving part teleports says the state changed without ever showing
        // it change, which is the difference between a switch and two pictures of one.
        let model = ScreenshotModel {
            include_cursor: true,
            ..ScreenshotModel::default()
        };
        let layout = Layout::centered(1920, 1080);
        let off = layout.cursor_knob(0.0);
        let on = layout.cursor_knob(1.0);

        let middle = thrown(&model, 0.5);
        let knob = middle
            .shapes
            .iter()
            .find(|shape| shape.bounds.width == on.width && shape.bounds != on)
            .expect("the switch draws its knob part way across");
        assert!(knob.bounds.x > off.x && knob.bounds.x < on.x);
        // It only ever travels along the track: a knob that drifted would be leaving the control
        // it belongs to.
        assert_eq!(knob.bounds.y, on.y);
        assert_eq!(knob.bounds.height, on.height);

        // And a value past either end is clamped rather than sliding out of the track.
        assert_eq!(layout.cursor_knob(-1.0), off);
        assert_eq!(layout.cursor_knob(2.0), on);
    }

    #[test]
    fn a_settings_row_draws_no_shape_of_its_own() {
        let scene = drawn(&ScreenshotModel::default());
        let layout = Layout::centered(1920, 1080);

        // A row captions the controls beside it. Every shape in the panel belongs to something
        // pressable — a target, a delay, the switch — and none to a caption. The backdrop and the
        // panel are neither: they are what everything else is drawn on.
        for row in [layout.delay_row, layout.cursor_row] {
            assert!(!scene.shapes.iter().any(|shape| {
                shape.bounds.contains(row.icon.x + 1.0, row.icon.y + 1.0)
                    && shape.bounds != layout.modal
                    && shape.bounds != SURFACE
            }));
        }
        // Only the focused control is outlined; captions still draw no shape of their own.
        assert_eq!(
            scene
                .shapes
                .iter()
                .filter(|shape| shape.border.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn exactly_the_keyboard_focused_control_has_the_blue_focus_border() {
        let layout = Layout::centered(1920, 1080);
        for (focus, expected_bounds) in [
            (Focus::Targets, layout.targets[0].bounds),
            (Focus::Delay, layout.delays[0]),
            (Focus::Cursor, layout.cursor_switch),
        ] {
            let model = ScreenshotModel {
                focus,
                ..ScreenshotModel::default()
            };
            let scene = drawn(&model);
            let bordered: Vec<_> = scene
                .shapes
                .iter()
                .filter(|shape| shape.border.is_some())
                .collect();

            assert_eq!(bordered.len(), 1);
            assert_eq!(bordered[0].bounds, expected_bounds);
            assert_eq!(
                bordered[0].border,
                Some(Border {
                    width: 2.0,
                    color: COLORS.focus,
                })
            );
        }
    }

    #[test]
    fn every_target_names_itself_and_no_two_share_a_mark() {
        let marks: Vec<&str> = [Target::All, Target::Monitor, Target::Window, Target::Area]
            .into_iter()
            .map(|target| target_content(target).0)
            .collect();

        for (index, mark) in marks.iter().enumerate() {
            assert!(!mark.is_empty());
            assert!(!marks[index + 1..].contains(mark), "{mark} is used twice");
        }
        let scene = drawn(&ScreenshotModel::default());
        for target in [Target::All, Target::Monitor, Target::Window, Target::Area] {
            let (_, name) = target_content(target);
            assert!(scene.text.iter().any(|text| text.content == name));
        }
    }
}
