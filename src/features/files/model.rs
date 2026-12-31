//! Where the window is, what it shows of it, and what is picked. No files, no Wayland, no clock.

use crate::platform::files::{FileEntry, Listing};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Contents {
    Loading,
    Ready,
    Failed(String),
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
    location: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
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
    pub(super) selected: Option<usize>,
    pub(super) scroll: usize,
    /// What to pick once the folder being read arrives: the folder just left, when going up.
    arriving_at: Option<PathBuf>,
}

impl Browser {
    pub(super) fn new(location: PathBuf) -> Self {
        Self {
            location,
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
            view: ViewMode::List,
            selected: None,
            scroll: 0,
            arriving_at: None,
        }
    }

    pub(super) fn location(&self) -> &Path {
        &self.location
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
        self.entry(self.selected?)
    }

    pub(super) fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub(super) fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub(super) fn can_go_up(&self) -> bool {
        self.location.parent().is_some()
    }

    /// Each of these says whether the folder changed, which is when it has to be read.
    pub(super) fn go(&mut self, to: PathBuf) -> bool {
        if to == self.location {
            return false;
        }
        self.forward.clear();
        self.leave_for(to, |browser, left| push_bounded(&mut browser.back, left));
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
        self.location
            .parent()
            .map(Path::to_owned)
            .is_some_and(|parent| self.go(parent))
    }

    fn leave_for(&mut self, to: PathBuf, remember: impl FnOnce(&mut Self, PathBuf)) {
        let left = std::mem::replace(&mut self.location, to);
        // Coming out of a folder lands on it, so going up and down again is one key each.
        self.arriving_at = left.starts_with(&self.location).then(|| {
            let below = left.strip_prefix(&self.location).ok();
            below
                .and_then(|below| below.components().next())
                .map_or_else(|| left.clone(), |child| self.location.join(child))
        });
        remember(self, left);
        self.entries.clear();
        self.visible.clear();
        self.query.clear();
        self.contents = Contents::Loading;
        self.truncated = false;
        self.selected = None;
        self.scroll = 0;
    }

    /// Takes what was read. The same folder read again keeps what was picked, by path.
    pub(super) fn adopt(&mut self, listing: Result<Listing, String>) {
        let keep = self
            .arriving_at
            .take()
            .or_else(|| self.selected_entry().map(|entry| entry.path.clone()));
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
        self.arrange(keep);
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
        self.arrange(None);
        self.selected = (!self.query.text().is_empty() && !self.visible.is_empty()).then_some(0);
        self.scroll = 0;
    }

    fn rearrange(&mut self) {
        let keep = self.selected_entry().map(|entry| entry.path.clone());
        self.arrange(keep);
    }

    fn arrange(&mut self, keep: Option<PathBuf>) {
        let needle = self.query.text().to_lowercase();
        let entries = &self.entries;
        self.visible = (0..entries.len())
            .filter(|&index| self.show_hidden || !entries[index].is_hidden())
            .filter(|&index| {
                needle.is_empty() || entries[index].name.to_lowercase().contains(&needle)
            })
            .collect();
        let (sort, descending) = (self.sort, self.descending);
        self.visible
            .sort_by(|&left, &right| compare(&entries[left], &entries[right], sort, descending));
        self.selected = keep.and_then(|path| {
            self.visible
                .iter()
                .position(|&index| entries[index].path == path)
        });
    }

    pub(super) fn select(&mut self, index: usize) {
        self.selected = (index < self.count()).then_some(index);
    }

    /// Moves the pick and says whether it moved. With nothing picked, any step picks an end.
    pub(super) fn step(&mut self, step: Step, columns: usize) -> bool {
        let Some(last) = self.count().checked_sub(1) else {
            return false;
        };
        let next = match (self.selected, step) {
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
        let moved = self.selected != Some(next);
        self.selected = Some(next);
        moved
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
        if let Some(selected) = self.selected.filter(|_| reveal) {
            self.scroll = window.reveal(self.scroll, selected);
        }
    }
}

fn stamp(entry: &FileEntry) -> (&Path, u64, Option<SystemTime>) {
    (&entry.path, entry.bytes, entry.modified)
}

fn push_bounded(history: &mut Vec<PathBuf>, path: PathBuf) {
    if history.len() == MAX_HISTORY {
        history.remove(0);
    }
    history.push(path);
}

/// Folders first whichever way the rest is sorted, and names to settle every tie.
fn compare(left: &FileEntry, right: &FileEntry, key: SortKey, descending: bool) -> Ordering {
    let names = || natural(&left.name, &right.name);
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

/// Compares names the way a person reads them: case aside, and `9` before `10`.
fn natural(left: &str, right: &str) -> Ordering {
    let (mut a, mut b) = (left, right);
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            // One ran out, or both did and only case or leading zeros tell them apart.
            return a.len().cmp(&b.len()).then_with(|| left.cmp(right));
        };
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (first, second) = (take_digits(&mut a), take_digits(&mut b));
            first
                .len()
                .cmp(&second.len())
                .then_with(|| first.cmp(second))
        } else {
            a = &a[x.len_utf8()..];
            b = &b[y.len_utf8()..];
            x.to_lowercase().cmp(y.to_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Takes the run of digits `text` starts with, without its leading zeros.
fn take_digits<'a>(text: &mut &'a str) -> &'a str {
    let end = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, rest) = text.split_at(end);
    *text = rest;
    digits.trim_start_matches('0')
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::platform::files::FileKind;
    use crate::platform::icon::ThemedIcon;
    use std::time::Duration;

    pub(crate) fn entry(directory: &str, name: &str, kind: FileKind, bytes: u64) -> FileEntry {
        FileEntry {
            path: Path::new(directory).join(name),
            name: name.into(),
            kind,
            bytes,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(bytes)),
            icon: ThemedIcon::new("text-plain", "text-x-generic"),
            pictured: name.ends_with(".png"),
        }
    }

    fn listing(directory: &str, files: &[(&str, FileKind, u64)]) -> Result<Listing, String> {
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
    fn folders_come_first_and_numbers_read_as_numbers() {
        assert_eq!(
            names(&browser()),
            ["alpha", "Zeta", "img9.png", "img10.png"]
        );
        assert_eq!(natural("a01", "a1"), "a01".cmp("a1"));
        assert_eq!(natural("File", "file2"), Ordering::Less);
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
        assert_eq!(browser.selected, Some(0));
        assert_eq!(browser.total(), 4);
        browser.query.clear();
        browser.filter_changed();
        assert_eq!(browser.selected, None);
    }

    #[test]
    fn history_goes_both_ways_and_a_new_folder_ends_the_way_forward() {
        let mut browser = browser();
        assert!(!browser.go("/home/me".into()), "already here");
        assert!(browser.go("/tmp".into()));
        assert!(browser.go_back());
        assert_eq!(browser.location(), Path::new("/home/me"));
        assert!(browser.can_go_forward());
        assert!(browser.go("/etc".into()));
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
        browser.select(3);
        browser.adopt(listing(
            "/home/me",
            &[
                ("img10.png", FileKind::File, 5),
                ("aaa.txt", FileKind::File, 1),
            ],
        ));
        assert_eq!(browser.selected, Some(1));
        browser.adopt(listing("/home/me", &[("aaa.txt", FileKind::File, 1)]));
        assert_eq!(browser.selected, None, "what was picked is gone");
        browser.adopt(Err("denied".into()));
        assert_eq!(browser.contents, Contents::Failed("denied".into()));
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
    fn steps_stay_inside_the_listing() {
        let mut browser = browser();
        assert!(browser.step(Step::Next, 3), "nothing picked: the first");
        assert_eq!(browser.selected, Some(0));
        assert!(!browser.step(Step::RowUp, 3));
        assert!(browser.step(Step::RowDown, 3));
        assert_eq!(browser.selected, Some(3));
        assert!(!browser.step(Step::RowDown, 3) && !browser.step(Step::Next, 3));
        browser.select(1);
        browser.step(Step::RowDown, 3);
        assert_eq!(browser.selected, Some(3), "a shorter last row ends early");
        let mut empty = Browser::new("/".into());
        assert!(!empty.step(Step::Last, 1));
    }

    #[test]
    fn scrolling_stops_at_the_end_and_follows_the_pick() {
        let mut browser = browser();
        let window = GridWindow::new(1, 3);
        assert!(browser.scroll_by(10, window));
        assert_eq!(browser.scroll, 1);
        assert!(!browser.scroll_by(1, window));
        browser.select(0);
        browser.settle(window, false);
        assert_eq!(browser.scroll, 1, "the wheel may leave the pick behind");
        browser.settle(window, true);
        assert_eq!(browser.scroll, 0);
    }
}
