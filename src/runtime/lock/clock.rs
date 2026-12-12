//! When the lock screen's clock next changes, and what it reads.
//!
//! A clock showing hours and minutes is wrong for at most one minute, and right the instant the
//! minute turns. Waking every second to notice would be fifty-nine wakeups spent on a picture
//! that did not change; waking every sixty seconds from whenever the lock happened to start
//! drifts a whole minute behind by the end of the first one. So the wait is to the boundary
//! itself, recomputed each time, which is both exact and as rare as it can be.

use crate::platform::local_time::{local_time, long_date_in};
use crate::shared::i18n::Language;
use std::time::Duration;

/// Seconds in the minute the clock counts in.
const MINUTE: u64 = 60;

/// What the clock and the date read at `unix_seconds`, or `None` when the system cannot say what
/// time it is locally — in which case the lock screen shows no clock rather than a wrong one.
#[cfg(test)]
pub(super) fn reading(unix_seconds: u64) -> Option<(String, String)> {
    reading_in(Language::En, unix_seconds)
}

pub(super) fn reading_in(language: Language, unix_seconds: u64) -> Option<(String, String)> {
    let clock = local_time(unix_seconds)?.to_hhmm();
    let date = long_date_in(language, unix_seconds)?;
    Some((clock, date))
}

/// How long from `unix_seconds` until the minute turns.
///
/// Never zero: a wait of nothing would fire immediately, recompute the same instant and spin.
/// Exactly on the boundary the answer is a whole minute, which is the next boundary.
///
/// Derived from the wall clock every time it is asked rather than counted down, so neither a
/// suspend nor a correction to the system clock can leave it holding a stale answer.
pub(super) fn until_next_minute(unix_seconds: u64) -> Duration {
    Duration::from_secs(MINUTE - unix_seconds % MINUTE)
}

/// Whether the reading is due to change, given the wall-clock second the last one was taken for.
///
/// Both halves are about the wall clock moving underneath a running lock, and each covers a
/// direction the other cannot. Arriving at the target is the ordinary case, and it is also what
/// makes a suspend harmless: seven hours of it leave the target long past, so the reading is due
/// the moment the machine is awake enough to ask.
///
/// A target further off than a whole minute cannot happen while time runs forwards — it means
/// the clock was stepped back, by a correction or by a hand, and waiting for a boundary that
/// moved into the future would freeze the reading for the length of the step.
pub(super) fn minute_due(unix_seconds: u64, target: u64) -> bool {
    unix_seconds >= target || target.saturating_sub(unix_seconds) > MINUTE
}

/// The wall-clock second the reading taken at `unix_seconds` stops being right.
pub(super) fn next_minute_after(unix_seconds: u64) -> u64 {
    unix_seconds.saturating_add(until_next_minute(unix_seconds).as_secs())
}

/// The wall clock in seconds since the epoch, or zero if the system clock predates it.
pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::{MINUTE, minute_due, next_minute_after, reading, until_next_minute};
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
    fn the_target_is_the_boundary_the_reading_stops_being_right_at() {
        assert_eq!(next_minute_after(0), MINUTE);
        assert_eq!(next_minute_after(1), MINUTE);
        assert_eq!(next_minute_after(59), MINUTE);
        assert_eq!(next_minute_after(60), MINUTE * 2);
    }

    /// The suspend, as a decision. The target is a second on the wall, so the seven hours the
    /// machine spent not counting are seven hours the wall counted for it: the reading is due
    /// the moment anything asks again, rather than owing an interval it never got to spend.
    #[test]
    fn a_reading_the_machine_slept_through_is_due_the_moment_it_wakes() {
        let target = next_minute_after(1_756_800_000);

        // Awake, and not there yet.
        assert!(!minute_due(target - 1, target));
        // Arriving, and long past it.
        assert!(minute_due(target, target));
        assert!(minute_due(target + 7 * 60 * 60, target));
    }

    /// A clock stepped backwards — corrected by hand or by the network — leaves the target in a
    /// future that the ordinary comparison would wait out in full. A target more than a minute
    /// off cannot happen while time runs forwards, so it is taken as the step it is.
    #[test]
    fn a_clock_stepped_backwards_does_not_freeze_the_reading() {
        let target = next_minute_after(1_756_800_000);

        // Inside a minute is the ordinary wait, whichever side of the boundary it falls.
        assert!(!minute_due(target - MINUTE, target));
        // An hour short of it is not a wait, it is a clock that moved.
        assert!(minute_due(target - 60 * 60, target));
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
