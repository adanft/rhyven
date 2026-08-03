#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    All,
    Monitor,
    Window,
    Area,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScreenshotFocus {
    Targets,
    Cursor,
    Delay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DelayAction {
    Decrement,
    Increment,
}

impl ScreenshotFocus {
    pub(crate) const fn next(self) -> Self {
        match self {
            Self::Targets => Self::Cursor,
            Self::Cursor => Self::Delay,
            Self::Delay => Self::Targets,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScreenshotModel {
    pub(crate) target: Target,
    pub(crate) include_cursor: bool,
    pub(crate) delay_seconds: u8,
    pub(crate) focus: ScreenshotFocus,
    pub(crate) hovered_target: Option<Target>,
    pub(crate) hovered_delay_action: Option<DelayAction>,
    pub(crate) dismissed: bool,
}

impl Default for ScreenshotModel {
    fn default() -> Self {
        Self {
            target: Target::All,
            include_cursor: true,
            delay_seconds: 0,
            focus: ScreenshotFocus::Targets,
            hovered_target: None,
            hovered_delay_action: None,
            dismissed: false,
        }
    }
}

impl ScreenshotModel {
    pub(crate) fn increment_delay(&mut self) -> bool {
        let next = self.delay_seconds.saturating_add(1).min(99);
        let changed = next != self.delay_seconds;
        self.delay_seconds = next;
        changed
    }

    pub(crate) fn decrement_delay(&mut self) -> bool {
        let next = self.delay_seconds.saturating_sub(1);
        let changed = next != self.delay_seconds;
        self.delay_seconds = next;
        changed
    }

    pub(crate) fn select_previous_target(&mut self) {
        self.target = match self.target {
            Target::All => Target::Area,
            Target::Monitor => Target::All,
            Target::Window => Target::Monitor,
            Target::Area => Target::Window,
        };
    }

    pub(crate) fn select_next_target(&mut self) {
        self.target = match self.target {
            Target::All => Target::Monitor,
            Target::Monitor => Target::Window,
            Target::Window => Target::Area,
            Target::Area => Target::All,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::{DelayAction, ScreenshotFocus, ScreenshotModel, Target};

    #[test]
    fn defaults_are_local_all_target_with_cursor_and_no_delay() {
        assert_eq!(
            ScreenshotModel::default(),
            ScreenshotModel {
                target: Target::All,
                include_cursor: true,
                delay_seconds: 0,
                focus: ScreenshotFocus::Targets,
                hovered_target: None,
                hovered_delay_action: None,
                dismissed: false
            }
        );
    }

    #[test]
    fn delay_stays_within_zero_to_ninety_nine_seconds() {
        let mut model = ScreenshotModel::default();
        assert!(!model.decrement_delay());
        for _ in 0..100 {
            model.increment_delay();
        }
        assert_eq!(model.delay_seconds, 99);
        assert!(!model.increment_delay());
    }

    #[test]
    fn target_selection_wraps_in_both_directions() {
        let mut model = ScreenshotModel::default();
        model.select_previous_target();
        assert_eq!(model.target, Target::Area);
        model.select_next_target();
        assert_eq!(model.target, Target::All);
    }

    #[test]
    fn hover_state_starts_clear() {
        let model = ScreenshotModel::default();
        assert_eq!(model.hovered_target, None);
        assert_eq!(model.hovered_delay_action, None);
        assert_ne!(DelayAction::Decrement, DelayAction::Increment);
    }
}
