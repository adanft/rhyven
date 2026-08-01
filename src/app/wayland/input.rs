//! Seat, pointer, and keyboard protocol listener definitions.

use super::*;

pub(crate) static SEAT_LISTENER: SeatListener = SeatListener {
    capabilities: seat_capabilities,
    name: seat_name,
};

pub(crate) static POINTER_LISTENER: PointerListener = PointerListener {
    enter: pointer_enter,
    leave: pointer_leave,
    motion: pointer_motion,
    button: pointer_button,
    axis: pointer_axis,
    frame: pointer_frame,
    axis_source: pointer_axis_source,
    axis_stop: pointer_axis_stop,
    axis_discrete: pointer_axis_discrete,
};

pub(crate) static KEYBOARD_LISTENER: KeyboardListener = KeyboardListener {
    keymap: keyboard_keymap,
    enter: keyboard_enter,
    leave: keyboard_leave,
    key: keyboard_key,
    modifiers: keyboard_modifiers,
    repeat_info: keyboard_repeat_info,
};

#[cfg(test)]
mod tests {
    use super::{KeyboardCapabilityTransition, keyboard_capability_transition};

    #[test]
    fn keyboard_capability_loss_and_regain_request_one_release_then_acquire() {
        assert_eq!(
            keyboard_capability_transition(true, 0),
            KeyboardCapabilityTransition::Release
        );
        assert_eq!(
            keyboard_capability_transition(false, 2),
            KeyboardCapabilityTransition::Acquire
        );
        assert_eq!(
            keyboard_capability_transition(true, 2),
            KeyboardCapabilityTransition::Unchanged
        );
    }
}
