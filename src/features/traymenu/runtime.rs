//! A tray item's menu as an overlay feature: read once, pressed once, gone.

use super::scene::{self, Layout};
use crate::platform::dbusmenu::{self, MenuEntry};
use crate::platform::preferences;
use crate::platform::system_bus::SystemBus;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, PointerCursor, SessionInputEvent,
};
use crate::shared::ui::Rect;
use crate::theme::{Theme, ThemeId};

/// Which item's menu to show. Passed in rather than discovered: the bar already knows which icon
/// was pressed, and a second walk of the watcher's list here could resolve a different item if an
/// application quit in between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MenuTarget {
    pub service: String,
    pub path: String,
    /// Where the icon that opened it sits, in logical output coordinates. Absent when the command
    /// was typed rather than pressed.
    pub anchor: Option<(i32, i32)>,
}

pub(crate) struct TrayMenuFeature {
    /// The session bus, which is where tray items live. Absent leaves an empty menu, which is
    /// the same thing an item with no entries shows.
    bus: Option<SystemBus>,
    /// Where to send a press back. Absent when the item publishes no menu at all.
    menu: Option<String>,
    service: String,
    title: String,
    anchor: Option<(i32, i32)>,
    entries: Vec<MenuEntry>,
    hovered: Option<usize>,
    /// Resolved once, when the overlay starts. An overlay is opened, looked at, and closed; a
    /// theme that changed halfway through would move things under the pointer.
    theme: Theme,
    width: i32,
    height: i32,
}

impl TrayMenuFeature {
    pub(crate) fn new(target: MenuTarget) -> Self {
        let bus = SystemBus::connect_session();
        let menu = bus
            .as_ref()
            .and_then(|bus| dbusmenu::menu_path(bus, &target.service, &target.path));
        let entries = match (bus.as_ref(), menu.as_ref()) {
            (Some(bus), Some(menu)) => dbusmenu::entries(bus, &target.service, menu),
            _ => Vec::new(),
        };
        Self {
            // The application's own name is on the item, not on the menu — and read before the
            // menu is, so a title survives an item that publishes no entries.
            title: title(bus.as_ref(), &target),
            anchor: target.anchor,
            service: target.service,
            theme: preferences::theme().map_or(Theme::DEFAULT, ThemeId::theme),
            bus,
            menu,
            entries,
            hovered: None,
            width: 0,
            height: 0,
        }
    }

    fn layout(&self) -> Layout {
        Layout::placed(self.width, self.height, &self.entries, self.anchor)
    }

    /// Sends a press back and closes.
    ///
    /// Closing either way. The application does whatever the entry means — opens a window, quits
    /// itself — and a menu still on screen after that is one covering the thing it just opened.
    fn press(&mut self, x: f32, y: f32) -> OverlayEffect {
        let Some(index) = self.layout().entry_at(&self.entries, x, y) else {
            return OverlayEffect::None;
        };
        if let (Some(bus), Some(menu)) = (self.bus.as_ref(), self.menu.as_ref()) {
            // A zero timestamp is what this shell has: the press arrived on a Wayland surface,
            // whose serial is not the X11 timestamp the protocol asks for. Applications treat
            // zero as "now", which is what it is.
            dbusmenu::click(bus, &self.service, menu, self.entries[index].id, 0);
        }
        OverlayEffect::Dismiss
    }
}

/// The item's own title, falling back to its identifier.
fn title(bus: Option<&SystemBus>, target: &MenuTarget) -> String {
    let Some(bus) = bus else {
        return String::new();
    };
    bus.string(crate::platform::system_bus::Property {
        service: &target.service,
        path: &target.path,
        interface: "org.kde.StatusNotifierItem",
        name: "Title",
    })
    .filter(|title| !title.trim().is_empty())
    .or_else(|| {
        bus.string(crate::platform::system_bus::Property {
            service: &target.service,
            path: &target.path,
            interface: "org.kde.StatusNotifierItem",
            name: "Id",
        })
    })
    .unwrap_or_default()
}

impl OverlayFeature for TrayMenuFeature {
    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Layout::placed(width, height, &self.entries, self.anchor).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        self.hovered.map(|_| PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            } => OverlayEffect::Dismiss,
            SessionInputEvent::PointerReleased { x, y, .. } => self.press(x as f32, y as f32),
            SessionInputEvent::PointerMoved { x, y } => {
                let hovered = self.layout().entry_at(&self.entries, x as f32, y as f32);
                if std::mem::replace(&mut self.hovered, hovered) == hovered {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            SessionInputEvent::PointerLeft => {
                if self.hovered.take().is_none() {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, _caret_visible: bool) -> OverlayScene {
        scene::compose(
            &self.title,
            &self.entries,
            self.anchor,
            self.hovered,
            &self.theme,
            width,
            height,
        )
    }
}

pub(crate) fn run(
    target: MenuTarget,
    control: crate::platform::control::Server,
) -> Result<(), String> {
    OverlaySession::with_control(TrayMenuFeature::new(target), control).run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::dbusmenu::EntryKind;

    /// A menu with no bus behind it, which is what a session with no tray produces.
    fn detached(entries: Vec<MenuEntry>) -> TrayMenuFeature {
        let mut feature = TrayMenuFeature {
            bus: None,
            menu: None,
            service: ":1.42".into(),
            title: "Steam".into(),
            anchor: None,
            entries,
            hovered: None,
            theme: Theme::DEFAULT,
            width: 0,
            height: 0,
        };
        feature.resized(1920, 1080);
        feature
    }

    fn entry(id: i32, label: &str, kind: EntryKind, enabled: bool) -> MenuEntry {
        MenuEntry {
            id,
            label: label.into(),
            kind,
            enabled,
        }
    }

    #[test]
    fn escape_closes_the_menu_without_pressing_anything() {
        let mut feature = detached(vec![entry(1, "Quit", EntryKind::Command, true)]);

        let effect = feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(KeyAction::Dismiss),
            reset_caret: false,
        });

        assert!(matches!(effect, OverlayEffect::Dismiss));
    }

    #[test]
    fn pressing_an_entry_closes_the_menu() {
        // The application opens a window or quits itself. A menu still on screen after that is
        // one covering the thing it just opened.
        let mut feature = detached(vec![entry(1, "Open", EntryKind::Command, true)]);
        let row = feature.layout().row(&feature.entries, 0);

        let effect = feature.press(row.x + 4.0, row.y + row.height * 0.5);

        assert!(matches!(effect, OverlayEffect::Dismiss));
    }

    #[test]
    fn pressing_a_separator_leaves_the_menu_open() {
        // There is nothing to invoke, and closing would lose the menu to a press that meant
        // nothing — the gap between two groups is exactly where a slip lands.
        let mut feature = detached(vec![
            entry(1, "Open", EntryKind::Command, true),
            entry(2, "", EntryKind::Separator, true),
        ]);
        let rule = feature.layout().row(&feature.entries, 1);

        let effect = feature.press(rule.x + 4.0, rule.y + rule.height * 0.5);

        assert!(matches!(effect, OverlayEffect::None));
    }

    #[test]
    fn pressing_a_disabled_entry_leaves_the_menu_open() {
        let mut feature = detached(vec![entry(1, "Unavailable", EntryKind::Command, false)]);
        let row = feature.layout().row(&feature.entries, 0);

        let effect = feature.press(row.x + 4.0, row.y + row.height * 0.5);

        assert!(matches!(effect, OverlayEffect::None));
    }

    #[test]
    fn hovering_only_redraws_when_the_entry_under_the_pointer_changes() {
        // Motion arrives continuously. Redrawing per event would repaint the panel for a pointer
        // that has not left the row it was already on.
        let mut feature = detached(vec![entry(1, "Open", EntryKind::Command, true)]);
        let row = feature.layout().row(&feature.entries, 0);
        let (x, y) = (row.x as i32 + 4, (row.y + row.height * 0.5) as i32);

        assert!(matches!(
            feature.handle_input(SessionInputEvent::PointerMoved { x, y }),
            OverlayEffect::Redraw
        ));
        assert!(matches!(
            feature.handle_input(SessionInputEvent::PointerMoved { x: x + 2, y }),
            OverlayEffect::None
        ));
    }

    #[test]
    fn an_item_with_no_menu_still_opens_and_closes() {
        // A session with no bus, or an item that publishes no menu. Refusing to open would leave
        // a press on a tray icon doing nothing at all with no explanation.
        let mut feature = detached(Vec::new());

        assert!(feature.panel_bounds(1920, 1080).height > 0.0);
        assert!(matches!(feature.press(960.0, 540.0), OverlayEffect::None));
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;
    use crate::platform::tray;

    /// Builds the feature against whatever is in this session's tray.
    ///
    /// Asserts nothing: a session may run no watcher. What it proves is that the title read, the
    /// menu-path read and the layout walk agree with a real application end to end — three reads
    /// against three different interfaces on one item.
    #[test]
    fn building_a_menu_for_a_live_tray_item_does_not_crash() {
        let Some(bus) = SystemBus::connect_session() else {
            return;
        };
        for item in tray::read(&bus) {
            let feature = TrayMenuFeature::new(MenuTarget {
                service: item.service.clone(),
                path: item.path.clone(),
                anchor: None,
            });
            println!(
                "{}: {} entries, menu={:?}",
                feature.title,
                feature.entries.len(),
                feature.menu
            );
        }
    }
}
