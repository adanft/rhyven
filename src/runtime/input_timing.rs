//! Pure scheduling policy for keyboard repeat and caret blinking.

use crate::platform::xkb::{KeyAction, KeyInput, KeyRepeat};
use std::time::Duration;

const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
struct ActiveRepeat {
    key: u32,
    input: KeyInput,
    interval: Duration,
    deadline: Duration,
}

/// Single-threaded input timing policy driven by a monotonic Linux timerfd.
#[derive(Debug, Default)]
pub(crate) struct InputTiming {
    repeat: Option<ActiveRepeat>,
    focused: bool,
    caret_visible: bool,
    blink_deadline: Option<Duration>,
}

#[derive(Debug, Default)]
pub(crate) struct TimerEffects {
    pub repeat: Option<KeyInput>,
    pub caret_visibility_changed: bool,
}

impl InputTiming {
    pub fn focus_gained(&mut self, now: Duration) -> bool {
        let was_visible = self.caret_is_visible();
        self.focused = true;
        self.reset_blink(now);
        !was_visible && self.caret_is_visible()
    }

    /// Whether repeat and the caret currently believe there is somewhere for a key to go.
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn focus_lost(&mut self) -> bool {
        let was_visible = self.caret_is_visible();
        self.focused = false;
        self.blink_deadline = None;
        self.repeat = None;
        was_visible
    }

    pub fn reset_after_editor_input(&mut self, now: Duration) -> bool {
        let was_visible = self.caret_is_visible();
        self.reset_blink(now);
        !was_visible && self.caret_is_visible()
    }

    pub fn start_repeat(
        &mut self,
        key: u32,
        input: &KeyInput,
        policy: Option<KeyRepeat>,
        now: Duration,
    ) {
        self.repeat = policy
            .filter(|_| self.focused && is_repeatable(input))
            .map(|policy| {
                let interval = Duration::from_nanos(
                    1_000_000_000_u64.div_ceil(u64::from(policy.rate_per_second)),
                );
                ActiveRepeat {
                    key,
                    input: input.clone(),
                    interval,
                    deadline: now
                        .saturating_add(Duration::from_millis(u64::from(policy.delay_millis))),
                }
            });
    }

    pub fn stop_repeat_for(&mut self, key: u32) {
        if self.repeat.as_ref().is_some_and(|repeat| repeat.key == key) {
            self.repeat = None;
        }
    }

    pub fn stop_repeat(&mut self) {
        self.repeat = None;
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        [
            self.repeat.as_ref().map(|repeat| repeat.deadline),
            self.blink_deadline,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn caret_is_visible(&self) -> bool {
        self.focused && self.caret_visible
    }

    pub fn on_timer(&mut self, now: Duration) -> TimerEffects {
        let mut effects = TimerEffects::default();
        if let Some(repeat) = self.repeat.as_mut().filter(|repeat| repeat.deadline <= now) {
            effects.repeat = Some(repeat.input.clone());
            repeat.deadline = now.saturating_add(repeat.interval);
            effects.caret_visibility_changed = self.reset_after_editor_input(now);
            return effects;
        }
        if self.blink_deadline.is_some_and(|deadline| deadline <= now) {
            let was_visible = self.caret_is_visible();
            self.caret_visible = !self.caret_visible;
            self.blink_deadline = self
                .focused
                .then_some(now.saturating_add(CARET_BLINK_INTERVAL));
            effects.caret_visibility_changed = was_visible != self.caret_is_visible();
        }
        effects
    }

    fn reset_blink(&mut self, now: Duration) {
        self.caret_visible = true;
        self.blink_deadline = self
            .focused
            .then_some(now.saturating_add(CARET_BLINK_INTERVAL));
    }
}

fn is_repeatable(input: &KeyInput) -> bool {
    !matches!(
        input,
        KeyInput::Action(KeyAction::Dismiss) | KeyInput::ComposedText(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repeat() -> KeyRepeat {
        KeyRepeat {
            rate_per_second: 25,
            delay_millis: 600,
        }
    }

    #[test]
    fn repeat_waits_for_delay_then_uses_the_advertised_rate() {
        let mut timing = InputTiming::default();
        timing.focus_gained(Duration::ZERO);
        timing.start_repeat(
            30,
            &KeyInput::Text("a".into()),
            Some(repeat()),
            Duration::ZERO,
        );
        assert_eq!(timing.next_deadline(), Some(Duration::from_millis(500)));
        assert_eq!(timing.on_timer(Duration::from_millis(500)).repeat, None);
        assert_eq!(
            timing.on_timer(Duration::from_millis(600)).repeat,
            Some(KeyInput::Text("a".into()))
        );
        assert_eq!(timing.next_deadline(), Some(Duration::from_millis(640)));
    }

    #[test]
    fn repeat_stops_on_matching_release_or_focus_loss() {
        let mut timing = InputTiming::default();
        timing.focus_gained(Duration::ZERO);
        timing.start_repeat(
            30,
            &KeyInput::Text("a".into()),
            Some(repeat()),
            Duration::ZERO,
        );
        timing.stop_repeat_for(31);
        assert!(timing.next_deadline().is_some());
        timing.stop_repeat_for(30);
        assert_eq!(timing.next_deadline(), Some(Duration::from_millis(500)));
        assert!(timing.focus_lost());
        assert_eq!(timing.next_deadline(), None);
    }

    #[test]
    fn blink_toggles_and_editor_input_makes_the_caret_visible_again() {
        let mut timing = InputTiming::default();
        assert!(timing.focus_gained(Duration::ZERO));
        let effect = timing.on_timer(Duration::from_millis(500));
        assert!(effect.caret_visibility_changed);
        assert!(!timing.caret_is_visible());
        assert!(timing.reset_after_editor_input(Duration::from_millis(600)));
        assert!(timing.caret_is_visible());
    }

    #[test]
    fn dismiss_is_not_repeatable() {
        let mut timing = InputTiming::default();
        timing.focus_gained(Duration::ZERO);
        timing.start_repeat(
            1,
            &KeyInput::Action(KeyAction::Dismiss),
            Some(repeat()),
            Duration::ZERO,
        );
        assert_eq!(timing.next_deadline(), Some(Duration::from_millis(500)));
    }
}
