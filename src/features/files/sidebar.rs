//! The rows beside the listing: the user's places, and every drive, mounted or not.
//!
//! Places are read from the file system and drives come from the volume monitor. A mount both know
//! is one row, the monitor's, which has its real name and can be let go.

use crate::platform::drives::{Drive, DriveId};
use crate::platform::places::{Location, Place, PlaceKind};
use std::path::PathBuf;

/// A sidebar is a short list. Past this many drives it is a second file listing.
const MAX_DRIVES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) kind: PlaceKind,
    /// The name of a drive. Everything else goes by its folder's.
    pub(super) name: Option<String>,
    pub(super) leads: Leads,
    /// The drive to let go from here, where there is one.
    pub(super) eject: Option<DriveId>,
    /// Being mounted or let go right now.
    pub(super) busy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Leads {
    To(Location),
    /// Nowhere until it is mounted.
    Unmounted(DriveId),
}

/// What the rows are grouped under. Drives come last, so each group is one run of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Places,
    Devices,
}

impl Section {
    pub(super) const fn title(self) -> &'static str {
        match self {
            Self::Places => "Places",
            Self::Devices => "Devices",
        }
    }
}

impl Row {
    pub(super) fn section(&self) -> Section {
        match self.kind {
            PlaceKind::Drive => Section::Devices,
            _ => Section::Places,
        }
    }

    pub(super) fn is_at(&self, location: &Location) -> bool {
        matches!(&self.leads, Leads::To(to) if to == location)
    }
}

/// `busy` are the drives something has been asked of.
pub(super) fn rows(places: &[Place], drives: &[Drive], busy: &[DriveId]) -> Vec<Row> {
    let place = |place: &Place| Row {
        kind: place.kind,
        name: None,
        leads: Leads::To(place.location.clone()),
        eject: None,
        busy: false,
    };
    let known = |place: &&Place| {
        let folder = place.location.folder();
        drives
            .iter()
            .any(|drive| drive.mounted.as_deref() == folder)
    };
    let (other, mounts): (Vec<&Place>, Vec<&Place>) = places
        .iter()
        .partition(|place| place.kind != PlaceKind::Drive);
    let drives_rows = drives.iter().map(|drive| Row {
        kind: PlaceKind::Drive,
        name: Some(drive.name.clone()),
        leads: match &drive.mounted {
            Some(path) => Leads::To(Location::Folder(path.clone())),
            None => Leads::Unmounted(drive.id),
        },
        eject: drive.ejectable.then_some(drive.id),
        busy: busy.contains(&drive.id),
    });
    let unknown = mounts.into_iter().filter(|place| !known(place)).map(place);
    other
        .into_iter()
        .map(place)
        .chain(drives_rows.chain(unknown).take(MAX_DRIVES))
        .collect()
}

/// Where a folder's drive was, if `now` no longer has it there.
pub(super) fn lost_under(location: &Location, before: &[Drive], now: &[Drive]) -> Option<PathBuf> {
    let folder = location.folder()?;
    let mounted = |drives: &[Drive]| -> Vec<PathBuf> {
        let paths = drives.iter().filter_map(|drive| drive.mounted.clone());
        paths.filter(|path| folder.starts_with(path)).collect()
    };
    let now = mounted(now);
    mounted(before).into_iter().find(|path| !now.contains(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(id: usize, name: &str, mounted: Option<&str>) -> Drive {
        Drive {
            id: DriveId::for_test(id),
            name: name.into(),
            mounted: mounted.map(PathBuf::from),
            ejectable: mounted.is_some(),
        }
    }

    fn place(kind: PlaceKind, path: &str) -> Place {
        Place {
            kind,
            location: Location::Folder(path.into()),
        }
    }

    #[test]
    fn a_mount_known_twice_is_one_row_with_its_real_name() {
        let places = [
            place(PlaceKind::Home, "/home/me"),
            place(PlaceKind::Drive, "/run/media/me/A1B2"),
            place(PlaceKind::Drive, "/mnt/backup"),
        ];
        let drives = [
            drive(1, "Fotos", Some("/run/media/me/A1B2")),
            drive(2, "500 GB", None),
        ];
        let rows = rows(&places, &drives, &[DriveId::for_test(2)]);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1].name.as_deref(), Some("Fotos"));
        assert!(rows[1].is_at(&Location::Folder("/run/media/me/A1B2".into())));
        assert_eq!(rows[1].eject, Some(DriveId::for_test(1)));
        assert_eq!(rows[2].leads, Leads::Unmounted(DriveId::for_test(2)));
        assert_eq!((rows[2].eject, rows[2].busy), (None, true));
        assert!(rows[3].is_at(&Location::Folder("/mnt/backup".into())));
    }

    #[test]
    fn a_sidebar_is_bounded_however_many_mounts_there_are() {
        let mounts = (0..50).map(|index| place(PlaceKind::Drive, &format!("/mnt/d{index}")));
        let places: Vec<Place> = std::iter::once(place(PlaceKind::Home, "/home/me"))
            .chain(mounts)
            .collect();
        assert_eq!(rows(&places, &[], &[]).len(), 1 + MAX_DRIVES);
    }

    #[test]
    fn a_folder_is_lost_only_with_the_drive_it_is_on() {
        let before = [
            drive(1, "a", Some("/run/media/me/a")),
            drive(2, "b", Some("/run/media/me/b")),
        ];
        let now = [drive(1, "a", None), before[1].clone()];
        let lost = |path: &str| lost_under(&Location::Folder(path.into()), &before, &now);
        assert_eq!(lost("/run/media/me/a/deep"), Some("/run/media/me/a".into()));
        assert_eq!(lost("/run/media/me/a"), Some("/run/media/me/a".into()));
        assert_eq!(lost("/run/media/me/b/deep"), None);
        assert_eq!(lost("/run/media/me/ab"), None);
        assert_eq!(lost_under(&Location::Trash, &before, &now), None);
    }
}
