//! A tray item's menu as an overlay feature: read once, pressed once, gone.

use super::scene::{self, Layout};
use super::worker::{
    ActivationRequest, Admission, MenuEvent, NavigationRequest, NavigationResult, NavigationWorker,
};
use crate::platform::dbusmenu::{self, EntryKind, MenuEntry};
use crate::platform::preferences;
use crate::platform::system_bus::SystemBus;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    FeatureSources, OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, PointerButton,
    PointerCursor, SessionInputEvent,
};
use crate::shared::ui::Rect;
use crate::theme::Theme;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The level `GetLayout` calls the top of a menu.
const ROOT: i32 = dbusmenu::ROOT;

/// How long to wait before re-asking for a level that came back empty, per empty answer so far.
///
/// Applications that populate on demand fill their menu only after they hear it opened, and a
/// few take their time about it. The ladder widens on purpose and then gives up: a tighter loop
/// is exactly what wedges the slowest of those menu servers, and one still empty after three
/// asks is a menu that genuinely has nothing in it.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(300),
    Duration::from_millis(900),
    Duration::from_millis(2000),
];

/// The wait before re-ask number `attempt`, or `None` when the asking is over.
fn retry_delay(attempt: usize) -> Option<Duration> {
    RETRY_DELAYS.get(attempt).copied()
}

/// One bounded re-ask of a level that answered empty.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Retry {
    parent: i32,
    trail: Vec<i32>,
    /// How many empty answers this level has given.
    attempt: usize,
    /// When to re-ask, or `None` while a re-ask is already in flight.
    due: Option<Instant>,
}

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
    /// Where to send a press back. Absent when the item publishes no menu at all.
    menu: Option<String>,
    anchor: Option<(i32, i32)>,
    entries: Vec<MenuEntry>,
    /// The levels opened to get here, innermost last. Empty at the root.
    ///
    /// Kept as identifiers rather than as the entries themselves: an application may rebuild its
    /// menu while one of its levels is open, and going back should re-read what is there now
    /// rather than redraw what was there when it was passed through.
    trail: Vec<i32>,
    hovered: Option<usize>,
    /// The first entry the panel draws, for a menu taller than the display. Reset on every
    /// level change: a scroll position is a fact about one list, not about the menu.
    scroll: usize,
    /// Resolved once, when the overlay starts. An overlay is opened, looked at, and closed; a
    /// theme that changed halfway through would move things under the pointer.
    theme: Theme,
    language: crate::shared::i18n::Language,
    width: i32,
    height: i32,
    worker: Option<NavigationWorker>,
    generation: u64,
    pending_parent: Option<i32>,
    pending_navigation: Option<NavigationRequest>,
    pending_activation: Option<ActivationRequest>,
    /// Lifecycle words the application is still owed, oldest first. Held here rather than
    /// dropped when the worker's queue is momentarily full, because `opened` and `closed` are
    /// a protocol the application counts on rather than a courtesy.
    pending_events: VecDeque<MenuEvent>,
    /// The one level currently being re-asked about after answering empty, if any.
    retry: Option<Retry>,
}

impl TrayMenuFeature {
    pub(crate) fn new(target: MenuTarget) -> Self {
        let bus = SystemBus::connect_session();
        let menu = bus
            .as_ref()
            .and_then(|bus| dbusmenu::menu_path(bus, &target.service, &target.path));

        // Explicit first-frame exception: only the startup root is read synchronously — and
        // without asking the application to build it first, so an application that stalls on
        // the question cannot stall the first frame. The worker asks right after.
        let entries = match (bus.as_ref(), menu.as_ref()) {
            (Some(bus), Some(menu)) => dbusmenu::entries(bus, &target.service, menu, ROOT),
            _ => Vec::new(),
        };
        let mut feature = Self {
            anchor: target.anchor,
            theme: preferences::current_theme(),
            language: preferences::session_config().language(),
            menu: menu.clone(),
            entries,
            trail: Vec::new(),
            hovered: None,
            scroll: 0,
            width: 0,
            height: 0,
            worker: menu
                .as_ref()
                .and_then(|menu| NavigationWorker::new(target.service.clone(), menu.clone()).ok()),
            generation: 0,
            pending_parent: None,
            pending_navigation: None,
            pending_activation: None,
            pending_events: VecDeque::new(),
            retry: None,
        };
        if feature.worker.is_some() {
            // The menu just opened, and the application is told so before anything else is
            // asked of it: some populate their entries only after they hear it. The root is
            // then re-read off the loop — the worker's first pass is also the one that asks
            // the root to build itself.
            feature.queue_event(MenuEvent {
                id: ROOT,
                name: "opened",
            });
            feature.generation = 1;
            feature.pending_navigation = Some(NavigationRequest {
                generation: 1,
                parent: ROOT,
                trail: Vec::new(),
            });
            feature.flush_pending_navigation();
        }
        feature
    }

    /// Queues one lifecycle word and tries to send it at once.
    fn queue_event(&mut self, event: MenuEvent) {
        self.pending_events.push_back(event);
        self.flush_pending_events();
    }

    fn flush_pending_events(&mut self) {
        let Some(worker) = self.worker.as_ref() else {
            // No worker means no menu behind the panel: there is nobody to tell.
            self.pending_events.clear();
            return;
        };
        while let Some(event) = self.pending_events.front().copied() {
            match worker.event(event) {
                Admission::Accepted => {
                    self.pending_events.pop_front();
                }
                Admission::Full => return,
                Admission::Disconnected => {
                    self.pending_events.clear();
                    return;
                }
            }
        }
    }

    fn flush_pending_navigation(&mut self) {
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        let Some(request) = self.pending_navigation.take() else {
            return;
        };
        match worker.submit(request.clone()) {
            Admission::Accepted => {}
            Admission::Full => self.pending_navigation = Some(request),
            Admission::Disconnected => self.pending_navigation = None,
        }
    }

    fn flush_pending_activation(&mut self) -> Option<Admission> {
        let Some(worker) = self.worker.as_ref() else {
            return self
                .pending_activation
                .take()
                .map(|_| Admission::Disconnected);
        };
        let request = self.pending_activation.take()?;
        Some(match worker.activate(request) {
            Admission::Accepted => Admission::Accepted,
            Admission::Full => {
                self.pending_activation = Some(request);
                Admission::Full
            }
            Admission::Disconnected => Admission::Disconnected,
        })
    }

    /// Opens one level and shows it, or reports that there was nothing to open.
    ///
    /// The panel is the menu: going a level down replaces what it shows rather than stacking a
    /// second surface against the first. A level that comes back empty is not entered — an
    /// application that publishes a submenu with nothing in it would otherwise leave the user
    /// looking at a panel holding only its way out.
    fn descend(&mut self, id: i32) -> OverlayEffect {
        if self.worker.is_none() {
            return OverlayEffect::None;
        };
        // The user moved; whatever level was being re-asked about is no longer the one on
        // screen, and the new request supersedes it.
        self.retry = None;
        self.generation = self.generation.wrapping_add(1);
        let mut trail = self.trail.clone();
        trail.push(id);
        self.pending_parent = Some(id);
        self.pending_navigation = Some(NavigationRequest {
            generation: self.generation,
            parent: id,
            trail,
        });
        self.flush_pending_navigation();
        OverlayEffect::None
    }

    /// Goes back a level, re-reading it rather than restoring what was drawn before.
    fn ascend(&mut self) -> OverlayEffect {
        let Some(left) = self.trail.pop() else {
            return OverlayEffect::None;
        };
        // Told before the re-read, so an application freeing the level on `closed` has already
        // done so by the time the level above is read.
        self.queue_event(MenuEvent {
            id: left,
            name: "closed",
        });
        if self.worker.is_none() {
            return OverlayEffect::None;
        }
        // As on the way down: leaving a level retires its re-asks.
        self.retry = None;
        self.generation = self.generation.wrapping_add(1);
        let trail = self.trail.clone();
        self.pending_parent = trail.last().copied();
        self.pending_navigation = Some(NavigationRequest {
            generation: self.generation,
            parent: self.pending_parent.unwrap_or(ROOT),
            trail,
        });
        self.flush_pending_navigation();
        OverlayEffect::None
    }

    fn layout(&self) -> Layout {
        Layout::placed(
            self.width,
            self.height,
            &self.entries,
            self.anchor,
            self.scroll,
        )
    }

    /// Sends a press back and closes.
    ///
    /// Closing either way. The application does whatever the entry means — opens a window, quits
    /// itself — and a menu still on screen after that is one covering the thing it just opened.
    fn press(&mut self, x: f32, y: f32) -> OverlayEffect {
        let Some(index) = self.layout().entry_at(&self.entries, x, y) else {
            return OverlayEffect::None;
        };
        self.activate(index)
    }

    /// Acts on one entry, however it was reached — pointer or keyboard.
    fn activate(&mut self, index: usize) -> OverlayEffect {
        let Some(entry) = self.entries.get(index) else {
            return OverlayEffect::None;
        };
        match entry.kind {
            EntryKind::Back => return self.ascend(),
            EntryKind::Submenu => return self.descend(entry.id),
            // A rule between groups is not something a press can mean.
            EntryKind::Separator => return OverlayEffect::None,
            EntryKind::Command => {}
        }
        // Drawn so the user can see the thing exists and is unavailable, which is the whole
        // reason it is still in the list. Sending its press anyway would make the greying a lie.
        if !entry.enabled {
            return OverlayEffect::None;
        }
        if self.pending_activation.is_some() {
            return OverlayEffect::None;
        }
        self.pending_activation = Some(ActivationRequest {
            id: entry.id,
            // Stamped with the moment of the press: the stamp is provenance, and a compositor
            // refuses to raise a window for a press that cannot show when the user made it.
            timestamp: dbusmenu::event_timestamp(),
        });
        match self.flush_pending_activation() {
            Some(Admission::Full) | None => OverlayEffect::None,
            Some(Admission::Accepted | Admission::Disconnected) => OverlayEffect::Dismiss,
        }
    }

    /// Every entry the highlight is allowed to rest on, top to bottom.
    ///
    /// A separator is a rule between groups and a disabled entry does nothing, so neither is
    /// somewhere walking the menu should stop. The pointer may still sit on either — it goes
    /// where it is put — but a key that landed there would look like the menu had stopped
    /// responding.
    fn walkable(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.kind != EntryKind::Separator && entry.enabled)
            .map(|(index, _)| index)
            .collect()
    }

    /// Moves the highlight by one entry, wrapping at the ends.
    ///
    /// Wrapping because a menu is a short list: without it, reaching the last entry from the
    /// first means holding a key down rather than pressing one twice.
    fn move_highlight(&mut self, delta: isize) -> OverlayEffect {
        let walkable = self.walkable();
        let Some(count) = isize::try_from(walkable.len())
            .ok()
            .filter(|count| *count > 0)
        else {
            return OverlayEffect::None;
        };
        let at = self
            .hovered
            .and_then(|current| walkable.iter().position(|index| *index == current));
        let next = match at {
            Some(position) => {
                let position = isize::try_from(position).unwrap_or(0);
                (position + delta).rem_euclid(count)
            }
            // Nothing highlighted yet, so the first press enters from the end it came from:
            // down lands on the top entry, up on the bottom one.
            None if delta < 0 => count - 1,
            None => 0,
        };
        let next = usize::try_from(next).unwrap_or(0);
        self.hovered = walkable.get(next).copied();
        self.scroll_to_hovered();
        OverlayEffect::Redraw
    }

    /// Puts the highlight on the first or last entry it may rest on.
    fn highlight_edge(&mut self, first: bool) -> OverlayEffect {
        let walkable = self.walkable();
        let index = if first {
            walkable.first().copied()
        } else {
            walkable.last().copied()
        };
        if index.is_none() || self.hovered == index {
            return OverlayEffect::None;
        }
        self.hovered = index;
        self.scroll_to_hovered();
        OverlayEffect::Redraw
    }

    /// Scrolls the window by whole entries, clamped to the list's ends.
    fn scroll_rows(&mut self, rows: i32) -> OverlayEffect {
        let limit = self.layout().max_scroll(&self.entries);
        let next = self.scroll.saturating_add_signed(rows as isize).min(limit);
        if next == self.scroll {
            return OverlayEffect::None;
        }
        self.scroll = next;
        OverlayEffect::Redraw
    }

    /// Brings the highlighted entry into the scrolled window.
    ///
    /// The keyboard walks the whole list; the window follows it, the way every scrolled list
    /// behaves. Bounded by the list's length, so a row that cannot fit cannot loop this.
    fn scroll_to_hovered(&mut self) {
        let Some(index) = self.hovered else {
            return;
        };
        if index < self.scroll {
            self.scroll = index;
            return;
        }
        while self.scroll < index && !self.layout().row_visible(&self.entries, index) {
            self.scroll += 1;
        }
    }

    /// Folds one worker answer in, reporting whether anything on screen changed.
    fn apply_navigation_result(&mut self, result: NavigationResult) -> bool {
        if result.generation != self.generation {
            return false;
        }
        let Ok(mut entries) = result.entries else {
            // An error is not "not yet": re-asking a bus that is gone would ask forever.
            self.pending_navigation = None;
            self.retry = None;
            return false;
        };
        if entries.is_empty() {
            // Empty may genuinely mean "not yet": an application that populates on demand
            // fills the level only after it hears the menu opened. What is on screen stays,
            // and the level is re-asked on a bounded, widening ladder.
            self.pending_navigation = None;
            self.schedule_retry(result.trail);
            return false;
        }
        self.retry = None;
        if !result.trail.is_empty() {
            entries.insert(0, dbusmenu::back_entry());
        }
        // An identical answer is not a change: replacing the entries anyway would only reset
        // whatever the user has already highlighted.
        if entries == self.entries && result.trail == self.trail {
            self.pending_navigation = None;
            return false;
        }
        let deeper = result.trail.len() > self.trail.len();
        self.trail = result.trail;
        self.entries = entries;
        self.hovered = None;
        self.scroll = 0;
        self.pending_navigation = None;
        if deeper && let Some(&parent) = self.trail.last() {
            // Entries in hand and about to be shown: the moment the level counts as opened,
            // and some applications populate a level further only after they hear it.
            self.queue_event(MenuEvent {
                id: parent,
                name: "opened",
            });
        }
        true
    }

    /// Books the next re-ask of a level that answered empty, or gives up on it.
    fn schedule_retry(&mut self, trail: Vec<i32>) {
        let attempt = match &self.retry {
            Some(retry) if retry.trail == trail => retry.attempt + 1,
            _ => 0,
        };
        self.retry = retry_delay(attempt).map(|delay| Retry {
            parent: trail.last().copied().unwrap_or(ROOT),
            trail,
            attempt,
            due: Some(Instant::now() + delay),
        });
    }

    /// Sends the booked re-ask once its moment arrives.
    ///
    /// The generation bump is what retires whatever answer the previous ask may still produce;
    /// `due` goes empty so the wait for this answer cannot itself be re-asked, and the answer —
    /// empty again or not — is what books the next step or ends the ladder.
    fn fire_retry_if_due(&mut self, now: Instant) {
        let Some(retry) = self.retry.as_mut() else {
            return;
        };
        if retry.due.take_if(|due| now >= *due).is_none() {
            return;
        }
        let (parent, trail) = (retry.parent, retry.trail.clone());
        self.generation = self.generation.wrapping_add(1);
        self.pending_navigation = Some(NavigationRequest {
            generation: self.generation,
            parent,
            trail,
        });
        self.flush_pending_navigation();
    }

    /// Enters the highlighted submenu, and nothing at all on anything else.
    fn enter_submenu(&mut self) -> OverlayEffect {
        let Some(entry) = self.hovered.and_then(|index| self.entries.get(index)) else {
            return OverlayEffect::None;
        };
        if entry.kind != EntryKind::Submenu {
            return OverlayEffect::None;
        }
        let id = entry.id;
        self.descend(id)
    }
}

impl OverlayFeature for TrayMenuFeature {
    fn prepare_sources(&mut self) -> FeatureSources {
        FeatureSources {
            fds: self
                .worker
                .as_ref()
                .map(|worker| vec![(worker.fd(), crate::platform::timer::POLLIN)])
                .unwrap_or_default(),
            timeout: Some(Duration::from_millis(250)),
        }
    }

    fn sources_ready(&mut self, _events: &[i16]) -> OverlayEffect {
        let results = self
            .worker
            .as_ref()
            .map(|worker| worker.drain())
            .unwrap_or_default();
        let mut redraw = false;
        for result in results {
            if self.apply_navigation_result(result) {
                redraw = true;
            }
        }
        // Ridden on the source tick this feature already keeps, so a booked re-ask needs no
        // timer of its own to come due.
        self.fire_retry_if_due(Instant::now());
        let activation = self.flush_pending_activation();
        self.flush_pending_navigation();
        self.flush_pending_events();
        if matches!(
            activation,
            Some(Admission::Accepted | Admission::Disconnected)
        ) {
            OverlayEffect::Dismiss
        } else if redraw {
            OverlayEffect::Redraw
        } else {
            OverlayEffect::None
        }
    }

    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Layout::placed(width, height, &self.entries, self.anchor, self.scroll).panel
    }

    /// A menu, not a modal — the reference's own distinction. It holds no focus grab, so it
    /// survives another overlay opening, and its outside press arrives on its own surface to
    /// mean close rather than clearing a grab.
    fn is_modal(&self) -> bool {
        false
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        self.hovered.map(|_| PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            // Escape goes back a level before it closes, which is what every menu does: a user
            // who opened a submenu by mistake means to leave the submenu, not the menu.
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            } if !self.trail.is_empty() => self.ascend(),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            } => OverlayEffect::Dismiss,
            // Walking the list. The same highlight the pointer sets, so a menu driven both ways
            // never shows two places at once.
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Down | KeyAction::Tab),
                ..
            } => self.move_highlight(1),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Up | KeyAction::Backtab),
                ..
            } => self.move_highlight(-1),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Home { .. }),
                ..
            } => self.highlight_edge(true),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::End { .. }),
                ..
            } => self.highlight_edge(false),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Activate),
                ..
            } => match self.hovered {
                Some(index) => self.activate(index),
                None => OverlayEffect::None,
            },
            // The two directions a menu goes. Right opens what is under the highlight, left
            // leaves the level — the same pair every menu on every desktop uses.
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Right { .. }),
                ..
            } => self.enter_submenu(),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Left { .. }),
                ..
            } if !self.trail.is_empty() => self.ascend(),
            // The wheel moves the window, not the highlight: a menu taller than the display
            // scrolls, and one that fits ignores the wheel entirely.
            SessionInputEvent::PointerScrolled { rows } if rows != 0 => self.scroll_rows(rows),
            // The press closes when it lands outside, whichever button made it: with no focus
            // grab held, the outside press arrives here rather than clearing a grab, and every
            // button means the same "not this" — the reference's full-screen close area.
            SessionInputEvent::PointerPressed { x, y, .. }
                if !self.layout().panel.contains(x as f32, y as f32) =>
            {
                OverlayEffect::Dismiss
            }
            // Inside the panel only the left button acts, exactly as the reference's rows
            // accept only it; a right or middle release over a row is not a choice.
            SessionInputEvent::PointerReleased {
                x,
                y,
                button: PointerButton::Left,
                ..
            } => self.press(x as f32, y as f32),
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
        scene::compose_in(
            &self.entries,
            self.anchor,
            self.hovered,
            &self.theme,
            width,
            height,
            self.scroll,
            self.language,
        )
    }
}

pub(crate) fn run(
    target: MenuTarget,
    control: crate::platform::control::Server,
) -> Result<(), String> {
    let feature = TrayMenuFeature::new(target);
    if feature.menu.is_some() && feature.worker.is_none() {
        return Err("unable to start tray navigation worker".into());
    }
    OverlaySession::with_control(feature, control).run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::dbusmenu::EntryKind;

    /// A menu with no bus behind it, which is what a session with no tray produces.
    fn detached(entries: Vec<MenuEntry>) -> TrayMenuFeature {
        let mut feature = TrayMenuFeature {
            menu: None,
            anchor: None,
            entries,
            trail: Vec::new(),
            language: crate::shared::i18n::Language::En,
            hovered: None,
            scroll: 0,
            theme: Theme::DEFAULT,
            width: 0,
            height: 0,
            worker: None,
            generation: 0,
            pending_parent: None,
            pending_navigation: None,
            pending_activation: None,
            pending_events: VecDeque::new(),
            retry: None,
        };
        feature.resized(1920, 1080);
        feature
    }

    /// A menu with everything a walk has to step over in it.
    fn walkable_menu() -> Vec<MenuEntry> {
        vec![
            entry(1, "Open", EntryKind::Command, true),
            entry(2, "", EntryKind::Separator, true),
            entry(3, "Unavailable", EntryKind::Command, false),
            entry(4, "Settings", EntryKind::Submenu, true),
            entry(5, "Quit", EntryKind::Command, true),
        ]
    }

    fn press_key(feature: &mut TrayMenuFeature, action: KeyAction) -> OverlayEffect {
        feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(action),
            reset_caret: false,
        })
    }

    #[test]
    fn the_menu_can_be_walked_from_the_keyboard() {
        let mut feature = detached(walkable_menu());

        // Nothing highlighted yet, so down enters at the top.
        press_key(&mut feature, KeyAction::Down);
        assert_eq!(feature.hovered, Some(0));
        // A rule between groups and a greyed entry are both stepped over: a key that landed on
        // either would look like the menu had stopped responding.
        press_key(&mut feature, KeyAction::Down);
        assert_eq!(feature.hovered, Some(3));
        press_key(&mut feature, KeyAction::Down);
        assert_eq!(feature.hovered, Some(4));
        // A menu is a short list, so it wraps rather than making the user hold a key.
        press_key(&mut feature, KeyAction::Down);
        assert_eq!(feature.hovered, Some(0));
        press_key(&mut feature, KeyAction::Up);
        assert_eq!(feature.hovered, Some(4));
    }

    #[test]
    fn up_from_nothing_enters_at_the_bottom() {
        let mut feature = detached(walkable_menu());

        press_key(&mut feature, KeyAction::Up);

        assert_eq!(feature.hovered, Some(4));
    }

    #[test]
    fn home_and_end_reach_the_ends_a_walk_would() {
        let mut feature = detached(walkable_menu());

        press_key(&mut feature, KeyAction::End { extend: false });
        assert_eq!(feature.hovered, Some(4));
        press_key(&mut feature, KeyAction::Home { extend: false });
        assert_eq!(feature.hovered, Some(0));
    }

    #[test]
    fn the_keyboard_shares_the_pointers_highlight() {
        // One highlight, not two. A menu driven both ways must never show the keyboard in one
        // place and the pointer in another.
        let mut feature = detached(walkable_menu());
        let row = feature.layout().row(&feature.entries, 4);

        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (row.x + row.width * 0.5) as i32,
            y: (row.y + row.height * 0.5) as i32,
        });
        assert_eq!(feature.hovered, Some(4));

        // Walking on from where the pointer left it, rather than starting over at the top.
        press_key(&mut feature, KeyAction::Up);
        assert_eq!(feature.hovered, Some(3));
    }

    #[test]
    fn right_opens_a_submenu_and_left_leaves_it() {
        let mut feature = detached(walkable_menu());
        feature.hovered = Some(0);

        // Right on anything but a submenu does nothing at all.
        assert_eq!(
            press_key(
                &mut feature,
                KeyAction::Right {
                    extend: false,
                    by_word: false
                }
            ),
            OverlayEffect::None
        );
        assert!(feature.trail.is_empty());

        // With no bus behind it a descent cannot read the level, so what this pins down is that
        // left is refused at the top — the level a menu must not be able to leave.
        assert_eq!(
            press_key(
                &mut feature,
                KeyAction::Left {
                    extend: false,
                    by_word: false
                }
            ),
            OverlayEffect::None
        );
    }

    #[test]
    fn a_greyed_entry_stays_greyed_when_it_is_pressed() {
        // Drawn so the user can see the thing exists and is unavailable. Sending its press
        // anyway would make the greying a lie.
        let mut feature = detached(walkable_menu());
        feature.hovered = Some(2);

        assert_eq!(
            press_key(&mut feature, KeyAction::Activate),
            OverlayEffect::None
        );
    }

    fn entry(id: i32, label: &str, kind: EntryKind, enabled: bool) -> MenuEntry {
        MenuEntry {
            id,
            label: label.into(),
            kind,
            enabled,
            toggle: None,
            icon: None,
        }
    }

    /// A feature already one level down, as pressing a submenu leaves it.
    fn nested(entries: Vec<MenuEntry>) -> TrayMenuFeature {
        let mut feature = detached(entries);
        feature.trail.push(42);
        feature.entries.insert(0, dbusmenu::back_entry());
        feature
    }

    #[test]
    fn ascend_keeps_the_shortened_trail_for_pending_navigation() {
        let mut feature = detached(Vec::new());
        feature.worker =
            NavigationWorker::without_bus("missing.service".into(), "/missing".into()).ok();
        feature.trail = vec![7, 42];

        feature.ascend();

        assert_eq!(feature.trail, vec![7]);
        assert_eq!(feature.pending_parent, Some(7));
    }

    #[test]
    fn a_submenu_is_left_by_the_row_the_shell_adds() {
        // The application never published a way out, because a panel that replaces itself is
        // this shell's own idea of a submenu.
        let mut feature = nested(vec![entry(9, "Deep", EntryKind::Command, true)]);
        assert_eq!(feature.entries[0].kind, EntryKind::Back);

        let back = feature.layout().row(&feature.entries, 0);
        let effect = feature.press(back.x + 4.0, back.y + back.height * 0.5);

        // No bus behind this feature, so the level comes back empty — what matters is that it
        // left the level rather than closing the menu.
        assert!(!matches!(effect, OverlayEffect::Dismiss));
        assert!(feature.trail.is_empty());
    }

    #[test]
    fn escape_leaves_a_submenu_before_it_leaves_the_menu() {
        // A user who opened a submenu by mistake means to leave the submenu.
        let mut feature = nested(vec![entry(9, "Deep", EntryKind::Command, true)]);

        let inside = feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(KeyAction::Dismiss),
            reset_caret: false,
        });
        assert!(!matches!(inside, OverlayEffect::Dismiss));
        assert!(feature.trail.is_empty());

        let at_root = feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(KeyAction::Dismiss),
            reset_caret: false,
        });
        assert!(matches!(at_root, OverlayEffect::Dismiss));
    }

    /// A worker answer, as the drain hands it to the feature.
    fn answer(
        generation: u64,
        trail: Vec<i32>,
        entries: Result<Vec<MenuEntry>, String>,
    ) -> super::super::worker::NavigationResult {
        super::super::worker::NavigationResult {
            generation,
            trail,
            entries,
        }
    }

    /// A menu long enough that no display holds it.
    fn long_menu() -> Vec<MenuEntry> {
        (1..=60)
            .map(|id| entry(id, &format!("Entry {id}"), EntryKind::Command, true))
            .collect()
    }

    fn wheel(feature: &mut TrayMenuFeature, rows: i32) -> OverlayEffect {
        feature.handle_input(SessionInputEvent::PointerScrolled { rows })
    }

    #[test]
    fn the_wheel_scrolls_a_menu_taller_than_the_display() {
        let mut feature = detached(long_menu());

        assert!(matches!(wheel(&mut feature, 1), OverlayEffect::Redraw));
        assert_eq!(feature.scroll, 1);
        assert!(matches!(wheel(&mut feature, -1), OverlayEffect::Redraw));
        assert_eq!(feature.scroll, 0);
        // The top is the top: scrolling past it changes nothing and asks for no repaint.
        assert!(matches!(wheel(&mut feature, -1), OverlayEffect::None));
    }

    #[test]
    fn a_multi_row_wheel_event_keeps_its_magnitude() {
        let mut feature = detached(long_menu());

        assert!(matches!(wheel(&mut feature, 4), OverlayEffect::Redraw));
        assert_eq!(feature.scroll, 4);
    }

    #[test]
    fn a_menu_that_fits_ignores_the_wheel() {
        let mut feature = detached(walkable_menu());

        assert!(matches!(wheel(&mut feature, 1), OverlayEffect::None));
        assert_eq!(feature.scroll, 0);
    }

    #[test]
    fn the_keyboard_walk_keeps_its_highlight_on_screen() {
        // The keyboard walks the whole list; the window follows it, the way every scrolled
        // list behaves.
        let mut feature = detached(long_menu());
        let last = feature.entries.len() - 1;

        press_key(&mut feature, KeyAction::End { extend: false });
        assert_eq!(feature.hovered, Some(last));
        assert!(feature.layout().row_visible(&feature.entries, last));

        press_key(&mut feature, KeyAction::Home { extend: false });
        assert_eq!(feature.hovered, Some(0));
        assert!(feature.layout().row_visible(&feature.entries, 0));
    }

    #[test]
    fn the_re_ask_ladder_widens_and_then_ends() {
        // A tighter loop is exactly what wedges the slowest on-demand menu servers, and one
        // still empty after three asks is a menu that genuinely has nothing in it.
        assert_eq!(retry_delay(0), Some(Duration::from_millis(300)));
        assert_eq!(retry_delay(1), Some(Duration::from_millis(900)));
        assert_eq!(retry_delay(2), Some(Duration::from_millis(2000)));
        assert_eq!(retry_delay(3), None);
    }

    #[test]
    fn an_empty_answer_books_a_re_ask_and_keeps_what_is_on_screen() {
        let mut feature = detached(walkable_menu());
        let shown = feature.entries.clone();

        assert!(!feature.apply_navigation_result(answer(0, Vec::new(), Ok(Vec::new()))));

        // What was on screen stays on screen; the level is re-asked rather than replaced by
        // an empty panel that may only mean "not yet".
        assert_eq!(feature.entries, shown);
        let retry = feature.retry.as_ref().expect("a re-ask is booked");
        assert_eq!(retry.attempt, 0);
        assert!(retry.due.is_some());
    }

    #[test]
    fn empty_answers_climb_the_ladder_until_it_ends() {
        let mut feature = detached(Vec::new());

        for expected in 0..RETRY_DELAYS.len() {
            feature.apply_navigation_result(answer(0, vec![9], Ok(Vec::new())));
            assert_eq!(
                feature.retry.as_ref().map(|retry| retry.attempt),
                Some(expected)
            );
        }
        feature.apply_navigation_result(answer(0, vec![9], Ok(Vec::new())));

        // The ladder ended: a level still empty after every ask has nothing in it.
        assert!(feature.retry.is_none());
    }

    #[test]
    fn a_due_re_ask_asks_again_and_retires_the_previous_ask() {
        let mut feature = detached(Vec::new());
        feature.apply_navigation_result(answer(0, vec![9], Ok(Vec::new())));
        let due = feature.retry.as_ref().and_then(|retry| retry.due).unwrap();
        let generation_before = feature.generation;

        feature.fire_retry_if_due(due + Duration::from_millis(1));

        // A fresh generation retires whatever the previous ask may still answer, and the wait
        // itself cannot be re-asked while the answer is in flight.
        assert!(feature.generation != generation_before);
        assert_eq!(
            feature.pending_navigation.as_ref().map(|r| r.parent),
            Some(9)
        );
        assert_eq!(feature.retry.as_ref().and_then(|retry| retry.due), None);
    }

    #[test]
    fn a_re_ask_that_is_not_due_yet_stays_booked() {
        let mut feature = detached(Vec::new());
        feature.apply_navigation_result(answer(0, vec![9], Ok(Vec::new())));
        let due = feature.retry.as_ref().and_then(|retry| retry.due).unwrap();

        feature.fire_retry_if_due(due - Duration::from_millis(50));

        assert!(feature.pending_navigation.is_none());
        assert!(feature.retry.as_ref().and_then(|retry| retry.due).is_some());
    }

    #[test]
    fn an_answer_with_entries_ends_the_re_asking() {
        // The whole point of the ladder: an application that populates on demand eventually
        // answers, and the answer replaces the wait.
        let mut feature = detached(Vec::new());
        feature.apply_navigation_result(answer(0, Vec::new(), Ok(Vec::new())));
        assert!(feature.retry.is_some());

        assert!(feature.apply_navigation_result(answer(
            0,
            Vec::new(),
            Ok(vec![entry(1, "Open", EntryKind::Command, true)])
        )));

        assert!(feature.retry.is_none());
        assert_eq!(feature.entries.len(), 1);
    }

    #[test]
    fn a_failed_answer_is_not_re_asked() {
        // An error is not "not yet": re-asking a bus that is gone would ask forever.
        let mut feature = detached(Vec::new());

        feature.apply_navigation_result(answer(0, Vec::new(), Err("gone".into())));

        assert!(feature.retry.is_none());
    }

    #[test]
    fn navigating_retires_the_booked_re_ask() {
        // The user moved; whatever level was being re-asked about is no longer on screen.
        let mut feature = detached(walkable_menu());
        feature.worker =
            NavigationWorker::without_bus("missing.service".into(), "/missing".into()).ok();
        feature.apply_navigation_result(answer(0, vec![9], Ok(Vec::new())));
        assert!(feature.retry.is_some());

        feature.descend(4);

        assert!(feature.retry.is_none());
    }

    #[test]
    fn a_submenu_that_comes_back_empty_is_not_entered() {
        // An application that publishes a submenu with nothing in it would otherwise leave the
        // user looking at a panel holding only its own way out.
        let mut feature = detached(vec![entry(9, "Settings", EntryKind::Submenu, true)]);
        let row = feature.layout().row(&feature.entries, 0);

        let effect = feature.press(row.x + 4.0, row.y + row.height * 0.5);

        assert!(matches!(effect, OverlayEffect::None));
        assert!(feature.trail.is_empty());
    }

    #[test]
    fn the_back_rows_identifier_cannot_be_one_an_application_uses() {
        // Menu identifiers are assigned by the program publishing them and start at zero.
        assert!(dbusmenu::back_entry().id < 0);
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

    fn press_event(x: i32, y: i32, button: PointerButton) -> SessionInputEvent {
        SessionInputEvent::PointerPressed {
            serial: 0,
            time_millis: 0,
            x,
            y,
            button,
        }
    }

    fn release_event(x: i32, y: i32, button: PointerButton) -> SessionInputEvent {
        SessionInputEvent::PointerReleased {
            serial: 0,
            time_millis: 0,
            x,
            y,
            button,
        }
    }

    #[test]
    fn a_press_outside_the_panel_closes_whichever_button_made_it() {
        // With no focus grab held, the outside press is the menu's own to answer — and every
        // button means the same "not this".
        for button in [
            PointerButton::Left,
            PointerButton::Right,
            PointerButton::Middle,
        ] {
            let mut feature = detached(walkable_menu());
            assert!(!feature.layout().panel.contains(0.0, 0.0));
            assert!(matches!(
                feature.handle_input(press_event(0, 0, button)),
                OverlayEffect::Dismiss
            ));
        }
    }

    #[test]
    fn a_press_inside_the_panel_does_not_close() {
        let mut feature = detached(walkable_menu());
        let row = feature.layout().row(&feature.entries, 0);
        let (x, y) = (row.x as i32 + 4, (row.y + row.height * 0.5) as i32);

        assert!(matches!(
            feature.handle_input(press_event(x, y, PointerButton::Right)),
            OverlayEffect::None
        ));
    }

    #[test]
    fn only_the_left_button_chooses_a_row() {
        let mut feature = detached(vec![entry(1, "Open", EntryKind::Command, true)]);
        let row = feature.layout().row(&feature.entries, 0);
        let (x, y) = (row.x as i32 + 4, (row.y + row.height * 0.5) as i32);

        // A right or middle release over a row is not a choice.
        for button in [PointerButton::Right, PointerButton::Middle] {
            assert!(matches!(
                feature.handle_input(release_event(x, y, button)),
                OverlayEffect::None
            ));
            assert!(feature.pending_activation.is_none());
        }
        // The left one is: with no worker to carry it the attempt still closes the menu,
        // which is what proves the release reached the row.
        assert!(matches!(
            feature.handle_input(release_event(x, y, PointerButton::Left)),
            OverlayEffect::Dismiss
        ));
    }

    #[test]
    fn a_disabled_row_never_takes_the_hover() {
        let mut feature = detached(walkable_menu());
        let row = feature.layout().row(&feature.entries, 2);
        let (x, y) = (row.x as i32 + 4, (row.y + row.height * 0.5) as i32);

        assert!(matches!(
            feature.handle_input(SessionInputEvent::PointerMoved { x, y }),
            OverlayEffect::None
        ));
        assert_eq!(feature.hovered, None);
    }

    #[test]
    fn the_highlight_never_lands_on_a_disabled_row() {
        let mut feature = detached(walkable_menu());

        // Walk the whole menu twice over; the disabled row at index 2 is never highlighted.
        for _ in 0..(feature.entries.len() * 2) {
            let _ = press_key(&mut feature, KeyAction::Down);
            assert_ne!(feature.hovered, Some(2));
        }
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;
    use crate::platform::tray;

    /// Builds the feature against whatever is in this session's tray.
    ///
    /// Asserts nothing: a session may run no watcher. What it proves is that the menu-path read
    /// and the layout walk agree with a real application end to end — two reads against two
    /// different interfaces on one item.
    #[test]
    #[ignore = "live session: reads a tray item's menu on the session bus; cargo test -- --ignored"]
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
                item.id,
                feature.entries.len(),
                feature.menu
            );
        }
    }
}
