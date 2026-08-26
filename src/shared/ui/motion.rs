//! Bounded interpolation, for the few things in this shell that move.
//!
//! Deliberately not a scene graph. Nothing here owns a clock, schedules a frame, or knows what is
//! being animated: a movement is a start time and a length, and the value between two known
//! endpoints is a function of the two plus whatever `now` the caller already has. That is what
//! keeps every animation in this shell testable without a sleep and cancellable by dropping one
//! value — and what stops a general animation system from growing where four small ones will do.

use std::time::Duration;

/// A movement the user asked for and is waiting on the result of.
///
/// Short enough that it never delays the answer, long enough that the eye follows it rather than
/// finding the new state already there. The reference uses the same number.
pub(crate) const SHORT: Duration = Duration::from_millis(120);

/// Something arriving under its own steam, where the length is what makes it read as having
/// come from somewhere rather than as having always been there.
pub(crate) const NORMAL: Duration = Duration::from_millis(220);
/// How many spokes the mark that turns is drawn from.
///
/// The indicator is a ring of that many discrete spokes, so one turn has exactly that many
/// positions in which the mark stands as it was drawn. Turning it by any smaller angle leaves
/// every spoke caught between two of its own places, which the eye reads as the ring vibrating
/// rather than as anything travelling — so a turn is taken in this many steps, each one landing
/// a spoke where its neighbour was.
pub(crate) const SPIN_SPOKES: u32 = 8;

/// One step of a turn by something that is still working, and how often it is redrawn.
///
/// The two are the same number because between two steps the mark stands exactly where it
/// already stood, and every frame of it is a whole surface repainted: a repaint that lands the
/// ring back where it was is a frame spent on nothing. Something that only says "working" does
/// not earn sixty of those a second, and at eight spokes it does not earn thirty either.
///
/// Two hundred milliseconds is slow enough that a step reads as one deliberate move and quick
/// enough that the next is already on its way — about the pace of a movement settling
/// (`NORMAL`), which is the slowest a run of positions still reads as one thing travelling
/// rather than as a stall. Eight of them make the whole turn one and six tenths of a second.
pub(crate) const SPIN_STEP: Duration = Duration::from_millis(200);

/// The longest a loop may sleep while something is actually moving.
///
/// Frames come from the compositor's own callbacks, which arrive at the rate the output really
/// refreshes and stop when nobody can see the surface. This is the floor under that, not a
/// replacement for it: a callback that arrives late, is coalesced, or never comes at all —
/// which is what an occluded surface gets — must not be able to hold a movement still.
///
/// Waking is not drawing. A surface still renders only when it is dirty and its last frame has
/// been acknowledged, so on a healthy output this costs a poll that returns nothing.
pub(crate) const FRAME: Duration = Duration::from_millis(16);

/// One movement, measured against a clock its owner supplies.
///
/// Small on purpose. Each animation in this shell keeps its own endpoints and decides what a
/// progress of one half means for the thing it is moving; all this holds is when the movement
/// started and how long it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Motion {
    started: Duration,
    duration: Duration,
}

impl Motion {
    /// Begins a movement now.
    pub(crate) const fn starting(now: Duration, duration: Duration) -> Self {
        Self {
            started: now,
            duration,
        }
    }

    /// How far through, eased.
    ///
    /// One at the end and one for a zero-length movement, which is what makes "not animating" and
    /// "finished animating" the same case everywhere downstream. A `now` before the start reads as
    /// zero rather than as a negative: the caller's clock is monotonic, but a movement started on
    /// one reading and sampled against an older one must not run backwards.
    pub(crate) fn at(self, now: Duration) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        let elapsed = now.saturating_sub(self.started).as_secs_f32();
        ease_out_cubic((elapsed / self.duration.as_secs_f32()).clamp(0.0, 1.0))
    }

    /// The value between two endpoints at `now`.
    pub(crate) fn between(self, from: f32, to: f32, now: Duration) -> f32 {
        from + (to - from) * self.at(now)
    }

    /// How long until it is over, or nothing when it already is.
    ///
    /// What a caller bounds its next wait by: a movement nobody wakes up for is a movement that
    /// finishes on whatever unrelated event happens next.
    pub(crate) fn remaining(self, now: Duration) -> Option<Duration> {
        let left = self
            .started
            .saturating_add(self.duration)
            .saturating_sub(now);
        (!left.is_zero()).then_some(left)
    }
}

/// Decelerating: immediate on the way out, soft on the landing.
///
/// A movement the person asked for has to answer at once and still settle. Linear has no
/// acceleration at either end — it leaves at full speed and stops dead — which reads as
/// mechanical at a perfect frame rate and sends anyone looking for the fault in the renderer.
fn ease_out_cubic(t: f32) -> f32 {
    let remaining = 1.0 - t;
    1.0 - remaining * remaining * remaining
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Duration = Duration::from_secs(10);

    #[test]
    fn a_movement_runs_from_one_end_to_the_other_and_stops() {
        let motion = Motion::starting(START, SHORT);

        assert_eq!(motion.at(START), 0.0);
        assert_eq!(motion.at(START + SHORT), 1.0);
        // And stays there. A clock that keeps running is not a movement that keeps going.
        assert_eq!(motion.at(START + SHORT * 4), 1.0);

        assert_eq!(motion.between(4.0, 20.0, START), 4.0);
        assert_eq!(motion.between(4.0, 20.0, START + SHORT), 20.0);
        // And backwards is the same movement with its ends swapped, never a special case.
        assert_eq!(motion.between(20.0, 4.0, START + SHORT), 4.0);
    }

    #[test]
    fn a_sample_from_before_it_started_reads_as_the_beginning() {
        // The clock is monotonic, but a movement started on one reading and sampled against an
        // older one must not run backwards into a value neither endpoint has.
        let motion = Motion::starting(START, SHORT);

        assert_eq!(motion.at(Duration::ZERO), 0.0);
    }

    #[test]
    fn what_is_left_is_what_a_caller_waits_for() {
        // A movement nobody wakes up for finishes on whatever unrelated event happens next,
        // which is the difference between an animation and a value that changes eventually.
        let motion = Motion::starting(START, SHORT);

        assert_eq!(motion.remaining(START), Some(SHORT));
        assert_eq!(motion.remaining(START + SHORT / 2), Some(SHORT / 2));
        assert_eq!(motion.remaining(START + SHORT), None);
        assert_eq!(motion.remaining(START + SHORT * 2), None);
    }

    #[test]
    fn it_decelerates_rather_than_running_at_one_speed() {
        // Immediate on the way out, soft on the landing. Linear leaves at full speed and stops
        // dead, which reads as mechanical rather than as something settling.
        let motion = Motion::starting(START, SHORT);
        let half = motion.at(START + SHORT / 2);

        assert!(
            half > 0.5,
            "the first half covers more ground than the second"
        );
        assert!(half < 1.0);
        // Monotonic throughout: a movement that went backwards anywhere would read as a bounce
        // nobody asked for.
        let mut previous = 0.0;
        for step in 0..=20 {
            let at = motion.at(START + SHORT * step / 20);
            assert!(at >= previous, "step {step} went backwards");
            previous = at;
        }
    }
}
