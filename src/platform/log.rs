//! Bounded operational diagnostics for the resident process.
//!
//! Every message here reports something a person can act on: a feature that stopped working, a
//! dependency that is missing, or a failure that would otherwise be invisible. Progress, state
//! that is working, and anything that happens per notification are deliberately absent — a log
//! nobody can read is the same as no log.
//!
//! Two properties make this safe to call from the event loop. Each key speaks at most once per
//! interval, so a condition that recurs every turn cannot flood the output. And the table of
//! keys is capped, so a failure that invents new keys cannot grow memory with itself.

use crate::platform::local_time::local_time;
use std::time::{Duration, Instant};

/// What a line is about. There is no verbosity setting: both levels are things worth reading,
/// and a level nobody would disable is not a level worth configuring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    /// Something failed. The feature it belongs to is degraded or gone.
    Error,
    /// A feature became unavailable or came back. Useful for correlating, not a failure itself.
    State,
}

impl Level {
    const fn label(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::State => "state",
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Log {
    recent: Vec<(&'static str, Instant)>,
}

impl Log {
    /// One line per key per interval. Chosen to match the notification plan's stated rate.
    pub(crate) const INTERVAL: Duration = Duration::from_secs(5);
    /// More distinct keys than this means something is very wrong; the oldest is dropped rather
    /// than letting the table grow with the failure.
    pub(crate) const CAPACITY: usize = 32;

    pub(crate) fn error(&mut self, key: &'static str, message: &str) {
        self.report(Level::Error, key, message, Instant::now());
    }

    pub(crate) fn state(&mut self, key: &'static str, message: &str) {
        self.report(Level::State, key, message, Instant::now());
    }

    fn report(&mut self, level: Level, key: &'static str, message: &str, now: Instant) {
        if self.admit(key, now) {
            line(level, key, message);
        }
    }

    /// Whether this key may speak now. Public to the crate's tests so the policy is verified
    /// without capturing stderr.
    pub(crate) fn admit(&mut self, key: &'static str, now: Instant) -> bool {
        self.recent
            .retain(|(_, last)| now.saturating_duration_since(*last) < Self::INTERVAL);
        if self.recent.iter().any(|(seen, _)| *seen == key) {
            return false;
        }
        if self.recent.len() == Self::CAPACITY {
            self.recent.remove(0);
        }
        self.recent.push((key, now));
        true
    }
}

/// Writes one line without rate limiting, for conditions that are one-shot by construction —
/// startup checks and transitions that cannot repeat. Everything that can recur goes through
/// [`Log`] instead, so the two never diverge in format.
pub(crate) fn line(level: Level, key: &'static str, message: &str) {
    eprintln!("wayface {} {} {key}: {message}", stamp(), level.label());
}

/// A wall-clock stamp, or an empty one when the clock cannot be read. A line without a time is
/// still worth printing; refusing to log because the clock failed would be the wrong trade.
fn stamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| local_time(elapsed.as_secs()))
        .map_or_else(|| "--:--:--".to_owned(), |time| time.to_hhmmss())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeating_condition_speaks_once_per_interval() {
        let mut log = Log::default();
        let start = Instant::now();

        assert!(log.admit("notifications.render", start));
        // The same condition on the next loop turn stays quiet.
        assert!(!log.admit("notifications.render", start));
        assert!(!log.admit(
            "notifications.render",
            start + Log::INTERVAL - Duration::from_millis(1)
        ));
        // An unrelated condition is never muted by it.
        assert!(log.admit("bar.compositor", start));
        // Once the interval passes it may speak again.
        assert!(log.admit("notifications.render", start + Log::INTERVAL));
    }

    #[test]
    fn a_failure_that_invents_keys_cannot_grow_the_table() {
        let mut log = Log::default();
        let start = Instant::now();
        const KEYS: [&str; 40] = [
            "k00", "k01", "k02", "k03", "k04", "k05", "k06", "k07", "k08", "k09", "k10", "k11",
            "k12", "k13", "k14", "k15", "k16", "k17", "k18", "k19", "k20", "k21", "k22", "k23",
            "k24", "k25", "k26", "k27", "k28", "k29", "k30", "k31", "k32", "k33", "k34", "k35",
            "k36", "k37", "k38", "k39",
        ];

        for key in KEYS {
            assert!(log.admit(key, start));
        }

        assert_eq!(log.recent.len(), Log::CAPACITY);
        // The oldest keys were dropped, so they are allowed to speak again.
        assert!(log.admit("k00", start));
    }

    #[test]
    fn a_stamp_is_always_printable() {
        let stamped = stamp();

        // Even a clock that cannot be read yields a fixed-width placeholder rather than nothing,
        // so lines stay aligned and greppable.
        assert_eq!(stamped.len(), 8);
        assert_eq!(stamped.matches(':').count(), 2);
    }

    #[test]
    fn levels_are_distinguishable_in_a_line() {
        assert_ne!(Level::Error.label(), Level::State.label());
    }
}
