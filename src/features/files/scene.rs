//! What the window looks like, from values alone.

use super::drag::Mark;
use super::layout::{
    Crumb, Layout, PADDING, ROW_ICON, Target, contained, crumb_gap, crumb_label, eject, tile,
};
use super::menu::order_mark;
use super::model::{Browser, Contents, SortKey, ViewMode};
use super::sidebar::{Leads, Row};
use crate::platform::files::{FileEntry, FolderError};
use crate::platform::icon::IconPixels;
use crate::platform::local_time::local_time;
use crate::platform::places::{Location, PlaceKind};
use crate::runtime::overlay::editor::Line;
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayImage, OverlayScene,
    OverlayText,
};
use crate::shared::i18n::{Language, tr};
use crate::shared::ui::role::{self, ChoiceColors};
use crate::shared::ui::{
    Border, Color, ControlColors, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment,
    TextConstraint, TextOverflow, TextStyle, control, field,
};
use crate::theme::{Palette, Theme};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

const TEXT_SIZE: f32 = 14.0;
const DETAIL_SIZE: f32 = 13.0;
const SECTION_SIZE: f32 = 12.0;
const ROW_RADIUS: f32 = Theme::DEFAULT.metrics.radius.md;
const TILE_RADIUS: f32 = Theme::DEFAULT.metrics.radius.lg;
const PICTURE_RADIUS: f32 = 6.0;
const TILE_ICON: f32 = 64.0;
pub(super) const PREVIEW_LINE: f32 = 20.0;

const GLYPH_FOLDER: &str = "\u{f07b}";
const GLYPH_FILE: &str = "\u{f15b}";

/// Pictures by path. `None` is one that was asked for and cannot be made.
pub(super) type Thumbnails = HashMap<PathBuf, Option<Arc<IconPixels>>>;

/// What the open preview has to show.
pub(super) enum Shown {
    Loading,
    Picture(Arc<IconPixels>),
    Text { lines: Vec<String>, scroll: usize },
    Unavailable,
}

pub(super) struct View<'a> {
    pub(super) theme: &'a Theme,
    pub(super) language: Language,
    pub(super) layout: Layout,
    pub(super) browser: &'a Browser,
    pub(super) crumbs: &'a [Crumb],
    pub(super) rows: &'a [Row],
    pub(super) thumbnails: &'a Thumbnails,
    pub(super) preview: Option<&'a Shown>,
    pub(super) hovered: Option<Target>,
    /// The path being typed, in place of its steps.
    pub(super) typed_path: Option<Line<'a>>,
    pub(super) filter: Line<'a>,
    pub(super) filter_focused: bool,
    /// Nothing under a question takes keys, so the filter is drawn as it stands.
    pub(super) asking: bool,
    /// The box being dragged over the listing, where it is on screen.
    pub(super) band: Option<Rect>,
    /// Where what is being dragged would go.
    pub(super) drop: Option<Mark>,
    /// What this window is dragging, and where the pointer has it.
    pub(super) dragged: Option<((f32, f32), String)>,
    pub(super) job: Option<Job>,
    /// Which entries are waiting to be moved.
    pub(super) cut: &'a dyn Fn(&FileEntry) -> bool,
}

/// What the status line says about something being done.
#[derive(Debug, Clone, Copy)]
pub(super) struct Job {
    pub(super) fraction: Option<f32>,
}

/// The style a step of the path is drawn in, for whoever measures it first.
pub(super) fn crumb_style() -> TextStyle {
    TextStyle::new(FontStack::UI, TEXT_SIZE, Color::TRANSPARENT)
}

pub(super) fn compose(view: &View<'_>) -> OverlayScene {
    let palette = &view.theme.palette;
    let mut scene = OverlayScene::default();
    let window = view.layout.window;
    scene.shapes.push(ground(
        Rect::new(0.0, 0.0, window.width + 2.0, window.height),
        role::panel_plate(palette),
    ));
    sidebar(&mut scene, view);
    toolbar(&mut scene, view);
    match view.preview {
        Some(shown) => preview(&mut scene, view, shown),
        None => listing(&mut scene, view),
    }
    if let Some(band) = view.band {
        let accent = ChoiceColors::resolve(palette).selected;
        let mut shape = plate(band, 2.0, accent.multiplied_alpha(0.2));
        shape.border = Some(Border {
            width: 1.0,
            color: accent,
        });
        scene.overlays.push(shape);
    }
    if let Some(bounds) = view.drop.and_then(|mark| marked(view, mark)) {
        let accent = ChoiceColors::resolve(palette).selected;
        let mut shape = plate(bounds, ROW_RADIUS, accent.multiplied_alpha(0.15));
        shape.border = Some(Border {
            width: 2.0,
            color: accent,
        });
        scene.overlays.push(shape);
    }
    if let Some((point, label)) = &view.dragged {
        carried(&mut scene, *point, label, palette);
    }
    match view.job {
        Some(job) => progress(&mut scene, view, job),
        None => status(&mut scene, view),
    }
    scene
}

/// The part of the window that lights up for a place something can be let go in.
fn marked(view: &View<'_>, mark: Mark) -> Option<Rect> {
    match mark {
        Mark::Listing => Some(view.layout.content),
        Mark::On(Target::Place(index)) => view.layout.places(view.rows).get(index).copied(),
        Mark::On(Target::Crumb(at)) => {
            let crumbs = view.layout.crumbs(view.crumbs).into_iter();
            crumbs
                .clone()
                .find_map(|(index, bounds)| (index == at).then_some(bounds))
        }
        Mark::On(Target::Entry(at)) => {
            let window = view
                .layout
                .grid
                .visible(view.browser.count(), view.browser.scroll);
            let slot = window.into_iter().position(|index| index == at)?;
            Some(view.layout.plate(slot))
        }
        Mark::On(_) => None,
    }
}

/// What goes with the pointer while it is over this window, clear of the pointer itself.
fn carried(scene: &mut OverlayScene, point: (f32, f32), label: &str, palette: &Palette) {
    const WIDTH: f32 = 180.0;
    let bounds = Rect::new(point.0 + 14.0, point.1 + 10.0, WIDTH, 30.0);
    let mut sheet = plate(bounds, ROW_RADIUS, palette.surface_raised);
    sheet.border = Some(Border {
        width: 1.0,
        color: palette.border,
    });
    scene.overlays.push(sheet);
    let text = Rect::new(bounds.x + 10.0, bounds.y, WIDTH - 20.0, bounds.height);
    over(
        scene,
        label,
        text,
        DETAIL_SIZE,
        palette.text,
        TextAlignment::Start,
    );
}

/// Text over everything else, cut to its own box: what a menu and a question are written in.
pub(super) fn over(
    scene: &mut OverlayScene,
    content: &str,
    bounds: Rect,
    size: f32,
    ink: Color,
    alignment: TextAlignment,
) {
    let text = line(content.to_owned(), bounds, size, ink, alignment);
    // The box is as tall as its line; a letter that hangs below it must not be cut.
    let clip = Rect::new(bounds.x, bounds.y - 4.0, bounds.width, bounds.height + 8.0);
    scene.scissored_text.push((clip, text));
}

pub(super) fn over_glyph(
    scene: &mut OverlayScene,
    content: &str,
    bounds: Rect,
    size: f32,
    ink: Color,
) {
    let mut text = line(content.to_owned(), bounds, size, ink, TextAlignment::Center);
    text.style = TextStyle::new(FontStack::SYMBOLS, size, ink);
    text.baseline.1 = bounds.glyph_baseline(size);
    scene.scissored_text.push((bounds, text));
}

fn progress(scene: &mut OverlayScene, view: &View<'_>, job: Job) {
    let palette = &view.theme.palette;
    let (status, cancel) = (view.layout.status, view.layout.cancel_job());
    let label = tr(view.language, "Working…");
    let text = match job.fraction {
        Some(fraction) => format!("{label} {} %", (fraction * 100.0) as u32),
        None => label.to_owned(),
    };
    let words = Rect::new(status.x, status.y, 130.0, status.height);
    scene.text.push(line(
        text,
        words,
        DETAIL_SIZE,
        palette.text,
        TextAlignment::Start,
    ));
    let left = words.x + words.width;
    let track = Rect::new(
        left,
        status.y + status.height * 0.5 - 2.0,
        (cancel.x - PADDING - left).max(0.0),
        4.0,
    );
    scene.shapes.push(plate(track, 2.0, palette.surface_raised));
    if let Some(fraction) = job.fraction {
        let done = Rect::new(track.x, track.y, track.width * fraction, track.height);
        scene.shapes.push(plate(done, 2.0, palette.primary));
    }
    let colors = ControlColors::resolve(palette);
    let hovered = view.hovered == Some(Target::CancelJob);
    scene
        .shapes
        .push(control::circle(cancel, colors.fill(hovered)));
    scene.icon_glyphs.push(glyph(
        control::DISMISS_GLYPH,
        cancel,
        control::GLYPH_SIZE,
        colors.mark(hovered),
    ));
}

fn sidebar(scene: &mut OverlayScene, view: &View<'_>) {
    let palette = &view.theme.palette;
    let Some(bounds) = view.layout.sidebar else {
        return;
    };
    scene.shapes.push(ground(bounds, palette.surface));
    for (section, band) in view.layout.sections(view.rows) {
        // Level with the marks under it.
        let title = Rect::new(
            band.x + PADDING,
            band.y,
            band.width - PADDING * 2.0,
            band.height,
        );
        scene.text.push(line(
            tr(view.language, section.title()).to_owned(),
            title,
            SECTION_SIZE,
            palette.text_muted,
            TextAlignment::Start,
        ));
    }
    let places = view.layout.places(view.rows);
    for (index, (row, bounds)) in view.rows.iter().zip(places).enumerate() {
        let here = row.is_at(view.browser.location());
        let ejecting = view.hovered == Some(Target::Eject(index));
        let ink = row_plate(
            scene,
            bounds,
            ROW_RADIUS,
            here,
            ejecting || view.hovered == Some(Target::Place(index)),
            palette,
        );
        // A drive that is not mounted is there to be opened, and quieter than what already is.
        let quiet = row.busy || matches!(row.leads, Leads::Unmounted(_));
        let ink = if quiet && !here {
            palette.text_muted
        } else {
            ink
        };
        let icon = Rect::new(
            bounds.x + PADDING,
            bounds.y + (bounds.height - ROW_ICON) * 0.5,
            ROW_ICON,
            ROW_ICON,
        );
        scene
            .icon_glyphs
            .push(glyph(place_glyph(row.kind), icon, 16.0, ink));
        let label = match (&row.name, &row.leads) {
            (Some(name), _) => name.clone(),
            (None, Leads::To(Location::Trash)) => tr(view.language, "Trash").to_owned(),
            (None, Leads::To(Location::Folder(path))) if row.kind != PlaceKind::Home => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                name.to_string_lossy().into_owned()
            }
            (None, _) => tr(view.language, "Home").to_owned(),
        };
        let left = icon.x + icon.width + 10.0;
        let mut right = bounds.x + bounds.width - PADDING;
        if row.eject.is_some() {
            let button = eject(bounds);
            right = button.x - 4.0;
            if ejecting {
                scene
                    .shapes
                    .push(control::circle(button, palette.surface_raised));
            }
            // On the accent of the open folder the button keeps the ink of its row.
            let mark = if ejecting { palette.text } else { ink };
            let mark_glyph = if row.busy { "\u{f141}" } else { "\u{f052}" };
            scene
                .icon_glyphs
                .push(glyph(mark_glyph, button, 12.0, mark));
        }
        let room = Rect::new(left, bounds.y, (right - left).max(0.0), bounds.height);
        scene
            .text
            .push(line(label, room, TEXT_SIZE, ink, TextAlignment::Start));
    }
}

/// The sidebar is this shell's own furniture and wears its glyphs, like the bar and the panels. The
/// icon theme is for what is being looked at.
const fn place_glyph(kind: PlaceKind) -> &'static str {
    match kind {
        PlaceKind::Home => "\u{f015}",
        PlaceKind::Desktop => "\u{f108}",
        PlaceKind::Downloads => "\u{f019}",
        PlaceKind::Documents => "\u{f15c}",
        PlaceKind::Pictures => "\u{f03e}",
        PlaceKind::Music => "\u{f001}",
        PlaceKind::Videos => "\u{f008}",
        PlaceKind::Trash => "\u{f1f8}",
        PlaceKind::Drive => "\u{f0a0}",
    }
}

fn refusal(error: &FolderError, language: Language) -> String {
    let reason = match error {
        FolderError::Denied => "You do not have permission to open this folder",
        FolderError::Missing => "This folder does not exist",
        FolderError::NotAFolder => "This is not a folder",
        FolderError::Other(message) => {
            return format!(
                "{}: {message}",
                tr(language, "This folder cannot be opened")
            );
        }
    };
    tr(language, reason).to_owned()
}

fn toolbar(scene: &mut OverlayScene, view: &View<'_>) {
    let palette = &view.theme.palette;
    let browser = view.browser;
    let colors = ControlColors::resolve(palette);
    let choice = ChoiceColors::resolve(palette);
    for (target, bounds) in view.layout.buttons() {
        let (mark, enabled, on) = match target {
            Target::Back => ("\u{f053}", browser.can_go_back(), false),
            Target::Forward => ("\u{f054}", browser.can_go_forward(), false),
            Target::Up => ("\u{f077}", browser.can_go_up(), false),
            Target::Primary if browser.in_trash() => ("\u{f05e9}", browser.can_empty(), false),
            Target::Primary => ("\u{f0257}", browser.contents == Contents::Ready, false),
            Target::Hidden if browser.show_hidden => ("\u{f06e}", true, true),
            Target::Hidden => ("\u{f070}", true, false),
            // The mark is the view a press brings, not the one already in front of you.
            Target::View if browser.view == ViewMode::List => ("\u{f00a}", true, false),
            _ => ("\u{f03a}", true, false),
        };
        let hovered = enabled && view.hovered == Some(target);
        let rest = if enabled { colors.ink } else { palette.border };
        let (fill, ink) = choice.paint(on, hovered, colors.background, rest);
        scene.shapes.push(control::circle(bounds, fill));
        scene
            .icon_glyphs
            .push(glyph(mark, bounds, control::GLYPH_SIZE, ink));
    }
    if let Some(typed) = view.typed_path {
        let field = view.layout.path_field();
        scene.shapes.push(field.rounded_rect(palette));
        typed.draw(scene, field, palette, tr(view.language, "Path"));
    }
    let crumbs = match view.typed_path {
        Some(_) => Vec::new(),
        None => view.layout.crumbs(view.crumbs),
    };
    let last = view.crumbs.len().saturating_sub(1);
    for (place, (index, bounds)) in crumbs.into_iter().enumerate() {
        if place > 0 {
            scene.icon_glyphs.push(glyph(
                "\u{f054}",
                crumb_gap(bounds),
                8.0,
                palette.text_subtle,
            ));
        }
        let hovered = view.hovered == Some(Target::Crumb(index));
        if hovered {
            scene.shapes.push(plate(
                bounds,
                bounds.height * 0.5,
                role::neutral_hover(palette),
            ));
        }
        let ink = if index == last || hovered {
            palette.text
        } else {
            palette.text_muted
        };
        scene.text.push(line(
            view.crumbs[index].label.clone(),
            crumb_label(bounds),
            TEXT_SIZE,
            ink,
            TextAlignment::Start,
        ));
    }
    let field = view.layout.filter().focused(view.filter_focused);
    if !view.asking {
        view.filter
            .search(scene, field, palette, tr(view.language, "Search..."), false);
        return;
    }
    scene.shapes.push(field.rounded_rect(palette));
    let (typed, ink) = match browser.query.text() {
        "" => (tr(view.language, "Search..."), palette.text_muted),
        typed => (typed, palette.text),
    };
    scene.text.push(line(
        typed.to_owned(),
        field.layout().text_bounds(),
        field::TEXT_SIZE,
        ink,
        TextAlignment::Start,
    ));
}

fn listing(scene: &mut OverlayScene, view: &View<'_>) {
    let palette = &view.theme.palette;
    let browser = view.browser;
    column_titles(scene, view);
    let notice = match &browser.contents {
        // Said only by the status line: most folders arrive before a word here could be read.
        Contents::Loading => return,
        Contents::Failed(error) => Some(refusal(error, view.language)),
        Contents::Ready if browser.count() > 0 => None,
        Contents::Ready if browser.query.text().is_empty() => {
            let empty = if browser.in_trash() {
                "The trash is empty"
            } else {
                "This folder is empty"
            };
            Some(tr(view.language, empty).to_owned())
        }
        Contents::Ready => Some(tr(view.language, "Nothing matches").to_owned()),
    };
    if let Some(notice) = notice {
        scene.text.push(line(
            notice,
            view.layout.content,
            TEXT_SIZE,
            palette.text_muted,
            TextAlignment::Center,
        ));
        return;
    }
    let window = view.layout.grid.visible(browser.count(), browser.scroll);
    for (slot, index) in window.enumerate() {
        let Some(entry) = browser.entry(index) else {
            continue;
        };
        let bounds = view.layout.plate(slot);
        let picked = browser.selection.contains(index);
        let hovered = view.hovered == Some(Target::Entry(index));
        match browser.view {
            ViewMode::List => row(scene, view, entry, bounds, picked, hovered),
            ViewMode::Grid => card(scene, view, entry, bounds, picked, hovered),
        }
    }
}

fn column_titles(scene: &mut OverlayScene, view: &View<'_>) {
    let palette = &view.theme.palette;
    for (key, bounds) in view.layout.column_titles() {
        let name = tr(
            view.language,
            match key {
                SortKey::Name => "Name",
                SortKey::Size => "Size",
                SortKey::Modified => "Modified",
            },
        );
        let sorted = view.browser.sort == key;
        let label = match (sorted, view.browser.descending) {
            (false, _) => name.to_owned(),
            (true, descending) => format!("{name} {}", order_mark(descending)),
        };
        let ink = if sorted || view.hovered == Some(Target::Column(key)) {
            palette.text
        } else {
            palette.text_muted
        };
        scene
            .text
            .push(line(label, bounds, DETAIL_SIZE, ink, alignment(key)));
    }
}

/// Sizes line up on their units; everything else starts where its column does.
const fn alignment(key: SortKey) -> TextAlignment {
    match key {
        SortKey::Size => TextAlignment::End,
        SortKey::Name | SortKey::Modified => TextAlignment::Start,
    }
}

fn row(
    scene: &mut OverlayScene,
    view: &View<'_>,
    entry: &FileEntry,
    bounds: Rect,
    picked: bool,
    hovered: bool,
) {
    let palette = &view.theme.palette;
    let ink = row_plate(scene, bounds, ROW_RADIUS, picked, hovered, palette);
    let quiet = if picked { ink } else { palette.text_muted };
    let ink = if (view.cut)(entry) { quiet } else { ink };
    let (name, rest) = view.layout.columns(bounds);
    let icon = Rect::new(
        name.x,
        bounds.y + (bounds.height - ROW_ICON) * 0.5,
        ROW_ICON,
        ROW_ICON,
    );
    file_icon(scene, entry, icon, quiet);
    let text = ROW_ICON + 10.0;
    let label = Rect::new(
        name.x + text,
        name.y,
        (name.width - text).max(0.0),
        name.height,
    );
    scene
        .text
        .push(file_name(entry, label, ink, TextAlignment::Start));
    let Some((size, modified)) = rest else { return };
    if !entry.is_directory() {
        scene.text.push(line(
            human_size(entry.bytes),
            size,
            DETAIL_SIZE,
            quiet,
            alignment(SortKey::Size),
        ));
    }
    if let Some(when) = entry.modified.and_then(date) {
        scene.text.push(line(
            when,
            modified,
            DETAIL_SIZE,
            quiet,
            alignment(SortKey::Modified),
        ));
    }
}

fn card(
    scene: &mut OverlayScene,
    view: &View<'_>,
    entry: &FileEntry,
    bounds: Rect,
    picked: bool,
    hovered: bool,
) {
    let palette = &view.theme.palette;
    let ink = row_plate(scene, bounds, TILE_RADIUS, picked, hovered, palette);
    let ink = if !picked && (view.cut)(entry) {
        palette.text_muted
    } else {
        ink
    };
    let (picture, label) = tile(bounds);
    match view.thumbnails.get(&entry.path) {
        Some(Some(pixels)) => scene.images.push(image(entry, pixels, picture)),
        _ => file_icon(
            scene,
            entry,
            contained(picture, (TILE_ICON, TILE_ICON)),
            if picked { ink } else { palette.text_muted },
        ),
    }
    scene
        .text
        .push(file_name(entry, label, ink, TextAlignment::Center));
}

fn preview(scene: &mut OverlayScene, view: &View<'_>, shown: &Shown) {
    let palette = &view.theme.palette;
    let Some(entry) = view.browser.selected_entry() else {
        return;
    };
    let close = view.layout.close_preview();
    let colors = ControlColors::resolve(palette);
    let hovered = view.hovered == Some(Target::ClosePreview);
    scene
        .shapes
        .push(control::circle(close, colors.fill(hovered)));
    scene.icon_glyphs.push(glyph(
        control::DISMISS_GLYPH,
        close,
        control::GLYPH_SIZE,
        colors.mark(hovered),
    ));
    let title = Rect::new(
        view.layout.content.x,
        close.y,
        (close.x - view.layout.content.x - PADDING).max(0.0),
        close.height,
    );
    scene
        .text
        .push(file_name(entry, title, palette.text, TextAlignment::Start));
    let bounds = view.layout.preview();
    match shown {
        Shown::Loading => {}
        Shown::Picture(pixels) => scene.images.push(image(entry, pixels, bounds)),
        Shown::Text { lines, scroll } => {
            scene
                .shapes
                .push(plate(bounds, TILE_RADIUS, palette.surface));
            let visible = preview_lines(bounds);
            for (slot, content) in lines.iter().skip(*scroll).take(visible).enumerate() {
                let row = Rect::new(
                    bounds.x + PADDING,
                    bounds.y + PADDING + slot as f32 * PREVIEW_LINE,
                    (bounds.width - PADDING * 2.0).max(0.0),
                    PREVIEW_LINE,
                );
                if !content.is_empty() {
                    scene.text.push(line(
                        content.clone(),
                        row,
                        DETAIL_SIZE,
                        palette.text,
                        TextAlignment::Start,
                    ));
                }
            }
        }
        Shown::Unavailable => {
            let icon = contained(bounds, (96.0, 96.0));
            file_icon(scene, entry, icon, palette.text_muted);
            let below = Rect::new(bounds.x, icon.y + icon.height + PADDING, bounds.width, 24.0);
            scene.text.push(line(
                tr(view.language, "No preview for this file").to_owned(),
                below,
                TEXT_SIZE,
                palette.text_muted,
                TextAlignment::Center,
            ));
        }
    }
}

/// How many lines of text the preview box shows at once.
pub(super) fn preview_lines(bounds: Rect) -> usize {
    ((bounds.height - PADDING * 2.0) / PREVIEW_LINE).max(1.0) as usize
}

fn status(scene: &mut OverlayScene, view: &View<'_>) {
    let browser = view.browser;
    let text = match (&browser.contents, browser.selected_entry()) {
        (Contents::Loading, _) => tr(view.language, "Loading...").to_owned(),
        (Contents::Failed(_), _) => return,
        (Contents::Ready, Some(_)) if browser.selection.len() > 1 => {
            // Folders are counted and not measured: what is in them has not been looked at.
            let bytes: u64 = browser
                .picked()
                .filter(|entry| !entry.is_directory())
                .map(|entry| entry.bytes)
                .sum();
            format!(
                "{} {} \u{b7} {}",
                browser.selection.len(),
                tr(view.language, "selected"),
                human_size(bytes)
            )
        }
        (Contents::Ready, Some(entry)) if entry.is_directory() => entry.name.clone(),
        (Contents::Ready, Some(entry)) => {
            format!("{} \u{b7} {}", entry.name, human_size(entry.bytes))
        }
        (Contents::Ready, None) => {
            let (shown, total) = (browser.count(), browser.total());
            let noun = tr(view.language, if total == 1 { "item" } else { "items" });
            // A folder past the limit says it was cut rather than passing for a complete one.
            let more = if browser.truncated { "+" } else { "" };
            if shown == total {
                format!("{total}{more} {noun}")
            } else {
                format!("{shown} / {total}{more} {noun}")
            }
        }
    };
    scene.text.push(line(
        text,
        view.layout.status,
        DETAIL_SIZE,
        view.theme.palette.text_muted,
        TextAlignment::Start,
    ));
}

/// The plate under a row or a tile, and the ink that stays legible on it.
///
/// A picked row takes the accent. A pointed one only moves its ground up a rung, because it holds
/// artwork with colours of its own that an accent would fight.
fn row_plate(
    scene: &mut OverlayScene,
    bounds: Rect,
    radius: f32,
    picked: bool,
    hovered: bool,
    palette: &Palette,
) -> Color {
    let choice = ChoiceColors::resolve(palette);
    if picked {
        scene.shapes.push(plate(bounds, radius, choice.selected));
        return choice.ink;
    }
    if hovered {
        scene
            .shapes
            .push(plate(bounds, radius, role::neutral_hover(palette)));
    }
    palette.text
}

fn plate(bounds: Rect, radius: f32, fill: Color) -> RoundedRect {
    RoundedRect::new(bounds, CornerRadii::all(radius), fill)
}

/// A ground that reaches the window's own edges. Drawn past them, because the softened edge every
/// shape has would otherwise let whatever is behind the window show through its outermost pixels.
fn ground(bounds: Rect, fill: Color) -> RoundedRect {
    const BLEED: f32 = 2.0;
    plate(
        Rect::new(
            bounds.x - BLEED,
            bounds.y - BLEED,
            bounds.width + BLEED,
            bounds.height + BLEED * 2.0,
        ),
        0.0,
        fill,
    )
}

/// The icon the user's theme has for an entry, with a mark of this shell's own standing in until it
/// arrives, and for good where the theme has none.
fn file_icon(scene: &mut OverlayScene, entry: &FileEntry, bounds: Rect, ink: Color) {
    let mark = if entry.is_directory() {
        GLYPH_FOLDER
    } else {
        GLYPH_FILE
    };
    let bitmap = BitmapIconSlot {
        desktop_entry: String::new(),
        icon_name: entry.icon.name.to_string(),
        generic_icon_name: entry.icon.generic.to_string(),
        fallback_app_name: String::new(),
    };
    let request = BitmapIconRequest {
        bitmap: bitmap.clone(),
        width: bounds.width,
        height: bounds.height,
    };
    // One folder shows a handful of kinds over and over.
    if !scene.icon_requests.contains(&request) {
        scene.icon_requests.push(request);
    }
    scene.icons.push(OverlayIcon {
        bitmap: Some(bitmap),
        pixels: None,
        bounds,
        clip: None,
        fallback: glyph(mark, bounds, bounds.height * 0.8, ink),
    });
}

fn image(entry: &FileEntry, pixels: &Arc<IconPixels>, bounds: Rect) -> OverlayImage {
    OverlayImage {
        source: entry.path.clone(),
        pixels: Some(Arc::clone(pixels)),
        bounds: contained(bounds, (pixels.width as f32, pixels.height as f32)),
        corner_radius: PICTURE_RADIUS,
        opacity: 1.0,
    }
}

fn glyph(content: &str, bounds: Rect, size: f32, ink: Color) -> OverlayIconGlyph {
    OverlayIconGlyph {
        content: content.to_owned(),
        visual_bounds: Rect::new(
            bounds.x + (bounds.width - size) * 0.5,
            bounds.y + (bounds.height - size) * 0.5,
            size,
            size,
        ),
        style: TextStyle::new(FontStack::SYMBOLS, size, ink),
    }
}

/// Cut in the middle, because a name's extension says as much as its beginning.
fn file_name(entry: &FileEntry, bounds: Rect, ink: Color, alignment: TextAlignment) -> OverlayText {
    let mut text = line(entry.name.clone(), bounds, TEXT_SIZE, ink, alignment);
    if let Some(constraint) = &mut text.constraint {
        constraint.overflow = TextOverflow::MiddleEllipsis;
    }
    text
}

fn line(
    content: String,
    bounds: Rect,
    size: f32,
    ink: Color,
    alignment: TextAlignment,
) -> OverlayText {
    OverlayText {
        content,
        baseline: (bounds.x, bounds.text_baseline(size)),
        style: TextStyle::new(FontStack::UI, size, ink),
        constraint: Some(TextConstraint {
            maximum_width: bounds.width,
            maximum_lines: 1,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

/// A length in the binary units the rest of the shell reports in.
pub(super) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // On what would be printed, so nothing ever reads as 1024.0 of a unit.
    while value >= 1023.95 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub(super) fn date(modified: SystemTime) -> Option<String> {
    let seconds = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let local = local_time(seconds.as_secs())?;
    Some(format!(
        "{:04}-{:02}-{:02} {}",
        local.year,
        local.month,
        local.day,
        local.to_hhmm()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_a_folder_is_refused_is_translated() {
        for error in [
            FolderError::Denied,
            FolderError::Missing,
            FolderError::NotAFolder,
            FolderError::Other("why".into()),
        ] {
            assert_ne!(refusal(&error, Language::Es), refusal(&error, Language::En));
        }
    }

    #[test]
    fn sizes_read_in_one_unit_and_never_round_up_past_it() {
        for (bytes, text) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1024 * 1024 - 1, "1.0 MiB"),
            (5 * 1024 * 1024 * 1024, "5.0 GiB"),
            (u64::MAX, "16777216.0 TiB"),
        ] {
            assert_eq!(human_size(bytes), text);
        }
    }
}
