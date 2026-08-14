//! Direct local wallpaper gallery.

use crate::platform::icon::IconPixels;
use crate::platform::wallpaper::{
    Entry, GalleryUpdate, GalleryWorker, ImageFormat, PAGE_SIZE, apply_async,
};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayEffect, OverlayFeature, OverlayImage, OverlayScene, OverlaySession, OverlayText,
    PointerCursor, SessionInputEvent,
};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};
use std::collections::HashMap;
use std::os::fd::RawFd;
use std::sync::Arc;

const PANEL_WIDTH: f32 = 680.0;
const PANEL_PADDING: f32 = 24.0;
/// The gallery is a panel like any other, so it rounds like one. It used to carry a rounding of
/// its own, which made it the odd window out on a screen where every other surface agreed.
const PANEL_RADIUS: f32 = Theme::DEFAULT.metrics.radius.xl;
/// A wallpaper card rounds harder than the panel holding it. It is a picture rather than a
/// surface, and the softer corner is what keeps a grid of them from reading as a table.
const CARD_RADIUS: f32 = Theme::DEFAULT.metrics.radius.xxl;
const GAP: f32 = 12.0;
const DOT_SIZE: f32 = 8.0;
/// A format chip in the header. Fixed width so the row does not reflow as formats appear.
const CHIP_WIDTH: f32 = 56.0;
const CHIP_HEIGHT: f32 = 22.0;
const CHIP_GAP: f32 = 6.0;
/// The band the chips occupy above the grid. Reserved unconditionally, so the cards do not shift
/// as formats appear and disappear — a gallery that reflowed when you filtered it would move the
/// wallpaper you were aiming at.
const CHIP_BAND: f32 = CHIP_HEIGHT + 10.0;
const DOT_GAP: f32 = 8.0;
const DOT_TOP_MARGIN: f32 = 12.0;
const DOT_BOTTOM_PADDING: f32 = 12.0;
use crate::platform::preferences;
use crate::theme::{Palette, Theme, ThemeId};

/// Every colour this panel draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is chosen at run time now. Each
/// drawing function still reads a named field, exactly as it read a named constant before.
#[derive(Debug, Clone, Copy)]
struct Colors {
    panel: Color,
    border: Color,
    accent: Color,
    hover: Color,
    card: Color,
    text: Color,
    text_subtle: Color,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: palette.background,
            border: palette.border,
            accent: palette.primary,
            hover: palette.info,
            card: palette.surface,
            text: palette.text,
            text_subtle: palette.text_subtle,
        }
    }
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    OverlaySession::with_control(WallpaperFeature::new()?, control).run()
}

struct WallpaperFeature {
    /// Resolved once, when the overlay starts. An overlay is a short-lived process, so there is
    /// nothing to re-read: it opens, is looked at, and exits.
    theme: Theme,
    entries: Option<Result<Vec<Entry>, String>>,
    /// What the filter admits, which is what every index in this feature refers to.
    visible: Vec<Entry>,
    /// The format the gallery is narrowed to, or every format.
    filter: Option<ImageFormat>,
    selected: usize,
    hovered: Option<usize>,
    page: usize,
    width: i32,
    height: i32,
    gallery_worker: GalleryWorker,
    thumbnails: HashMap<std::path::PathBuf, Arc<IconPixels>>,
    thumbnail_generation: u64,
    thumbnails_pending: usize,
    discovery_pending: bool,
    selection_started: bool,
}

impl WallpaperFeature {
    fn new() -> Result<Self, String> {
        Ok(Self {
            theme: preferences::theme().map_or(Theme::DEFAULT, ThemeId::theme),
            entries: None,
            visible: Vec::new(),
            filter: None,
            selected: 0,
            hovered: None,
            page: 0,
            width: 0,
            height: 0,
            gallery_worker: GalleryWorker::start()?,
            thumbnails: HashMap::new(),
            thumbnail_generation: 0,
            thumbnails_pending: 0,
            discovery_pending: true,
            selection_started: false,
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

    /// The filters this gallery offers: everything, then one per format present.
    fn filters(&self) -> Vec<Option<ImageFormat>> {
        let mut filters = vec![None];
        // Only offered when there is something to narrow: a single format means the chips could
        // only ever say what the gallery already shows.
        let formats = self.available_formats();
        if formats.len() > 1 {
            filters.extend(formats.into_iter().map(Some));
        }
        filters
    }

    /// Takes a discovery result and narrows it to what the filter admits.
    ///
    /// The only way `entries` is set. Assigning it without refiltering would leave the visible
    /// set empty while the gallery believed it had wallpapers — which is exactly what happened
    /// the first time this was two steps.
    fn adopt_entries(&mut self, entries: Result<Vec<Entry>, String>) {
        self.entries = Some(entries);
        self.refilter();
    }

    /// Rebuilds the visible set and puts the selection somewhere valid inside it.
    fn refilter(&mut self) {
        let filter = self.filter;
        let previous = self
            .visible
            .get(self.selected)
            .map(|entry| entry.path.clone());
        self.visible = self
            .discovered()
            .iter()
            .filter(|entry| filter.is_none_or(|format| entry.format == format))
            .cloned()
            .collect();
        // The same wallpaper stays selected when it survives the change. Narrowing a gallery
        // should not quietly move what you were about to pick.
        self.selected = previous
            .and_then(|path| self.visible.iter().position(|entry| entry.path == path))
            .unwrap_or(0);
        self.page = page_for_index(self.selected);
        self.hovered = None;
    }

    /// Switches which format the gallery shows.
    fn set_filter(&mut self, filter: Option<ImageFormat>) -> OverlayEffect {
        if filter == self.filter {
            return OverlayEffect::None;
        }
        self.filter = filter;
        self.refilter();
        self.request_visible_thumbnails();
        OverlayEffect::Redraw
    }

    fn layout(&self) -> GalleryLayout {
        GalleryLayout::centered(self.width, self.height, page_count(self.entries().len()))
    }

    fn select(&mut self, index: usize) -> OverlayEffect {
        self.select_with(index, apply_async)
    }

    fn select_with(
        &mut self,
        index: usize,
        launch: impl FnOnce(std::path::PathBuf),
    ) -> OverlayEffect {
        if self.selection_started {
            return OverlayEffect::None;
        }
        let Some(path) = self.entries().get(index).map(|entry| entry.path.clone()) else {
            return OverlayEffect::None;
        };
        self.selected = index;
        self.page = page_for_index(index);
        self.selection_started = true;
        launch(path);
        OverlayEffect::Dismiss
    }

    fn move_selection(&mut self, direction: Direction) -> OverlayEffect {
        let Some(selected) = move_grid_selection(self.selected, self.entries().len(), direction)
        else {
            return OverlayEffect::None;
        };
        self.selected = selected;
        let page = page_for_index(selected);
        if self.page != page {
            self.page = page;
            self.request_visible_thumbnails();
        }
        OverlayEffect::Redraw
    }

    fn set_page(&mut self, page: usize) -> OverlayEffect {
        let page = clamp_page(page, self.entries().len());
        if self.page == page {
            return OverlayEffect::None;
        }
        self.page = page;
        let first = page.saturating_mul(PAGE_SIZE);
        if first < self.entries().len() {
            self.selected = first;
        }
        self.request_visible_thumbnails();
        OverlayEffect::Redraw
    }

    fn request_visible_thumbnails(&mut self) {
        let layout = self.layout();
        let Some((width, height)) = thumbnail_dimensions(layout.card(0)) else {
            return;
        };
        let paths: Vec<_> = layout
            .visible_indices(self.entries().len(), self.page)
            .filter_map(|index| {
                let entry = &self.entries()[index];
                entry.format.supports_preview().then(|| entry.path.clone())
            })
            .collect();
        self.thumbnail_generation = self.thumbnail_generation.saturating_add(1);
        self.thumbnails.clear();
        self.thumbnails_pending = paths.len();
        self.gallery_worker
            .request_thumbnails(self.thumbnail_generation, paths, width, height);
    }

    fn update_hover(&mut self, x: i32, y: i32) -> OverlayEffect {
        let hovered = self
            .layout()
            .card_hit(x as f32, y as f32, self.entries().len(), self.page);
        if self.hovered == hovered {
            OverlayEffect::None
        } else {
            self.hovered = hovered;
            OverlayEffect::Redraw
        }
    }
}

impl OverlayFeature for WallpaperFeature {
    fn resized(&mut self, width: i32, height: i32) {
        if self.width == width && self.height == height {
            return;
        }
        self.width = width;
        self.height = height;
        if self.entries.is_some() {
            self.request_visible_thumbnails();
        }
    }

    /// Grows once `entries` loads, independent of any resize — the caller must recompute this
    /// after every render, not only after `resized()`, or the panel's later rows go permanently
    /// unclickable once it grows past whatever input region a resize last established.
    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        GalleryLayout::centered(width, height, page_count(self.entries().len())).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        self.hovered.is_some().then_some(PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::PointerMoved { x, y } => self.update_hover(x, y),
            SessionInputEvent::PointerLeft => {
                if self.hovered.take().is_some() {
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::PointerPressed { x, y, .. } => {
                let layout = self.layout();
                if !layout.panel.contains(x as f32, y as f32) {
                    return OverlayEffect::Dismiss;
                }
                // Chips first: they sit above the cards, so the order only starts to matter if
                // the header ever grows down into the grid.
                let filters = self.filters();
                if let Some(chip) = layout.chip_hit(x as f32, y as f32, filters.len()) {
                    return self.set_filter(filters[chip]);
                }
                if let Some(page) = layout.dot_hit(x as f32, y as f32) {
                    return self.set_page(page);
                }
                layout
                    .card_hit(x as f32, y as f32, self.entries().len(), self.page)
                    .map_or(OverlayEffect::None, |index| self.select(index))
            }
            SessionInputEvent::PointerScrolled { rows } if rows != 0 => {
                self.set_page(self.page.saturating_add_signed(rows.signum() as isize))
            }
            SessionInputEvent::Key { input, .. } => match input {
                KeyInput::Action(KeyAction::Dismiss) => OverlayEffect::Dismiss,
                KeyInput::Action(KeyAction::Activate) => self.select(self.selected),
                KeyInput::Action(KeyAction::Left { .. }) => self.move_selection(Direction::Left),
                KeyInput::Action(KeyAction::Right { .. } | KeyAction::Tab) => {
                    self.move_selection(Direction::Right)
                }
                KeyInput::Action(KeyAction::Up) => self.move_selection(Direction::Up),
                KeyInput::Action(KeyAction::Down) => self.move_selection(Direction::Down),
                _ => OverlayEffect::None,
            },
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, _: bool) -> OverlayScene {
        let layout = GalleryLayout::centered(width, height, page_count(self.entries().len()));
        let colors = Colors::resolve(&self.theme.palette);
        let mut scene = OverlayScene {
            shapes: vec![RoundedRect {
                bounds: layout.panel,
                radii: CornerRadii::all(PANEL_RADIUS),
                fill: colors.panel,
                border: Some(Border {
                    width: 2.0,
                    color: colors.border,
                }),
                softness: 0.85,
                clip: None,
            }],
            ..OverlayScene::default()
        };
        match &self.entries {
            None => {
                for slot in 0..PAGE_SIZE {
                    append_card(&mut scene, layout.card(slot), false, false, colors);
                }
                scene
                    .text
                    .push(message("Loading wallpapers...", layout.panel, colors));
            }
            Some(Err(error)) => scene.text.push(message(error, layout.panel, colors)),
            Some(Ok(entries)) if entries.is_empty() => scene.text.push(message(
                "No supported wallpapers in ~/Wallpapers",
                layout.panel,
                colors,
            )),
            Some(Ok(entries)) => {
                for (slot, index) in layout.visible_indices(entries.len(), self.page).enumerate() {
                    let bounds = layout.card(slot);
                    let selected = index == self.selected;
                    let hovered = self.hovered == Some(index);
                    append_card(&mut scene, bounds, selected, hovered, colors);
                    let entry = &entries[index];
                    if entry.format.supports_preview()
                        && let Some(pixels) = self.thumbnails.get(&entry.path)
                    {
                        scene.images.push(OverlayImage {
                            source: entry.path.clone(),
                            pixels: Some(Arc::clone(pixels)),
                            bounds,
                            corner_radius: CARD_RADIUS,
                        });
                    }
                }
            }
        }
        for (page, bounds) in layout.dots().enumerate() {
            scene
                .shapes
                .push(page_dot(bounds, page == self.page, colors));
        }
        // The chips last, so they draw over anything a full page of cards reached into.
        for (index, filter) in self.filters().into_iter().enumerate() {
            let bounds = layout.chip(index);
            let active = filter == self.filter;
            scene.shapes.push(RoundedRect {
                bounds,
                radii: CornerRadii::all(CHIP_HEIGHT * 0.5),
                fill: if active { colors.accent } else { colors.card },
                border: None,
                softness: 0.85,
                clip: None,
            });
            scene.text.push(OverlayText {
                content: filter.map_or("All", ImageFormat::label).to_owned(),
                baseline: (bounds.x, bounds.y + CHIP_HEIGHT * 0.5 + 4.0),
                style: TextStyle::new(
                    FontStack::UI,
                    11.0,
                    if active { colors.panel } else { colors.text },
                ),
                constraint: Some(TextConstraint {
                    maximum_width: bounds.width,
                    maximum_lines: 1,
                    alignment: TextAlignment::Center,
                    overflow: TextOverflow::Clip,
                }),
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
                GalleryUpdate::Discovered(entries) => {
                    self.discovery_pending = false;
                    self.adopt_entries(entries);
                    self.request_visible_thumbnails();
                    redraw = true;
                }
                GalleryUpdate::Thumbnail {
                    generation,
                    path,
                    pixels,
                } if thumbnail_result_is_current(generation, self.thumbnail_generation) => {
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
    colors: Colors,
) {
    scene.shapes.push(card_shape(bounds, colors));
    if let Some(outline) = card_outline(bounds, selected, hovered, colors) {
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
    colors: Colors,
) -> Option<RoundedRect> {
    let color = if selected {
        colors.accent
    } else if hovered {
        colors.hover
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

fn thumbnail_result_is_current(result_generation: u64, generation: u64) -> bool {
    result_generation == generation
}

fn message(content: &str, panel: Rect, colors: Colors) -> OverlayText {
    OverlayText::new(
        content,
        (panel.x + PANEL_PADDING, panel.y + panel.height - 18.0),
        TextStyle::new(FontStack::UI, 14.0, colors.text),
    )
}

fn page_dot(bounds: Rect, active: bool, colors: Colors) -> RoundedRect {
    RoundedRect {
        bounds,
        radii: CornerRadii::all(DOT_SIZE * 0.5),
        fill: if active {
            colors.accent
        } else {
            colors.text_subtle
        },
        border: active.then_some(Border {
            width: 2.0,
            color: colors.accent,
        }),
        softness: 0.85,
        clip: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
}

fn move_grid_selection(selected: usize, count: usize, direction: Direction) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let target = match direction {
        Direction::Left => selected.saturating_sub(1),
        Direction::Right => selected.saturating_add(1).min(count - 1),
        Direction::Up => selected.saturating_sub(3),
        Direction::Down => selected.saturating_add(3).min(count - 1),
    };
    (target != selected).then_some(target)
}

fn page_for_index(index: usize) -> usize {
    index / PAGE_SIZE
}

fn page_count(count: usize) -> usize {
    count.div_ceil(PAGE_SIZE)
}

fn clamp_page(page: usize, count: usize) -> usize {
    page.min(page_count(count).saturating_sub(1))
}

struct GalleryLayout {
    panel: Rect,
    cards: [Rect; PAGE_SIZE],
    page_count: usize,
    dots_per_row: usize,
}

impl GalleryLayout {
    /// One filter chip, laid out left to right along the top of the panel.
    ///
    /// Above the cards, so a press can never be ambiguous between a chip and a wallpaper.
    fn chip(&self, index: usize) -> Rect {
        Rect::new(
            self.panel.x + PANEL_PADDING + index as f32 * (CHIP_WIDTH + CHIP_GAP),
            self.panel.y + PANEL_PADDING * 0.5,
            CHIP_WIDTH,
            CHIP_HEIGHT,
        )
    }

    fn chip_hit(&self, x: f32, y: f32, count: usize) -> Option<usize> {
        (0..count).find(|index| self.chip(*index).contains(x, y))
    }

    fn centered(width: i32, height: i32, page_count: usize) -> Self {
        let panel_width = (width.max(0) as f32 - 32.0).clamp(240.0, PANEL_WIDTH);
        let inner_width = panel_width - PANEL_PADDING * 2.0;
        let card_width = (inner_width - GAP * 2.0) / 3.0;
        let card_height = card_width * 9.0 / 16.0;
        let dots_per_row = ((inner_width + DOT_GAP) / (DOT_SIZE + DOT_GAP)) as usize;
        let dot_rows = page_count.div_ceil(dots_per_row);
        let dots_height = if dot_rows == 0 {
            0.0
        } else {
            DOT_TOP_MARGIN
                + dot_rows as f32 * DOT_SIZE
                + dot_rows.saturating_sub(1) as f32 * DOT_GAP
                + DOT_BOTTOM_PADDING
        };
        let panel_height = PANEL_PADDING + CHIP_BAND + card_height * 3.0 + GAP * 2.0 + dots_height;
        let panel = Rect::centered(
            width.max(0) as f32,
            height.max(0) as f32,
            panel_width,
            panel_height,
        );
        let cards = std::array::from_fn(|slot| {
            let column = slot % 3;
            let row = slot / 3;
            Rect::new(
                panel.x + PANEL_PADDING + column as f32 * (card_width + GAP),
                panel.y + PANEL_PADDING + CHIP_BAND + row as f32 * (card_height + GAP),
                card_width,
                card_height,
            )
        });
        Self {
            panel,
            cards,
            page_count,
            dots_per_row,
        }
    }

    fn card(&self, slot: usize) -> Rect {
        self.cards[slot]
    }

    fn visible_indices(&self, count: usize, page: usize) -> impl Iterator<Item = usize> {
        let start = page.saturating_mul(PAGE_SIZE);
        start..start.saturating_add(PAGE_SIZE).min(count)
    }

    fn card_hit(&self, x: f32, y: f32, count: usize, page: usize) -> Option<usize> {
        self.visible_indices(count, page)
            .enumerate()
            .find_map(|(slot, index)| self.cards[slot].contains(x, y).then_some(index))
    }

    fn dots(&self) -> impl Iterator<Item = Rect> + '_ {
        (0..self.page_count).map(move |page| {
            let row = page / self.dots_per_row;
            let first = row * self.dots_per_row;
            let count = (self.page_count - first).min(self.dots_per_row);
            let column = page % self.dots_per_row;
            let width = count as f32 * DOT_SIZE + count.saturating_sub(1) as f32 * DOT_GAP;
            Rect::new(
                self.panel.x
                    + (self.panel.width - width) * 0.5
                    + column as f32 * (DOT_SIZE + DOT_GAP),
                self.panel.y + self.panel.height
                    - DOT_BOTTOM_PADDING
                    - DOT_SIZE
                    - (self.page_count.div_ceil(self.dots_per_row) - row - 1) as f32
                        * (DOT_SIZE + DOT_GAP),
                DOT_SIZE,
                DOT_SIZE,
            )
        })
    }

    fn dot_hit(&self, x: f32, y: f32) -> Option<usize> {
        self.dots().position(|dot| dot.contains(x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: Colors = Colors::resolve(&Theme::DEFAULT.palette);
    use crate::platform::wallpaper::ImageFormat;

    #[test]
    fn selecting_valid_entry_launches_once_and_dismisses() {
        let path = std::path::PathBuf::from("/wallpaper.png");
        let mut feature = WallpaperFeature::new().expect("gallery worker starts");
        feature.adopt_entries(Ok(vec![Entry {
            path: path.clone(),
            format: ImageFormat::Png,
        }]));
        let mut launched = Vec::new();

        assert_eq!(
            feature.select_with(1, |path| launched.push(path)),
            OverlayEffect::None
        );
        assert!(launched.is_empty());
        assert_eq!(
            feature.select_with(0, |path| launched.push(path)),
            OverlayEffect::Dismiss
        );
        assert_eq!(launched, vec![path]);
        assert_eq!(
            feature.select_with(0, |path| launched.push(path)),
            OverlayEffect::None
        );
        assert_eq!(launched.len(), 1);
    }

    #[test]
    fn panel_bounds_matches_the_rect_hit_testing_already_uses() {
        let feature = WallpaperFeature::new().expect("gallery worker starts");

        assert_eq!(
            feature.panel_bounds(1920, 1080),
            GalleryLayout::centered(1920, 1080, page_count(feature.entries().len())).panel
        );
    }

    #[test]
    fn panel_bounds_grows_once_entries_load_independent_of_any_resize() {
        // The session recomputes this after every render, not only on resize — entries arrive
        // asynchronously via background_ready, with no resize involved at all. If a later change
        // ever ties the input region back to resize only, this is the test that should catch it.
        let mut feature = WallpaperFeature::new().expect("gallery worker starts");
        let before = feature.panel_bounds(1920, 1080);

        feature.adopt_entries(Ok(vec![
            Entry {
                path: std::path::PathBuf::from("/wallpaper.png"),
                format: ImageFormat::Png,
            };
            128
        ]));

        assert!(feature.panel_bounds(1920, 1080).height > before.height);
    }

    #[test]
    fn page_count_is_derived_from_discovered_entries() {
        assert_eq!(page_count(0), 0);
        assert_eq!(page_count(1), 1);
        assert_eq!(page_count(PAGE_SIZE), 1);
        assert_eq!(page_count(PAGE_SIZE + 1), 2);
        assert_eq!(page_count(108), 12);
        assert_eq!(page_for_index(0), 0);
        assert_eq!(page_for_index(9), 1);
        assert_eq!(page_for_index(99), 11);
    }

    #[test]
    fn navigation_is_grid_shaped_and_stays_within_available_entries() {
        assert_eq!(move_grid_selection(4, 10, Direction::Left), Some(3));
        assert_eq!(move_grid_selection(4, 10, Direction::Up), Some(1));
        assert_eq!(move_grid_selection(7, 10, Direction::Down), Some(9));
        assert_eq!(move_grid_selection(0, 10, Direction::Left), None);
    }

    #[test]
    fn selection_page_is_derived_from_the_selected_index() {
        assert_eq!(page_for_index(9), 1);
        assert_eq!(page_for_index(108), 12);
    }

    #[test]
    fn layout_has_a_centered_three_by_three_grid_and_dynamic_page_dots() {
        let layout = GalleryLayout::centered(1920, 1080, 10);
        assert_eq!(layout.cards.len(), PAGE_SIZE);
        assert!(layout.panel.contains(960.0, 540.0));
        let dots = layout.dots().collect::<Vec<_>>();
        assert_eq!(dots.len(), 10);
        assert_eq!(
            dots[0].x + dots[9].x + DOT_SIZE,
            layout.panel.x * 2.0 + layout.panel.width
        );
    }

    #[test]
    fn page_dots_paint_only_the_active_page_with_accent() {
        let layout = GalleryLayout::centered(1920, 1080, 44);
        let active = page_dot(
            layout.dots().nth(43).expect("valid active page dot"),
            true,
            COLORS,
        );
        let inactive = page_dot(
            layout.dots().nth(42).expect("valid inactive page dot"),
            false,
            COLORS,
        );

        assert_eq!(active.fill, COLORS.accent);
        assert_eq!(
            active.border.expect("active dot border").color,
            COLORS.accent
        );
        assert_ne!(inactive.fill, COLORS.accent);
        assert_eq!(inactive.border, None);
    }

    #[test]
    fn clicking_a_page_dot_navigates_to_its_page() {
        let layout = GalleryLayout::centered(1920, 1080, 10);
        let dots = layout.dots().collect::<Vec<_>>();
        let target = 7;
        let dot = dots[target];

        assert_eq!(
            layout.dot_hit(dot.x + DOT_SIZE * 0.5, dot.y + DOT_SIZE * 0.5),
            Some(target)
        );
        assert_eq!(clamp_page(target, 10 * PAGE_SIZE), target);
    }

    #[test]
    fn empty_and_single_page_dot_layouts_are_safe() {
        let layout = GalleryLayout::centered(1920, 1080, 0);

        assert_eq!(layout.dots().count(), 0);
        assert_eq!(layout.dot_hit(0.0, 0.0), None);
        let single_page = GalleryLayout::centered(1920, 1080, 1);
        assert_eq!(single_page.dots().count(), 1);
        assert_eq!(clamp_page(99, 1), 0);
    }

    #[test]
    fn wrapped_page_dots_stay_inside_the_panel_and_remain_clickable() {
        let layout = GalleryLayout::centered(1920, 1080, 128);
        let dots = layout.dots().collect::<Vec<_>>();

        assert!(layout.panel.height > GalleryLayout::centered(1920, 1080, 40).panel.height);
        assert_eq!(dots.len(), 128);
        for (page, dot) in dots.iter().copied().enumerate() {
            assert!(dot.x >= layout.panel.x);
            assert!(dot.x + dot.width <= layout.panel.x + layout.panel.width);
            assert!(dot.y >= layout.panel.y);
            assert!(dot.y + dot.height <= layout.panel.y + layout.panel.height);
            let x = dot.x + dot.width * 0.5;
            let y = dot.y + dot.height * 0.5;
            assert!(layout.panel.contains(x, y));
            assert_eq!(layout.dot_hit(x, y), Some(page));
        }
    }

    #[test]
    fn page_demand_contains_only_the_nine_visible_cards() {
        let layout = GalleryLayout::centered(1920, 1080, 3);
        assert_eq!(
            layout.visible_indices(27, 1).collect::<Vec<_>>(),
            (9..18).collect::<Vec<_>>()
        );
    }

    #[test]
    fn last_page_contains_only_remaining_entries() {
        let layout = GalleryLayout::centered(1920, 1080, 4);
        assert_eq!(
            layout.visible_indices(29, 3).collect::<Vec<_>>(),
            (27..29).collect::<Vec<_>>()
        );
    }

    #[test]
    fn high_index_navigation_and_page_requests_clamp_to_discovered_entries() {
        assert_eq!(move_grid_selection(104, 109, Direction::Right), Some(105));
        assert_eq!(move_grid_selection(106, 109, Direction::Down), Some(108));
        assert_eq!(page_for_index(108), 12);
        assert_eq!(clamp_page(99, 109), 12);
        assert_eq!(clamp_page(0, 0), 0);
    }

    #[test]
    fn stale_thumbnail_generation_is_rejected() {
        assert!(thumbnail_result_is_current(3, 3));
        assert!(!thumbnail_result_is_current(2, 3));
    }

    #[test]
    fn selected_card_outline_wins_over_hover() {
        let outline = card_outline(Rect::new(1.0, 2.0, 3.0, 4.0), true, true, COLORS)
            .expect("selected cards have an outline");

        assert_eq!(
            outline.border.expect("outline has a border").color,
            COLORS.accent
        );
    }

    #[test]
    fn inactive_card_has_no_outline() {
        assert!(card_outline(Rect::new(1.0, 2.0, 3.0, 4.0), false, false, COLORS).is_none());
    }

    #[test]
    fn card_outline_is_placed_in_the_top_overlay_layer() {
        let bounds = Rect::new(1.0, 2.0, 3.0, 4.0);
        let mut scene = OverlayScene {
            images: vec![OverlayImage::new("preview.png", bounds)],
            ..OverlayScene::default()
        };

        append_card(&mut scene, bounds, false, true, COLORS);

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
        let mut feature = WallpaperFeature::new().expect("feature");
        feature.resized(1920, 1080);
        feature.adopt_entries(Ok(vec![
            Entry {
                path: "/w/a.png".into(),
                format: ImageFormat::Png,
            },
            Entry {
                path: "/w/b.jpg".into(),
                format: ImageFormat::Jpeg,
            },
            Entry {
                path: "/w/c.png".into(),
                format: ImageFormat::Png,
            },
        ]));
        feature
    }

    #[test]
    fn a_filter_narrows_the_gallery_to_one_format() {
        let mut feature = mixed();
        assert_eq!(feature.entries().len(), 3);

        feature.set_filter(Some(ImageFormat::Png));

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

        feature.set_filter(Some(ImageFormat::Png));

        // Narrowing a gallery must not quietly move what you were about to pick.
        assert_eq!(feature.entries()[feature.selected].path, chosen);
    }

    #[test]
    fn filtering_past_the_selection_lands_somewhere_valid() {
        let mut feature = mixed();
        feature.selected = 2;

        feature.set_filter(Some(ImageFormat::Jpeg));

        // The chosen entry is not in this view, so it falls to the first rather than pointing
        // past the end of a shorter list.
        assert_eq!(feature.selected, 0);
        assert!(feature.selected < feature.entries().len());
    }

    #[test]
    fn one_format_offers_no_chips_to_press() {
        let mut feature = WallpaperFeature::new().expect("feature");
        feature.adopt_entries(Ok(vec![Entry {
            path: "/w/only.png".into(),
            format: ImageFormat::Png,
        }]));

        // Chips that could only ever say what the gallery already shows are not controls.
        assert_eq!(feature.filters(), vec![None]);
    }

    #[test]
    fn a_mixed_gallery_offers_every_format_it_holds_and_nothing_else() {
        let feature = mixed();

        assert_eq!(
            feature.filters(),
            vec![None, Some(ImageFormat::Jpeg), Some(ImageFormat::Png)]
        );
    }

    #[test]
    fn selecting_the_view_already_shown_costs_nothing() {
        let mut feature = mixed();

        assert_eq!(feature.set_filter(None), OverlayEffect::None);
    }

    #[test]
    fn chips_sit_above_every_card() {
        let layout = GalleryLayout::centered(1920, 1080, 2);

        for index in 0..4 {
            let chip = layout.chip(index);
            // Otherwise a press could be ambiguous between narrowing the gallery and choosing a
            // wallpaper — and one of those is much harder to undo.
            assert!(chip.y + chip.height <= layout.card(0).y);
            assert_eq!(layout.chip_hit(chip.x + 1.0, chip.y + 1.0, 4), Some(index));
        }
        assert_eq!(layout.chip_hit(0.0, 0.0, 4), None);
    }
}
