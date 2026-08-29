use std::time::Duration;

/// Whether to narrate what arrives on the scroll axis and what this makes of it.
///
/// Off unless `WAYFACE_SCROLL_DIAGNOSTICS` is set to something, because a line per report is a
/// line a hundred times a second while a finger is moving. On, it is the only way to tell the
/// three things that look identical from a chair: reports that never arrive, reports that arrive
/// and never reach a step, and steps that reach nothing willing to act on them.
pub(crate) fn narrating() -> bool {
    static NARRATING: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NARRATING.get_or_init(|| std::env::var_os("WAYFACE_SCROLL_DIAGNOSTICS").is_some())
}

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
    /// Whether the gesture is over and the next arrival begins a new one. Noticed rather than
    /// acted on: a finger that pauses ends a gesture, and a gesture ending is not a scroll.
    ended: bool,
}

impl AxisStepAccumulator {
    /// The shortest gap between steps taken from a stream whose detents nobody counted.
    ///
    /// A touchpad reports as fast as the finger moves — around a hundred times a second — so any
    /// distance threshold is crossed again and again inside one gesture, and a quick flick
    /// delivers a dozen steps before it can be noticed. Raising the threshold changes how many
    /// and not that it happens. A rate is what actually holds it.
    const CONTINUOUS_STEP_INTERVAL: Duration = Duration::from_millis(80);
    /// A quiet longer than this ends a gesture — a safety net, and nothing more.
    ///
    /// The real signal is `axis_stop`, which the compositor sends when a continuous source stops:
    /// that is a fact, and this is a guess. It was a tenth of a second, which is shorter than the
    /// gap between reports from a finger moving slowly — libinput only speaks when enough travel
    /// has gathered, so a careful drag arrives further apart than a quick one. Every report was
    /// then read as a gesture of its own, the travel was thrown away before it could reach a
    /// step, and scrolling slowly did nothing whatever. Scrolling fast worked, which is exactly
    /// how it was reported.
    ///
    /// A second is past any pause inside one movement and well short of two deliberate ones.
    const GESTURE_GAP: Duration = Duration::from_secs(1);

    /// What the compositor says is scrolling, announced before the batch it describes.
    pub(crate) fn source(&mut self, source: AxisSource) {
        if narrating() && source != self.source {
            eprintln!("scroll: source is now {source:?}");
        }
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
        if narrating() {
            eprintln!(
                "scroll: frame travel={travel} remainder={} source={:?} at={}ms",
                self.remainder,
                self.source,
                now.as_millis()
            );
        }
        if travel == 0 {
            return 0;
        }
        // A pause ends the gesture that produced the leftover, and so does turning round: in both
        // cases what is left belongs to a movement that is over, and banking it starts the next
        // one part-way to a step it never asked for.
        let paused = self
            .last_event
            .is_none_or(|last| now.saturating_sub(last) > Self::GESTURE_GAP);
        let reversed = self.remainder != 0 && self.remainder.signum() != travel.signum();
        let ended = std::mem::take(&mut self.ended);
        if ended || paused || reversed {
            if narrating() {
                eprintln!(
                    "scroll:   starting over (ended={ended} paused={paused} reversed={reversed}, \
                     last was {:?})",
                    self.last_event
                );
            }
            self.remainder = 0;
        }
        self.last_event = Some(now);

        self.remainder = self.remainder.saturating_add(travel);
        let per_step = self.source.units_per_step();
        let whole = self.remainder / per_step;
        if narrating() {
            eprintln!(
                "scroll:   gathered {} of {per_step} needed, so {whole} whole",
                self.remainder
            );
        }
        if whole == 0 {
            if narrating() {
                eprintln!("scroll:   keeping {} for the next report", self.remainder);
            }
            return 0;
        }
        let sign = whole.signum();
        // One at a time, however far the finger went: the distance says a step is owed and the
        // rate says how often one may be taken.
        let turning = self.last_step.is_none_or(|(_, last)| last != sign);
        let too_soon = self
            .last_step
            .is_some_and(|(at, _)| now.saturating_sub(at) < Self::CONTINUOUS_STEP_INTERVAL);
        if narrating() {
            eprintln!("scroll:   turning={turning} too_soon={too_soon}");
        }
        if !turning && too_soon {
            // Dropped rather than banked, or a held-back step fires late and lands after the
            // finger has already stopped.
            self.remainder = 0;
            return 0;
        }
        self.remainder = self.remainder.saturating_sub(sign.saturating_mul(per_step));
        self.last_step = Some((now, sign));
        if narrating() {
            eprintln!("scroll: step {sign}");
        }
        sign
    }

    /// Notes that a gesture ended. It does not act, and it does not throw anything away.
    ///
    /// This used to take a step and clear the accumulator, and that was the whole of why a slow
    /// swipe did nothing. `axis_stop` arrives for a finger whenever the travel pauses — not only
    /// when the fingers lift — so a careful drag is punctuated by them, and each one discarded
    /// the travel gathered since the last. Only a fast flick, arriving as one unbroken burst,
    /// ever reached a step. The report was exact: it works if you scroll very fast.
    ///
    /// So the end of a gesture is recorded and acted on by whatever arrives next, which is what
    /// Noctalia does — its handler increments a serial and returns. What the next arrival does
    /// with it is start clean, which is all this was ever for.
    pub(crate) fn end_gesture(&mut self) {
        if narrating() {
            eprintln!("scroll: the gesture ended");
        }
        self.ended = true;
        self.frame_continuous = 0;
        self.frame_discrete = None;
    }

    pub(crate) fn discrete(&mut self, steps: i32) {
        self.frame_discrete = Some(self.frame_discrete.unwrap_or(0).saturating_add(steps));
    }

    pub(crate) fn reset(&mut self) {
        // Narrated because it is the last thing that can explain gathered travel vanishing
        // between one report and the next, and the four places that call it are all supposed to
        // be about the pointer leaving or a surface going away — none of them about scrolling.
        if narrating() && self.remainder != 0 {
            eprintln!(
                "scroll:   RESET threw away {} of gathered travel",
                self.remainder
            );
        }
        self.remainder = 0;
        self.frame_continuous = 0;
        self.frame_discrete = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slow, deliberate swipe gets there. It is not a race.
    ///
    /// libinput sends `axis_stop` for a finger whenever the travel pauses — not only when the
    /// fingers lift — so a careful two-finger drag is punctuated by them. Ending the gesture used
    /// to throw the accumulated travel away, which meant a slow swipe never got near a step: it
    /// was reset every time the finger hesitated. Only a fast flick, which arrives as one
    /// unbroken burst, ever crossed the threshold.
    ///
    /// Reported exactly that way: scrolling does nothing unless it is done very fast.
    ///
    /// Noctalia's `axis_stop` increments a serial and does nothing else. The end of a gesture is
    /// a fact to be noticed by the next thing that arrives, not an event that acts on its own.
    #[test]
    fn a_slow_swipe_arrives_even_when_the_reports_are_far_apart() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // Twenty-four pixels of finger, reported one pixel at a time and an eighth of a second
        // apart — a careful drag, where libinput only speaks once enough travel has gathered.
        let mut steps = 0;
        for report in 0..24 {
            axis.accumulate(256);
            steps += axis.frame(Duration::from_millis(report * 120));
        }
        assert!(
            steps >= 1,
            "a slow twenty-four pixel swipe asked for {steps} steps"
        );

        // And two swipes a long way apart are still two swipes: the second does not begin
        // part-way to a step because the first left something behind.
        let mut apart = AxisStepAccumulator::default();
        apart.source(AxisSource::Finger);
        apart.accumulate(19 * 256);
        assert_eq!(apart.frame(Duration::from_millis(0)), 0);
        apart.accumulate(256);
        assert_eq!(apart.frame(Duration::from_secs(30)), 0);
    }

    /// Travel too small for a step is kept, and the next report adds to it.
    ///
    /// The whole of what this type is for. Without it a finger moving gently asks for nothing
    /// however long it moves, because no single report of a slow drag is a step on its own —
    /// which is exactly what was reported: it works only if you scroll very fast.
    #[test]
    fn travel_too_small_for_a_step_is_kept_for_the_next_report() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // Five pixels at a time, against a step of twenty. Four of them are a step; none of them
        // is one alone.
        for report in 0..3 {
            axis.accumulate(5 * 256);
            assert_eq!(
                axis.frame(Duration::from_millis(report * 7)),
                0,
                "report {report} asked for a step on its own"
            );
        }
        axis.accumulate(5 * 256);
        assert_eq!(
            axis.frame(Duration::from_millis(21)),
            1,
            "twenty pixels of finger, gathered five at a time, asked for nothing"
        );
    }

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

    /// What is left over belongs to the gesture that produced it.
    ///
    /// Bank it into the next one and a swipe begins already part-way to a step it never asked
    /// for, felt as an overshoot of one in whichever direction was used last. The compositor says
    /// when a gesture ended — that is what `axis_stop` is — and turning round says it too.
    #[test]
    fn what_is_left_over_belongs_to_the_gesture_that_produced_it() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // Most of a step, and then the fingers lift.
        axis.accumulate(19 * 256);
        assert_eq!(axis.frame(Duration::from_millis(0)), 0);
        axis.end_gesture();

        // The next swipe starts from nothing rather than from nearly-a-step.
        axis.accumulate(2 * 256);
        assert_eq!(axis.frame(Duration::from_millis(10)), 0);

        // A leftover in one direction, and then a turn. Left to fight it, twenty-one units the
        // other way would net out to nothing; a step back is a step back.
        axis.end_gesture();
        axis.accumulate(19 * 256);
        assert_eq!(axis.frame(Duration::from_millis(20)), 0);
        axis.accumulate(-21 * 256);
        assert_eq!(axis.frame(Duration::from_millis(30)), -1);
    }

    /// Ending a gesture is a note about the past, not a scroll of its own.
    #[test]
    fn ending_a_gesture_is_not_itself_a_scroll() {
        let mut axis = AxisStepAccumulator::default();
        axis.source(AxisSource::Finger);

        // A twitch, then the fingers lift. It used to be worth a whole step: the end of a gesture
        // both took one and cleared what was gathered, which is the wrong half of each.
        axis.accumulate(2 * 256);
        axis.end_gesture();
        assert_eq!(axis.frame(Duration::from_millis(0)), 0);

        // And what the twitch gathered does not survive into the next gesture.
        axis.accumulate(19 * 256);
        assert_eq!(axis.frame(Duration::from_millis(10)), 0);
    }

    #[test]
    fn discrete_magnitude_is_preserved_and_resets_remainder() {
        let mut axis = AxisStepAccumulator::default();
        axis.accumulate(14 * 256);
        assert_eq!(axis.frame(Duration::ZERO), 0);
        axis.discrete(4);
        assert_eq!(axis.frame(Duration::ZERO), 4);
        axis.end_gesture();
        assert_eq!(axis.frame(Duration::ZERO), 0);
    }

    #[test]
    fn discrete_precedes_and_replaces_its_coupled_continuous_event() {
        let mut axis = AxisStepAccumulator::default();
        axis.discrete(3);
        axis.accumulate(15 * 256);

        assert_eq!(axis.frame(Duration::ZERO), 3);
        assert_eq!(axis.frame(Duration::ZERO), 0);
        axis.end_gesture();
        assert_eq!(axis.frame(Duration::ZERO), 0);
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
