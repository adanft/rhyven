//! System-tray items, read through the StatusNotifierItem protocol.
//!
//! Wayface is a **host**, never the watcher. The watcher is the registry every tray application
//! talks to, and exactly one process may own it — so a shell that claimed it would fight whatever
//! else already had it, the same way two notification daemons fight. Without a watcher the tray
//! is feature-local unavailable and nothing else is affected.
//!
//! Icons resolve by name through the same icon machinery the launcher already uses. An item that
//! publishes only a pixmap over D-Bus is listed with a fallback glyph rather than dropped: the
//! user can still see that something is there and still click it, which is most of what a tray
//! is for.

use super::system_bus::{Call, Property, SystemBus};

const WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";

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
    pub status: ItemStatus,
}

/// Splits a watcher entry into the bus name and object path it names.
///
/// The specification lets an item register as either a bare bus name or `name/path`, and both
/// forms appear in the wild — Ayatana's items carry a path, KDE's often do not. A bare name means
/// the well-known default path.
pub(crate) fn split_entry(entry: &str) -> Option<(String, String)> {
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

/// Reads every visible tray item, or an empty list when no watcher is running.
pub(crate) fn read(bus: &SystemBus) -> Vec<TrayItem> {
    bus.string_array(REGISTERED_ITEMS)
        .iter()
        .filter_map(|entry| split_entry(entry))
        .filter_map(|(service, path)| read_item(bus, service, path))
        .filter(|item| item.status.is_visible())
        .collect()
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
    let id = bus.string(property("Id"))?;
    Some(TrayItem {
        status: bus
            .string(property("Status"))
            .map_or(ItemStatus::Active, |status| ItemStatus::parse(&status)),
        title: bus.string(property("Title")).unwrap_or_default(),
        // Absent for items that publish a pixmap instead. Their row still draws, with a fallback.
        icon_name: bus
            .string(property("IconName"))
            .filter(|name| !name.is_empty()),
        id,
        service,
        path,
    })
}

impl TrayItem {
    /// What to show when the icon cannot be resolved by name.
    ///
    /// The item's own title if it has one, else its id — both are things the application chose,
    /// and either beats a generic placeholder that says only "something is here".
    pub(crate) fn label(&self) -> &str {
        if self.title.is_empty() {
            &self.id
        } else {
            &self.title
        }
    }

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
            status: ItemStatus::Active,
        }
    }

    #[test]
    fn a_label_prefers_the_title_the_application_chose() {
        assert_eq!(item(":1.1", "/x", "steam", "Steam").label(), "Steam");
        // Discord publishes an empty title, so its id is the only name it offers.
        assert_eq!(
            item(":1.1", "/x", "discord_status_icon_1", "").label(),
            "discord_status_icon_1"
        );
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
    fn reading_the_live_tray_does_not_crash() {
        let Some(bus) = SystemBus::connect_session() else {
            return;
        };
        for item in read(&bus) {
            println!(
                "tray item: id={:?} title={:?} icon={:?} status={:?}",
                item.id, item.title, item.icon_name, item.status
            );
        }
    }
}
