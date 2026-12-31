//! The desktop's trash: putting things in it, what is in it, and where each thing came from.
//!
//! GIO does the putting, by the freedesktop.org rules every other file manager follows, so what goes
//! in here is found there. It does not say under which name, and that is what undoing needs, so the
//! note it leaves beside each thing is read back.
//!
//! What is in it is read here from the same folders: the one at home and the one each disk has. GIO
//! would answer that only where gvfs is running, and this shell does not need it to be.
//!
//! A [`Trashed`] can only be made here, from something found in one of those folders. That is what
//! lets the one operation that deletes for good take nothing else.

use super::file_ops::Reason;
use super::{descriptor, gio, places};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A note is two short lines and a path.
const MAX_NOTE_BYTES: u64 = 32 * 1024;
/// File systems keep time more coarsely than the clock does.
const CLOCK_SLACK: Duration = Duration::from_secs(3);

/// Something in the trash, and where it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Trashed {
    /// Absent where its note is gone, or names somewhere it cannot have been.
    pub(crate) original: Option<PathBuf>,
    pub(crate) file: PathBuf,
    note: PathBuf,
    /// What the note said when this was found.
    written: Option<PathBuf>,
}

impl Trashed {
    /// Drops the note, once the thing itself is back or gone.
    pub(crate) fn forget(&self) {
        let _ = fs::remove_file(&self.note);
    }

    /// Whether this is still what is there. Names in the trash are used again once they are free.
    pub(crate) fn is_current(&self) -> bool {
        fs::symlink_metadata(&self.file).is_ok() && read_note(&self.note) == self.written
    }

    /// The path that names it best: the one it had, or the one it has now.
    pub(crate) fn known_as(&self) -> &Path {
        self.original.as_deref().unwrap_or(&self.file)
    }

    #[cfg(test)]
    pub(crate) fn for_test(original: &Path, file: &Path) -> Self {
        Self {
            original: Some(original.to_owned()),
            file: file.to_owned(),
            note: file.with_extension("note"),
            written: None,
        }
    }
}

/// One of the folders the trash is made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Folder {
    path: PathBuf,
    /// The top of the disk it is on, which its notes are relative to. The one at home has none.
    top: Option<PathBuf>,
}

impl Folder {
    /// Where the things themselves are.
    pub(crate) fn files(&self) -> PathBuf {
        self.path.join("files")
    }

    /// What `file`, found in [`Self::files`], is.
    pub(crate) fn item(&self, file: PathBuf) -> Trashed {
        let mut note = file.file_name().unwrap_or_default().to_owned();
        note.push(".trashinfo");
        let note = self.path.join("info").join(note);
        let written = read_note(&note);
        Trashed {
            original: written.as_deref().and_then(|path| self.resolve(path)),
            file,
            note,
            written,
        }
    }

    /// The place a note names. The notes of a disk came with the disk, and one that points off it,
    /// or back up out of it, is not believed: restoring would write wherever it says.
    fn resolve(&self, written: &Path) -> Option<PathBuf> {
        let path = match &self.top {
            Some(top) => top.join(written),
            None => written.to_owned(),
        };
        let plain = path.is_absolute()
            && path.file_name().is_some()
            && !path.components().any(|part| part == Component::ParentDir);
        let inside = self.top.as_ref().is_none_or(|top| path.starts_with(top));
        (plain && inside).then_some(path)
    }

    #[cfg(test)]
    pub(crate) fn for_test(path: PathBuf) -> Self {
        Self { path, top: None }
    }
}

/// The trash folder at home, where nearly everything goes. A test build has none: it runs in its
/// developer's own session, and theirs is not to be looked through, let alone emptied.
pub(crate) fn at_home() -> Option<Folder> {
    let path = data_home().filter(|_| !cfg!(test))?.join("Trash");
    Some(Folder { path, top: None })
}

/// Every folder the user's trash is made of.
pub(crate) fn folders() -> Vec<Folder> {
    if cfg!(test) {
        return Vec::new();
    }
    let mut folders: Vec<Folder> = at_home().into_iter().collect();
    folders.extend(on_disks(&places::disks(), user()));
    folders
}

/// The trash folders the disks mounted at `tops` have for `user`.
fn on_disks(tops: &[PathBuf], user: u32) -> Vec<Folder> {
    // One disk can be mounted in several places.
    let mut seen = HashSet::new();
    tops.iter()
        .flat_map(|top| {
            names_on_disk(user).map(|name| Folder {
                path: top.join(name),
                top: Some(top.clone()),
            })
        })
        .filter(|folder| is_trustworthy(folder, user))
        .filter(|folder| {
            fs::metadata(&folder.path)
                .is_ok_and(|metadata| seen.insert((metadata.dev(), metadata.ino())))
        })
        .collect()
}

/// The two names a disk's trash can have, the first inside a folder everybody shares.
fn names_on_disk(user: u32) -> [String; 2] {
    [format!(".Trash/{user}"), format!(".Trash-{user}")]
}

/// Whether a folder on a disk is what it says. A disk can come from anybody, and a link in place of
/// any part of this would make emptying the trash delete whatever it points at.
fn is_trustworthy(folder: &Folder, user: u32) -> bool {
    let real = |path: &Path| fs::symlink_metadata(path).ok().filter(fs::Metadata::is_dir);
    let shared = folder
        .path
        .parent()
        .filter(|above| above.ends_with(".Trash"));
    // The one everybody shares has to keep them from each other's, which is what the sticky bit does.
    let sticky = |metadata: fs::Metadata| metadata.permissions().mode() & 0o1000 != 0;
    shared.is_none_or(|above| real(above).is_some_and(sticky))
        && real(&folder.path).is_some_and(|metadata| metadata.uid() == user)
        && real(&folder.files()).is_some()
        && real(&folder.path.join("info")).is_some()
}

/// Puts `path` in the trash. `Ok(None)` means it is there and nobody can say where, which makes it
/// something to restore from the trash itself rather than from here.
pub(crate) fn put(path: &Path) -> Result<Option<Trashed>, Reason> {
    let before = SystemTime::now()
        .checked_sub(CLOCK_SLACK)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let places = Places::holding(path);
    gio::trash(path).map_err(|error| match error {
        gio::TrashError::Unsupported => Reason::NoTrash,
        gio::TrashError::Denied => Reason::Denied,
        gio::TrashError::Missing => Reason::Missing,
        gio::TrashError::Failed(message) => Reason::Other(message),
    })?;
    Ok(places.and_then(|places| places.find(path, before)))
}

/// The trash folders something could go to, worked out while it is still where it was.
struct Places {
    folders: Vec<Folder>,
    /// The thing's real path, its own last link apart, which is what a relative note is made from.
    real: PathBuf,
}

impl Places {
    fn holding(path: &Path) -> Option<Self> {
        let parent = fs::canonicalize(path.parent()?).ok()?;
        let mut folders = vec![at_home()?];
        let device = fs::metadata(&parent).ok()?.dev();
        let top = parent
            .ancestors()
            .take_while(|above| fs::metadata(above).is_ok_and(|above| above.dev() == device))
            .last()?
            .to_owned();
        folders.extend(names_on_disk(user()).map(|name| Folder {
            path: top.join(name),
            top: Some(top.clone()),
        }));
        Some(Self {
            folders,
            real: parent.join(path.file_name()?),
        })
    }

    /// The newest thing put in any of them since `after` that came from `original`.
    fn find(&self, original: &Path, after: SystemTime) -> Option<Trashed> {
        let mut found: Option<(SystemTime, Trashed)> = None;
        // GIO keeps the name up to its first dot and numbers what follows, so only notes that start
        // like it can be its own. Looking at every one, for every file put in a full trash, is slow.
        let name = original.file_name()?.as_bytes();
        let start = name.split(|byte| *byte == b'.').next().unwrap_or(name);
        for folder in &self.folders {
            let notes = fs::read_dir(folder.path.join("info")).into_iter().flatten();
            let notes = notes
                .flatten()
                .filter(|note| note.file_name().as_bytes().starts_with(start));
            for note in notes.map(|entry| entry.path()) {
                let Some(written) = fs::symlink_metadata(&note)
                    .and_then(|metadata| metadata.modified())
                    .ok()
                    .filter(|written| *written >= after)
                else {
                    continue;
                };
                let Some(stem) = note.file_stem() else {
                    continue;
                };
                let item = folder.item(folder.files().join(stem));
                let from = item.original.as_deref();
                let newer = found.as_ref().is_none_or(|(best, _)| written > *best);
                if newer
                    && (from == Some(original) || from == Some(&self.real))
                    && item.is_current()
                {
                    // By the path it was asked for, which may go through a link the note does not.
                    let original = Some(original.to_owned());
                    found = Some((written, Trashed { original, ..item }));
                }
            }
        }
        found.map(|(_, trashed)| trashed)
    }
}

fn user() -> u32 {
    // SAFETY: takes nothing and cannot fail.
    unsafe { getuid() }
}

unsafe extern "C" {
    fn getuid() -> u32;
}

/// `XDG_DATA_HOME` as GLib reads it.
fn data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local/share"))
        })
}

/// The path a trash note names.
fn read_note(note: &Path) -> Option<PathBuf> {
    let mut text = Vec::new();
    // Not through a link, and not waiting on a pipe: a disk's notes are whatever came with it.
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(descriptor::NOFOLLOW | descriptor::NONBLOCK)
        .open(note)
        .ok()?
        .take(MAX_NOTE_BYTES)
        .read_to_end(&mut text)
        .ok()?;
    text.split(|byte| *byte == b'\n')
        .find_map(|line| line.strip_prefix(b"Path="))
        .map(|escaped| PathBuf::from(unescape(escaped)))
}

/// Undoes the percent-escapes of a trash note.
fn unescape(escaped: &[u8]) -> OsString {
    let mut out = Vec::with_capacity(escaped.len());
    let mut at = 0;
    while at < escaped.len() {
        let byte = (escaped[at] == b'%')
            .then(|| escaped.get(at + 1..at + 3))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        out.push(byte.unwrap_or(escaped[at]));
        at += if byte.is_some() { 3 } else { 1 };
    }
    OsString::from_vec(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_leads_back_to_the_newest_thing_from_the_same_place() {
        let root = std::env::temp_dir().join(format!("rhyven-trash-{}", std::process::id()));
        let trash = root.join("Trash");
        for folder in ["info", "files"] {
            fs::create_dir_all(trash.join(folder)).unwrap();
        }
        let original = root.join("año 100%.txt");
        let put = |name: &str, path: &str| {
            fs::write(trash.join("files").join(name), name).unwrap();
            fs::write(
                trash.join("info").join(format!("{name}.trashinfo")),
                format!("[Trash Info]\nPath={path}\nDeletionDate=2026-12-31T10:00:00\n"),
            )
            .unwrap();
        };
        let escaped = format!("{}/a%C3%B1o%20100%25.txt", root.display());
        put("año 100%.txt", &escaped);
        std::thread::sleep(Duration::from_millis(20));
        put("año 100%.2.txt", &escaped);
        put("other.txt", &format!("{}/other.txt", root.display()));

        let places = Places {
            folders: vec![Folder::for_test(trash.clone())],
            real: original.clone(),
        };
        let found = places.find(&original, SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(found.file, trash.join("files/año 100%.2.txt"));
        assert_eq!(found.original, Some(original));

        // On a disk of its own the note is relative to the top of it.
        put("moved.txt", "sub/moved.txt");
        let places = Places {
            folders: vec![Folder {
                path: trash,
                top: Some(root.clone()),
            }],
            real: root.join("sub/moved.txt"),
        };
        let link = Path::new("/a/link/to/moved.txt");
        assert_eq!(
            places.find(link, SystemTime::UNIX_EPOCH).unwrap().original,
            Some(link.to_owned())
        );
        assert!(places.find(link, SystemTime::now() + CLOCK_SLACK).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_disk_has_a_trash_only_where_nothing_in_it_leads_elsewhere() {
        let root = std::env::temp_dir().join(format!("rhyven-trash-disks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (user, precious) = (user(), root.join("precious"));
        for folder in ["files", "info"] {
            fs::create_dir_all(precious.join(folder)).unwrap();
        }
        let disk = |name: &str, trash: &str| {
            let top = root.join(name);
            for folder in ["files", "info"] {
                fs::create_dir_all(top.join(trash).join(folder)).unwrap();
            }
            top
        };
        let own = format!(".Trash-{user}");
        let shared = format!(".Trash/{user}");
        let link = std::os::unix::fs::symlink::<PathBuf, PathBuf>;

        let good = disk("good", &own);
        let linked = root.join("linked");
        fs::create_dir_all(&linked).unwrap();
        link(precious.clone(), linked.join(&own)).unwrap();
        let hollow = disk("hollow", &own);
        fs::remove_dir(hollow.join(&own).join("files")).unwrap();
        link(precious.clone(), hollow.join(&own).join("files")).unwrap();
        let open = disk("open", &shared);
        let sticky = disk("sticky", &shared);
        let mode = fs::Permissions::from_mode(0o1777);
        fs::set_permissions(sticky.join(".Trash"), mode).unwrap();
        let bare = root.clone();

        let tops = [
            good.clone(),
            good.clone(),
            linked,
            hollow,
            open,
            sticky.clone(),
            bare,
        ];
        let found: Vec<PathBuf> = on_disks(&tops, user)
            .into_iter()
            .map(|folder| folder.path)
            .collect();
        assert_eq!(found, [good.join(&own), sticky.join(&shared)]);
        assert!(on_disks(&tops, user + 1).is_empty(), "somebody else's");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_note_from_a_disk_is_believed_only_about_that_disk() {
        let disk = Folder {
            path: "/run/media/usb/.Trash-1000".into(),
            top: Some("/run/media/usb".into()),
        };
        let home = Folder::for_test("/home/me/.local/share/Trash".into());
        let on_disk = |path: &str| disk.resolve(Path::new(path));
        let at_home = |path: &str| home.resolve(Path::new(path));
        assert_eq!(on_disk("a/b.txt"), Some("/run/media/usb/a/b.txt".into()));
        assert_eq!(on_disk("/run/media/usb/b"), Some("/run/media/usb/b".into()));
        assert_eq!(on_disk("../../../home/me/.profile"), None);
        assert_eq!(on_disk("/home/me/.profile"), None);
        assert_eq!(at_home("/home/me/a"), Some("/home/me/a".into()));
        assert_eq!(at_home("a"), None, "relative to nothing");
        assert_eq!(at_home("/home/me/../you/a"), None);
    }

    #[test]
    fn a_name_used_again_is_not_the_same_thing() {
        let root = std::env::temp_dir().join(format!("rhyven-trash-again-{}", std::process::id()));
        for folder in ["info", "files"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let folder = Folder::for_test(root.clone());
        let file = folder.files().join("a.txt");
        let note = root.join("info/a.txt.trashinfo");
        fs::write(&file, "").unwrap();
        let orphan = folder.item(file.clone());
        assert_eq!(orphan.original, None);
        assert_eq!(orphan.known_as(), file);
        assert!(orphan.is_current());

        fs::write(&note, "[Trash Info]\nPath=/x/a.txt\n").unwrap();
        assert!(!orphan.is_current(), "it has a note now");
        let first = folder.item(file.clone());
        assert!(first.is_current());
        assert_eq!(first.known_as(), Path::new("/x/a.txt"));
        fs::write(&note, "[Trash Info]\nPath=/y/a.txt\n").unwrap();
        assert!(!first.is_current(), "another file under its name");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn escapes_that_are_not_escapes_are_left_alone() {
        assert_eq!(unescape(b"a%2Fb%zz%4"), "a/b%zz%4");
    }
}
