//! Bounded inotify hints for one directory.
//!
//! A hint, never an answer: what comes back says only that something under the directory moved,
//! and the caller re-reads whatever it actually cares about. That is what lets one watcher serve
//! a wallpaper gallery and a preference file without knowing anything about either.

use std::ffi::{CString, OsStr, OsString, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::descriptor::{CLOEXEC, NONBLOCK};

const IN_MODIFY: u32 = 0x0000_0002;
const IN_ATTRIB: u32 = 0x0000_0004;
const IN_CLOSE_WRITE: u32 = 0x0000_0008;
const IN_MOVED_FROM: u32 = 0x0000_0040;
const IN_MOVED_TO: u32 = 0x0000_0080;
const IN_CREATE: u32 = 0x0000_0100;
const IN_DELETE: u32 = 0x0000_0200;
const IN_DELETE_SELF: u32 = 0x0000_0400;
const IN_MOVE_SELF: u32 = 0x0000_0800;
const IN_UNMOUNT: u32 = 0x0000_2000;
const IN_Q_OVERFLOW: u32 = 0x0000_4000;
const IN_IGNORED: u32 = 0x0000_8000;
const CONTENT_MASK: u32 =
    IN_MODIFY | IN_ATTRIB | IN_CLOSE_WRITE | IN_MOVED_FROM | IN_MOVED_TO | IN_CREATE | IN_DELETE;
const INVALIDATION_MASK: u32 = IN_DELETE_SELF | IN_MOVE_SELF | IN_UNMOUNT | IN_IGNORED;
const PARENT_MASK: u32 = IN_MOVED_FROM | IN_MOVED_TO | IN_CREATE | IN_DELETE;
const EVENT_BUFFER_BYTES: usize = 16 * 1024;
const MAX_READS_PER_TURN: usize = 4;
const EVENT_HEADER_BYTES: usize = std::mem::size_of::<InotifyEvent>();

unsafe extern "C" {
    fn inotify_init1(flags: i32) -> i32;
    fn inotify_add_watch(fd: i32, pathname: *const i8, mask: u32) -> i32;
    fn inotify_rm_watch(fd: i32, wd: i32) -> i32;
    fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InotifyEvent {
    wd: i32,
    mask: u32,
    cookie: u32,
    len: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WatchDecision {
    pub(crate) rescan: bool,
    rearm: bool,
}

impl WatchDecision {
    fn merge(&mut self, other: Self) {
        self.rescan |= other.rescan;
        self.rearm |= other.rearm;
    }
}

/// Coalesces any number of hints into one bounded rescan deadline.
#[derive(Debug, Default)]
pub(crate) struct RefreshDebounce {
    deadline: Option<Duration>,
}

impl RefreshDebounce {
    pub(crate) const fn new() -> Self {
        Self { deadline: None }
    }

    pub(crate) fn hint(&mut self, now: Duration, delay: Duration) {
        if self.deadline.is_none() {
            self.deadline = Some(now.saturating_add(delay));
        }
    }

    pub(crate) fn timeout(&self, now: Duration) -> Option<Duration> {
        self.deadline.map(|deadline| deadline.saturating_sub(now))
    }

    pub(crate) fn take_due(&mut self, now: Duration) -> bool {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.deadline = None;
            true
        } else {
            false
        }
    }
}

/// Owns the target and parent watches on one nonblocking inotify descriptor.
pub(crate) struct DirectoryWatcher {
    fd: OwnedFd,
    directory: PathBuf,
    parent_entry: Option<OsString>,
    parent_watch: i32,
    directory_watch: i32,
}

impl DirectoryWatcher {
    pub(crate) fn open(directory: &Path) -> Result<Self, String> {
        if !directory.is_absolute() {
            return Err("watched directory must be an absolute path".into());
        }
        CString::new(directory.as_os_str().as_bytes())
            .map_err(|_| "watched directory contains a NUL byte")?;
        // SAFETY: inotify_init1 has no pointer arguments and returns a newly owned descriptor.
        let fd = unsafe { inotify_init1(CLOEXEC | NONBLOCK) };
        if fd < 0 {
            return Err(format!(
                "unable to watch a directory: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `fd` is a non-negative descriptor newly returned above.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut watcher = Self {
            fd,
            directory: directory.to_owned(),
            parent_entry: None,
            parent_watch: -1,
            directory_watch: -1,
        };
        watcher.refresh_watches();
        if watcher.parent_watch < 0 && watcher.directory_watch < 0 {
            return Err("unable to watch the directory or an existing ancestor".into());
        }
        Ok(watcher)
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub(crate) fn recover(&mut self) {
        self.refresh_watches();
    }

    /// Drains a fixed number of read batches and collapses every event into one decision.
    pub(crate) fn drain(&mut self) -> WatchDecision {
        let mut decision = WatchDecision::default();
        let mut buffer = [0_u8; EVENT_BUFFER_BYTES];
        for _ in 0..MAX_READS_PER_TURN {
            // SAFETY: `buffer` is writable for its full length and the descriptor is nonblocking.
            let count = unsafe { read(self.fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
            if count <= 0 {
                break;
            }
            let count = usize::try_from(count).unwrap_or_default();
            let mut offset: usize = 0;
            while offset.saturating_add(EVENT_HEADER_BYTES) <= count {
                // SAFETY: the header bytes are within the initialized prefix; unaligned reads are allowed.
                let event = unsafe {
                    std::ptr::read_unaligned(buffer.as_ptr().add(offset).cast::<InotifyEvent>())
                };
                let event_bytes = EVENT_HEADER_BYTES.saturating_add(event.len as usize);
                if event_bytes < EVENT_HEADER_BYTES || offset.saturating_add(event_bytes) > count {
                    decision.merge(WatchDecision {
                        rescan: true,
                        rearm: true,
                    });
                    break;
                }
                let name = event_name(&buffer[offset + EVENT_HEADER_BYTES..offset + event_bytes]);
                decision.merge(self.classify(event.wd, event.mask, name.as_deref()));
                offset += event_bytes;
            }
            if count < buffer.len() {
                break;
            }
        }
        if decision.rearm {
            self.refresh_watches();
        }
        decision
    }

    fn classify(&self, watch: i32, mask: u32, name: Option<&OsStr>) -> WatchDecision {
        if mask & IN_Q_OVERFLOW != 0 {
            return WatchDecision {
                rescan: true,
                rearm: true,
            };
        }
        if watch == self.directory_watch && mask & (CONTENT_MASK | INVALIDATION_MASK) != 0 {
            return WatchDecision {
                rescan: true,
                rearm: mask & INVALIDATION_MASK != 0,
            };
        }
        let target_changed = watch == self.parent_watch
            && mask & (PARENT_MASK | INVALIDATION_MASK) != 0
            && (mask & INVALIDATION_MASK != 0
                || name.is_some_and(|name| Some(name) == self.parent_entry.as_deref()));
        WatchDecision {
            rescan: target_changed,
            rearm: target_changed,
        }
    }

    fn refresh_watches(&mut self) {
        self.remove_watches();
        if let Some((watch, entry)) = nearest_parent_watch(self.fd(), &self.directory) {
            self.parent_watch = watch;
            self.parent_entry = Some(entry);
        }
        self.directory_watch =
            add_watch(self.fd(), &self.directory, CONTENT_MASK | INVALIDATION_MASK).unwrap_or(-1);
    }

    fn remove_watches(&mut self) {
        for watch in [self.directory_watch, self.parent_watch] {
            if watch >= 0 {
                // SAFETY: the watch belongs to this descriptor and is removed at most once here.
                let _ = unsafe { inotify_rm_watch(self.fd(), watch) };
            }
        }
        self.directory_watch = -1;
        self.parent_watch = -1;
        self.parent_entry = None;
    }
}

impl Drop for DirectoryWatcher {
    fn drop(&mut self) {
        self.remove_watches();
    }
}

fn add_watch(fd: RawFd, path: &Path, mask: u32) -> Option<i32> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is NUL-terminated for the call and `fd` is the live inotify descriptor.
    let watch = unsafe { inotify_add_watch(fd, path.as_ptr(), mask) };
    (watch >= 0).then_some(watch)
}

/// Watches the nearest existing ancestor and names the next component toward the target.
fn nearest_parent_watch(fd: RawFd, directory: &Path) -> Option<(i32, OsString)> {
    let mut entry = directory.file_name()?.to_owned();
    let mut parent = directory.parent()?;
    loop {
        if let Some(watch) = add_watch(fd, parent, PARENT_MASK | INVALIDATION_MASK) {
            return Some((watch, entry));
        }
        entry = parent.file_name()?.to_owned();
        parent = parent.parent()?;
    }
}

fn event_name(bytes: &[u8]) -> Option<OsString> {
    let length = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    (length > 0).then(|| OsString::from_vec(bytes[..length].to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::ffi::OsStringExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rhyven-directory-watch-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn drain_event_bytes(fd: RawFd) -> usize {
        let mut total = 0;
        let mut buffer = [0_u8; EVENT_BUFFER_BYTES];
        loop {
            // SAFETY: `buffer` is writable for its full length and `fd` is a live nonblocking
            // duplicate owned by the test.
            let count = unsafe { read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
            if count > 0 {
                total += usize::try_from(count).unwrap_or_default();
                continue;
            }
            assert_eq!(count, -1);
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
            return total;
        }
    }

    #[test]
    fn hints_coalesce_at_the_first_bounded_deadline() {
        let mut debounce = RefreshDebounce::default();
        debounce.hint(Duration::from_millis(10), Duration::from_millis(100));
        debounce.hint(Duration::from_millis(90), Duration::from_millis(100));

        assert_eq!(
            debounce.timeout(Duration::from_millis(100)),
            Some(Duration::from_millis(10))
        );
        assert!(!debounce.take_due(Duration::from_millis(109)));
        assert!(debounce.take_due(Duration::from_millis(110)));
        assert!(debounce.timeout(Duration::from_millis(110)).is_none());
    }

    #[test]
    fn create_remove_and_rename_events_request_one_rescan() {
        let root = temporary_directory("content-policy");
        let mut watcher = DirectoryWatcher::open(&root).unwrap();
        watcher.directory_watch = 7;

        let mut combined = WatchDecision::default();
        for mask in [IN_CREATE, IN_DELETE, IN_MOVED_FROM, IN_MOVED_TO] {
            combined.merge(watcher.classify(7, mask, Some(OsStr::new("image.png"))));
        }

        assert_eq!(
            combined,
            WatchDecision {
                rescan: true,
                rearm: false
            }
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_change_after_watch_installation_remains_queued_for_the_snapshot_reader() {
        let root = temporary_directory("watch-then-read");
        let mut watcher = DirectoryWatcher::open(&root).unwrap();

        fs::write(root.join("themes.json"), b"replacement").unwrap();

        assert!(watcher.drain().rescan);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn absent_ancestors_rearm_until_the_target_is_watched() {
        let root = temporary_directory("absent-target");
        let config = root.join("config");
        let target = config.join("rhyven");
        let mut watcher = DirectoryWatcher::open(&target).unwrap();

        assert!(!config.exists());
        assert!(watcher.parent_watch >= 0);
        assert_eq!(watcher.parent_entry.as_deref(), Some(OsStr::new("config")));
        assert_eq!(watcher.directory_watch, -1);

        fs::create_dir(&config).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(target.join("theme"), b"rose-pine\n").unwrap();
        fs::write(target.join("themes.json"), b"catalogue").unwrap();

        assert!(watcher.drain().rescan);
        assert!(watcher.directory_watch >= 0);
        assert_eq!(watcher.parent_entry.as_deref(), Some(OsStr::new("rhyven")));

        fs::write(target.join("theme"), b"rose-pine\n").unwrap();
        assert!(watcher.drain().rescan);
        drop(watcher);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unsafe_watch_paths_degrade_without_installing_a_watcher() {
        assert!(DirectoryWatcher::open(Path::new("relative/rhyven")).is_err());
        let unrepresentable =
            PathBuf::from(OsString::from_vec(b"/tmp/rhyven-invalid\0watch".to_vec()));
        assert!(DirectoryWatcher::open(&unrepresentable).is_err());
    }

    #[test]
    fn parent_rename_overflow_and_invalidation_rescan_and_rearm() {
        let parent = temporary_directory("invalidation-policy");
        let root = parent.join("Wallpapers");
        fs::create_dir(&root).unwrap();
        let mut watcher = DirectoryWatcher::open(&root).unwrap();
        watcher.parent_watch = 3;
        watcher.directory_watch = 4;

        for decision in [
            watcher.classify(3, IN_MOVED_TO, Some(OsStr::new("Wallpapers"))),
            watcher.classify(-1, IN_Q_OVERFLOW, None),
            watcher.classify(4, IN_IGNORED, None),
        ] {
            assert_eq!(
                decision,
                WatchDecision {
                    rescan: true,
                    rearm: true
                }
            );
        }
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn unrelated_parent_entries_do_not_rescan_the_gallery() {
        let parent = temporary_directory("unrelated-policy");
        let root = parent.join("Wallpapers");
        fs::create_dir(&root).unwrap();
        let mut watcher = DirectoryWatcher::open(&root).unwrap();
        watcher.parent_watch = 3;

        assert_eq!(
            watcher.classify(3, IN_CREATE, Some(OsStr::new("Pictures"))),
            WatchDecision::default()
        );
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn drop_removes_watches_from_the_inotify_instance() {
        let root = temporary_directory("close");
        let watcher = DirectoryWatcher::open(&root).unwrap();
        let duplicate = watcher.fd.try_clone().unwrap();

        fs::write(root.join("before-drop"), b"before").unwrap();
        assert!(drain_event_bytes(duplicate.as_raw_fd()) > 0);

        drop(watcher);

        // Removing a watch emits IN_IGNORED; the duplicate keeps that same inotify instance alive.
        assert!(drain_event_bytes(duplicate.as_raw_fd()) > 0);
        fs::write(root.join("after-drop"), b"after").unwrap();
        assert_eq!(drain_event_bytes(duplicate.as_raw_fd()), 0);
        fs::remove_dir_all(root).unwrap();
    }
}
