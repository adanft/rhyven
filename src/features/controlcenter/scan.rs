//! Whether a wireless sweep is out, and what ends the waiting for it.
//!
//! A scan is a request the daemon takes and finishes on its own; there is no stopping one and no
//! event announcing the end. What there is, is a reading: the adapter publishes the moment it last
//! finished looking, and a sweep is over once that moment moves past what it read before the
//! request went out. A clock alone cannot answer this — one long enough never to cut a sweep short
//! left the mark turning for twenty-five seconds after a sweep that took one and a half.
//!
//! Three fields in a panel with sixty others, and one of them written and never read. The reading
//! it was there to remember is already kept by the one the comparison actually uses, and that
//! comparison only works because it happens before the new reading is stored — which is the kind
//! of thing that has to be said next to the code that depends on it.

use crate::shared::ui::motion;
use std::time::{Duration, Instant};

/// How long to keep waiting when nothing is reading the adapter any more.
///
/// Only what ends the waiting when no reading covers the adapter — which is what happens if
/// another section is opened while a sweep is out.
pub(super) const CEILING: Duration = Duration::from_secs(5);

/// A wireless sweep this panel asked for, and the readings that end it.
#[derive(Debug, Default)]
pub(super) struct ScanWindow {
    /// When to give up on the sweep that is out, and nothing when none is.
    ///
    /// One field rather than a flag beside a deadline. The two would have to agree — a sweep
    /// running with no deadline never ends, a deadline with no sweep ends one that was never
    /// asked for — and agreeing is not something two fields can be made to do.
    waiting_until: Option<Instant>,
    /// The adapter's last published finish, kept across a closed section so a sweep asked for
    /// while it was shut still has something to be measured against when it opens.
    last_finish: Option<i64>,
}

impl ScanWindow {
    /// Whether a sweep this panel asked for is still out.
    pub(super) fn is_running(&self) -> bool {
        self.waiting_until.is_some()
    }

    /// Starts waiting for a sweep.
    pub(super) fn start(&mut self, now: Instant) {
        self.waiting_until = Some(now + CEILING);
    }

    /// Stops waiting, whether or not the adapter has finished.
    ///
    /// All this ends is the waiting. There is no stopping the scan: the daemon exposes only a
    /// request, so the burst it started runs its course and its results arrive on the panel's own
    /// reading either way.
    pub(super) fn stop(&mut self) {
        self.waiting_until = None;
    }

    /// Takes the adapter's report of when it last finished looking, and answers whether that ends
    /// the sweep.
    ///
    /// **The comparison happens before the reading is stored, and it has to.** What makes a sweep
    /// over is the finish moving past the one held when the request went out, and the held one is
    /// this same field — so storing first would compare a reading against itself and the sweep
    /// would only ever end on the ceiling.
    ///
    /// `None` is not news: a reading that did not cover the adapter says nothing about the sweep.
    pub(super) fn settle(&mut self, finish: Option<i64>) -> bool {
        let Some(finish) = finish else {
            return false;
        };
        let moved = self.last_finish != Some(finish);
        self.last_finish = Some(finish);
        if moved && self.is_running() {
            self.stop();
            return true;
        }
        false
    }

    /// When the waiting runs out, for a loop that must not sleep past it.
    ///
    /// A cycle that slept through the ceiling would leave the mark turning over a radio that had
    /// stopped looking.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.waiting_until
    }

    /// Whether the waiting has run out with nothing having reported.
    pub(super) fn has_expired(&self, now: Instant) -> bool {
        self.waiting_until.is_some_and(|deadline| now >= deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> Instant {
        Instant::now() + Duration::from_secs(seconds)
    }

    #[test]
    fn nothing_is_running_to_begin_with() {
        let window = ScanWindow::default();
        assert!(!window.is_running());
        assert!(!window.has_expired(at(60)));
    }

    /// A sweep ends when the adapter reports a finish later than the one held when it was asked
    /// for — which is the only exact word on when a sweep is over.
    #[test]
    fn a_sweep_ends_when_the_adapter_reports_a_newer_finish() {
        let mut window = ScanWindow::default();
        // The panel has been reading the adapter for a while before anybody presses anything.
        assert!(!window.settle(Some(100)), "no sweep is out to end");

        let start = Instant::now();
        window.start(start);
        assert!(window.is_running());

        // The same finish again is the sweep still running, not the sweep ending.
        assert!(!window.settle(Some(100)));
        assert!(window.is_running(), "nothing has moved");

        assert!(window.settle(Some(140)), "the adapter finished");
        assert!(!window.is_running());
    }

    /// The comparison has to happen before the reading is stored.
    ///
    /// Storing first compares a reading against itself, so nothing ever moves and the sweep only
    /// ends on the ceiling — the twenty-five-second mark this window exists to avoid.
    #[test]
    fn a_reading_taken_while_shut_still_measures_the_next_sweep() {
        let mut window = ScanWindow::default();
        window.settle(Some(100));

        window.start(Instant::now());
        assert!(
            window.settle(Some(101)),
            "a finish past the one held before the request ends the sweep"
        );
    }

    /// A reading that does not cover the adapter says nothing.
    #[test]
    fn an_absent_reading_neither_ends_a_sweep_nor_starts_one() {
        let mut window = ScanWindow::default();
        window.start(Instant::now());
        assert!(!window.settle(None));
        assert!(window.is_running(), "silence is not an answer");
    }

    /// The ceiling ends a sweep nothing is covering, and only while one is out.
    #[test]
    fn the_ceiling_ends_a_sweep_nobody_is_reading_about() {
        let mut window = ScanWindow::default();
        let start = Instant::now();
        assert!(!window.has_expired(start + CEILING), "nothing is running");

        window.start(start);
        assert!(!window.has_expired(start), "not yet");
        assert!(!window.has_expired(start + CEILING / 2));
        assert!(window.has_expired(start + CEILING));

        window.stop();
        assert!(
            !window.has_expired(start + CEILING * 2),
            "a stopped window expires no further"
        );
    }
}

/// A mark that turns in whole spokes on a clock of its own.
///
/// [`Motion`] runs once and finishes; this one turns for as long as something is busy and stops
/// where it stands. Counted rather than accumulated, and stepped against the clock rather than
/// once per cycle: a panel wakes for the bus and for an audio subscription too, and an indicator
/// that took a step on each of those would turn at the speed of whatever else the machine
/// happened to be saying.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Spinner {
    /// Which spoke the mark stands on.
    ///
    /// Whole spokes out of the ring's own count, which is why it is counted at all: the mark is
    /// drawn as designed at those angles and smeared between two of them at every other.
    spoke: u32,
    /// When it last moved, so a busy cycle cannot turn it faster than its own step.
    stepped: Option<Instant>,
}

impl Spinner {
    /// Puts the mark back on its first spoke, with its step still to come.
    ///
    /// The step clock starts here rather than on the first cycle that finds the mark running.
    /// Started there, it stood on its first spoke for two whole steps at the beginning of every
    /// turn — one to start the clock and one to come due — and the cycle in between had nothing
    /// to wait for.
    pub(super) fn restart(&mut self, now: Instant) {
        self.spoke = 0;
        self.stepped = Some(now);
    }

    /// How far round the mark stands, as a fraction of one turn.
    pub(super) fn turns(&self) -> f32 {
        self.spoke as f32 / motion::SPIN_SPOKES as f32
    }

    /// Moves the mark on when its step falls due, and says whether it moved.
    ///
    /// A mark with no clock yet — something that was already busy when the panel opened — takes
    /// this cycle to start one rather than to step. It is already drawn on the spoke it stands
    /// on, so nothing is lost by measuring the first step from here.
    pub(super) fn step(&mut self, now: Instant) -> bool {
        let Some(stepped) = self.stepped else {
            self.stepped = Some(now);
            return false;
        };
        if now.saturating_duration_since(stepped) < motion::SPIN_STEP {
            return false;
        }
        self.stepped = Some(now);
        self.spoke = (self.spoke + 1) % motion::SPIN_SPOKES;
        true
    }

    /// How long a cycle may wait before the mark owes a step.
    ///
    /// Never nothing. A wait of zero does not mean "wake immediately" to the timer this becomes:
    /// an `it_value` of zero is the exact value that disarms a timerfd, and a loop survives one
    /// only because it clamps the ask back up. Something already busy when the panel opened has
    /// no step clock yet, and a whole step is the longest it can owe.
    pub(super) fn until_step(&self, now: Instant) -> Duration {
        self.stepped.map_or(motion::SPIN_STEP, |stepped| {
            motion::SPIN_STEP.saturating_sub(now.saturating_duration_since(stepped))
        })
    }
}

#[cfg(test)]
mod spinner_tests {
    use super::*;

    #[test]
    fn a_restart_puts_the_mark_on_its_first_spoke_with_a_full_step_to_come() {
        let mut spinner = Spinner::default();
        let start = Instant::now();
        spinner.restart(start);
        assert_eq!(spinner.turns(), 0.0);
        assert_eq!(
            spinner.until_step(start),
            motion::SPIN_STEP,
            "the clock starts here, so the first step is a whole one away"
        );
        assert!(
            !spinner.step(start),
            "and it does not move on the cycle that started it"
        );
    }

    /// The mark is measured against the clock, not counted per cycle.
    ///
    /// A panel wakes for the bus and for an audio subscription too. An indicator that stepped on
    /// each of those would turn at the speed of whatever else the machine happened to be saying.
    #[test]
    fn the_mark_steps_on_its_own_clock_and_not_once_per_cycle() {
        let mut spinner = Spinner::default();
        let start = Instant::now();
        spinner.restart(start);

        // Three cycles inside one step move it no further than none would.
        assert!(!spinner.step(start + motion::SPIN_STEP / 4));
        assert!(!spinner.step(start + motion::SPIN_STEP / 3));
        assert!(!spinner.step(start + motion::SPIN_STEP / 2));
        assert_eq!(spinner.turns(), 0.0);

        assert!(spinner.step(start + motion::SPIN_STEP), "the step came due");
        assert!(spinner.turns() > 0.0);
    }

    /// Whole spokes only. The mark is drawn as designed at those angles and smeared at every
    /// other, so a fraction of a spoke is a rendering fault rather than a finer animation.
    #[test]
    fn the_mark_only_ever_stands_on_a_whole_spoke() {
        let mut spinner = Spinner::default();
        let mut now = Instant::now();
        spinner.restart(now);
        let spokes = motion::SPIN_SPOKES;

        for expected in 1..=spokes {
            now += motion::SPIN_STEP;
            assert!(spinner.step(now));
            let landed = spinner.turns() * spokes as f32;
            assert_eq!(
                landed,
                (expected % spokes) as f32,
                "a whole spoke, never between two"
            );
        }
        assert_eq!(spinner.turns(), 0.0, "and it comes all the way round");
    }

    /// The wait must never be zero.
    ///
    /// A wait of zero does not mean "wake immediately" to the timer this becomes: an `it_value`
    /// of zero is the exact value that disarms a timerfd, and a loop survives one only because it
    /// clamps the ask back up.
    #[test]
    fn the_wait_it_asks_for_is_never_nothing() {
        let fresh = Spinner::default();
        let now = Instant::now();
        assert_eq!(
            fresh.until_step(now),
            motion::SPIN_STEP,
            "something already busy when the panel opened owes a whole step"
        );

        let mut spinner = Spinner::default();
        spinner.restart(now);
        for elapsed in [0, 1, 50, 199] {
            let at = now + Duration::from_millis(elapsed);
            assert!(
                !spinner.until_step(at).is_zero(),
                "a wait of zero disarms the timer it becomes"
            );
        }
    }
}
