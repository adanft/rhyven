use super::model::{DelayAction, ScreenshotFocus, ScreenshotModel};
use super::ui::layout::Layout;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::OverlayEffect;
use crate::shared::ui::{EditAction, TextCursorMap, TextInput};

#[cfg(test)]
pub(crate) fn pointer_press(
    model: &mut ScreenshotModel,
    layout: Layout,
    x: i32,
    y: i32,
) -> OverlayEffect {
    let mut delay_input = TextInput::default();
    let _ = delay_input.insert(&model.delay_seconds.to_string());
    pointer_press_with_delay(model, &mut delay_input, None, layout, 0.0, x, y)
}

pub(crate) fn pointer_press_with_delay(
    model: &mut ScreenshotModel,
    delay_input: &mut TextInput,
    delay_cursor_map: Option<&TextCursorMap>,
    layout: Layout,
    delay_text_offset: f32,
    x: i32,
    y: i32,
) -> OverlayEffect {
    let x = x as f32;
    let y = y as f32;
    let delay_value_pressed = layout.delay_value.contains(x, y);
    let finalized = if model.focus == ScreenshotFocus::Delay && !delay_value_pressed {
        finalize_delay(model, delay_input)
    } else {
        false
    };
    if !layout.modal.contains(x, y) {
        model.dismissed = true;
        return OverlayEffect::Dismiss;
    }
    for card in layout.targets {
        if card.bounds.contains(x, y) {
            if model.target != card.target {
                model.target = card.target;
                return OverlayEffect::Redraw;
            }
            model.request_capture();
            return OverlayEffect::Redraw;
        }
    }
    if layout.cursor.contains(x, y) {
        model.include_cursor = !model.include_cursor;
        return OverlayEffect::Redraw;
    }
    if layout.delay_decrement.contains(x, y) {
        let changed = model.decrement_delay();
        let synchronized = sync_delay_draft(model, delay_input);
        return redraw_if(changed || finalized || synchronized);
    }
    if layout.delay_increment.contains(x, y) {
        let changed = model.increment_delay();
        let synchronized = sync_delay_draft(model, delay_input);
        return redraw_if(changed || finalized || synchronized);
    }
    if delay_value_pressed {
        let focused = model.focus != ScreenshotFocus::Delay;
        model.focus = ScreenshotFocus::Delay;
        let boundary = delay_cursor_map
            .filter(|map| map.valid_for(delay_input.text(), delay_input.revision()))
            .and_then(|map| {
                map.pointer_stop(x - layout.delay_input().text_bounds().x - delay_text_offset)
            });
        let placed = boundary.is_some_and(|boundary| delay_input.place_caret(boundary));
        return redraw_if(finalized || focused || placed);
    }
    redraw_if(finalized)
}

pub(crate) fn pointer_motion(
    model: &mut ScreenshotModel,
    layout: Layout,
    x: i32,
    y: i32,
) -> OverlayEffect {
    let x = x as f32;
    let y = y as f32;
    let hovered_target = layout
        .targets
        .iter()
        .find(|card| card.bounds.contains(x, y))
        .map(|card| card.target);
    let hovered_delay_action = if layout.delay_decrement.contains(x, y) {
        Some(DelayAction::Decrement)
    } else if layout.delay_increment.contains(x, y) {
        Some(DelayAction::Increment)
    } else {
        None
    };
    if model.hovered_target == hovered_target && model.hovered_delay_action == hovered_delay_action
    {
        return OverlayEffect::None;
    }
    model.hovered_target = hovered_target;
    model.hovered_delay_action = hovered_delay_action;
    OverlayEffect::Redraw
}

pub(crate) fn pointer_leave(model: &mut ScreenshotModel) -> OverlayEffect {
    if model.hovered_target.take().is_some() || model.hovered_delay_action.take().is_some() {
        OverlayEffect::Redraw
    } else {
        OverlayEffect::None
    }
}

pub(crate) fn escape(model: &mut ScreenshotModel) -> OverlayEffect {
    model.dismissed = true;
    OverlayEffect::Dismiss
}

pub(crate) fn key_input(
    model: &mut ScreenshotModel,
    delay_input: &mut TextInput,
    delay_cursor_map: Option<&TextCursorMap>,
    input: KeyInput,
) -> OverlayEffect {
    match input {
        KeyInput::Text(text) if model.focus == ScreenshotFocus::Delay => {
            redraw_if(insert_delay_text(model, delay_input, &text))
        }
        KeyInput::ComposedText(_) | KeyInput::Text(_) => OverlayEffect::None,
        KeyInput::Action(action) => {
            key_action_with_delay(model, delay_input, delay_cursor_map, action)
        }
    }
}

#[cfg(test)]
pub(crate) fn key_action(model: &mut ScreenshotModel, action: KeyAction) -> OverlayEffect {
    let mut delay_input = TextInput::default();
    let _ = delay_input.insert(&model.delay_seconds.to_string());
    key_action_with_delay(model, &mut delay_input, None, action)
}

fn key_action_with_delay(
    model: &mut ScreenshotModel,
    delay_input: &mut TextInput,
    delay_cursor_map: Option<&TextCursorMap>,
    action: KeyAction,
) -> OverlayEffect {
    match action {
        KeyAction::Dismiss => return escape(model),
        KeyAction::Tab => {
            if model.focus == ScreenshotFocus::Delay {
                return OverlayEffect::None;
            }
            model.focus = ScreenshotFocus::Delay;
            return OverlayEffect::Redraw;
        }
        KeyAction::Left { extend, by_word } => {
            if model.focus == ScreenshotFocus::Delay
                && delay_input.apply_with_cursor_map(
                    EditAction::MoveLeft { extend, by_word },
                    delay_cursor_map,
                )
            {
                return OverlayEffect::Redraw;
            }
            let finalized = leave_delay(model, delay_input);
            let focused = set_focus(model, ScreenshotFocus::Targets);
            let selected = model.select_previous_target();
            return redraw_if(finalized || focused || selected);
        }
        KeyAction::Right { extend, by_word } => {
            if model.focus == ScreenshotFocus::Delay
                && delay_input.apply_with_cursor_map(
                    EditAction::MoveRight { extend, by_word },
                    delay_cursor_map,
                )
            {
                return OverlayEffect::Redraw;
            }
            let finalized = leave_delay(model, delay_input);
            let focused = set_focus(model, ScreenshotFocus::Targets);
            let selected = model.select_next_target();
            return redraw_if(finalized || focused || selected);
        }
        KeyAction::Up => {
            let finalized = leave_delay(model, delay_input);
            let focused = set_focus(model, ScreenshotFocus::Cursor);
            let changed = !model.include_cursor;
            model.include_cursor = true;
            return redraw_if(finalized || focused || changed);
        }
        KeyAction::Down => {
            let finalized = leave_delay(model, delay_input);
            let focused = set_focus(model, ScreenshotFocus::Cursor);
            let changed = model.include_cursor;
            model.include_cursor = false;
            return redraw_if(finalized || focused || changed);
        }
        _ => {}
    }
    if model.focus == ScreenshotFocus::Delay {
        match action {
            KeyAction::Activate => {
                let _ = finalize_delay(model, delay_input);
                return OverlayEffect::Redraw;
            }
            KeyAction::Backspace { .. }
            | KeyAction::Delete { .. }
            | KeyAction::Home { .. }
            | KeyAction::End { .. }
            | KeyAction::SelectAll => {
                let changed = match action {
                    KeyAction::Backspace { by_word } => delay_input
                        .apply_with_cursor_map(EditAction::Backspace { by_word }, delay_cursor_map),
                    KeyAction::Delete { by_word } => delay_input
                        .apply_with_cursor_map(EditAction::Delete { by_word }, delay_cursor_map),
                    KeyAction::Home { extend } => delay_input.apply(EditAction::Home { extend }),
                    KeyAction::End { extend } => delay_input.apply(EditAction::End { extend }),
                    KeyAction::SelectAll => delay_input.apply(EditAction::SelectAll),
                    _ => false,
                };
                if changed && !delay_input.text().is_empty() {
                    model.delay_seconds = delay_input.text().parse().unwrap_or(model.delay_seconds);
                }
                return redraw_if(changed);
            }
            _ => {}
        }
    }
    if matches!(action, KeyAction::Activate) && model.focus == ScreenshotFocus::Targets {
        model.request_capture();
        return OverlayEffect::Redraw;
    }
    OverlayEffect::None
}

fn leave_delay(model: &mut ScreenshotModel, delay_input: &mut TextInput) -> bool {
    if model.focus == ScreenshotFocus::Delay {
        finalize_delay(model, delay_input)
    } else {
        false
    }
}

fn set_focus(model: &mut ScreenshotModel, focus: ScreenshotFocus) -> bool {
    if model.focus == focus {
        false
    } else {
        model.focus = focus;
        true
    }
}

fn insert_delay_text(model: &mut ScreenshotModel, delay_input: &mut TextInput, text: &str) -> bool {
    if !text.is_ascii() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let selection = delay_input.selection();
    let range = selection.unwrap_or(delay_input.cursor()..delay_input.cursor());
    let mut candidate = String::with_capacity(delay_input.text().len().saturating_add(text.len()));
    candidate.push_str(&delay_input.text()[..range.start]);
    candidate.push_str(text);
    candidate.push_str(&delay_input.text()[range.end..]);
    if !(1..=2).contains(&candidate.len())
        || candidate.parse::<u8>().map_or(true, |value| value > 99)
    {
        return false;
    }
    if delay_input.insert(text) {
        model.delay_seconds = candidate.parse().unwrap_or(model.delay_seconds);
        true
    } else {
        false
    }
}

pub(crate) fn finalize_delay(model: &mut ScreenshotModel, delay_input: &mut TextInput) -> bool {
    if delay_input.text().is_empty() {
        return sync_delay_draft(model, delay_input);
    }
    let value = delay_input
        .text()
        .parse::<u8>()
        .unwrap_or(model.delay_seconds);
    model.delay_seconds = value;
    sync_delay_draft(model, delay_input)
}

fn sync_delay_draft(model: &ScreenshotModel, delay_input: &mut TextInput) -> bool {
    let canonical = model.delay_seconds.to_string();
    if delay_input.text() == canonical {
        return false;
    }
    if !delay_input.text().is_empty() {
        let _ = delay_input.apply(EditAction::SelectAll);
    }
    let _ = delay_input.insert(&canonical);
    let _ = delay_input.place_caret(delay_input.text().len());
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
    use super::{
        escape, finalize_delay, key_action, key_input, pointer_leave, pointer_motion,
        pointer_press, pointer_press_with_delay,
    };
    use crate::features::screenshot::model::{
        DelayAction, ScreenshotFocus, ScreenshotModel, Target,
    };
    use crate::features::screenshot::ui::layout::Layout;
    use crate::platform::xkb::{KeyAction, KeyInput};
    use crate::runtime::overlay::OverlayEffect;
    use crate::shared::ui::{CursorStop, EditAction, TextCursorMap, TextInput};

    fn delay_input(text: &str) -> TextInput {
        let mut input = TextInput::default();
        let _ = input.insert(text);
        input
    }

    #[test]
    fn target_toggle_and_delay_controls_change_only_local_state() {
        let mut model = ScreenshotModel::default();
        let layout = Layout::centered(1920, 1080);
        let monitor = layout.targets[1].bounds;
        assert_eq!(
            pointer_press(
                &mut model,
                layout,
                monitor.x as i32 + 1,
                monitor.y as i32 + 1
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.target, Target::Monitor);
        assert_eq!(
            pointer_press(
                &mut model,
                layout,
                layout.cursor.x as i32 + 1,
                layout.cursor.y as i32 + 1
            ),
            OverlayEffect::Redraw
        );
        assert!(!model.include_cursor);
        assert_eq!(
            pointer_press(
                &mut model,
                layout,
                layout.delay_increment.x as i32 + 1,
                layout.delay_increment.y as i32 + 1
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.delay_seconds, 1);
    }

    #[test]
    fn delay_hit_regions_change_only_their_respective_direction() {
        let layout = Layout::centered(1920, 1080);
        let mut model = ScreenshotModel {
            delay_seconds: 1,
            ..ScreenshotModel::default()
        };

        assert_eq!(
            pointer_press(
                &mut model,
                layout,
                layout.delay_decrement.x as i32 + 1,
                layout.delay_decrement.y as i32 + 1
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.delay_seconds, 0);
        assert_eq!(
            pointer_press(
                &mut model,
                layout,
                layout.delay_increment.x as i32 + 1,
                layout.delay_increment.y as i32 + 1
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.delay_seconds, 1);
    }

    #[test]
    fn clicking_the_delay_value_focuses_the_editor() {
        let layout = Layout::centered(1920, 1080);
        let mut model = ScreenshotModel {
            delay_seconds: 5,
            ..ScreenshotModel::default()
        };

        assert_eq!(
            pointer_press(
                &mut model,
                layout,
                (layout.delay.x + layout.delay.width * 0.5) as i32,
                layout.delay_value.y as i32 + 1
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.delay_seconds, 5);
        assert_eq!(model.focus, ScreenshotFocus::Delay);
    }

    #[test]
    fn delay_value_click_inverts_the_centered_cursor_map() {
        let layout = Layout::centered(1920, 1080);
        let mut model = ScreenshotModel::default();
        let mut input = delay_input("12");
        let _ = input.place_caret(0);
        let map = TextCursorMap::from_shaped(
            input.revision(),
            input.text().len(),
            vec![
                CursorStop {
                    byte: 0,
                    strong_x: 0.0,
                    visual_left: 0,
                    visual_right: 2,
                },
                CursorStop {
                    byte: 2,
                    strong_x: 10.0,
                    visual_left: 0,
                    visual_right: 2,
                },
            ],
            vec![0, 2],
            None,
            Vec::new(),
        );

        assert_eq!(
            pointer_press_with_delay(
                &mut model,
                &mut input,
                Some(&map),
                layout,
                7.0,
                (layout.delay_value.x + 16.0) as i32,
                layout.delay_value.y as i32 + 1,
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.focus, ScreenshotFocus::Delay);
        assert_eq!(input.cursor(), 2);
    }

    #[test]
    fn clicking_anywhere_in_the_cursor_row_toggles_the_cursor_state() {
        let layout = Layout::centered(1920, 1080);
        let mut model = ScreenshotModel::default();

        for x in [
            layout.cursor.x as i32 + 1,
            (layout.cursor_switch.x + layout.cursor_switch.width * 0.5) as i32,
        ] {
            assert_eq!(
                pointer_press(&mut model, layout, x, layout.cursor.y as i32 + 1),
                OverlayEffect::Redraw
            );
        }

        assert!(model.include_cursor);
    }

    #[test]
    fn outside_click_dismisses_the_defensive_guard() {
        // In production a press out here never reaches this function at all: the session
        // restricts the surface's input region to `panel_bounds`, so the compositor delivers
        // the click to whatever is underneath instead. This exercises the guard directly, as a
        // defensive invariant, not as a claim about how a real outside click is dismissed.
        let layout = Layout::centered(800, 600);
        let mut model = ScreenshotModel::default();
        assert_eq!(
            pointer_press(&mut model, layout, 0, 0),
            OverlayEffect::Dismiss
        );
        assert!(model.dismissed);
    }

    #[test]
    fn escape_dismisses() {
        let mut model = ScreenshotModel::default();
        assert_eq!(escape(&mut model), OverlayEffect::Dismiss);
        assert!(model.dismissed);
    }

    #[test]
    fn activating_the_selected_target_requests_capture() {
        let mut model = ScreenshotModel::default();
        assert_eq!(
            key_action(&mut model, KeyAction::Activate),
            OverlayEffect::Redraw
        );
        assert!(model.capture_requested);
    }

    #[test]
    fn tab_focuses_only_delay() {
        let mut model = ScreenshotModel::default();
        assert_eq!(
            key_action(&mut model, KeyAction::Tab),
            OverlayEffect::Redraw
        );
        assert_eq!(model.focus, ScreenshotFocus::Delay);
        assert_eq!(key_action(&mut model, KeyAction::Tab), OverlayEffect::None);
        assert_eq!(model.focus, ScreenshotFocus::Delay);
    }

    #[test]
    fn left_and_right_select_non_cyclic_targets_when_delay_is_inactive() {
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Cursor,
            target: Target::Monitor,
            ..ScreenshotModel::default()
        };
        assert_eq!(
            key_action(
                &mut model,
                KeyAction::Left {
                    extend: false,
                    by_word: false
                }
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.target, Target::All);
        assert_eq!(model.focus, ScreenshotFocus::Targets);
        assert_eq!(
            key_action(
                &mut model,
                KeyAction::Right {
                    extend: false,
                    by_word: false
                }
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.target, Target::Monitor);
        model.target = Target::Area;
        assert_eq!(
            key_action(
                &mut model,
                KeyAction::Right {
                    extend: false,
                    by_word: false
                }
            ),
            OverlayEffect::None
        );
        assert_eq!(model.target, Target::Area);
        model.target = Target::All;
        assert_eq!(
            key_action(
                &mut model,
                KeyAction::Left {
                    extend: false,
                    by_word: false
                }
            ),
            OverlayEffect::None
        );
        assert_eq!(model.target, Target::All);
    }

    #[test]
    fn left_and_right_move_the_delay_caret_before_navigating_cards() {
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            target: Target::Monitor,
            delay_seconds: 12,
            ..ScreenshotModel::default()
        };
        let mut input = delay_input("12");
        let _ = input.place_caret(1);

        assert_eq!(
            key_input(
                &mut model,
                &mut input,
                None,
                KeyInput::Action(KeyAction::Left {
                    extend: false,
                    by_word: false,
                }),
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(input.cursor(), 0);
        assert_eq!(model.focus, ScreenshotFocus::Delay);
        assert_eq!(model.target, Target::Monitor);

        assert_eq!(
            key_input(
                &mut model,
                &mut input,
                None,
                KeyInput::Action(KeyAction::Right {
                    extend: false,
                    by_word: false,
                }),
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(input.cursor(), 1);
        assert_eq!(model.focus, ScreenshotFocus::Delay);
        assert_eq!(model.target, Target::Monitor);
    }

    #[test]
    fn delay_caret_boundaries_delegate_left_and_right_to_card_navigation() {
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            target: Target::Monitor,
            delay_seconds: 12,
            ..ScreenshotModel::default()
        };
        let mut input = delay_input("12");
        let _ = input.place_caret(0);

        assert_eq!(
            key_input(
                &mut model,
                &mut input,
                None,
                KeyInput::Action(KeyAction::Left {
                    extend: false,
                    by_word: false,
                }),
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(input.cursor(), 0);
        assert_eq!(model.focus, ScreenshotFocus::Targets);
        assert_eq!(model.target, Target::All);

        model.focus = ScreenshotFocus::Delay;
        model.target = Target::Monitor;
        let _ = input.place_caret(input.text().len());
        assert_eq!(
            key_input(
                &mut model,
                &mut input,
                None,
                KeyInput::Action(KeyAction::Right {
                    extend: false,
                    by_word: false,
                }),
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(input.cursor(), input.text().len());
        assert_eq!(model.focus, ScreenshotFocus::Targets);
        assert_eq!(model.target, Target::Window);
    }

    #[test]
    fn up_and_down_control_cursor_regardless_of_focus() {
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Targets,
            ..ScreenshotModel::default()
        };
        assert_eq!(key_action(&mut model, KeyAction::Up), OverlayEffect::Redraw);
        assert_eq!(model.focus, ScreenshotFocus::Cursor);
        assert!(model.include_cursor);
        assert_eq!(
            key_action(&mut model, KeyAction::Down),
            OverlayEffect::Redraw
        );
        assert!(!model.include_cursor);
        assert_eq!(key_action(&mut model, KeyAction::Down), OverlayEffect::None);
        assert_eq!(key_action(&mut model, KeyAction::Up), OverlayEffect::Redraw);
        assert!(model.include_cursor);
    }

    #[test]
    fn pointer_hover_tracks_cards_and_stepper_actions_then_clears() {
        let layout = Layout::centered(1920, 1080);
        let mut model = ScreenshotModel::default();
        let card = layout.targets[2].bounds;
        assert_eq!(
            pointer_motion(&mut model, layout, card.x as i32 + 1, card.y as i32 + 1),
            OverlayEffect::Redraw
        );
        assert_eq!(model.hovered_target, Some(Target::Window));
        assert_eq!(model.hovered_delay_action, None);
        assert_eq!(
            pointer_motion(
                &mut model,
                layout,
                layout.delay_increment.x as i32 + 1,
                layout.delay_increment.y as i32 + 1,
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.hovered_target, None);
        assert_eq!(model.hovered_delay_action, Some(DelayAction::Increment));
        assert_eq!(pointer_leave(&mut model), OverlayEffect::Redraw);
        assert_eq!(model.hovered_delay_action, None);
    }

    #[test]
    fn delay_edits_accept_only_one_or_two_ascii_digits_within_range() {
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            ..ScreenshotModel::default()
        };
        let mut input = delay_input("0");
        let _ = input.apply(EditAction::SelectAll);

        assert_eq!(
            key_input(&mut model, &mut input, None, KeyInput::Text("05".into())),
            OverlayEffect::Redraw
        );
        assert_eq!(input.text(), "05");
        assert_eq!(model.delay_seconds, 5);
        for rejected in [
            KeyInput::Text("a".into()),
            KeyInput::Text("0".into()),
            KeyInput::Text("100".into()),
            KeyInput::ComposedText("7".into()),
        ] {
            assert_eq!(
                key_input(&mut model, &mut input, None, rejected),
                OverlayEffect::None
            );
            assert_eq!(input.text(), "05");
            assert_eq!(model.delay_seconds, 5);
        }
    }

    #[test]
    fn delay_finalization_canonicalizes_or_restores_the_committed_value() {
        let mut model = ScreenshotModel {
            delay_seconds: 5,
            focus: ScreenshotFocus::Delay,
            ..ScreenshotModel::default()
        };
        let mut input = delay_input("05");
        assert!(finalize_delay(&mut model, &mut input));
        assert_eq!(input.text(), "5");
        let _ = input.apply(EditAction::Backspace { by_word: false });
        assert!(finalize_delay(&mut model, &mut input));
        assert_eq!(input.text(), "5");
        assert_eq!(model.delay_seconds, 5);
    }

    #[test]
    fn leaving_delay_for_vertical_actions_finalizes_without_moving_the_caret() {
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            delay_seconds: 12,
            ..ScreenshotModel::default()
        };
        let mut input = delay_input("12");
        let _ = input.place_caret(1);

        let _ = input.apply(EditAction::SelectAll);
        let _ = input.insert("05");
        assert_eq!(
            key_input(
                &mut model,
                &mut input,
                None,
                KeyInput::Action(KeyAction::Down)
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.delay_seconds, 5);
        assert_eq!(input.text(), "5");
        assert_eq!(model.focus, ScreenshotFocus::Cursor);
        assert!(!model.include_cursor);
    }

    #[test]
    fn stepper_finalizes_the_draft_then_replaces_it_with_the_new_value() {
        let layout = Layout::centered(1920, 1080);
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Delay,
            ..ScreenshotModel::default()
        };
        let mut input = delay_input("05");
        assert_eq!(
            pointer_press_with_delay(
                &mut model,
                &mut input,
                None,
                layout,
                0.0,
                layout.delay_increment.x as i32 + 1,
                layout.delay_increment.y as i32 + 1,
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.delay_seconds, 6);
        assert_eq!(input.text(), "6");
    }
}
