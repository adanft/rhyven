use super::model::{DelayAction, ScreenshotFocus, ScreenshotModel};
use super::ui::layout::Layout;
use crate::platform::xkb::KeyAction;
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
    for card in layout.targets {
        if card.bounds.contains(x, y) {
            if model.target != card.target {
                model.target = card.target;
                return OverlayEffect::Redraw;
            }
            return OverlayEffect::None;
        }
    }
    if layout.cursor.contains(x, y) {
        model.include_cursor = !model.include_cursor;
        return OverlayEffect::Redraw;
    }
    if layout.delay_decrement.contains(x, y) && model.decrement_delay() {
        return OverlayEffect::Redraw;
    }
    if layout.delay_increment.contains(x, y) && model.increment_delay() {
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

pub(crate) fn key_action(model: &mut ScreenshotModel, action: KeyAction) -> OverlayEffect {
    let changed = match action {
        KeyAction::Dismiss => return escape(model),
        KeyAction::Tab => {
            model.focus = model.focus.next();
            true
        }
        KeyAction::Left { .. } if model.focus == ScreenshotFocus::Targets => {
            model.select_previous_target();
            true
        }
        KeyAction::Right { .. } if model.focus == ScreenshotFocus::Targets => {
            model.select_next_target();
            true
        }
        KeyAction::Up if model.focus == ScreenshotFocus::Cursor && !model.include_cursor => {
            model.include_cursor = true;
            true
        }
        KeyAction::Down if model.focus == ScreenshotFocus::Cursor && model.include_cursor => {
            model.include_cursor = false;
            true
        }
        _ => false,
    };
    if changed {
        OverlayEffect::Redraw
    } else {
        OverlayEffect::None
    }
}

#[cfg(test)]
mod tests {
    use super::{escape, key_action, pointer_leave, pointer_motion, pointer_press};
    use crate::features::screenshot::model::{
        DelayAction, ScreenshotFocus, ScreenshotModel, Target,
    };
    use crate::features::screenshot::ui::layout::Layout;
    use crate::platform::xkb::KeyAction;
    use crate::runtime::overlay::OverlayEffect;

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
    fn clicking_the_delay_value_is_inert() {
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
                layout.delay.y as i32 + 1
            ),
            OverlayEffect::None
        );
        assert_eq!(model.delay_seconds, 5);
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
    fn outside_and_escape_dismiss() {
        let layout = Layout::centered(800, 600);
        let mut model = ScreenshotModel::default();
        assert_eq!(
            pointer_press(&mut model, layout, 0, 0),
            OverlayEffect::Dismiss
        );
        assert!(model.dismissed);
        let mut model = ScreenshotModel::default();
        assert_eq!(escape(&mut model), OverlayEffect::Dismiss);
        assert!(model.dismissed);
    }

    #[test]
    fn tab_cycles_screenshot_focus() {
        let mut model = ScreenshotModel::default();
        for focus in [
            ScreenshotFocus::Cursor,
            ScreenshotFocus::Delay,
            ScreenshotFocus::Targets,
        ] {
            assert_eq!(
                key_action(&mut model, KeyAction::Tab),
                OverlayEffect::Redraw
            );
            assert_eq!(model.focus, focus);
        }
    }

    #[test]
    fn left_and_right_change_the_focused_target_with_wraparound() {
        let mut model = ScreenshotModel::default();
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
        assert_eq!(model.target, Target::Area);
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
        assert_eq!(model.target, Target::All);
    }

    #[test]
    fn cursor_focus_up_and_down_set_the_switch_without_toggling() {
        let mut model = ScreenshotModel {
            focus: ScreenshotFocus::Cursor,
            ..ScreenshotModel::default()
        };
        assert_eq!(key_action(&mut model, KeyAction::Up), OverlayEffect::None);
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
}
