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
//! Beneath those sits [`Level::Debug`], which is off unless `WAYFACE_LOG_LEVEL=debug` asks for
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

use crate::platform::local_time::local_time;
use crate::platform::secure_dir::{
    DirectoryAccess, O_APPEND, O_CREAT, O_RDONLY, O_WRONLY, open_child, open_or_create_directory,
    rename_child,
};
use crate::platform::state_dir::{APPLICATION_DIRECTORY, open_state_home, resolve_state_root};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The file lines are appended to, and the name it is rotated to once it is full.
const LOG_NAME: &str = "wayface.log";
const ROTATED_NAME: &str = "wayface.log.1";
/// How large the live file may grow before it becomes the rotated one. Two files of this size is
/// the whole cost of the feature on disk, which is the point: a log that can grow without bound
/// is a log that eventually fills somebody's home directory to report that something is wrong.
const SIZE_LIMIT: u64 = 1024 * 1024;

/// What asks for the level below the unconditional two.
const LEVEL_ENV: &str = "WAYFACE_LOG_LEVEL";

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
            "wayface {} error log.level: {LEVEL_ENV}={value} is not a level this shell has; \
             only `debug` turns anything on",
            stamp()
        );
    }
    false
}

/// The opened file, or `None` when it could not be opened. Resolved once and never reopened.
///
/// Written through a shared reference from whatever thread has a line, which is safe because the
/// descriptor is `O_APPEND` and every line is handed to one `write_all`: the kernel places an
/// appending write at the end of the file as one act, so two threads cannot interleave halves of
/// two lines. Nothing here waits on a lock, which is what makes it callable from the event loop.
static FILE: OnceLock<Option<File>> = OnceLock::new();

/// Opens the log file, rotating the previous one out of the way when it has grown past its
/// limit. Called once during startup.
///
/// A failure is reported to standard error and then forgotten. Losing the log is a degraded
/// diagnostic, not a reason to refuse to run a shell — and the process that would have to be
/// told about it is the one that just lost the way it tells anybody anything.
pub(crate) fn open_file() {
    FILE.get_or_init(|| match open_log_file() {
        Ok(file) => Some(file),
        Err(error) => {
            eprintln!("wayface {} error log.file: {error}", stamp());
            None
        }
    });
}

fn open_log_file() -> Result<File, String> {
    let state = open_state_home(resolve_state_root()?)?;
    let directory = open_or_create_directory(
        state.as_raw_fd(),
        APPLICATION_DIRECTORY,
        DirectoryAccess::Private,
    )?;
    open_log_file_in(directory.as_raw_fd())
}

/// Opens the file inside an already-chosen directory, so callers and tests never have to mutate
/// the process environment to pick one.
fn open_log_file_in(directory: RawFd) -> Result<File, String> {
    let full = open_child(directory, LOG_NAME, O_RDONLY, 0)
        .ok()
        .and_then(|fd| File::from(fd).metadata().ok())
        .is_some_and(|metadata| metadata.len() >= SIZE_LIMIT);
    if full {
        // A failed rotation is not a failed open: the worst it costs is one oversized file, and
        // refusing to log at all because the old lines could not be moved aside would trade the
        // whole feature for the tidiness of its history.
        let _ = rename_child(directory, LOG_NAME, ROTATED_NAME);
    }
    open_child(directory, LOG_NAME, O_WRONLY | O_CREAT | O_APPEND, 0o600)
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
    let line = format!("wayface {} {} {key}: {message}\n", stamp(), level.label());
    eprint!("{line}");
    // Built whole and written once, so an appending write from another thread lands beside this
    // line rather than inside it. A write that fails is dropped: there is nowhere left to report
    // the failure of the thing that reports failures.
    if let Some(Some(file)) = FILE.get() {
        let _ = (&*file).write_all(line.as_bytes());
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
            "wayface-log-{label}-{}-{:?}",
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
