//! Typed, session-local translation of Wayland input callbacks.

use crate::platform::xkb::{KeyAction, KeyInput, KeyRepeat, Keyboard};
use crate::runtime::input_timing::InputTiming;
use std::time::{Duration, Instant};

const ESCAPE_KEY: u32 = 1;

/// Which pointer button a press or release names.
///
/// Carried on the event rather than filtered at the session, so a feature can decide what a
/// button means for itself: rows act only on the left button, while a press outside a menu
/// closes it whichever button made it — exactly the split the reference draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerButton {
    Left,
    Right,
    Middle,
    /// A button this shell assigns no meaning: extra mouse buttons, side keys.
    Other,
}

/// Input facts emitted by one live overlay session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionInputEvent {
    PointerMoved {
        x: i32,
        y: i32,
    },
    PointerLeft,
    PointerPressed {
        serial: u32,
        time_millis: u32,
        x: i32,
        y: i32,
        button: PointerButton,
    },
    PointerReleased {
        serial: u32,
        time_millis: u32,
        x: i32,
        y: i32,
        button: PointerButton,
    },
    PointerScrolled {
        rows: i32,
    },
    KeyboardFocused {
        serial: u32,
    },
    KeyboardUnfocused,
    Key {
        serial: u32,
        input: KeyInput,
        reset_caret: bool,
    },
    CaretVisibilityChanged,
}

/// Owns keyboard translation, pointer focus, repeat scheduling, and the monotonic clock.
pub(crate) struct SessionInput {
    keyboard: Option<Keyboard>,
    repeat: Option<KeyRepeat>,
    timing: InputTiming,
    clock_started: Instant,
    pointer: Option<(i32, i32)>,
    keyboard_focused: bool,
}

impl Default for SessionInput {
    fn default() -> Self {
        Self {
            keyboard: None,
            repeat: None,
            timing: InputTiming::default(),
            clock_started: Instant::now(),
            pointer: None,
            keyboard_focused: false,
        }
    }
}

impl SessionInput {
    pub(crate) fn now(&self) -> Duration {
        self.clock_started.elapsed()
    }

    pub(crate) fn acquire_keyboard(&mut self) -> Result<Option<String>, String> {
        let keyboard = Keyboard::new()?;
        let diagnostic = keyboard.compose_diagnostic().map(str::to_owned);
        self.keyboard = Some(keyboard);
        Ok(diagnostic)
    }

    pub(crate) fn release_keyboard(&mut self) -> Option<SessionInputEvent> {
        let was_focused = self.keyboard_focused;
        self.keyboard = None;
        self.repeat = None;
        self.keyboard_focused = false;
        (was_focused || self.timing.focus_lost()).then_some(SessionInputEvent::KeyboardUnfocused)
    }

    /// Installs a keymap and always closes the descriptor through `Keyboard`.
    pub(crate) fn install_keymap(&mut self, format: u32, fd: i32, size: u32) -> Result<(), String> {
        self.timing.stop_repeat();
        let Some(keyboard) = self.keyboard.as_mut() else {
            Keyboard::close_keymap_fd(fd);
            return Err("wl_keyboard.keymap arrived without keyboard state".into());
        };
        keyboard.install_keymap(format, fd, size)
    }

    pub(crate) fn pointer_enter(&mut self, x: i32, y: i32) -> SessionInputEvent {
        self.pointer = Some((x, y));
        SessionInputEvent::PointerMoved { x, y }
    }

    pub(crate) fn pointer_motion(&mut self, x: i32, y: i32) -> SessionInputEvent {
        self.pointer = Some((x, y));
        SessionInputEvent::PointerMoved { x, y }
    }

    pub(crate) fn pointer_leave(&mut self) -> SessionInputEvent {
        self.pointer = None;
        SessionInputEvent::PointerLeft
    }

    pub(crate) fn pointer_button(
        &self,
        serial: u32,
        time_millis: u32,
        button: PointerButton,
        pressed: bool,
    ) -> Option<SessionInputEvent> {
        let (x, y) = self.pointer?;
        Some(if pressed {
            SessionInputEvent::PointerPressed {
                serial,
                time_millis,
                x,
                y,
                button,
            }
        } else {
            SessionInputEvent::PointerReleased {
                serial,
                time_millis,
                x,
                y,
                button,
            }
        })
    }

    pub(crate) fn pointer_scroll(&self, rows: i32) -> SessionInputEvent {
        SessionInputEvent::PointerScrolled { rows }
    }

    pub(crate) fn pointer_position(&self) -> Option<(i32, i32)> {
        self.pointer
    }

    pub(crate) fn keyboard_enter(
        &mut self,
        focused: bool,
        serial: u32,
    ) -> Option<SessionInputEvent> {
        let was_focused = self.keyboard_focused;
        self.keyboard_focused = focused;
        if focused {
            self.timing.focus_gained(self.now());
            Some(SessionInputEvent::KeyboardFocused { serial })
        } else {
            (was_focused || self.timing.focus_lost())
                .then_some(SessionInputEvent::KeyboardUnfocused)
        }
    }

    pub(crate) fn keyboard_leave(&mut self) -> Option<SessionInputEvent> {
        let was_focused = self.keyboard_focused;
        self.keyboard_focused = false;
        self.keyboard.as_mut().map(Keyboard::reset_composition);
        (was_focused || self.timing.focus_lost()).then_some(SessionInputEvent::KeyboardUnfocused)
    }

    pub(crate) fn keyboard_key(
        &mut self,
        serial: u32,
        key: u32,
        pressed: bool,
    ) -> Option<SessionInputEvent> {
        if !pressed {
            self.timing.stop_repeat_for(key);
            return None;
        }
        if !self.keyboard_focused {
            return None;
        }
        let input = self
            .keyboard
            .as_mut()
            .and_then(|keyboard| keyboard.input_for_key(key))
            .or_else(|| (key == ESCAPE_KEY).then_some(KeyInput::Action(KeyAction::Dismiss)))?;
        let repeat = self
            .keyboard
            .as_ref()
            .and_then(|keyboard| keyboard.repeat_input_for_key(&input, key));
        if let Some(repeat) = repeat {
            self.timing
                .start_repeat(key, &repeat, self.repeat, self.now());
        }
        let reset_caret = !matches!(input, KeyInput::Action(KeyAction::Dismiss));
        let caret_became_visible = reset_caret && self.timing.reset_after_editor_input(self.now());
        Some(SessionInputEvent::Key {
            serial,
            input,
            reset_caret: caret_became_visible,
        })
    }

    pub(crate) fn keyboard_modifiers(
        &mut self,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    ) {
        if let Some(keyboard) = self.keyboard.as_mut() {
            keyboard.update_modifiers(depressed, latched, locked, group);
        }
    }

    /// The active layout's human name, once a keymap has arrived.
    #[allow(dead_code, reason = "consumed by the lock session, the next work unit")]
    pub(crate) fn layout_name(&self) -> Option<String> {
        self.keyboard.as_ref().and_then(Keyboard::layout_name)
    }

    /// Whether Caps Lock is engaged, so a password field can warn before a wrong attempt.
    #[allow(dead_code, reason = "consumed by the lock session, the next work unit")]
    pub(crate) fn caps_lock_active(&self) -> bool {
        self.keyboard
            .as_ref()
            .is_some_and(Keyboard::caps_lock_active)
    }

    pub(crate) fn keyboard_repeat_info(&mut self, rate: i32, delay: i32) {
        self.repeat = KeyRepeat::from_wayland(rate, delay);
        if self.repeat.is_none() {
            self.timing.stop_repeat();
        }
    }

    pub(crate) fn next_deadline(&self) -> Option<Duration> {
        self.timing.next_deadline()
    }

    pub(crate) fn caret_is_visible(&self) -> bool {
        self.timing.caret_is_visible()
    }

    pub(crate) fn on_timer(&mut self) -> Vec<SessionInputEvent> {
        let effects = self.timing.on_timer(self.now());
        let mut events = Vec::with_capacity(2);
        if let Some(input) = effects.repeat {
            events.push(SessionInputEvent::Key {
                serial: 0,
                input,
                reset_caret: false,
            });
        }
        if effects.caret_visibility_changed {
            events.push(SessionInputEvent::CaretVisibilityChanged);
        }
        events
    }

    pub(crate) fn cancel(&mut self) {
        self.keyboard_focused = false;
        self.pointer = None;
        self.repeat = None;
        self.timing.focus_lost();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_loss_cancels_pointer_and_repeat_authority() {
        let mut input = SessionInput::default();
        input.pointer_enter(10, 20);
        assert!(
            input
                .pointer_button(1, 0, PointerButton::Left, true)
                .is_some()
        );
        assert!(matches!(
            input.keyboard_enter(true, 2),
            Some(SessionInputEvent::KeyboardFocused { .. })
        ));
        assert!(matches!(
            input.keyboard_key(2, ESCAPE_KEY, true),
            Some(SessionInputEvent::Key { .. })
        ));
        input.cancel();
        assert!(
            input
                .pointer_button(1, 0, PointerButton::Left, true)
                .is_none()
        );
        assert!(input.keyboard_key(2, ESCAPE_KEY, true).is_none());
    }
}
