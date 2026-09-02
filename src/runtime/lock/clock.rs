//! When the lock screen's clock next changes, and what it reads.
//!
//! A clock showing hours and minutes is wrong for at most one minute, and right the instant the
//! minute turns. Waking every second to notice would be fifty-nine wakeups spent on a picture
//! that did not change; waking every sixty seconds from whenever the lock happened to start
//! drifts a whole minute behind by the end of the first one. So the wait is to the boundary
//! itself, recomputed each time, which is both exact and as rare as it can be.

use crate::platform::local_time::{local_time, long_date};
use std::time::Duration;

/// Seconds in the minute the clock counts in.
const MINUTE: u64 = 60;

/// What the clock and the date read at `unix_seconds`, or `None` when the system cannot say what
/// time it is locally — in which case the lock screen shows no clock rather than a wrong one.
pub(super) fn reading(unix_seconds: u64) -> Option<(String, String)> {
    let clock = local_time(unix_seconds)?.to_hhmm();
    let date = long_date(unix_seconds)?;
    Some((clock, date))
}

/// How long from `unix_seconds` until the minute turns.
///
/// Never zero: a wait of nothing would fire immediately, recompute the same instant and spin.
/// Exactly on the boundary the answer is a whole minute, which is the next boundary.
pub(super) fn until_next_minute(unix_seconds: u64) -> Duration {
    Duration::from_secs(MINUTE - unix_seconds % MINUTE)
}

/// The wall clock in seconds since the epoch, or zero if the system clock predates it.
pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::{MINUTE, reading, until_next_minute};
    use std::time::Duration;

    #[test]
    fn the_wait_lands_on_the_boundary_and_is_never_nothing() {
        // A second past the minute waits the other fifty-nine.
        assert_eq!(until_next_minute(1), Duration::from_secs(59));
        assert_eq!(until_next_minute(59), Duration::from_secs(1));
        // On the boundary the next one is a whole minute away, not zero.
        assert_eq!(until_next_minute(0), Duration::from_secs(MINUTE));
        assert_eq!(until_next_minute(120), Duration::from_secs(MINUTE));
    }

    #[test]
    fn every_wait_is_positive_across_a_whole_minute() {
        for second in 0..MINUTE * 3 {
            assert!(until_next_minute(second) > Duration::ZERO, "{second}");
            assert!(until_next_minute(second) <= Duration::from_secs(MINUTE));
        }
    }

    #[test]
    fn a_reading_carries_a_clock_and_a_date() {
        // Local time is the system's, so the digits are not asserted — only that both readings
        // arrive, that the clock is `HH:MM`, and that the date says more than the clock does.
        let (clock, date) = reading(1_756_800_000).expect("the system knows its own time zone");
        assert_eq!(clock.len(), 5);
        assert_eq!(clock.as_bytes()[2], b':');
        assert!(date.len() > clock.len());
    }
}
