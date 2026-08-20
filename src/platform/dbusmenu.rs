//! The menu a tray item publishes, over `com.canonical.dbusmenu`.
//!
//! A tray icon's left press is its primary action and its right press is a menu — and for a good
//! number of applications the menu is the only way in. Steam's icon has no primary action worth
//! the name; everything it offers is in the list behind it.
//!
//! The layout arrives as a tree: a revision, a root item, and beneath it a variant per child, each
//! boxing another item. One level is read at a time, and a submenu is opened by reading its own
//! level rather than by stacking a second surface against the first — the panel is the menu, and
//! going a level down replaces what it shows.

use super::system_bus::{Call, Property, SystemBus};

const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";

/// How deep `GetLayout` is asked to go. One level: the root and its immediate children.
const DEPTH: i32 = 1;

/// What an entry is, once its properties have been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    /// An ordinary entry, which a press sends back.
    Command,
    /// A rule between groups. Drawn, never pressed.
    Separator,
    /// An entry with its own menu under it.
    Submenu,
    /// The way out of a submenu. Never decoded from the protocol — the shell adds it, because a
    /// menu that replaces itself needs a way back that the application never published.
    Back,
}

/// The identifier the back row carries.
///
/// Negative, which no application uses: menu identifiers are assigned by the program publishing
/// them and start at zero, so nothing real can collide with it.
pub(crate) const BACK_ID: i32 = -1;

/// Whether an entry carries a state of its own, and which shape says so.
///
/// The two are drawn differently on purpose, and the difference is not decoration: a check says
/// "this is on, and turning it off changes nothing else", a radio says "this is the one of the
/// set that is on, and turning another on turns this off". A menu that drew them the same would
/// be telling the user the wrong thing about what a press is about to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToggleKind {
    Check,
    Radio,
}

/// What that state currently is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToggleState {
    Off,
    On,
    /// Neither, which the protocol allows and a sender uses for a group that is partly on. Also
    /// what an entry that declares a toggle and never says more than that is: the specification
    /// puts the default here rather than at off, and guessing off would draw a definite answer
    /// to a question the application declined to answer.
    Mixed,
}

/// The state an entry carries, for the entries that carry one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Toggle {
    pub kind: ToggleKind,
    pub state: ToggleState,
}

/// The row that leaves a submenu.
pub(crate) fn back_entry() -> MenuEntry {
    MenuEntry {
        id: BACK_ID,
        label: "Back".to_owned(),
        kind: EntryKind::Back,
        enabled: true,
        toggle: None,
        icon: None,
    }
}

/// One entry of a tray item's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MenuEntry {
    /// The application's own identifier for it, which is what a press is sent back as. Never an
    /// index: an application may renumber its menu between the read and the press, and an index
    /// would then invoke whatever moved into that slot.
    pub id: i32,
    pub label: String,
    pub kind: EntryKind,
    /// Whether it can be pressed. A greyed entry is still shown: it tells the user the thing
    /// exists and is unavailable, which is more than leaving it out does.
    pub enabled: bool,
    /// The state it carries, for an entry that is a switch rather than a command. Absent for
    /// every ordinary entry, which is most of them.
    pub toggle: Option<Toggle>,
    /// The name of an icon the entry wants beside its label, when it names one.
    ///
    /// A name only. The protocol also allows raw `icon-data`, which almost nothing sends for a
    /// menu entry and which would need its own path from the wire to the renderer — a named
    /// icon goes through the same lookup and decode worker every other icon in the shell uses,
    /// and an entry naming an icon nobody has simply draws no icon.
    pub icon: Option<String>,
}

/// The object path an item publishes its menu at, or `None` when it publishes none.
pub(crate) fn menu_path(bus: &SystemBus, service: &str, path: &str) -> Option<String> {
    bus.string(Property {
        service,
        path,
        interface: ITEM_INTERFACE,
        name: "Menu",
    })
    .filter(|path| path.starts_with('/') && path != "/")
}

/// Reads a menu's top level.
///
/// `AboutToShow` first, because a good number of applications build their menu only when asked —
/// reading without it gets the empty shell they published at startup.
pub(crate) fn entries(bus: &SystemBus, service: &str, menu: &str, parent: i32) -> Vec<MenuEntry> {
    let target = |method| Call {
        service,
        path: menu,
        interface: MENU_INTERFACE,
        method,
    };
    // Asked about the level being opened, not about the root: an application that builds a
    // submenu on demand builds the one it was asked about.
    bus.call(target("AboutToShow"), SystemBus::int_argument(parent));

    let Some(reply) = bus.call_reply(
        target("GetLayout"),
        SystemBus::layout_argument(
            parent,
            DEPTH,
            &[
                "label",
                "type",
                "enabled",
                "children-display",
                "toggle-type",
                "toggle-state",
                "icon-name",
            ],
        ),
    ) else {
        return Vec::new();
    };
    // `(u(ia{sv}av))`: the revision, then the root. The root itself is a container, so its
    // children are the entries.
    let Some(root) = reply.child(1) else {
        return Vec::new();
    };
    let Some(children) = root.child(2) else {
        return Vec::new();
    };
    (0..children.count())
        .filter_map(|index| entry(&children.child(index)?.child(0)?))
        .collect()
}

/// Reads one `(ia{sv}av)`.
fn entry(item: &super::system_bus::Variant) -> Option<MenuEntry> {
    let id = item.child(0)?.as_i32()?;
    let properties = item.child(1)?;
    // Absent means visible: the specification defines the default, and an application that never
    // sets the property is the common case rather than a broken one.
    if properties
        .lookup("visible")
        .and_then(|value| value.as_bool())
        == Some(false)
    {
        return None;
    }
    let kind = if properties
        .lookup("type")
        .and_then(|value| value.as_string())
        .as_deref()
        == Some("separator")
    {
        EntryKind::Separator
    } else if properties
        .lookup("children-display")
        .and_then(|value| value.as_string())
        .as_deref()
        == Some("submenu")
    {
        EntryKind::Submenu
    } else {
        EntryKind::Command
    };
    Some(MenuEntry {
        label: label(&properties, id, kind),
        enabled: properties
            .lookup("enabled")
            .and_then(|value| value.as_bool())
            .unwrap_or(true),
        toggle: toggle(&properties),
        icon: properties
            .lookup("icon-name")
            .and_then(|value| value.as_string())
            .filter(|name| !name.is_empty()),
        id,
        kind,
    })
}

/// The state an entry carries, when it declares that it carries one.
///
/// The kind decides whether there is a state at all: an entry with no `toggle-type` is a command
/// however its `toggle-state` reads, and one that names a type nothing here draws is treated the
/// same way rather than guessed at.
fn toggle(properties: &super::system_bus::Variant) -> Option<Toggle> {
    let kind = match properties
        .lookup("toggle-type")
        .and_then(|value| value.as_string())
        .as_deref()
    {
        Some("checkmark") => ToggleKind::Check,
        Some("radio") => ToggleKind::Radio,
        _ => return None,
    };
    let state = match properties
        .lookup("toggle-state")
        .and_then(|value| value.as_i32())
    {
        Some(1) => ToggleState::On,
        Some(0) => ToggleState::Off,
        _ => ToggleState::Mixed,
    };
    Some(Toggle { kind, state })
}

fn label(properties: &super::system_bus::Variant, id: i32, kind: EntryKind) -> String {
    if kind == EntryKind::Separator {
        return String::new();
    }
    properties
        .lookup("label")
        .and_then(|value| value.as_string())
        .map(|label| strip_mnemonics(&label))
        // An entry with no label is still one the application published, and dropping it would
        // silently shorten the menu. Naming it by the identifier it will be pressed with at
        // least leaves something to press.
        .unwrap_or_else(|| format!("Item {id}"))
}

/// Removes the underscores that mark keyboard mnemonics.
///
/// `_Quit` means "Quit, with Q underlined". Nothing here draws an underline or binds the key, so
/// leaving them in would put stray underscores through half a menu. A doubled underscore is an
/// escaped literal one and survives as a single character.
pub(crate) fn strip_mnemonics(label: &str) -> String {
    let mut cleaned = String::with_capacity(label.len());
    let mut characters = label.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '_' {
            cleaned.push(character);
            continue;
        }
        if characters.peek() == Some(&'_') {
            characters.next();
            cleaned.push('_');
        }
    }
    cleaned
}

/// Tells the application one of its entries was pressed.
///
/// The timestamp is what lets it raise a window: a compositor refuses focus to an application that
/// cannot show the press it is acting on came from the user.
pub(crate) fn click(bus: &SystemBus, service: &str, menu: &str, id: i32, timestamp: u32) -> bool {
    bus.call(
        Call {
            service,
            path: menu,
            interface: MENU_INTERFACE,
            method: "Event",
        },
        SystemBus::menu_event_argument(id, "clicked", timestamp),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mnemonic_marker_does_not_reach_the_screen() {
        // Nothing here underlines a letter or binds the key, so the marker would only ever be a
        // stray underscore through half a menu.
        assert_eq!(strip_mnemonics("_Quit"), "Quit");
        assert_eq!(strip_mnemonics("Save _As…"), "Save As…");
        assert_eq!(strip_mnemonics("No marker"), "No marker");
    }

    #[test]
    fn an_escaped_underscore_stays_one_underscore() {
        // A doubled marker is how the specification spells a literal one, and applications with
        // an underscore in a filename do use it.
        assert_eq!(strip_mnemonics("Open __init__"), "Open _init_");
        assert_eq!(strip_mnemonics("__"), "_");
    }

    #[test]
    fn a_trailing_marker_does_not_eat_anything_after_it() {
        // There is nothing after it to eat, and a slice past the end would be a panic on a label
        // some application really does publish.
        assert_eq!(strip_mnemonics("Trailing_"), "Trailing");
        assert_eq!(strip_mnemonics("_"), "");
        assert_eq!(strip_mnemonics(""), "");
    }

    #[test]
    fn a_menu_path_has_to_be_a_path() {
        // An item that publishes none reports `/`, which addresses the bus root rather than a
        // menu — calling it would ask an application about an object it never exported.
        let usable = |path: &str| path.starts_with('/') && path != "/";

        assert!(usable("/org/ayatana/NotificationItem/steam/Menu"));
        assert!(!usable("/"));
        assert!(!usable(""));
    }

    #[test]
    fn only_one_level_is_asked_for() {
        // A deeper request would return a tree this cannot draw, and asking an application to
        // build one costs it work for nothing.
        assert_eq!(DEPTH, 1);
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;
    use crate::platform::tray;

    /// Reads the menus of whatever is in this session's tray.
    ///
    /// Asserts nothing: a session may run no watcher and no tray application. What it proves is
    /// that the nested walk — a tuple inside a variant inside an array inside a tuple — matches
    /// what a real application publishes, which is four levels of shape that nothing synthetic
    /// can stand in for.
    #[test]
    fn reading_the_live_tray_menus_does_not_crash() {
        let Some(bus) = SystemBus::connect_session() else {
            return;
        };
        for item in tray::read(&bus) {
            let Some(menu) = menu_path(&bus, &item.service, &item.path) else {
                continue;
            };
            println!("{} -> {menu}", item.id);
            for entry in entries(&bus, &item.service, &menu, 0) {
                println!(
                    "  [{}] {:?} enabled={} {}",
                    entry.id, entry.kind, entry.enabled, entry.label
                );
            }
        }
    }
}
