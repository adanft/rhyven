//! The folders worth keeping one press away: the user's own, and the drives plugged in.
//!
//! The user's folders are named by `user-dirs.dirs`, read through GLib so a renamed or translated
//! one is found where the rest of the desktop finds it. Drives are read from the kernel's own mount
//! table, narrowed to the places a desktop mounts removable media.

use std::ffi::{CStr, OsStr, OsString, c_char, c_int};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Where removable media is mounted for a person rather than for the system.
const DRIVE_ROOTS: [&str; 3] = ["/run/media", "/media", "/mnt"];
/// A sidebar is a short list. Past this it is a second file listing.
const MAX_DRIVES: usize = 12;

#[link(name = "glib-2.0")]
unsafe extern "C" {
    /// Returns a string GLib owns, or null for a folder the user has not configured.
    fn g_get_user_special_dir(directory: c_int) -> *const c_char;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaceKind {
    Home,
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
    Drive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) kind: PlaceKind,
    pub(crate) path: PathBuf,
}

/// The user's home, or the root when the environment does not name one.
pub(crate) fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub(crate) fn discover() -> Vec<Place> {
    let home = home();
    let mut places = vec![Place {
        kind: PlaceKind::Home,
        path: home.clone(),
    }];
    // `GUserDirectory` values, which are part of GLib's stable ABI.
    for (directory, kind) in [
        (0, PlaceKind::Desktop),
        (2, PlaceKind::Downloads),
        (1, PlaceKind::Documents),
        (4, PlaceKind::Pictures),
        (3, PlaceKind::Music),
        (7, PlaceKind::Videos),
    ] {
        // SAFETY: the value is one GLib defines, and the borrowed string is copied at once.
        let path = unsafe {
            let path = g_get_user_special_dir(directory);
            if path.is_null() {
                continue;
            }
            PathBuf::from(OsStr::from_bytes(CStr::from_ptr(path).to_bytes()))
        };
        // A folder the user turned off is configured as the home directory itself.
        if path != home && path.is_dir() {
            places.push(Place { kind, path });
        }
    }
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    places.extend(drives(&mounts).into_iter().map(|path| Place {
        kind: PlaceKind::Drive,
        path,
    }));
    places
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
    fn a_sidebar_is_bounded_however_many_mounts_there_are() {
        let table: String = (0..50)
            .map(|index| format!("1 1 0:1 / /mnt/d{index} rw - x x rw\n"))
            .collect();
        assert_eq!(drives(&table).len(), MAX_DRIVES);
    }
}
