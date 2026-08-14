//! Drawing for the screenshot tool.
//!
//! Three rows and nothing else. Every control says its state with a fill: a chosen target, a
//! chosen delay and a thrown switch are all "this one, not the others", and saying that three
//! different ways would make the panel harder to read than the thing it is about.

use super::model::{DELAY_OPTIONS, ScreenshotFocus, ScreenshotModel, Target};
use super::ui::layout::{self, Layout};
use super::ui::theme::Colors;
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};
use crate::theme::Theme;

/// The mark heading each settings row.
const TIMER_GLYPH: &str = "\u{F0150}";
const CURSOR_GLYPH: &str = "\u{F0641}";

/// The glyph and the word one capture target is known by.
const fn target_content(target: Target) -> (&'static str, &'static str) {
    match target {
        Target::All => ("\u{F037A}", "All"),
        Target::Monitor => ("\u{F0379}", "Monitor"),
        Target::Window => ("\u{F0640}", "Window"),
        Target::Area => ("\u{F019E}", "Area"),
    }
}

pub(crate) fn scene(
    model: &ScreenshotModel,
    current: &Theme,
    width: i32,
    height: i32,
) -> OverlayScene {
    let layout = Layout::centered(width, height);
    let colors = Colors::resolve(&current.palette);
    let mut shapes = vec![RoundedRect::new(
        layout.modal,
        CornerRadii::all(layout::PANEL_RADIUS),
        colors.panel,
    )];
    let mut text = Vec::new();

    for card in layout.targets {
        let chosen = model.target == card.target;
        let hovered = model.hovered_target == Some(card.target);
        shapes.push(RoundedRect::new(
            card.bounds,
            CornerRadii::all(layout::CARD_RADIUS),
            fill(chosen, hovered, colors),
        ));
        let (glyph, name) = target_content(card.target);
        text.push(centered(
            glyph,
            card.icon_bounds,
            card.icon_bounds.y
                + card.icon_bounds.height * 0.5
                + layout::TARGET_ICON_GLYPH_SIZE * 0.35,
            layout::TARGET_ICON_GLYPH_SIZE,
            FontStack::SYMBOLS,
            // At rest the mark is quieter than its word: a row of four full-strength glyphs
            // reads as four things lit up rather than four things to choose between.
            if chosen || hovered {
                colors.on_accent
            } else {
                colors.icon
            },
        ));
        text.push(centered(
            name,
            card.label_bounds,
            card.label_bounds.y + layout::TARGET_LABEL_TEXT_SIZE,
            layout::TARGET_LABEL_TEXT_SIZE,
            FontStack::UI,
            ink(chosen, hovered, colors),
        ));
    }

    append_row(
        &mut shapes,
        &mut text,
        layout.delay_row,
        TIMER_GLYPH,
        "Timer",
        model.focus == ScreenshotFocus::Delay,
        colors,
    );
    for (index, option) in layout.delays.iter().copied().enumerate() {
        let chosen = model.delay == index;
        let hovered = model.hovered_delay == Some(index);
        shapes.push(RoundedRect::new(
            option,
            CornerRadii::all(layout::DELAY_OPTION_RADIUS),
            fill(chosen, hovered, colors),
        ));
        text.push(centered(
            &DELAY_OPTIONS[index].to_string(),
            option,
            option.y + option.height * 0.5 + layout::DELAY_LABEL_TEXT_SIZE * 0.35,
            layout::DELAY_LABEL_TEXT_SIZE,
            FontStack::UI,
            ink(chosen, hovered, colors),
        ));
    }

    append_row(
        &mut shapes,
        &mut text,
        layout.cursor_row,
        CURSOR_GLYPH,
        "Cursor",
        model.focus == ScreenshotFocus::Cursor,
        colors,
    );
    shapes.push(RoundedRect::new(
        layout.cursor_switch,
        CornerRadii::all(layout::SWITCH_RADIUS),
        if model.include_cursor {
            colors.accent
        } else {
            colors.track_off
        },
    ));
    let knob = layout.cursor_knob(model.include_cursor);
    shapes.push(RoundedRect::new(
        knob,
        CornerRadii::all(knob.height * 0.5),
        colors.on_accent,
    ));

    OverlayScene {
        shapes,
        text,
        ..OverlayScene::default()
    }
}

/// The mark and word that head one settings row.
fn append_row(
    shapes: &mut Vec<RoundedRect>,
    text: &mut Vec<OverlayText>,
    row: super::ui::layout::SettingRow,
    glyph: &str,
    name: &str,
    focused: bool,
    colors: Colors,
) {
    // Focus is drawn as an outline around the word rather than as a fill, because the row itself
    // is not a control — the things to its right are, and filling the label would claim otherwise.
    if focused {
        let mut ring = RoundedRect::new(
            Rect::new(
                row.icon.x - 4.0,
                row.icon.y - 4.0,
                row.label.x + row.label.width - row.icon.x + 8.0,
                row.icon.height + 8.0,
            ),
            CornerRadii::all(layout::CARD_RADIUS),
            Color::TRANSPARENT,
        );
        ring.border = Some(Border {
            width: 1.0,
            color: colors.accent,
        });
        shapes.push(ring);
    }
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
    text.push(label);
}

/// What a control is filled with, in the order its states outrank each other.
fn fill(chosen: bool, hovered: bool, colors: Colors) -> Color {
    if hovered {
        colors.hover
    } else if chosen {
        colors.accent
    } else {
        Color::TRANSPARENT
    }
}

/// The ink on a control, following whatever it is filled with rather than being decided again.
fn ink(chosen: bool, hovered: bool, colors: Colors) -> Color {
    if chosen || hovered {
        colors.on_accent
    } else {
        colors.text
    }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: Colors = Colors::resolve(&Theme::DEFAULT.palette);

    fn drawn(model: &ScreenshotModel) -> OverlayScene {
        scene(model, &Theme::DEFAULT, 1920, 1080)
    }

    #[test]
    fn the_panel_is_the_first_shape_and_carries_no_outline() {
        let scene = drawn(&ScreenshotModel::default());
        let panel = scene.shapes[0];

        assert_eq!(panel.bounds, Layout::centered(1920, 1080).modal);
        assert_eq!(panel.fill, COLORS.panel);
        // It is the deepest surface on the screen and sits on the wallpaper; depth is what tells
        // it from what is behind it.
        assert_eq!(panel.border, None);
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
                COLORS.accent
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
            assert_eq!(shape.fill, COLORS.hover);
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
                .any(|shape| shape.bounds == layout.cursor_knob(false))
        );

        model.include_cursor = true;
        let on = drawn(&model);
        let on_track = on
            .shapes
            .iter()
            .find(|shape| shape.bounds == layout.cursor_switch)
            .expect("the switch draws a track");
        assert_eq!(on_track.fill, COLORS.accent);
        // The knob moves as well as the track recolouring: one of the two alone would leave the
        // control saying its state in a way somebody could miss.
        assert!(
            on.shapes
                .iter()
                .any(|shape| shape.bounds == layout.cursor_knob(true))
        );
        assert_ne!(layout.cursor_knob(true), layout.cursor_knob(false));
    }

    #[test]
    fn a_focused_row_is_outlined_rather_than_filled() {
        let model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            ..Default::default()
        };
        let scene = drawn(&model);

        // A row's label is not a control — the options beside it are — so focus must not fill it.
        let ring = scene
            .shapes
            .iter()
            .find(|shape| shape.border.is_some())
            .expect("the focused row is outlined");
        assert_eq!(ring.fill, Color::TRANSPARENT);
        assert_eq!(
            ring.border.expect("a ring has a border").color,
            COLORS.accent
        );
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
