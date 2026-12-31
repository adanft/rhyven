//! Connects the window's state to the world: input in, reads and launches out.

use super::layout::{Crumb, Layout, Target, crumbs};
use super::model::{Browser, SortKey, Step, ViewMode};
use super::scene::{self, Shown, Thumbnails, View, preview_lines};
use crate::platform::directory_watch::{DirectoryWatcher, RefreshDebounce};
use crate::platform::files::{FilesUpdate, FilesWorker, Preview};
use crate::platform::gio::{self, OpenError};
use crate::platform::places::{self, Place};
use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::platform::{error_notification, preferences};
use crate::runtime::overlay::{
    FeatureSources, OverlayClipboardCompletion, OverlayEffect, OverlayFeature, OverlayScene,
    PointerButton, PointerCursor, SessionInputEvent, editor,
};
use crate::shared::i18n::{Language, tr};
use crate::shared::ui::{Rect, TextStyle};
use crate::theme::Theme;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A folder being written to changes many times a second; it is read again once per pause.
const FOLDER_REFRESH_DELAY: Duration = Duration::from_millis(200);
const THEME_REFRESH_DELAY: Duration = Duration::from_millis(60);
const DOUBLE_CLICK_MILLIS: u32 = 400;
const WHEEL_ROWS: i32 = 3;
/// Thumbnails are decoded at twice their logical size, which is sharp up to a scale of two.
const THUMBNAIL_SIZE: u32 = 176;
/// Past this many, the ones no longer on screen are let go.
const MAX_THUMBNAILS: usize = 400;
/// The most a preview is decoded at, whatever the window's size.
const MAX_PREVIEW: f32 = 2048.0;

pub(super) struct FilesFeature {
    theme: Theme,
    language: Language,
    home: PathBuf,
    browser: Browser,
    crumbs: Vec<Crumb>,
    places: Vec<Place>,
    editor: editor::Interaction,
    /// Whether keys that could mean either go to the filter rather than to the listing.
    filter_focused: bool,
    preview: Option<OpenPreview>,
    thumbnails: Thumbnails,
    worker: FilesWorker,
    folder_watch: Watch,
    theme_watch: Watch,
    size: (i32, i32),
    pointer: Option<(f32, f32)>,
    hovered: Option<Target>,
    last_press: Option<(usize, u32)>,
    started: Instant,
}

struct OpenPreview {
    path: PathBuf,
    shown: Shown,
}

/// One watched directory and the pause that gathers its changes into one. Without a watcher — the
/// directory cannot be watched, or there is none — it simply never reports anything.
struct Watch {
    watcher: Option<DirectoryWatcher>,
    refresh: RefreshDebounce,
    delay: Duration,
}

impl Watch {
    const fn idle(delay: Duration) -> Self {
        Self {
            watcher: None,
            refresh: RefreshDebounce::new(),
            delay,
        }
    }

    fn follow(&mut self, directory: Option<&Path>) {
        self.watcher = directory.and_then(|path| DirectoryWatcher::open(path).ok());
        self.refresh = RefreshDebounce::new();
    }

    /// Takes one turn's readiness and says whether the directory is now worth reading again.
    fn turn(&mut self, ready: i16, now: Duration) -> bool {
        if let Some(watcher) = &mut self.watcher {
            let failed = ready & (POLLERR | POLLHUP | POLLNVAL) != 0;
            if failed {
                watcher.recover();
            }
            if failed || (ready & POLLIN != 0 && watcher.drain().rescan) {
                self.refresh.hint(now, self.delay);
            }
        }
        let due = self.refresh.take_due(now);
        if due && let Some(watcher) = &mut self.watcher {
            watcher.recover();
        }
        due
    }
}

impl FilesFeature {
    pub(super) fn new(start: PathBuf) -> Result<Self, String> {
        let mut theme_watch = Watch::idle(THEME_REFRESH_DELAY);
        theme_watch.follow(preferences::directory_path().as_deref());
        let mut feature = Self {
            theme: preferences::current_theme(),
            language: preferences::session_config().language(),
            home: places::home(),
            browser: Browser::new(start),
            crumbs: Vec::new(),
            places: Vec::new(),
            editor: editor::Interaction::default(),
            filter_focused: false,
            preview: None,
            thumbnails: Thumbnails::new(),
            worker: FilesWorker::start()?,
            folder_watch: Watch::idle(FOLDER_REFRESH_DELAY),
            theme_watch,
            size: (0, 0),
            pointer: None,
            hovered: None,
            last_press: None,
            started: Instant::now(),
        };
        feature.arrive();
        Ok(feature)
    }

    fn layout(&self) -> Layout {
        Layout::new(self.size.0, self.size.1, self.browser.view)
    }

    /// The window is on another folder: read it, and forget everything about the last one.
    fn arrive(&mut self) {
        self.preview = None;
        self.thumbnails.clear();
        self.last_press = None;
        self.filter_focused = false;
        self.editor.cancel();
        // Followed again once it has been read, so a mount that is stuck stalls the worker alone.
        self.folder_watch.follow(None);
        self.crumbs = crumbs(
            self.browser.location(),
            &self.home,
            tr(self.language, "Home"),
        );
        self.places = places::discover();
        self.worker.list(self.browser.location().to_owned());
    }

    fn navigate(&mut self, change: impl FnOnce(&mut Browser) -> bool) -> OverlayEffect {
        if !change(&mut self.browser) {
            return OverlayEffect::None;
        }
        self.arrive();
        self.refresh_hover();
        OverlayEffect::Redraw
    }

    /// Settles what a change moved: the scroll, what the pointer is over, the pictures wanted.
    fn rearranged(&mut self, reveal: bool) -> OverlayEffect {
        self.browser.settle(self.layout().grid, reveal);
        self.refresh_hover();
        self.request_thumbnails();
        OverlayEffect::Redraw
    }

    fn request_thumbnails(&mut self) {
        if self.browser.view != ViewMode::Grid || self.preview.is_some() {
            return;
        }
        let window = self
            .layout()
            .grid
            .visible(self.browser.count(), self.browser.scroll);
        let shown: Vec<PathBuf> = window
            .filter_map(|index| self.browser.entry(index))
            .filter(|entry| entry.pictured)
            .map(|entry| entry.path.clone())
            .collect();
        if self.thumbnails.len() > MAX_THUMBNAILS {
            self.thumbnails.retain(|path, _| shown.contains(path));
        }
        let missing: Vec<PathBuf> = shown
            .into_iter()
            .filter(|path| !self.thumbnails.contains_key(path))
            .collect();
        if !missing.is_empty() {
            self.worker.thumbnails(missing, THUMBNAIL_SIZE);
        }
    }

    fn open(&mut self, index: usize) -> OverlayEffect {
        let Some(entry) = self.browser.entry(index) else {
            return OverlayEffect::None;
        };
        let path = entry.path.clone();
        if entry.is_directory() {
            return self.navigate(|browser| browser.go(path));
        }
        if let Err(error) = gio::open_with_default(&path) {
            let detail = match &error {
                OpenError::NoApplication => tr(
                    self.language,
                    "No application is set to open this kind of file",
                ),
                OpenError::Failed(message) => message,
            };
            error_notification::notify(tr(self.language, "Files"), detail);
        }
        OverlayEffect::None
    }

    fn open_selected(&mut self) -> OverlayEffect {
        self.browser
            .selected
            .map_or(OverlayEffect::None, |index| self.open(index))
    }

    fn step(&mut self, step: Step) -> OverlayEffect {
        self.filter_focused = false;
        self.editor.cancel();
        let columns = self.layout().grid.columns;
        // The caret goes even where the pick stays, so either way there is something to draw.
        if self.browser.step(step, columns) && self.preview.is_some() {
            self.show_preview();
        }
        self.rearranged(true)
    }

    fn show_preview(&mut self) {
        let Some(entry) = self.browser.selected_entry() else {
            self.preview = None;
            return;
        };
        let path = entry.path.clone();
        let shown = if entry.is_directory() {
            Shown::Unavailable
        } else {
            let bounds = self.layout().preview();
            let edge = |length: f32| (length * 2.0).clamp(1.0, MAX_PREVIEW) as u32;
            self.worker
                .preview(path.clone(), (edge(bounds.width), edge(bounds.height)));
            Shown::Loading
        };
        self.preview = Some(OpenPreview { path, shown });
    }

    fn toggle_preview(&mut self) -> OverlayEffect {
        if self.preview.take().is_none() {
            self.show_preview();
        }
        self.rearranged(true)
    }

    fn filter_changed(&mut self) -> OverlayEffect {
        self.preview = None;
        self.browser.filter_changed();
        self.rearranged(true)
    }

    fn edit_filter(&mut self, input: &KeyInput) -> OverlayEffect {
        self.filter_focused = true;
        match self.editor.handle_key(&mut self.browser.query, input) {
            editor::Change::Value => self.filter_changed(),
            editor::Change::Selection => OverlayEffect::Redraw,
            editor::Change::None | editor::Change::Passed => OverlayEffect::None,
        }
    }

    /// `held` is a key repeating itself, which walks a list but opens and closes nothing twice.
    fn key(&mut self, input: &KeyInput, held: bool) -> OverlayEffect {
        let filtering = !self.browser.query.text().is_empty();
        let editing = self.filter_focused && filtering;
        let action = match input {
            // A space only belongs to a name already being typed; before that it is a look.
            KeyInput::Text(text) if text == " " && !editing => {
                return if held {
                    OverlayEffect::None
                } else {
                    self.toggle_preview()
                };
            }
            KeyInput::Text(_) | KeyInput::ComposedText(_) => return self.edit_filter(input),
            KeyInput::Action(action) => *action,
        };
        match action {
            KeyAction::Dismiss if self.preview.is_some() => self.toggle_preview(),
            KeyAction::Dismiss if filtering => {
                self.browser.query.clear();
                self.editor.cancel();
                self.filter_focused = false;
                self.filter_changed()
            }
            // Escape closes a panel. A window is closed by whoever manages windows.
            KeyAction::Dismiss => OverlayEffect::None,
            KeyAction::Activate if held => OverlayEffect::None,
            KeyAction::Activate => self.open_selected(),
            KeyAction::Up => self.step(Step::RowUp),
            KeyAction::Down => self.step(Step::RowDown),
            KeyAction::Backspace { .. } if !filtering => self.navigate(Browser::go_up),
            KeyAction::Left { .. } | KeyAction::Right { .. } if editing => self.edit_filter(input),
            KeyAction::Home { .. } | KeyAction::End { .. } if editing => self.edit_filter(input),
            KeyAction::Home { .. } => self.step(Step::First),
            KeyAction::End { .. } => self.step(Step::Last),
            KeyAction::Left { .. } if self.sideways() => self.step(Step::Previous),
            KeyAction::Right { .. } if self.sideways() => self.step(Step::Next),
            // In a list there is nothing beside a row, so sideways is out of and into folders.
            KeyAction::Left { .. } => self.navigate(Browser::go_up),
            KeyAction::Right { .. } => match self.browser.selected_entry() {
                Some(entry) if entry.is_directory() => self.open_selected(),
                _ => OverlayEffect::None,
            },
            KeyAction::Tab | KeyAction::Backtab => {
                self.filter_focused = !self.filter_focused;
                OverlayEffect::Redraw
            }
            _ => self.edit_filter(input),
        }
    }

    /// Whether left and right move between entries: in a grid, and through a preview.
    fn sideways(&self) -> bool {
        self.browser.view == ViewMode::Grid || self.preview.is_some()
    }

    fn press(&mut self, x: i32, y: i32, time: u32) -> OverlayEffect {
        let layout = self.layout();
        if let Some(at) = self
            .editor
            .boundary(&self.browser.query, layout.filter(), x, y)
        {
            self.filter_focused = true;
            self.editor.press(&mut self.browser.query, at, time, x, y);
            return OverlayEffect::Redraw;
        }
        self.filter_focused = false;
        self.editor.cancel();
        let previous = self.last_press.take();
        match self.target_at((x as f32, y as f32)) {
            None => OverlayEffect::Redraw,
            Some(Target::Back) => self.navigate(Browser::go_back),
            Some(Target::Forward) => self.navigate(Browser::go_forward),
            Some(Target::Up) => self.navigate(Browser::go_up),
            Some(Target::Crumb(index)) => {
                let path = self.crumbs[index].path.clone();
                self.navigate(|browser| browser.go(path))
            }
            Some(Target::Place(index)) => {
                let path = self.places[index].path.clone();
                self.navigate(|browser| browser.go(path))
            }
            Some(Target::Hidden) => {
                self.browser.toggle_hidden();
                self.after_reorder()
            }
            Some(Target::View) => {
                self.browser.toggle_view();
                self.after_reorder()
            }
            Some(Target::Column(key)) => self.sort(key),
            Some(Target::ClosePreview) => self.toggle_preview(),
            Some(Target::Entry(index)) => {
                let again = previous.is_some_and(|(before, at)| {
                    before == index && time.wrapping_sub(at) <= DOUBLE_CLICK_MILLIS
                });
                self.browser.select(index);
                if again {
                    self.open(index);
                } else {
                    self.last_press = Some((index, time));
                }
                OverlayEffect::Redraw
            }
        }
    }

    fn sort(&mut self, key: SortKey) -> OverlayEffect {
        self.browser.sort_by(key);
        self.after_reorder()
    }

    /// The listing changed under an open preview, whose file may no longer be in it.
    fn after_reorder(&mut self) -> OverlayEffect {
        if self.browser.selected.is_none() {
            self.preview = None;
        }
        self.rearranged(true)
    }

    fn wheel(&mut self, rows: i32) -> OverlayEffect {
        let bounds = self.layout().preview();
        let moved = match &mut self.preview {
            Some(OpenPreview {
                shown: Shown::Text { lines, scroll },
                ..
            }) => {
                let last = lines.len().saturating_sub(preview_lines(bounds));
                let next = scroll
                    .saturating_add_signed((rows * WHEEL_ROWS) as isize)
                    .min(last);
                std::mem::replace(scroll, next) != next
            }
            Some(_) => false,
            None => {
                let rows = match self.browser.view {
                    ViewMode::List => rows * WHEEL_ROWS,
                    ViewMode::Grid => rows,
                };
                let window = self.layout().grid;
                self.browser.scroll_by(rows, window)
            }
        };
        if moved {
            self.rearranged(false)
        } else {
            OverlayEffect::None
        }
    }

    fn target_at(&self, point: (f32, f32)) -> Option<Target> {
        self.layout().hit(
            point,
            &self.crumbs,
            self.places.len(),
            self.browser.count(),
            self.browser.scroll,
            self.preview.is_some(),
        )
    }

    fn refresh_hover(&mut self) -> bool {
        let hovered = self.pointer.and_then(|point| self.target_at(point));
        std::mem::replace(&mut self.hovered, hovered) != hovered
    }

    /// Takes what the worker finished. A late answer names a folder or a file no longer wanted.
    fn collect(&mut self) -> OverlayEffect {
        let mut effect = OverlayEffect::None;
        for update in self.worker.drain() {
            match update {
                FilesUpdate::Listed { directory, listing }
                    if directory == self.browser.location() =>
                {
                    let readable = listing.is_ok();
                    let before = self
                        .browser
                        .selected_entry()
                        .map(|entry| entry.path.clone());
                    // Read again because something in it changed. Only a picture that did change
                    // loses its thumbnail, so a download beside it does not make the page flash.
                    if let Ok(listing) = &listing
                        && !self.thumbnails.is_empty()
                    {
                        let unchanged = self.browser.unchanged(listing);
                        self.thumbnails.retain(|path, _| unchanged.contains(path));
                    }
                    self.browser.adopt(listing);
                    if readable && self.folder_watch.watcher.is_none() {
                        self.folder_watch.follow(Some(&directory));
                    }
                    let kept = self.browser.selected_entry().map(|entry| &entry.path);
                    if self.preview.is_some() && kept != before.as_ref() {
                        self.preview = None;
                    }
                    // A pick brought here by going up is shown; one left behind by the wheel stays.
                    effect = self.rearranged(before.is_none());
                }
                FilesUpdate::Thumbnail { path, pixels } => {
                    self.thumbnails.insert(path, pixels.map(Arc::new));
                    effect = OverlayEffect::Redraw;
                }
                FilesUpdate::Previewed { path, preview } => {
                    if let Some(open) = self.preview.as_mut().filter(|open| open.path == path) {
                        open.shown = match preview {
                            Preview::Picture(pixels) => Shown::Picture(Arc::new(pixels)),
                            Preview::Text(lines) => Shown::Text { lines, scroll: 0 },
                            Preview::Unavailable => Shown::Unavailable,
                        };
                        effect = OverlayEffect::Redraw;
                    }
                }
                FilesUpdate::Listed { .. } => {}
            }
        }
        effect
    }

    /// The theme and the language are files too, and this window outlives a change to them.
    fn adopt_preferences(&mut self) -> OverlayEffect {
        self.theme = preferences::current_theme();
        self.language = preferences::session_config().language();
        self.crumbs = crumbs(
            self.browser.location(),
            &self.home,
            tr(self.language, "Home"),
        );
        OverlayEffect::Redraw
    }
}

impl OverlayFeature for FilesFeature {
    fn resized(&mut self, width: i32, height: i32) {
        if self.size == (width, height) {
            return;
        }
        self.size = (width, height);
        self.editor.map = None;
        self.rearranged(true);
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::PointerMoved { x, y } => {
                self.pointer = Some((x as f32, y as f32));
                let boundary =
                    self.editor
                        .boundary(&self.browser.query, self.layout().filter(), x, y);
                let dragged = self.editor.pointer.moved(&mut self.browser.query, boundary);
                if self.refresh_hover() || dragged {
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::PointerLeft => {
                self.pointer = None;
                self.editor.cancel();
                if self.refresh_hover() {
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::PointerPressed {
                x,
                y,
                time_millis,
                button: PointerButton::Left,
                ..
            } => self.press(x, y, time_millis),
            SessionInputEvent::PointerReleased { .. } => {
                self.editor.pointer.released();
                OverlayEffect::None
            }
            SessionInputEvent::PointerScrolled { rows } => self.wheel(rows),
            // Only a real press carries a serial; the session repeats held keys without one.
            SessionInputEvent::Key { input, serial, .. } => self.key(&input, serial == 0),
            // The caret comes and goes with the keyboard.
            SessionInputEvent::KeyboardFocused { .. } | SessionInputEvent::KeyboardUnfocused => {
                OverlayEffect::Redraw
            }
            SessionInputEvent::PointerPressed { .. }
            | SessionInputEvent::CaretVisibilityChanged => OverlayEffect::None,
        }
    }

    fn scene(&self, _: i32, _: i32, caret_visible: bool) -> OverlayScene {
        scene::compose(&View {
            theme: &self.theme,
            language: self.language,
            layout: self.layout(),
            browser: &self.browser,
            crumbs: &self.crumbs,
            places: &self.places,
            thumbnails: &self.thumbnails,
            preview: self.preview.as_ref().map(|open| &open.shown),
            hovered: self.hovered,
            filter: self
                .editor
                .line(&self.browser.query, caret_visible && self.filter_focused),
            filter_focused: self.filter_focused,
        })
    }

    /// All of it: a window has no outside of its own to press.
    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Rect::new(0.0, 0.0, width as f32, height as f32)
    }

    fn is_modal(&self) -> bool {
        false
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        let (x, y) = self.pointer?;
        if self.layout().filter().bounds.contains(x, y) {
            return Some(PointerCursor::Text);
        }
        // Rows keep the arrow, as they do in every file manager: one press only picks.
        match self.hovered? {
            Target::Entry(_) => None,
            Target::Back if !self.browser.can_go_back() => None,
            Target::Forward if !self.browser.can_go_forward() => None,
            Target::Up if !self.browser.can_go_up() => None,
            _ => Some(PointerCursor::Pointer),
        }
    }

    fn editor(&mut self) -> Option<&mut editor::Interaction> {
        Some(&mut self.editor)
    }

    fn measure_text(&mut self, width: &mut dyn FnMut(&str, TextStyle) -> Option<f32>) {
        let mut placed = false;
        for crumb in self.crumbs.iter_mut().filter(|crumb| crumb.width.is_none()) {
            crumb.width = width(&crumb.label, scene::crumb_style());
            placed |= crumb.width.is_some();
        }
        if placed {
            self.refresh_hover();
        }
    }

    fn shows_caret(&self) -> bool {
        self.filter_focused
    }

    fn clipboard_completed(&mut self, completion: OverlayClipboardCompletion) -> OverlayEffect {
        if editor::complete(&mut self.browser.query, completion) {
            self.filter_changed()
        } else {
            OverlayEffect::None
        }
    }

    fn prepare_sources(&mut self) -> FeatureSources {
        let now = self.started.elapsed();
        let watches = [&self.folder_watch, &self.theme_watch];
        FeatureSources {
            fds: std::iter::once((self.worker.fd(), POLLIN))
                .chain(watches.iter().filter_map(|watch| {
                    watch.watcher.as_ref().map(|watcher| (watcher.fd(), POLLIN))
                }))
                .collect(),
            timeout: watches
                .iter()
                .filter_map(|watch| watch.refresh.timeout(now))
                .min(),
        }
    }

    fn sources_ready(&mut self, ready: &[i16]) -> OverlayEffect {
        let now = self.started.elapsed();
        let mut ready = ready.iter().copied();
        let worker = ready.next().unwrap_or_default();
        // In the order they were handed over, skipping whichever had nothing to watch.
        let mut turn = |watch: &mut Watch| {
            let ready = watch.watcher.as_ref().and_then(|_| ready.next());
            watch.turn(ready.unwrap_or_default(), now)
        };
        let folder_changed = turn(&mut self.folder_watch);
        let theme_changed = turn(&mut self.theme_watch);
        if folder_changed {
            self.worker.list(self.browser.location().to_owned());
        }
        let mut effect = OverlayEffect::None;
        if theme_changed {
            effect = self.adopt_preferences();
        }
        if worker != 0 && self.collect() == OverlayEffect::Redraw {
            effect = OverlayEffect::Redraw;
        }
        effect
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "rhyven-files-window-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("inner")).unwrap();
            fs::write(path.join("inner/deep.txt"), "deep").unwrap();
            fs::write(path.join("notes.txt"), "one\ntwo").unwrap();
            fs::write(path.join("readme.txt"), "hi").unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn settle(feature: &mut FilesFeature, done: impl Fn(&FilesFeature) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(feature) {
            assert!(Instant::now() < deadline, "the worker never answered");
            std::thread::sleep(Duration::from_millis(2));
            feature.collect();
        }
    }

    fn opened(folder: &Folder) -> FilesFeature {
        let mut feature = FilesFeature::new(folder.0.clone()).unwrap();
        feature.resized(960, 620);
        settle(&mut feature, |feature| feature.browser.count() == 3);
        feature
    }

    fn press_key(feature: &mut FilesFeature, action: KeyAction) {
        feature.key(&KeyInput::Action(action), false);
    }

    fn type_text(feature: &mut FilesFeature, text: &str) {
        feature.key(&KeyInput::Text(text.into()), false);
    }

    fn picked(feature: &FilesFeature) -> Option<&str> {
        feature
            .browser
            .selected_entry()
            .map(|entry| entry.name.as_str())
    }

    #[test]
    fn enter_goes_into_a_folder_and_backspace_comes_back_out_onto_it() {
        let folder = Folder::new("enter");
        let mut feature = opened(&folder);
        press_key(&mut feature, KeyAction::Down);
        assert_eq!(picked(&feature), Some("inner"));
        press_key(&mut feature, KeyAction::Activate);
        settle(&mut feature, |feature| feature.browser.count() == 1);
        assert_eq!(feature.browser.location(), folder.0.join("inner"));

        press_key(&mut feature, KeyAction::Backspace { by_word: false });
        settle(&mut feature, |feature| feature.browser.count() == 3);
        assert_eq!(picked(&feature), Some("inner"));
    }

    #[test]
    fn typing_filters_and_escape_undoes_one_thing_at_a_time_without_closing() {
        let folder = Folder::new("filter");
        let mut feature = opened(&folder);
        type_text(&mut feature, "note");
        assert_eq!(picked(&feature), Some("notes.txt"));
        assert!(feature.shows_caret());
        press_key(&mut feature, KeyAction::Home { extend: false });
        assert!(feature.shows_caret(), "still editing the name");

        // Off the field, a space is a look again rather than a letter.
        press_key(&mut feature, KeyAction::Down);
        assert!(!feature.shows_caret());
        type_text(&mut feature, " ");
        assert!(feature.preview.is_some());
        assert_eq!(feature.browser.query.text(), "note");

        press_key(&mut feature, KeyAction::Dismiss);
        assert!(feature.preview.is_none());
        assert_eq!(feature.browser.count(), 1);
        press_key(&mut feature, KeyAction::Dismiss);
        assert_eq!(feature.browser.count(), 3);
        assert_eq!(
            feature.key(&KeyInput::Action(KeyAction::Dismiss), false),
            OverlayEffect::None
        );
    }

    #[test]
    fn a_space_belongs_to_the_name_being_typed() {
        let folder = Folder::new("space");
        let mut feature = opened(&folder);
        type_text(&mut feature, "my");
        type_text(&mut feature, " ");
        assert_eq!(feature.browser.query.text(), "my ");
        assert!(feature.preview.is_none());
    }

    #[test]
    fn a_preview_follows_the_pick_and_a_held_space_does_not_flicker_it() {
        let folder = Folder::new("preview");
        let mut feature = opened(&folder);
        feature.browser.select(1);
        type_text(&mut feature, " ");
        settle(&mut feature, |feature| {
            matches!(&feature.preview, Some(OpenPreview { shown: Shown::Text { lines, .. }, .. })
                if lines == &["one", "two"])
        });
        feature.key(&KeyInput::Text(" ".into()), true);
        assert!(feature.preview.is_some());

        press_key(
            &mut feature,
            KeyAction::Right {
                extend: false,
                by_word: false,
            },
        );
        settle(&mut feature, |feature| {
            matches!(&feature.preview, Some(OpenPreview { shown: Shown::Text { lines, .. }, .. })
                if lines == &["hi"])
        });
    }

    #[test]
    fn one_press_picks_and_only_a_quick_second_one_opens() {
        let folder = Folder::new("press");
        let mut feature = opened(&folder);
        let bounds = feature.layout().slot(0);
        let (x, y) = (bounds.x as i32 + 40, bounds.y as i32 + 10);
        feature.press(x, y, 1000);
        assert_eq!(picked(&feature), Some("inner"));
        feature.press(x, y, 1000 + DOUBLE_CLICK_MILLIS + 1);
        assert_eq!(feature.browser.location(), folder.0, "two slow presses");
        feature.press(x, y, 1000 + DOUBLE_CLICK_MILLIS + 200);
        assert_eq!(feature.browser.location(), folder.0.join("inner"));
    }

    #[test]
    fn a_file_appearing_shows_up_and_the_pick_stays_where_it_was() {
        let folder = Folder::new("watch");
        let mut feature = opened(&folder);
        feature.browser.select(2);
        assert!(feature.folder_watch.watcher.is_some(), "followed once read");
        fs::write(folder.0.join("a-new-one.txt"), "").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while feature.browser.count() != 4 {
            assert!(Instant::now() < deadline, "the new file never appeared");
            std::thread::sleep(Duration::from_millis(10));
            // Every source reports readable; each one copes with having had nothing to say.
            let ready = vec![POLLIN; feature.prepare_sources().fds.len()];
            feature.sources_ready(&ready);
        }
        assert_eq!(picked(&feature), Some("readme.txt"));
    }

    #[test]
    fn a_folder_that_cannot_be_read_says_so_and_can_be_left() {
        let folder = Folder::new("gone");
        let mut feature = opened(&folder);
        let missing = folder.0.join("missing");
        feature.navigate(|browser| browser.go(missing));
        settle(&mut feature, |feature| {
            matches!(
                feature.browser.contents,
                super::super::model::Contents::Failed(_)
            )
        });
        assert!(!feature.scene(960, 620, false).text.is_empty());
        feature.navigate(Browser::go_back);
        settle(&mut feature, |feature| feature.browser.count() == 3);
    }

    /// Both views, a preview and the smallest window all draw, each from the same state.
    #[test]
    fn every_state_draws_at_every_size() {
        let folder = Folder::new("draw");
        let mut feature = opened(&folder);
        for size in [super::super::MIN_SIZE, (960, 620), (2560, 1440)] {
            feature.resized(size.0, size.1);
            for _ in 0..2 {
                feature.browser.toggle_view();
                let scene = feature.scene(size.0, size.1, false);
                assert!(!scene.shapes.is_empty());
                assert_eq!(scene.icons.len(), 3, "one icon for each entry");
                assert!(
                    scene.icon_requests.len() < scene.icons.len(),
                    "asked for once"
                );
            }
        }
    }
}
