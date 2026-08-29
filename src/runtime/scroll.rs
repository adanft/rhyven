/// What is doing the scrolling, as the compositor announces it before each batch.
///
/// It has to be known, because the two kinds do not report in the same unit and reading them as
/// if they did is how a touchpad ran away. A wheel reports detents — fifteen per click, by
/// convention older than any of this. A finger reports how far it travelled, in pixels. The
/// number is the same shape and means two different things.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AxisSource {
    /// A wheel, which also sends a count of its detents. Assumed when nothing was announced: a
    /// compositor too old to say is a compositor from before touchpads scrolled this way.
    #[default]
    Wheel,
    /// A finger on a touchpad, or anything else that reports travel rather than detents.
    Finger,
}

impl AxisSource {
    /// The `wl_pointer.axis_source` values, which this shell reads rather than discards.
    ///
    /// Nought is a wheel and three is a wheel tilted sideways; one is a finger and two is
    /// something continuous that is not a finger — a trackpoint, a touchscreen drag. The two
    /// halves differ in what their numbers mean, and that is the only distinction worth keeping.
    pub(crate) const fn from_wayland(source: u32) -> Self {
        match source {
            1 | 2 => Self::Finger,
            _ => Self::Wheel,
        }
    }

    /// How much travel this device has to report before it has asked for one step.
    ///
    /// A wheel's detent is fifteen, which is what a wheel sends per click and therefore what one
    /// click has always meant here.
    ///
    /// A finger's is sixty pixels, and the number is chosen so that the same effort means the
    /// same thing on both: a comfortable two-finger swipe is a couple of hundred pixels, and it
    /// should ask for what a few turns of a wheel ask for. Read as detents it asked for a dozen,
    /// which on a list is a page nobody wanted and on a volume is a fright.
    const fn units_per_step(self) -> i32 {
        match self {
            Self::Wheel => 15 * 256,
            Self::Finger => 60 * 256,
        }
    }
}

/// Converts Wayland 24.8 continuous-axis travel into logical row steps.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AxisStepAccumulator {
    remainder: i32,
    frame_continuous: i32,
    frame_discrete: Option<i32>,
    source: AxisSource,
}

impl AxisStepAccumulator {
    /// What the compositor says is scrolling, announced before the batch it describes.
    pub(crate) fn source(&mut self, source: AxisSource) {
        self.source = source;
    }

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
        let per_step = self.source.units_per_step();
        let steps = self.remainder / per_step;
        self.remainder = self
            .remainder
            .saturating_sub(steps.saturating_mul(per_step));
        steps
    }

    /// The whole steps a finished gesture asked for, with what is left rounded to the nearest.
    ///
    /// Rounded, not rewarded. This used to add the sign of whatever remained, which made a hair
    /// of travel and most of a step both worth exactly one — and it only ever ran on a touchpad,
    /// because `axis_stop` arrives for a finger and never for a wheel. So the one device that
    /// took this path was the one device nobody had watched take it.
    pub(crate) fn stop(&mut self) -> i32 {
        let steps = self.frame();
        let per_step = self.source.units_per_step();
        let residual = match self.remainder.saturating_mul(2).abs() >= per_step {
            true => self.remainder.signum(),
            false => 0,
        };
        // The source outlives the gesture: the next batch announces its own, and until it does
        // this is still the device that was scrolling.
        let source = self.source;
        self.reset();
        self.source = source;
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

    /// A two-finger swipe means what the same effort on a wheel means.
    ///
    /// The two devices report travel in different units and this used to read them as the same
    /// one. A wheel sends fifteen per detent and a finger sends pixels, so a swipe of a couple of
    /// hundred pixels — an ordinary gesture — was read as a dozen detents and threw a volume
    /// across the room. A wheel never took that path at all, because it also sends a discrete
    /// count and the discrete count wins, so the fault was invisible on a desktop.
    #[test]
    fn a_finger_and_a_wheel_mean_the_same_thing_by_the_same_effort() {
        // A comfortable swipe: two hundred and forty logical pixels of finger.
        let mut finger = AxisStepAccumulator::default();
        finger.source(AxisSource::Finger);
        for _ in 0..24 {
            finger.accumulate(10 * 256);
        }
        let swipe = finger.frame();

        // The same intent on a wheel: a handful of detents, not a dozen.
        assert!(
            (3..=6).contains(&swipe),
            "a two-hundred-and-forty pixel swipe asked for {swipe} steps"
        );

        // And a wheel is untouched: one detent is one step, whichever path it takes.
        let mut wheel = AxisStepAccumulator::default();
        wheel.source(AxisSource::Wheel);
        wheel.accumulate(15 * 256);
        assert_eq!(wheel.frame(), 1);
    }

    /// Ending a gesture rounds what is left; it does not award a step for it.
    ///
    /// `axis_stop` arrives for a finger and never for a wheel, so this ran on every touchpad
    /// gesture and on no wheel one. Adding the sign of the remainder meant a hair of travel and
    /// most of a step were worth exactly the same — one — which is a control that answers the
    /// same to two very different questions.
    #[test]
    fn ending_a_gesture_rounds_the_remainder_rather_than_rewarding_it() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // A hair of travel is not a step.
        axis.accumulate(2 * 256);
        assert_eq!(axis.stop(), 0);

        // Most of one is.
        axis.accumulate(40 * 256);
        assert_eq!(axis.stop(), 1);

        // And it is symmetric, which "add the sign of what is left" also was — but only that.
        axis.accumulate(-2 * 256);
        assert_eq!(axis.stop(), 0);
        axis.accumulate(-40 * 256);
        assert_eq!(axis.stop(), -1);
    }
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
    fn axis_stop_settles_a_gesture_at_the_step_it_came_nearest() {
        // A wheel's own measure, because a wheel is what this defaults to.
        let mut axis = AxisStepAccumulator::default();

        // A twitch is not a gesture. It used to be worth a whole step, because the sign of the
        // remainder was added whatever the remainder was.
        axis.accumulate(-2 * 256);
        assert_eq!(axis.stop(), 0);
        assert_eq!(axis.stop(), 0);

        // Two detents and most of a third — thirty-eight against fifteen apiece — settles at
        // three, because what is left is over half a step.
        axis.accumulate(38 * 256);
        assert_eq!(axis.stop(), 3);

        // Two and a hair settles at two, and that is the difference the old rule could not tell:
        // it answered three to both.
        axis.accumulate(31 * 256);
        assert_eq!(axis.stop(), 2);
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
