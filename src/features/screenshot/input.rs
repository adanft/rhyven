//! What a press or a key means to the screenshot tool.
//!
//! Nothing here is editable text, and nothing here has focus. Each row owns its own keys — the
//! arrows move the target, up and down throw the cursor switch, tab steps the delay — so there is
//! no focused row to indicate and no ring the panel has to draw to say where you are. Every key
//! already belongs to exactly one row.

use super::model::ScreenshotModel;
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
            return OverlayEffect::Redraw;
        }
        model.request_capture();
        return OverlayEffect::Redraw;
    }
    if let Some(index) = layout.delay_at(x, y) {
        return redraw_if(model.select_delay(index));
    }
    if layout.cursor_switch.contains(x, y) || layout.cursor_row.label.contains(x, y) {
        model.include_cursor = !model.include_cursor;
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
    // The same two rects the press answers to, so the pointer promises exactly what a press
    // would do.
    let switch = layout.cursor_switch.contains(x, y) || layout.cursor_row.label.contains(x, y);
    if model.hovered_target == target
        && model.hovered_delay == delay
        && model.hovered_switch == switch
    {
        return OverlayEffect::None;
    }
    model.hovered_target = target;
    model.hovered_delay = delay;
    model.hovered_switch = switch;
    OverlayEffect::Redraw
}

pub(crate) fn pointer_leave(model: &mut ScreenshotModel) -> OverlayEffect {
    let cleared = model.hovered_target.take().is_some()
        | model.hovered_delay.take().is_some()
        | std::mem::take(&mut model.hovered_switch);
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
        // The arrows belong to the targets, and stop at each end rather than wrapping: four
        // things in a row have a first and a last, and wrapping past them loses that.
        KeyAction::Left { .. } => redraw_if(model.select_previous_target()),
        KeyAction::Right { .. } => redraw_if(model.select_next_target()),
        // Up and down both throw the cursor switch. It has two states and no order, so there is
        // no direction for a direction key to mean.
        KeyAction::Up | KeyAction::Down => {
            model.include_cursor = !model.include_cursor;
            OverlayEffect::Redraw
        }
        // Tab steps the delay, wrapping — so pressing it enough times reaches every option and
        // then returns where it started, which is the whole row from one key.
        KeyAction::Tab => redraw_if(model.cycle_delay(1)),
        _ => OverlayEffect::None,
    }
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
    use crate::shared::ui::Rect;

    fn layout() -> Layout {
        Layout::centered(1920, 1080)
    }

    fn press(model: &mut ScreenshotModel, rect: Rect) -> OverlayEffect {
        pointer_press(model, layout(), rect.x as i32 + 1, rect.y as i32 + 1)
    }

    fn arrow(forward: bool) -> KeyAction {
        if forward {
            KeyAction::Right {
                extend: false,
                by_word: false,
            }
        } else {
            KeyAction::Left {
                extend: false,
                by_word: false,
            }
        }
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

        press(&mut model, layout().delays[3]);

        assert_eq!(model.delay, 3);
        assert_eq!(model.delay_seconds(), DELAY_OPTIONS[3]);
    }

    #[test]
    fn the_cursor_switch_toggles_from_its_track_or_its_word() {
        let mut model = ScreenshotModel::default();
        let layout = layout();
        assert!(!model.include_cursor);

        press(&mut model, layout.cursor_switch);
        assert!(model.include_cursor);
        // The word beside it is part of the control, not decoration: a small target that does
        // nothing when pressed is one people miss and then press again harder.
        press(&mut model, layout.cursor_row.label);
        assert!(!model.include_cursor);
    }

    #[test]
    fn each_row_answers_to_its_own_keys() {
        let mut model = ScreenshotModel::default();

        // The arrows are the targets', and stop at each end.
        key_action(&mut model, arrow(true));
        assert_eq!(model.target, Target::Monitor);
        key_action(&mut model, arrow(false));
        assert_eq!(model.target, Target::All);
        assert_eq!(key_action(&mut model, arrow(false)), OverlayEffect::None);

        // Tab is the delay's, and wraps — enough presses reach every option and come back.
        for expected in 1..DELAY_OPTIONS.len() {
            key_action(&mut model, KeyAction::Tab);
            assert_eq!(model.delay, expected);
        }
        key_action(&mut model, KeyAction::Tab);
        assert_eq!(model.delay, 0);

        // Up and down are the switch's, and both mean the same thing.
        assert!(!model.include_cursor);
        key_action(&mut model, KeyAction::Up);
        assert!(model.include_cursor);
        key_action(&mut model, KeyAction::Down);
        assert!(!model.include_cursor);

        // And none of them disturbed the other two rows on the way past.
        assert_eq!(model.target, Target::All);
        assert_eq!(model.delay, 0);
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
