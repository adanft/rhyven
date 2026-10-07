//! System-tray items, read through the StatusNotifierItem protocol.
//!
//! Rhyven is always a host, and becomes the watcher when nobody else is one — see
//! [`super::tray_watcher`]. The functions here only ever read items and talk to them; who owns
//! the registry is that module's business.
//!
//! Icons resolve by name through the same icon machinery the launcher already uses. An item that
//! publishes only a pixmap over D-Bus is listed with a fallback glyph rather than dropped: the
//! user can still see that something is there and still click it, which is most of what a tray
//! is for.

use super::icon::{IconPixels, fit_rgba};
use super::system_bus::{Call, ImageArrayLimits, Property, SystemBus};

// A small tray slot needs neither desktop-sized artwork nor an unlimited size catalogue.
// Inspect only the first 16 candidates; skip invalid, oversized or over-budget entries, keeping
// any earlier admissible fallback. Copy at most 1 MiB per property, then convert only the winner.
const PIXMAP_LIMITS: ImageArrayLimits = ImageArrayLimits {
    candidates: 16,
    dimension: 256,
    bytes: 1024 * 1024,
};
// 64 pixels preserve a 16-logical-pixel icon through 4x scale. Higher scales may upscale.
const RETAINED_ICON_EDGE: u32 = 64;
// Local and remote watchers share this intake bound, independently of registration identity.
// Each snapshot retains at most 1 MiB of pixels plus 384 KiB of string contents (six fields per
// item, each <= 1 KiB), excluding fixed structs/allocator overhead. Count the prefix before
// filtering, so invalid entries cannot turn one refresh into an unbounded scan or bus workload.
// Oversized text is absent, not truncated into another identity/path; an absent Id omits the item.
const SNAPSHOT_ITEMS: usize = 64;
const ITEM_STRING_BYTES: usize = 1024;

const WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
/// The watcher's object path, and the interface it answers on. Exported because the runtime
/// subscribes to the signals this interface emits rather than asking it what changed.
pub(crate) const WATCHER_PATH: &str = "/StatusNotifierWatcher";
pub(crate) const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
pub(crate) const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";

/// The watcher property listing every registered item.
const REGISTERED_ITEMS: Property<'static> = Property {
    service: WATCHER_SERVICE,
    path: WATCHER_PATH,
    interface: WATCHER_INTERFACE,
    name: "RegisteredStatusNotifierItems",
};

/// What an item says about whether it wants attention.
///
/// `Passive` items are deliberately hidden. The specification means it as "running, but with
/// nothing to say", and a tray that showed every passive item would fill with icons the
/// applications themselves asked not to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemStatus {
    Active,
    Passive,
    NeedsAttention,
}

impl ItemStatus {
    fn parse(status: &str) -> Self {
        match status {
            "NeedsAttention" => Self::NeedsAttention,
            "Passive" => Self::Passive,
            // Anything else, including a malformed value, is treated as active: an item that
            // registered and then said something unrecognisable is still running.
            _ => Self::Active,
        }
    }

    pub(crate) const fn is_visible(self) -> bool {
        matches!(self, Self::Active | Self::NeedsAttention)
    }
}

/// Converts one `IconPixmap` entry into the pixels the renderer takes.
///
/// The tray publishes ARGB32 in network byte order, so the bytes arrive as A, R, G, B. The
/// renderer wants R, G, B, A. Nothing else about the buffer changes — no scaling, no
/// premultiplication — because both of those already belong to the renderer.
///
/// A buffer whose length disagrees with its stated size is refused rather than padded: a
/// truncated image drawn as if it were whole is a window of somebody else's memory.
pub(crate) fn pixmap_to_pixels(width: i32, height: i32, argb: &[u8]) -> Option<IconPixels> {
    let expected = pixmap_byte_len(width, height)?;
    if argb.len() != expected {
        return None;
    }
    let mut pixels = Vec::with_capacity(expected);
    for chunk in argb.as_chunks::<4>().0 {
        pixels.extend_from_slice(&[chunk[1], chunk[2], chunk[3], chunk[0]]);
    }
    Some(IconPixels {
        width,
        height,
        pixels,
    })
}

fn pixmap_byte_len(width: i32, height: i32) -> Option<usize> {
    if width <= 0 || height <= 0 {
        return None;
    }
    usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)
}

/// Picks the entry closest to the slot it will be drawn in, preferring one at least that large.
///
/// Upscaling a small icon is visibly worse than downscaling a large one, so a bigger candidate
/// wins over a nearer-but-smaller one. Applications commonly publish 16, 22, and 32 pixel
/// variants, and a bar slot sits between them.
pub(crate) fn best_pixmap(candidates: Vec<(i32, i32, Vec<u8>)>, target: i32) -> Option<IconPixels> {
    let (width, height, argb) = candidates
        .into_iter()
        .filter(|(w, h, bytes)| pixmap_byte_len(*w, *h) == Some(bytes.len()))
        .min_by_key(|(w, h, _)| {
            let size = (*w).max(*h);
            (size < target, size.abs_diff(target))
        })?;
    let image = pixmap_to_pixels(width, height, &argb)?;
    fit_rgba(
        width as u32,
        height as u32,
        image.pixels,
        RETAINED_ICON_EDGE,
    )
}

/// One tray item, resolved enough to draw and click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrayItem {
    /// The bus name that owns it, kept so a press can be sent back to the right application.
    pub service: String,
    pub path: String,
    /// The application's own identifier, used as a stable key and as a last-resort label.
    pub id: String,
    pub title: String,
    pub icon_name: Option<String>,
    /// Where the named icon lives, for applications that ship their own icons outside any
    /// installed theme — which is how most Electron applications and Steam publish theirs. A
    /// name without this is looked up in the installed themes as usual.
    pub icon_theme_path: Option<String>,
    /// The item's own pixels, for the applications that publish an image instead of a name.
    pub icon_pixels: Option<IconPixels>,
    /// Whether the item says its menu IS its interaction — `ItemIsMenu` in the specification.
    /// A left press on such an item opens the menu; activating it would do nothing.
    pub only_menu: bool,
    /// Whether the item publishes a menu at all. A right press on one that does not falls back
    /// to activation rather than opening an empty panel.
    pub has_menu: bool,
    pub status: ItemStatus,
}

/// Splits a watcher entry into the bus name and object path it names.
///
/// The specification lets an item register as either a bare bus name or `name/path`, and both
/// forms appear in the wild — Ayatana's items carry a path, KDE's often do not. A bare name means
/// the well-known default path.
pub(crate) fn split_entry(entry: &str) -> Option<(String, String)> {
    if entry.len() > ITEM_STRING_BYTES {
        return None;
    }
    let entry = entry.trim();
    if entry.is_empty() {
        return None;
    }
    match entry.find('/') {
        Some(index) => {
            let (service, path) = entry.split_at(index);
            (!service.is_empty()).then(|| (service.to_owned(), path.to_owned()))
        }
        None => Some((entry.to_owned(), "/StatusNotifierItem".to_owned())),
    }
}

/// Announces this process as a tray host.
///
/// Registering is what tells the watcher a tray exists at all: applications that started before
/// any host was present are told to publish themselves once one appears. Failure is ordinary —
/// most sessions run no watcher — and leaves the tray simply empty.
pub(crate) fn register_host(bus: &SystemBus, process_id: u32) -> bool {
    let name = format!("org.kde.StatusNotifierHost-{process_id}");
    bus.call(
        Call {
            service: WATCHER_SERVICE,
            path: WATCHER_PATH,
            interface: WATCHER_INTERFACE,
            method: "RegisterStatusNotifierHost",
        },
        SystemBus::string_argument(&name),
    )
}

/// Asks an item to do whatever it considers its primary action.
///
/// The coordinates are where the press landed on screen. The specification has applications use
/// them to place their own menus, so passing the real position is not decoration — an item given
/// zeroes would open its window in the corner of the display.
pub(crate) fn activate(bus: &SystemBus, item: &TrayItem, x: i32, y: i32) -> bool {
    bus.call(
        Call {
            service: &item.service,
            path: &item.path,
            interface: ITEM_INTERFACE,
            method: "Activate",
        },
        SystemBus::int_pair_argument(x, y),
    )
}

/// Asks an item for its secondary action — the middle button's meaning in the specification,
/// most often play/pause or a quick toggle the application chose.
pub(crate) fn secondary_activate(bus: &SystemBus, item: &TrayItem, x: i32, y: i32) -> bool {
    bus.call(
        Call {
            service: &item.service,
            path: &item.path,
            interface: ITEM_INTERFACE,
            method: "SecondaryActivate",
        },
        SystemBus::int_pair_argument(x, y),
    )
}

/// Reads the bounded visible prefix from a remote watcher, or nothing when none is running.
pub(crate) fn read(bus: &SystemBus) -> Vec<TrayItem> {
    read_entries(
        bus,
        &bus.string_array(REGISTERED_ITEMS, SNAPSHOT_ITEMS, ITEM_STRING_BYTES),
    )
}

/// Reads the bounded visible prefix from a caller-supplied entry list.
///
/// This is how the shell reads its *own* watcher: a synchronous property call to a name this
/// same thread answers for would wait on itself until the timeout, so the local watcher hands
/// its list over directly and only the items themselves are asked anything over the bus.
pub(crate) fn read_entries(bus: &SystemBus, entries: &[String]) -> Vec<TrayItem> {
    admitted_entries(entries)
        .filter_map(|(service, path)| read_item(bus, service, path))
        .filter(|item| item.status.is_visible())
        .collect()
}

fn admitted_entries(entries: &[String]) -> impl Iterator<Item = (String, String)> + '_ {
    entries
        .iter()
        .take(SNAPSHOT_ITEMS)
        .filter_map(|entry| split_entry(entry))
}

/// Whether some process already answers for the watcher name.
///
/// Asked of the daemon, never of the watcher: this is what decides whether registering as a
/// host is talking to somebody else or to ourselves.
pub(crate) fn watcher_present(bus: &SystemBus) -> bool {
    bus.call_reply(
        Call {
            service: "org.freedesktop.DBus",
            path: "/org/freedesktop/DBus",
            interface: "org.freedesktop.DBus",
            method: "NameHasOwner",
        },
        SystemBus::string_argument(WATCHER_SERVICE),
    )
    .and_then(|reply| reply.child(0))
    .and_then(|owned| owned.as_bool())
    .unwrap_or(false)
}

fn read_item(bus: &SystemBus, service: String, path: String) -> Option<TrayItem> {
    let property = |name: &'static str| Property {
        service: &service,
        path: &path,
        interface: ITEM_INTERFACE,
        name,
    };
    // The id is the one property every implementation actually provides, so an item without one
    // is not something this host can key, label, or meaningfully draw.
    let string = |name| bus.string_within(property(name), ITEM_STRING_BYTES);
    let id = string("Id")?;
    let mut item = TrayItem {
        status: string("Status").map_or(ItemStatus::Active, |status| ItemStatus::parse(&status)),
        title: string("Title").unwrap_or_default(),
        // Absent for items that publish a pixmap instead.
        icon_name: string("IconName").filter(|name| !name.is_empty()),
        icon_theme_path: string("IconThemePath").filter(|path| !path.is_empty()),
        // Filled below, and only when there is no name: a name goes through the icon theme,
        // which gives a sharper result at the size actually needed than a bundled bitmap.
        icon_pixels: None,
        only_menu: bus.bool(property("ItemIsMenu")).unwrap_or(false),
        // `/` is how several implementations spell "no menu", so it reads as absent here.
        has_menu: string("Menu").is_some_and(|path| !path.is_empty() && path != "/"),
        id,
        service,
        path,
    };
    if item.icon_name.is_none() {
        item.icon_pixels = best_pixmap(
            bus.image_array(
                Property {
                    service: &item.service,
                    path: &item.path,
                    interface: ITEM_INTERFACE,
                    name: "IconPixmap",
                },
                PIXMAP_LIMITS,
            ),
            ICON_SLOT,
        );
    }
    Some(item)
}

/// How large a tray icon is drawn in the bar, and therefore which published variant is chosen.
const ICON_SLOT: i32 = 16;

impl TrayItem {
    /// A stable key for this item across refreshes.
    ///
    /// The bus name alone is not stable — an application that restarts gets a new one — and the
    /// id alone is not unique, since two windows of the same application share it. Together they
    /// identify the item for as long as it exists, which is all a tray needs.
    pub(crate) fn key(&self) -> String {
        format!("{}{}", self.service, self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_may_or_may_not_carry_a_path() {
        // Ayatana's items carry one; KDE's often do not. Both forms appear in the wild.
        assert_eq!(
            split_entry(":1.5086/org/ayatana/NotificationItem/steam"),
            Some((
                ":1.5086".to_owned(),
                "/org/ayatana/NotificationItem/steam".to_owned()
            ))
        );
        assert_eq!(
            split_entry(":1.5068/StatusNotifierItem"),
            Some((":1.5068".to_owned(), "/StatusNotifierItem".to_owned()))
        );
        // A bare bus name means the well-known default path.
        assert_eq!(
            split_entry(":1.42"),
            Some((":1.42".to_owned(), "/StatusNotifierItem".to_owned()))
        );
    }

    #[test]
    fn a_malformed_entry_names_nothing() {
        assert!(split_entry("").is_none());
        assert!(split_entry("   ").is_none());
        // A path with no owner cannot be addressed.
        assert!(split_entry("/StatusNotifierItem").is_none());
    }

    #[test]
    fn passive_items_are_hidden_because_they_asked_to_be() {
        // The specification means Passive as "running, with nothing to say". A tray that showed
        // them would fill with icons the applications themselves asked not to show.
        assert!(!ItemStatus::parse("Passive").is_visible());
        assert!(ItemStatus::parse("Active").is_visible());
        assert!(ItemStatus::parse("NeedsAttention").is_visible());
    }

    #[test]
    fn an_unrecognised_status_still_counts_as_running() {
        // An item that registered and then said something malformed is still there.
        assert_eq!(ItemStatus::parse("nonsense"), ItemStatus::Active);
        assert_eq!(ItemStatus::parse(""), ItemStatus::Active);
    }

    fn item(service: &str, path: &str, id: &str, title: &str) -> TrayItem {
        TrayItem {
            service: service.to_owned(),
            path: path.to_owned(),
            id: id.to_owned(),
            title: title.to_owned(),
            icon_name: None,
            icon_theme_path: None,
            icon_pixels: None,
            only_menu: false,
            has_menu: false,
            status: ItemStatus::Active,
        }
    }

    #[test]
    fn a_pixmap_is_reordered_from_argb_to_what_the_renderer_takes() {
        // One opaque red pixel, as the tray publishes it: A, R, G, B.
        let argb = vec![0xff, 0xff, 0x00, 0x00];

        let pixels = pixmap_to_pixels(1, 1, &argb).expect("one pixel decodes");

        assert_eq!(pixels.width, 1);
        assert_eq!(pixels.height, 1);
        assert_eq!(pixels.pixels, vec![0xff, 0x00, 0x00, 0xff]);
    }

    #[test]
    fn a_buffer_that_disagrees_with_its_size_is_refused() {
        // A truncated image drawn as if it were whole is a window of somebody else's memory.
        assert!(pixmap_to_pixels(2, 2, &[0; 4]).is_none());
        assert!(pixmap_to_pixels(1, 1, &[0; 8]).is_none());
        assert!(pixmap_to_pixels(0, 0, &[]).is_none());
        assert!(pixmap_to_pixels(-1, 4, &[0; 16]).is_none());
    }

    #[test]
    fn a_tray_pixmap_is_retained_at_no_more_than_64_pixels_per_edge() {
        let chosen = best_pixmap(vec![(128, 64, vec![255; 128 * 64 * 4])], 16)
            .expect("an ordinary high-resolution icon");
        assert_eq!((chosen.width, chosen.height), (64, 32));
        assert_eq!(chosen.pixels.len(), 64 * 32 * 4);
    }

    #[test]
    fn oversized_watcher_entries_are_not_copied_into_snapshots() {
        assert!(split_entry(&"a".repeat(1025)).is_none());
        assert!(split_entry(&"a".repeat(1024)).is_some());
    }

    #[test]
    fn snapshot_admission_bounds_aggregate_pixels_and_entry_strings() {
        let entries = vec!["a".repeat(ITEM_STRING_BYTES); SNAPSHOT_ITEMS + 1];
        let admitted: Vec<_> = admitted_entries(&entries).collect();
        assert_eq!(admitted.len(), 64);
        let icon = best_pixmap(vec![square(128)], 16).unwrap();
        assert_eq!(admitted.len() * icon.pixels.len(), 1024 * 1024);
        assert!(
            admitted
                .iter()
                .all(|(service, path)| service.len() <= ITEM_STRING_BYTES
                    && path.len() <= ITEM_STRING_BYTES)
        );
        let mut invalid_prefix = vec![String::new(); SNAPSHOT_ITEMS];
        invalid_prefix.push(":1.1".into());
        assert_eq!(admitted_entries(&invalid_prefix).count(), 0);
    }

    #[test]
    fn selection_skips_malformed_images_and_keeps_the_first_equal_candidate() {
        let red = (1, 1, vec![255, 255, 0, 0]);
        let blue = (1, 1, vec![255, 0, 0, 255]);
        let chosen = best_pixmap(vec![(16, 16, vec![0]), red, blue], 16).unwrap();
        assert_eq!(chosen.pixels, [255, 0, 0, 255]);
        assert!(best_pixmap(vec![(i32::MAX, i32::MAX, vec![])], 16).is_none());
        assert_eq!(best_pixmap(vec![square(1)], i32::MIN).unwrap().width, 1);
    }

    /// A solid square of the given size, in the tray's own byte order.
    fn square(size: i32) -> (i32, i32, Vec<u8>) {
        let count = (size * size * 4) as usize;
        (size, size, vec![0xff; count])
    }

    #[test]
    fn a_bigger_icon_beats_a_nearer_smaller_one() {
        // Upscaling is visibly worse than downscaling, so 22 wins over 12 for a 16-pixel slot
        // even though 12 is closer.
        let chosen = best_pixmap(vec![square(12), square(22)], 16).expect("a candidate");

        assert_eq!(chosen.width, 22);
    }

    #[test]
    fn among_large_enough_icons_the_nearest_wins() {
        let chosen =
            best_pixmap(vec![square(64), square(22), square(32)], 16).expect("a candidate");

        assert_eq!(chosen.width, 22);
    }

    #[test]
    fn when_everything_is_too_small_the_largest_wins() {
        let chosen = best_pixmap(vec![square(8), square(12)], 16).expect("a candidate");

        assert_eq!(chosen.width, 12);
    }

    #[test]
    fn an_item_publishing_nothing_usable_has_no_pixels() {
        assert!(best_pixmap(Vec::new(), 16).is_none());
        // Every candidate malformed is the same as none at all.
        assert!(best_pixmap(vec![(4, 4, vec![0; 3])], 16).is_none());
    }

    #[test]
    fn two_windows_of_one_application_are_distinct_items() {
        // The id alone is not unique and the bus name alone is not stable; together they identify
        // an item for as long as it exists.
        let first = item(":1.1", "/StatusNotifierItem", "app", "App");
        let second = item(":1.2", "/StatusNotifierItem", "app", "App");

        assert_ne!(first.key(), second.key());
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;
    use crate::platform::system_bus::SystemBus;

    /// Reads whatever tray items this session actually has.
    ///
    /// Asserts nothing about them — a session may run no watcher and no tray application at all.
    /// What it proves is that the watcher lookup, the entry split, and the per-item property
    /// reads survive real data, which is the part no synthetic test can cover.
    #[test]
    #[ignore = "live session: reads the tray watcher on the session bus; cargo test -- --ignored"]
    fn reading_the_live_tray_does_not_crash() {
        let Some(bus) = SystemBus::connect_session() else {
            return;
        };
        for item in read(&bus) {
            println!(
                "tray item: id={:?} title={:?} icon={:?} pixels={:?} status={:?}",
                item.id,
                item.title,
                item.icon_name,
                item.icon_pixels
                    .as_ref()
                    .map(|pixels| (pixels.width, pixels.height)),
                item.status
            );
        }
    }
}
