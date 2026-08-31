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

/// When each of a changing set of things started moving, and how far through each one is.
///
/// [`Motion`] answers for one thing. This answers for a list whose members come and go: a column
/// of toasts, where each card starts its own movement when it appears and takes that movement
/// with it when it leaves. Two of these run side by side over the same column — one for a card
/// sliding in, one for a card opening — and before this existed each was a bare map in the
/// runtime with its own copy of the sweep, the lookup and the fold over what is left.
///
/// Keyed by whatever the caller identifies its things with. A key that leaves is forgotten, so
/// one reused later starts its movement over rather than inheriting a finished one.
#[derive(Debug, Clone)]
pub(crate) struct MotionSet<K> {
    started: std::collections::HashMap<K, Duration>,
    duration: Duration,
}

impl<K: std::hash::Hash + Eq + Copy> MotionSet<K> {
    /// An empty set whose movements each run for `duration`.
    pub(crate) fn lasting(duration: Duration) -> Self {
        Self {
            started: std::collections::HashMap::new(),
            duration,
        }
    }

    /// Starts `key` moving now, replacing any movement it was already making.
    pub(crate) fn start(&mut self, key: K, now: Duration) {
        self.started.insert(key, now);
    }

    /// Starts every key that is not already moving, and forgets every key that is no longer
    /// present — the sweep that keeps a set from growing for the life of the session.
    pub(crate) fn admit(&mut self, keys: &[K], now: Duration) {
        self.started.retain(|key, _| keys.contains(key));
        for key in keys {
            self.started.entry(*key).or_insert(now);
        }
    }

    /// Forgets every key that is no longer present, and every movement already finished.
    ///
    /// The other sweep: for a set where not moving is the ordinary state, so a key absent from it
    /// reads as "finished" rather than as "not started".
    pub(crate) fn settle(&mut self, keys: &[K], now: Duration) {
        self.started.retain(|key, started| {
            keys.contains(key)
                && Motion::starting(*started, self.duration)
                    .remaining(now)
                    .is_some()
        });
    }

    /// How far through each of `keys` is, in the order given.
    ///
    /// A key this set has never seen reads as one, which is what makes "not animating" and
    /// "finished animating" the same case for whatever draws it.
    pub(crate) fn progress(&self, keys: &[K], now: Duration) -> Vec<f32> {
        keys.iter()
            .map(|key| {
                self.started.get(key).map_or(1.0, |started| {
                    Motion::starting(*started, self.duration).at(now)
                })
            })
            .collect()
    }

    /// How long until the last of them is over, or nothing when none is moving.
    ///
    /// What a caller bounds its next wait by. The longest, not the shortest: a frame drawn when
    /// the first finishes would leave the rest mid-movement with nothing to wake them again.
    pub(crate) fn remaining(&self, now: Duration) -> Option<Duration> {
        self.started
            .values()
            .filter_map(|started| Motion::starting(*started, self.duration).remaining(now))
            .max()
    }

    /// Whether `key` is one this set is tracking.
    #[cfg(test)]
    pub(crate) fn holds(&self, key: &K) -> bool {
        self.started.contains_key(key)
    }

    /// Forgets everything, for a column being torn down.
    pub(crate) fn clear(&mut self) {
        self.started.clear();
    }

    /// Whether nothing is moving.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.started.is_empty()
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

    /// The two sweeps are not interchangeable, and picking the wrong one is silent.
    ///
    /// `admit` starts anything new, so a set built with it treats an unknown key as "just
    /// arrived" — that is the column of toasts sliding in. `settle` never starts anything, so an
    /// unknown key reads as finished — that is a card that opens only when somebody opens it.
    /// Swapping them would either animate every card that was already on screen, or never animate
    /// the one that arrived.
    #[test]
    fn admitting_starts_what_settling_only_forgets() {
        let now = Duration::from_secs(10);

        let mut arriving = MotionSet::lasting(NORMAL);
        arriving.admit(&[1, 2], now);
        assert_eq!(
            arriving.progress(&[1, 2], now),
            vec![0.0, 0.0],
            "just begun"
        );
        assert!(arriving.remaining(now).is_some());

        let mut opening = MotionSet::lasting(SHORT);
        opening.settle(&[1, 2], now);
        assert_eq!(
            opening.progress(&[1, 2], now),
            vec![1.0, 1.0],
            "settling starts nothing, so an unknown key is already finished"
        );
        assert!(opening.remaining(now).is_none());
    }

    /// A key that leaves is forgotten, so one reused later starts over rather than inheriting a
    /// movement that finished while somebody else held the token.
    #[test]
    fn a_key_that_leaves_takes_its_movement_with_it() {
        let start = Duration::from_secs(10);
        let mut set = MotionSet::lasting(NORMAL);
        set.admit(&[1, 2], start);

        let later = start + NORMAL;
        set.admit(&[2], later);
        assert!(!set.holds(&1), "the one that left is gone");

        // The same token again, much later: it begins now, not where it left off.
        set.admit(&[1, 2], later);
        assert_eq!(set.progress(&[1], later), vec![0.0], "started over");
        assert_eq!(
            set.progress(&[2], later),
            vec![1.0],
            "the survivor finished"
        );
    }

    /// Settling also drops movements that have run out, which is what keeps a set that nobody
    /// clears from holding every card the session ever opened.
    #[test]
    fn settling_forgets_a_movement_that_has_finished() {
        let start = Duration::from_secs(10);
        let mut set = MotionSet::lasting(SHORT);
        set.start(7, start);
        assert!(set.holds(&7));

        set.settle(&[7], start + SHORT / 2);
        assert!(set.holds(&7), "still moving");

        set.settle(&[7], start + SHORT);
        assert!(!set.holds(&7), "finished movements are not kept");
        assert!(set.is_empty());
    }

    /// The wait is bounded by the last one to finish, not the first.
    ///
    /// A frame drawn when the earliest movement ends would leave the rest mid-slide with nothing
    /// scheduled to wake them again.
    #[test]
    fn the_remaining_wait_covers_the_slowest_movement() {
        let start = Duration::from_secs(10);
        let mut set = MotionSet::lasting(NORMAL);
        set.start(1, start);
        set.start(2, start + NORMAL / 2);

        let left = set
            .remaining(start + NORMAL / 2)
            .expect("both still moving");
        assert_eq!(left, NORMAL, "the later one has a full duration left");
    }

    #[test]
    fn a_key_nobody_started_reads_as_finished_rather_than_as_not_begun() {
        let set: MotionSet<u8> = MotionSet::lasting(NORMAL);
        assert_eq!(set.progress(&[9], Duration::from_secs(1)), vec![1.0]);
        assert!(set.remaining(Duration::from_secs(1)).is_none());
    }

    #[test]
    fn clearing_leaves_nothing_moving() {
        let mut set = MotionSet::lasting(NORMAL);
        set.admit(&[1, 2, 3], Duration::ZERO);
        set.clear();
        assert!(set.is_empty());
        assert!(set.remaining(Duration::ZERO).is_none());
    }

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
