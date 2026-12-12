//! Direct local wallpaper gallery.

use crate::platform::directory_watch::{DirectoryWatcher, RefreshDebounce};
use crate::platform::icon::IconPixels;
use crate::platform::wallpaper::{
    Entry, GalleryUpdate, GalleryWorker, ImageFormat, PAGE_SIZE, WallpaperDirectory, applied,
    spawn_detached, wallpaper_directory,
};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::editor;
use crate::runtime::overlay::{
    FeatureSources, OverlayClipboardCompletion, OverlayClipboardIntent, OverlayEffect,
    OverlayFeature, OverlayImage, OverlayScene, OverlaySession, OverlayText, PointerButton,
    PointerCursor, SessionInputEvent, TextCursorMapFeedback, TextLineMetricsFeedback,
};
use crate::shared::ui::role;
use crate::shared::ui::{
    Border, Color, CornerRadii, EditAction, Field, FieldLead, FontStack, GridWindow, LineMetrics,
    Modal, Rect, RoundedRect, TextAlignment, TextConstraint, TextCursorMap, TextInput,
    TextOverflow, TextStyle, field,
};
use std::collections::HashMap;
use std::os::fd::RawFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

const COLUMNS: usize = 4;
const ROWS: usize = 3;
const MIN_CARD_WIDTH: f32 = 120.0;
const OUTPUT_MARGIN: f32 = 8.0;
const DIRECTORY_REFRESH_DELAY: Duration = Duration::from_millis(100);

/// One thumbnail, at the aspect ratio a monitor has. The label sits under it rather than over it:
/// a filename burned into the corner of a picture obscures the one thing the card is for.
const CARD_WIDTH: f32 = 160.0;
const THUMBNAIL_HEIGHT: f32 = 90.0;
const CARD_LABEL_HEIGHT: f32 = 20.0;
const CARD_LABEL_SIZE: f32 = 14.0;
/// Between the thumbnail and its label, and again between one card and the next. One distance, so
/// a card is no further from its own name than it is from its neighbour.
const CARD_GAP: f32 = 6.0;
const CARD_HEIGHT: f32 = THUMBNAIL_HEIGHT + CARD_GAP + CARD_LABEL_HEIGHT;
const CELL_WIDTH: f32 = CARD_WIDTH + CARD_GAP;
const CELL_HEIGHT: f32 = CARD_HEIGHT + CARD_GAP;
/// A picture, not a surface — so it rounds on the step the shell's other contents use rather than
/// on the panel's own. Its selection outline shares the radius, being drawn on the same rect.
const CARD_RADIUS: f32 = Theme::DEFAULT.metrics.radius.lg;

const PANEL_PADDING: f32 = 12.0;
/// As many cells as there are, less the gap the last one does not need.
///
/// A grid of four cards has three gaps in it, not four. Counted as four whole cells, the panel
/// came out one gap wider than its cards, and since the cards start at the left padding the slack
/// all landed on the right: twelve pixels of padding on one side and eighteen on the other, top
/// and bottom the same.
const GRID_WIDTH: f32 = COLUMNS as f32 * CELL_WIDTH - CARD_GAP;
const GRID_HEIGHT: f32 = ROWS as f32 * CELL_HEIGHT - CARD_GAP;
/// The search field, and the height of the chips beside it — a filter is as tall as the thing it
/// filters, so the row reads as one control rather than as a field with buttons stuck on.
const FIELD_HEIGHT: f32 = field::HEIGHT;
/// Between the top row and the grid under it.
const ROW_GAP: f32 = 12.0;
const PANEL_WIDTH: f32 = GRID_WIDTH + PANEL_PADDING * 2.0;
const PANEL_HEIGHT: f32 = PANEL_PADDING + FIELD_HEIGHT + ROW_GAP + GRID_HEIGHT + PANEL_PADDING;
/// The gallery is a panel like any other, so it rounds like one. It used to carry a rounding of
/// its own, which made it the odd window out on a screen where every other surface agreed.
const PANEL_RADIUS: f32 = Theme::DEFAULT.metrics.radius.xl;

/// A format chip. Square, and as tall as the field it sits beside.
const CHIP_SIZE: f32 = FIELD_HEIGHT;
const CHIP_RADIUS: f32 = Theme::DEFAULT.metrics.radius.lg;
const CHIP_GAP: f32 = 12.0;
/// The mark inside a chip. Larger than any text in the panel, because it is the whole content of
/// a square control rather than a word sharing a line with others.
const CHIP_GLYPH_SIZE: f32 = Theme::DEFAULT.metrics.typography.glyph.md;

use crate::platform::preferences;
use crate::theme::{Palette, Theme};

/// Every colour this panel draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is chosen at run time now. Each
/// drawing function still reads a named field, exactly as it read a named constant before.
#[derive(Debug, Clone, Copy)]
struct Colors {
    panel: Color,
    accent: Color,
    /// The pointer's own hue, and deliberately not a dimmer accent: hovering the card that is
    /// already picked has to change something, and one tone at two strengths cannot say which
    /// of the two states you are looking at.
    hover: Color,
    /// The wallpaper actually on the screen right now. Its own hue again, because "the one I am
    /// pointing at", "the one I have moved to" and "the one already in use" are three different
    /// facts and a gallery that told them apart by brightness alone would tell them apart badly.
    applied: Color,
    card: Color,
    /// The search field and the chips behind it. The same rung as a card, because all three are
    /// wells cut into the panel rather than things sitting on top of it.
    field: Color,
    text: Color,
    /// The placeholder, and the magnifier beside it. A magnifier labels the field rather than
    /// acting in it, so it wears the same quiet tone the prompt does.
    placeholder: Color,
    /// A mark sitting on an accent fill. Its own role rather than the panel's colour, which only
    /// happens to be the same shade in the dark palettes and is a surface everywhere.
    on_accent: Color,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: role::panel_plate(palette),
            accent: palette.primary,
            hover: role::under_pointer(palette),
            applied: palette.info,
            card: palette.surface,
            field: palette.surface,
            text: palette.text,
            placeholder: palette.text_muted,
            on_accent: role::on_accent_fill(palette),
        }
    }
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    let mut feature = WallpaperFeature::new(wallpaper_directory()?)?;
    feature.language = preferences::session_config().language();
    OverlaySession::with_control(feature, control).run()
}

struct WallpaperFeature {
    /// Resolved once, when the overlay starts. An overlay is a short-lived process, so there is
    /// nothing to re-read: it opens, is looked at, and exits.
    theme: Theme,
    language: crate::shared::i18n::Language,
    wallpaper_directory: WallpaperDirectory,
    entries: Option<Result<Vec<Entry>, String>>,
    /// What the filter admits, which is what every index in this feature refers to.
    visible: Vec<Entry>,
    /// Which formats the chips currently admit. Empty means every one of them: a filter row with
    /// nothing pressed is not a filter that excludes everything, it is one nobody has used yet.
    formats: Vec<ImageFormat>,
    /// The wallpaper already in use, read once when the overlay opens and named the way the
    /// gallery lists it. A gallery that could not say which one is current makes you remember
    /// it, which is the thing a gallery is for.
    applied: Option<std::path::PathBuf>,
    /// What has been typed into the search field. Narrows the gallery by filename, alongside the
    /// format chips rather than instead of them — the two are different questions about the same
    /// set, and answering one should not discard the other.
    query: TextInput,
    /// Renderer-derived measurements for the field's own line, and the map from caret position to
    /// an x offset within it. Both arrive as feedback after a frame is shaped, so both are absent
    /// until the panel has been drawn once.
    search_line_metrics: Option<LineMetrics>,
    /// What the pointer is doing to the search field. The panel already shows a beam over it,
    /// which is a promise that a press there edits text; this is what keeps it.
    pointer_edit: editor::EditorPointer,
    search_cursor_map: Option<TextCursorMap>,
    selected: usize,
    hovered: Option<usize>,
    /// Which chip the pointer is over. Separate from `hovered`, because a chip and a card are
    /// different things at the same position in different rows, and one `Option<usize>` holding
    /// either would have to be asked which kind it meant every time it was read.
    hovered_chip: Option<usize>,
    /// The first row of the grid on screen. A row rather than a page, so a wheel notch moves the
    /// gallery by one line of pictures instead of replacing everything at once.
    scroll: usize,
    width: i32,
    height: i32,
    directory_watcher: DirectoryWatcher,
    refresh: RefreshDebounce,
    clock_started: Instant,
    gallery_worker: GalleryWorker,
    thumbnails: HashMap<std::path::PathBuf, Arc<IconPixels>>,
    /// The size every cached thumbnail was decoded at. A cache decoded at another size is no
    /// cache at all — each kept picture would draw stretched — so a resize empties it, and
    /// nothing else does.
    thumbnail_dims: Option<(u32, u32)>,
    thumbnail_generation: u64,
    thumbnails_pending: usize,
    discovery_generation: u64,
    discovery_pending: bool,
    selection_started: bool,
    /// Where the pointer last was, kept for the cursor shape: the search field is not a hover
    /// state anything else tracks, and the beam has to know whether the pointer sits in it.
    pointer: (f32, f32),
    pending_clipboard: Option<OverlayClipboardIntent>,
    focus: FocusArea,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusArea {
    Field,
    Grid,
}

impl WallpaperFeature {
    /// The gallery dressed in whatever theme is in force.
    fn new(wallpaper_directory: WallpaperDirectory) -> Result<Self, String> {
        Self::wearing(wallpaper_directory, preferences::current_theme())
    }

    /// The gallery dressed in a named theme.
    ///
    /// Reading the choice and building the panel are separate so that what a test asserts about
    /// colour is decided by the test rather than by whichever theme the machine running it
    /// happens to have selected.
    fn wearing(wallpaper_directory: WallpaperDirectory, theme: Theme) -> Result<Self, String> {
        let directory_watcher = DirectoryWatcher::open(wallpaper_directory.as_path())?;
        let gallery_worker = GalleryWorker::start(wallpaper_directory.clone())?;
        Ok(Self {
            theme,
            language: crate::shared::i18n::Language::En,
            wallpaper_directory,
            entries: None,
            visible: Vec::new(),
            formats: Vec::new(),
            applied: applied(),
            query: TextInput::default(),
            search_line_metrics: None,
            pointer_edit: editor::EditorPointer::default(),
            search_cursor_map: None,
            selected: 0,
            hovered: None,
            hovered_chip: None,
            scroll: 0,
            width: 0,
            height: 0,
            directory_watcher,
            refresh: RefreshDebounce::default(),
            clock_started: Instant::now(),
            gallery_worker,
            thumbnails: HashMap::new(),
            thumbnail_dims: None,
            thumbnail_generation: 0,
            thumbnails_pending: 0,
            discovery_generation: 0,
            discovery_pending: true,
            selection_started: false,
            pointer: (-1.0, -1.0),
            pending_clipboard: None,
            focus: FocusArea::Field,
        })
    }

    /// The entries the gallery is currently showing.
    ///
    /// The filtered view, not the discovery result. Every index in this feature — the selection,
    /// the page, a card hit — means a position in what is on screen, so narrowing the view here
    /// is what keeps all of them agreeing without any of them learning about filtering.
    fn entries(&self) -> &[Entry] {
        &self.visible
    }

    /// Everything discovery found, whatever the filter admits.
    fn discovered(&self) -> &[Entry] {
        self.entries
            .as_ref()
            .and_then(|entries| entries.as_ref().ok())
            .map_or(&[], Vec::as_slice)
    }

    /// Which formats the discovered set actually contains, in a stable order.
    ///
    /// Derived rather than fixed, so the chips offer only what this user has. A filter for a
    /// format with nothing behind it is a control that can only ever empty the gallery.
    fn available_formats(&self) -> Vec<ImageFormat> {
        let mut formats: Vec<ImageFormat> = Vec::new();
        for entry in self.discovered() {
            if !formats.contains(&entry.format) {
                formats.push(entry.format);
            }
        }
        formats.sort_by_key(|format| format.label());
        formats
    }

    /// The chips this gallery offers: one per format present, and none at all when there is only
    /// one — a lone chip could say nothing the gallery is not already showing.
    fn chips(&self) -> Vec<ImageFormat> {
        let formats = self.available_formats();
        if formats.len() > 1 {
            formats
        } else {
            Vec::new()
        }
    }

    /// Takes a discovery result and narrows it to what the filter admits.
    ///
    /// The only way `entries` is set. Assigning it without refiltering would leave the visible
    /// set empty while the gallery believed it had wallpapers — which is exactly what happened
    /// the first time this was two steps.
    fn adopt_entries(&mut self, entries: Result<Vec<Entry>, String>) -> bool {
        if entries.is_err() && matches!(self.entries, Some(Ok(_))) {
            return false;
        }
        self.entries = Some(entries);
        self.refilter();
        true
    }

    /// Rebuilds the visible set and puts the selection somewhere valid inside it.
    fn refilter(&mut self) {
        let formats = self.formats.clone();
        // Lower-cased once rather than per entry: the query changes on a keystroke and the
        // gallery on a directory scan, so this runs against thousands of names at a time.
        let needle = self.query.text().to_lowercase();
        let previous = self
            .visible
            .get(self.selected)
            .map(|entry| entry.path.clone());
        self.visible = self
            .discovered()
            .iter()
            .filter(|entry| formats.is_empty() || formats.contains(&entry.format))
            .filter(|entry| needle.is_empty() || matches_query(entry, &needle))
            .cloned()
            .collect();
        // The same wallpaper stays selected when it survives the change. Narrowing a gallery
        // should not quietly move what you were about to pick.
        let previous_index = self.selected;
        self.selected = previous
            .and_then(|path| self.visible.iter().position(|entry| entry.path == path))
            .unwrap_or_else(|| previous_index.min(self.visible.len().saturating_sub(1)));
        self.scroll = self.layout().window.reveal(0, self.selected);
        self.hovered = None;
    }

    /// The shell's field, placed in the row the chips left it: the gallery decides how wide it is
    /// and the shared definition decides everything else about it.
    fn search_layout(&self, layout: &GalleryLayout) -> Field {
        Field::new(layout.search_field(self.chips().len()), FieldLead::Icon)
            .focused(self.focus == FocusArea::Field)
    }

    /// Which offset in the query a pointer here lands on, or nothing when it is not in the field.
    fn text_boundary(&self, x: i32, y: i32) -> Option<usize> {
        let layout = self.layout();
        let metrics = self.search_line_metrics?;
        editor::text_boundary(
            layout.search_field(self.chips().len()),
            self.search_layout(&layout).viewport(metrics),
            &self.query,
            self.search_cursor_map.as_ref(),
            (x, y),
        )
    }

    /// Draws the search field: its well, its magnifier, and either the prompt or what was typed.
    ///
    /// The caret rides the measured text rather than an assumed advance, which is why this needs
    /// the cursor map fed back from the last frame. Before that arrives the field still draws —
    /// with no caret — instead of leaving a hole where the control should be.
    fn append_search_field(
        &self,
        scene: &mut OverlayScene,
        layout: &GalleryLayout,
        caret_visible: bool,
        colors: Colors,
    ) {
        let input = self.search_layout(layout);
        scene.shapes.push(input.rounded_rect(&self.theme.palette));
        scene.text.push(OverlayText::new(
            "\u{f002}",
            input
                .icon_origin()
                .expect("the gallery's field keeps a slot for its magnifier"),
            TextStyle::new(FontStack::SYMBOLS, field::ICON_SIZE, colors.placeholder),
        ));

        let Some(metrics) = self.search_line_metrics else {
            return;
        };
        editor::compose(
            scene,
            editor::Editor {
                viewport: input.viewport(metrics),
                query: &self.query,
                cursor_map: self.search_cursor_map.as_ref(),
                caret_visible,
                placeholder: crate::shared::i18n::tr(self.language, "Search..."),
                size: field::TEXT_SIZE,
                colors: editor::EditorColors {
                    text: colors.text,
                    placeholder: colors.placeholder,
                    selection: colors.accent,
                    selected_text: colors.on_accent,
                    caret: colors.text,
                },
            },
        );
    }

    /// Appends what was typed and narrows the gallery to match.
    fn type_into_query(&mut self, text: &str) -> OverlayEffect {
        if !self.query.insert(text) {
            return OverlayEffect::None;
        }
        self.requery()
    }

    /// Applies one edit to the query and narrows the gallery to match.
    /// One key, given to the field first and to the gallery when the field had no use for it.
    fn edit_with_key(&mut self, input: &KeyInput) -> OverlayEffect {
        let revision = self.query.revision();
        let outcome = editor::edit(
            &mut self.query,
            self.search_cursor_map.as_ref(),
            input,
            editor::EditPolicy::FULL,
        );
        match outcome {
            editor::EditOutcome::Edited => {
                if self.query.revision() == revision {
                    OverlayEffect::Redraw
                } else {
                    self.requery()
                }
            }
            editor::EditOutcome::Took => OverlayEffect::None,
            editor::EditOutcome::Copy { text, cut } => {
                self.pending_clipboard = Some(OverlayClipboardIntent::Write { text, cut });
                OverlayEffect::None
            }
            editor::EditOutcome::Paste => {
                self.pending_clipboard = Some(OverlayClipboardIntent::Read);
                OverlayEffect::None
            }
            // The field had nothing to do with it, so the gallery may.
            editor::EditOutcome::Passed => match input {
                KeyInput::Action(KeyAction::Left { .. }) => self.move_selection(Direction::Left),
                KeyInput::Action(KeyAction::Right { .. }) => self.move_selection(Direction::Right),
                _ => OverlayEffect::None,
            },
        }
    }

    fn edit_query(&mut self, action: EditAction) -> OverlayEffect {
        let revision = self.query.revision();
        if !self
            .query
            .apply_with_cursor_map(action, self.search_cursor_map.as_ref())
        {
            return OverlayEffect::None;
        }
        if self.query.revision() == revision {
            OverlayEffect::Redraw
        } else {
            self.requery()
        }
    }

    fn close(&mut self) -> OverlayEffect {
        self.query.clear();
        self.pending_clipboard = None;
        OverlayEffect::Dismiss
    }

    /// Rebuilds the visible set after the filter changed, and asks for the thumbnails the new
    /// page needs. The one path for every filter change — a keystroke, a paste, a chip — because
    /// filtering without re-requesting showed cards with nothing in them: the entries at those
    /// slots are not the ones whose pictures were already fetched. The scroll is wherever
    /// `refilter` put it, which is the page holding the surviving selection.
    fn requery(&mut self) -> OverlayEffect {
        self.refilter();
        self.request_visible_thumbnails();
        OverlayEffect::Redraw
    }

    /// Adds a format to what the chips admit, or takes it back out.
    ///
    /// Independent toggles rather than one choice among several: "show me the PNGs and the GIFs"
    /// is a question a person actually has, and a single-choice row cannot ask it. Turning the
    /// last one off returns to showing everything rather than emptying the gallery, since an
    /// empty filter row and an empty gallery would otherwise look identical.
    fn toggle_format(&mut self, format: ImageFormat) -> OverlayEffect {
        if let Some(at) = self.formats.iter().position(|held| *held == format) {
            self.formats.remove(at);
        } else {
            self.formats.push(format);
        }
        self.requery()
    }

    fn layout(&self) -> GalleryLayout {
        let width = if self.width > 0 {
            self.width
        } else {
            PANEL_WIDTH.ceil() as i32 + (OUTPUT_MARGIN * 2.0) as i32
        };
        let height = if self.height > 0 {
            self.height
        } else {
            PANEL_HEIGHT.ceil() as i32 + (OUTPUT_MARGIN * 2.0) as i32
        };
        GalleryLayout::centered(width, height)
    }

    fn select(&mut self, index: usize) -> OverlayEffect {
        let language = self.language;
        self.select_with(index, spawn_detached, |error| {
            crate::platform::error_notification::notify(
                crate::shared::i18n::tr(language, "Wallpaper"),
                error,
            );
        })
    }

    fn select_with(
        &mut self,
        index: usize,
        launch: impl FnOnce(std::path::PathBuf, &std::ffi::OsStr) -> Result<(), String>,
        report: impl FnOnce(&str),
    ) -> OverlayEffect {
        if self.selection_started {
            return OverlayEffect::None;
        }
        // The picture is what is launched; the card's own name goes with it, so a refusal names
        // the card that was chosen rather than the file a link on it resolved to.
        let Some((path, name)) = self
            .entries()
            .get(index)
            .map(|entry| (entry.path.clone(), entry.name().to_owned()))
        else {
            return OverlayEffect::None;
        };
        self.selected = index;
        self.scroll = self.layout().window.reveal(self.scroll, index);
        self.selection_started = true;
        report_selection_result(launch(path, &name), report);
        self.query.clear();
        self.pending_clipboard = None;
        OverlayEffect::Dismiss
    }

    fn move_selection(&mut self, direction: Direction) -> OverlayEffect {
        let layout = self.layout();
        let Some(selected) = move_grid_selection(
            self.selected,
            self.entries().len(),
            layout.window.columns,
            direction,
        ) else {
            return OverlayEffect::None;
        };
        self.selected = selected;
        let scroll = layout.window.reveal(self.scroll, selected);
        if self.scroll != scroll {
            self.scroll = scroll;
            self.request_visible_thumbnails();
        }
        OverlayEffect::Redraw
    }

    fn move_vertical_selection(&mut self, direction: Direction) -> OverlayEffect {
        let focus_changed = self.focus != FocusArea::Grid;
        self.focus = FocusArea::Grid;
        match self.move_selection(direction) {
            OverlayEffect::None if focus_changed => OverlayEffect::Redraw,
            effect => effect,
        }
    }

    /// Scrolls the grid to a given row, clamped to what there is to show.
    ///
    /// The selection stays where it was, even off screen: scrolling is looking, not choosing,
    /// and a wheel nudge that silently re-aimed Enter would apply a wallpaper nobody picked.
    /// The theme chooser already behaves this way; now the two agree.
    fn set_scroll(&mut self, scroll: usize) -> OverlayEffect {
        let scroll = self
            .layout()
            .window
            .clamp_scroll(scroll, self.entries().len());
        if self.scroll == scroll {
            return OverlayEffect::None;
        }
        self.scroll = scroll;
        self.request_visible_thumbnails();
        OverlayEffect::Redraw
    }

    fn request_visible_thumbnails(&mut self) {
        if self.discovery_pending {
            return;
        }
        let layout = self.layout();
        // The picture's own bounds, not the card's. A card is taller than its thumbnail by the
        // label under it, and decoding to that height would stretch every preview.
        let Some((width, height)) = thumbnail_dimensions(layout.thumbnail(0)) else {
            return;
        };
        if self.thumbnail_dims != Some((width, height)) {
            self.thumbnail_dims = Some((width, height));
            self.thumbnails.clear();
        }
        let visible: Vec<_> = layout
            .visible_indices(self.entries().len(), self.scroll)
            .filter_map(|index| {
                let entry = &self.entries()[index];
                // A file past the input limit is never asked for: its read would be refused before
                // a byte of it was decoded, and its card says so instead.
                (entry.format.supports_preview() && !entry.too_large()).then(|| entry.path.clone())
            })
            .collect();
        // Only what the page is missing. Re-requesting what it already shows is what made every
        // keystroke flicker: each kept card's picture was thrown away and decoded again only to
        // arrive at itself.
        let missing: Vec<_> = visible
            .iter()
            .filter(|path| !self.thumbnails.contains_key(*path))
            .cloned()
            .collect();
        // Pictures the page no longer shows go first once the cache outgrows its budget, so what
        // one more letter — or erasing one — brings back is usually still here.
        if self.thumbnails.len() > THUMBNAIL_CACHE_BUDGET {
            let spare: Vec<_> = self
                .thumbnails
                .keys()
                .filter(|path| !visible.contains(*path))
                .take(self.thumbnails.len() - THUMBNAIL_CACHE_BUDGET)
                .cloned()
                .collect();
            for path in spare {
                self.thumbnails.remove(&path);
            }
        }
        if missing.is_empty() {
            self.thumbnails_pending = 0;
            return;
        }
        self.thumbnail_generation = self.thumbnail_generation.saturating_add(1);
        self.thumbnails_pending = missing.len();
        self.gallery_worker.request_thumbnails(
            self.discovery_generation,
            self.thumbnail_generation,
            missing,
            width,
            height,
        );
    }

    fn request_discovery(&mut self) {
        self.discovery_generation = self.discovery_generation.saturating_add(1);
        self.thumbnail_generation = self.thumbnail_generation.saturating_add(1);
        self.thumbnails_pending = 0;
        // A rescan can find the same path holding a different picture, so the cache does not
        // survive it: a name is only a name.
        self.thumbnails.clear();
        self.discovery_pending = true;
        self.gallery_worker
            .request_discovery(self.discovery_generation);
    }

    fn update_hover(&mut self, x: i32, y: i32) -> OverlayEffect {
        self.pointer = (x as f32, y as f32);
        let layout = self.layout();
        let chip = layout.chip_hit(x as f32, y as f32, self.chips().len());
        // A chip and a card can never be under the pointer at once — the header sits above the
        // grid — so whichever answered, the other is cleared rather than left behind.
        let hovered = if chip.is_some() {
            None
        } else {
            layout.card_hit(x as f32, y as f32, self.entries().len(), self.scroll)
        };
        if self.hovered == hovered && self.hovered_chip == chip {
            return OverlayEffect::None;
        }
        self.hovered = hovered;
        self.hovered_chip = chip;
        OverlayEffect::Redraw
    }
}

fn report_selection_result(result: Result<(), String>, report: impl FnOnce(&str)) {
    if let Err(error) = result {
        report(&error);
    }
}

impl OverlayFeature for WallpaperFeature {
    fn prepare_sources(&mut self) -> FeatureSources {
        FeatureSources {
            fds: vec![(self.directory_watcher.fd(), crate::platform::timer::POLLIN)],
            timeout: self.refresh.timeout(self.clock_started.elapsed()),
        }
    }

    fn sources_ready(&mut self, revents: &[i16]) -> OverlayEffect {
        let ready = revents.first().copied().unwrap_or_default();
        let failed = ready
            & (crate::platform::timer::POLLERR
                | crate::platform::timer::POLLHUP
                | crate::platform::timer::POLLNVAL)
            != 0;
        if ready & crate::platform::timer::POLLIN != 0 {
            let decision = self.directory_watcher.drain();
            if decision.rescan {
                self.refresh
                    .hint(self.clock_started.elapsed(), DIRECTORY_REFRESH_DELAY);
            }
        }
        if failed {
            self.directory_watcher.recover();
            self.refresh
                .hint(self.clock_started.elapsed(), DIRECTORY_REFRESH_DELAY);
        }
        if self.refresh.take_due(self.clock_started.elapsed()) {
            self.directory_watcher.recover();
            self.request_discovery();
        }
        OverlayEffect::None
    }

    fn take_clipboard_intent(&mut self) -> Option<OverlayClipboardIntent> {
        self.pending_clipboard.take()
    }

    fn clipboard_completed(&mut self, completion: OverlayClipboardCompletion) -> OverlayEffect {
        match completion {
            OverlayClipboardCompletion::Write {
                cut: true,
                succeeded: true,
            } => self.edit_query(EditAction::Delete { by_word: false }),
            OverlayClipboardCompletion::Read(Some(text)) => self.type_into_query(&text),
            _ => OverlayEffect::None,
        }
    }

    fn resized(&mut self, width: i32, height: i32) {
        if self.width == width && self.height == height {
            return;
        }
        self.width = width;
        self.height = height;
        let window = self.layout().window;
        self.scroll = window
            .reveal(
                window.clamp_scroll(self.scroll, self.entries().len()),
                self.selected,
            )
            .min(window.max_scroll(self.entries().len()));
        if self.entries.is_some() {
            self.request_visible_thumbnails();
        }
    }

    /// Grows once `entries` loads, independent of any resize — the caller must recompute this
    /// after every render, not only after `resized()`, or the panel's later rows go permanently
    /// unclickable once it grows past whatever input region a resize last established.
    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        GalleryLayout::centered(width, height).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        // Every clickable thing shows the pointer — a chip is as pressable as a card — and the
        // search field alone shows the beam, because it is the one place a press edits text.
        if self.hovered.is_some() || self.hovered_chip.is_some() {
            return Some(PointerCursor::Pointer);
        }
        self.layout()
            .search_field(self.chips().len())
            .contains(self.pointer.0, self.pointer.1)
            .then_some(PointerCursor::Text)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::PointerMoved { x, y } => {
                let boundary = self.text_boundary(x, y);
                if self.pointer_edit.moved(&mut self.query, boundary) {
                    return OverlayEffect::Redraw;
                }
                self.update_hover(x, y)
            }
            SessionInputEvent::PointerLeft => {
                self.pointer = (-1.0, -1.0);
                if self.hovered.take().is_some() | self.hovered_chip.take().is_some() {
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
            } => {
                // A press in the field is a text gesture and nothing else. Checked first so one
                // that started there cannot also be read as picking whatever is behind it.
                if let Some(at) = self.text_boundary(x, y) {
                    let focus_changed = self.focus != FocusArea::Field;
                    self.focus = FocusArea::Field;
                    let cursor_map = self.search_cursor_map.take();
                    let changed = self.pointer_edit.pressed(
                        &mut self.query,
                        cursor_map.as_ref(),
                        at,
                        time_millis,
                        x,
                        y,
                    );
                    self.search_cursor_map = cursor_map;
                    return if changed || focus_changed {
                        OverlayEffect::Redraw
                    } else {
                        OverlayEffect::None
                    };
                }
                self.pointer_edit.cancel();
                let layout = self.layout();
                if !layout.panel.contains(x as f32, y as f32) {
                    return OverlayEffect::Dismiss;
                }
                // Chips first: they sit above the cards, so the order only starts to matter if
                // the header ever grows down into the grid.
                let chips = self.chips();
                if let Some(chip) = layout.chip_hit(x as f32, y as f32, chips.len()) {
                    return self.toggle_format(chips[chip]);
                }
                layout
                    .card_hit(x as f32, y as f32, self.entries().len(), self.scroll)
                    .map_or(OverlayEffect::None, |index| {
                        self.focus = FocusArea::Grid;
                        self.select(index)
                    })
            }
            // Letting go is what ends a text drag. Without this, one press in the field leaves
            // the gesture live, and every later movement over the text keeps extending the
            // selection with no button held.
            SessionInputEvent::PointerReleased {
                button: PointerButton::Left,
                ..
            } => {
                self.pointer_edit.released();
                OverlayEffect::None
            }
            SessionInputEvent::PointerScrolled { rows } if rows != 0 => {
                self.set_scroll(self.scroll.saturating_add_signed(rows as isize))
            }
            SessionInputEvent::Key { input, .. } => match input {
                KeyInput::Action(KeyAction::Dismiss) => self.close(),
                KeyInput::Action(KeyAction::Tab | KeyAction::Backtab) => {
                    self.focus = match self.focus {
                        FocusArea::Field => FocusArea::Grid,
                        FocusArea::Grid => FocusArea::Field,
                    };
                    OverlayEffect::Redraw
                }
                KeyInput::Text(text) | KeyInput::ComposedText(text)
                    if self.focus == FocusArea::Grid && text == " " =>
                {
                    self.select(self.selected)
                }
                KeyInput::Text(_) | KeyInput::ComposedText(_) if self.focus == FocusArea::Grid => {
                    OverlayEffect::None
                }
                KeyInput::Action(KeyAction::Activate) => self.select(self.selected),
                KeyInput::Action(KeyAction::Left { .. }) if self.focus == FocusArea::Grid => {
                    self.move_selection(Direction::Left)
                }
                KeyInput::Action(KeyAction::Right { .. }) if self.focus == FocusArea::Grid => {
                    self.move_selection(Direction::Right)
                }
                KeyInput::Action(KeyAction::Up) => self.move_vertical_selection(Direction::Up),
                KeyInput::Action(KeyAction::Down) => self.move_vertical_selection(Direction::Down),
                input if self.focus == FocusArea::Field => self.edit_with_key(&input),
                _ => OverlayEffect::None,
            },
            _ => OverlayEffect::None,
        }
    }

    fn text_line_metrics_feedback(&mut self, feedback: TextLineMetricsFeedback) {
        self.search_line_metrics = Some(feedback.metrics);
    }

    fn text_cursor_map_feedback(&mut self, feedback: TextCursorMapFeedback) {
        self.search_cursor_map = Some(feedback.into_cursor_map());
    }

    fn scene(&self, width: i32, height: i32, caret_visible: bool) -> OverlayScene {
        let layout = GalleryLayout::centered(width, height);
        let colors = Colors::resolve(&self.theme.palette);
        let mut scene = OverlayScene {
            shapes: vec![
                // Under the panel and before anything else: the wash is what parts a floating
                // panel from the desktop behind it, and it dims in the shell's one scrim role
                // rather than in one of its own.
                Modal::backdrop(
                    Rect::new(0.0, 0.0, width as f32, height as f32),
                    &self.theme.palette,
                ),
                RoundedRect {
                    bounds: layout.panel,
                    radii: CornerRadii::all(PANEL_RADIUS),
                    fill: colors.panel,
                    // No outline. The panel is the deepest surface in the shell and sits on the
                    // wallpaper it is there to change; depth is what tells it from what is behind
                    // it.
                    border: None,
                    softness: 0.85,
                    clip: None,
                },
            ],
            ..OverlayScene::default()
        };
        match &self.entries {
            None => {
                for slot in 0..layout.window.capacity() {
                    append_card(
                        &mut scene,
                        layout.thumbnail(slot),
                        false,
                        false,
                        false,
                        colors,
                    );
                }
                scene.text.push(message(
                    crate::shared::i18n::tr(self.language, "Loading wallpapers..."),
                    layout.panel,
                    colors,
                ));
            }
            Some(Err(error)) => scene.text.push(message(error, layout.panel, colors)),
            Some(Ok(entries)) if entries.is_empty() => scene.text.push(message(
                &crate::shared::i18n::format_no_wallpapers_in(
                    self.language,
                    &self.wallpaper_directory.as_path().display().to_string(),
                ),
                layout.panel,
                colors,
            )),
            // Discovery found wallpapers but the filter admits none. Said out loud, because a
            // silent empty grid under a search field reads as a broken gallery, not a narrow one.
            Some(Ok(_)) if self.visible.is_empty() => {
                scene.text.push(message(
                    crate::shared::i18n::tr(self.language, "No Wallpapers"),
                    layout.panel,
                    colors,
                ));
            }
            // The FILTERED view, never the discovery result: hover, the selection, the page, and
            // the requested thumbnails all index into `visible`, and a grid drawn from anything
            // else shows cards the input paths no longer mean — which is exactly what happened
            // when this destructured the discovery list.
            Some(Ok(_)) => {
                for (slot, index) in layout
                    .visible_indices(self.visible.len(), self.scroll)
                    .enumerate()
                {
                    let bounds = layout.thumbnail(slot);
                    let selected = index == self.selected;
                    let hovered = self.hovered == Some(index);
                    let entry = &self.visible[index];
                    let applied = self.applied.as_deref() == Some(entry.path.as_path());
                    append_card(&mut scene, bounds, selected, hovered, applied, colors);
                    // Said on the card rather than left blank: no picture will ever arrive for
                    // it, and a blank card reads as one still loading.
                    if entry.too_large() {
                        scene.text.push(message(
                            crate::shared::i18n::tr(self.language, TOO_LARGE),
                            bounds,
                            colors,
                        ));
                    } else if entry.format.supports_preview()
                        && let Some(pixels) = self.thumbnails.get(&entry.path)
                    {
                        scene.images.push(OverlayImage {
                            source: entry.path.clone(),
                            pixels: Some(Arc::clone(pixels)),
                            bounds,
                            corner_radius: CARD_RADIUS,
                            opacity: 1.0,
                        });
                    }
                    // The filename, under its picture. Elided in the middle rather than at the
                    // end: wallpapers are named by a numeric id and an extension, and cutting the
                    // tail off would take the one part that says what kind of file it is.
                    let label = layout.label(slot);
                    scene.text.push(OverlayText {
                        content: card_name(entry),
                        baseline: (label.x, label.y + CARD_LABEL_HEIGHT * 0.5 + 5.0),
                        style: TextStyle::new(FontStack::UI, CARD_LABEL_SIZE, colors.text),
                        constraint: Some(TextConstraint {
                            maximum_width: label.width,
                            maximum_lines: 1,
                            alignment: TextAlignment::Center,
                            overflow: TextOverflow::MiddleEllipsis,
                        }),
                        tints: Vec::new(),
                    });
                }
            }
        }
        self.append_search_field(&mut scene, &layout, caret_visible, colors);
        // The chips last, so they draw over anything a full page of cards reached into.
        let chips = self.chips();
        for (index, format) in chips.iter().copied().enumerate() {
            let bounds = layout.chip(index, chips.len());
            let glyph_size = CHIP_GLYPH_SIZE.min(bounds.width * 0.65);
            let active = self.formats.contains(&format);
            // Hover outranks the pressed state here for the same reason it does on a card: the
            // pointer is the more recent statement, and a chip that ignored it would read as
            // something you cannot press again to turn off.
            let hovered = self.hovered_chip == Some(index);
            scene.shapes.push(RoundedRect {
                bounds,
                radii: CornerRadii::all(CHIP_RADIUS),
                fill: if hovered {
                    colors.hover
                } else if active {
                    colors.accent
                } else {
                    colors.field
                },
                border: None,
                softness: 0.85,
                clip: None,
            });
            scene.text.push(OverlayText {
                content: format.glyph().to_owned(),
                baseline: (bounds.x, bounds.y + bounds.height * 0.5 + glyph_size * 0.35),
                style: TextStyle::new(
                    FontStack::SYMBOLS,
                    glyph_size,
                    if hovered || active {
                        colors.on_accent
                    } else {
                        colors.text
                    },
                ),
                constraint: Some(TextConstraint {
                    maximum_width: bounds.width,
                    maximum_lines: 1,
                    alignment: TextAlignment::Center,
                    overflow: TextOverflow::Clip,
                }),
                tints: Vec::new(),
            });
        }
        scene
    }

    fn background_fd(&self) -> Option<RawFd> {
        (self.discovery_pending || self.thumbnails_pending > 0).then(|| self.gallery_worker.fd())
    }

    fn background_ready(&mut self) -> OverlayEffect {
        let mut redraw = false;
        for update in self.gallery_worker.drain() {
            match update {
                GalleryUpdate::Discovered {
                    generation,
                    entries,
                } if discovery_result_is_current(generation, self.discovery_generation) => {
                    self.discovery_pending = false;
                    if self.adopt_entries(entries) {
                        self.request_visible_thumbnails();
                    }
                    redraw = true;
                }
                GalleryUpdate::Discovered { .. } => {}
                GalleryUpdate::Thumbnail {
                    discovery_generation,
                    generation,
                    path,
                    pixels,
                } if thumbnail_result_is_current(
                    discovery_generation,
                    self.discovery_generation,
                    generation,
                    self.thumbnail_generation,
                ) =>
                {
                    self.thumbnails_pending = self.thumbnails_pending.saturating_sub(1);
                    if let Ok(pixels) = pixels {
                        self.thumbnails.insert(path, Arc::new(pixels));
                    }
                    self.gallery_worker.thumbnail_delivered(generation);
                    redraw = true;
                }
                GalleryUpdate::Thumbnail { .. } => {}
            }
        }
        if redraw {
            OverlayEffect::Redraw
        } else {
            OverlayEffect::None
        }
    }
}

fn append_card(
    scene: &mut OverlayScene,
    bounds: Rect,
    selected: bool,
    hovered: bool,
    applied: bool,
    colors: Colors,
) {
    scene.shapes.push(card_shape(bounds, colors));
    if let Some(outline) = card_outline(bounds, selected, hovered, applied, colors) {
        scene.overlays.push(outline);
    }
}

fn card_shape(bounds: Rect, colors: Colors) -> RoundedRect {
    RoundedRect {
        bounds,
        radii: CornerRadii::all(CARD_RADIUS),
        fill: colors.card,
        border: None,
        softness: 0.85,
        clip: None,
    }
}

fn card_outline(
    bounds: Rect,
    selected: bool,
    hovered: bool,
    applied: bool,
    colors: Colors,
) -> Option<RoundedRect> {
    // Three states, ranked by how recent the statement is. The pointer is now, the selection is
    // this session, and the applied wallpaper is whatever was decided last time — so hovering a
    // card always says something, even when that card is both picked and already in use.
    let color = if hovered {
        colors.hover
    } else if selected {
        colors.accent
    } else if applied {
        colors.applied
    } else {
        return None;
    };
    Some(RoundedRect {
        bounds,
        radii: CornerRadii::all(CARD_RADIUS),
        fill: Color::TRANSPARENT,
        border: Some(Border { width: 2.0, color }),
        softness: 0.85,
        clip: None,
    })
}

fn thumbnail_dimensions(bounds: Rect) -> Option<(u32, u32)> {
    if !bounds.width.is_finite()
        || !bounds.height.is_finite()
        || bounds.width <= 0.0
        || bounds.height <= 0.0
    {
        return None;
    }
    Some((bounds.width.ceil() as u32, bounds.height.ceil() as u32))
}

fn discovery_result_is_current(result_generation: u64, generation: u64) -> bool {
    result_generation == generation
}

fn thumbnail_result_is_current(
    result_discovery_generation: u64,
    discovery_generation: u64,
    result_generation: u64,
    generation: u64,
) -> bool {
    result_discovery_generation == discovery_generation && result_generation == generation
}

/// How many thumbnails the cache may hold beyond the visible page before the rest are let go.
/// Three pages: enough that typing a letter and erasing it lands on pictures still held, small
/// enough that a thousand-wallpaper directory cannot turn browsing into a memory bill.
const THUMBNAIL_CACHE_BUDGET: usize = 3 * PAGE_SIZE;

/// The size a status line is stated in — "Loading", "No Wallpapers", an error.
const MESSAGE_SIZE: f32 = 14.0;

/// What a card shows in place of a picture its file is past the wallpaper input limit to give.
/// Picking it anyway is refused with a notification that names the limit.
const TOO_LARGE: &str = "Too large";

/// One quiet line in the middle of `bounds`, both ways: a gallery with nothing to show says so
/// where the wallpapers would have been, and a card with no picture to show where the picture
/// would have been, not in a corner nobody reads.
fn message(content: &str, bounds: Rect, colors: Colors) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (
            bounds.x,
            bounds.y + bounds.height * 0.5 + MESSAGE_SIZE * 0.35,
        ),
        style: TextStyle::new(FontStack::UI, MESSAGE_SIZE, colors.placeholder),
        constraint: Some(TextConstraint {
            maximum_width: bounds.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

/// Whether one wallpaper answers what has been typed.
///
/// Matched against the name its card shows rather than its whole path: every wallpaper here shares
/// the same directory, so including it would mean every entry matches the moment someone types a
/// letter that happens to appear in it. `needle` is expected already lower-cased.
fn matches_query(entry: &Entry, needle: &str) -> bool {
    card_name(entry).to_lowercase().contains(needle)
}

/// What a card calls the wallpaper it shows: the name it has in the gallery's directory — a
/// link's own name when it was listed through one — directory stripped.
fn card_name(entry: &Entry) -> String {
    entry.name().to_string_lossy().into_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
}

fn move_grid_selection(
    selected: usize,
    count: usize,
    columns: usize,
    direction: Direction,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let target = match direction {
        Direction::Left => selected.saturating_sub(1),
        Direction::Right => selected.saturating_add(1).min(count - 1),
        // A row, so up and down land under the finger rather than a column adrift. Stated as the
        // grid's own width rather than as a literal, which is what let this drift when the grid
        // went from three columns to four.
        Direction::Up => selected.saturating_sub(columns),
        Direction::Down => selected.saturating_add(columns).min(count - 1),
    };
    (target != selected).then_some(target)
}

struct GalleryLayout {
    panel: Rect,
    /// One entry per visible slot, holding the whole card — thumbnail and label together. A press
    /// on the name picks the wallpaper it names, so the hit target is the card, not the picture.
    cards: Vec<Rect>,
    window: GridWindow,
    thumbnail_height: f32,
}

impl GalleryLayout {
    /// The row across the top of the panel, holding the search field and the filter chips.
    fn header(&self) -> Rect {
        Rect::new(
            self.panel.x + PANEL_PADDING,
            self.panel.y + PANEL_PADDING,
            self.panel.width - PANEL_PADDING * 2.0,
            FIELD_HEIGHT,
        )
    }

    /// One filter chip, laid out right to left from the panel's own right edge.
    ///
    /// Anchored to the far side rather than the near one so the chips stay put as their number
    /// changes: a format appearing must not shove the ones already there.
    fn chip(&self, index: usize, count: usize) -> Rect {
        let header = self.header();
        let (size, gap) = self.chip_metrics(count);
        let from_right = count.saturating_sub(index + 1) as f32;
        Rect::new(
            header.x + header.width - size - from_right * (size + gap),
            header.y,
            size,
            size.min(FIELD_HEIGHT),
        )
    }

    /// What is left of the header once the chips have taken their side.
    fn search_field(&self, chip_count: usize) -> Rect {
        let header = self.header();
        let (chip_size, chip_gap) = self.chip_metrics(chip_count);
        let chips = if chip_count == 0 {
            0.0
        } else {
            chip_count as f32 * chip_size
                + chip_count.saturating_sub(1) as f32 * chip_gap
                + chip_gap
        };
        Rect::new(
            header.x,
            header.y,
            (header.width - chips).max(0.0),
            FIELD_HEIGHT,
        )
    }

    fn chip_metrics(&self, count: usize) -> (f32, f32) {
        if count == 0 {
            return (0.0, 0.0);
        }
        let header = self.header();
        let count = count as f32;
        let gap = CHIP_GAP.min((header.width / (count * 8.0)).max(2.0));
        let field_width = (FIELD_HEIGHT * 2.0).min(header.width * 0.4);
        let size = ((header.width - field_width - gap * count) / count).clamp(0.0, CHIP_SIZE);
        (size, gap)
    }

    fn chip_hit(&self, x: f32, y: f32, count: usize) -> Option<usize> {
        (0..count).find(|index| self.chip(*index, count).contains(x, y))
    }

    /// The picture inside one card. The card also holds the label under it.
    fn thumbnail(&self, slot: usize) -> Rect {
        let card = self.cards[slot];
        Rect::new(card.x, card.y, card.width, self.thumbnail_height)
    }

    /// Where one card's filename is drawn, under its picture.
    fn label(&self, slot: usize) -> Rect {
        let card = self.cards[slot];
        Rect::new(
            card.x,
            card.y + self.thumbnail_height + CARD_GAP,
            card.width,
            CARD_LABEL_HEIGHT,
        )
    }

    fn centered(width: i32, height: i32) -> Self {
        let output_width = width.max(0) as f32;
        let output_height = height.max(0) as f32;
        let panel_width = PANEL_WIDTH.min((output_width - OUTPUT_MARGIN * 2.0).max(0.0));
        let panel_height = PANEL_HEIGHT.min((output_height - OUTPUT_MARGIN * 2.0).max(0.0));
        let panel = Rect::centered(output_width, output_height, panel_width, panel_height);
        let content_width = (panel.width - PANEL_PADDING * 2.0).max(0.0);
        let columns = (((content_width + CARD_GAP) / (MIN_CARD_WIDTH + CARD_GAP)).floor() as usize)
            .clamp(1, COLUMNS);
        // The gap the last column does not need is added back before dividing, which is the same
        // shape the column count above is fitted with.
        let card_width =
            ((content_width + CARD_GAP) / columns as f32 - CARD_GAP).clamp(0.0, CARD_WIDTH);
        let desired_thumbnail_height = THUMBNAIL_HEIGHT.min(card_width * 9.0 / 16.0);
        let desired_card_height = desired_thumbnail_height + CARD_GAP + CARD_LABEL_HEIGHT;
        let grid_height = (panel.height - PANEL_PADDING * 2.0 - FIELD_HEIGHT - ROW_GAP).max(0.0);
        let rows = (((grid_height + CARD_GAP) / (desired_card_height + CARD_GAP)).floor() as usize)
            .clamp(1, ROWS);
        let card_height = ((grid_height + CARD_GAP) / rows as f32 - CARD_GAP)
            .max(0.0)
            .min(desired_card_height);
        let thumbnail_height = (card_height - CARD_GAP - CARD_LABEL_HEIGHT)
            .max(0.0)
            .min(desired_thumbnail_height);
        let window = GridWindow::new(columns, rows);
        let grid_top = panel.y + PANEL_PADDING + FIELD_HEIGHT + ROW_GAP;
        let cards = (0..window.capacity())
            .map(|slot| {
                let column = slot % window.columns;
                let row = slot / window.columns;
                Rect::new(
                    panel.x + PANEL_PADDING + column as f32 * (card_width + CARD_GAP),
                    grid_top + row as f32 * (card_height + CARD_GAP),
                    card_width,
                    card_height,
                )
            })
            .collect();
        Self {
            panel,
            cards,
            window,
            thumbnail_height,
        }
    }

    fn card(&self, slot: usize) -> Rect {
        self.cards[slot]
    }

    fn visible_indices(&self, count: usize, scroll: usize) -> impl Iterator<Item = usize> {
        self.window.visible(count, scroll)
    }

    fn card_hit(&self, x: f32, y: f32, count: usize, scroll: usize) -> Option<usize> {
        self.visible_indices(count, scroll)
            .enumerate()
            // The whole card, picture and name together: pressing a wallpaper's name picks the
            // wallpaper, which is what anyone reading the name is about to do.
            .find_map(|(slot, index)| self.card(slot).contains(x, y).then_some(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: Colors = Colors::resolve(&Theme::DEFAULT.palette);
    use crate::platform::wallpaper::{ImageFormat, remember_into};
    use crate::shared::ui::CursorStop;

    /// The gallery in the default theme, which is the palette `COLORS` above resolves and every
    /// colour assertion below names. Built through `wearing` rather than `new` so the answer does
    /// not change with whatever theme the machine running this has chosen.
    fn feature() -> WallpaperFeature {
        WallpaperFeature::wearing(
            WallpaperDirectory::new(std::path::PathBuf::from("/tmp/rhyven-wallpapers"))
                .expect("absolute test directory"),
            Theme::DEFAULT,
        )
        .expect("gallery worker starts")
    }

    fn key(action: KeyAction) -> SessionInputEvent {
        SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(action),
            reset_caret: false,
        }
    }

    fn text(text: &str) -> SessionInputEvent {
        SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Text(text.to_owned()),
            reset_caret: false,
        }
    }

    #[test]
    fn selecting_valid_entry_launches_once_and_dismisses() {
        let path = std::path::PathBuf::from("/wallpaper.png");
        let mut feature = feature();
        feature.adopt_entries(Ok(vec![Entry {
            path: path.clone(),
            format: ImageFormat::Png,
            bytes: 0,
            listed_as: None,
        }]));
        let mut launched = Vec::new();

        assert_eq!(
            feature.select_with(
                1,
                |path, _| {
                    launched.push(path);
                    Ok(())
                },
                |_| {}
            ),
            OverlayEffect::None
        );
        assert!(launched.is_empty());
        assert_eq!(
            feature.select_with(
                0,
                |path, _| {
                    launched.push(path);
                    Ok(())
                },
                |_| {}
            ),
            OverlayEffect::Dismiss
        );
        assert_eq!(launched, vec![path]);
        assert_eq!(
            feature.select_with(
                0,
                |path, _| {
                    launched.push(path);
                    Ok(())
                },
                |_| {}
            ),
            OverlayEffect::None
        );
        assert_eq!(launched.len(), 1);
    }

    #[test]
    fn a_detached_apply_start_failure_reports_once_and_still_dismisses() {
        let mut feature = gallery_of(&["wall.png"]);
        let mut reports = Vec::new();

        let effect = feature.select_with(
            0,
            |_, _| Err("cannot start worker".into()),
            |error| reports.push(error.to_owned()),
        );

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert_eq!(reports, ["cannot start worker"]);
        assert!(feature.selection_started);
    }

    #[test]
    fn a_wallpaper_past_the_input_limit_is_reported_once_and_the_gallery_still_closes() {
        // What picking one tells whoever picked it, through the checks `select` itself launches
        // but against a store that only records: the file is refused before anything is stored,
        // so the refusal is the whole outcome and the store is never asked.
        /// Removed however the test ends, a failed assertion included.
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "rhyven-wallpaper-gallery-over-limit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let root = &scratch.0;
        let limit = crate::platform::icon::InputLimit::Wallpaper.bytes();
        let huge = root.join("huge.png");
        // Sparse: it costs no disk, and its length is all the apply path reads.
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(limit + 1)
            .unwrap();
        let mut feature = feature();
        feature.adopt_entries(Ok(vec![
            Entry {
                path: root.join("fits.png"),
                format: ImageFormat::Png,
                bytes: limit,
                listed_as: None,
            },
            Entry {
                path: huge,
                format: ImageFormat::Png,
                bytes: limit + 1,
                listed_as: None,
            },
        ]));
        feature.type_into_query("huge");
        let mut reports = Vec::new();
        let mut stored = Vec::new();

        let effect = feature.select_with(
            0,
            |path, name| {
                remember_into(path, name, |chosen| {
                    stored.push(chosen.to_path_buf());
                    Some(())
                })
            },
            |error| {
                reports.push(error.to_owned());
            },
        );

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert_eq!(
            reports,
            ["huge.png is larger than the 64 MiB wallpaper limit"]
        );
        // Closed as after any choice: the query is gone and nothing more is taken.
        assert!(feature.selection_started);
        assert!(feature.query.text().is_empty());
        assert_eq!(
            feature.select_with(
                0,
                |path, name| {
                    remember_into(path, name, |chosen| {
                        stored.push(chosen.to_path_buf());
                        Some(())
                    })
                },
                |error| {
                    reports.push(error.to_owned());
                },
            ),
            OverlayEffect::None
        );
        assert_eq!(reports.len(), 1);
        assert!(stored.is_empty(), "nothing is stored: {stored:?}");
    }

    #[test]
    fn a_link_past_the_input_limit_is_refused_by_the_name_on_its_card() {
        // The card says `linked.png`; the picture it resolves to is `huge.png`. Whoever chose the
        // card is told about the card they chose, through the checks `select` itself launches but
        // against a store that only records — the file is refused before anything is stored.
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "rhyven-wallpaper-gallery-linked-over-limit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let root = &scratch.0;
        let limit = crate::platform::icon::InputLimit::Wallpaper.bytes();
        let huge = root.join("huge.png");
        // Sparse: it costs no disk, and its length is all the apply path reads.
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(limit + 1)
            .unwrap();
        std::os::unix::fs::symlink(&huge, root.join("linked.png")).unwrap();
        let mut feature = feature();
        feature.adopt_entries(Ok(vec![Entry {
            path: huge,
            format: ImageFormat::Png,
            bytes: limit + 1,
            listed_as: Some("linked.png".into()),
        }]));
        let mut reports = Vec::new();
        let mut stored = Vec::new();

        let effect = feature.select_with(
            0,
            |path, name| {
                remember_into(path, name, |chosen| {
                    stored.push(chosen.to_path_buf());
                    Some(())
                })
            },
            |error| {
                reports.push(error.to_owned());
            },
        );

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert_eq!(
            reports,
            ["linked.png is larger than the 64 MiB wallpaper limit"]
        );
        assert!(stored.is_empty(), "nothing is stored: {stored:?}");
    }

    #[test]
    fn a_persistence_failure_is_reported_once_through_the_selector_path() {
        let mut reports = Vec::new();

        report_selection_result(
            Err("unable to write the wallpaper preference".into()),
            |error| reports.push(error.to_owned()),
        );

        assert_eq!(reports, ["unable to write the wallpaper preference"]);
    }

    #[test]
    fn the_scene_draws_the_filtered_view_and_says_so_when_it_is_empty() {
        let mut feature = feature();
        feature.resized(1920, 1080);
        feature.adopt_entries(Ok(vec![
            Entry {
                path: std::path::PathBuf::from("/forest.png"),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
            Entry {
                path: std::path::PathBuf::from("/ocean.png"),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
        ]));

        // Narrowed, the grid shows exactly what the filter admits — the same list hover, the
        // selection, and the thumbnail requests already index into.
        feature.type_into_query("for");
        let scene = feature.scene(1920, 1080, false);
        let drawn: Vec<String> = scene.text.iter().map(|text| text.content.clone()).collect();
        assert!(drawn.iter().any(|content| content == "forest.png"));
        assert!(!drawn.iter().any(|content| content == "ocean.png"));

        // Emptied, it says so instead of silently keeping the previous grid on screen.
        feature.type_into_query("zzz");
        let scene = feature.scene(1920, 1080, false);
        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content == "No Wallpapers")
        );
        assert!(!scene.text.iter().any(|text| text.content == "forest.png"));
    }

    #[test]
    fn a_card_listed_through_a_link_shows_the_link_and_chooses_the_picture() {
        let picture = std::path::PathBuf::from("/srv/pictures/a.png");
        let mut feature = feature();
        feature.resized(1920, 1080);
        feature.adopt_entries(Ok(vec![
            Entry {
                path: std::path::PathBuf::from("/home/someone/Wallpapers/forest.png"),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
            Entry {
                path: picture.clone(),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: Some("linked.png".into()),
            },
        ]));
        feature.applied = Some(picture.clone());

        // Labelled by the link, and recognised as the choice already in use by the picture.
        let scene = feature.scene(1920, 1080, false);
        assert!(scene.text.iter().any(|text| text.content == "linked.png"));
        assert!(!scene.text.iter().any(|text| text.content == "a.png"));
        let applied = scene
            .overlays
            .iter()
            .filter(|outline| {
                outline
                    .border
                    .is_some_and(|border| border.color == COLORS.applied)
            })
            .count();
        assert_eq!(applied, 1);

        // Searched by the name it is listed under, not by the picture's own.
        assert!(!matches_query(&feature.entries()[1], "a.png"));
        feature.type_into_query("link");
        assert_eq!(visible_names(&feature), ["linked.png"]);

        // Chosen as the picture, which is what the store resolves the link to anyway, and named
        // as the card is, which is what a refusal says back.
        let mut launched = Vec::new();
        feature.select_with(
            0,
            |path, name| {
                launched.push((path, name.to_owned()));
                Ok(())
            },
            |_| {},
        );
        assert_eq!(launched, [(picture, "linked.png".into())]);
    }

    #[test]
    fn the_gallery_dims_the_screen_in_the_shells_one_scrim_role() {
        // The panel drew straight onto the wallpaper before this, so it had nothing behind it to
        // stand against. The wash it stands on now is the shell's, not one of its own — and it is
        // the theme's own tone, so every palette dims the desktop in its own colour.
        const SURFACE: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let mut feature = feature();
        feature.resized(1920, 1080);

        for entry in crate::theme::Catalogue::built_in().themes() {
            feature.theme = entry.theme();
            let scene = feature.scene(1920, 1080, false);

            assert_eq!(
                scene.shapes[0],
                Modal::backdrop(SURFACE, &feature.theme.palette),
                "{}",
                entry.key()
            );
            assert_eq!(
                scene.shapes[0].fill,
                feature.theme.palette.scrim,
                "{}",
                entry.key()
            );
            // And the panel still stands on it rather than being covered by it.
            assert_eq!(
                scene.shapes[1].bounds,
                feature.layout().panel,
                "{}",
                entry.key()
            );
        }
    }

    #[test]
    fn the_gallerys_field_is_the_shells_one_field() {
        // Not a lookalike built from the same numbers: the height, the pill, the size the text is
        // set in and the tone the well takes all come from `shared::ui::field`, so this panel
        // cannot drift away from the other three without failing here.
        let mut feature = feature();
        feature.resized(1920, 1080);
        feature.search_line_metrics = Some(LineMetrics {
            ascender: 16.0,
            descender: -4.0,
            line_height: 20.0,
        });
        let input = feature.search_layout(&feature.layout());
        let scene = feature.scene(1920, 1080, false);
        let well = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == input.bounds)
            .expect("the field's own well");

        assert_eq!(input.bounds.height, field::HEIGHT);
        assert_eq!(well.radii, CornerRadii::all(field::RADIUS));
        assert_eq!(well.border, None);
        assert_eq!(well.fill, field::fill(true, &Theme::DEFAULT.palette));
        assert_eq!(scene.clipped_text[0].style.size, field::TEXT_SIZE);
    }

    #[test]
    fn the_cursor_states_what_a_press_would_do() {
        let mut feature = feature();
        feature.resized(1920, 1080);
        feature.adopt_entries(Ok(vec![Entry {
            path: std::path::PathBuf::from("/wallpaper.png"),
            format: ImageFormat::Png,
            bytes: 0,
            listed_as: None,
        }]));
        let layout = feature.layout();

        // Over the search field: the beam, because a press there edits text.
        let field = layout.search_field(feature.chips().len());
        feature.update_hover((field.x + field.width * 0.5) as i32, (field.y + 5.0) as i32);
        assert_eq!(feature.hovered_cursor(), Some(PointerCursor::Text));

        // Over a card: the pointer, because a press there picks.
        let card = layout.thumbnail(0);
        feature.update_hover(
            (card.x + card.width * 0.5) as i32,
            (card.y + card.height * 0.5) as i32,
        );
        assert_eq!(feature.hovered_cursor(), Some(PointerCursor::Pointer));

        // Over nothing: no claim at all.
        feature.handle_input(SessionInputEvent::PointerLeft);
        assert_eq!(feature.hovered_cursor(), None);
    }

    #[test]
    fn panel_bounds_matches_the_rect_hit_testing_already_uses() {
        let feature = feature();

        assert_eq!(
            feature.panel_bounds(1920, 1080),
            GalleryLayout::centered(1920, 1080).panel
        );
    }

    #[test]
    fn the_scrim_did_not_change_what_a_press_outside_the_panel_means() {
        // The gallery gained a backdrop. A press outside the panel still closes it, exactly as it
        // did when there was nothing drawn there, and the surface still offers the pointer nothing
        // but its own panel.
        let mut feature = feature();
        feature.resized(1920, 1080);
        let panel = feature.layout().panel;
        assert_eq!(feature.panel_bounds(1920, 1080), panel);

        for (x, y) in [
            (0, 0),
            (panel.x as i32 - 1, panel.y as i32 + 1),
            (1919, 1079),
        ] {
            assert_eq!(
                feature.handle_input(SessionInputEvent::PointerPressed {
                    serial: 0,
                    button: PointerButton::Left,
                    time_millis: 0,
                    x,
                    y,
                }),
                OverlayEffect::Dismiss,
                "({x}, {y}) left the gallery open"
            );
        }
    }

    #[test]
    fn panel_bounds_do_not_move_when_entries_load() {
        // The panel is its grid plus its header, and neither depends on how many wallpapers were
        // found. A gallery that resized as entries arrived would move under a pointer already
        // hovering a card, which is the one moment it must not.
        let mut feature = feature();
        let before = feature.panel_bounds(1920, 1080);

        feature.adopt_entries(Ok(vec![
            Entry {
                path: std::path::PathBuf::from("/wallpaper.png"),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            };
            128
        ]));

        assert_eq!(feature.panel_bounds(1920, 1080), before);
    }

    /// The grid a full-size output gets, taken from the layout rather than from `COLUMNS` and
    /// `ROWS`.
    ///
    /// The two are not the same thing. The layout fits as many columns and rows as the panel
    /// holds and clamps them to those maxima, so a smaller output gets a smaller grid — and a
    /// test that scrolled a hardcoded four-by-three would be describing a grid this feature only
    /// sometimes has. These tests used to carry their own copies of the scroll arithmetic written
    /// against the constants, and breaking the real `GridWindow` failed none of them.
    fn full_window() -> GridWindow {
        GalleryLayout::centered(1920, 1080).window
    }

    #[test]
    fn the_grid_scrolls_by_rows_and_stops_before_it_shows_empty_ones() {
        let window = full_window();
        assert_eq!(
            window.capacity(),
            PAGE_SIZE,
            "the worker's page is one screenful; nothing else states that"
        );

        // A gallery that fits needs no scroll at all, and one that does not stops with its last
        // row at the bottom rather than scrolling into blank space beneath it.
        assert_eq!(window.max_scroll(0), 0);
        assert_eq!(window.max_scroll(1), 0);
        assert_eq!(window.max_scroll(PAGE_SIZE), 0);
        assert_eq!(window.max_scroll(PAGE_SIZE + 1), 1);
        assert_eq!(window.clamp_scroll(99, PAGE_SIZE + 1), 1);
        assert_eq!(window.clamp_scroll(0, 0), 0);
    }

    #[test]
    fn a_multi_row_wheel_event_keeps_its_magnitude() {
        let mut feature = feature();
        feature.adopt_entries(Ok(vec![
            Entry {
                path: std::path::PathBuf::from("/wallpaper.png"),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            };
            PAGE_SIZE + COLUMNS * 4
        ]));

        assert_eq!(
            feature.handle_input(SessionInputEvent::PointerScrolled { rows: 3 }),
            OverlayEffect::Redraw
        );
        assert_eq!(feature.scroll, 3);
    }

    #[test]
    fn revealing_an_entry_moves_the_grid_as_little_as_it_can() {
        let window = full_window();
        // Already on screen: nothing moves. Arrowing along a row must not jump the whole grid.
        assert_eq!(window.reveal(0, 0), 0);
        assert_eq!(window.reveal(0, PAGE_SIZE - 1), 0);
        // One row past the bottom scrolls by exactly one row, not to the top of the entry's row.
        assert_eq!(window.reveal(0, PAGE_SIZE), 1);
        // Above the view, the entry's own row becomes the first.
        assert_eq!(window.reveal(5, 0), 0);
    }

    #[test]
    fn navigation_is_grid_shaped_and_stays_within_available_entries() {
        // Up and down move by a whole row, so the selection lands in the same column it left.
        assert_eq!(
            move_grid_selection(4, 10, COLUMNS, Direction::Left),
            Some(3)
        );
        assert_eq!(move_grid_selection(5, 10, COLUMNS, Direction::Up), Some(1));
        assert_eq!(
            move_grid_selection(1, 10, COLUMNS, Direction::Down),
            Some(5)
        );
        // A row that would land past the last entry stops on it rather than on nothing.
        assert_eq!(
            move_grid_selection(7, 10, COLUMNS, Direction::Down),
            Some(9)
        );
        assert_eq!(move_grid_selection(0, 10, COLUMNS, Direction::Left), None);
    }

    #[test]
    fn caret_selection_word_edits_and_utf8_use_the_shared_editor() {
        let mut feature = gallery_of(&["aé-word.png"]);
        feature.handle_input(text("aé word"));
        feature.handle_input(key(KeyAction::Left {
            extend: false,
            by_word: true,
        }));
        assert_eq!(feature.query.cursor(), "aé ".len());
        feature.handle_input(key(KeyAction::Left {
            extend: true,
            by_word: false,
        }));
        assert_eq!(feature.query.selected_text(), Some(" "));
        feature.handle_input(key(KeyAction::Backspace { by_word: false }));
        feature.handle_input(key(KeyAction::Delete { by_word: true }));

        assert_eq!(feature.query.text(), "aé");
        assert!(
            feature
                .query
                .text()
                .is_char_boundary(feature.query.cursor())
        );
    }

    #[test]
    fn tab_and_backtab_toggle_field_and_grid_focus() {
        let mut feature = gallery_of(&["wall.png"]);
        assert_eq!(feature.focus, FocusArea::Field);

        feature.handle_input(key(KeyAction::Tab));
        assert_eq!(feature.focus, FocusArea::Grid);
        feature.handle_input(key(KeyAction::Backtab));
        assert_eq!(feature.focus, FocusArea::Field);
    }

    #[test]
    fn pointer_focus_change_redraws_when_the_caret_does_not_move() {
        let mut feature = gallery_of(&["wall.png"]);
        feature.resized(1920, 1080);
        feature.focus = FocusArea::Grid;
        let metrics = LineMetrics {
            ascender: 15.0,
            descender: -4.0,
            line_height: 19.0,
        };
        feature.search_line_metrics = Some(metrics);
        let layout = feature.layout();
        let viewport = feature.search_layout(&layout).viewport(metrics);

        let effect = feature.handle_input(SessionInputEvent::PointerPressed {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 1,
            x: (viewport.clip_bounds.x + 1.0) as i32,
            y: (viewport.clip_bounds.y + 1.0) as i32,
        });

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.focus, FocusArea::Field);
        assert_eq!(feature.query.cursor(), 0);
    }

    #[test]
    fn vertical_arrow_from_the_field_uses_responsive_columns_and_requests_revealed_thumbnails() {
        let mut feature = gallery_of(&[
            "0.png", "1.png", "2.png", "3.png", "4.png", "5.png", "6.png", "7.png", "8.png",
            "9.png", "10.png", "11.png", "12.png", "13.png", "14.png", "15.png",
        ]);
        feature.discovery_pending = false;
        feature.resized(320, 240);
        let window = feature.layout().window;
        feature.selected = window.capacity() - window.columns;
        let generation = feature.thumbnail_generation;
        assert_eq!(feature.focus, FocusArea::Field);

        let effect = feature.handle_input(key(KeyAction::Down));

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.focus, FocusArea::Grid);
        assert_eq!(feature.selected, window.capacity());
        assert_eq!(feature.scroll, 1);
        assert!(feature.thumbnail_generation > generation);
    }

    #[test]
    fn vertical_arrow_redraws_when_only_focus_changes_at_the_grid_edge() {
        let mut feature = gallery_of(&["wall.png"]);
        assert_eq!(feature.focus, FocusArea::Field);

        let effect = feature.handle_input(key(KeyAction::Up));

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.focus, FocusArea::Grid);
        assert_eq!(feature.selected, 0);
    }

    #[test]
    fn space_is_text_only_while_the_search_field_has_focus() {
        let mut feature = gallery_of(&[]);
        feature.handle_input(text(" "));
        assert_eq!(feature.query.text(), " ");

        feature.focus = FocusArea::Grid;
        assert_eq!(feature.handle_input(text(" ")), OverlayEffect::None);
        assert_eq!(feature.query.text(), " ");
    }

    #[test]
    fn plain_horizontal_arrows_hand_off_to_the_grid_only_at_text_boundaries() {
        let mut feature = gallery_of(&["a.png", "ab.png", "b.png"]);
        feature.handle_input(text("a"));
        feature.selected = 1;

        feature.handle_input(key(KeyAction::Left {
            extend: false,
            by_word: false,
        }));
        assert_eq!(feature.query.cursor(), 0);
        assert_eq!(feature.selected, 1);
        feature.handle_input(key(KeyAction::Left {
            extend: false,
            by_word: false,
        }));
        assert_eq!(feature.selected, 0);

        feature.selected = 1;
        feature.handle_input(key(KeyAction::Left {
            extend: true,
            by_word: false,
        }));
        assert_eq!(feature.selected, 1, "Shift+Left never moves the grid");
    }

    #[test]
    fn home_end_and_shift_selection_edit_the_query_without_moving_the_grid() {
        let mut feature = gallery_of(&["wall.png", "other.png"]);
        feature.handle_input(text("wall"));
        feature.selected = 1;

        feature.handle_input(key(KeyAction::Home { extend: false }));
        assert_eq!(feature.query.cursor(), 0);
        feature.handle_input(key(KeyAction::End { extend: true }));

        assert_eq!(feature.query.selected_text(), Some("wall"));
        assert_eq!(feature.selected, 1);
    }

    #[test]
    fn clipboard_requests_and_completions_preserve_cut_until_the_write_succeeds() {
        let mut feature = gallery_of(&["wall.png"]);
        feature.handle_input(text("wall"));
        feature.handle_input(key(KeyAction::SelectAll));

        feature.handle_input(key(KeyAction::Copy));
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Write {
                text,
                cut: false
            }) if text == "wall"
        ));
        feature.handle_input(key(KeyAction::Cut));
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Write { cut: true, .. })
        ));
        feature.clipboard_completed(OverlayClipboardCompletion::Write {
            cut: true,
            succeeded: false,
        });
        assert_eq!(feature.query.text(), "wall");
        feature.clipboard_completed(OverlayClipboardCompletion::Write {
            cut: true,
            succeeded: true,
        });
        assert!(feature.query.text().is_empty());

        feature.handle_input(key(KeyAction::Paste));
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Read)
        ));
        feature.clipboard_completed(OverlayClipboardCompletion::Read(Some("café".into())));
        assert_eq!(feature.query.text(), "café");
    }

    #[test]
    fn close_reopen_and_apply_clear_transient_editor_state() {
        let mut feature = gallery_of(&["wall.png"]);
        feature.handle_input(text("wall"));
        feature.handle_input(key(KeyAction::SelectAll));
        assert_eq!(feature.close(), OverlayEffect::Dismiss);
        assert!(feature.query.text().is_empty());
        assert!(feature.query.selection().is_none());

        let mut reopened = gallery_of(&["wall.png"]);
        reopened.handle_input(text("wall"));
        let mut launched = Vec::new();
        assert_eq!(
            reopened.select_with(
                0,
                |path, _| {
                    launched.push(path);
                    Ok(())
                },
                |_| {}
            ),
            OverlayEffect::Dismiss
        );
        assert_eq!(launched.len(), 1);
        assert!(reopened.query.text().is_empty());
        assert!(gallery_of(&["wall.png"]).query.text().is_empty());
    }

    #[test]
    fn shaped_search_draws_selection_and_caret_in_the_editor_layers() {
        let mut feature = gallery_of(&["wall.png"]);
        feature.resized(1920, 1080);
        feature.search_line_metrics = Some(LineMetrics {
            ascender: 15.0,
            descender: -4.0,
            line_height: 19.0,
        });
        feature.handle_input(text("wall"));
        feature.handle_input(key(KeyAction::SelectAll));
        feature.search_cursor_map = Some(TextCursorMap::from_shaped(
            feature.query.revision(),
            feature.query.text().len(),
            vec![
                CursorStop {
                    byte: 0,
                    strong_x: 0.0,
                    visual_left: 0,
                    visual_right: feature.query.text().len(),
                },
                CursorStop {
                    byte: feature.query.text().len(),
                    strong_x: 80.0,
                    visual_left: 0,
                    visual_right: feature.query.text().len(),
                },
            ],
            vec![0, feature.query.text().len()],
            Some(0..feature.query.text().len()),
            vec![0.0..80.0],
        ));

        let scene = feature.scene(1920, 1080, true);

        assert_eq!(scene.underlays.len(), 1);
        assert_eq!(scene.editor_overlays.len(), 1);
        assert_eq!(scene.clipped_text[0].content, "wall");
        // The glyphs inside the highlight repeat in the accent's own ink, scissored to the run.
        assert_eq!(scene.scissored_text.len(), 1);
        assert_eq!(scene.scissored_text[0].1.style.color, COLORS.on_accent);
        assert!(scene.scissored_text[0].0.width > 0.0);
        assert_eq!(
            scene.text_cursor_map.unwrap().selection,
            Some(0..feature.query.text().len())
        );
    }

    #[test]
    fn selection_scroll_is_derived_from_the_selected_index() {
        let window = full_window();
        assert_eq!(window.reveal(0, PAGE_SIZE), 1);
        assert_eq!(
            window.reveal(0, 108),
            108 / window.columns + 1 - window.rows
        );
    }

    #[test]
    fn typing_a_filter_asks_for_the_thumbnails_the_new_page_needs() {
        // The visible set changes with every keystroke, and the pictures must chase it. Left to
        // the scroll alone, a narrowed gallery showed blank cards until the user happened to
        // move — the slots held entries whose thumbnails were never fetched.
        let mut feature = gallery_of(&["forest.png", "ocean.png"]);
        // What receiving the discovery result leaves behind, which the fixture's direct
        // adoption skips: thumbnails are only requested once discovery has answered.
        feature.discovery_pending = false;
        feature.resized(1920, 1080);
        let generation = feature.thumbnail_generation;

        feature.handle_input(text("ocean"));

        assert!(feature.thumbnail_generation > generation);
        assert_eq!(feature.thumbnails_pending, 1);
    }

    #[test]
    fn typing_keeps_the_thumbnails_the_page_still_shows() {
        // Narrowing the gallery must not repaint a surviving card through a blank frame. The
        // request used to empty the whole cache first, so every keystroke threw each visible
        // picture away and decoded it again only to arrive at itself.
        let mut feature = gallery_of(&["alpha.png", "ocean.png"]);
        feature.discovery_pending = false;
        feature.resized(1920, 1080);
        feature.request_visible_thumbnails();
        let pixels = Arc::new(IconPixels {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
        });
        for name in ["alpha.png", "ocean.png"] {
            feature.thumbnails.insert(
                std::path::PathBuf::from(format!("/home/someone/Wallpapers/{name}")),
                Arc::clone(&pixels),
            );
        }
        let generation = feature.thumbnail_generation;

        feature.handle_input(text("ocean"));

        // The surviving card kept its picture, and nothing new was asked for: the page is whole.
        assert!(
            feature
                .thumbnails
                .contains_key(std::path::Path::new("/home/someone/Wallpapers/ocean.png"))
        );
        assert_eq!(feature.thumbnails_pending, 0);
        assert_eq!(feature.thumbnail_generation, generation);
    }

    /// A gallery holding one wallpaper within the input limit and one listed a byte past it.
    fn gallery_with_one_too_large() -> WallpaperFeature {
        let mut feature = feature();
        feature.discovery_pending = false;
        feature.resized(1920, 1080);
        feature.adopt_entries(Ok(vec![
            Entry {
                path: std::path::PathBuf::from("/home/someone/Wallpapers/fits.png"),
                format: ImageFormat::Png,
                bytes: crate::platform::icon::InputLimit::Wallpaper.bytes(),
                listed_as: None,
            },
            Entry {
                path: std::path::PathBuf::from("/home/someone/Wallpapers/huge.png"),
                format: ImageFormat::Png,
                bytes: crate::platform::icon::InputLimit::Wallpaper.bytes() + 1,
                listed_as: None,
            },
        ]));
        feature
    }

    #[test]
    fn a_card_past_the_input_limit_says_so_instead_of_waiting_for_a_picture() {
        let mut feature = gallery_with_one_too_large();
        // A picture for both, as though one had been held from before its file grew: the card
        // still says what picking it would meet.
        let pixels = Arc::new(IconPixels {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
        });
        for name in ["fits.png", "huge.png"] {
            feature.thumbnails.insert(
                std::path::PathBuf::from(format!("/home/someone/Wallpapers/{name}")),
                Arc::clone(&pixels),
            );
        }
        let layout = feature.layout();

        let scene = feature.scene(1920, 1080, false);

        let pictured: Vec<_> = scene.images.iter().map(|image| &image.source).collect();
        assert_eq!(
            pictured,
            [std::path::Path::new("/home/someone/Wallpapers/fits.png")]
        );
        let labels: Vec<_> = scene
            .text
            .iter()
            .filter(|text| text.content == TOO_LARGE)
            .collect();
        assert_eq!(labels.len(), 1);
        let card = layout.thumbnail(1);
        let (x, y) = labels[0].baseline;
        assert!(card.contains(x, y), "{:?} outside {card:?}", (x, y));
        // The name stays under it, so the card still says which file it is.
        assert!(scene.text.iter().any(|text| text.content == "huge.png"));
    }

    #[test]
    fn a_linked_card_past_the_input_limit_says_so_under_the_link_name() {
        let mut feature = feature();
        feature.discovery_pending = false;
        feature.resized(1920, 1080);
        feature.adopt_entries(Ok(vec![Entry {
            path: std::path::PathBuf::from("/srv/pictures/huge.png"),
            format: ImageFormat::Png,
            bytes: crate::platform::icon::InputLimit::Wallpaper.bytes() + 1,
            listed_as: Some("linked.png".into()),
        }]));

        feature.request_visible_thumbnails();
        let scene = feature.scene(1920, 1080, false);

        assert_eq!(feature.thumbnails_pending, 0);
        assert!(scene.images.is_empty());
        assert!(scene.text.iter().any(|text| text.content == TOO_LARGE));
        assert!(scene.text.iter().any(|text| text.content == "linked.png"));
        assert!(!scene.text.iter().any(|text| text.content == "huge.png"));
    }

    #[test]
    fn a_card_past_the_input_limit_never_asks_for_a_thumbnail() {
        let mut feature = gallery_with_one_too_large();

        feature.request_visible_thumbnails();

        assert_eq!(feature.thumbnails_pending, 1);
    }

    #[test]
    fn a_release_ends_a_text_drag() {
        // Without the release, one press in the field leaves the gesture live, and every later
        // movement over the text keeps extending the selection with no button held.
        let mut feature = gallery_of(&["wall.png"]);
        feature.resized(1920, 1080);
        feature.search_line_metrics = Some(LineMetrics {
            ascender: 15.0,
            descender: -4.0,
            line_height: 19.0,
        });
        feature.handle_input(text("wall"));
        feature.search_cursor_map = Some(TextCursorMap::from_shaped(
            feature.query.revision(),
            feature.query.text().len(),
            vec![
                CursorStop {
                    byte: 0,
                    strong_x: 0.0,
                    visual_left: 0,
                    visual_right: feature.query.text().len(),
                },
                CursorStop {
                    byte: feature.query.text().len(),
                    strong_x: 80.0,
                    visual_left: 0,
                    visual_right: feature.query.text().len(),
                },
            ],
            vec![0, feature.query.text().len()],
            None,
            vec![0.0..80.0],
        ));
        let field = GalleryLayout::centered(1920, 1080).search_field(feature.chips().len());
        let y = (field.y + field.height * 0.5) as i32;

        feature.handle_input(SessionInputEvent::PointerPressed {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: field.x as i32 + 2,
            y,
        });
        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: field.x as i32 + 2,
            y,
        });
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (field.x + field.width) as i32 - 2,
            y,
        });

        assert!(feature.query.selection().is_none());
    }

    #[test]
    fn the_panel_is_exactly_its_grid_plus_its_header_and_padding() {
        let layout = GalleryLayout::centered(1920, 1080);

        assert_eq!(layout.cards.len(), PAGE_SIZE);
        assert!(layout.panel.contains(960.0, 540.0));
        assert_eq!(layout.panel.width, PANEL_WIDTH, "nothing was clamped away");
        assert_eq!(layout.panel.height, PANEL_HEIGHT);
        // Measured, not restated. Every assertion here used to compare a value against the
        // constant it had just been computed from — `GRID_WIDTH` against `PANEL_WIDTH` less its
        // padding, which is how `GRID_WIDTH` is defined — so both sides moved together and the
        // "slack" the comment warned about was the one thing it could not see. There was six
        // pixels of it on the right and below, and no test noticed.
        let first = layout.card(0);
        let last = layout.card(layout.window.capacity() - 1);
        assert_eq!(
            (first.width, first.height),
            (CARD_WIDTH, CARD_HEIGHT),
            "a full-size output gets the card as designed, with nothing clamped away"
        );
        assert_eq!(
            first.x - layout.panel.x,
            PANEL_PADDING,
            "the grid starts one padding in"
        );
        assert_eq!(
            layout.panel.x + layout.panel.width - (last.x + last.width),
            PANEL_PADDING,
            "and ends one padding from the other edge, not a gap further"
        );
        assert_eq!(
            layout.panel.y + layout.panel.height - (last.y + last.height),
            PANEL_PADDING,
            "the same below the last row"
        );
    }

    #[test]
    fn a_small_output_reflows_the_gallery_and_keeps_hit_targets_in_bounds() {
        let layout = GalleryLayout::centered(320, 240);

        assert!(layout.window.columns < COLUMNS);
        assert!(layout.window.rows <= ROWS);
        assert!(layout.panel.x >= 0.0 && layout.panel.y >= 0.0);
        assert!(layout.panel.x + layout.panel.width <= 320.0);
        assert!(layout.panel.y + layout.panel.height <= 240.0);
        for slot in 0..layout.window.capacity() {
            let card = layout.card(slot);
            assert!(card.x >= layout.panel.x && card.y >= layout.panel.y);
            assert!(card.x + card.width <= layout.panel.x + layout.panel.width);
            assert!(card.y + card.height <= layout.panel.y + layout.panel.height);
            assert_eq!(
                layout.card_hit(card.x + 1.0, card.y + 1.0, 100, 0),
                Some(slot)
            );
        }
    }

    #[test]
    fn a_card_is_a_picture_with_its_name_under_it() {
        let layout = GalleryLayout::centered(1920, 1080);
        let card = layout.card(0);
        let thumbnail = layout.thumbnail(0);
        let label = layout.label(0);

        // The picture and the name share the card's width and stack inside its height, with the
        // gap between them accounted for — a label overlapping its own thumbnail would be drawn
        // over the picture rather than under it.
        assert_eq!(thumbnail.x, card.x);
        assert_eq!(thumbnail.width, card.width);
        assert_eq!(label.x, card.x);
        assert_eq!(label.width, card.width);
        assert_eq!(label.y, thumbnail.y + thumbnail.height + CARD_GAP);
        assert_eq!(label.y + label.height, card.y + card.height);
    }

    #[test]
    fn chips_hold_the_far_side_of_the_header_however_many_there_are() {
        let layout = GalleryLayout::centered(1920, 1080);
        let header = layout.header();

        for count in 1..=4 {
            let last = layout.chip(count - 1, count);
            // Whatever the count, the final chip ends on the header's own right edge, so a format
            // appearing pushes the row leftward instead of shoving its neighbours along.
            assert_eq!(last.x + last.width, header.x + header.width);
            assert!(last.height <= CHIP_SIZE);
            // And the field takes what is left, never overlapping the first chip.
            let field = layout.search_field(count);
            let first = layout.chip(0, count);
            assert!(field.x + field.width <= first.x);
        }
    }

    #[test]
    fn every_format_chip_stays_inside_a_small_header() {
        let layout = GalleryLayout::centered(320, 240);
        let count = 6;
        let header = layout.header();

        for index in 0..count {
            let chip = layout.chip(index, count);
            assert!(chip.x >= header.x);
            assert!(chip.x + chip.width <= header.x + header.width);
        }
        assert!(layout.search_field(count).width > 0.0);
    }

    #[test]
    fn a_scrolled_grid_shows_the_window_starting_at_its_first_row() {
        let layout = GalleryLayout::centered(1920, 1080);
        // Scrolled by one row, so the window starts one row in and is still a full grid.
        assert_eq!(
            layout.visible_indices(PAGE_SIZE * 3, 1).collect::<Vec<_>>(),
            (COLUMNS..COLUMNS + PAGE_SIZE).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_last_rows_hold_only_what_is_left() {
        let layout = GalleryLayout::centered(1920, 1080);
        // Scrolled as far as it goes, the window runs out at the final entry rather than padding
        // itself out with empty slots dressed up as wallpapers.
        let count = PAGE_SIZE * 3 + 2;
        let scroll = layout.window.max_scroll(count);
        assert_eq!(
            layout.visible_indices(count, scroll).collect::<Vec<_>>(),
            (scroll * layout.window.columns..count).collect::<Vec<_>>()
        );
    }

    #[test]
    fn high_index_navigation_and_page_requests_clamp_to_discovered_entries() {
        assert_eq!(
            move_grid_selection(104, 109, COLUMNS, Direction::Right),
            Some(105)
        );
        assert_eq!(
            move_grid_selection(106, 109, COLUMNS, Direction::Down),
            Some(108)
        );
        let window = full_window();
        assert_eq!(108 / window.columns, 27);
        assert_eq!(window.clamp_scroll(99, 109), window.max_scroll(109));
        assert_eq!(window.clamp_scroll(0, 0), 0);
    }

    #[test]
    fn stale_discovery_and_thumbnail_generations_are_rejected() {
        assert!(discovery_result_is_current(3, 3));
        assert!(!discovery_result_is_current(2, 3));
        assert!(thumbnail_result_is_current(3, 3, 5, 5));
        assert!(!thumbnail_result_is_current(2, 3, 5, 5));
        assert!(!thumbnail_result_is_current(3, 3, 4, 5));
    }

    #[test]
    fn a_card_ranks_its_three_states_by_how_recent_each_one_is() {
        let bounds = Rect::new(1.0, 2.0, 3.0, 4.0);
        let colour = |selected, hovered, applied| {
            card_outline(bounds, selected, hovered, applied, COLORS)
                .expect("a card in any of the three states has an outline")
                .border
                .expect("outline has a border")
                .color
        };

        // The pointer is now, the selection is this session, and the applied wallpaper was
        // decided last time — so each one still says something over the ones beneath it.
        assert_eq!(colour(true, true, true), COLORS.hover);
        assert_eq!(colour(true, false, true), COLORS.accent);
        assert_eq!(colour(false, false, true), COLORS.applied);
        // Three facts need three hues; brightness alone could not tell them apart.
        assert_ne!(COLORS.hover, COLORS.accent);
        assert_ne!(COLORS.accent, COLORS.applied);
        assert_ne!(COLORS.hover, COLORS.applied);
    }

    #[test]
    fn inactive_card_has_no_outline() {
        assert!(card_outline(Rect::new(1.0, 2.0, 3.0, 4.0), false, false, false, COLORS).is_none());
    }

    #[test]
    fn card_outline_is_placed_in_the_top_overlay_layer() {
        let bounds = Rect::new(1.0, 2.0, 3.0, 4.0);
        let mut scene = OverlayScene {
            images: vec![OverlayImage::new("preview.png", bounds)],
            ..OverlayScene::default()
        };

        append_card(&mut scene, bounds, false, true, false, COLORS);

        assert_eq!(scene.images.len(), 1);
        assert_eq!(scene.shapes[0].border, None);
        assert_eq!(scene.overlays.len(), 1);
        assert_eq!(
            scene.overlays[0]
                .border
                .expect("overlay outline has a border")
                .color,
            COLORS.hover
        );
    }

    /// A gallery holding one entry per named format.
    fn mixed() -> WallpaperFeature {
        let mut feature = feature();
        feature.resized(1920, 1080);
        feature.adopt_entries(Ok(vec![
            Entry {
                path: "/w/a.png".into(),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
            Entry {
                path: "/w/b.jpg".into(),
                format: ImageFormat::Jpeg,
                bytes: 0,
                listed_as: None,
            },
            Entry {
                path: "/w/c.png".into(),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
        ]));
        feature
    }

    #[test]
    fn a_filter_narrows_the_gallery_to_one_format() {
        let mut feature = mixed();
        assert_eq!(feature.entries().len(), 3);

        feature.toggle_format(ImageFormat::Png);

        assert_eq!(feature.entries().len(), 2);
        assert!(
            feature
                .entries()
                .iter()
                .all(|entry| entry.format == ImageFormat::Png)
        );
    }

    #[test]
    fn filtering_keeps_the_same_wallpaper_selected() {
        let mut feature = mixed();
        // The third entry is a PNG, so it survives the narrowing.
        feature.selected = 2;
        let chosen = feature.entries()[2].path.clone();

        feature.toggle_format(ImageFormat::Png);

        // Narrowing a gallery must not quietly move what you were about to pick.
        assert_eq!(feature.entries()[feature.selected].path, chosen);
    }

    #[test]
    fn filtering_past_the_selection_lands_somewhere_valid() {
        let mut feature = mixed();
        feature.selected = 2;

        feature.toggle_format(ImageFormat::Jpeg);

        // The chosen entry is not in this view, so it falls to the first rather than pointing
        // past the end of a shorter list.
        assert_eq!(feature.selected, 0);
        assert!(feature.selected < feature.entries().len());
    }

    #[test]
    fn discovery_removal_keeps_the_nearest_valid_selection() {
        let mut feature = gallery_of(&["a.png", "b.png", "c.png"]);
        feature.selected = 2;

        feature.adopt_entries(Ok(vec![
            Entry {
                path: "/w/a.png".into(),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
            Entry {
                path: "/w/b.png".into(),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
        ]));

        assert_eq!(feature.selected, 1);
        assert_eq!(
            feature.entries()[feature.selected].path,
            std::path::Path::new("/w/b.png")
        );
        assert_eq!(feature.scroll, 0);
    }

    #[test]
    fn transient_discovery_error_preserves_the_last_valid_view() {
        let mut feature = gallery_of(&["a.png", "b.png"]);
        feature.selected = 1;
        let selected = feature.entries()[1].path.clone();
        feature.thumbnails.insert(
            selected.clone(),
            Arc::new(IconPixels {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            }),
        );

        assert!(!feature.adopt_entries(Err("directory temporarily unavailable".into())));

        assert_eq!(feature.entries().len(), 2);
        assert_eq!(feature.selected, 1);
        assert_eq!(feature.entries()[1].path, selected);
        assert_eq!(feature.thumbnails.len(), 1);
    }

    #[test]
    fn one_format_offers_no_chips_to_press() {
        let mut feature = feature();
        feature.adopt_entries(Ok(vec![Entry {
            path: "/w/only.png".into(),
            format: ImageFormat::Png,
            bytes: 0,
            listed_as: None,
        }]));

        // Chips that could only ever say what the gallery already shows are not controls.
        assert!(feature.chips().is_empty());
    }

    #[test]
    fn a_mixed_gallery_offers_every_format_it_holds_and_nothing_else() {
        let feature = mixed();

        assert_eq!(feature.chips(), vec![ImageFormat::Jpeg, ImageFormat::Png]);
    }

    #[test]
    fn chips_are_independent_toggles_and_emptying_them_shows_everything_again() {
        let mut feature = mixed();

        feature.toggle_format(ImageFormat::Png);
        assert_eq!(feature.entries().len(), 2);
        // A second format joins the first rather than replacing it — "the PNGs and the JPEGs" is
        // a question a row of single-choice buttons cannot ask.
        feature.toggle_format(ImageFormat::Jpeg);
        assert_eq!(feature.entries().len(), 3);

        feature.toggle_format(ImageFormat::Png);
        feature.toggle_format(ImageFormat::Jpeg);
        // Nothing pressed is a filter nobody has used, not one that excludes everything.
        assert_eq!(feature.entries().len(), 3);
        assert!(feature.formats.is_empty());
    }

    /// A gallery holding the given names, all of one format, ready to be searched.
    fn gallery_of(names: &[&str]) -> WallpaperFeature {
        let mut feature = feature();
        feature.adopt_entries(Ok(names
            .iter()
            .map(|name| Entry {
                path: std::path::PathBuf::from(format!("/home/someone/Wallpapers/{name}")),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            })
            .collect()));
        feature
    }

    fn visible_names(feature: &WallpaperFeature) -> Vec<String> {
        feature.entries().iter().map(card_name).collect()
    }

    #[test]
    fn typing_narrows_the_gallery_to_matching_names() {
        let mut feature = gallery_of(&["forest.png", "Forest-night.png", "city.png"]);

        assert_eq!(feature.type_into_query("for"), OverlayEffect::Redraw);
        // Case folded on both sides, so a capitalised file is not invisible to a lowercase query.
        assert_eq!(
            visible_names(&feature),
            vec!["forest.png", "Forest-night.png"]
        );

        feature.edit_query(EditAction::Backspace { by_word: false });
        feature.edit_query(EditAction::Backspace { by_word: false });
        feature.edit_query(EditAction::Backspace { by_word: false });
        assert_eq!(feature.entries().len(), 3);
    }

    #[test]
    fn the_search_matches_the_name_and_not_the_directory_holding_it() {
        // Every wallpaper shares a directory, so matching the whole path would make one letter of
        // it select the entire gallery — a filter that can only ever match everything.
        let mut feature = gallery_of(&["a.png", "b.png"]);

        feature.type_into_query("Wallpapers");
        assert!(feature.entries().is_empty());
    }

    #[test]
    fn a_search_and_a_format_chip_narrow_together_rather_than_replacing_each_other() {
        let mut feature = feature();
        feature.adopt_entries(Ok(vec![
            Entry {
                path: std::path::PathBuf::from("/w/sunset.png"),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
            Entry {
                path: std::path::PathBuf::from("/w/sunset.jpg"),
                format: ImageFormat::Jpeg,
                bytes: 0,
                listed_as: None,
            },
            Entry {
                path: std::path::PathBuf::from("/w/city.png"),
                format: ImageFormat::Png,
                bytes: 0,
                listed_as: None,
            },
        ]));

        feature.type_into_query("sunset");
        assert_eq!(feature.entries().len(), 2);
        feature.toggle_format(ImageFormat::Png);
        // Both questions still hold: one name, one format.
        assert_eq!(visible_names(&feature), vec!["sunset.png"]);
    }

    #[test]
    fn a_search_returns_to_the_first_page() {
        let mut names: Vec<String> = (0..PAGE_SIZE * 3)
            .map(|i| format!("{i:03}-photo.png"))
            .collect();
        names.push("needle.png".to_owned());
        let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut feature = gallery_of(&borrowed);

        feature.set_scroll(2);
        feature.type_into_query("needle");
        // The match cannot be on page two of a one-entry result, and a gallery left there would
        // show an empty grid while insisting it had found something.
        assert_eq!(feature.scroll, 0);
        assert_eq!(visible_names(&feature), vec!["needle.png"]);
    }

    #[test]
    fn every_format_wears_a_mark_of_its_own() {
        let marks: Vec<&str> = [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::Webp,
            ImageFormat::Svg,
        ]
        .into_iter()
        .map(ImageFormat::glyph)
        .collect();

        // A chip is its glyph and nothing else, so two formats sharing one would be two controls
        // a person cannot tell apart.
        for (index, mark) in marks.iter().enumerate() {
            assert!(!mark.is_empty());
            assert!(!marks[index + 1..].contains(mark), "{mark} is used twice");
        }
    }

    #[test]
    fn a_chip_and_a_card_are_never_hovered_at_once() {
        let mut feature = mixed();
        let layout = feature.layout();
        let chip = layout.chip(0, feature.chips().len());
        let card = layout.card(0);

        feature.update_hover(card.x as i32 + 1, card.y as i32 + 1);
        assert_eq!(feature.hovered, Some(0));
        assert_eq!(feature.hovered_chip, None);

        feature.update_hover(chip.x as i32 + 1, chip.y as i32 + 1);
        assert_eq!(feature.hovered_chip, Some(0));
        // Moving up to the header must clear the card behind it, or two things stay lit at once.
        assert_eq!(feature.hovered, None);
    }

    #[test]
    fn chips_sit_above_every_card() {
        let layout = GalleryLayout::centered(1920, 1080);

        for index in 0..4 {
            let chip = layout.chip(index, 4);
            // Otherwise a press could be ambiguous between narrowing the gallery and choosing a
            // wallpaper — and one of those is much harder to undo.
            assert!(chip.y + chip.height <= layout.card(0).y);
            assert_eq!(layout.chip_hit(chip.x + 1.0, chip.y + 1.0, 4), Some(index));
        }
        assert_eq!(layout.chip_hit(0.0, 0.0, 4), None);
    }
}
