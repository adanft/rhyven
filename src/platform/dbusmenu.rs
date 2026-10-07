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

/// The identifier of a menu's top level, which is also the identifier its lifecycle events use
/// for the menu as a whole.
pub(crate) const ROOT: i32 = 0;

/// The properties `GetLayout` is asked for, by name. Naming them is what keeps an application
/// from serialising an icon per entry to answer a question about labels. `visible` is on the
/// list because the decoder drops what it says to drop, and `children` because a few
/// applications publish a submenu's child identifiers there and nowhere else.
const LAYOUT_PROPERTIES: &[&str] = &[
    "label",
    "type",
    "enabled",
    "visible",
    "children-display",
    "toggle-type",
    "toggle-state",
    "icon-name",
    "children",
];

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

/// Asks the application to build one level before it is read.
///
/// Separated from the read on purpose, because the two are ordered differently at different
/// levels. A submenu is asked first and read after: an application that builds a level on demand
/// builds the one it was asked about. The root is read first and asked at most once per menu —
/// some applications never answer the question there, and some rebuild their whole layout every
/// time it is asked, so asking on every open would trade one stall for a storm.
pub(crate) fn about_to_show(bus: &SystemBus, service: &str, menu: &str, parent: i32) -> bool {
    bus.call(
        Call {
            service,
            path: menu,
            interface: MENU_INTERFACE,
            method: "AboutToShow",
        },
        SystemBus::int_argument(parent),
    )
}

/// Reads one level of a menu. The read alone: whether the application is asked to build the
/// level first, and when, is [`about_to_show`]'s business and the caller's ordering.
pub(crate) fn entries(bus: &SystemBus, service: &str, menu: &str, parent: i32) -> Vec<MenuEntry> {
    let target = |method| Call {
        service,
        path: menu,
        interface: MENU_INTERFACE,
        method,
    };
    let Some(reply) = bus.call_reply(
        target("GetLayout"),
        SystemBus::layout_argument(parent, DEPTH, LAYOUT_PROPERTIES),
    ) else {
        return Vec::new();
    };
    // `(u(ia{sv}av))`: the revision, then the root. The root itself is a container, so its
    // children are the entries.
    let Some(root) = reply.child(1) else {
        return Vec::new();
    };
    let decoded: Vec<MenuEntry> = root
        .child(2)
        .map(|children| {
            (0..children.count())
                .filter_map(|index| entry(&children.child(index)?.child(0)?))
                .collect()
        })
        .unwrap_or_default();
    if !decoded.is_empty() {
        return decoded;
    }
    // A few applications answer `GetLayout` with a childless node whose `children` property
    // still names the level's entries. The identifiers are all it gives, so each one is
    // hydrated by a second ask — without this the menu reads as empty when it is not.
    let ids = root
        .child(1)
        .map(|properties| child_ids(&properties))
        .unwrap_or_default();
    if ids.is_empty() {
        return Vec::new();
    }
    group_entries(bus, target("GetGroupProperties"), &ids)
}

/// Hydrates entries known only by identifier, keeping the order the identifiers came in — the
/// application chose that order, and the reply's is unspecified.
fn group_entries(bus: &SystemBus, target: Call<'_>, ids: &[i32]) -> Vec<MenuEntry> {
    let Some(reply) = bus.call_reply(target, SystemBus::group_properties_argument(ids, &[])) else {
        return Vec::new();
    };
    let Some(list) = reply.child(0) else {
        return Vec::new();
    };
    // `a(ia{sv})`: the same first two members a layout node carries, so one decoder reads both.
    let mut by_id: std::collections::HashMap<i32, MenuEntry> = (0..list.count())
        .filter_map(|index| {
            let described = entry(&list.child(index)?)?;
            Some((described.id, described))
        })
        .collect();
    ids.iter().filter_map(|id| by_id.remove(id)).collect()
}

/// The child identifiers a node's own properties carry, whatever integer shape they arrived in.
///
/// Tolerant on purpose: the property is loosely specified, and real applications send it as
/// signed, unsigned, and variant-boxed arrays. Refusing all but one spelling would make the
/// fallback fail exactly where it is needed.
fn child_ids(properties: &super::system_bus::Variant) -> Vec<i32> {
    properties
        .lookup("children")
        .map(|list| {
            (0..list.count())
                .filter_map(|index| child_id(&list.child(index)?))
                .collect()
        })
        .unwrap_or_default()
}

fn child_id(value: &super::system_bus::Variant) -> Option<i32> {
    if value.is("v") {
        return child_id(&value.child(0)?);
    }
    value
        .as_i32()
        .or_else(|| value.as_u32().and_then(|id| i32::try_from(id).ok()))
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
        // Some applications omit `children-display` and still publish child identifiers. The
        // identifiers are the fact; the display hint is only the announcement of it.
        || !child_ids(&properties).is_empty()
    {
        EntryKind::Submenu
    } else {
        EntryKind::Command
    };
    let icon = properties
        .lookup("icon-name")
        .and_then(|value| value.as_string())
        .filter(|name| !name.is_empty());
    let label = label(&properties, kind);
    // An entry with no label, no icon, and nothing under it gives the user nothing to read and
    // nothing to recognise. The application published a placeholder, not a menu item, and a row
    // invented for it would show data the application never wrote.
    if label.is_empty() && icon.is_none() && kind == EntryKind::Command {
        return None;
    }
    Some(MenuEntry {
        label,
        enabled: properties
            .lookup("enabled")
            .and_then(|value| value.as_bool())
            .unwrap_or(true),
        toggle: toggle(&properties),
        icon,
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

fn label(properties: &super::system_bus::Variant, kind: EntryKind) -> String {
    if kind == EntryKind::Separator {
        return String::new();
    }
    properties
        .lookup("label")
        .and_then(|value| value.as_string())
        .map(|label| strip_mnemonics(&label))
        .filter(|label| !label.is_empty())
        // An entry that names only an icon still told us what it is — the icon's name is the
        // application's own word for the action, and prose made from it beats a blank row on
        // every level of the menu.
        .or_else(|| {
            properties
                .lookup("icon-name")
                .and_then(|value| value.as_string())
                .filter(|name| !name.is_empty())
                .map(|name| label_from_icon(&name))
        })
        .unwrap_or_default()
}

/// Reads an icon's name as prose: `network-wired-symbolic` becomes `Network Wired`.
///
/// The `-symbolic` suffix is a rendering variant rather than part of the meaning, so it goes;
/// the separators become spaces and each word is capitalised, which is how the names read once
/// they stop being identifiers.
fn label_from_icon(name: &str) -> String {
    name.strip_suffix("-symbolic")
        .unwrap_or(name)
        .split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut characters = word.chars();
            characters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(characters).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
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
    menu_event(bus, service, menu, id, "clicked", timestamp)
}

/// Sends one lifecycle event — `opened`, `closed`, or a press — for one entry.
///
/// The lifecycle words matter to the applications that build and free their menus on demand: one
/// that never hears `closed` holds a menu open forever, and one that waits for `opened` before
/// populating a level never shows anything to a shell that stays silent.
pub(crate) fn menu_event(
    bus: &SystemBus,
    service: &str,
    menu: &str,
    id: i32,
    event: &str,
    timestamp: u32,
) -> bool {
    bus.call(
        Call {
            service,
            path: menu,
            interface: MENU_INTERFACE,
            method: "Event",
        },
        SystemBus::menu_event_argument(id, event, timestamp),
    )
}

/// Marks `flag` whenever the application announces that its menu changed shape or state.
///
/// Both announcements collapse to one flag on purpose: whichever arrived, the answer is the same
/// re-read of the level on screen, and decoding the payloads would duplicate that read. The flag
/// is also what absorbs the storms — an application that announces fifty changes in a burst
/// costs one re-read, not fifty.
pub(crate) fn watch_updates(
    bus: &mut SystemBus,
    service: &str,
    menu: &str,
    flag: *mut std::ffi::c_void,
) -> Option<()> {
    bus.watch_signal(service, menu, MENU_INTERFACE, "LayoutUpdated", flag)?;
    bus.watch_signal(
        service,
        menu,
        MENU_INTERFACE,
        "ItemsPropertiesUpdated",
        flag,
    )
}

/// The wall-clock second an event is stamped with.
///
/// Wall-clock rather than zero because the stamp is provenance: a compositor refuses to raise a
/// window for a press that cannot show when the user made it.
pub(crate) fn event_timestamp() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as u32)
        .unwrap_or(0)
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

    #[test]
    fn the_layout_request_asks_for_what_the_decoder_reads() {
        // The decoder drops what `visible` says to drop and falls back to `children` when the
        // reply's own child array is empty — a filter that never requested either would be
        // reading properties the application was told not to send.
        assert!(LAYOUT_PROPERTIES.contains(&"visible"));
        assert!(LAYOUT_PROPERTIES.contains(&"children"));
    }

    #[test]
    fn child_identifiers_survive_every_spelling_an_application_uses() {
        // The property is loosely specified, and real applications send signed, unsigned, and
        // variant-boxed arrays. Refusing all but one spelling would make the fallback fail
        // exactly where it is needed.
        use crate::platform::system_bus::Variant;
        let ids = |text: &str| child_ids(&Variant::parsed(text).expect("the literal parses"));

        assert_eq!(ids("@a{sv} {'children': <@ai [1, 2, 3]>}"), vec![1, 2, 3]);
        assert_eq!(ids("@a{sv} {'children': <@au [4, 5]>}"), vec![4, 5]);
        assert_eq!(
            ids("@a{sv} {'children': <[<int32 7>, <int32 9>]>}"),
            vec![7, 9]
        );
        assert!(ids("@a{sv} {}").is_empty());
    }

    #[test]
    fn published_child_identifiers_make_an_entry_a_submenu_without_the_hint() {
        // Some applications omit `children-display` and still publish child identifiers. The
        // identifiers are the fact; the display hint is only the announcement of it.
        use crate::platform::system_bus::Variant;
        let item = Variant::parsed("(int32 5, @a{sv} {'children': <@ai [7]>}, @av [])")
            .expect("the literal parses");

        let decoded = entry(&item).expect("the entry decodes");

        assert_eq!(decoded.kind, EntryKind::Submenu);
    }

    #[test]
    fn an_entry_marked_invisible_is_dropped() {
        // The application said not to show it, and the property is on the request list exactly
        // so this answer arrives.
        use crate::platform::system_bus::Variant;
        let item =
            Variant::parsed("(int32 5, @a{sv} {'label': <'Hidden'>, 'visible': <false>}, @av [])")
                .expect("the literal parses");

        assert!(entry(&item).is_none());
    }

    #[test]
    fn an_unnamed_entry_borrows_its_icons_name() {
        // The icon's name is the application's own word for the action, and prose made from it
        // beats a blank row — on every level of the menu, not only the first.
        use crate::platform::system_bus::Variant;
        let item =
            Variant::parsed("(int32 5, @a{sv} {'icon-name': <'network-wired-symbolic'>}, @av [])")
                .expect("the literal parses");

        let decoded = entry(&item).expect("the entry decodes");

        assert_eq!(decoded.label, "Network Wired");
    }

    #[test]
    fn an_icons_name_reads_as_prose() {
        assert_eq!(label_from_icon("network-wired-symbolic"), "Network Wired");
        assert_eq!(label_from_icon("user_status"), "User Status");
        assert_eq!(label_from_icon("quit"), "Quit");
    }

    #[test]
    fn an_entry_with_nothing_to_show_is_dropped() {
        // No label, no icon, nothing under it: the application published a placeholder, not a
        // menu item, and a row invented for it would show data the application never wrote.
        use crate::platform::system_bus::Variant;
        let item = Variant::parsed("(int32 5, @a{sv} {}, @av [])").expect("the literal parses");

        assert!(entry(&item).is_none());
    }

    #[test]
    fn a_blank_submenu_still_stands() {
        // A submenu with no name of its own still holds entries somebody can reach; only a bare
        // command with nothing to read is a placeholder.
        use crate::platform::system_bus::Variant;
        let item = Variant::parsed("(int32 5, @a{sv} {'children-display': <'submenu'>}, @av [])")
            .expect("the literal parses");

        assert!(entry(&item).is_some());
    }

    #[test]
    fn an_event_is_stamped_with_a_real_moment() {
        // The stamp is provenance: a compositor refuses to raise a window for a press that
        // cannot show when the user made it, which is what a zero claims.
        assert!(event_timestamp() > 0);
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
    #[ignore = "live session: reads tray menus on the session bus; cargo test -- --ignored"]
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
