//! Pure geometry: where everything in the window sits, and what a point is over.

use super::model::{SortKey, ViewMode};
use super::sidebar::{Row, Section};
use crate::platform::places::Location;
use crate::shared::i18n::{Language, tr};
use crate::shared::ui::{Field, FieldLead, GridWindow, Rect, control, field};
use std::path::Path;

pub(super) const PADDING: f32 = 12.0;
const SIDEBAR_WIDTH: f32 = 190.0;
/// Narrower than this and the listing needs the room more than the places do.
const SIDEBAR_MIN_WINDOW: f32 = 620.0;
const TOOLBAR_HEIGHT: f32 = field::HEIGHT + PADDING * 2.0;
const BUTTON_GAP: f32 = 6.0;
const FILTER_WIDTH: f32 = 220.0;
/// The least the path keeps before the filter gives up room to it.
const PATH_MIN_WIDTH: f32 = 160.0;
const HEADER_HEIGHT: f32 = 26.0;
const STATUS_HEIGHT: f32 = 28.0;
/// Half of what parts two entries: somewhere to press that is the folder and not an entry, in a folder
/// with more entries than fit. Rows are low, and as much air as tiles have would drown them.
const ROW_GAP: f32 = 2.0;
const TILE_GAP: f32 = 6.0;
const ROW_HEIGHT: f32 = 32.0 + ROW_GAP * 2.0;
pub(super) const ROW_ICON: f32 = 20.0;
const PLACE_HEIGHT: f32 = 34.0;
/// The name over a group of places.
const SECTION_HEIGHT: f32 = 28.0;
const SIZE_WIDTH: f32 = 90.0;
const MODIFIED_WIDTH: f32 = 140.0;
/// Below this a row has room for a name and nothing else.
const COLUMNS_MIN_WIDTH: f32 = 420.0;
const TILE_WIDTH: f32 = 132.0;
const TILE_HEIGHT: f32 = 138.0;
const TILE_PICTURE: f32 = 88.0;
const TILE_LABEL: f32 = 24.0;
const CRUMB_HEIGHT: f32 = 28.0;
/// Around a name, inside what lights up under the pointer.
const CRUMB_PADDING: f32 = 8.0;
/// Between two names, for the mark that parts them.
const CRUMB_GAP: f32 = 14.0;

/// Everything a press can land on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Back,
    Forward,
    Up,
    Crumb(usize),
    /// The one thing most done where the window is: a new folder, or emptying the trash.
    Primary,
    Hidden,
    View,
    Place(usize),
    /// Lets go of the drive in that row.
    Eject(usize),
    Column(SortKey),
    Entry(usize),
    ClosePreview,
    /// Stops what is being copied or moved.
    CancelJob,
}

/// One step of the path, from the root or the home folder down to where the window is.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Crumb {
    pub(super) label: String,
    pub(super) location: Location,
    /// How wide the label is drawn. Absent until the renderer has been asked.
    pub(super) width: Option<f32>,
}

impl Crumb {
    /// The width to place it by. The guess stands for one frame at most.
    fn text_width(&self) -> f32 {
        self.width
            .unwrap_or_else(|| self.label.chars().count() as f32 * 8.0)
    }

    fn new(label: String, location: Location) -> Self {
        Self {
            label,
            location,
            width: None,
        }
    }
}

/// The path as steps. Everything above the home folder is left out while inside it, and the trash,
/// which is nowhere in particular, is one step.
pub(super) fn crumbs(location: &Location, home: &Path, language: Language) -> Vec<Crumb> {
    let Some(folder) = location.folder() else {
        let label = tr(language, "Trash").to_owned();
        return vec![Crumb::new(label, location.clone())];
    };
    let inside_home = folder.starts_with(home) && home != Path::new("/");
    let mut crumbs: Vec<Crumb> = folder
        .ancestors()
        .take_while(|path| !inside_home || path.starts_with(home))
        .map(|path| {
            let label = match path.file_name() {
                _ if inside_home && path == home => tr(language, "Home").to_owned(),
                Some(name) => name.to_string_lossy().into_owned(),
                None => "/".to_owned(),
            };
            Crumb::new(label, Location::Folder(path.to_owned()))
        })
        .collect();
    crumbs.reverse();
    crumbs
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Layout {
    pub(super) window: Rect,
    pub(super) sidebar: Option<Rect>,
    /// Everything right of the sidebar and under the toolbar, down to the status line.
    pub(super) content: Rect,
    /// The column titles; only a list has them.
    pub(super) header: Option<Rect>,
    pub(super) status: Rect,
    toolbar: Rect,
    /// Where rows or tiles go.
    listing: Rect,
    view: ViewMode,
    pub(super) grid: GridWindow,
}

impl Layout {
    pub(super) fn new(width: i32, height: i32, view: ViewMode) -> Self {
        let window = Rect::new(0.0, 0.0, width.max(0) as f32, height.max(0) as f32);
        let sidebar = (window.width >= SIDEBAR_MIN_WINDOW)
            .then(|| Rect::new(0.0, 0.0, SIDEBAR_WIDTH, window.height));
        let left = sidebar.map_or(0.0, |sidebar| sidebar.width);
        let main = (window.width - left).max(0.0);
        let toolbar = Rect::new(left, 0.0, main, TOOLBAR_HEIGHT);
        let status = Rect::new(
            left + PADDING,
            (window.height - STATUS_HEIGHT).max(0.0),
            (main - PADDING * 2.0).max(0.0),
            STATUS_HEIGHT,
        );
        let content = Rect::new(
            left + PADDING,
            TOOLBAR_HEIGHT,
            status.width,
            (status.y - TOOLBAR_HEIGHT).max(0.0),
        );
        let header = (view == ViewMode::List)
            .then(|| Rect::new(content.x, content.y, content.width, HEADER_HEIGHT));
        let taken = header.map_or(0.0, |header| header.height);
        let listing = Rect::new(
            content.x,
            content.y + taken,
            content.width,
            (content.height - taken).max(0.0),
        );
        let grid = match view {
            ViewMode::List => GridWindow::new(1, (listing.height / ROW_HEIGHT) as usize),
            ViewMode::Grid => GridWindow::new(
                (listing.width / TILE_WIDTH) as usize,
                (listing.height / TILE_HEIGHT) as usize,
            ),
        };
        Self {
            window,
            sidebar,
            content,
            header,
            status,
            toolbar,
            listing,
            view,
            grid,
        }
    }

    /// A round button by its place from the toolbar's left edge.
    fn button(&self, place: usize) -> Rect {
        Rect::new(
            self.toolbar.x + PADDING + place as f32 * (control::SIZE + BUTTON_GAP),
            (TOOLBAR_HEIGHT - control::SIZE) * 0.5,
            control::SIZE,
            control::SIZE,
        )
    }

    pub(super) fn buttons(&self) -> [(Target, Rect); 6] {
        let field = self.filter().bounds;
        let before_field = |place: f32| {
            Rect::new(
                field.x - place * (control::SIZE + BUTTON_GAP),
                self.button(0).y,
                control::SIZE,
                control::SIZE,
            )
        };
        [
            (Target::Back, self.button(0)),
            (Target::Forward, self.button(1)),
            (Target::Up, self.button(2)),
            (Target::Primary, before_field(3.0)),
            (Target::Hidden, before_field(2.0)),
            (Target::View, before_field(1.0)),
        ]
    }

    pub(super) fn filter(&self) -> Field {
        let fixed = PADDING * 2.0 + 6.0 * (control::SIZE + BUTTON_GAP) + PATH_MIN_WIDTH;
        let width = FILTER_WIDTH
            .min(self.toolbar.width - fixed)
            .max(field::HEIGHT * 2.0);
        Field::new(
            Rect::new(
                self.toolbar.x + self.toolbar.width - PADDING - width,
                PADDING,
                width,
                field::HEIGHT,
            ),
            FieldLead::Icon,
        )
    }

    /// Where the path starts and ends, between the two groups of buttons.
    fn path_strip(&self) -> (f32, f32) {
        (self.button(3).x, self.buttons()[3].1.x - BUTTON_GAP)
    }

    /// The field a path is typed in, where the steps of the path are.
    pub(super) fn path_field(&self) -> Field {
        let (left, right) = self.path_strip();
        let bounds = Rect::new(left, PADDING, (right - left).max(0.0), field::HEIGHT);
        Field::new(bounds, FieldLead::Plain).focused(true)
    }

    /// Where each step of the path goes, as wide as its own name and evenly spaced. The steps that do
    /// not fit are the ones furthest up.
    pub(super) fn crumbs(&self, crumbs: &[Crumb]) -> Vec<(usize, Rect)> {
        let (left, right) = self.path_strip();
        // Rounded up, so a name is never cut for a fraction of a pixel.
        let width = |index: usize| crumbs[index].text_width().ceil() + CRUMB_PADDING * 2.0;
        let Some(last) = crumbs.len().checked_sub(1) else {
            return Vec::new();
        };
        // Where the window is always shows, cut to whatever there is.
        let mut first = last;
        let mut used = width(last);
        while first > 0 && left + used + CRUMB_GAP + width(first - 1) <= right {
            first -= 1;
            used += CRUMB_GAP + width(first);
        }
        let mut x = left;
        (first..=last)
            .map(|index| {
                let bounds = Rect::new(
                    x,
                    (TOOLBAR_HEIGHT - CRUMB_HEIGHT) * 0.5,
                    width(index).min((right - x).max(0.0)),
                    CRUMB_HEIGHT,
                );
                x += bounds.width + CRUMB_GAP;
                (index, bounds)
            })
            .collect()
    }

    /// Where each row of the sidebar goes, as many as fit.
    pub(super) fn places(&self, rows: &[Row]) -> Vec<Rect> {
        self.sidebar_bands(rows).1
    }

    /// Where the name of each group goes, over the first of its rows.
    pub(super) fn sections(&self, rows: &[Row]) -> Vec<(Section, Rect)> {
        self.sidebar_bands(rows).0
    }

    fn sidebar_bands(&self, rows: &[Row]) -> (Vec<(Section, Rect)>, Vec<Rect>) {
        let (mut sections, mut places) = (Vec::new(), Vec::new());
        let Some(sidebar) = self.sidebar else {
            return (sections, places);
        };
        let band = |y: f32, height: f32| {
            Rect::new(
                sidebar.x + PADDING * 0.5,
                y,
                sidebar.width - PADDING,
                height,
            )
        };
        let mut y = PADDING * 0.5;
        for row in rows {
            let section = row.section();
            let begins = sections.last().is_none_or(|(last, _)| *last != section);
            let place = y + if begins { SECTION_HEIGHT } else { 0.0 };
            // A name with nothing under it says nothing, so it goes with its first row.
            if place + PLACE_HEIGHT > sidebar.height {
                break;
            }
            if begins {
                sections.push((section, band(y, SECTION_HEIGHT)));
            }
            places.push(band(place, PLACE_HEIGHT));
            y = place + PLACE_HEIGHT;
        }
        (sections, places)
    }

    /// The name, size and date columns of `row`, the last two only where there is room.
    pub(super) fn columns(&self, row: Rect) -> (Rect, Option<(Rect, Rect)>) {
        let inner = Rect::new(
            row.x + PADDING,
            row.y,
            (row.width - PADDING * 2.0).max(0.0),
            row.height,
        );
        if row.width < COLUMNS_MIN_WIDTH {
            return (inner, None);
        }
        let modified = Rect::new(
            inner.x + inner.width - MODIFIED_WIDTH,
            row.y,
            MODIFIED_WIDTH,
            row.height,
        );
        let size = Rect::new(
            modified.x - SIZE_WIDTH - PADDING,
            row.y,
            SIZE_WIDTH,
            row.height,
        );
        let name = Rect::new(inner.x, row.y, size.x - inner.x - PADDING, row.height);
        (name, Some((size, modified)))
    }

    pub(super) fn column_titles(&self) -> Vec<(SortKey, Rect)> {
        let Some(header) = self.header else {
            return Vec::new();
        };
        let (name, rest) = self.columns(header);
        let mut titles = vec![(SortKey::Name, name)];
        if let Some((size, modified)) = rest {
            titles.extend([(SortKey::Size, size), (SortKey::Modified, modified)]);
        }
        titles
    }

    /// One row or tile by its place on screen, never by its place in the folder.
    pub(super) fn slot(&self, slot: usize) -> Rect {
        let (column, row) = (slot % self.grid.columns, slot / self.grid.columns);
        match self.view {
            ViewMode::List => Rect::new(
                self.listing.x,
                self.listing.y + row as f32 * ROW_HEIGHT,
                self.listing.width,
                ROW_HEIGHT,
            ),
            ViewMode::Grid => {
                // The width left over goes between the tiles, so both edges line up.
                let width = self.listing.width / self.grid.columns as f32;
                Rect::new(
                    self.listing.x + column as f32 * width,
                    self.listing.y + row as f32 * TILE_HEIGHT,
                    width,
                    TILE_HEIGHT,
                )
            }
        }
    }

    /// The part of a slot that is its entry: what lights up, and exactly what a press lands on. What
    /// is around it is the folder.
    pub(super) fn plate(&self, slot: usize) -> Rect {
        let bounds = self.slot(slot);
        // Rows are parted from each other, and nothing is beside them.
        let (beside, between) = match self.view {
            ViewMode::List => (0.0, ROW_GAP),
            ViewMode::Grid => (TILE_GAP, TILE_GAP),
        };
        Rect::new(
            bounds.x + beside,
            bounds.y + between,
            (bounds.width - beside * 2.0).max(0.0),
            (bounds.height - between * 2.0).max(0.0),
        )
    }

    /// Where a box dragged over the listing can start: the listing, an entry or not.
    pub(super) fn in_listing(&self, x: f32, y: f32) -> bool {
        self.listing.contains(x, y)
    }

    fn row_height(&self) -> f32 {
        match self.view {
            ViewMode::List => ROW_HEIGHT,
            ViewMode::Grid => TILE_HEIGHT,
        }
    }

    /// A point on screen as a place in the whole listing, which scrolling does not move.
    pub(super) fn in_content(&self, (x, y): (f32, f32), scroll: usize) -> (f32, f32) {
        (x, y + scroll as f32 * self.row_height())
    }

    /// The part of a box in the whole listing that is on screen.
    pub(super) fn on_screen(&self, content: Rect, scroll: usize) -> Rect {
        let top = content.y - scroll as f32 * self.row_height();
        let y = top.max(self.listing.y);
        let x = content.x.max(self.listing.x);
        let right = (content.x + content.width).min(self.listing.x + self.listing.width);
        let bottom = (top + content.height).min(self.listing.y + self.listing.height);
        Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
    }

    /// Every entry a box in the whole listing touches. A slot counted from the very first entry is
    /// already in those coordinates.
    pub(super) fn touched(&self, content: Rect, entries: usize) -> Vec<usize> {
        let row = |y: f32| ((y - self.listing.y) / self.row_height()).max(0.0) as usize;
        let first = row(content.y) * self.grid.columns;
        let last = (row(content.y + content.height) + 1) * self.grid.columns;
        (first..last.min(entries))
            .filter(|index| {
                let slot = self.plate(*index);
                slot.x < content.x + content.width
                    && content.x < slot.x + slot.width
                    && slot.y < content.y + content.height
                    && content.y < slot.y + slot.height
            })
            .collect()
    }

    /// At the end of the status line, while something is being done.
    pub(super) fn cancel_job(&self) -> Rect {
        Rect::new(
            self.status.x + self.status.width - control::SIZE,
            self.status.y + (self.status.height - control::SIZE) * 0.5,
            control::SIZE,
            control::SIZE,
        )
    }

    pub(super) fn close_preview(&self) -> Rect {
        Rect::new(
            self.content.x + self.content.width - control::SIZE,
            self.content.y,
            control::SIZE,
            control::SIZE,
        )
    }

    /// The box a preview fills, under its title and its close button.
    pub(super) fn preview(&self) -> Rect {
        let top = control::SIZE + PADDING;
        Rect::new(
            self.content.x,
            self.content.y + top,
            self.content.width,
            (self.content.height - top).max(0.0),
        )
    }

    /// Which way to scroll for something held at the top or the bottom of the listing.
    pub(super) fn edge(&self, point: (f32, f32)) -> Option<i32> {
        const REACH: f32 = 28.0;
        let listing = self.listing;
        if !listing.contains(point.0, point.1) || listing.height < REACH * 4.0 {
            return None;
        }
        if point.1 < listing.y + REACH {
            Some(-1)
        } else {
            (point.1 > listing.y + listing.height - REACH).then_some(1)
        }
    }

    /// What is under a point. While a preview is open it stands where the listing was.
    pub(super) fn hit(
        &self,
        point: (f32, f32),
        crumbs: &[Crumb],
        rows: &[Row],
        entries: usize,
        scroll: usize,
        previewing: bool,
    ) -> Option<Target> {
        let (x, y) = point;
        let on = |bounds: Rect| bounds.contains(x, y);
        if let Some((target, _)) = self.buttons().into_iter().find(|(_, bounds)| on(*bounds)) {
            return Some(target);
        }
        if let Some((index, _)) = self
            .crumbs(crumbs)
            .into_iter()
            .find(|(_, bounds)| on(*bounds))
        {
            return Some(Target::Crumb(index));
        }
        let places = self.places(rows);
        let place = places.iter().position(|bounds| on(*bounds));
        if let Some(index) = place {
            let (row, bounds) = (&rows[index], places[index]);
            // Nothing more can be asked of a drive until it has done what it was asked.
            return match row.eject {
                _ if row.busy => None,
                Some(_) if on(eject(bounds)) => Some(Target::Eject(index)),
                _ => Some(Target::Place(index)),
            };
        }
        if previewing {
            return on(self.close_preview()).then_some(Target::ClosePreview);
        }
        if let Some((key, _)) = self
            .column_titles()
            .into_iter()
            .find(|(_, bounds)| on(*bounds))
        {
            return Some(Target::Column(key));
        }
        self.grid
            .visible(entries, scroll)
            .enumerate()
            .find_map(|(slot, index)| on(self.plate(slot)).then_some(Target::Entry(index)))
    }
}

/// The button that lets a drive go, at the end of its row.
pub(super) fn eject(row: Rect) -> Rect {
    Rect::new(
        row.x + row.width - control::SIZE - 5.0,
        row.y + (row.height - control::SIZE) * 0.5,
        control::SIZE,
        control::SIZE,
    )
}

/// Where a step's name goes inside it.
pub(super) fn crumb_label(bounds: Rect) -> Rect {
    Rect::new(
        bounds.x + CRUMB_PADDING,
        bounds.y,
        (bounds.width - CRUMB_PADDING * 2.0).max(0.0),
        bounds.height,
    )
}

/// Between a step and the one before it, for the mark that parts them.
pub(super) fn crumb_gap(bounds: Rect) -> Rect {
    Rect::new(bounds.x - CRUMB_GAP, bounds.y, CRUMB_GAP, bounds.height)
}

/// The picture and the label inside a tile's plate.
pub(super) fn tile(plate: Rect) -> (Rect, Rect) {
    let picture = Rect::new(
        plate.x + (plate.width - TILE_PICTURE) * 0.5,
        plate.y + 6.0,
        TILE_PICTURE,
        TILE_PICTURE,
    );
    let label = Rect::new(
        plate.x + 4.0,
        picture.y + picture.height + 2.0,
        (plate.width - 8.0).max(0.0),
        TILE_LABEL,
    );
    (picture, label)
}

/// `size` centered in `bounds`, shrunk to fit and never enlarged.
pub(super) fn contained(bounds: Rect, size: (f32, f32)) -> Rect {
    let scale = (bounds.width / size.0.max(1.0))
        .min(bounds.height / size.1.max(1.0))
        .clamp(0.0, 1.0);
    let (width, height) = (size.0 * scale, size.1 * scale);
    Rect::new(
        bounds.x + (bounds.width - width) * 0.5,
        bounds.y + (bounds.height - height) * 0.5,
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &str) -> Location {
        Location::Folder(path.into())
    }

    fn labels(crumbs: &[Crumb]) -> Vec<&str> {
        crumbs.iter().map(|crumb| crumb.label.as_str()).collect()
    }

    #[test]
    fn the_path_starts_at_home_inside_it_and_at_the_root_outside() {
        let home = Path::new("/home/me");
        let inside = crumbs(&at("/home/me/Music/Live"), home, Language::En);
        assert_eq!(labels(&inside), ["Home", "Music", "Live"]);
        assert_eq!(inside[0].location, at("/home/me"));
        assert_eq!(
            labels(&crumbs(&Location::Trash, home, Language::En)),
            ["Trash"]
        );
        assert_eq!(
            labels(&crumbs(&at("/etc/xdg"), home, Language::En)),
            ["/", "etc", "xdg"]
        );
        // A sibling whose name merely starts the same is not inside it.
        assert_eq!(
            labels(&crumbs(&at("/home/meg"), home, Language::En)),
            ["/", "home", "meg"]
        );
        assert_eq!(
            labels(&crumbs(&at("/"), Path::new("/"), Language::En)),
            ["/"]
        );
    }

    #[test]
    fn a_long_path_drops_its_top_and_always_shows_where_it_is() {
        let deep = format!("/{}", ["a-long-folder-name"; 12].join("/"));
        let steps = crumbs(&at(&deep), Path::new("/home/me"), Language::En);
        for width in [300, 620, 900, 1600] {
            let layout = Layout::new(width, 600, ViewMode::List);
            let placed = layout.crumbs(&steps);
            assert_eq!(placed.last().unwrap().0, steps.len() - 1, "at {width}");
            assert!(placed.len() < steps.len());
            let end = placed.last().unwrap().1;
            assert!(end.x + end.width <= layout.buttons()[3].1.x, "at {width}");
        }
    }

    #[test]
    fn names_of_any_width_are_the_same_distance_apart() {
        let mut steps = crumbs(&at("/home/me/iii/WWW"), Path::new("/home/me"), Language::En);
        // The same three letters, and nothing alike in width: what a guess per letter gets wrong.
        for (step, width) in steps.iter_mut().zip([38.0, 9.4, 47.2]) {
            step.width = Some(width);
        }
        let placed = Layout::new(960, 600, ViewMode::List).crumbs(&steps);
        assert_eq!(placed.len(), 3);
        for pair in placed.windows(2) {
            assert_eq!(pair[1].1.x - (pair[0].1.x + pair[0].1.width), CRUMB_GAP);
        }
        for ((_, bounds), step) in placed.iter().zip(&steps) {
            let air = crumb_label(*bounds).width - step.width.unwrap();
            assert!((0.0..1.0).contains(&air), "hugs its name: {air}");
        }
    }

    #[test]
    fn a_long_name_is_whole_wherever_there_is_room_for_it() {
        let mut steps = crumbs(&at("/home/me/long"), Path::new("/home/me"), Language::En);
        steps[0].width = Some(38.0);
        steps[1].width = Some(420.0);
        let shown = |width| Layout::new(width, 600, ViewMode::List).crumbs(&steps);
        assert!(crumb_label(shown(1600).last().unwrap().1).width >= 420.0);
        let narrow = shown(700);
        assert_eq!(narrow.len(), 1, "only where the window is");
        assert!(crumb_label(narrow[0].1).width < 420.0);
    }

    #[test]
    fn nothing_in_the_toolbar_overlaps_down_to_the_smallest_window() {
        for width in [super::super::MIN_SIZE.0, 620, 960, 2560] {
            let layout = Layout::new(width, 600, ViewMode::Grid);
            let mut bounds: Vec<Rect> = layout.buttons().map(|(_, bounds)| bounds).into();
            bounds.push(layout.filter().bounds);
            for (index, left) in bounds.iter().enumerate() {
                assert!(left.x >= 0.0 && left.x + left.width <= width as f32);
                for right in &bounds[index + 1..] {
                    assert!(
                        left.x + left.width <= right.x || right.x + right.width <= left.x,
                        "{left:?} and {right:?} at {width}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_press_finds_the_entry_drawn_under_it_in_both_views() {
        for view in [ViewMode::List, ViewMode::Grid] {
            let layout = Layout::new(960, 620, view);
            let scroll = 2;
            for (slot, index) in layout.grid.visible(500, scroll).enumerate() {
                let bounds = layout.slot(slot);
                assert!(bounds.y + bounds.height <= layout.status.y + 0.5);
                let middle = (
                    bounds.x + bounds.width * 0.5,
                    bounds.y + bounds.height * 0.5,
                );
                let hit = |previewing| layout.hit(middle, &[], &[], 500, scroll, previewing);
                assert_eq!(hit(false), Some(Target::Entry(index)));
                assert_eq!(hit(true), None, "a preview covers the listing");
            }
        }
    }

    #[test]
    fn a_full_folder_still_has_somewhere_to_press_that_is_not_an_entry() {
        let hit = |layout: &Layout, point| layout.hit(point, &[], &[], 500, 0, false);
        let list = Layout::new(960, 620, ViewMode::List);
        let (above, below) = (list.plate(3), list.plate(4));
        assert_eq!(below.y - (above.y + above.height), ROW_GAP * 2.0);
        let between = (above.x + 50.0, above.y + above.height + ROW_GAP);
        assert!(list.in_listing(between.0, between.1));
        assert_eq!(hit(&list, between), None);
        assert_eq!(
            above.width,
            list.header.unwrap().width,
            "all the way across"
        );

        let grid = Layout::new(960, 620, ViewMode::Grid);
        let (left, right) = (grid.plate(0), grid.plate(1));
        assert_eq!(right.x - (left.x + left.width), TILE_GAP * 2.0);
        let between = (left.x + left.width + TILE_GAP, left.y + 20.0);
        assert!(grid.in_listing(between.0, between.1));
        assert_eq!(hit(&grid, between), None);
        // Right up to the edge of what lights up, it is the entry.
        let edge = (left.x + left.width - 0.5, left.y + 20.0);
        assert_eq!(hit(&grid, edge), Some(Target::Entry(0)));
        let (picture, label) = tile(left);
        for inside in [picture, label] {
            assert!(left.contains(inside.x, inside.y));
            assert!(inside.y + inside.height <= left.y + left.height);
        }
    }

    #[test]
    fn a_dragged_box_picks_what_it_touches_however_far_it_is_scrolled() {
        for view in [ViewMode::List, ViewMode::Grid] {
            let layout = Layout::new(960, 620, view);
            let scroll = 3;
            let columns = layout.grid.columns;
            let slot = layout.slot(columns);
            let corner = layout.in_content((slot.x + 4.0, slot.y + 4.0), scroll);
            let height = layout.row_height() + TILE_GAP * 2.0;
            let content = Rect::new(corner.0, corner.1, 10.0, height);
            let first = (scroll + 1) * columns;
            assert_eq!(layout.touched(content, 500), [first, first + columns]);
            assert_eq!(layout.touched(content, first + 1), [first]);
            assert!(layout.touched(content, 0).is_empty());
            let drawn = layout.on_screen(content, scroll);
            assert_eq!((drawn.x, drawn.y), (slot.x + 4.0, slot.y + 4.0));
            assert_eq!(layout.on_screen(content, 400).height, 0.0, "scrolled away");
        }
    }

    #[test]
    fn a_window_with_no_room_still_has_a_grid() {
        let layout = Layout::new(0, 0, ViewMode::Grid);
        assert_eq!(layout.grid.capacity(), 1);
        assert_eq!(layout.sidebar, None);
        let home = crate::platform::places::Place {
            kind: crate::platform::places::PlaceKind::Home,
            location: at("/home/me"),
        };
        let rows = super::super::sidebar::rows(&[home], &[], &[]);
        assert!(layout.places(&rows).is_empty());
    }

    #[test]
    fn a_picture_keeps_its_proportions_and_its_size_when_it_fits() {
        let bounds = Rect::new(10.0, 10.0, 100.0, 50.0);
        assert_eq!(
            contained(bounds, (400.0, 100.0)),
            Rect::new(10.0, 22.5, 100.0, 25.0)
        );
        assert_eq!(
            contained(bounds, (20.0, 10.0)),
            Rect::new(50.0, 30.0, 20.0, 10.0)
        );
    }

    #[test]
    fn a_drive_is_let_go_from_the_end_of_its_row_and_opened_from_the_rest() {
        let layout = Layout::new(960, 600, ViewMode::Grid);
        let drive = crate::platform::drives::Drive {
            id: crate::platform::drives::DriveId::for_test(1),
            name: "USB".into(),
            mounted: Some("/run/media/me/usb".into()),
            ejectable: true,
        };
        let mut rows = super::super::sidebar::rows(&[], &[drive], &[]);
        let bounds = layout.places(&rows)[0];
        let button = eject(bounds);
        let at = |rows: &[Row], x| layout.hit((x, button.y + 5.0), &[], rows, 0, 0, false);
        assert_eq!(at(&rows, button.x + 5.0), Some(Target::Eject(0)));
        assert_eq!(at(&rows, bounds.x + 5.0), Some(Target::Place(0)));
        rows[0].busy = true;
        assert_eq!(at(&rows, button.x + 5.0), None);
        assert_eq!(at(&rows, bounds.x + 5.0), None);
        rows[0] = Row {
            busy: false,
            eject: None,
            ..rows[0].clone()
        };
        assert_eq!(at(&rows, button.x + 5.0), Some(Target::Place(0)));
    }

    #[test]
    fn each_group_is_named_once_over_its_first_row_and_only_if_it_has_one() {
        let row = |kind| Row {
            kind,
            name: None,
            leads: super::super::sidebar::Leads::To(Location::Trash),
            eject: None,
            busy: false,
        };
        use crate::platform::places::PlaceKind::{Drive, Home, Trash};
        let layout = Layout::new(960, 600, ViewMode::Grid);
        let rows = [Home, Trash, Drive, Drive].map(row);
        let (sections, places) = (layout.sections(&rows), layout.places(&rows));
        let names: Vec<Section> = sections.iter().map(|(section, _)| *section).collect();
        assert_eq!(names, [Section::Places, Section::Devices]);
        assert_eq!(places.len(), 4);
        let heading = sections[1].1;
        assert_eq!(heading.y, places[1].y + places[1].height);
        assert_eq!(places[2].y, heading.y + heading.height);
        let on_heading = (heading.x + 20.0, heading.y + 10.0);
        assert_eq!(layout.hit(on_heading, &[], &rows, 0, 0, false), None);
        assert_eq!(layout.sections(&rows[..2]).len(), 1);

        // Too short for the drives: neither they nor their name.
        let short = Layout::new(960, 120, ViewMode::Grid);
        assert_eq!(short.places(&rows).len(), 2);
        assert_eq!(short.sections(&rows).len(), 1);
    }
}
