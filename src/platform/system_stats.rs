//! CPU and memory pressure, read from the kernel's own counters in `/proc`.
//!
//! Neither figure has an event source: the kernel exposes counters, not notifications, so this is
//! the one place in Wayface that genuinely has to sample on a timer. Everything except the two
//! file reads is pure, so the arithmetic that turns counters into a percentage is testable
//! without a `/proc` at all.
//!
//! Both readings are whole percentages, because that is exactly what the bar draws. Keeping the
//! stored value at display precision is what lets [`SystemStats::adopt`] report "nothing
//! changed" and skip a redraw — a bar that repainted every second to draw the same `12%` would be
//! the defect the status bar plan already rejects for the clock.

use std::fs::read_to_string;

const PROC_STAT: &str = "/proc/stat";
const PROC_MEMINFO: &str = "/proc/meminfo";
const PROC_UPTIME: &str = "/proc/uptime";

/// How long the machine has been up, as a sentence.
///
/// Reads `/proc/uptime`, whose first field is seconds since boot as a float. Returns `None` when
/// the file cannot be read or parsed rather than guessing: a card that claimed the machine had
/// been up for no time at all would be stating something false, where showing nothing states
/// nothing.
pub(crate) fn uptime() -> Option<String> {
    Some(format_uptime(parse_uptime_seconds(
        &read_to_string(PROC_UPTIME).ok()?,
    )?))
}

/// The seconds-since-boot field of `/proc/uptime`.
fn parse_uptime_seconds(uptime: &str) -> Option<u64> {
    let seconds: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds as u64)
}

/// Days, hours and minutes, each named — and each always plural, the reference's own spelling.
///
/// Every unit is shown even at zero. "up 0 days, 5 hours, 21 minutes" reads as a machine that has
/// been on a while; dropping the leading zeros would make the sentence change shape as the
/// numbers grow, which is exactly what makes a value hard to read at a glance. "1 days" is what
/// the reference prints, and two shells reporting the same machine should say the same sentence.
fn format_uptime(seconds: u64) -> String {
    let minutes = seconds / 60;
    format!(
        "up {} days, {} hours, {} minutes",
        minutes / (60 * 24),
        minutes / 60 % 24,
        minutes % 60
    )
}

/// The two running totals a CPU percentage is derived from.
///
/// Absolute counters are meaningless on their own — they only ever grow. What matters is how much
/// each moved between two samples, which is why a single reading can never produce a percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CpuTotals {
    /// Every jiffy the kernel has accounted for, busy and idle alike.
    total: u64,
    /// The jiffies that were not work: idle plus iowait. A core waiting on disk is not a core
    /// doing something, and counting iowait as busy would show a saturated CPU during a large
    /// file copy.
    idle: u64,
}

/// Parses the aggregate `cpu ` line of `/proc/stat`.
///
/// Only the first line is read. The per-core `cpu0`, `cpu1`, ... lines below it sum to the same
/// totals, so reading them would cost more and answer the same question.
pub(crate) fn parse_cpu_totals(stat: &str) -> Option<CpuTotals> {
    let line = stat.lines().next()?;
    let mut fields = line.split_ascii_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    // Field order is fixed by the kernel: user, nice, system, idle, iowait, then more the newer
    // the kernel. Summing whatever is present keeps `total` correct on a kernel that adds one.
    let values: Vec<u64> = fields.map(|field| field.parse().unwrap_or(0)).collect();
    if values.len() < 5 {
        return None;
    }
    Some(CpuTotals {
        total: values.iter().copied().sum(),
        idle: values[3] + values[4],
    })
}

/// Memory in use as a whole percentage, from `MemTotal` and `MemAvailable`.
///
/// `MemAvailable` rather than `MemFree` on purpose: Linux deliberately spends idle memory on
/// cache, so `MemFree` on a healthy machine reads near zero and would show permanent pressure.
/// `MemAvailable` is the kernel's own estimate of what a new allocation could actually claim.
pub(crate) fn parse_memory_usage(meminfo: &str) -> Option<u8> {
    let mut total = 0_u64;
    let mut available = 0_u64;
    for line in meminfo.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let value = rest
            .split_ascii_whitespace()
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        match key {
            "MemTotal" => total = value,
            "MemAvailable" => available = value,
            _ => {}
        }
    }
    if total == 0 {
        return None;
    }
    Some(percentage(total.saturating_sub(available), total))
}

/// A share of a whole as a rounded percentage, clamped to a value a bar can actually draw.
fn percentage(part: u64, whole: u64) -> u8 {
    if whole == 0 {
        return 0;
    }
    // Rounded rather than truncated so a reading sits at the nearest whole percent, and computed
    // before the division so the rounding does not lose the fraction it needs.
    let scaled = part.saturating_mul(200) / whole;
    u8::try_from(scaled.div_ceil(2)).unwrap_or(100).min(100)
}

/// The latest CPU and memory readings, and the previous CPU counters they were derived from.
#[derive(Debug, Default)]
pub(crate) struct SystemStats {
    previous: Option<CpuTotals>,
    cpu: u8,
    memory: u8,
}

impl SystemStats {
    pub(crate) const fn cpu(&self) -> u8 {
        self.cpu
    }

    pub(crate) const fn memory(&self) -> u8 {
        self.memory
    }

    /// Reads both counters and folds them in. Returns whether either displayed reading changed,
    /// so a sample that lands on the same two percentages costs no redraw.
    ///
    /// A file that cannot be read reports zero rather than propagating an error: a missing
    /// `/proc` entry is a reason for a module to read empty, never a reason to stop the bar.
    pub(crate) fn sample(&mut self) -> bool {
        let stat = read_to_string(PROC_STAT).unwrap_or_default();
        let meminfo = read_to_string(PROC_MEMINFO).unwrap_or_default();
        self.adopt(&stat, &meminfo)
    }

    /// Folds one sample of both files in. Pure, so every path below is testable without `/proc`.
    ///
    /// The first sample can only record counters — a percentage needs two — so CPU stays at zero
    /// until the second. That is one second of reading `0%` at startup, which is honest: nothing
    /// has been measured yet.
    pub(crate) fn adopt(&mut self, stat: &str, meminfo: &str) -> bool {
        let cpu = match parse_cpu_totals(stat) {
            Some(current) => {
                let resolved = self
                    .previous
                    .and_then(|previous| busy_share(previous, current));
                self.previous = Some(current);
                // An unusable delta keeps the last reading rather than dropping to zero: counters
                // that did not move mean the CPU did not change, not that it went idle.
                resolved.unwrap_or(self.cpu)
            }
            None => {
                self.previous = None;
                0
            }
        };
        let memory = parse_memory_usage(meminfo).unwrap_or(0);

        if cpu == self.cpu && memory == self.memory {
            return false;
        }
        self.cpu = cpu;
        self.memory = memory;
        true
    }
}

/// The share of the interval between two samples that was not idle.
///
/// Returns `None` when the counters did not advance, or went backwards — which they do across a
/// suspend or a counter reset. A percentage derived from a negative interval is not a small
/// error, it is a meaningless one, so it is refused rather than clamped.
fn busy_share(previous: CpuTotals, current: CpuTotals) -> Option<u8> {
    let total = current.total.checked_sub(previous.total)?;
    let idle = current.idle.checked_sub(previous.idle)?;
    if total == 0 {
        return None;
    }
    Some(percentage(total.saturating_sub(idle), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_reads_the_first_field_and_ignores_the_rest() {
        // Two fields: seconds since boot, then idle seconds summed across cores. Only the first
        // is the machine's age; the second is larger than it on any multi-core box.
        assert_eq!(parse_uptime_seconds("19501.25 347595.69\n"), Some(19501));
        assert_eq!(parse_uptime_seconds("0.00 0.00"), Some(0));
        // Nothing to read is not zero seconds — a card showing "up 0 minutes" on a machine that
        // has been on all day would be stating something false.
        assert_eq!(parse_uptime_seconds(""), None);
        assert_eq!(parse_uptime_seconds("not-a-number 1"), None);
        assert_eq!(parse_uptime_seconds("-1.0 0"), None);
    }

    #[test]
    fn an_uptime_names_every_unit_even_at_zero() {
        // The sentence keeps its shape as the numbers grow, so the eye always finds each unit in
        // the same place.
        assert_eq!(format_uptime(0), "up 0 days, 0 hours, 0 minutes");
        assert_eq!(format_uptime(19501), "up 0 days, 5 hours, 25 minutes");
        assert_eq!(
            format_uptime(60 * 60 * 24 * 3 + 60 * 60 * 4 + 60 * 7),
            "up 3 days, 4 hours, 7 minutes"
        );
    }

    #[test]
    fn one_of_anything_stays_plural_like_the_reference() {
        // "1 days" is the reference's own spelling, and two shells reporting the same machine
        // should say the same sentence.
        assert_eq!(
            format_uptime(60 * 60 * 24 + 60 * 60 + 60),
            "up 1 days, 1 hours, 1 minutes"
        );
    }

    /// A `/proc/stat` whose aggregate line carries the given fields.
    fn stat(fields: &[u64]) -> String {
        let joined: Vec<String> = fields.iter().map(u64::to_string).collect();
        format!("cpu  {}\ncpu0 1 2 3 4 5\nintr 999\n", joined.join(" "))
    }

    fn meminfo(total: u64, available: u64) -> String {
        format!(
            "MemTotal:       {total} kB\nMemFree:        1000 kB\nMemAvailable:   {available} kB\n"
        )
    }

    #[test]
    fn the_aggregate_line_sums_every_field_and_counts_iowait_as_idle() {
        let parsed = parse_cpu_totals(&stat(&[10, 20, 30, 40, 50])).expect("aggregate line parses");

        assert_eq!(parsed.total, 150);
        // idle + iowait, not idle alone: a core waiting on disk is not a core doing work.
        assert_eq!(parsed.idle, 90);
    }

    #[test]
    fn a_kernel_that_adds_a_field_still_totals_correctly() {
        // Newer kernels append steal, guest, guest_nice. Summing what is present keeps the total
        // honest instead of silently ignoring the tail.
        let parsed = parse_cpu_totals(&stat(&[10, 20, 30, 40, 50, 60, 70])).expect("parses");

        assert_eq!(parsed.total, 280);
        assert_eq!(parsed.idle, 90);
    }

    #[test]
    fn a_stat_without_an_aggregate_line_is_refused() {
        assert!(parse_cpu_totals("").is_none());
        assert!(parse_cpu_totals("intr 1 2 3\ncpu 1 2 3 4 5").is_none());
        // Present but truncated: too few fields to locate idle and iowait at all.
        assert!(parse_cpu_totals("cpu 1 2 3").is_none());
        // `cpu0` is a per-core line, not the aggregate.
        assert!(parse_cpu_totals("cpu0 1 2 3 4 5").is_none());
    }

    #[test]
    fn memory_pressure_uses_available_not_free() {
        // A quarter of memory unavailable reads as 75% used, whatever MemFree happens to say.
        assert_eq!(parse_memory_usage(&meminfo(16_000, 4_000)), Some(75));
        assert_eq!(parse_memory_usage(&meminfo(16_000, 16_000)), Some(0));
        assert_eq!(parse_memory_usage(&meminfo(16_000, 0)), Some(100));
    }

    #[test]
    fn unusable_meminfo_is_refused_rather_than_reported_as_zero_pressure() {
        assert!(parse_memory_usage("").is_none());
        // No MemTotal means no denominator, and a made-up one would be a lie on screen.
        assert!(parse_memory_usage("MemAvailable: 500 kB\n").is_none());
        // MemTotal without MemAvailable is a machine using everything, which is a real reading.
        assert_eq!(parse_memory_usage("MemTotal: 1000 kB\n"), Some(100));
    }

    #[test]
    fn the_first_sample_cannot_produce_a_percentage() {
        let mut stats = SystemStats::default();

        // Memory is absolute and available immediately; CPU needs an interval and stays at zero.
        assert!(stats.adopt(&stat(&[10, 0, 10, 80, 0]), &meminfo(1000, 250)));
        assert_eq!(stats.cpu(), 0);
        assert_eq!(stats.memory(), 75);
    }

    #[test]
    fn the_second_sample_measures_the_interval_not_the_totals() {
        let mut stats = SystemStats::default();
        stats.adopt(&stat(&[10, 0, 10, 80, 0]), &meminfo(1000, 250));

        // 100 jiffies passed, 25 of them idle: 75% busy. The lifetime totals are irrelevant.
        stats.adopt(&stat(&[85, 0, 10, 105, 0]), &meminfo(1000, 250));

        assert_eq!(stats.cpu(), 75);
    }

    #[test]
    fn an_unchanged_sample_reports_no_redraw() {
        let mut stats = SystemStats::default();
        stats.adopt(&stat(&[10, 0, 10, 80, 0]), &meminfo(1000, 250));
        stats.adopt(&stat(&[85, 0, 10, 105, 0]), &meminfo(1000, 250));

        // The same busy share over the next interval draws exactly the same two numbers.
        let changed = stats.adopt(&stat(&[160, 0, 10, 130, 0]), &meminfo(1000, 250));

        assert_eq!(stats.cpu(), 75);
        assert!(!changed);
    }

    #[test]
    fn counters_going_backwards_keep_the_last_reading() {
        let mut stats = SystemStats::default();
        stats.adopt(&stat(&[10, 0, 10, 80, 0]), &meminfo(1000, 250));
        stats.adopt(&stat(&[85, 0, 10, 105, 0]), &meminfo(1000, 250));
        assert_eq!(stats.cpu(), 75);

        // A suspend or a counter reset rewinds the totals. A percentage from a negative interval
        // is meaningless, so the previous reading stands rather than dropping to a false zero.
        stats.adopt(&stat(&[1, 0, 1, 1, 0]), &meminfo(1000, 250));

        assert_eq!(stats.cpu(), 75);
    }

    #[test]
    fn an_unreadable_stat_reads_as_zero_and_rearms_cleanly() {
        let mut stats = SystemStats::default();
        stats.adopt(&stat(&[10, 0, 10, 80, 0]), &meminfo(1000, 250));
        stats.adopt(&stat(&[85, 0, 10, 105, 0]), &meminfo(1000, 250));

        // An empty read clears the baseline, so the next real sample starts a fresh interval
        // rather than measuring against counters from before the gap.
        stats.adopt("", "");
        assert_eq!(stats.cpu(), 0);
        assert_eq!(stats.memory(), 0);

        stats.adopt(&stat(&[100, 0, 10, 200, 0]), &meminfo(1000, 250));
        assert_eq!(stats.cpu(), 0);
        stats.adopt(&stat(&[150, 0, 10, 250, 0]), &meminfo(1000, 250));
        assert_eq!(stats.cpu(), 50);
    }

    #[test]
    fn a_percentage_never_leaves_the_range_a_bar_can_draw() {
        assert_eq!(percentage(0, 100), 0);
        assert_eq!(percentage(100, 100), 100);
        // Rounds to nearest rather than truncating.
        assert_eq!(percentage(1, 3), 33);
        assert_eq!(percentage(2, 3), 67);
        assert_eq!(percentage(5, 1000), 1);
        // Nonsense input clamps instead of wrapping into a wrong small number.
        assert_eq!(percentage(500, 100), 100);
        assert_eq!(percentage(1, 0), 0);
    }
}
