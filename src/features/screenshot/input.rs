//! What a press or a key means to the screenshot tool.
//!
//! Nothing here is editable text. Left and right act within the control selected by Tab, while up
//! and down globally throw the cursor switch so that durable shortcut does not depend on focus.

use super::model::{Focus, ScreenshotModel};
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
        // One press picks AND fires, exactly as the reference's tiles do: the tile already says
        // what it captures, and Escape still cancels a staged or waiting capture.
        model.target = target;
        model.focus = Focus::Targets;
        model.request_capture();
        return OverlayEffect::Redraw;
    }
    if let Some(index) = layout.delay_at(x, y) {
        let focus_changed = model.focus != Focus::Delay;
        model.focus = Focus::Delay;
        return redraw_if(model.select_delay(index) || focus_changed);
    }
    if layout.cursor_switch.contains(x, y) || layout.cursor_row.label.contains(x, y) {
        model.focus = Focus::Cursor;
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
        KeyInput::Text(text) | KeyInput::ComposedText(text) if text == " " => {
            activate_focused(model)
        }
        // Nothing here takes other text. A stray character is not an error worth a redraw.
        KeyInput::Text(_) | KeyInput::ComposedText(_) => OverlayEffect::None,
    }
}

pub(crate) fn key_action(model: &mut ScreenshotModel, action: KeyAction) -> OverlayEffect {
    match action {
        KeyAction::Dismiss => escape(model),
        // Enter preserves the tool's existing global capture shortcut.
        KeyAction::Activate => {
            model.request_capture();
            OverlayEffect::Redraw
        }
        KeyAction::Left { .. } => move_within_focus(model, -1),
        KeyAction::Right { .. } => move_within_focus(model, 1),
        KeyAction::Up => set_cursor(model, true),
        KeyAction::Down => set_cursor(model, false),
        KeyAction::Tab => move_focus(model, false),
        KeyAction::Backtab => move_focus(model, true),
        _ => OverlayEffect::None,
    }
}

fn move_within_focus(model: &mut ScreenshotModel, direction: i32) -> OverlayEffect {
    let changed = match model.focus {
        Focus::Targets if direction < 0 => model.select_previous_target(),
        Focus::Targets => model.select_next_target(),
        Focus::Delay => model.cycle_delay(direction),
        Focus::Cursor => {
            let next = direction > 0;
            let changed = model.include_cursor != next;
            model.include_cursor = next;
            changed
        }
    };
    redraw_if(changed)
}

fn move_focus(model: &mut ScreenshotModel, backwards: bool) -> OverlayEffect {
    model.focus = model.focus.step(backwards);
    OverlayEffect::Redraw
}

fn set_cursor(model: &mut ScreenshotModel, include_cursor: bool) -> OverlayEffect {
    let changed = model.include_cursor != include_cursor;
    model.include_cursor = include_cursor;
    redraw_if(changed)
}

fn activate_focused(model: &mut ScreenshotModel) -> OverlayEffect {
    match model.focus {
        Focus::Targets => model.request_capture(),
        Focus::Delay => return OverlayEffect::None,
        Focus::Cursor => model.include_cursor = !model.include_cursor,
    }
    OverlayEffect::Redraw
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
    fn one_press_on_a_target_picks_and_fires() {
        let mut model = ScreenshotModel::default();
        let window = layout().targets[2];
        assert_ne!(model.target, Target::Window);

        // The tile already says what it captures, so pressing it is the whole gesture —
        // exactly as the reference's tiles behave. Escape still cancels a staged capture.
        press(&mut model, window.bounds);
        assert_eq!(model.target, Target::Window);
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
    fn pointer_focus_change_redraws_when_the_delay_does_not_change() {
        let mut model = ScreenshotModel::default();
        assert_eq!(model.delay, 0);
        assert_eq!(model.focus, Focus::Targets);

        let effect = press(&mut model, layout().delays[0]);

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(model.focus, Focus::Delay);
        assert_eq!(model.delay, 0);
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
    fn focus_walks_both_ways_and_each_row_answers_to_horizontal_keys() {
        let mut model = ScreenshotModel::default();

        // The arrows are the targets', and stop at each end.
        key_action(&mut model, arrow(true));
        assert_eq!(model.target, Target::Monitor);
        key_action(&mut model, arrow(false));
        assert_eq!(model.target, Target::All);
        assert_eq!(key_action(&mut model, arrow(false)), OverlayEffect::None);

        key_action(&mut model, KeyAction::Tab);
        assert_eq!(model.focus, Focus::Delay);
        key_action(&mut model, arrow(true));
        assert_eq!(model.delay, 1);
        key_action(&mut model, KeyAction::Tab);
        assert_eq!(model.focus, Focus::Cursor);
        key_action(&mut model, KeyAction::Backtab);
        assert_eq!(model.focus, Focus::Delay);
        key_action(&mut model, KeyAction::Backtab);
        assert_eq!(model.focus, Focus::Targets);

        assert_eq!(model.target, Target::All);
        assert_eq!(model.delay, 1);
    }

    #[test]
    fn vertical_arrows_set_cursor_globally_without_moving_focus() {
        let mut model = ScreenshotModel {
            focus: Focus::Delay,
            ..ScreenshotModel::default()
        };

        assert_eq!(key_action(&mut model, KeyAction::Up), OverlayEffect::Redraw);
        assert!(model.include_cursor);
        assert_eq!(model.focus, Focus::Delay);
        assert_eq!(key_action(&mut model, KeyAction::Up), OverlayEffect::None);

        model.focus = Focus::Targets;
        assert_eq!(
            key_action(&mut model, KeyAction::Down),
            OverlayEffect::Redraw
        );
        assert!(!model.include_cursor);
        assert_eq!(model.focus, Focus::Targets);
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

    #[test]
    fn space_activates_the_focused_non_text_control() {
        let mut model = ScreenshotModel::default();
        assert_eq!(
            key_input(&mut model, &KeyInput::Text(" ".into())),
            OverlayEffect::Redraw
        );
        assert!(model.capture_requested);

        model.capture_requested = false;
        model.focus = Focus::Cursor;
        assert!(!model.include_cursor);
        key_input(&mut model, &KeyInput::Text(" ".into()));
        assert!(model.include_cursor);
        assert!(!model.capture_requested);
    }
}
