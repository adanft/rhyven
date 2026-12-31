//! The desktop's trash: putting things in it, and knowing where they went so they can come back.
//!
//! GIO does the putting, by the freedesktop.org rules every other file manager follows, so what goes
//! in here is found there. It does not say under which name, and that is what undoing needs, so the
//! note it leaves beside each thing is read back.

use super::file_ops::Reason;
use super::gio;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A note is two short lines and a path.
const MAX_NOTE_BYTES: u64 = 32 * 1024;
/// File systems keep time more coarsely than the clock does.
const CLOCK_SLACK: Duration = Duration::from_secs(3);

/// Something in the trash, and where it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Trashed {
    pub(crate) original: PathBuf,
    pub(crate) file: PathBuf,
    note: PathBuf,
}

impl Trashed {
    /// Drops the note, once the thing itself is back.
    pub(crate) fn forget(&self) {
        let _ = fs::remove_file(&self.note);
    }

    #[cfg(test)]
    pub(crate) fn for_test(original: &Path, file: &Path) -> Self {
        Self {
            original: original.to_owned(),
            file: file.to_owned(),
            note: file.with_extension("note"),
        }
    }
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
    /// Each with what the paths in its notes are relative to, if anything.
    folders: Vec<(PathBuf, Option<PathBuf>)>,
    /// The thing's real path, its own last link apart, which is what a relative note is made from.
    real: PathBuf,
}

impl Places {
    fn holding(path: &Path) -> Option<Self> {
        let parent = fs::canonicalize(path.parent()?).ok()?;
        let mut folders = vec![(data_home()?.join("Trash"), None)];
        let device = fs::metadata(&parent).ok()?.dev();
        let top = parent
            .ancestors()
            .take_while(|above| fs::metadata(above).is_ok_and(|above| above.dev() == device))
            .last()?
            .to_owned();
        // SAFETY: takes nothing and cannot fail.
        let user = unsafe { getuid() };
        for name in [format!(".Trash/{user}"), format!(".Trash-{user}")] {
            folders.push((top.join(name), Some(top.clone())));
        }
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
        for (folder, top) in &self.folders {
            let notes = fs::read_dir(folder.join("info")).into_iter().flatten();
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
                let Some(from) = read_note(&note) else {
                    continue;
                };
                let from = top
                    .as_ref()
                    .map_or_else(|| from.clone(), |top| top.join(&from));
                let (Some(stem), true) = (note.file_stem(), from == original || from == self.real)
                else {
                    continue;
                };
                let file = folder.join("files").join(stem);
                let newer = found.as_ref().is_none_or(|(best, _)| written > *best);
                if newer && fs::symlink_metadata(&file).is_ok() {
                    found = Some((
                        written,
                        Trashed {
                            original: original.to_owned(),
                            file,
                            note,
                        },
                    ));
                }
            }
        }
        found.map(|(_, trashed)| trashed)
    }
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
    fs::File::open(note)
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
            folders: vec![(trash.clone(), None)],
            real: original.clone(),
        };
        let found = places.find(&original, SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(found.file, trash.join("files/año 100%.2.txt"));
        assert_eq!(found.original, original);

        // On a disk of its own the note is relative to the top of it.
        put("moved.txt", "sub/moved.txt");
        let places = Places {
            folders: vec![(trash, Some(root.clone()))],
            real: root.join("sub/moved.txt"),
        };
        let link = Path::new("/a/link/to/moved.txt");
        assert_eq!(
            places.find(link, SystemTime::UNIX_EPOCH).unwrap().original,
            link
        );
        assert!(places.find(link, SystemTime::now() + CLOCK_SLACK).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn escapes_that_are_not_escapes_are_left_alone() {
        assert_eq!(unescape(b"a%2Fb%zz%4"), "a/b%zz%4");
    }
}
