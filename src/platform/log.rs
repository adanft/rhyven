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
//!
//! Beneath those sits [`Level::Debug`], which is off unless `RHYVEN_LOG_LEVEL=debug` asks for
//! it. That is not a retreat from the paragraph above: what is said unconditionally is still
//! only what a person can act on. Debug is the other thing a log is for — the surrounding
//! account that makes a failure legible when it does arrive, and the reason a level is worth
//! configuring at all is precisely that this one is off by default.
//!
//! Lines go to standard error and, once [`open_file`] has been called, to a file beneath the
//! state directory as well. Standard error is where a person running this from a terminal looks;
//! the file is where the lines survive when the compositor is the one that started us and our
//! output is its output. A shell that only reports to a descriptor nobody is reading is back to
//! having no log at all.

use super::descriptor::{APPEND, CREAT, RDONLY, WRONLY};
use crate::platform::local_time::local_time;
use crate::platform::secure_dir::{
    DirectoryAccess, open_child, open_or_create_directory, rename_child,
};
use crate::platform::state_dir::{APPLICATION_DIRECTORY, open_state_home, resolve_state_root};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The file lines are appended to, and the name it is rotated to once it is full.
const LOG_NAME: &str = "rhyven.log";
const ROTATED_NAME: &str = "rhyven.log.1";
/// How large the live file may grow before it becomes the rotated one. Two files of this size is
/// the whole cost of the feature on disk, which is the point: a log that can grow without bound
/// is a log that eventually fills somebody's home directory to report that something is wrong.
const SIZE_LIMIT: u64 = 1024 * 1024;

/// How long an operation may take before it is worth a line, and before it is worth one whether
/// anybody asked or not.
///
/// The lower figure is a shell's own budget: a frame at sixty hertz is sixteen milliseconds, so
/// fifty is already three of them and something a person would feel. The upper one is not a
/// budget at all — a second is long past anything this shell does on purpose, and a report of it
/// is a report of a fault.
const SLOW_DEBUG: Duration = Duration::from_millis(50);
const SLOW_UNCONDITIONAL: Duration = Duration::from_secs(1);

/// Reports an operation that took too long, at the level its duration earns.
///
/// This exists because of an afternoon spent proving by hand that the event loop had stopped:
/// seventy seconds of no wakeups, established with `/proc` counters, against a log that had
/// nothing to say. The thing that stopped it was one call inside a swap. A shell that timed its
/// own swaps would have said `render.swap took 4300ms` on the first one, and the afternoon would
/// have been ten seconds.
///
/// Which is why the upper threshold is not a debug line. Debug is off, and a fault nobody had
/// the foresight to turn logging on for is exactly the fault this is for.
pub(crate) fn slow(key: &'static str, elapsed: Duration, detail: &str) {
    let Some(level) = slow_level(elapsed) else {
        return;
    };
    if level == Level::State && !admit_slow(elapsed_millis()) {
        return;
    }
    line(
        level,
        key,
        &format!("took {}ms{detail}", elapsed.as_millis()),
    );
}

/// What a duration earns, kept separate from reporting it so the thresholds can be pinned
/// without a clock or an output to capture.
const fn slow_level(elapsed: Duration) -> Option<Level> {
    if elapsed.as_millis() >= SLOW_UNCONDITIONAL.as_millis() {
        Some(Level::State)
    } else if elapsed.as_millis() >= SLOW_DEBUG.as_millis() {
        Some(Level::Debug)
    } else {
        None
    }
}

/// Whether an unconditional slow report may speak now.
///
/// One timestamp for all of them, compared and swapped rather than locked, because the callers
/// that most need this are inside rendering and a lock there is the class of bug this whole
/// function exists to have caught. The cost of one timestamp instead of one per key is that a
/// repeating slow operation can mask a different one for an interval; the cost of a lock is the
/// event loop.
static LAST_SLOW: AtomicU64 = AtomicU64::new(0);

fn admit_slow(now: u64) -> bool {
    let interval = Log::INTERVAL.as_millis() as u64;
    let last = LAST_SLOW.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < interval {
        return false;
    }
    LAST_SLOW
        .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
}

/// Milliseconds since the first call, which is all a rate limit needs and the only monotonic
/// reading that fits in an integer nothing has to lock.
fn elapsed_millis() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    // Never zero, so a first report is not mistaken for no report having happened.
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// What asks for the level below the unconditional two.
const LEVEL_ENV: &str = "RHYVEN_LOG_LEVEL";

/// Whether debug lines are printed. Read once, because a level that could change mid-run would
/// make two halves of one investigation disagree about what was worth recording.
static DEBUG: OnceLock<bool> = OnceLock::new();

pub(crate) fn debug_enabled() -> bool {
    *DEBUG.get_or_init(|| debug_requested(std::env::var_os(LEVEL_ENV).as_deref()))
}

/// The decision alone, so it can be tested without an environment to mutate.
///
/// Only `debug` turns it on. An unrecognised value leaves it off rather than guessing, and says
/// so: somebody who wrote `verbose` and got silence deserves to be told why, not to conclude the
/// switch is broken and stop trusting it.
fn debug_requested(value: Option<&OsStr>) -> bool {
    let Some(value) = value.and_then(|value| value.to_str()) else {
        return false;
    };
    let value = value.trim();
    if value.eq_ignore_ascii_case("debug") {
        return true;
    }
    if !value.is_empty() {
        eprintln!(
            "rhyven {} error log.level: {LEVEL_ENV}={value} is not a level this shell has; \
             only `debug` turns anything on",
            stamp()
        );
    }
    false
}

/// Live file sink retaining the owning state directory so long-running processes can rotate once
/// `rhyven.log` reaches [`SIZE_LIMIT`], not only on startup.
struct LogSink {
    directory: OwnedFd,
    file: File,
    written: u64,
}

impl LogSink {
    fn open_in(directory: OwnedFd) -> Result<Self, String> {
        let file = open_log_file_in(directory.as_raw_fd())?;
        let written = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        Ok(Self {
            directory,
            file,
            written,
        })
    }

    fn write_line(&mut self, bytes: &[u8]) {
        if self.written > 0 && self.written.saturating_add(bytes.len() as u64) > SIZE_LIMIT {
            self.rotate();
        }
        // Built whole and written once; a write that fails is dropped because there is nowhere
        // left to report the failure of the thing that reports failures.
        if self.file.write_all(bytes).is_ok() {
            self.written = self.written.saturating_add(bytes.len() as u64);
        }
    }

    fn rotate(&mut self) {
        let dirfd = self.directory.as_raw_fd();
        // A failed rotation is not a failed write: keep logging to the current file and wait
        // another `SIZE_LIMIT` bytes before retrying rather than hammering the filesystem on
        // every line.
        if rename_child(dirfd, LOG_NAME, ROTATED_NAME).is_err() {
            self.written = 0;
            return;
        }
        match open_child(dirfd, LOG_NAME, WRONLY | CREAT | APPEND, 0o600).map(File::from) {
            Ok(fresh) => {
                self.file = fresh;
                self.written = 0;
            }
            Err(_) => {
                self.written = 0;
            }
        }
    }
}

/// The opened log sink, or `None` when it could not be opened.
static FILE: OnceLock<Option<Mutex<LogSink>>> = OnceLock::new();

/// Opens the log file, rotating the previous one out of the way when it has grown past its
/// limit. Called once during startup.
///
/// A failure is reported to standard error and then forgotten. Losing the log is a degraded
/// diagnostic, not a reason to refuse to run a shell — and the process that would have to be
/// told about it is the one that just lost the way it tells anybody anything.
pub(crate) fn open_file() {
    FILE.get_or_init(|| match open_log_sink() {
        Ok(sink) => Some(Mutex::new(sink)),
        Err(error) => {
            eprintln!("rhyven {} error log.file: {error}", stamp());
            None
        }
    });
}

fn open_log_sink() -> Result<LogSink, String> {
    let state = open_state_home(resolve_state_root()?)?;
    let directory = open_or_create_directory(
        state.as_raw_fd(),
        APPLICATION_DIRECTORY,
        DirectoryAccess::Private,
    )?;
    LogSink::open_in(directory)
}

/// Opens the file inside an already-chosen directory, so callers and tests never have to mutate
/// the process environment to pick one.
fn open_log_file_in(directory: RawFd) -> Result<File, String> {
    let full = open_child(directory, LOG_NAME, RDONLY, 0)
        .ok()
        .and_then(|fd| File::from(fd).metadata().ok())
        .is_some_and(|metadata| metadata.len() >= SIZE_LIMIT);
    if full {
        // A failed rotation is not a failed open: the worst it costs is one oversized file, and
        // refusing to log at all because the old lines could not be moved aside would trade the
        // whole feature for the tidiness of its history.
        let _ = rename_child(directory, LOG_NAME, ROTATED_NAME);
    }
    open_child(directory, LOG_NAME, WRONLY | CREAT | APPEND, 0o600)
        .map(File::from)
        .map_err(|error| format!("unable to open {LOG_NAME}: {error}"))
}

/// What a line is about.
///
/// `Error` and `State` are unconditional, because a shell that could be told to stop reporting
/// what broke is a shell that will be, and then the report nobody turned back on is the one that
/// mattered. `Debug` is the level worth configuring: it is off, so turning it on is a decision
/// somebody makes while looking for something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    /// Something failed. The feature it belongs to is degraded or gone.
    Error,
    /// A feature became unavailable or came back. Useful for correlating, not a failure itself.
    State,
    /// What was happening around the other two. Printed only when asked for.
    Debug,
}

impl Level {
    const fn label(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::State => "state",
            Self::Debug => "debug",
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
/// startup checks and transitions that cannot repeat — and for debug narration, where the
/// repetition is the point: a stream that dropped its repeats would hide exactly the pattern
/// somebody turned it on to see. Everything else that can recur goes through [`Log`], so the two
/// never diverge in format.
pub(crate) fn line(level: Level, key: &'static str, message: &str) {
    // The one gate, so a direct caller and a rate-limited one cannot disagree about it.
    if level == Level::Debug && !debug_enabled() {
        return;
    }
    let line = format!("rhyven {} {} {key}: {message}\n", stamp(), level.label());
    eprint!("{line}");
    if let Some(Some(sink)) = FILE.get() {
        let mut sink = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sink.write_line(line.as_bytes());
    }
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
    use crate::platform::secure_dir::open_root_path;
    use std::fs;
    use std::io::Read;

    fn temporary_directory(label: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rhyven-log-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the test directory is creatable");
        root
    }

    fn opened(root: &std::path::Path) -> File {
        let directory = open_root_path(
            "TMPDIR",
            root.to_str().expect("utf-8 test path"),
            DirectoryAccess::Owned,
        )
        .expect("the test directory opens");
        open_log_file_in(directory.as_raw_fd()).expect("the log file opens")
    }

    fn contents(path: &std::path::Path) -> String {
        let mut text = String::new();
        fs::File::open(path)
            .expect("the file exists")
            .read_to_string(&mut text)
            .expect("the file is readable");
        text
    }

    #[test]
    fn a_duration_earns_its_level_at_the_thresholds_and_not_before() {
        assert_eq!(slow_level(Duration::from_millis(49)), None);
        assert_eq!(slow_level(SLOW_DEBUG), Some(Level::Debug));
        assert_eq!(slow_level(Duration::from_millis(999)), Some(Level::Debug));
        // A second is past anything this shell does on purpose, so it is reported whether or not
        // anybody had the foresight to turn debug on — which is the whole point of the level.
        assert_eq!(slow_level(SLOW_UNCONDITIONAL), Some(Level::State));
        assert_eq!(slow_level(Duration::from_secs(60)), Some(Level::State));
    }

    #[test]
    fn an_unconditional_slow_report_speaks_once_per_interval() {
        LAST_SLOW.store(0, Ordering::Relaxed);
        let interval = Log::INTERVAL.as_millis() as u64;

        assert!(admit_slow(1_000));
        // A fault that recurs every turn must not become the output.
        assert!(!admit_slow(1_000 + interval - 1));
        assert!(admit_slow(1_000 + interval));
        LAST_SLOW.store(0, Ordering::Relaxed);
    }

    #[test]
    fn only_the_word_debug_asks_for_the_level_below_the_unconditional_two() {
        assert!(debug_requested(Some(OsStr::new("debug"))));
        // Case and surrounding blanks are how a person types an environment variable, not a
        // different intent.
        assert!(debug_requested(Some(OsStr::new("DEBUG"))));
        assert!(debug_requested(Some(OsStr::new("  Debug  "))));
    }

    #[test]
    fn an_absent_or_unrecognised_level_leaves_debug_off() {
        assert!(!debug_requested(None));
        assert!(!debug_requested(Some(OsStr::new(""))));
        // Guessing that `verbose` or `trace` meant debug would make the switch mean whatever the
        // reader hoped, and the one value that works would stop being discoverable.
        assert!(!debug_requested(Some(OsStr::new("verbose"))));
        assert!(!debug_requested(Some(OsStr::new("trace"))));
        assert!(!debug_requested(Some(OsStr::new("error"))));
    }

    #[test]
    fn every_level_is_distinguishable_by_its_label() {
        let labels = [Level::Error, Level::State, Level::Debug].map(Level::label);
        assert_eq!(labels, ["error", "state", "debug"]);
    }

    #[test]
    fn a_second_run_appends_rather_than_starting_the_file_over() {
        let root = temporary_directory("append");

        let mut first = opened(&root);
        first
            .write_all(b"before\n")
            .expect("the first line is written");
        drop(first);
        let mut second = opened(&root);
        second
            .write_all(b"after\n")
            .expect("the second line is written");
        drop(second);

        // A restart that truncated would lose exactly the lines that explain why it restarted.
        assert_eq!(contents(&root.join(LOG_NAME)), "before\nafter\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_at_its_limit_is_rotated_and_the_next_one_starts_empty() {
        let root = temporary_directory("rotate");
        fs::write(root.join(LOG_NAME), vec![b'x'; SIZE_LIMIT as usize])
            .expect("the oversized file is written");

        let file = opened(&root);
        drop(file);

        assert_eq!(
            fs::metadata(root.join(LOG_NAME))
                .expect("a fresh file exists")
                .len(),
            0
        );
        assert_eq!(
            fs::metadata(root.join(ROTATED_NAME))
                .expect("the old file was kept")
                .len(),
            SIZE_LIMIT
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_below_its_limit_is_left_where_it_is() {
        let root = temporary_directory("keep");
        fs::write(root.join(LOG_NAME), vec![b'x'; (SIZE_LIMIT - 1) as usize])
            .expect("the file is written");

        let file = opened(&root);
        drop(file);

        // Rotating one byte early would halve how much history a person actually gets to read.
        assert!(!root.join(ROTATED_NAME).exists());
        assert_eq!(
            fs::metadata(root.join(LOG_NAME))
                .expect("the file is still there")
                .len(),
            SIZE_LIMIT - 1
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_long_running_sink_rotates_once_a_write_exceeds_the_limit() {
        let root = temporary_directory("live-rotate");
        fs::write(root.join(LOG_NAME), vec![b'x'; (SIZE_LIMIT - 4) as usize])
            .expect("the near-full file is written");

        let directory = open_root_path(
            "TMPDIR",
            root.to_str().expect("utf-8 test path"),
            DirectoryAccess::Owned,
        )
        .expect("the test directory opens");
        let mut sink = LogSink::open_in(directory).expect("the sink opens");
        // Fits within the remaining 4 bytes without rotating yet.
        sink.write_line(b"1234");
        assert!(!root.join(ROTATED_NAME).exists());
        // The next write would cross SIZE_LIMIT, so the sink rotates first and writes to a fresh file.
        sink.write_line(b"fresh\n");
        drop(sink);

        assert_eq!(
            fs::metadata(root.join(ROTATED_NAME))
                .expect("the rotated file exists")
                .len(),
            SIZE_LIMIT
        );
        assert_eq!(contents(&root.join(LOG_NAME)), "fresh\n");
        let _ = fs::remove_dir_all(&root);
    }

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
