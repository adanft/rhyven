//! What a press or a key means to the screenshot tool.
//!
//! Nothing here is editable text. The delay is one of a short fixed row, so every gesture the
//! panel understands is a press on something or a step along a row — there is no draft to keep,
//! no caret to place, and no half-typed number that has to be reconciled when focus moves away.

use super::model::{ScreenshotFocus, ScreenshotModel};
use super::ui::layout::Layout;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::OverlayEffect;

pub(crate) fn pointer_press(
    model: &mut ScreenshotModel,
    layout: Layout,
    x: i32,
    y: i32,
) -> OverlayEffect {
    let x = x as f32;
    let y = y as f32;
    if !layout.modal.contains(x, y) {
        model.dismissed = true;
        return OverlayEffect::Dismiss;
    }
    if let Some(target) = layout.target_at(x, y) {
        // The first press picks, the second fires. A row of four where any press captured would
        // make choosing a target and taking the shot the same irreversible gesture.
        if model.target != target {
            model.target = target;
            model.focus = ScreenshotFocus::Targets;
            return OverlayEffect::Redraw;
        }
        model.request_capture();
        return OverlayEffect::Redraw;
    }
    if let Some(index) = layout.delay_at(x, y) {
        model.focus = ScreenshotFocus::Delay;
        return redraw_if(model.select_delay(index));
    }
    if layout.cursor_switch.contains(x, y) || layout.cursor_row.label.contains(x, y) {
        model.include_cursor = !model.include_cursor;
        model.focus = ScreenshotFocus::Cursor;
        return OverlayEffect::Redraw;
    }
    OverlayEffect::None
}

pub(crate) fn pointer_motion(
    model: &mut ScreenshotModel,
    layout: Layout,
    x: i32,
    y: i32,
) -> OverlayEffect {
    let x = x as f32;
    let y = y as f32;
    let target = layout.target_at(x, y);
    let delay = layout.delay_at(x, y);
    if model.hovered_target == target && model.hovered_delay == delay {
        return OverlayEffect::None;
    }
    model.hovered_target = target;
    model.hovered_delay = delay;
    OverlayEffect::Redraw
}

pub(crate) fn pointer_leave(model: &mut ScreenshotModel) -> OverlayEffect {
    let cleared = model.hovered_target.take().is_some() | model.hovered_delay.take().is_some();
    redraw_if(cleared)
}

pub(crate) fn escape(model: &mut ScreenshotModel) -> OverlayEffect {
    model.dismissed = true;
    OverlayEffect::Dismiss
}

pub(crate) fn key_input(model: &mut ScreenshotModel, input: &KeyInput) -> OverlayEffect {
    match input {
        KeyInput::Action(action) => key_action(model, *action),
        // Nothing here takes text. A stray character is not an error worth a redraw.
        KeyInput::Text(_) | KeyInput::ComposedText(_) => OverlayEffect::None,
    }
}

pub(crate) fn key_action(model: &mut ScreenshotModel, action: KeyAction) -> OverlayEffect {
    match action {
        KeyAction::Dismiss => escape(model),
        KeyAction::Activate => {
            model.request_capture();
            OverlayEffect::Redraw
        }
        // Left and right move along whichever row has focus, so the same two keys drive all
        // three rows and none of them needs a key of its own.
        KeyAction::Left { .. } => redraw_if(step(model, -1)),
        KeyAction::Right { .. } => redraw_if(step(model, 1)),
        // Up and down move between the rows, which is the one thing a row cannot do for itself.
        KeyAction::Up => redraw_if(set_focus(model, previous_focus(model.focus))),
        KeyAction::Down | KeyAction::Tab => redraw_if(set_focus(model, next_focus(model.focus))),
        _ => OverlayEffect::None,
    }
}

/// Moves along the focused row.
fn step(model: &mut ScreenshotModel, direction: i32) -> bool {
    match model.focus {
        ScreenshotFocus::Targets => {
            if direction < 0 {
                model.select_previous_target()
            } else {
                model.select_next_target()
            }
        }
        ScreenshotFocus::Delay => model.cycle_delay(direction),
        // A switch has two states and no order, so either direction is the same gesture.
        ScreenshotFocus::Cursor => {
            model.include_cursor = !model.include_cursor;
            true
        }
    }
}

const fn next_focus(focus: ScreenshotFocus) -> ScreenshotFocus {
    match focus {
        ScreenshotFocus::Targets => ScreenshotFocus::Delay,
        ScreenshotFocus::Delay | ScreenshotFocus::Cursor => ScreenshotFocus::Cursor,
    }
}

const fn previous_focus(focus: ScreenshotFocus) -> ScreenshotFocus {
    match focus {
        ScreenshotFocus::Cursor => ScreenshotFocus::Delay,
        ScreenshotFocus::Delay | ScreenshotFocus::Targets => ScreenshotFocus::Targets,
    }
}

fn set_focus(model: &mut ScreenshotModel, focus: ScreenshotFocus) -> bool {
    if model.focus == focus {
        return false;
    }
    model.focus = focus;
    true
}

const fn redraw_if(changed: bool) -> OverlayEffect {
    if changed {
        OverlayEffect::Redraw
    } else {
        OverlayEffect::None
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{DELAY_OPTIONS, Target};
    use super::*;

    fn layout() -> Layout {
        Layout::centered(1920, 1080)
    }

    fn press(model: &mut ScreenshotModel, rect: crate::shared::ui::Rect) -> OverlayEffect {
        pointer_press(model, layout(), rect.x as i32 + 1, rect.y as i32 + 1)
    }

    #[test]
    fn a_press_outside_the_panel_dismisses_it() {
        let mut model = ScreenshotModel::default();

        assert_eq!(
            pointer_press(&mut model, layout(), 0, 0),
            OverlayEffect::Dismiss
        );
        assert!(model.dismissed);
    }

    #[test]
    fn the_first_press_on_a_target_picks_and_the_second_fires() {
        let mut model = ScreenshotModel::default();
        let window = layout().targets[2];
        assert_ne!(model.target, Target::Window);

        press(&mut model, window.bounds);
        assert_eq!(model.target, Target::Window);
        // Picking is not capturing: a row where any press fired would make choosing a target and
        // taking the shot the same irreversible gesture.
        assert!(!model.capture_requested);

        press(&mut model, window.bounds);
        assert!(model.capture_requested);
    }

    #[test]
    fn a_press_on_a_delay_option_chooses_it_outright() {
        let mut model = ScreenshotModel::default();
        let layout = layout();

        press(&mut model, layout.delays[3]);

        assert_eq!(model.delay, 3);
        assert_eq!(model.delay_seconds(), DELAY_OPTIONS[3]);
        assert_eq!(model.focus, ScreenshotFocus::Delay);
    }

    #[test]
    fn the_cursor_switch_toggles_from_its_track_or_its_word() {
        let mut model = ScreenshotModel::default();
        let layout = layout();
        assert!(!model.include_cursor);

        press(&mut model, layout.cursor_switch);
        assert!(model.include_cursor);
        // The word beside it is part of the control, not decoration: a two-pixel-tall label that
        // does nothing when pressed is a target people miss and then press again harder.
        press(&mut model, layout.cursor_row.label);
        assert!(!model.include_cursor);
    }

    #[test]
    fn stepping_moves_along_whichever_row_has_focus() {
        let mut model = ScreenshotModel::default();

        key_action(
            &mut model,
            KeyAction::Right {
                extend: false,
                by_word: false,
            },
        );
        assert_eq!(model.target, Target::Monitor);

        model.focus = ScreenshotFocus::Delay;
        key_action(
            &mut model,
            KeyAction::Right {
                extend: false,
                by_word: false,
            },
        );
        assert_eq!(model.delay, 1);

        model.focus = ScreenshotFocus::Cursor;
        key_action(
            &mut model,
            KeyAction::Right {
                extend: false,
                by_word: false,
            },
        );
        assert!(model.include_cursor);
    }

    #[test]
    fn the_delay_row_wraps_at_both_ends() {
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            ..Default::default()
        };

        // Stepping back from the first lands on the last: the list is short and circular in use.
        key_action(
            &mut model,
            KeyAction::Left {
                extend: false,
                by_word: false,
            },
        );
        assert_eq!(model.delay, DELAY_OPTIONS.len() - 1);
        key_action(
            &mut model,
            KeyAction::Right {
                extend: false,
                by_word: false,
            },
        );
        assert_eq!(model.delay, 0);
    }

    #[test]
    fn focus_moves_between_rows_and_stops_at_the_ends() {
        let mut model = ScreenshotModel::default();

        key_action(&mut model, KeyAction::Down);
        assert_eq!(model.focus, ScreenshotFocus::Delay);
        key_action(&mut model, KeyAction::Down);
        assert_eq!(model.focus, ScreenshotFocus::Cursor);
        // The last row stays the last rather than wrapping to the first: rows are a column, and a
        // column that wraps loses the sense of having reached the bottom.
        assert_eq!(key_action(&mut model, KeyAction::Down), OverlayEffect::None);

        key_action(&mut model, KeyAction::Up);
        assert_eq!(model.focus, ScreenshotFocus::Delay);
        key_action(&mut model, KeyAction::Up);
        assert_eq!(model.focus, ScreenshotFocus::Targets);
        assert_eq!(key_action(&mut model, KeyAction::Up), OverlayEffect::None);
    }

    #[test]
    fn hovering_reports_only_when_something_actually_changed() {
        let mut model = ScreenshotModel::default();
        let layout = layout();
        let card = layout.targets[1].bounds;

        let moved = pointer_motion(&mut model, layout, card.x as i32 + 1, card.y as i32 + 1);
        assert_eq!(moved, OverlayEffect::Redraw);
        assert_eq!(model.hovered_target, Some(Target::Monitor));
        // The same position again is not news, and a redraw per motion event would repaint the
        // panel for every pixel the pointer crosses.
        let again = pointer_motion(&mut model, layout, card.x as i32 + 1, card.y as i32 + 1);
        assert_eq!(again, OverlayEffect::None);

        assert_eq!(pointer_leave(&mut model), OverlayEffect::Redraw);
        assert_eq!(model.hovered_target, None);
    }

    #[test]
    fn typing_into_a_panel_that_takes_no_text_does_nothing() {
        let mut model = ScreenshotModel::default();
        let before = model;

        assert_eq!(
            key_input(&mut model, &KeyInput::Text("7".to_owned())),
            OverlayEffect::None
        );
        assert_eq!(model, before);
    }
}
