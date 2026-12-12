//! Wall-clock seconds converted to local calendar fields.
//!
//! Rust's standard library has no timezone support, so the conversion goes through the system's
//! own database via `localtime_r`. That is the same database every other program on the machine
//! uses, which is the point: a bar showing a different hour than the rest of the desktop would
//! be worse than showing none.

use std::ffi::{CStr, c_char, c_int, c_long, c_void};
use std::ptr;
use std::sync::{Once, OnceLock};

/// Seconds in a minute, and the only period the clock ever needs to schedule against.
const MINUTE: u64 = 60;
#[cfg(test)]
const HOUR: u64 = MINUTE * 60;
#[cfg(test)]
const DAY: u64 = HOUR * 24;
#[cfg(test)]
const WEEK: u64 = DAY * 7;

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

/// `LC_TIME_MASK` (`1 << __LC_TIME`) on glibc, the one locale category the date formatter reads.
const LC_TIME_MASK: c_int = 1 << 2;
/// Room for the longest weekday and month a locale ships, several times over. `strftime_l`
/// answers zero when the result would not fit, so this is a cap and not a guess.
const LONG_DATE_LIMIT: usize = 256;

unsafe extern "C" {
    fn localtime_r(time: *const i64, result: *mut Tm) -> *mut Tm;
    fn tzset();
    fn newlocale(category_mask: c_int, locale: *const c_char, base: *mut c_void) -> *mut c_void;
    fn strftime_l(
        buffer: *mut c_char,
        limit: usize,
        format: *const c_char,
        time: *const Tm,
        locale: *mut c_void,
    ) -> usize;
}

/// The local wall-clock fields a bar actually displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub year: i32,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// Calendar month, 1 through 12 — not the 0-based value `struct tm` stores.
    pub month: u8,
    /// Day of the month, 1 through 31.
    pub day: u8,
}

impl LocalTime {
    /// Renders the one format the bar uses: zero-padded 24-hour `HH:MM`.
    pub(crate) fn to_hhmm(self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// The date the bar shows beside the clock: zero-padded `MM-DD`.
    ///
    /// Numeric rather than a month name, and in that order, so the field is a fixed width in
    /// every locale. A bar module whose width depends on translated text would move its
    /// neighbours around as the month changed.
    pub(crate) fn to_month_day(self) -> String {
        format!("{:02}-{:02}", self.month, self.day)
    }

    /// The same clock with seconds, which only diagnostics need: a log line without a time is
    /// almost impossible to correlate with what the user was doing.
    pub(crate) fn to_hhmmss(self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }
}

/// The platform's own `struct tm` for an instant, in the local zone.
fn local_fields(unix_seconds: u64) -> Option<Tm> {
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
    (!resolved.is_null()).then_some(fields)
}

/// Localized calendar labels. Weekdays are returned Monday first.
pub(crate) fn calendar_labels(year: i32, month: u8) -> Option<(String, [String; 7])> {
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let mut fields = Tm {
        year: year - 1900,
        mon: i32::from(month) - 1,
        mday: 1,
        ..Tm::default()
    };
    let title = format_localized(&fields, c"%B %Y")?;
    let mut weekdays: [String; 7] = Default::default();
    for (index, weekday) in weekdays.iter_mut().enumerate() {
        fields.wday = ((index + 1) % 7) as i32;
        *weekday = format_localized(&fields, c"%a")?;
    }
    Some((title, weekdays))
}

/// Calendar month title and Monday-first weekday headers honoring Rhyven's configured language.
pub(crate) fn calendar_labels_in(
    language: crate::shared::i18n::Language,
    year: i32,
    month: u8,
) -> Option<(String, [String; 7])> {
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    match language {
        crate::shared::i18n::Language::Es => {
            crate::shared::i18n::spanish_calendar_labels(year, month)
        }
        crate::shared::i18n::Language::En => calendar_labels(year, month),
    }
}

/// Converts epoch seconds to local fields, or `None` when the system cannot.
pub(crate) fn local_time(unix_seconds: u64) -> Option<LocalTime> {
    let fields = local_fields(unix_seconds)?;
    Some(LocalTime {
        year: fields.year.checked_add(1900)?,
        hour: u8::try_from(fields.hour).ok()?,
        minute: u8::try_from(fields.min).ok()?,
        // A leap second reports 60, which is valid and must not throw the whole conversion away.
        second: u8::try_from(fields.sec).ok()?,
        // `struct tm` counts months from zero; every calendar a user reads counts from one.
        month: u8::try_from(fields.mon).ok()?.saturating_add(1),
        day: u8::try_from(fields.mday).ok()?,
    })
}

/// The date written out the way the user's language writes it: weekday, day, month and year,
/// with the names the system locale carries — `miércoles, 2 septiembre 2026` under Spanish,
/// `Wednesday, 2 September 2026` under English. `None` when the system cannot convert the
/// instant or the locale produces nothing.
///
/// The bar keeps its numeric date because a module's width must not move with the month; a
/// lock screen has the whole output and can afford the words. Formatting uses a dedicated
/// `LC_TIME` `locale_t` via `newlocale`/`strftime_l` instead of mutating the process-global
/// locale with `setlocale`, keeping concurrent worker threads and other categories (`LC_NUMERIC`)
/// untouched.
pub(crate) fn long_date(unix_seconds: u64) -> Option<String> {
    let fields = local_fields(unix_seconds)?;
    format_localized(&fields, c"%A, %-d %B %Y")
}

/// Long lock-screen date honoring Rhyven's configured interface language.
pub(crate) fn long_date_in(
    language: crate::shared::i18n::Language,
    unix_seconds: u64,
) -> Option<String> {
    match language {
        crate::shared::i18n::Language::Es => {
            let fields = local_fields(unix_seconds)?;
            let year = fields.year.checked_add(1900)?;
            let month = u8::try_from(fields.mon).ok()?.saturating_add(1);
            let day = u8::try_from(fields.mday).ok()?;
            crate::shared::i18n::spanish_long_date(year, month, day, fields.wday)
        }
        crate::shared::i18n::Language::En => long_date(unix_seconds),
    }
}

/// Immutable POSIX `locale_t` handle scoped to `LC_TIME`.
struct TimeLocale(*mut c_void);

// SAFETY: A `locale_t` created once by `newlocale`, never freed for the lifetime of the process,
// and only passed read-only to `strftime_l` is safe to share across threads.
unsafe impl Send for TimeLocale {}
unsafe impl Sync for TimeLocale {}

fn time_locale() -> Option<*mut c_void> {
    static LOCALE: OnceLock<Option<TimeLocale>> = OnceLock::new();
    LOCALE
        .get_or_init(|| {
            // SAFETY: `""` resolves the environment's `LC_TIME` into a fresh `locale_t` without
            // mutating process-global state; null base defaults all other categories to `"C"`.
            let handle = unsafe { newlocale(LC_TIME_MASK, c"".as_ptr(), ptr::null_mut()) };
            let handle = if handle.is_null() {
                // SAFETY: `"C"` is always a valid POSIX locale fallback.
                unsafe { newlocale(LC_TIME_MASK, c"C".as_ptr(), ptr::null_mut()) }
            } else {
                handle
            };
            (!handle.is_null()).then_some(TimeLocale(handle))
        })
        .as_ref()
        .map(|locale| locale.0)
}

fn format_localized(fields: &Tm, format: &CStr) -> Option<String> {
    let locale = time_locale()?;
    let mut buffer = [0_u8; LONG_DATE_LIMIT];
    // SAFETY: `buffer` is writable for its declared length, `format` is NUL-terminated, `fields`
    // is a live `struct tm`, and `locale` is a live `'static` `locale_t` handle.
    let written = unsafe {
        strftime_l(
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            format.as_ptr(),
            fields,
            locale,
        )
    };
    if written == 0 || written >= buffer.len() {
        return None;
    }
    let text = String::from_utf8_lossy(&buffer[..written]).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

/// How long ago something happened, in the compact form a notification header shows.
///
/// The slot is fixed width, so the answer is one unit and never a phrase: a card whose header
/// grew from `now` to `about 3 minutes ago` would reflow every minute. A receipt stamped in the
/// future — a clock correction, a record restored from disk — reads as `now` rather than a
/// negative age, because the alternative is showing the user a lie with a minus sign.
#[cfg(test)]
pub(crate) fn relative_age(now_unix: u64, received_unix: u64) -> String {
    let elapsed = now_unix.saturating_sub(received_unix);
    match elapsed {
        0..MINUTE => "now".to_owned(),
        MINUTE..HOUR => format!("{}m", elapsed / MINUTE),
        HOUR..DAY => format!("{}h", elapsed / HOUR),
        DAY..WEEK => format!("{}d", elapsed / DAY),
        _ => format!("{}w", elapsed / WEEK),
    }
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
    fn an_age_reports_one_unit_and_never_a_phrase() {
        let at = |seconds: u64| relative_age(1_000_000 + seconds, 1_000_000);

        assert_eq!(at(0), "now");
        assert_eq!(at(59), "now");
        assert_eq!(at(60), "1m");
        assert_eq!(at(90), "1m");
        assert_eq!(at(59 * 60), "59m");
        assert_eq!(at(60 * 60), "1h");
        assert_eq!(at(23 * 3600), "23h");
        assert_eq!(at(24 * 3600), "1d");
        assert_eq!(at(6 * 86_400), "6d");
        assert_eq!(at(7 * 86_400), "1w");
        assert_eq!(at(52 * 7 * 86_400), "52w");
        // A fixed-width slot cannot afford a header that reflows as the wording grows.
        for seconds in [0_u64, 61, 3_601, 90_000, 700_000, 40_000_000] {
            assert!(relative_age(1_000_000 + seconds, 1_000_000).len() <= 4);
        }
    }

    #[test]
    fn a_receipt_stamped_in_the_future_reads_as_now() {
        // Clock corrections and restored records both produce one; a negative age would be a lie
        // with a minus sign in front of it.
        assert_eq!(relative_age(1_000, 2_000), "now");
        assert_eq!(relative_age(0, u64::MAX), "now");
    }

    #[test]
    fn the_display_format_is_always_five_characters() {
        let at = |hour, minute, second| LocalTime {
            year: 2026,
            hour,
            minute,
            second,
            month: 1,
            day: 1,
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

    #[test]
    fn the_date_is_fixed_width_and_locale_free() {
        let on = |month, day| LocalTime {
            year: 2026,
            hour: 0,
            minute: 0,
            second: 0,
            month,
            day,
        };

        assert_eq!(on(1, 1).to_month_day(), "01-01");
        assert_eq!(on(8, 12).to_month_day(), "08-12");
        assert_eq!(on(12, 31).to_month_day(), "12-31");
        // Numeric in every month, so the module never resizes as the calendar advances and never
        // depends on a translated month name.
        for month in 1..=12_u8 {
            for day in [1_u8, 9, 10, 31] {
                assert_eq!(on(month, day).to_month_day().len(), 5);
            }
        }
    }

    /// The words are the locale's and cannot be asserted; the digits are the calendar's and
    /// can. Whatever zone and language the test runs under, the day and the year are in there.
    #[test]
    fn the_long_date_carries_the_day_and_the_year_in_digits() {
        let converted = local_time(1_700_000_000).expect("a valid epoch converts");
        let text = long_date(1_700_000_000).expect("a long date formats");

        assert!(text.contains("2023"), "{text}");
        assert!(text.contains(&converted.day.to_string()), "{text}");
        // Weekday, then the rest: a comma separates the two halves in every locale glibc ships.
        assert!(text.contains(", "), "{text}");
        assert!(!text.starts_with(' '));
        // Never zero-padded: the day reads `2`, not `02`, the way a sentence would say it.
        assert!(!text.contains(" 0"), "{text}");
    }

    #[test]
    fn the_long_date_refuses_what_the_platform_cannot_convert() {
        assert_eq!(long_date(u64::MAX), None);
    }

    #[test]
    fn a_converted_date_reports_a_one_based_month() {
        // Epoch itself: 1970-01-01 UTC. Whatever the machine's zone, the month must never read
        // as the zero `struct tm` actually stores.
        let converted = local_time(0).expect("the epoch converts");
        assert!((1..=12).contains(&converted.month));
        assert!((1..=31).contains(&converted.day));
    }

    #[test]
    fn concurrent_localized_formatting_is_consistent() {
        let expected_date = long_date(1_700_000_000).expect("long date formats");
        let expected_calendar = calendar_labels(2026, 1).expect("calendar labels format");
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let expected_date = expected_date.clone();
                let expected_calendar = expected_calendar.clone();
                std::thread::spawn(move || {
                    for _ in 0..32 {
                        assert_eq!(long_date(1_700_000_000).as_ref(), Some(&expected_date));
                        assert_eq!(calendar_labels(2026, 1).as_ref(), Some(&expected_calendar));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("formatting thread succeeds");
        }
    }

    #[test]
    fn formatting_uses_c_fallback_without_mutating_the_global_locale() {
        for lc_time in ["C", "rhyven_nonexistent_locale.UTF-8"] {
            let output =
                std::process::Command::new(std::env::current_exe().expect("test binary path"))
                    .args([
                        "--exact",
                        "platform::local_time::tests::locale_isolation_fixture",
                    ])
                    .env("RHYVEN_LOCAL_TIME_FIXTURE", "1")
                    .env("LC_ALL", "")
                    .env("LC_TIME", lc_time)
                    .output()
                    .expect("locale isolation fixture runs");
            assert!(
                output.status.success(),
                "locale isolation fixture failed for LC_TIME={lc_time}\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn locale_isolation_fixture() {
        if std::env::var_os("RHYVEN_LOCAL_TIME_FIXTURE").is_none() {
            return;
        }
        unsafe extern "C" {
            fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
        }
        const LC_TIME: c_int = 2;

        let (title, weekdays) = calendar_labels(2026, 1).expect("calendar formats");
        assert_eq!(title, "January 2026");
        assert_eq!(weekdays, ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]);
        assert!(long_date(1_700_000_000).is_some());

        // SAFETY: querying with NULL reads the process-global locale without mutating it.
        let global = unsafe { setlocale(LC_TIME, ptr::null()) };
        assert!(!global.is_null());
        // SAFETY: glibc returns a NUL-terminated locale name string.
        let global = unsafe { CStr::from_ptr(global) };
        assert_eq!(
            global.to_bytes(),
            b"C",
            "formatting must not mutate the process-global LC_TIME"
        );
    }
}
