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
