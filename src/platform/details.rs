//! Everything there is to say about some files, gathered away from the thread that draws.
//!
//! What a file is and who may do what with it is quick to say. How much a folder holds is not: every
//! file under it has to be looked at. The first is told at once and the second as it is counted, and
//! all of it stops as soon as nobody is looking.

use super::gio;
use super::secure_dir::effective_uid;
use super::wake::WakeChannel;
use std::collections::HashSet;
use std::fs;
use std::os::fd::RawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// How often a count under way is told.
const PACE: Duration = Duration::from_millis(100);

/// What one file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Details {
    /// What the desktop calls this kind of file, in the system's language.
    pub(crate) kind: Option<String>,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) created: Option<SystemTime>,
    /// Who may do what, in the nine bits of `chmod`. None for a link, which has none of its own.
    pub(crate) permissions: Option<u32>,
    /// Whether this user may change them.
    pub(crate) mine: bool,
}

/// What some files hold, as far as it has been counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Totals {
    pub(crate) bytes: u64,
    /// Files and folders, those asked about not counted.
    pub(crate) inside: u64,
    /// Something could not be looked into, so there is more than this.
    pub(crate) partial: bool,
    pub(crate) done: bool,
}

#[derive(Default)]
struct Found {
    details: Option<Details>,
    totals: Totals,
}

struct Shared {
    found: Mutex<Found>,
    stopped: AtomicBool,
    wake: WakeChannel,
}

/// One look at some files, for as long as somebody keeps this.
pub(crate) struct Inspection {
    shared: Arc<Shared>,
}

impl Inspection {
    /// Details are told only about one file: of several there is only the sum.
    pub(crate) fn start(paths: Vec<PathBuf>) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            found: Mutex::default(),
            stopped: AtomicBool::new(false),
            wake: WakeChannel::new().map_err(|error| format!("details {error}"))?,
        });
        let worker = Arc::clone(&shared);
        // Not joined: a disk that does not answer must not hold the window.
        thread::Builder::new()
            .name("rhyven-details".into())
            .spawn(move || inspect(&paths, &worker))
            .map_err(|error| format!("unable to look at files: {error}"))?;
        Ok(Self { shared })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.shared.wake.as_raw_fd()
    }

    pub(crate) fn latest(&self) -> (Option<Details>, Totals) {
        self.shared.wake.drain();
        self.shared
            .found
            .lock()
            .map_or((None, Totals::default()), |found| {
                (found.details.clone(), found.totals)
            })
    }
}

impl Drop for Inspection {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
    }
}

fn inspect(paths: &[PathBuf], shared: &Shared) {
    if let [path] = paths
        && let Some(details) = details(path)
    {
        tell(shared, |found| found.details = Some(details));
    }
    let mut told = Instant::now();
    let totals = count(paths, |totals| {
        if told.elapsed() >= PACE {
            told = Instant::now();
            tell(shared, |found| found.totals = totals);
        }
        !shared.stopped.load(Ordering::Acquire)
    });
    if let Some(totals) = totals {
        tell(shared, |found| found.totals = totals);
    }
}

fn tell(shared: &Shared, change: impl FnOnce(&mut Found)) {
    if let Ok(mut found) = shared.found.lock() {
        change(&mut found);
        shared.wake.signal();
    }
}

fn details(path: &Path) -> Option<Details> {
    let metadata = fs::symlink_metadata(path).ok()?;
    let user = effective_uid();
    Some(Details {
        kind: gio::kind(path),
        modified: metadata.modified().ok(),
        // Not every file system keeps it.
        created: metadata.created().ok(),
        permissions: (!metadata.is_symlink()).then(|| metadata.mode() & 0o777),
        mine: user == 0 || user == metadata.uid(),
    })
}

/// Adds up what `paths` hold, links as links. None once `go_on` says nobody is waiting.
fn count(paths: &[PathBuf], mut go_on: impl FnMut(Totals) -> bool) -> Option<Totals> {
    let mut totals = Totals::default();
    // A file with several names takes its room once.
    let mut linked: HashSet<(u64, u64)> = HashSet::new();
    // A list and not a call for each folder, so depth costs memory that is there to be had.
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut add = |path: PathBuf, totals: &mut Totals, folders: &mut Vec<PathBuf>| {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => folders.push(path),
            Ok(metadata) => {
                if metadata.nlink() < 2 || linked.insert((metadata.dev(), metadata.ino())) {
                    totals.bytes += metadata.len();
                }
            }
            Err(_) => totals.partial = true,
        }
    };
    for path in paths {
        add(path.clone(), &mut totals, &mut folders);
    }
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            totals.partial = true;
            continue;
        };
        for entry in entries.flatten() {
            totals.inside += 1;
            add(entry.path(), &mut totals, &mut folders);
            if totals.inside % 256 == 0 && !go_on(totals) {
                return None;
            }
        }
        if !go_on(totals) {
            return None;
        }
    }
    totals.done = true;
    Some(totals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("rhyven-details-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("a/deep")).unwrap();
        path
    }

    #[test]
    fn a_folder_holds_what_is_in_it_once_and_not_what_its_links_lead_to() {
        let root = scratch("count");
        fs::write(root.join("a/x"), [0; 100]).unwrap();
        fs::write(root.join("a/deep/y"), [0; 50]).unwrap();
        fs::hard_link(root.join("a/x"), root.join("a/again")).unwrap();
        fs::write(root.join("big"), [0; 5000]).unwrap();
        symlink("../big", root.join("a/link")).unwrap();
        let totals = count(&[root.join("a")], |_| true).unwrap();
        // The link takes the room of the path it holds.
        assert_eq!(totals.bytes, 100 + 50 + "../big".len() as u64);
        assert_eq!(
            (totals.inside, totals.partial, totals.done),
            (5, false, true)
        );

        let both = [root.join("a"), root.join("big")];
        assert_eq!(count(&both, |_| true).unwrap().bytes, totals.bytes + 5000);
        assert!(count(&both, |_| false).is_none(), "nobody is waiting");
        assert!(count(&[root.join("gone")], |_| true).unwrap().partial);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn one_file_is_described_and_its_wake_answered() {
        let root = scratch("one");
        let file = root.join("notes.txt");
        fs::write(&file, "hello").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let inspection = Inspection::start(vec![file.clone()]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let (details, totals) = loop {
            let (details, totals) = inspection.latest();
            if totals.done {
                break (details.unwrap(), totals);
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(totals.bytes, 5);
        assert_eq!(details.permissions, Some(0o640));
        assert!(details.mine && details.modified.is_some());

        symlink(&file, root.join("link")).unwrap();
        assert_eq!(
            super::details(&root.join("link")).unwrap().permissions,
            None
        );
        fs::remove_dir_all(root).unwrap();
    }
}
