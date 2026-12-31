//! The folders worth keeping one press away: the user's own, and the drives plugged in.
//!
//! The user's folders are the ones `user-dirs.dirs` names, read through GLib so a renamed or
//! translated one is found where the rest of the desktop finds it. One that points at the home
//! directory is one the user does without. Drives are read from the kernel's own mount
//! table, narrowed to the places a desktop mounts removable media.

use std::ffi::{CStr, OsStr, OsString, c_char, c_int};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Where removable media is mounted for a person rather than for the system.
const DRIVE_ROOTS: [&str; 3] = ["/run/media", "/media", "/mnt"];
/// A sidebar is a short list. Past this it is a second file listing.
const MAX_DRIVES: usize = 12;

/// The folders people go to, in the order they are listed, with their `GUserDirectory` values, which
/// are part of GLib's stable ABI.
const LISTED_FOLDERS: [(PlaceKind, c_int); 6] = [
    (PlaceKind::Desktop, 0),
    (PlaceKind::Downloads, 2),
    (PlaceKind::Documents, 1),
    (PlaceKind::Pictures, 4),
    (PlaceKind::Music, 3),
    (PlaceKind::Videos, 7),
];

#[link(name = "glib-2.0")]
unsafe extern "C" {
    /// Returns a string GLib owns, or null for a folder the user has not configured.
    fn g_get_user_special_dir(directory: c_int) -> *const c_char;
}

/// Somewhere a window can be. The trash is not a folder: it is gathered from every disk that has one,
/// and what is in it goes by other names than its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Location {
    Folder(PathBuf),
    Trash,
}

impl Location {
    pub(crate) fn folder(&self) -> Option<&Path> {
        match self {
            Self::Folder(path) => Some(path),
            Self::Trash => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaceKind {
    Home,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    Trash,
    Drive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) kind: PlaceKind,
    pub(crate) location: Location,
}

/// The user's home, or the root when the environment does not name one.
pub(crate) fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The sidebar: home, the user's folders that are there, the trash, and the drives.
pub(crate) fn discover() -> Vec<Place> {
    let home = home();
    let folders = LISTED_FOLDERS
        .into_iter()
        .filter_map(|(kind, directory)| Some((kind, configured(directory)?)))
        .filter(|(_, path)| is_in_use(path, &home));
    let drives = drives(&mounts())
        .into_iter()
        .map(|path| (PlaceKind::Drive, path));
    let folder = |(kind, path)| Place {
        kind,
        location: Location::Folder(path),
    };
    std::iter::once((PlaceKind::Home, home.clone()))
        .chain(folders)
        .map(folder)
        .chain(std::iter::once(Place {
            kind: PlaceKind::Trash,
            location: Location::Trash,
        }))
        .chain(drives.map(folder))
        .collect()
}

fn mounts() -> String {
    fs::read_to_string("/proc/self/mountinfo").unwrap_or_default()
}

/// Where every disk of this machine is mounted.
pub(super) fn disks() -> Vec<PathBuf> {
    disk_mounts(&mounts())
}

/// The mounts with a device behind them. That leaves out the kernel's own file systems, and network
/// ones, where only asking whether something exists can take for ever.
fn disk_mounts(mountinfo: &str) -> Vec<PathBuf> {
    let on_a_device = |line: &&str| {
        // After the separator come the type and the source.
        let source = line
            .split_once(" - ")
            .and_then(|(_, rest)| rest.split(' ').nth(1));
        source.is_some_and(|source| source.starts_with("/dev/"))
    };
    mountinfo
        .lines()
        .filter(on_a_device)
        .filter_map(|line| line.split(' ').nth(4).map(unescape))
        .collect()
}

/// The path the user's configuration gives a folder, if it gives one.
fn configured(directory: c_int) -> Option<PathBuf> {
    // SAFETY: every value passed is one GLib defines, and the borrowed string is copied at once.
    unsafe {
        let path = g_get_user_special_dir(directory);
        (!path.is_null()).then(|| PathBuf::from(OsStr::from_bytes(CStr::from_ptr(path).to_bytes())))
    }
}

/// Neither turned off nor gone. A missing folder is left out, never made.
fn is_in_use(folder: &Path, home: &Path) -> bool {
    folder != home && folder.is_dir()
}

/// Mount points under [`DRIVE_ROOTS`], in the order the kernel lists them.
///
/// Not checked for existence: a stalled network mount would stop whoever asked, and opening it
/// reports the same thing in the place that can say so.
fn drives(mountinfo: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for line in mountinfo.lines() {
        // The fifth field is the mount point.
        let Some(point) = line.split(' ').nth(4).map(unescape) else {
            continue;
        };
        let inside = DRIVE_ROOTS
            .iter()
            .any(|root| point.starts_with(root) && point != Path::new(root));
        if inside && !found.contains(&point) {
            found.push(point);
        }
        if found.len() == MAX_DRIVES {
            break;
        }
    }
    found
}

/// Undoes the kernel's octal escapes for the four characters that would break its own columns.
fn unescape(field: &str) -> PathBuf {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let octal = (bytes[at] == b'\\')
            .then(|| field.get(at + 1..at + 4))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let Some(byte) = octal {
            out.push(byte);
            at += 4;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_removable_mounts_are_drives_and_their_names_are_unescaped() {
        let table = "\
22 1 0:20 / / rw - btrfs /dev/sda2 rw
30 22 0:25 / /home rw - btrfs /dev/sda2 rw
41 22 8:17 / /run/media/user/My\\040Disk rw - vfat /dev/sdb1 rw
42 22 8:18 / /mnt rw - ext4 /dev/sdc1 rw
43 22 8:19 / /mnt/backup rw - ext4 /dev/sdc2 rw
44 22 8:19 / /mnt/backup rw - ext4 /dev/sdc2 rw
broken line
";
        assert_eq!(
            drives(table),
            [
                PathBuf::from("/run/media/user/My Disk"),
                PathBuf::from("/mnt/backup"),
            ]
        );
    }

    #[test]
    fn only_mounts_with_a_device_behind_them_are_disks() {
        let table = "\
22 1 0:20 / / rw shared:1 - btrfs /dev/sda2 rw
23 22 0:5 / /proc rw - proc proc rw
41 22 8:17 / /run/media/user/My\\040Disk rw - vfat /dev/sdb1 rw
45 22 0:50 / /mnt/far rw - nfs4 server:/export rw
broken line
";
        assert_eq!(
            disk_mounts(table),
            [PathBuf::from("/"), PathBuf::from("/run/media/user/My Disk")]
        );
    }

    #[test]
    fn a_folder_turned_off_or_gone_is_left_out_and_never_made() {
        let home = std::env::temp_dir().join(format!("rhyven-places-{}", std::process::id()));
        fs::create_dir_all(home.join("Descargas")).unwrap();
        assert!(is_in_use(&home.join("Descargas"), &home));
        assert!(!is_in_use(&home, &home), "pointed at home is turned off");
        assert!(!is_in_use(&home.join("Vídeos"), &home));
        assert!(!home.join("Vídeos").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_sidebar_is_bounded_however_many_mounts_there_are() {
        let table: String = (0..50)
            .map(|index| format!("1 1 0:1 / /mnt/d{index} rw - x x rw\n"))
            .collect();
        assert_eq!(drives(&table).len(), MAX_DRIVES);
    }
}
