#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    All,
    Monitor,
    Window,
    Area,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScreenshotModel {
    pub(crate) target: Target,
    pub(crate) include_cursor: bool,
    pub(crate) delay_seconds: u8,
    pub(crate) dismissed: bool,
}

impl Default for ScreenshotModel {
    fn default() -> Self {
        Self {
            target: Target::All,
            include_cursor: true,
            delay_seconds: 0,
            dismissed: false,
        }
    }
}

impl ScreenshotModel {
    pub(crate) fn increment_delay(&mut self) -> bool {
        let next = self.delay_seconds.saturating_add(1).min(10);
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
}

#[cfg(test)]
mod tests {
    use super::{ScreenshotModel, Target};

    #[test]
    fn defaults_are_local_all_target_with_cursor_and_no_delay() {
        assert_eq!(
            ScreenshotModel::default(),
            ScreenshotModel {
                target: Target::All,
                include_cursor: true,
                delay_seconds: 0,
                dismissed: false
            }
        );
    }

    #[test]
    fn delay_stays_within_zero_to_ten_seconds() {
        let mut model = ScreenshotModel::default();
        assert!(!model.decrement_delay());
        for _ in 0..11 {
            model.increment_delay();
        }
        assert_eq!(model.delay_seconds, 10);
        assert!(!model.increment_delay());
    }
}
