/// Converts Wayland 24.8 continuous-axis travel into logical row steps.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AxisStepAccumulator {
    remainder: i32,
    frame_continuous: i32,
    frame_discrete: Option<i32>,
}

impl AxisStepAccumulator {
    const UNITS_PER_STEP: i32 = 15 * 256;

    pub(crate) fn accumulate(&mut self, value: i32) {
        self.frame_continuous = self.frame_continuous.saturating_add(value);
    }

    pub(crate) fn frame(&mut self) -> i32 {
        if let Some(steps) = self.frame_discrete.take() {
            self.frame_continuous = 0;
            self.remainder = 0;
            return steps;
        }
        self.remainder = self.remainder.saturating_add(self.frame_continuous);
        self.frame_continuous = 0;
        let steps = self.remainder / Self::UNITS_PER_STEP;
        self.remainder = self
            .remainder
            .saturating_sub(steps.saturating_mul(Self::UNITS_PER_STEP));
        steps
    }

    pub(crate) fn stop(&mut self) -> i32 {
        let steps = self.frame();
        let residual = self.remainder.signum();
        self.reset();
        steps.saturating_add(residual)
    }

    pub(crate) fn discrete(&mut self, steps: i32) {
        self.frame_discrete = Some(self.frame_discrete.unwrap_or(0).saturating_add(steps));
    }

    pub(crate) fn reset(&mut self) {
        self.remainder = 0;
        self.frame_continuous = 0;
        self.frame_discrete = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substep_continuous_motion_accumulates() {
        let mut axis = AxisStepAccumulator::default();
        axis.accumulate(5 * 256);
        assert_eq!(axis.frame(), 0);
        axis.accumulate(10 * 256);
        assert_eq!(axis.frame(), 1);
        assert_eq!(axis.frame(), 0);
    }

    #[test]
    fn axis_stop_flushes_one_small_gesture() {
        let mut axis = AxisStepAccumulator::default();
        axis.accumulate(-2 * 256);
        assert_eq!(axis.stop(), -1);
        assert_eq!(axis.stop(), 0);

        axis.accumulate(32 * 256);
        assert_eq!(axis.stop(), 3);
    }

    #[test]
    fn discrete_magnitude_is_preserved_and_resets_remainder() {
        let mut axis = AxisStepAccumulator::default();
        axis.accumulate(14 * 256);
        assert_eq!(axis.frame(), 0);
        axis.discrete(4);
        assert_eq!(axis.frame(), 4);
        assert_eq!(axis.stop(), 0);
    }

    #[test]
    fn discrete_precedes_and_replaces_its_coupled_continuous_event() {
        let mut axis = AxisStepAccumulator::default();
        axis.discrete(3);
        axis.accumulate(15 * 256);

        assert_eq!(axis.frame(), 3);
        assert_eq!(axis.frame(), 0);
        assert_eq!(axis.stop(), 0);
    }

    #[test]
    fn saturation_cannot_overflow() {
        let mut axis = AxisStepAccumulator::default();
        axis.accumulate(i32::MAX);
        axis.accumulate(i32::MAX);
        assert!(axis.frame() > 0);
        axis.accumulate(i32::MIN);
        axis.accumulate(i32::MIN);
        assert!(axis.frame() < 0);
    }
}
