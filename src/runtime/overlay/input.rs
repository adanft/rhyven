//! Typed, session-local translation of Wayland input callbacks.

use crate::platform::xkb::{KeyAction, KeyInput, KeyRepeat, Keyboard, Modifiers};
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
    /// The two at the thumb, for where one has been.
    Back,
    Forward,
    /// A button this shell assigns no meaning.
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
    /// Whether this session's right to the keyboard comes from the protocol rather than from the
    /// compositor saying so.
    ///
    /// An overlay has to be told: the user can click away from a launcher, and typing into a
    /// panel that lost focus would put text somewhere nobody is looking. A session lock is the
    /// other case entirely — while the session is locked the compositor "must stop rendering and
    /// providing input to normal clients", so a key delivered to that process is for the lock,
    /// because there is nothing else it could be for. Asking anyway means a `leave` the
    /// compositor sends around a suspend costs the user every keystroke until it thinks to say
    /// `enter` again, with nothing on screen or in the log to say the password went nowhere.
    focus_is_implicit: bool,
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
            focus_is_implicit: false,
        }
    }
}

impl SessionInput {
    /// Input for a session lock, whose claim on the keyboard is the protocol's rather than the
    /// compositor's bookkeeping. [`Default`] gives the overlay's, which waits to be told.
    pub(crate) fn for_session_lock() -> Self {
        Self {
            focus_is_implicit: true,
            ..Self::default()
        }
    }

    /// Whether a key arriving now has somewhere to go.
    pub(crate) fn has_keyboard_focus(&self) -> bool {
        self.focus_is_implicit || self.keyboard_focused
    }

    /// Whether a press could be turned into anything at all: a keyboard exists and a keymap has
    /// been installed on it. False means every key reads as nothing, which is a fault rather than
    /// an unmapped key.
    pub(crate) fn can_read_keys(&self) -> bool {
        self.keyboard.as_ref().is_some_and(Keyboard::has_keymap)
    }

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
        if !self.has_keyboard_focus() {
            return None;
        }
        // Repeat asks the same question separately, and a `leave` answered it too. Where focus is
        // the protocol's, a key arriving is the evidence — and without this a held key after a
        // suspend types once and then stops, which is the same bug wearing a smaller coat.
        if self.focus_is_implicit && !self.timing.is_focused() {
            self.timing.focus_gained(self.now());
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

    /// What is held down now, or nothing for a surface the keyboard is not on.
    pub(crate) fn modifiers(&self) -> Modifiers {
        self.keyboard
            .as_ref()
            .filter(|_| self.has_keyboard_focus())
            .map_or_else(Modifiers::default, Keyboard::modifiers)
    }

    /// The active layout's human name, once a keymap has arrived.
    pub(crate) fn layout_name(&self) -> Option<String> {
        self.keyboard.as_ref().and_then(Keyboard::layout_name)
    }

    /// Whether Caps Lock is engaged, so a password field can warn before a wrong attempt.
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
    fn a_lock_reads_a_key_the_compositor_never_announced_focus_for() {
        // The defect this exists for: a suspend takes the focus away, the resume does not give it
        // back until something provokes it, and every keystroke in between is dropped in silence
        // while the clock goes on ticking. A lock cannot lose focus in the first place — the
        // compositor gives input to nothing else while the session is locked.
        let mut lock = SessionInput::for_session_lock();
        assert!(lock.has_keyboard_focus(), "before any enter");
        assert!(matches!(
            lock.keyboard_key(1, ESCAPE_KEY, true),
            Some(SessionInputEvent::Key { .. })
        ));

        // And it still reads one after the leave that used to cost the password.
        lock.keyboard_enter(true, 2);
        lock.keyboard_leave();
        assert!(
            lock.has_keyboard_focus(),
            "a lock does not lose the keyboard"
        );
        assert!(matches!(
            lock.keyboard_key(3, ESCAPE_KEY, true),
            Some(SessionInputEvent::Key { .. })
        ));
    }

    #[test]
    fn an_overlay_still_waits_to_be_told_it_has_the_keyboard() {
        // The other half of the same rule. A launcher can be clicked away from, and typing into a
        // panel nobody is looking at would put the text somewhere it was never meant to go.
        let mut overlay = SessionInput::default();
        assert!(!overlay.has_keyboard_focus());
        assert!(overlay.keyboard_key(1, ESCAPE_KEY, true).is_none());

        overlay.keyboard_enter(true, 2);
        assert!(matches!(
            overlay.keyboard_key(3, ESCAPE_KEY, true),
            Some(SessionInputEvent::Key { .. })
        ));
        overlay.keyboard_leave();
        assert!(overlay.keyboard_key(4, ESCAPE_KEY, true).is_none());
    }

    #[test]
    fn a_session_with_no_keymap_cannot_read_a_key_at_all() {
        // What tells a fault apart from a key nobody bound: with no keymap every press reads as
        // nothing, which on a password field looks exactly like a screen that ignores typing.
        assert!(!SessionInput::for_session_lock().can_read_keys());
        assert!(!SessionInput::default().can_read_keys());
    }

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
