//! Where the window is, what it shows of it, and what is picked. No files, no Wayland, no clock.

use super::selection::Selection;
use crate::platform::files::{FileEntry, FolderError, Listing};
use crate::platform::names::search_key;
use crate::platform::places::Location;
use crate::platform::trash::Trashed;
use crate::shared::ui::{GridWindow, TextInput};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How many folders back the window remembers.
const MAX_HISTORY: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewMode {
    List,
    Grid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SortKey {
    Name,
    Size,
    Modified,
}

impl SortKey {
    const ALL: [(Self, &'static str); 3] = [
        (Self::Name, "name"),
        (Self::Size, "size"),
        (Self::Modified, "date"),
    ];
}

/// An order in the words it is remembered by: what it goes by, and `down` if backwards.
pub(super) fn order_in_words(key: SortKey, descending: bool) -> String {
    let word = SortKey::ALL.iter().find(|(known, _)| *known == key);
    let word = word.map_or("", |(_, word)| word);
    format!("{word}{}", if descending { " down" } else { "" })
}

/// None for anything that was not written by [`order_in_words`].
pub(super) fn order_from_words(words: &str) -> Option<(SortKey, bool)> {
    let (word, descending) = match words.strip_suffix(" down") {
        Some(word) => (word, true),
        None => (words, false),
    };
    let known = SortKey::ALL.iter().find(|(_, known)| *known == word)?;
    Some((known.0, descending))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Contents {
    Loading,
    Ready,
    Failed(FolderError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Previous,
    Next,
    RowUp,
    RowDown,
    First,
    Last,
}

pub(super) struct Browser {
    location: Location,
    back: Vec<Location>,
    forward: Vec<Location>,
    entries: Vec<FileEntry>,
    pub(super) contents: Contents,
    pub(super) truncated: bool,
    /// What the filter and the hidden switch admit, in the order shown. Every index this feature
    /// passes around — the selection, a hovered row, a hit — is a position in this.
    visible: Vec<usize>,
    pub(super) query: TextInput,
    pub(super) show_hidden: bool,
    pub(super) sort: SortKey,
    pub(super) descending: bool,
    pub(super) view: ViewMode,
    pub(super) selection: Selection,
    pub(super) scroll: usize,
    /// What to pick once the folder is read and holds it: the folder just left, when going up, or
    /// what was just made here.
    arriving: HashSet<PathBuf>,
}

impl Browser {
    pub(super) fn new(folder: PathBuf) -> Self {
        Self {
            location: Location::Folder(folder),
            back: Vec::new(),
            forward: Vec::new(),
            entries: Vec::new(),
            contents: Contents::Loading,
            truncated: false,
            visible: Vec::new(),
            query: TextInput::default(),
            show_hidden: false,
            sort: SortKey::Name,
            descending: false,
            view: ViewMode::Grid,
            selection: Selection::default(),
            scroll: 0,
            arriving: HashSet::new(),
        }
    }

    pub(super) fn location(&self) -> &Location {
        &self.location
    }

    /// The folder it is in, which in the trash is none.
    pub(super) fn folder(&self) -> Option<&Path> {
        self.location.folder()
    }

    pub(super) fn in_trash(&self) -> bool {
        self.location == Location::Trash
    }

    pub(super) fn can_empty(&self) -> bool {
        self.in_trash() && !self.entries.is_empty()
    }

    /// Everything the trash holds, whatever the filter says.
    pub(super) fn trashed(&self) -> Vec<Trashed> {
        let trashed = |entry: &FileEntry| entry.trashed.clone();
        self.entries.iter().filter_map(trashed).collect()
    }

    pub(super) fn count(&self) -> usize {
        self.visible.len()
    }

    /// How many entries the folder has once hidden ones are set aside, whatever the filter says.
    pub(super) fn total(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| self.show_hidden || !entry.is_hidden())
            .count()
    }

    pub(super) fn entry(&self, index: usize) -> Option<&FileEntry> {
        self.entries.get(*self.visible.get(index)?)
    }

    pub(super) fn selected_entry(&self) -> Option<&FileEntry> {
        self.entry(self.selection.cursor()?)
    }

    pub(super) fn picked(&self) -> impl Iterator<Item = &FileEntry> {
        self.selection.iter().filter_map(|index| self.entry(index))
    }

    /// Whether the folder holds this, shown or not.
    pub(super) fn holds(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| entry.path == path)
    }

    /// Picks these as soon as the folder is seen to hold them.
    pub(super) fn expect(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        self.arriving = paths.into_iter().collect();
    }

    pub(super) fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub(super) fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub(super) fn can_go_up(&self) -> bool {
        self.folder().and_then(Path::parent).is_some()
    }

    /// Each of these says whether the folder changed, which is when it has to be read.
    pub(super) fn go(&mut self, to: Location) -> bool {
        if to == self.location {
            return false;
        }
        self.forward.clear();
        self.leave_for(to, |browser, left| push_bounded(&mut browser.back, left));
        true
    }

    /// Goes somewhere in place of where it has just gone, which turned out to be nowhere. Neither way
    /// leads there afterwards.
    pub(super) fn go_instead(&mut self, to: Location) -> bool {
        if self.back.last() == Some(&to) {
            self.back.pop();
        }
        self.leave_for(to, |_, _| {});
        true
    }

    pub(super) fn go_back(&mut self) -> bool {
        let Some(to) = self.back.pop() else {
            return false;
        };
        self.leave_for(to, |browser, left| push_bounded(&mut browser.forward, left));
        true
    }

    pub(super) fn go_forward(&mut self) -> bool {
        let Some(to) = self.forward.pop() else {
            return false;
        };
        self.leave_for(to, |browser, left| push_bounded(&mut browser.back, left));
        true
    }

    pub(super) fn go_up(&mut self) -> bool {
        let above = self.folder().and_then(Path::parent).map(Path::to_owned);
        above.is_some_and(|above| self.go(Location::Folder(above)))
    }

    fn leave_for(&mut self, to: Location, remember: impl FnOnce(&mut Self, Location)) {
        let left = std::mem::replace(&mut self.location, to);
        // Coming out of a folder lands on it, so going up and down again is one key each.
        self.arriving = left
            .folder()
            .zip(self.folder())
            .and_then(|(left, here)| {
                let child = left.strip_prefix(here).ok()?.components().next()?;
                Some(here.join(child))
            })
            .into_iter()
            .collect();
        remember(self, left);
        self.entries.clear();
        self.visible.clear();
        self.query.clear();
        self.contents = Contents::Loading;
        self.truncated = false;
        self.selection.clear();
        self.scroll = 0;
    }

    /// Takes what was read. The same folder read again keeps what was picked, by path.
    pub(super) fn adopt(&mut self, listing: Result<Listing, FolderError>) {
        let kept = self.kept();
        match listing {
            Ok(listing) => {
                self.entries = listing.entries;
                self.truncated = listing.truncated;
                self.contents = Contents::Ready;
            }
            Err(error) => {
                self.entries.clear();
                self.truncated = false;
                self.contents = Contents::Failed(error);
            }
        }
        self.arrange(&kept);
        let arrived: Vec<usize> = (0..self.count())
            .filter(|index| {
                let path = self.entry(*index).map(|entry| &entry.path);
                !self.arriving.is_empty() && path.is_some_and(|path| self.arriving.contains(path))
            })
            .collect();
        if !arrived.is_empty() {
            self.arriving.clear();
            self.selection.set(arrived, None);
        }
    }

    /// Which of `listing`'s files are the very ones already here, by name, length and date.
    pub(super) fn unchanged(&self, listing: &Listing) -> HashSet<PathBuf> {
        let held: HashSet<_> = self.entries.iter().map(stamp).collect();
        listing
            .entries
            .iter()
            .filter(|entry| held.contains(&stamp(entry)))
            .map(|entry| entry.path.clone())
            .collect()
    }

    pub(super) fn sort_by(&mut self, key: SortKey) {
        self.descending = self.sort == key && !self.descending;
        self.sort = key;
        self.rearrange();
    }

    pub(super) fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.rearrange();
    }

    pub(super) fn toggle_view(&mut self) {
        self.view = match self.view {
            ViewMode::List => ViewMode::Grid,
            ViewMode::Grid => ViewMode::List,
        };
        self.scroll = 0;
    }

    /// The filter changed. Its first match is picked, so typing a name and pressing Enter opens it.
    pub(super) fn filter_changed(&mut self) {
        self.arrange(&Kept::default());
        if !self.query.text().is_empty() && !self.visible.is_empty() {
            self.selection.only(0);
        }
        self.scroll = 0;
    }

    fn rearrange(&mut self) {
        let kept = self.kept();
        self.arrange(&kept);
    }

    /// The picks by path, to find them again wherever a new order puts them.
    fn kept(&self) -> Kept {
        Kept {
            picked: self.picked().map(|entry| entry.path.clone()).collect(),
            cursor: self.selected_entry().map(|entry| entry.path.clone()),
        }
    }

    fn arrange(&mut self, kept: &Kept) {
        let needle = search_key(self.query.text());
        let entries = &self.entries;
        self.visible = (0..entries.len())
            .filter(|&index| self.show_hidden || !entries[index].is_hidden())
            .filter(|&index| needle.is_empty() || entries[index].search_key.contains(&needle))
            .collect();
        let (sort, descending) = (self.sort, self.descending);
        self.visible
            .sort_by(|&left, &right| compare(&entries[left], &entries[right], sort, descending));
        let path = |index: usize| &entries[self.visible[index]].path;
        let picked: Vec<usize> = if kept.picked.is_empty() {
            Vec::new()
        } else {
            (0..self.visible.len())
                .filter(|index| kept.picked.contains(path(*index)))
                .collect()
        };
        let cursor = picked
            .iter()
            .copied()
            .find(|index| kept.cursor.as_ref() == Some(path(*index)));
        self.selection.set(picked, cursor);
    }

    pub(super) fn select_all(&mut self) {
        self.selection
            .set(0..self.visible.len(), self.selection.cursor());
    }

    /// Moves the cursor and says whether it moved. With nothing picked, any step picks an end.
    /// `extend` picks everything on the way.
    pub(super) fn step(&mut self, step: Step, columns: usize, extend: bool) -> bool {
        let Some(last) = self.count().checked_sub(1) else {
            return false;
        };
        let before = self.selection.cursor();
        let next = match (before, step) {
            (_, Step::First) => 0,
            (_, Step::Last) => last,
            (None, _) => 0,
            (Some(at), Step::Previous) => at.saturating_sub(1),
            (Some(at), Step::Next) => (at + 1).min(last),
            (Some(at), Step::RowUp) => at.checked_sub(columns).unwrap_or(at),
            // The row below may be shorter than this one; its last entry is still below.
            (Some(at), Step::RowDown) if at / columns < last / columns => (at + columns).min(last),
            (Some(at), Step::RowDown) => at,
        };
        if extend {
            self.selection.extend_to(next);
        } else {
            self.selection.only(next);
        }
        before != Some(next)
    }

    pub(super) fn scroll_by(&mut self, rows: i32, window: GridWindow) -> bool {
        let next = window.clamp_scroll(
            self.scroll.saturating_add_signed(rows as isize),
            self.count(),
        );
        std::mem::replace(&mut self.scroll, next) != next
    }

    /// Keeps the scroll inside the listing and the pick on screen.
    pub(super) fn settle(&mut self, window: GridWindow, reveal: bool) {
        self.scroll = window.clamp_scroll(self.scroll, self.count());
        if let Some(selected) = self.selection.cursor().filter(|_| reveal) {
            self.scroll = window.reveal(self.scroll, selected);
        }
    }
}

#[derive(Default)]
struct Kept {
    picked: HashSet<PathBuf>,
    cursor: Option<PathBuf>,
}

fn stamp(entry: &FileEntry) -> (&Path, u64, Option<SystemTime>) {
    (&entry.path, entry.bytes, entry.modified)
}

fn push_bounded(history: &mut Vec<Location>, left: Location) {
    if history.len() == MAX_HISTORY {
        history.remove(0);
    }
    history.push(left);
}

/// Folders first whichever way the rest is sorted, and names to settle every tie.
fn compare(left: &FileEntry, right: &FileEntry, key: SortKey, descending: bool) -> Ordering {
    // The name itself last, for two that the language calls equal and the disk does not.
    let names = || {
        left.sort_key
            .cmp(&right.sort_key)
            .then_with(|| left.name.cmp(&right.name))
    };
    let order = match key {
        SortKey::Name => names(),
        // A folder's own length says nothing about what is in it.
        SortKey::Size if left.is_directory() && right.is_directory() => return names(),
        SortKey::Size => left.bytes.cmp(&right.bytes),
        SortKey::Modified => left.modified.cmp(&right.modified),
    };
    let order = if descending { order.reverse() } else { order };
    right
        .is_directory()
        .cmp(&left.is_directory())
        .then(order)
        .then_with(names)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::platform::files::FileKind;
    use crate::platform::icon::ThemedIcon;
    use std::time::Duration;

    fn at(path: &str) -> Location {
        Location::Folder(path.into())
    }

    pub(crate) fn entry(directory: &str, name: &str, kind: FileKind, bytes: u64) -> FileEntry {
        FileEntry {
            path: Path::new(directory).join(name),
            name: name.into(),
            search_key: search_key(name),
            // Stands in for the machine's own language, which a test must not depend on.
            sort_key: name.to_lowercase().replace("g9", "g09").into(),
            kind,
            bytes,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(bytes)),
            icon: ThemedIcon::new("text-plain", "text-x-generic"),
            pictured: name.ends_with(".png"),
            trashed: None,
        }
    }

    fn listing(directory: &str, files: &[(&str, FileKind, u64)]) -> Result<Listing, FolderError> {
        Ok(Listing {
            entries: files
                .iter()
                .map(|(name, kind, bytes)| entry(directory, name, *kind, *bytes))
                .collect(),
            truncated: false,
        })
    }

    fn names(browser: &Browser) -> Vec<&str> {
        (0..browser.count())
            .map(|index| browser.entry(index).unwrap().name.as_str())
            .collect()
    }

    pub(crate) fn browser() -> Browser {
        let mut browser = Browser::new("/home/me".into());
        browser.adopt(listing(
            "/home/me",
            &[
                ("img10.png", FileKind::File, 5),
                ("Zeta", FileKind::Directory, 1),
                ("img9.png", FileKind::File, 50),
                (".config", FileKind::Directory, 2),
                ("alpha", FileKind::Directory, 3),
            ],
        ));
        browser
    }

    #[test]
    fn folders_come_first_and_names_go_by_their_keys() {
        assert_eq!(
            names(&browser()),
            ["alpha", "Zeta", "img9.png", "img10.png"]
        );
    }

    #[test]
    fn a_second_press_on_a_column_turns_it_round_but_keeps_folders_on_top() {
        let mut browser = browser();
        browser.sort_by(SortKey::Size);
        assert_eq!(names(&browser), ["alpha", "Zeta", "img10.png", "img9.png"]);
        browser.sort_by(SortKey::Size);
        assert_eq!(names(&browser), ["alpha", "Zeta", "img9.png", "img10.png"]);
        browser.sort_by(SortKey::Name);
        assert!(!browser.descending, "another column starts its own way up");
    }

    #[test]
    fn hidden_entries_are_out_of_the_listing_and_the_count_until_asked_for() {
        let mut browser = browser();
        assert_eq!((browser.count(), browser.total()), (4, 4));
        browser.toggle_hidden();
        assert_eq!((browser.count(), browser.total()), (5, 5));
        assert_eq!(names(&browser)[0], ".config");
    }

    #[test]
    fn typing_picks_the_first_match_and_leaves_the_total_alone() {
        let mut browser = browser();
        browser.query.insert("IMG1");
        browser.filter_changed();
        assert_eq!(names(&browser), ["img10.png"]);
        assert_eq!(browser.selection.cursor(), Some(0));
        assert_eq!(browser.total(), 4);
        browser.query.clear();
        browser.filter_changed();
        assert_eq!(browser.selection.cursor(), None);
    }

    #[test]
    fn a_filter_typed_without_accents_finds_the_names_that_have_them() {
        let mut browser = Browser::new("/home/me".into());
        browser.adopt(listing(
            "/home/me",
            &[
                ("Mu\u{301}sica", FileKind::Directory, 0),
                ("Música vieja", FileKind::Directory, 0),
                ("Museo", FileKind::Directory, 0),
            ],
        ));
        for typed in ["musica", "MÚSICA"] {
            browser.query.clear();
            browser.query.insert(typed);
            browser.filter_changed();
            assert_eq!(browser.count(), 2, "{typed}");
        }
    }

    #[test]
    fn history_goes_both_ways_and_a_new_folder_ends_the_way_forward() {
        let mut browser = browser();
        assert!(!browser.go(at("/home/me")), "already here");
        assert!(browser.go(at("/tmp")));
        assert!(browser.go_back());
        assert_eq!(browser.location(), &at("/home/me"));
        assert!(browser.can_go_forward());
        assert!(browser.go(at("/etc")));
        assert!(!browser.can_go_forward());
        assert!(browser.go_back() && !browser.go_back());
    }

    #[test]
    fn going_up_lands_on_the_folder_that_was_left() {
        let mut browser = Browser::new("/home/me/alpha".into());
        assert!(browser.go_up());
        assert_eq!(browser.contents, Contents::Loading);
        browser.adopt(listing(
            "/home/me",
            &[
                ("aaa", FileKind::Directory, 0),
                ("alpha", FileKind::Directory, 0),
            ],
        ));
        assert_eq!(browser.selected_entry().unwrap().name, "alpha");

        let mut root = Browser::new("/".into());
        assert!(!root.can_go_up() && !root.go_up());
    }

    #[test]
    fn reading_the_same_folder_again_keeps_the_pick_by_name_not_by_place() {
        let mut browser = browser();
        browser.selection.only(3);
        browser.adopt(listing(
            "/home/me",
            &[
                ("img10.png", FileKind::File, 5),
                ("aaa.txt", FileKind::File, 1),
            ],
        ));
        assert_eq!(browser.selection.cursor(), Some(1));
        browser.adopt(listing("/home/me", &[("aaa.txt", FileKind::File, 1)]));
        assert_eq!(browser.selection.cursor(), None, "what was picked is gone");
        browser.adopt(Err(FolderError::Denied));
        assert_eq!(browser.contents, Contents::Failed(FolderError::Denied));
        assert_eq!(browser.count(), 0);
    }

    #[test]
    fn a_rewritten_file_is_not_the_one_already_here() {
        let browser = browser();
        let again = listing(
            "/home/me",
            &[
                ("img10.png", FileKind::File, 5),
                ("img9.png", FileKind::File, 51),
                ("new.png", FileKind::File, 5),
            ],
        )
        .unwrap();
        assert_eq!(
            browser.unchanged(&again),
            HashSet::from([PathBuf::from("/home/me/img10.png")])
        );
    }

    #[test]
    fn every_pick_survives_a_new_order_and_what_was_made_is_picked_once_it_is_there() {
        let mut browser = browser();
        browser.selection.only(0);
        browser.selection.toggle(3);
        browser.sort_by(SortKey::Name);
        let picked: Vec<_> = browser.picked().map(|entry| entry.name.as_str()).collect();
        assert_eq!(picked.len(), 2);
        assert!(picked.contains(&"alpha") && picked.contains(&"img10.png"));
        assert_eq!(browser.selected_entry().unwrap().name, "img10.png");

        browser.expect(["/home/me/new".into()]);
        let again = |names: &[(&str, FileKind, u64)]| listing("/home/me", names);
        browser.adopt(again(&[("alpha", FileKind::Directory, 3)]));
        assert_eq!(
            browser.selected_entry().unwrap().name,
            "alpha",
            "not there yet"
        );
        browser.adopt(again(&[
            ("alpha", FileKind::Directory, 3),
            ("new", FileKind::Directory, 0),
        ]));
        assert_eq!(browser.selected_entry().unwrap().name, "new");
    }

    #[test]
    fn steps_stay_inside_the_listing() {
        let mut browser = browser();
        assert!(
            browser.step(Step::Next, 3, false),
            "nothing picked: the first"
        );
        assert_eq!(browser.selection.cursor(), Some(0));
        assert!(!browser.step(Step::RowUp, 3, false));
        assert!(browser.step(Step::RowDown, 3, false));
        assert_eq!(browser.selection.cursor(), Some(3));
        assert!(!browser.step(Step::RowDown, 3, false) && !browser.step(Step::Next, 3, false));
        browser.selection.only(1);
        browser.step(Step::RowDown, 3, false);
        assert_eq!(
            browser.selection.cursor(),
            Some(3),
            "a shorter last row ends early"
        );
        let mut empty = Browser::new("/".into());
        assert!(!empty.step(Step::Last, 1, false));
    }

    #[test]
    fn scrolling_stops_at_the_end_and_follows_the_pick() {
        let mut browser = browser();
        let window = GridWindow::new(1, 3);
        assert!(browser.scroll_by(10, window));
        assert_eq!(browser.scroll, 1);
        assert!(!browser.scroll_by(1, window));
        browser.selection.only(0);
        browser.settle(window, false);
        assert_eq!(browser.scroll, 1, "the wheel may leave the pick behind");
        browser.settle(window, true);
        assert_eq!(browser.scroll, 0);
    }

    #[test]
    fn the_trash_is_a_place_to_go_to_and_back_from_with_nothing_above_it() {
        let mut browser = Browser::new("/home/me".into());
        assert!(browser.go(Location::Trash));
        assert!(browser.in_trash() && !browser.can_empty());
        assert_eq!(browser.folder(), None);
        assert!(!browser.can_go_up() && !browser.go_up());
        assert!(!browser.go(Location::Trash), "already here");

        let mut hidden = entry("/t/files", ".hidden", FileKind::File, 1);
        hidden.trashed = Some(Trashed::for_test(
            Path::new("/home/me/.hidden"),
            &hidden.path,
        ));
        browser.adopt(Ok(Listing {
            entries: vec![hidden],
            truncated: false,
        }));
        assert_eq!(browser.count(), 1, "what emptying takes is all in sight");
        browser.query.insert("nothing like it");
        browser.filter_changed();
        assert_eq!(browser.count(), 0);
        assert_eq!(browser.trashed().len(), 1, "and it takes it all");

        assert!(browser.go_back());
        assert_eq!(browser.folder(), Some(Path::new("/home/me")));
        assert!(browser.go_forward());
        assert!(browser.in_trash());
    }

    #[test]
    fn an_order_comes_back_from_the_words_it_was_kept_in() {
        for (key, _) in SortKey::ALL {
            for descending in [false, true] {
                let words = order_in_words(key, descending);
                assert_eq!(order_from_words(&words), Some((key, descending)), "{words}");
            }
        }
        for odd in ["", "down", " down", "names", "name up", "Name"] {
            assert_eq!(order_from_words(odd), None, "{odd:?}");
        }
    }
}
