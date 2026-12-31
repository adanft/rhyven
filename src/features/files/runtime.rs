//! Connects the window's state to the world: input in, reads and launches out.

use super::clipboard::{self, Clipboard, Pasted};
use super::dialog::{Choice, Dialog};
use super::drag::{self, Grab, Into as DropInto, Mark, Over, Spot};
use super::jobs::{Jobs, News};
use super::layout::{Crumb, Layout, Target, crumbs};
use super::menu::{Command, Menu, Situation};
use super::model::{Browser, Contents, SortKey, Step, ViewMode, order_from_words, order_in_words};
use super::properties::Properties;
use super::scene::{self, Job, Shown, Thumbnails, View, preview_lines};
use super::sidebar::{self, Leads, Row};
use super::typed_path::{self, TypedPath};
use crate::platform::archive;
use crate::platform::details::{Inspection, Totals};
use crate::platform::directory_watch::{DirectoryWatcher, RefreshDebounce};
use crate::platform::drives::{Drive, DriveError, DriveId, DrivesUpdate, DrivesWorker};
use crate::platform::file_ops::{Conflict, Outcome, Problem, Reason, Request, valid_name};
use crate::platform::files::{FileEntry, FilesUpdate, FilesWorker, FolderError, Preview};
use crate::platform::gio::OpenError;
use crate::platform::places::{self, Location, Place};
use crate::platform::process::{self, ProcessError};
use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL};
use crate::platform::xkb::{KeyAction, KeyInput, Modifiers};
use crate::platform::{default_apps, error_notification, preferences, trash};
use crate::runtime::overlay::{
    DragOver, FeatureSources, OverlayClipboardCompletion, OverlayClipboardIntent, OverlayEffect,
    OverlayFeature, OverlayScene, PointerButton, PointerCursor, SessionInputEvent, editor,
};
use crate::shared::i18n::{Language, tr};
use crate::shared::ui::{Rect, TextStyle};
use crate::theme::Theme;
use std::ffi::CStr;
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
/// Between two rows scrolled by holding something at the edge of the listing. A row of tiles is as
/// tall as four of a list.
const EDGE_PAUSE_LIST: Duration = Duration::from_millis(80);
const EDGE_PAUSE_GRID: Duration = Duration::from_millis(280);
/// Opening more files than this at once is taken for a slip.
const MAX_OPENED: usize = 10;

pub(super) struct FilesFeature {
    theme: Theme,
    language: Language,
    home: PathBuf,
    browser: Browser,
    crumbs: Vec<Crumb>,
    places: Vec<Place>,
    drives: Vec<Drive>,
    /// What the sidebar shows, made of the two above.
    rows: Vec<Row>,
    drives_worker: DrivesWorker,
    /// Drives something was asked of, until it has been done.
    busy_drives: Vec<DriveId>,
    /// The drive to go to once it is mounted.
    opening: Option<DriveId>,
    editor: editor::Interaction,
    typed_path: Option<TypedPath>,
    /// The window went to a path somebody typed, which may turn out to be a file.
    seeking: bool,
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
    modifiers: Modifiers,
    menu: Option<Menu>,
    dialog: Option<Dialog>,
    /// For the field of a question, apart from the filter's: each keeps its own caret and clicks.
    dialog_editor: editor::Interaction,
    dialog_hover: Option<Choice>,
    /// Looking at what the properties on screen are about.
    inspection: Option<Inspection>,
    /// Asked by the work while another question was open, and waiting its turn.
    waiting: Option<Conflict>,
    /// Counts questions, so a paste asked for in one never lands in the next.
    questions: u64,
    /// Where a box being dragged started, as a place in the whole listing.
    band: Option<(f32, f32)>,
    /// The entry being pressed.
    grab: Option<Grab>,
    /// What this window is dragging, wherever the pointer has taken it.
    dragging: Option<Vec<PathBuf>>,
    /// What is over the window, and where it would go.
    over: Option<Over>,
    spot: Option<Spot>,
    /// Let go here, and on its way: where to, and whether as a copy.
    landing: Option<(DropInto, Over, bool)>,
    /// When the listing last scrolled under a drag held at its edge.
    edge_scrolled: Duration,
    jobs: Jobs,
    clipboard: Clipboard,
    /// The window closes as soon as what is being done has stopped.
    leaving: bool,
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
            drives: Vec::new(),
            rows: Vec::new(),
            drives_worker: DrivesWorker::start()?,
            busy_drives: Vec::new(),
            opening: None,
            editor: editor::Interaction::default(),
            typed_path: None,
            seeking: false,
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
            modifiers: Modifiers::default(),
            menu: None,
            dialog: None,
            dialog_editor: editor::Interaction::default(),
            dialog_hover: None,
            inspection: None,
            waiting: None,
            questions: 0,
            band: None,
            grab: None,
            dragging: None,
            over: None,
            spot: None,
            landing: None,
            edge_scrolled: Duration::ZERO,
            jobs: Jobs::start()?,
            clipboard: Clipboard::default(),
            leaving: false,
            started: Instant::now(),
        };
        if preferences::files_as_list() {
            feature.browser.view = ViewMode::List;
        }
        let order = preferences::files_order();
        if let Some((sort, descending)) = order.as_deref().and_then(order_from_words) {
            feature.browser.sort = sort;
            feature.browser.descending = descending;
        }
        feature.arrive();
        Ok(feature)
    }

    /// Has these picked once the folder is read.
    pub(super) fn picking(mut self, files: Vec<PathBuf>) -> Self {
        self.browser.expect(files);
        self
    }

    fn layout(&self) -> Layout {
        Layout::new(self.size.0, self.size.1, self.browser.view)
    }

    /// The window is on another folder: read it, and forget everything about the last one.
    fn arrive(&mut self) {
        self.preview = None;
        self.menu = None;
        self.band = None;
        self.grab = None;
        self.thumbnails.clear();
        self.last_press = None;
        self.filter_focused = false;
        self.typed_path = None;
        self.seeking = false;
        self.editor.cancel();
        // Followed again once it has been read, so a mount that is stuck stalls the worker alone.
        self.folder_watch.follow(None);
        self.crumbs = crumbs(self.browser.location(), &self.home, self.language);
        self.opening = None;
        self.refresh_places();
        self.worker.list(self.browser.location().clone());
    }

    fn refresh_places(&mut self) {
        self.places = places::discover();
        self.refresh_rows();
    }

    fn refresh_rows(&mut self) {
        self.rows = sidebar::rows(&self.places, &self.drives, &self.busy_drives);
    }

    /// Goes where a row of the sidebar leads, mounting it first if it has to be.
    fn open_row(&mut self, index: usize) -> OverlayEffect {
        match self.rows[index].leads.clone() {
            Leads::To(location) => self.navigate(|browser| browser.go(location)),
            Leads::Unmounted(id) => {
                self.opening = Some(id);
                self.drives_worker.mount(id);
                self.asked_of(id)
            }
        }
    }

    fn eject_row(&mut self, index: usize) -> OverlayEffect {
        let Some(id) = self.rows[index].eject else {
            return OverlayEffect::None;
        };
        self.drives_worker.eject(id);
        self.asked_of(id)
    }

    fn asked_of(&mut self, id: DriveId) -> OverlayEffect {
        self.busy_drives.push(id);
        self.refresh_rows();
        self.refresh_hover();
        OverlayEffect::Redraw
    }

    /// Takes what became of the drives.
    fn collect_drives(&mut self) -> OverlayEffect {
        let updates = self.drives_worker.drain();
        self.take_drives(updates)
    }

    fn take_drives(&mut self, updates: Vec<DrivesUpdate>) -> OverlayEffect {
        if updates.is_empty() {
            return OverlayEffect::None;
        }
        for update in updates {
            match update {
                DrivesUpdate::Listed(drives) => {
                    let lost = sidebar::lost_under(self.browser.location(), &self.drives, &drives);
                    self.drives = drives;
                    // The folder went with its drive, let go here or pulled out.
                    if lost.is_some() {
                        let home = Location::Folder(self.home.clone());
                        self.navigate(|browser| browser.go(home));
                    }
                }
                DrivesUpdate::Mounted { id, path } => {
                    if self.opening == Some(id) {
                        self.navigate(|browser| browser.go(Location::Folder(path)));
                    }
                }
                DrivesUpdate::Settled { id, failure } => {
                    self.busy_drives.retain(|busy| *busy != id);
                    if let Some((name, error)) = failure {
                        let reason = match &error {
                            DriveError::Busy => tr(self.language, "Something is still using it"),
                            DriveError::Denied => {
                                tr(self.language, "You do not have permission to do this")
                            }
                            DriveError::Other(message) => message,
                        };
                        let title = tr(self.language, "Files");
                        error_notification::notify(title, &format!("{name}: {reason}"));
                    }
                }
            }
        }
        self.refresh_places();
        self.refresh_hover();
        OverlayEffect::Redraw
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
        // Looked at and not opened: what is in the trash is not where anything should be worked on.
        if entry.trashed.is_some() {
            self.show_preview();
            return self.rearranged(true);
        }
        if entry.is_directory() {
            return self.navigate(|browser| browser.go(Location::Folder(path)));
        }
        self.open_file(&path);
        OverlayEffect::None
    }

    fn open_file(&self, path: &Path) {
        // Whichever were opened before and have been closed since.
        process::reap();
        if let Err(error) = default_apps::open(path) {
            let detail = match &error {
                OpenError::NoApplication => tr(
                    self.language,
                    "No application is set to open this kind of file",
                ),
                OpenError::Failed(message) => message,
            };
            error_notification::notify(tr(self.language, "Files"), detail);
        }
    }

    /// One entry opens whatever it is. Several open as files; a window can only be in one folder.
    fn open_selected(&mut self) -> OverlayEffect {
        if self.browser.selection.len() < 2 {
            let cursor = self.browser.selection.cursor();
            return cursor.map_or(OverlayEffect::None, |index| self.open(index));
        }
        let files: Vec<PathBuf> = self
            .browser
            .picked()
            .filter(|entry| !entry.is_directory() && entry.trashed.is_none())
            .map(|entry| entry.path.clone())
            .collect();
        if files.len() > MAX_OPENED {
            let message = tr(self.language, "Too many files to open at once");
            error_notification::notify(tr(self.language, "Files"), message);
            return OverlayEffect::None;
        }
        for path in &files {
            self.open_file(path);
        }
        OverlayEffect::None
    }

    fn picked_paths(&self) -> Vec<PathBuf> {
        let picked = self.browser.picked();
        picked.map(|entry| entry.path.clone()).collect()
    }

    fn run(&mut self, command: Command) -> OverlayEffect {
        if !command.belongs(self.browser.in_trash()) {
            return OverlayEffect::None;
        }
        match command {
            Command::Open => return self.open_selected(),
            Command::Cut => self.clipboard.take(self.picked_paths(), true),
            Command::Copy => self.clipboard.take(self.picked_paths(), false),
            Command::Paste => {
                if let Some(folder) = self.browser.folder() {
                    let pasted = self.clipboard.paste(folder.to_owned());
                    self.pasted(pasted);
                }
            }
            Command::Trash => {
                let paths = self.picked_paths();
                if !paths.is_empty() {
                    self.preview = None;
                    self.jobs.submit(Request::Trash { paths });
                }
            }
            Command::Restore => {
                let picked = self.browser.picked();
                let items: Vec<_> = picked.filter_map(|entry| entry.trashed.clone()).collect();
                if !items.is_empty() {
                    self.preview = None;
                    self.jobs.submit(Request::Restore { items });
                }
            }
            Command::EmptyTrash => {
                if self.browser.can_empty() {
                    self.ask(Dialog::Emptying(self.browser.trashed()));
                }
            }
            Command::Terminal => self.open_terminal(),
            Command::Undo => self.jobs.undo(),
            Command::Properties => self.show_properties(),
            Command::Extract => {
                if let Some(into) = self.browser.folder() {
                    let archives = self.picked_paths();
                    let into = into.to_owned();
                    self.jobs.submit(Request::Extract { archives, into });
                }
            }
            Command::Compress => self.compress(),
            Command::SelectAll => self.browser.select_all(),
            Command::Sort(key) => return self.sort(key),
            // Drawn as out of reach in a folder that did not open, and so it is.
            Command::NewFolder => {
                if self.browser.contents == Contents::Ready {
                    self.ask(Dialog::new_folder(self.language));
                }
            }
            Command::Rename => {
                if let (Some(entry), 1) =
                    (self.browser.selected_entry(), self.browser.selection.len())
                {
                    let dialog =
                        Dialog::rename(entry.path.clone(), &entry.name, entry.is_directory());
                    self.ask(dialog);
                }
            }
        }
        OverlayEffect::Redraw
    }

    /// One thing gives the archive its name, and several the folder they are in.
    fn compress(&mut self) {
        let sources = self.picked_paths();
        let folder = self.browser.picked().next().map(FileEntry::is_directory);
        let (Some(into), Some(first)) = (self.browser.folder(), sources.first()) else {
            return;
        };
        let named = match sources.len() {
            // A folder is called what it is called, dots and all.
            1 if folder == Some(true) => first.file_name(),
            1 => first.file_stem(),
            _ => into.file_name(),
        };
        let name = named.map_or_else(
            || tr(self.language, "Archive").to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let request = Request::Compress {
            into: into.to_owned(),
            name: format!("{name}.zip"),
            sources,
        };
        self.jobs.submit(request);
    }

    /// Of what is picked, or of the folder when nothing is.
    fn show_properties(&mut self) {
        let entries: Vec<&FileEntry> = self.browser.picked().collect();
        let mut paths: Vec<PathBuf> = entries.iter().map(|entry| entry.path.clone()).collect();
        paths.extend(
            self.browser
                .folder()
                .filter(|_| paths.is_empty())
                .map(Path::to_owned),
        );
        let Some(first) = paths.first() else {
            return;
        };
        let known = entries.first();
        let trashed = known.and_then(|entry| entry.trashed.as_ref());
        // What is in the trash is said to be where it was.
        let place = trashed.map_or(first.as_path(), |trashed| trashed.known_as());
        let place = place.parent().unwrap_or(place).display().to_string();
        let name = match (paths.len(), known) {
            (1, Some(entry)) => entry.name.clone(),
            (1, None) => first
                .file_name()
                .unwrap_or(first.as_os_str())
                .display()
                .to_string(),
            (many, _) => format!("{many} {}", tr(self.language, "items")),
        };
        let properties = Properties {
            name,
            place,
            folder: known.is_none_or(|entry| entry.is_directory()),
            fixed: trashed.is_some(),
            details: None,
            totals: Totals::default(),
            paths,
        };
        self.ask(Dialog::Properties(Box::new(properties)));
        self.inspect();
    }

    /// Looks, again if need be, at what the properties on screen are about.
    fn inspect(&mut self) {
        self.inspection = match &self.dialog {
            Some(Dialog::Properties(properties)) => {
                Inspection::start(properties.paths.clone()).ok()
            }
            _ => None,
        };
    }

    /// Takes what has been found out so far.
    fn collect_details(&mut self) -> OverlayEffect {
        let (Some(inspection), Some(Dialog::Properties(properties))) =
            (&self.inspection, &mut self.dialog)
        else {
            return OverlayEffect::None;
        };
        let (details, totals) = inspection.latest();
        // Looking again starts from nothing, and what is on screen stands until there is something.
        let nothing_yet = details.is_none() && totals == Totals::default();
        if nothing_yet || (&details, totals) == (&properties.details, properties.totals) {
            return OverlayEffect::None;
        }
        properties.details = details;
        properties.totals = totals;
        OverlayEffect::Redraw
    }

    /// Where a terminal opened now would stand: in the one folder picked, or in this one.
    fn terminal_folder(&self) -> Option<&Path> {
        if self.browser.selection.is_empty() {
            return self.browser.folder();
        }
        let entry = self.browser.selected_entry()?;
        (self.browser.selection.len() == 1 && entry.is_directory()).then_some(&*entry.path)
    }

    fn open_terminal(&self) {
        let Some(folder) = self.terminal_folder() else {
            return;
        };
        // Whichever were opened before and have been closed since.
        process::reap();
        if let Err(error) = process::open_terminal(folder) {
            let detail = match error {
                ProcessError::Command(_) => tr(self.language, "No terminal was found").to_owned(),
                error => error.to_string(),
            };
            error_notification::notify(tr(self.language, "Files"), &detail);
        }
    }

    fn pasted(&mut self, pasted: Pasted) {
        match pasted {
            Pasted::Nothing => {}
            Pasted::Files(request) => self.jobs.submit(request),
            Pasted::Elsewhere => {
                let message = tr(self.language, "Only files on this computer can be pasted");
                error_notification::notify(tr(self.language, "Files"), message);
            }
        }
    }

    fn ask(&mut self, dialog: Dialog) {
        self.typed_path = None;
        self.menu = None;
        self.band = None;
        self.questions += 1;
        self.dialog_editor = editor::Interaction::default();
        self.dialog = Some(dialog);
        self.inspection = None;
        self.dialog_hover = None;
        self.hovered = None;
    }

    fn close_dialog(&mut self) {
        self.dialog = None;
        self.inspection = None;
        self.dialog_hover = None;
        self.questions += 1;
        self.refresh_hover();
        if let Some(conflict) = self.waiting.take().filter(|_| !self.leaving) {
            self.ask(Dialog::Conflict {
                conflict,
                always: false,
            });
        }
    }

    fn choose(&mut self, choice: Choice) -> OverlayEffect {
        match (choice, &mut self.dialog) {
            (_, None) => return OverlayEffect::None,
            (Choice::Always, Some(Dialog::Conflict { always, .. })) => *always = !*always,
            (Choice::Answer(answer), Some(Dialog::Conflict { always, .. })) => {
                let always = *always;
                self.jobs.answer(answer, always);
                self.close_dialog();
            }
            (Choice::Leave, _) => {
                self.leaving = true;
                self.close_dialog();
                self.jobs.cancel();
                // It may have finished while the question was open, and will not say so again.
                if !self.jobs.busy() {
                    return OverlayEffect::Dismiss;
                }
            }
            (
                Choice::Confirm,
                Some(Dialog::Name {
                    renaming,
                    input,
                    original,
                    error,
                }),
            ) => {
                let name = input.text().to_owned();
                if renaming.is_some() && name == *original {
                    self.close_dialog();
                    return OverlayEffect::Redraw;
                }
                let folder = renaming
                    .as_deref()
                    .and_then(Path::parent)
                    .or(self.browser.folder());
                let Some(folder) = folder.map(Path::to_owned) else {
                    self.close_dialog();
                    return OverlayEffect::Redraw;
                };
                if valid_name(&name).is_err() {
                    *error = Some("This name cannot be used");
                    return OverlayEffect::Redraw;
                }
                // Said here where it can still be changed. The operation makes sure of it again.
                if self.browser.holds(&folder.join(&name)) {
                    *error = Some("This name is already taken");
                    return OverlayEffect::Redraw;
                }
                let request = match renaming.take() {
                    Some(path) => Request::Rename { path, name },
                    None => Request::NewFolder {
                        parent: folder,
                        name,
                    },
                };
                self.jobs.submit(request);
                self.close_dialog();
            }
            (Choice::Permission(bit), Some(Dialog::Properties(properties))) => {
                let details = properties.details.as_mut();
                if let Some(permissions) = details.and_then(|it| it.permissions.as_mut()) {
                    // Shown at once, and read again when it is done, or was not.
                    *permissions ^= bit;
                    let request = Request::Permit {
                        path: properties.paths[0].clone(),
                        permissions: *permissions,
                    };
                    self.jobs.submit(request);
                }
            }
            (Choice::Confirm, Some(Dialog::Emptying(items))) => {
                let items = std::mem::take(items);
                self.preview = None;
                self.jobs.submit(Request::EmptyTrash { items });
                self.close_dialog();
            }
            _ => self.close_dialog(),
        }
        OverlayEffect::Redraw
    }

    fn type_path(&mut self) -> OverlayEffect {
        // A new field, so that nothing on its way to the last one lands in it.
        self.questions += 1;
        self.preview = None;
        self.filter_focused = false;
        self.editor.cancel();
        self.typed_path = Some(TypedPath::from(self.browser.folder()));
        self.refresh_hover();
        OverlayEffect::Redraw
    }

    fn leave_path(&mut self) -> OverlayEffect {
        self.questions += 1;
        self.typed_path = None;
        self.refresh_hover();
        OverlayEffect::Redraw
    }

    /// Goes to a path as it was typed. Whether it is there is found out by reading it, away from
    /// this thread, and a file shows the folder it is in.
    fn seek(&mut self, typed: &str) -> OverlayEffect {
        let Some(path) = typed_path::meant(typed, self.browser.folder(), &self.home) else {
            return self.leave_path();
        };
        let effect = self.navigate(|browser| browser.go(Location::Folder(path)));
        if effect == OverlayEffect::None {
            return self.leave_path();
        }
        self.seeking = true;
        effect
    }

    /// The path that was typed is a file's: shows its folder, with the file picked for having just
    /// been left. None when it has no folder.
    fn show_sought(&mut self) -> Option<OverlayEffect> {
        let folder = Location::Folder(self.browser.folder()?.parent()?.to_owned());
        Some(self.navigate(|browser| browser.go_instead(folder)))
    }

    /// While a path is being typed the keys are for it, and so is the pointer over its field. None
    /// leaves the event to the rest of the window.
    fn path_input(&mut self, event: &SessionInputEvent) -> Option<OverlayEffect> {
        let field = self.layout().path_field();
        let typed = self.typed_path.as_mut()?;
        match event {
            SessionInputEvent::Key { input, serial, .. } => Some(match input {
                KeyInput::Action(KeyAction::Dismiss) => self.leave_path(),
                KeyInput::Action(KeyAction::Activate) if *serial == 0 => OverlayEffect::None,
                KeyInput::Action(KeyAction::Activate) => {
                    let path = typed.input.text().to_owned();
                    self.seek(&path)
                }
                key => {
                    typed.editor.handle_key(&mut typed.input, key);
                    OverlayEffect::Redraw
                }
            }),
            SessionInputEvent::PointerPressed {
                x,
                y,
                time_millis,
                button,
                ..
            } => {
                let at = typed.editor.boundary(&typed.input, field, *x, *y);
                if let Some(at) = at.filter(|_| *button == PointerButton::Left) {
                    let time = *time_millis;
                    typed.editor.press(&mut typed.input, at, time, *x, *y);
                    return Some(OverlayEffect::Redraw);
                }
                // A press anywhere else is for what it is on.
                self.leave_path();
                None
            }
            SessionInputEvent::PointerMoved { x, y } => {
                let at = typed.editor.boundary(&typed.input, field, *x, *y);
                let dragged = typed.editor.pointer.moved(&mut typed.input, at);
                dragged.then(|| {
                    self.pointer = Some((*x as f32, *y as f32));
                    OverlayEffect::Redraw
                })
            }
            SessionInputEvent::PointerReleased { .. } => {
                typed.editor.pointer.released();
                None
            }
            _ => None,
        }
    }

    /// While a question is open every input is for it.
    fn dialog_input(&mut self, event: &SessionInputEvent) -> OverlayEffect {
        let (size, language) = (self.size, self.language);
        let Some(dialog) = &mut self.dialog else {
            return OverlayEffect::None;
        };
        let field = dialog.field(size);
        let boundary = |dialog: &Dialog, editor: &editor::Interaction, x, y| match dialog {
            Dialog::Name { input, .. } => editor.boundary(input, field?, x, y),
            _ => None,
        };
        match event {
            SessionInputEvent::PointerMoved { x, y } => {
                self.pointer = Some((*x as f32, *y as f32));
                let at = boundary(dialog, &self.dialog_editor, *x, *y);
                let dragged = match dialog {
                    Dialog::Name { input, .. } => self.dialog_editor.pointer.moved(input, at),
                    _ => false,
                };
                let hovered = dialog.at(*x as f32, *y as f32, size, language);
                if std::mem::replace(&mut self.dialog_hover, hovered) != hovered || dragged {
                    return OverlayEffect::Redraw;
                }
                OverlayEffect::None
            }
            SessionInputEvent::PointerPressed {
                x,
                y,
                time_millis,
                button: PointerButton::Left,
                ..
            } => {
                let at = boundary(dialog, &self.dialog_editor, *x, *y);
                if let (Some(at), Dialog::Name { input, .. }) = (at, &mut *dialog) {
                    self.dialog_editor.press(input, at, *time_millis, *x, *y);
                    return OverlayEffect::Redraw;
                }
                let choice = dialog.at(*x as f32, *y as f32, size, language);
                choice.map_or(OverlayEffect::None, |choice| self.choose(choice))
            }
            SessionInputEvent::PointerReleased { .. } => {
                self.dialog_editor.pointer.released();
                OverlayEffect::None
            }
            SessionInputEvent::Key { input, serial, .. } => match input {
                KeyInput::Action(KeyAction::Dismiss) => {
                    let choice = dialog.dismissal();
                    self.choose(choice)
                }
                // A key still held from what opened the question does not answer it.
                KeyInput::Action(KeyAction::Activate) if *serial == 0 => OverlayEffect::None,
                KeyInput::Action(KeyAction::Activate) => {
                    let choice = dialog.default_choice();
                    self.choose(choice)
                }
                key => {
                    if let Dialog::Name { input, error, .. } = dialog
                        && self.dialog_editor.handle_key(input, key) == editor::Change::Value
                    {
                        *error = None;
                    }
                    OverlayEffect::Redraw
                }
            },
            _ => OverlayEffect::Redraw,
        }
    }

    /// While the menu is open a press picks from it or puts it away, and nothing else.
    fn menu_input(&mut self, event: &SessionInputEvent) -> OverlayEffect {
        let Some(menu) = &mut self.menu else {
            return OverlayEffect::None;
        };
        let chosen = match event {
            SessionInputEvent::PointerMoved { x, y } => {
                self.pointer = Some((*x as f32, *y as f32));
                let over = menu.at(*x as f32, *y as f32);
                if over.is_none() || over == menu.highlighted {
                    return OverlayEffect::None;
                }
                menu.highlighted = over;
                return OverlayEffect::Redraw;
            }
            SessionInputEvent::PointerPressed { x, y, .. } => menu.at(*x as f32, *y as f32),
            SessionInputEvent::Key { input, serial, .. } => match input {
                KeyInput::Action(action @ (KeyAction::Up | KeyAction::Down)) => {
                    menu.step(*action == KeyAction::Down);
                    return OverlayEffect::Redraw;
                }
                KeyInput::Action(KeyAction::Activate) if *serial != 0 => menu.highlighted,
                _ => None,
            },
            SessionInputEvent::PointerScrolled { .. } | SessionInputEvent::KeyboardUnfocused => {
                None
            }
            _ => return OverlayEffect::None,
        };
        let command = chosen.and_then(|index| menu.command(index));
        self.menu = None;
        self.refresh_hover();
        match command {
            Some(command) => {
                self.run(command);
                OverlayEffect::Redraw
            }
            None => OverlayEffect::Redraw,
        }
    }

    /// A right press picks what it is on, unless that is already among the picks.
    fn open_menu(&mut self, x: i32, y: i32) -> OverlayEffect {
        let point = (x as f32, y as f32);
        let layout = self.layout();
        if self.preview.is_some() || !layout.in_listing(point.0, point.1) {
            return OverlayEffect::None;
        }
        self.filter_focused = false;
        self.editor.cancel();
        match self.target_at(point) {
            Some(Target::Entry(index)) if !self.browser.selection.contains(index) => {
                self.browser.selection.only(index);
            }
            Some(Target::Entry(_)) => {}
            _ => self.browser.selection.clear(),
        }
        self.show_menu(point)
    }

    /// Beside what the keyboard is on, or at the top of the listing with nothing picked.
    fn open_menu_from_keyboard(&mut self) -> OverlayEffect {
        self.rearranged(true);
        let layout = self.layout();
        let slot = self
            .browser
            .selection
            .cursor()
            .map_or(0, |index| index - self.browser.scroll * layout.grid.columns);
        let bounds = layout.slot(slot);
        self.show_menu((bounds.x + 40.0, bounds.y + bounds.height * 0.5))
    }

    fn show_menu(&mut self, point: (f32, f32)) -> OverlayEffect {
        let layout = self.layout();
        let situation = Situation {
            in_trash: self.browser.in_trash(),
            holds_any: self.browser.can_empty(),
            picked: self.browser.selection.len(),
            picked_folder: self
                .browser
                .selected_entry()
                .is_some_and(FileEntry::is_directory),
            picked_archives: self
                .browser
                .picked()
                .all(|entry| !entry.is_directory() && archive::is_archive(&entry.name)),
            can_paste: self.clipboard.can_paste(),
            can_undo: self.jobs.can_undo(),
            sorted: (self.browser.sort, self.browser.descending),
        };
        self.menu = Some(Menu::open(situation, point, layout.window));
        self.hovered = None;
        OverlayEffect::Redraw
    }

    /// The press has moved far enough: everything picked goes with the pointer.
    fn carry(&mut self) -> OverlayEffect {
        self.grab = None;
        self.last_press = None;
        let paths = self.picked_paths();
        if paths.is_empty() {
            return OverlayEffect::None;
        }
        self.clipboard.drag(&paths);
        self.dragging = Some(paths);
        self.hovered = None;
        OverlayEffect::Redraw
    }

    /// Where what is over the window would go if it were let go now.
    fn spot_for(&self, over: Over) -> Option<Spot> {
        if self.dialog.is_some() || self.menu.is_some() {
            return None;
        }
        let dragged = self.dragging.as_deref().unwrap_or_default();
        let copying = self.modifiers.control;
        let into = |location: &Location| match location {
            Location::Folder(path) => DropInto::Folder(path.clone()),
            Location::Trash => DropInto::Trash,
        };
        let target = self.target_at(over.point);
        let on = match target {
            Some(Target::Entry(index)) => self
                .browser
                .entry(index)
                .filter(|entry| entry.is_directory() && entry.trashed.is_none())
                // What is being dragged is not somewhere to drop it, but what is behind it is.
                .filter(|entry| !dragged.contains(&entry.path))
                .map(|entry| DropInto::Folder(entry.path.clone())),
            Some(Target::Place(index)) => match &self.rows[index].leads {
                Leads::To(location) => Some(into(location)),
                Leads::Unmounted(_) => return None,
            },
            Some(Target::Crumb(index)) => Some(into(&self.crumbs[index].location)),
            _ => None,
        };
        let spot = match (on, target) {
            (Some(into), Some(target)) => Spot {
                mark: Mark::On(target),
                into,
            },
            _ => {
                let in_listing = self.layout().in_listing(over.point.0, over.point.1);
                if !in_listing || self.preview.is_some() {
                    return None;
                }
                Spot {
                    mark: Mark::Listing,
                    into: into(self.browser.location()),
                }
            }
        };
        spot.into.takes(dragged, over, copying).then_some(spot)
    }

    /// Takes what was dropped, now that it is known.
    fn land(&mut self, bytes: Option<&[u8]>) {
        let Some((into, over, copying)) = self.landing.take() else {
            return;
        };
        match bytes.and_then(clipboard::listed) {
            None => {}
            Some(paths) if paths.is_empty() => self.pasted(Pasted::Elsewhere),
            Some(paths) => self.jobs.submit(into.request(paths, over, copying)),
        }
    }

    /// Scrolls the listing while something is held at its top or bottom.
    fn scroll_at_edge(&mut self) -> OverlayEffect {
        let now = self.started.elapsed();
        let Some(rows) = self
            .edge()
            .filter(|_| now >= self.edge_scrolled + self.edge_pause())
        else {
            return OverlayEffect::None;
        };
        self.edge_scrolled = now;
        let window = self.layout().grid;
        if !self.browser.scroll_by(rows, window) {
            return OverlayEffect::None;
        }
        self.spot = self.over.and_then(|over| self.spot_for(over));
        self.rearranged(false)
    }

    const fn edge_pause(&self) -> Duration {
        match self.browser.view {
            ViewMode::List => EDGE_PAUSE_LIST,
            ViewMode::Grid => EDGE_PAUSE_GRID,
        }
    }

    /// Which way the listing scrolls for what is over it.
    fn edge(&self) -> Option<i32> {
        let over = self.over.filter(|_| self.preview.is_none())?;
        self.layout().edge(over.point)
    }

    /// The box being dragged, as a part of the whole listing.
    fn band_bounds(&self) -> Option<Rect> {
        let (from, pointer) = (self.band?, self.pointer?);
        let to = self.layout().in_content(pointer, self.browser.scroll);
        Some(Rect::new(
            from.0.min(to.0),
            from.1.min(to.1),
            (to.0 - from.0).abs(),
            (to.1 - from.1).abs(),
        ))
    }

    fn pick_banded(&mut self) {
        if let Some(bounds) = self.band_bounds() {
            let touched = self.layout().touched(bounds, self.browser.count());
            self.browser.selection.set(touched, None);
        }
    }

    /// Takes what the operations have to say.
    fn collect_jobs(&mut self) -> OverlayEffect {
        let mut effect = OverlayEffect::None;
        for news in self.jobs.collect() {
            effect = OverlayEffect::Redraw;
            match news {
                News::Moved => {}
                News::Question(_) if self.leaving => self.jobs.cancel(),
                News::Question(conflict) if self.dialog.is_some() => {
                    self.waiting = Some(conflict);
                }
                News::Question(conflict) => self.ask(Dialog::Conflict {
                    conflict,
                    always: false,
                }),
                News::Finished(outcome) => {
                    self.waiting = None;
                    if self.leaving && !self.jobs.busy() {
                        return OverlayEffect::Dismiss;
                    }
                    if matches!(
                        self.dialog,
                        Some(Dialog::Conflict { .. } | Dialog::Leaving { .. })
                    ) {
                        self.close_dialog();
                    }
                    self.finished(outcome);
                }
            }
        }
        effect
    }

    fn finished(&mut self, outcome: Outcome) {
        if let Some(first) = outcome.problems.first() {
            let text = describe(first, outcome.problems.len(), self.language);
            error_notification::notify(tr(self.language, "Files"), &text);
        }
        let here: Vec<PathBuf> = outcome
            .made
            .into_iter()
            .filter(|path| path.parent() == self.browser.folder())
            .collect();
        if !here.is_empty() {
            self.browser.expect(here);
        }
        self.inspect();
        // Not left to the watcher, which a folder on some file systems does not have.
        self.worker.list(self.browser.location().clone());
    }

    fn step(&mut self, step: Step) -> OverlayEffect {
        self.filter_focused = false;
        self.editor.cancel();
        let columns = self.layout().grid.columns;
        let extend = self.modifiers.shift && self.preview.is_none();
        // The caret goes even where the pick stays, so either way there is something to draw.
        if self.browser.step(step, columns, extend) && self.preview.is_some() {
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
            // Each of these is the field's while a name is being typed in it.
            KeyAction::Copy | KeyAction::Cut if held && !editing => OverlayEffect::None,
            KeyAction::Copy if !editing => self.run(Command::Copy),
            KeyAction::Cut if !editing => self.run(Command::Cut),
            KeyAction::SelectAll if !editing => self.run(Command::SelectAll),
            KeyAction::Paste | KeyAction::Undo | KeyAction::Delete { .. } if held && !editing => {
                OverlayEffect::None
            }
            KeyAction::Paste if !editing => self.run(Command::Paste),
            KeyAction::Undo if !editing => self.run(Command::Undo),
            KeyAction::Delete { .. } if !editing => self.run(Command::Trash),
            KeyAction::Rename => self.run(Command::Rename),
            KeyAction::NewFolder => self.run(Command::NewFolder),
            KeyAction::TypePath => self.type_path(),
            KeyAction::Back => self.navigate(Browser::go_back),
            KeyAction::Forward => self.navigate(Browser::go_forward),
            KeyAction::ToggleHidden if held => OverlayEffect::None,
            KeyAction::ToggleHidden => self.toggle_hidden(),
            KeyAction::Menu if self.preview.is_none() => self.open_menu_from_keyboard(),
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
            None => {
                let point = (x as f32, y as f32);
                if self.preview.is_none() && layout.in_listing(point.0, point.1) {
                    self.browser.selection.clear();
                    self.pointer = Some(point);
                    self.band = Some(layout.in_content(point, self.browser.scroll));
                }
                OverlayEffect::Redraw
            }
            Some(Target::CancelJob) => {
                self.jobs.cancel();
                OverlayEffect::Redraw
            }
            Some(Target::Back) => self.navigate(Browser::go_back),
            Some(Target::Forward) => self.navigate(Browser::go_forward),
            Some(Target::Up) => self.navigate(Browser::go_up),
            Some(Target::Crumb(index)) => {
                let location = self.crumbs[index].location.clone();
                self.navigate(|browser| browser.go(location))
            }
            Some(Target::Place(index)) => self.open_row(index),
            Some(Target::Eject(index)) => self.eject_row(index),
            Some(Target::Primary) => self.run(Command::primary(self.browser.in_trash())),
            Some(Target::Hidden) => self.toggle_hidden(),
            Some(Target::View) => {
                self.browser.toggle_view();
                // The next window opens the way this one was left. If that cannot be written down,
                // this one has changed all the same.
                let _ = preferences::set_files_as_list(self.browser.view == ViewMode::List);
                self.after_reorder()
            }
            Some(Target::Column(key)) => self.sort(key),
            Some(Target::ClosePreview) => self.toggle_preview(),
            Some(Target::Entry(index)) => {
                let again = previous.is_some_and(|(before, at)| {
                    before == index && time.wrapping_sub(at) <= DOUBLE_CLICK_MILLIS
                });
                if self.modifiers.shift {
                    self.browser.selection.extend_to(index);
                    return OverlayEffect::Redraw;
                }
                if self.modifiers.control {
                    self.browser.selection.toggle(index);
                    return OverlayEffect::Redraw;
                }
                let one_of_many = self.browser.selection.len() > 1
                    && self.browser.selection.contains(index)
                    && !again;
                if !one_of_many {
                    self.browser.selection.only(index);
                }
                if again {
                    self.open(index);
                } else {
                    self.last_press = Some((index, time));
                    // What is in the trash is put back, not carried off.
                    if !self.browser.in_trash() {
                        self.grab = Some(Grab {
                            at: (x as f32, y as f32),
                            index,
                            one_of_many,
                        });
                    } else if one_of_many {
                        self.browser.selection.only(index);
                    }
                }
                OverlayEffect::Redraw
            }
        }
    }

    fn toggle_hidden(&mut self) -> OverlayEffect {
        self.browser.toggle_hidden();
        self.after_reorder()
    }

    fn sort(&mut self, key: SortKey) -> OverlayEffect {
        self.browser.sort_by(key);
        // As with the view: for the next window, and this one is in order either way.
        let order = order_in_words(self.browser.sort, self.browser.descending);
        let _ = preferences::set_files_order(&order);
        self.after_reorder()
    }

    /// The listing changed under an open preview, whose file may no longer be in it.
    fn after_reorder(&mut self) -> OverlayEffect {
        if self.browser.selection.is_empty() {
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
            self.pick_banded();
            self.rearranged(false)
        } else {
            OverlayEffect::None
        }
    }

    fn target_at(&self, point: (f32, f32)) -> Option<Target> {
        if self.jobs.busy() && self.layout().cancel_job().contains(point.0, point.1) {
            return Some(Target::CancelJob);
        }
        // While a path is typed there are no steps to press.
        let crumbs = match self.typed_path {
            Some(_) => &[][..],
            None => &self.crumbs,
        };
        self.layout().hit(
            point,
            crumbs,
            &self.rows,
            self.browser.count(),
            self.browser.scroll,
            self.preview.is_some(),
        )
    }

    fn refresh_hover(&mut self) -> bool {
        let free = self.menu.is_none() && self.dialog.is_none() && self.band.is_none();
        let hovered = self
            .pointer
            .filter(|_| free)
            .and_then(|point| self.target_at(point));
        std::mem::replace(&mut self.hovered, hovered) != hovered
    }

    /// Takes what the worker finished. A late answer names a folder or a file no longer wanted.
    fn collect(&mut self) -> OverlayEffect {
        let mut effect = OverlayEffect::None;
        for update in self.worker.drain() {
            match update {
                FilesUpdate::Listed { location, listing }
                    if location == *self.browser.location() =>
                {
                    if self.seeking
                        && listing == Err(FolderError::NotAFolder)
                        && let Some(shown) = self.show_sought()
                    {
                        effect = shown;
                        continue;
                    }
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
                        // Only the trash at home. The one on a disk is read again when come back to.
                        let watched = match location {
                            Location::Folder(path) => Some(path),
                            Location::Trash => trash::at_home().map(|folder| folder.files()),
                        };
                        self.folder_watch.follow(watched.as_deref());
                    }
                    let kept = self.browser.selected_entry().map(|entry| &entry.path);
                    if self.preview.is_some() && kept != before.as_ref() {
                        self.preview = None;
                    }
                    // A pick that came with this reading is shown: the folder just left, or what was
                    // just made. One that was here already and left behind by the wheel stays there.
                    let arrived = kept != before.as_ref();
                    effect = self.rearranged(arrived);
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
        self.crumbs = crumbs(self.browser.location(), &self.home, self.language);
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
        if self.dialog.is_some() {
            return self.dialog_input(&event);
        }
        if self.menu.is_some() {
            return self.menu_input(&event);
        }
        if let Some(effect) = self.path_input(&event) {
            return effect;
        }
        match event {
            SessionInputEvent::PointerMoved { x, y } => {
                self.pointer = Some((x as f32, y as f32));
                if self
                    .grab
                    .is_some_and(|grab| grab.is_drag((x as f32, y as f32)))
                {
                    return self.carry();
                }
                if self.band.is_some() {
                    self.pick_banded();
                    return OverlayEffect::Redraw;
                }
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
                self.grab = None;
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
            SessionInputEvent::PointerPressed {
                x,
                y,
                button: PointerButton::Right,
                ..
            } => self.open_menu(x, y),
            SessionInputEvent::PointerPressed {
                button: PointerButton::Back,
                ..
            } => self.navigate(Browser::go_back),
            SessionInputEvent::PointerPressed {
                button: PointerButton::Forward,
                ..
            } => self.navigate(Browser::go_forward),
            SessionInputEvent::PointerReleased { .. } => {
                self.editor.pointer.released();
                if let Some(grab) = self.grab.take()
                    && grab.one_of_many
                {
                    self.browser.selection.only(grab.index);
                    return OverlayEffect::Redraw;
                }
                if self.band.take().is_none() {
                    return OverlayEffect::None;
                }
                self.refresh_hover();
                OverlayEffect::Redraw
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
        let cut = |entry: &FileEntry| self.clipboard.is_cut(&entry.path);
        let band = self.band_bounds();
        let mut scene = scene::compose(&View {
            theme: &self.theme,
            language: self.language,
            layout: self.layout(),
            browser: &self.browser,
            crumbs: &self.crumbs,
            rows: &self.rows,
            thumbnails: &self.thumbnails,
            preview: self.preview.as_ref().map(|open| &open.shown),
            hovered: self.hovered,
            filter: self
                .editor
                .line(&self.browser.query, caret_visible && self.filter_focused),
            filter_focused: self.filter_focused,
            typed_path: self
                .typed_path
                .as_ref()
                .map(|typed| typed.editor.line(&typed.input, caret_visible)),
            asking: self.dialog.is_some() || self.typed_path.is_some(),
            band: band.map(|band| self.layout().on_screen(band, self.browser.scroll)),
            drop: self.spot.as_ref().map(|spot| spot.mark),
            dragged: self.over.zip(self.dragging.as_ref()).map(|(over, paths)| {
                let items = tr(self.language, "items");
                (over.point, drag::label(paths, items))
            }),
            job: self.jobs.busy().then(|| Job {
                fraction: self.jobs.fraction(),
            }),
            cut: &cut,
        });
        let palette = &self.theme.palette;
        if let Some(menu) = &self.menu {
            menu.compose(&mut scene, palette, self.language);
        }
        if let Some(dialog) = &self.dialog {
            let line = match dialog {
                Dialog::Name { input, .. } => Some(self.dialog_editor.line(input, caret_visible)),
                _ => None,
            };
            dialog.compose(
                &mut scene,
                self.size,
                line,
                self.dialog_hover,
                palette,
                self.language,
            );
        }
        scene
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
        if let Some(dialog) = &self.dialog {
            let field = dialog.field(self.size);
            return if field.is_some_and(|field| field.bounds.contains(x, y)) {
                Some(PointerCursor::Text)
            } else {
                self.dialog_hover.map(|_| PointerCursor::Pointer)
            };
        }
        if let Some(menu) = &self.menu {
            return menu.at(x, y).map(|_| PointerCursor::Pointer);
        }
        let on_path = self.typed_path.is_some() && self.layout().path_field().bounds.contains(x, y);
        if on_path || self.layout().filter().bounds.contains(x, y) {
            return Some(PointerCursor::Text);
        }
        // Rows keep the arrow, as they do in every file manager: one press only picks.
        match self.hovered? {
            Target::Entry(_) => None,
            Target::Back if !self.browser.can_go_back() => None,
            Target::Forward if !self.browser.can_go_forward() => None,
            Target::Up if !self.browser.can_go_up() => None,
            Target::Primary if self.browser.in_trash() && !self.browser.can_empty() => None,
            Target::Primary if self.browser.contents != Contents::Ready => None,
            _ => Some(PointerCursor::Pointer),
        }
    }

    /// The one whose text the scene asks to have measured: a question's, or a path's, over the
    /// filter's.
    fn editor(&mut self) -> Option<&mut editor::Interaction> {
        Some(match self.dialog {
            Some(_) => &mut self.dialog_editor,
            None => match &mut self.typed_path {
                Some(typed) => &mut typed.editor,
                None => &mut self.editor,
            },
        })
    }

    fn paste_generation(&self) -> u64 {
        self.questions
    }

    fn modifiers_changed(&mut self, modifiers: Modifiers) {
        self.modifiers = modifiers;
    }

    fn close_requested(&mut self) -> OverlayEffect {
        // Asked again after being told to stop: whatever is being done does not answer, as on a disk
        // that is gone. The original of an unfinished copy is where it was, so nothing is lost.
        if self.leaving || !self.jobs.busy() {
            return OverlayEffect::Dismiss;
        }
        // A question about a name already on screen says what is holding the window open.
        if !matches!(self.dialog, Some(Dialog::Conflict { .. })) {
            let emptying = self.jobs.emptying();
            self.ask(Dialog::Leaving { emptying });
        }
        OverlayEffect::Redraw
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
            || self.typed_path.is_some()
            || matches!(self.dialog, Some(Dialog::Name { .. }))
    }

    fn take_clipboard_intent(&mut self) -> Option<OverlayClipboardIntent> {
        let files = self.clipboard.next_intent();
        files.or_else(|| self.editor()?.take_clipboard())
    }

    fn drag_moved(&mut self, drag: &DragOver<'_>) -> (OverlayEffect, Option<&'static CStr>) {
        if !(drag.holds)(clipboard::URI_LIST) {
            return (OverlayEffect::None, None);
        }
        let over = Over {
            point: drag.point,
            may_move: drag.may_move,
        };
        let spot = self.spot_for(over);
        // Another application's is drawn by it. Only what lights up for it is this window's.
        let changed = spot != self.spot || (self.dragging.is_some() && self.over != Some(over));
        self.over = Some(over);
        self.spot = spot;
        let effect = if changed {
            OverlayEffect::Redraw
        } else {
            OverlayEffect::None
        };
        (effect, self.spot.is_some().then_some(clipboard::URI_LIST))
    }

    fn drag_left(&mut self) -> OverlayEffect {
        self.over = None;
        self.spot = None;
        OverlayEffect::Redraw
    }

    fn drag_released(&mut self) -> OverlayEffect {
        // Asked again: the listing or the keys may have changed since the pointer last moved.
        let over = self.over.take();
        let spot = over.and_then(|over| self.spot_for(over));
        self.landing = over
            .zip(spot)
            .map(|(over, spot)| (spot.into, over, self.modifiers.control));
        self.spot = None;
        OverlayEffect::Redraw
    }

    fn drag_ended(&mut self) -> OverlayEffect {
        self.dragging = None;
        OverlayEffect::Redraw
    }

    fn clipboard_changed(&mut self, ours: bool, holds: &dyn Fn(&CStr) -> bool) -> OverlayEffect {
        self.clipboard.changed(ours, holds);
        // What was cut here may not be any more, and is drawn otherwise.
        OverlayEffect::Redraw
    }

    fn clipboard_completed(&mut self, completion: OverlayClipboardCompletion) -> OverlayEffect {
        if let OverlayClipboardCompletion::Dropped(bytes) = &completion {
            self.land(bytes.as_deref());
            return OverlayEffect::Redraw;
        }
        if let OverlayClipboardCompletion::Fetched(bytes) = &completion {
            let pasted = self.clipboard.fetched(bytes.as_deref());
            self.pasted(pasted);
            return OverlayEffect::Redraw;
        }
        if let Some(dialog) = &mut self.dialog {
            if let Dialog::Name { input, error, .. } = dialog
                && editor::complete(input, completion)
            {
                *error = None;
            }
            return OverlayEffect::Redraw;
        }
        if let Some(typed) = &mut self.typed_path {
            let text = match completion {
                OverlayClipboardCompletion::Read(Some(text)) => text,
                other => {
                    editor::complete(&mut typed.input, other);
                    return OverlayEffect::Redraw;
                }
            };
            // What is copied elsewhere often ends its line.
            let path = text.trim();
            if typed.input.insert(path) {
                return OverlayEffect::Redraw;
            }
            // Too long for the field, it is gone to as it is: the only other thing is to refuse it.
            let is_path = !path.is_empty() && !path.contains(char::is_control);
            return if is_path {
                self.seek(path)
            } else {
                OverlayEffect::None
            };
        }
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
            fds: [self.worker.fd(), self.jobs.fd(), self.drives_worker.fd()]
                .map(|fd| (fd, POLLIN))
                .into_iter()
                .chain(watches.iter().filter_map(|watch| {
                    watch.watcher.as_ref().map(|watcher| (watcher.fd(), POLLIN))
                }))
                // Last, being the one that comes and goes: it is asked whether or not it was ready.
                .chain(self.inspection.iter().map(|it| (it.fd(), POLLIN)))
                .collect(),
            timeout: watches
                .iter()
                .filter_map(|watch| watch.refresh.timeout(now))
                .chain(self.edge().map(|_| self.edge_pause()))
                .min(),
        }
    }

    fn sources_ready(&mut self, ready: &[i16]) -> OverlayEffect {
        let now = self.started.elapsed();
        let mut ready = ready.iter().copied();
        let worker = ready.next().unwrap_or_default();
        let jobs = ready.next().unwrap_or_default();
        let drives = ready.next().unwrap_or_default();
        // In the order they were handed over, skipping whichever had nothing to watch.
        let mut turn = |watch: &mut Watch| {
            let ready = watch.watcher.as_ref().and_then(|_| ready.next());
            watch.turn(ready.unwrap_or_default(), now)
        };
        let folder_changed = turn(&mut self.folder_watch);
        let theme_changed = turn(&mut self.theme_watch);
        if folder_changed {
            self.worker.list(self.browser.location().clone());
        }
        let mut effect = self.scroll_at_edge();
        if theme_changed {
            effect = self.adopt_preferences();
        }
        if worker != 0 && self.collect() == OverlayEffect::Redraw {
            effect = OverlayEffect::Redraw;
        }
        if self.collect_details() == OverlayEffect::Redraw {
            effect = OverlayEffect::Redraw;
        }
        if drives != 0 && self.collect_drives() == OverlayEffect::Redraw {
            effect = OverlayEffect::Redraw;
        }
        if jobs != 0 {
            match self.collect_jobs() {
                OverlayEffect::None => {}
                told => effect = told,
            }
        }
        effect
    }
}

/// What went wrong, in one line: the first thing, and how many more there were.
fn describe(first: &Problem, count: usize, language: Language) -> String {
    let reason = match &first.reason {
        Reason::Denied => "You do not have permission to change this",
        Reason::Missing => "It is no longer there",
        Reason::Exists => "This name is already taken",
        Reason::NoSpace => "There is not enough space",
        Reason::ReadOnly => "This disk cannot be written to",
        Reason::BadName => "This name cannot be used",
        Reason::NotEmpty => "The folder is no longer empty",
        Reason::IntoItself => "A folder cannot go inside itself",
        Reason::NoTrash => "There is no trash here, so nothing was removed",
        Reason::Special => "This is not a file that can be copied",
        Reason::Changed => "It changed meanwhile, so the original was kept",
        Reason::Unplaced => "Nothing says where it was",
        Reason::Locked => "It is protected with a password",
        Reason::NotAnArchive => "This is not an archive, or it is damaged",
        Reason::Hollow => "There is nothing in it",
        Reason::NoArchiver => "bsdtar, from libarchive, is not installed",
        Reason::Other(message) => message,
    };
    let reason = match &first.reason {
        Reason::Other(message) => message.as_str(),
        _ => crate::shared::i18n::tr_str(language, reason).unwrap_or(reason),
    };
    let more = count - 1;
    if more == 0 {
        format!("{}: {reason}", first.name)
    } else {
        format!("{}: {reason} (+{more})", first.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::overlay::ClipboardContent;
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
        // Up and down go by one, which is what most of these are written in.
        feature.browser.view = ViewMode::List;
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
        assert_eq!(
            feature.browser.folder(),
            Some(folder.0.join("inner").as_path())
        );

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
        feature.browser.selection.only(1);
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
        assert_eq!(
            feature.browser.folder(),
            Some(folder.0.as_path()),
            "two slow presses"
        );
        feature.press(x, y, 1000 + DOUBLE_CLICK_MILLIS + 200);
        assert_eq!(
            feature.browser.folder(),
            Some(folder.0.join("inner").as_path())
        );
    }

    #[test]
    fn a_file_appearing_shows_up_and_the_pick_stays_where_it_was() {
        let folder = Folder::new("watch");
        let mut feature = opened(&folder);
        feature.browser.selection.only(2);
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
        feature.navigate(|browser| browser.go(Location::Folder(missing)));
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

    /// Runs the turns a real session would, until `done` or a few seconds.
    fn work(feature: &mut FilesFeature, done: impl Fn(&FilesFeature) -> bool) -> OverlayEffect {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = OverlayEffect::None;
        while !done(feature) {
            assert!(Instant::now() < deadline, "it never happened");
            std::thread::sleep(Duration::from_millis(2));
            feature.collect();
            last = feature.collect_jobs();
            if last == OverlayEffect::Dismiss {
                break;
            }
        }
        last
    }

    fn click(feature: &mut FilesFeature, index: usize, control: bool, shift: bool) {
        let bounds = feature.layout().slot(index);
        feature.modifiers_changed(Modifiers { control, shift });
        let (x, y) = (bounds.x as i32 + 40, bounds.y as i32 + 10);
        feature.press(x, y, 0);
        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 1,
            time_millis: 0,
            x,
            y,
            button: PointerButton::Left,
        });
        feature.last_press = None;
        feature.modifiers_changed(Modifiers::default());
    }

    fn picks(feature: &FilesFeature) -> Vec<&str> {
        let picked = feature.browser.picked();
        picked.map(|entry| entry.name.as_str()).collect()
    }

    fn enter(feature: &mut FilesFeature) {
        send(feature, KeyInput::Action(KeyAction::Activate));
    }

    fn send(feature: &mut FilesFeature, input: KeyInput) -> OverlayEffect {
        feature.handle_input(SessionInputEvent::Key {
            serial: 1,
            input,
            reset_caret: false,
        })
    }

    #[test]
    fn ctrl_and_shift_pick_several_and_a_plain_press_goes_back_to_one() {
        let folder = Folder::new("several");
        let mut feature = opened(&folder);
        click(&mut feature, 0, false, false);
        click(&mut feature, 2, true, false);
        assert_eq!(picks(&feature), ["inner", "readme.txt"]);
        click(&mut feature, 1, false, true);
        assert_eq!(picks(&feature), ["notes.txt", "readme.txt"]);
        press_key(&mut feature, KeyAction::SelectAll);
        assert_eq!(picks(&feature).len(), 3);
        click(&mut feature, 1, false, false);
        assert_eq!(picks(&feature), ["notes.txt"]);
    }

    #[test]
    fn a_box_dragged_from_empty_space_picks_what_it_reaches() {
        let folder = Folder::new("band");
        let mut feature = opened(&folder);
        let below = feature.layout().slot(5);
        let (x, y) = (below.x as i32 + 300, below.y as i32);
        feature.press(x, y, 0);
        let first = feature.layout().slot(1);
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: x - 100,
            y: first.y as i32 + 5,
        });
        assert_eq!(picks(&feature), ["notes.txt", "readme.txt"]);
        assert!(!feature.scene(960, 620, false).overlays.is_empty());
        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 1,
            time_millis: 0,
            x,
            y,
            button: PointerButton::Left,
        });
        assert!(feature.band.is_none());
        assert_eq!(picks(&feature).len(), 2, "letting go keeps them");
    }

    #[test]
    fn what_is_cut_moves_and_comes_back_and_what_is_copied_stays() {
        let folder = Folder::new("paste");
        let mut feature = opened(&folder);
        feature.browser.selection.only(1);
        press_key(&mut feature, KeyAction::Cut);
        assert!(feature.clipboard.is_cut(&folder.0.join("notes.txt")));
        feature.navigate(|browser| browser.go(Location::Folder(folder.0.join("inner"))));
        press_key(&mut feature, KeyAction::Paste);
        work(&mut feature, |feature| picks(feature) == ["notes.txt"]);
        assert!(!folder.0.join("notes.txt").exists());
        assert!(
            !feature.clipboard.can_paste(),
            "it is not there to be cut again"
        );

        press_key(&mut feature, KeyAction::Undo);
        work(&mut feature, |feature| !feature.jobs.busy());
        assert!(folder.0.join("notes.txt").exists());

        settle(&mut feature, |feature| feature.browser.count() == 1);
        feature.browser.selection.only(0);
        press_key(&mut feature, KeyAction::Copy);
        feature.navigate(Browser::go_up);
        for expected in ["deep.txt", "deep (2).txt"] {
            // The second finds the first in its way, and is asked about.
            press_key(&mut feature, KeyAction::Paste);
            work(&mut feature, |feature| {
                feature.dialog.is_some() || folder.0.join(expected).exists()
            });
            if feature.dialog.is_some() {
                enter(&mut feature);
            }
            work(&mut feature, |feature| picks(feature) == [expected]);
        }
        assert!(folder.0.join("inner/deep.txt").exists());
    }

    #[test]
    fn a_name_is_changed_in_place_and_a_taken_one_is_said_so_before_anything_happens() {
        let folder = Folder::new("rename");
        let mut feature = opened(&folder);
        feature.browser.selection.only(1);
        press_key(&mut feature, KeyAction::Rename);
        // Only the name is picked, so what is typed leaves the extension.
        send(&mut feature, KeyInput::Text("readme".into()));
        enter(&mut feature);
        assert!(matches!(
            feature.dialog,
            Some(Dialog::Name { error: Some(_), .. })
        ));
        send(&mut feature, KeyInput::Text("2".into()));
        assert!(matches!(
            feature.dialog,
            Some(Dialog::Name { error: None, .. })
        ));
        enter(&mut feature);
        assert!(feature.dialog.is_none());
        work(&mut feature, |feature| picks(feature) == ["readme2.txt"]);
        assert!(!folder.0.join("notes.txt").exists());

        // The button asks the same thing the keys do.
        let (_, button) = feature.layout().buttons()[3];
        feature.press(button.x as i32 + 5, button.y as i32 + 5, 0);
        assert!(feature.shows_caret());
        enter(&mut feature);
        work(&mut feature, |feature| picks(feature) == ["New Folder"]);
        press_key(&mut feature, KeyAction::NewFolder);
        send(&mut feature, KeyInput::Action(KeyAction::Dismiss));
        assert!(feature.dialog.is_none() && !feature.jobs.busy());
    }

    #[test]
    fn keys_that_edit_the_filter_do_nothing_to_files() {
        let folder = Folder::new("guard");
        let mut feature = opened(&folder);
        type_text(&mut feature, "notes");
        for action in [
            KeyAction::Delete { by_word: false },
            KeyAction::Cut,
            KeyAction::SelectAll,
            KeyAction::Undo,
        ] {
            press_key(&mut feature, action);
        }
        assert!(!feature.jobs.busy() && !feature.clipboard.can_paste());
        assert!(folder.0.join("notes.txt").exists());
    }

    #[test]
    fn a_right_press_picks_what_it_is_on_and_its_menu_acts_on_every_pick() {
        let folder = Folder::new("menu");
        let mut feature = opened(&folder);
        let at = |feature: &FilesFeature, index: usize| {
            let bounds = feature.layout().slot(index);
            (bounds.x as i32 + 40, bounds.y as i32 + 10)
        };
        click(&mut feature, 1, false, false);
        click(&mut feature, 2, true, false);
        let (x, y) = at(&feature, 1);
        feature.open_menu(x, y);
        assert_eq!(picks(&feature).len(), 2, "already picked, so both stay");
        send(&mut feature, KeyInput::Action(KeyAction::Dismiss));
        assert!(feature.menu.is_none());

        let (x, y) = at(&feature, 0);
        feature.open_menu(x, y);
        assert_eq!(picks(&feature), ["inner"]);
        // Open, cut, copy.
        for _ in 0..3 {
            send(&mut feature, KeyInput::Action(KeyAction::Down));
        }
        enter(&mut feature);
        assert!(feature.menu.is_none() && feature.clipboard.can_paste());
        assert!(!feature.clipboard.is_cut(&folder.0.join("inner")));
    }

    #[test]
    fn closing_in_the_middle_asks_first_and_then_leaves_everything_where_it_was() {
        let folder = Folder::new("leaving");
        fs::write(folder.0.join("inner/notes.txt"), "already there").unwrap();
        let mut feature = opened(&folder);
        assert_eq!(feature.close_requested(), OverlayEffect::Dismiss);
        feature.browser.selection.only(1);
        press_key(&mut feature, KeyAction::Cut);
        feature.navigate(|browser| browser.go(Location::Folder(folder.0.join("inner"))));
        // A question is as much in the middle as a long copy is.
        press_key(&mut feature, KeyAction::Paste);
        work(&mut feature, |feature| feature.dialog.is_some());
        assert_eq!(feature.close_requested(), OverlayEffect::Redraw);
        feature.dialog = None;
        assert_eq!(feature.close_requested(), OverlayEffect::Redraw);
        assert!(matches!(feature.dialog, Some(Dialog::Leaving { .. })));

        assert_eq!(feature.choose(Choice::Leave), OverlayEffect::Redraw);
        assert_eq!(work(&mut feature, |_| false), OverlayEffect::Dismiss);
        let read = |path: &str| fs::read_to_string(folder.0.join(path)).unwrap();
        assert_eq!(read("notes.txt"), "one\ntwo");
        assert_eq!(read("inner/notes.txt"), "already there");
    }

    #[test]
    fn a_folder_too_full_for_empty_space_can_still_be_pressed_itself() {
        let folder = Folder::new("full");
        for index in 0..60 {
            fs::write(folder.0.join(format!("file {index}.txt")), "").unwrap();
        }
        let mut feature = FilesFeature::new(folder.0.clone()).unwrap();
        feature.resized(960, 620);
        settle(&mut feature, |feature| feature.browser.count() == 63);
        for _ in 0..2 {
            let layout = feature.layout();
            let plate = layout.plate(0);
            let below = (plate.x + 50.0, plate.y + plate.height + 2.0);
            feature.browser.selection.only(0);
            feature.open_menu(below.0 as i32, below.1 as i32);
            assert!(picks(&feature).is_empty(), "the folder, not an entry");
            let menu = feature.menu.take().expect("a menu");
            assert_eq!(menu.command(0), Some(Command::NewFolder));
            feature.browser.toggle_view();
        }
    }

    #[test]
    fn what_was_just_made_is_brought_into_view_even_with_something_else_picked() {
        let folder = Folder::new("reveal");
        for index in 0..60 {
            fs::write(folder.0.join(format!("file {index}.txt")), "").unwrap();
        }
        let mut feature = FilesFeature::new(folder.0.clone()).unwrap();
        feature.resized(960, 620);
        settle(&mut feature, |feature| feature.browser.count() == 63);
        press_key(&mut feature, KeyAction::End { extend: false });
        assert!(feature.browser.scroll > 0);
        press_key(&mut feature, KeyAction::NewFolder);
        enter(&mut feature);
        work(&mut feature, |feature| picks(feature) == ["New Folder"]);
        let shown = feature.layout().grid.visible(63, feature.browser.scroll);
        assert!(shown.contains(&feature.browser.selection.cursor().unwrap()));
    }

    #[test]
    fn closing_is_never_ignored_in_silence_and_a_second_time_does_not_wait() {
        let folder = Folder::new("insist");
        fs::write(folder.0.join("inner/notes.txt"), "there").unwrap();
        let mut feature = opened(&folder);
        feature.browser.selection.only(1);
        press_key(&mut feature, KeyAction::Cut);
        feature.navigate(|browser| browser.go(Location::Folder(folder.0.join("inner"))));
        press_key(&mut feature, KeyAction::Paste);
        work(&mut feature, |feature| feature.dialog.is_some());
        // A name being typed when the window is asked to close.
        feature.ask(Dialog::new_folder(Language::En));
        feature.close_requested();
        assert!(
            matches!(feature.dialog, Some(Dialog::Leaving { .. })),
            "says why it is still here"
        );
        assert_eq!(feature.choose(Choice::Leave), OverlayEffect::Redraw);
        // Told to stop, and it has not said that it did: a disk that no longer answers never will.
        assert_eq!(feature.close_requested(), OverlayEffect::Dismiss);
    }

    /// A window on a trash of its own: each file in `trash` as something that was in the folder.
    fn in_trash(folder: &Folder, names: &[&str]) -> FilesFeature {
        let mut feature = opened(folder);
        feature.navigate(|browser| browser.go(Location::Trash));
        fs::create_dir(folder.0.join("trash")).unwrap();
        settle(&mut feature, |feature| {
            feature.browser.contents == Contents::Ready
        });
        assert_eq!(feature.browser.count(), 0, "never the developer's own");
        let entries = names.iter().map(|name| {
            let file = folder.0.join("trash").join(name);
            fs::write(&file, "old").unwrap();
            let mut entry = super::super::model::tests::entry(
                file.parent().unwrap().to_str().unwrap(),
                name,
                crate::platform::files::FileKind::File,
                3,
            );
            entry.trashed = Some(trash::Trashed::for_test(&folder.0.join(name), &file));
            entry
        });
        let listing = crate::platform::files::Listing {
            entries: entries.collect(),
            truncated: false,
        };
        feature.browser.adopt(Ok(listing));
        feature
    }

    #[test]
    fn nothing_meant_for_folders_can_be_done_in_the_trash() {
        let folder = Folder::new("trash-keys");
        let mut feature = in_trash(&folder, &["a.txt"]);
        feature.browser.selection.only(0);
        for action in [
            KeyAction::Cut,
            KeyAction::Copy,
            KeyAction::Paste,
            KeyAction::Rename,
            KeyAction::NewFolder,
            KeyAction::Delete { by_word: false },
        ] {
            press_key(&mut feature, action);
            assert!(
                feature.dialog.is_none() && !feature.jobs.busy(),
                "{action:?}"
            );
        }
        assert!(!feature.clipboard.can_paste());

        press_key(&mut feature, KeyAction::Activate);
        assert!(feature.preview.is_some(), "looked at, not opened");
    }

    #[test]
    fn restoring_brings_back_what_is_picked_and_nothing_else() {
        let folder = Folder::new("trash-restore");
        let mut feature = in_trash(&folder, &["a.txt", "b.txt"]);
        feature.browser.selection.only(1);
        feature.open_menu_from_keyboard();
        let menu = feature.menu.take().expect("a menu");
        assert_eq!(menu.command(0), Some(Command::Restore));
        feature.run(Command::Restore);
        work(&mut feature, |feature| !feature.jobs.busy());
        assert_eq!(fs::read_to_string(folder.0.join("b.txt")).unwrap(), "old");
        assert!(!folder.0.join("a.txt").exists());
        assert!(folder.0.join("trash/a.txt").exists());
    }

    #[test]
    fn the_trash_is_emptied_only_by_saying_so() {
        let folder = Folder::new("trash-empty");
        let mut feature = in_trash(&folder, &["a.txt", "b.txt"]);
        let press_button = |feature: &mut FilesFeature| {
            let (_, button) = feature.layout().buttons()[3];
            feature.press(button.x as i32 + 5, button.y as i32 + 5, 0);
        };
        for dismiss in [KeyAction::Activate, KeyAction::Dismiss] {
            press_button(&mut feature);
            assert!(matches!(&feature.dialog, Some(Dialog::Emptying(items)) if items.len() == 2));
            send(&mut feature, KeyInput::Action(dismiss));
            assert!(feature.dialog.is_none() && !feature.jobs.busy());
        }
        assert!(folder.0.join("trash/a.txt").exists());

        press_button(&mut feature);
        feature.choose(Choice::Confirm);
        feature.close_requested();
        assert!(matches!(
            feature.dialog,
            Some(Dialog::Leaving { emptying: true })
        ));
        feature.choose(Choice::Cancel);
        work(&mut feature, |feature| !feature.jobs.busy());
        assert_eq!(fs::read_dir(folder.0.join("trash")).unwrap().count(), 0);
        assert!(folder.0.join("notes.txt").exists());

        settle(&mut feature, |feature| feature.browser.count() == 0);
        press_button(&mut feature);
        assert!(feature.dialog.is_none(), "nothing left to empty");
    }

    #[test]
    fn files_copied_in_another_application_can_be_pasted_here() {
        let folder = Folder::new("clipboard");
        let mut feature = opened(&folder);
        feature.navigate(|browser| browser.go(Location::Folder(folder.0.join("inner"))));
        let gnome = c"x-special/gnome-copied-files";
        feature.clipboard_changed(false, &|format| format == gnome);
        assert!(feature.clipboard.can_paste());
        press_key(&mut feature, KeyAction::Paste);
        assert!(!feature.jobs.busy(), "it has to be asked for first");
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Fetch(format)) if format == gnome
        ));
        // Wherever the window has gone since, it goes where it was asked to.
        feature.navigate(Browser::go_up);
        let list = format!("cut\nfile://{}/notes.txt", folder.0.display());
        let fetched = OverlayClipboardCompletion::Fetched(Some(list.into_bytes()));
        feature.clipboard_completed(fetched);
        work(&mut feature, |feature| !feature.jobs.busy());
        assert!(folder.0.join("inner/notes.txt").exists());
        assert!(!folder.0.join("notes.txt").exists());
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Clear)
        ));
        assert!(!feature.clipboard.can_paste());
    }

    #[test]
    fn a_window_is_a_grid_until_somebody_prefers_a_list() {
        let folder = Folder::new("view");
        let mut feature = FilesFeature::new(folder.0.clone()).unwrap();
        assert_eq!(feature.browser.view, ViewMode::Grid);
        feature.resized(960, 620);
        let (_, button) = feature.layout().buttons()[5];
        feature.press(button.x as i32 + 5, button.y as i32 + 5, 0);
        assert_eq!(feature.browser.view, ViewMode::List);
    }

    #[test]
    fn one_key_shows_hidden_files_even_while_a_name_is_being_typed() {
        let folder = Folder::new("hidden-key");
        fs::write(folder.0.join(".notes"), "").unwrap();
        let mut feature = opened(&folder);
        type_text(&mut feature, "notes");
        assert_eq!(feature.browser.count(), 1);
        press_key(&mut feature, KeyAction::ToggleHidden);
        assert_eq!(feature.browser.count(), 2);
        feature.key(&KeyInput::Action(KeyAction::ToggleHidden), true);
        assert_eq!(feature.browser.count(), 2, "held down is one press");
        press_key(&mut feature, KeyAction::ToggleHidden);
        assert_eq!(feature.browser.count(), 1);
        assert_eq!(feature.browser.query.text(), "notes");
    }

    #[test]
    fn a_terminal_opens_in_the_folder_picked_or_in_this_one() {
        let folder = Folder::new("terminal");
        let mut feature = opened(&folder);
        assert_eq!(feature.terminal_folder(), Some(folder.0.as_path()));
        feature.browser.selection.only(0);
        let inner = folder.0.join("inner");
        assert_eq!(feature.terminal_folder(), Some(inner.as_path()));
        feature.browser.selection.only(1);
        assert_eq!(feature.terminal_folder(), None, "a file is not a place");
        feature.browser.select_all();
        assert_eq!(feature.terminal_folder(), None);
    }

    #[test]
    fn a_window_opened_to_show_files_has_them_picked_and_in_view() {
        let folder = Folder::new("show");
        for index in 0..60 {
            fs::write(folder.0.join(format!("file {index:02}.txt")), "").unwrap();
        }
        let shown = vec![folder.0.join("readme.txt"), folder.0.join("gone.txt")];
        let mut feature = FilesFeature::new(folder.0.clone()).unwrap().picking(shown);
        feature.resized(960, 620);
        settle(&mut feature, |feature| feature.browser.count() == 63);
        assert_eq!(picks(&feature), ["readme.txt"]);
        let visible = feature.layout().grid.visible(63, feature.browser.scroll);
        assert!(visible.contains(&feature.browser.selection.cursor().unwrap()));
    }

    #[test]
    fn a_grid_is_put_in_order_from_the_menu_and_again_the_other_way() {
        let folder = Folder::new("sort");
        fs::write(folder.0.join("a-long-one.txt"), "x".repeat(500)).unwrap();
        let mut feature = FilesFeature::new(folder.0.clone()).unwrap();
        feature.resized(960, 620);
        settle(&mut feature, |feature| feature.browser.count() == 4);
        let last = |feature: &FilesFeature| feature.browser.entry(3).unwrap().name.clone();
        feature.run(Command::Sort(SortKey::Size));
        assert_eq!(last(&feature), "a-long-one.txt");
        feature.run(Command::Sort(SortKey::Size));
        assert_eq!(last(&feature), "readme.txt");
        assert_eq!(feature.browser.entry(0).unwrap().name, "inner", "on top");
    }

    #[test]
    fn a_drive_is_opened_once_it_is_mounted_and_left_when_it_goes() {
        let folder = Folder::new("drive");
        let mut feature = opened(&folder);
        let id = DriveId::for_test(7);
        let drive = |mounted: Option<PathBuf>| Drive {
            id,
            name: "USB".into(),
            ejectable: mounted.is_some(),
            mounted,
        };
        feature.home = folder.0.clone();
        feature.take_drives(vec![DrivesUpdate::Listed(vec![drive(None)])]);
        let row = |feature: &FilesFeature| {
            let rows = feature.rows.iter();
            rows.clone().position(|row| row.name.is_some()).unwrap()
        };
        let at = row(&feature);
        feature.open_row(at);
        assert!(feature.rows[at].busy);
        assert_eq!(
            feature.browser.folder(),
            Some(folder.0.as_path()),
            "not yet"
        );

        let mounted = folder.0.join("inner");
        let settled = |failure| DrivesUpdate::Settled { id, failure };
        feature.take_drives(vec![
            DrivesUpdate::Listed(vec![drive(Some(mounted.clone()))]),
            settled(None),
            DrivesUpdate::Mounted {
                id,
                path: mounted.clone(),
            },
        ]);
        assert_eq!(feature.browser.folder(), Some(mounted.as_path()));
        let at = row(&feature);
        assert!(!feature.rows[at].busy);

        feature.eject_row(at);
        feature.take_drives(vec![settled(Some(("USB".into(), DriveError::Busy)))]);
        assert_eq!(
            feature.browser.folder(),
            Some(mounted.as_path()),
            "still there"
        );
        feature.take_drives(vec![DrivesUpdate::Listed(Vec::new())]);
        assert_eq!(feature.browser.folder(), Some(folder.0.as_path()));
    }

    #[test]
    fn a_drive_that_takes_its_time_does_not_pull_the_window_back() {
        let folder = Folder::new("drive-late");
        let mut feature = opened(&folder);
        let id = DriveId::for_test(7);
        feature.opening = Some(id);
        feature.navigate(|browser| browser.go(Location::Folder(folder.0.join("inner"))));
        let path = folder.0.clone();
        feature.take_drives(vec![DrivesUpdate::Mounted { id, path }]);
        let inner = folder.0.join("inner");
        assert_eq!(feature.browser.folder(), Some(inner.as_path()));
    }

    /// The middle of an entry's plate.
    fn middle(feature: &FilesFeature, index: usize) -> (i32, i32) {
        let plate = feature.layout().plate(index);
        (plate.x as i32 + 40, plate.y as i32 + 10)
    }

    fn pull(feature: &mut FilesFeature, from: usize) -> Option<ClipboardContent> {
        let (x, y) = middle(feature, from);
        feature.press(x, y, 5000);
        feature.handle_input(SessionInputEvent::PointerMoved { x: x + 3, y });
        assert!(
            feature.take_clipboard_intent().is_none(),
            "only a shaky press"
        );
        feature.handle_input(SessionInputEvent::PointerMoved { x: x + 20, y });
        match feature.take_clipboard_intent() {
            Some(OverlayClipboardIntent::Drag(content)) => Some(content),
            _ => None,
        }
    }

    fn carry_over(feature: &mut FilesFeature, point: (i32, i32), may_move: bool) -> bool {
        let over = DragOver {
            point: (point.0 as f32, point.1 as f32),
            holds: &|format| format == clipboard::URI_LIST,
            may_move,
        };
        feature.drag_moved(&over).1.is_some()
    }

    #[test]
    fn what_is_dragged_onto_a_folder_goes_into_it() {
        let folder = Folder::new("drag");
        let mut feature = opened(&folder);
        // Pressing one of several picked keeps them all, for they may be about to be dragged.
        feature.browser.selection.set(1..3, None);
        let content = pull(&mut feature, 1).expect("a drag");
        let list = content.get(clipboard::URI_LIST).unwrap().to_vec();
        assert_eq!(clipboard::listed(&list).unwrap().len(), 2);

        let itself = middle(&feature, 2);
        assert!(!carry_over(&mut feature, itself, true), "where it is");
        let inner = middle(&feature, 0);
        assert!(carry_over(&mut feature, inner, true));
        assert_eq!(
            feature.spot.as_ref().unwrap().mark,
            Mark::On(Target::Entry(0))
        );
        feature.drag_released();
        // The compositor says it left right after, and the pipe answers later still.
        feature.drag_left();
        feature.clipboard_completed(OverlayClipboardCompletion::Dropped(Some(list)));
        feature.drag_ended();
        work(&mut feature, |feature| !feature.jobs.busy());
        assert!(folder.0.join("inner/notes.txt").exists());
        assert!(folder.0.join("inner/readme.txt").exists());
        assert!(!folder.0.join("notes.txt").exists());
        assert!(feature.dragging.is_none() && feature.landing.is_none());
    }

    #[test]
    fn a_press_let_go_where_it_was_picks_one_and_drags_nothing() {
        let folder = Folder::new("drag-not");
        let mut feature = opened(&folder);
        feature.browser.selection.set(0..3, None);
        let (x, y) = middle(&feature, 1);
        feature.press(x, y, 5000);
        assert_eq!(feature.browser.selection.len(), 3);
        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 1,
            time_millis: 5050,
            x,
            y,
            button: PointerButton::Left,
        });
        assert_eq!(picks(&feature), ["notes.txt"]);
        feature.handle_input(SessionInputEvent::PointerMoved { x: x + 90, y });
        assert!(feature.take_clipboard_intent().is_none());
    }

    #[test]
    fn what_another_application_only_lends_is_copied_and_what_it_gives_up_is_nothing() {
        let folder = Folder::new("drag-in");
        let elsewhere = Folder::new("drag-from");
        let mut feature = opened(&folder);
        let bounds = feature.layout().content;
        let empty = (
            bounds.x as i32 + 200,
            (bounds.y + bounds.height) as i32 - 40,
        );
        fs::write(elsewhere.0.join("photo.txt"), "p").unwrap();
        let list = format!("file://{}/photo.txt\r\n", elsewhere.0.display());

        assert!(carry_over(&mut feature, empty, false));
        assert_eq!(feature.spot.as_ref().unwrap().mark, Mark::Listing);
        feature.drag_released();
        feature.clipboard_completed(OverlayClipboardCompletion::Dropped(None));
        assert!(!feature.jobs.busy(), "it never said what it was");

        assert!(carry_over(&mut feature, empty, false));
        feature.drag_released();
        let list = Some(list.into_bytes());
        feature.clipboard_completed(OverlayClipboardCompletion::Dropped(list));
        work(&mut feature, |feature| !feature.jobs.busy());
        assert!(folder.0.join("photo.txt").exists());
        assert!(elsewhere.0.join("photo.txt").exists());
    }

    #[test]
    fn permissions_are_changed_from_the_properties_and_undone_like_the_rest() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new("properties");
        let file = folder.0.join("notes.txt");
        let mode = || fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let mut feature = opened(&folder);
        feature.browser.selection.only(1);
        feature.run(Command::Properties);
        let known = |feature: &FilesFeature| match &feature.dialog {
            Some(Dialog::Properties(properties)) => properties.totals.done,
            _ => false,
        };
        let look = |feature: &mut FilesFeature| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !known(feature) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
                feature.collect_details();
            }
        };
        look(&mut feature);
        feature.choose(Choice::Permission(0o004));
        work(&mut feature, |feature| !feature.jobs.busy());
        assert_eq!(mode(), 0o640);
        look(&mut feature);
        press_key(&mut feature, KeyAction::Undo);
        feature.choose(Choice::Cancel);
        assert!(feature.dialog.is_none() && feature.inspection.is_none());
        feature.run(Command::Undo);
        work(&mut feature, |feature| !feature.jobs.busy());
        assert_eq!(mode(), 0o644);

        feature.browser.selection.clear();
        feature.run(Command::Properties);
        assert!(matches!(&feature.dialog, Some(Dialog::Properties(it)) if it.folder));
    }

    #[test]
    fn an_archive_is_named_after_what_is_in_it() {
        let folder = Folder::new("compress");
        let mut feature = opened(&folder);
        for (pick, name) in [(0..1, "inner.zip"), (1..2, "notes.zip")] {
            feature.browser.selection.set(pick, None);
            feature.run(Command::Compress);
            work(&mut feature, |feature| !feature.jobs.busy());
            assert!(folder.0.join(name).exists(), "{name}");
            fs::remove_file(folder.0.join(name)).unwrap();
        }
        feature.browser.selection.set(1..3, None);
        feature.run(Command::Compress);
        work(&mut feature, |feature| !feature.jobs.busy());
        let name = format!("{}.zip", folder.0.file_name().unwrap().display());
        assert!(folder.0.join(&name).exists());
        settle(&mut feature, |feature| feature.browser.count() == 4);
        assert_eq!(picks(&feature), [name.as_str()], "picked once it is there");
        feature.open_menu_from_keyboard();
        let menu = feature.menu.take().unwrap();
        assert!((0..9).any(|at| menu.command(at) == Some(Command::Extract)));
    }

    #[test]
    fn the_thumb_and_alt_with_an_arrow_go_back_and_forward() {
        let folder = Folder::new("thumb");
        let mut feature = opened(&folder);
        let inner = folder.0.join("inner");
        feature.navigate(|browser| browser.go(Location::Folder(inner.clone())));
        let mut thumb = |button| {
            feature.handle_input(SessionInputEvent::PointerPressed {
                serial: 1,
                time_millis: 0,
                x: 400,
                y: 300,
                button,
            });
            feature.browser.folder().unwrap().to_owned()
        };
        assert_eq!(thumb(PointerButton::Back), folder.0);
        assert_eq!(thumb(PointerButton::Back), folder.0, "nowhere before that");
        assert_eq!(thumb(PointerButton::Forward), inner);
        // While a name is being looked for too, where the arrows alone move the caret.
        type_text(&mut feature, "deep");
        press_key(&mut feature, KeyAction::Back);
        assert_eq!(feature.browser.folder(), Some(folder.0.as_path()));
        press_key(&mut feature, KeyAction::Forward);
        assert_eq!(feature.browser.folder(), Some(inner.as_path()));
    }

    #[test]
    fn a_typed_path_is_gone_to_and_a_files_shows_it_in_its_folder() {
        let folder = Folder::new("typed");
        let mut feature = opened(&folder);
        press_key(&mut feature, KeyAction::TypePath);
        assert!(feature.shows_caret());
        for text in ["in", "ner"] {
            send(&mut feature, KeyInput::Text(text.into()));
        }
        assert_eq!(feature.browser.query.text(), "", "not the filter's");
        enter(&mut feature);
        settle(&mut feature, |feature| feature.browser.count() == 1);
        let inner = folder.0.join("inner");
        assert_eq!(feature.browser.folder(), Some(inner.as_path()));
        assert!(feature.typed_path.is_none());

        // A file is not a place, and leaves no trace of having been taken for one.
        press_key(&mut feature, KeyAction::TypePath);
        let file = folder.0.join("notes.txt").display().to_string();
        let pasted = OverlayClipboardCompletion::Read(Some(format!("{file}\n")));
        feature.clipboard_completed(pasted);
        enter(&mut feature);
        settle(&mut feature, |feature| feature.browser.count() == 3);
        assert_eq!(picks(&feature), ["notes.txt"]);
        press_key(&mut feature, KeyAction::Back);
        assert_eq!(feature.browser.folder(), Some(inner.as_path()));

        // Typed from the folder it is in, there is nowhere to go: neither way leads to the file.
        press_key(&mut feature, KeyAction::TypePath);
        send(&mut feature, KeyInput::Text("deep.txt".into()));
        enter(&mut feature);
        settle(&mut feature, |feature| {
            !feature.browser.selection.is_empty()
        });
        assert_eq!(feature.browser.folder(), Some(inner.as_path()));
        assert_eq!(picks(&feature), ["deep.txt"]);
        assert!(!feature.browser.can_go_forward(), "not to a file");

        press_key(&mut feature, KeyAction::TypePath);
        send(&mut feature, KeyInput::Text("nowhere".into()));
        send(&mut feature, KeyInput::Action(KeyAction::Dismiss));
        assert!(feature.typed_path.is_none());
        assert_eq!(feature.browser.folder(), Some(inner.as_path()));
    }

    #[test]
    fn a_path_too_long_to_type_is_gone_to_when_pasted() {
        let folder = Folder::new("typed-long");
        let deep = folder.0.join("d".repeat(100)).join("e".repeat(100));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("found"), "").unwrap();
        let mut feature = FilesFeature::new(folder.0.clone()).unwrap();
        feature.resized(960, 620);
        press_key(&mut feature, KeyAction::TypePath);
        let paste = |text: String| OverlayClipboardCompletion::Read(Some(text));
        feature.clipboard_completed(paste(format!("{}\nsecond line", deep.display())));
        assert!(feature.typed_path.is_some(), "two lines are no path");
        feature.clipboard_completed(paste(deep.display().to_string()));
        settle(&mut feature, |feature| feature.browser.count() == 1);
        assert_eq!(feature.browser.folder(), Some(deep.as_path()));
    }
}
