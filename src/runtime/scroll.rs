use std::time::Duration;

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
    /// A finger's is twenty: a little more than a detent, so a swipe steps deliberately rather
    /// than racing the finger. Only a little more, because distance is not what holds a touchpad
    /// back here — the rate below is, and a threshold raised far enough to do that job alone
    /// would make a slow, careful swipe do nothing at all.
    const fn units_per_step(self) -> i32 {
        match self {
            Self::Wheel => 15 * 256,
            Self::Finger => 20 * 256,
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
    /// When a step was last taken from a stream nobody counted the detents of, and which way it
    /// went. Both are needed to hold such a stream to a rate rather than to a distance.
    last_step: Option<(Duration, i32)>,
    /// When anything last arrived, so a pause can end the gesture it belonged to.
    last_event: Option<Duration>,
}

impl AxisStepAccumulator {
    /// The shortest gap between steps taken from a stream whose detents nobody counted.
    ///
    /// A touchpad reports as fast as the finger moves — around a hundred times a second — so any
    /// distance threshold is crossed again and again inside one gesture, and a quick flick
    /// delivers a dozen steps before it can be noticed. Raising the threshold changes how many
    /// and not that it happens. A rate is what actually holds it.
    const CONTINUOUS_STEP_INTERVAL: Duration = Duration::from_millis(80);
    /// A quiet longer than this ends a gesture, so what was left over from a flick cannot bank
    /// into the next one and tip it into a step it never asked for.
    const GESTURE_GAP: Duration = Duration::from_millis(100);

    /// What the compositor says is scrolling, announced before the batch it describes.
    pub(crate) fn source(&mut self, source: AxisSource) {
        self.source = source;
    }

    pub(crate) fn accumulate(&mut self, value: i32) {
        self.frame_continuous = self.frame_continuous.saturating_add(value);
    }

    pub(crate) fn frame(&mut self, now: Duration) -> i32 {
        // A count the compositor made is honoured as it stands: every detent steps, and spinning
        // a wheel faster stays proportional, because a wheel that answered a fast spin the same
        // as a slow one is broken in the other direction.
        if let Some(steps) = self.frame_discrete.take() {
            self.frame_continuous = 0;
            self.remainder = 0;
            self.last_event = Some(now);
            return steps;
        }

        // Nobody counted these. What follows holds them to a rate.
        let travel = std::mem::take(&mut self.frame_continuous);
        if travel == 0 {
            return 0;
        }
        // A pause ends the gesture that produced the leftover, and so does turning round: in both
        // cases what is left belongs to a movement that is over, and banking it starts the next
        // one part-way to a step it never asked for.
        let paused = self
            .last_event
            .is_none_or(|last| now.saturating_sub(last) > Self::GESTURE_GAP);
        if paused || (self.remainder != 0 && self.remainder.signum() != travel.signum()) {
            self.remainder = 0;
        }
        self.last_event = Some(now);

        self.remainder = self.remainder.saturating_add(travel);
        let per_step = self.source.units_per_step();
        let whole = self.remainder / per_step;
        if whole == 0 {
            return 0;
        }
        let sign = whole.signum();
        // One at a time, however far the finger went: the distance says a step is owed and the
        // rate says how often one may be taken.
        let turning = self.last_step.is_none_or(|(_, last)| last != sign);
        let too_soon = self
            .last_step
            .is_some_and(|(at, _)| now.saturating_sub(at) < Self::CONTINUOUS_STEP_INTERVAL);
        if !turning && too_soon {
            // Dropped rather than banked, or a held-back step fires late and lands after the
            // finger has already stopped.
            self.remainder = 0;
            return 0;
        }
        self.remainder = self.remainder.saturating_sub(sign.saturating_mul(per_step));
        self.last_step = Some((now, sign));
        sign
    }

    /// The end of a gesture: whatever it had left to say, and then a clean slate.
    ///
    /// No bonus for what is left over. This used to add the sign of the remainder whatever the
    /// remainder was, so a hair of travel and most of a step were both worth one — and it only
    /// ever ran on a touchpad, because `axis_stop` arrives for a finger and never for a wheel.
    /// With the rate above doing the holding back, the threshold is small enough that a real
    /// flick has already asked for its step by the time the fingers lift.
    pub(crate) fn stop(&mut self, now: Duration) -> i32 {
        let steps = self.frame(now);
        // The source outlives the gesture — the next batch announces its own, and until it does
        // this is still the device that was scrolling — and so does the moment of the last step,
        // which is what the rate is measured from.
        let source = self.source;
        let last_step = self.last_step;
        self.reset();
        self.source = source;
        self.last_step = last_step;
        steps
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

    /// A flick asks for what a flick asks for, however fast the finger was going.
    ///
    /// This is the part a bigger threshold cannot do. A touchpad reports as fast as the finger
    /// moves — around a hundred times a second, whatever the distance — so any threshold at all
    /// is crossed again and again inside one gesture, and a quick flick delivers a dozen steps in
    /// the time it takes to notice one. Raising the threshold only changes how many.
    ///
    /// So a stream nobody counted the detents of is held to a rate: one step, then nothing until
    /// the interval has passed, and the surplus dropped rather than banked — a held-back step
    /// would otherwise fire late and land after the finger had stopped.
    #[test]
    fn a_fast_flick_is_held_to_a_rate_rather_than_a_distance() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // Three hundred pixels of finger, delivered the way a touchpad delivers them: thirty
        // reports across three hundred milliseconds.
        let mut steps = 0;
        for tick in 0..30 {
            axis.accumulate(10 * 256);
            steps += axis.frame(Duration::from_millis(tick * 10));
        }
        assert!(
            (1..=5).contains(&steps),
            "a three-hundred-millisecond flick asked for {steps} steps"
        );

        // A wheel is held to nothing. Its detents were counted for it, and a wheel that answered
        // a fast spin the same as a slow one is broken in the other direction.
        let mut wheel = AxisStepAccumulator::default();
        wheel.source(AxisSource::Wheel);
        let mut notches = 0;
        for tick in 0..10 {
            wheel.discrete(1);
            wheel.accumulate(15 * 256);
            notches += wheel.frame(Duration::from_millis(tick));
        }
        assert_eq!(notches, 10, "ten notches in ten milliseconds are ten steps");
    }

    /// A stream with no counted detents gives one step at a time, whatever arrived at once.
    #[test]
    fn an_uncounted_stream_steps_once_however_far_the_finger_went() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // Ten steps' worth of travel in a single report is still one step.
        axis.accumulate(200 * 256);
        assert_eq!(axis.frame(Duration::from_millis(0)), 1);

        // And the next is not owed until the interval has passed.
        axis.accumulate(200 * 256);
        assert_eq!(axis.frame(Duration::from_millis(10)), 0);
        axis.accumulate(200 * 256);
        assert_eq!(axis.frame(Duration::from_millis(200)), 1);
    }

    /// What is left over belongs to the gesture that produced it — a pause ends one, and so does
    /// turning round.
    ///
    /// Bank it into the next gesture and a flick begins already part-way to a step it never asked
    /// for, which is felt as a scroll that overshoots by one in whichever direction was used last.
    #[test]
    fn what_is_left_over_belongs_to_the_gesture_that_produced_it() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // Most of a step, and then a long quiet.
        axis.accumulate(19 * 256);
        assert_eq!(axis.frame(Duration::from_millis(0)), 0);

        // The next gesture starts from nothing rather than from nearly-a-step.
        axis.accumulate(2 * 256);
        assert_eq!(axis.frame(Duration::from_millis(500)), 0);

        // A leftover in one direction, parked by a pause.
        axis.accumulate(19 * 256);
        assert_eq!(axis.frame(Duration::from_millis(1000)), 0);

        // Turning round does not have to undo it first: a step back is a step back. Left to
        // fight the leftover, twenty-one units the other way would net out to nothing.
        axis.accumulate(-21 * 256);
        assert_eq!(axis.frame(Duration::from_millis(1010)), -1);
    }

    /// Lifting the fingers ends the gesture and awards nothing for what was left.
    #[test]
    fn ending_a_gesture_awards_nothing_for_what_is_left() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // A twitch. It used to be worth a whole step, because the sign of the remainder was
        // added whatever the remainder was.
        axis.accumulate(2 * 256);
        assert_eq!(axis.stop(Duration::from_millis(0)), 0);
        assert_eq!(axis.stop(Duration::from_millis(1)), 0);

        // A real flick has already asked for its step before the fingers lift.
        axis.accumulate(40 * 256);
        assert_eq!(axis.stop(Duration::from_millis(500)), 1);
    }

    #[test]
    fn discrete_magnitude_is_preserved_and_resets_remainder() {
        let mut axis = AxisStepAccumulator::default();
        axis.accumulate(14 * 256);
        assert_eq!(axis.frame(Duration::ZERO), 0);
        axis.discrete(4);
        assert_eq!(axis.frame(Duration::ZERO), 4);
        assert_eq!(axis.stop(Duration::ZERO), 0);
    }

    #[test]
    fn discrete_precedes_and_replaces_its_coupled_continuous_event() {
        let mut axis = AxisStepAccumulator::default();
        axis.discrete(3);
        axis.accumulate(15 * 256);

        assert_eq!(axis.frame(Duration::ZERO), 3);
        assert_eq!(axis.frame(Duration::ZERO), 0);
        assert_eq!(axis.stop(Duration::ZERO), 0);
    }

    #[test]
    fn saturation_cannot_overflow() {
        let mut axis = AxisStepAccumulator::default();
        axis.accumulate(i32::MAX);
        axis.accumulate(i32::MAX);
        assert!(axis.frame(Duration::ZERO) > 0);
        axis.accumulate(i32::MIN);
        axis.accumulate(i32::MIN);
        assert!(axis.frame(Duration::ZERO) < 0);
    }
}
