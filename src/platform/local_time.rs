//! Wall-clock seconds converted to local calendar fields.
//!
//! Rust's standard library has no timezone support, so the conversion goes through the system's
//! own database via `localtime_r`. That is the same database every other program on the machine
//! uses, which is the point: a bar showing a different hour than the rest of the desktop would
//! be worse than showing none.

use std::ffi::{c_char, c_int, c_long};
use std::sync::Once;

/// Seconds in a minute, and the only period the clock ever needs to schedule against.
const MINUTE: u64 = 60;

#[repr(C)]
#[derive(Default)]
struct Tm {
    sec: c_int,
    min: c_int,
    hour: c_int,
    mday: c_int,
    mon: c_int,
    year: c_int,
    wday: c_int,
    yday: c_int,
    isdst: c_int,
    gmtoff: c_long,
    zone: *const c_char,
}

unsafe extern "C" {
    fn localtime_r(time: *const i64, result: *mut Tm) -> *mut Tm;
    fn tzset();
}

/// The local wall-clock fields a bar actually displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalTime {
    /// Renders the one format the bar uses: zero-padded 24-hour `HH:MM`.
    pub(crate) fn to_hhmm(self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// The same clock with seconds, which only diagnostics need: a log line without a time is
    /// almost impossible to correlate with what the user was doing.
    pub(crate) fn to_hhmmss(self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }
}

/// Converts epoch seconds to local fields, or `None` when the system cannot.
pub(crate) fn local_time(unix_seconds: u64) -> Option<LocalTime> {
    // glibc's localtime_r, unlike localtime, does not read the timezone itself. Without this the
    // clock silently runs in UTC.
    static TZ: Once = Once::new();
    // SAFETY: tzset takes no arguments and is run exactly once before any conversion.
    TZ.call_once(|| unsafe { tzset() });

    let time = i64::try_from(unix_seconds).ok()?;
    let mut fields = Tm::default();
    // SAFETY: both pointers are to live locals that outlive the call, and `Tm` matches the
    // platform layout of `struct tm`.
    let resolved = unsafe { localtime_r(&time, &mut fields) };
    if resolved.is_null() {
        return None;
    }
    Some(LocalTime {
        hour: u8::try_from(fields.hour).ok()?,
        minute: u8::try_from(fields.min).ok()?,
        // A leap second reports 60, which is valid and must not throw the whole conversion away.
        second: u8::try_from(fields.sec).ok()?,
    })
}

/// Seconds until the next minute boundary, never zero.
///
/// Every real timezone offset is a whole number of minutes, so the boundary is the same instant
/// everywhere and needs no timezone lookup. Returning a full minute exactly on the boundary is
/// deliberate: a zero-length timer would spin the loop.
pub(crate) const fn seconds_to_next_minute(unix_seconds: u64) -> u64 {
    MINUTE - unix_seconds % MINUTE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_boundary_is_always_a_whole_wait() {
        assert_eq!(seconds_to_next_minute(0), 60);
        assert_eq!(seconds_to_next_minute(1), 59);
        assert_eq!(seconds_to_next_minute(59), 1);
        // On the boundary the wait is a full minute, never zero: a zero-length timer would wake
        // the loop immediately and forever.
        assert_eq!(seconds_to_next_minute(60), 60);
        assert_eq!(seconds_to_next_minute(3_599), 1);
        for second in 0..600_u64 {
            let wait = seconds_to_next_minute(second);
            assert!((1..=MINUTE).contains(&wait));
            assert_eq!((second + wait) % MINUTE, 0);
        }
    }

    #[test]
    fn conversion_produces_displayable_fields() {
        let time = local_time(1_700_000_000).expect("a valid epoch converts");

        assert!(time.hour < 24);
        assert!(time.minute < 60);
        // The minute of the hour does not depend on the timezone, so it can be asserted exactly
        // without pinning the test to wherever it runs.
        assert_eq!(u64::from(time.minute), (1_700_000_000_u64 / MINUTE) % 60);
    }

    #[test]
    fn the_epoch_and_far_future_stay_within_range() {
        for seconds in [0, 1, 1_000_000_000, 2_000_000_000, 4_000_000_000] {
            let time = local_time(seconds).expect("a valid epoch converts");
            assert!(time.hour < 24);
            assert!(time.minute < 60);
        }
        // A value past what the platform's time_t can hold is refused rather than wrapped.
        assert_eq!(local_time(u64::MAX), None);
    }

    #[test]
    fn the_display_format_is_always_five_characters() {
        let at = |hour, minute, second| LocalTime {
            hour,
            minute,
            second,
        };

        assert_eq!(at(0, 0, 0).to_hhmm(), "00:00");
        assert_eq!(at(9, 5, 0).to_hhmm(), "09:05");
        assert_eq!(at(23, 59, 0).to_hhmm(), "23:59");
        assert_eq!(at(9, 5, 7).to_hhmmss(), "09:05:07");
        // Fixed widths keep the centered clock from shifting and log lines aligned.
        for hour in 0..24_u8 {
            for minute in [0_u8, 9, 10, 59] {
                assert_eq!(at(hour, minute, 0).to_hhmm().len(), 5);
                assert_eq!(at(hour, minute, 59).to_hhmmss().len(), 8);
            }
        }
    }
}
