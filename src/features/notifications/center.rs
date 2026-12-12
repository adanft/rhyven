//! Pure notification-center layout: the panel, its header, and where the shared cards go.
//!
//! Card composition lives in [`super::card`]. This module only decides placement, scrolling, and
//! the controls that belong to the center itself rather than to any one notification.

use super::card::{
    CARD_GAP, CARD_WIDTH, Card, CardColors, CardIntent, CardRecord, CardZone, body_tints, label,
};
use super::model::NotificationId;
use crate::shared::ui::role;
use crate::shared::ui::{
    Border, Clip, Color, CornerRadii, IconGlyph, Rect, RoundedRect, RowGeometry, Text,
    TextAlignment, Tint,
};
use crate::theme::Palette;

/// Every colour the center's own chrome draws — its panel, header, and do-not-disturb switch.
///
/// The cards inside it carry their own [`CardColors`], because a card looks the same wherever it
/// is hosted and the panel around it is the center's alone.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CenterColors {
    pub panel_background: Color,
    pub panel_border: Color,
    /// The header's do-not-disturb circle while it is in force, and the ink on it.
    pub dnd_active: Color,
    pub dnd_active_ink: Color,
}

/// Both colour sets the center needs: its own chrome, and the cards it hosts.
///
/// Bundled because a caller always has both and passing them separately made this an
/// eight-argument call. They stay distinct types because a card looks the same wherever it is
/// hosted, while the panel around it is the center's alone.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CenterPalette {
    pub chrome: CenterColors,
    pub cards: CardColors,
}

impl CenterPalette {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            chrome: CenterColors::resolve(palette),
            // History entries sit on the center's own surface, a rung above the popups' floor.
            cards: CardColors::resolve_for(palette, true),
        }
    }
}

impl CenterColors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            panel_background: role::panel_plate(palette),
            panel_border: palette.border,
            // The header's do-not-disturb circle, filled while in force.
            dnd_active: palette.primary,
            dnd_active_ink: palette.on_accent,
        }
    }
}

pub(crate) const PANEL_WIDTH: u32 = 412;
/// The reference sizes the center at min(720, 75% of the screen); a fixed-size layer surface
/// cannot follow the screen, so this takes the 720 every display this shell targets can hold.
pub(crate) const PANEL_HEIGHT: u32 = 720;

const PANEL_RADIUS: f32 = 16.0;
const OUTER_PADDING: f32 = 16.0;
const SECTION_GAP: f32 = 12.0;
const HEADER_HEIGHT: f32 = 30.0;
const CLEAR_WIDTH: f32 = 72.0;
/// The two header controls share a height and sit centered in the header row.
const HEADER_CONTROL: f32 = 26.0;
const PANEL_BORDER_WIDTH: f32 = 1.0;
/// One wheel notch or accumulated trackpad row moves like a compact Control Center detail row.
pub(crate) const SCROLL_STEP: f32 = 52.0;

const TITLE_SIZE: f32 = 16.0;
const TITLE_BASELINE: f32 = 20.0;
const TITLE_LABEL: &str = "Notifications";
/// A trash can and a sweep: the clear control says what it does without a word.
const CLEAR_LABEL: &str = "\u{f48e} \u{f036}";
const CLEAR_GLYPH_SIZE: f32 = 16.0;
const EMPTY_SIZE: f32 = 14.0;
/// The crossed-out bell, on the header's own do-not-disturb button.
const DND_GLYPH: &str = "\u{f009b}";
const EMPTY_LABEL: &str = "No Notifications";

/// Everything the center draws for one frame, already scaled to physical pixels.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct CenterScene<'a> {
    pub shapes: Vec<RoundedRect>,
    pub text: Vec<Text<'a>>,
    pub clipped_text: Vec<(Rect, Text<'a>)>,
    pub icon_glyphs: Vec<IconGlyph<'a>>,
    pub clipped_icon_glyphs: Vec<(Rect, IconGlyph<'a>)>,
}

/// What a pointer press on the center means. The reducer decides the effect.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CenterIntent {
    ToggleDoNotDisturb,
    ClearHistory,
    Dismiss(NotificationId),
    /// The key identifies the action, so the reducer can refuse one the sender replaced away.
    InvokeAction {
        id: NotificationId,
        key: String,
    },
    /// A press inside a body band that carries hyperlinks. Resolving a visible link or falling
    /// through to the default action needs shaped geometry, so the runtime finishes it.
    PressBody {
        index: usize,
        x: f32,
        y: f32,
        maximum_lines: u16,
    },
    /// Show the rest of this notification's body, or stop showing it.
    ToggleExpanded(NotificationId),
}

/// Which control on the center itself, or which zone of which card, the pointer sits over.
///
/// Distinct from [`CenterIntent`] the same way [`CardZone`] is distinct from `CardIntent`: hover
/// only needs to know where, never an action's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CenterZone {
    ClearButton,
    Dnd,
    Card(usize, CardZone),
}

impl CenterZone {
    pub(crate) const fn uses_pointer_cursor(self) -> bool {
        match self {
            Self::ClearButton | Self::Dnd => true,
            Self::Card(_, zone) => zone.uses_pointer_cursor(),
        }
    }
}

/// One placed card and the record it came from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CenterRow {
    pub index: usize,
    pub id: NotificationId,
    pub card: Card,
    pub clip: Option<Rect>,
}

/// Fixed-size center geometry in logical surface coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CenterLayout;

impl CenterLayout {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) fn panel(self, chrome: CenterColors) -> RoundedRect {
        let mut panel = RoundedRect::new(
            Rect::new(0.0, 0.0, PANEL_WIDTH as f32, PANEL_HEIGHT as f32),
            CornerRadii::all(PANEL_RADIUS),
            chrome.panel_background,
        );
        panel.border = Some(Border {
            width: PANEL_BORDER_WIDTH,
            color: chrome.panel_border,
        });
        panel
    }

    pub(crate) const fn title(self) -> Rect {
        Rect::new(
            OUTER_PADDING,
            OUTER_PADDING,
            PANEL_WIDTH as f32 - OUTER_PADDING * 2.0 - CLEAR_WIDTH - SECTION_GAP,
            HEADER_HEIGHT,
        )
    }

    /// Where the clear control sits, with no opinion about how it is painted. Hit testing wants
    /// geometry and nothing else, so asking it for a palette would be asking the wrong question.
    pub(crate) const fn clear_bounds(self) -> Rect {
        Rect::new(
            PANEL_WIDTH as f32 - OUTER_PADDING - CLEAR_WIDTH,
            OUTER_PADDING + (HEADER_HEIGHT - HEADER_CONTROL) * 0.5,
            CLEAR_WIDTH,
            HEADER_CONTROL,
        )
    }

    /// The do-not-disturb button: a circle in the header, left of the clear pill — the row it
    /// used to occupy gave a whole line to a control the header holds in 26 pixels.
    pub(crate) const fn dnd_bounds(self) -> Rect {
        Rect::new(
            PANEL_WIDTH as f32 - OUTER_PADDING - CLEAR_WIDTH - SECTION_GAP - HEADER_CONTROL,
            OUTER_PADDING + (HEADER_HEIGHT - HEADER_CONTROL) * 0.5,
            HEADER_CONTROL,
            HEADER_CONTROL,
        )
    }

    /// The scrolling card region. Cards are placed from its top edge.
    pub(crate) const fn viewport(self) -> Rect {
        let top = OUTER_PADDING + HEADER_HEIGHT + SECTION_GAP;
        Rect::new(
            OUTER_PADDING,
            top,
            CARD_WIDTH,
            PANEL_HEIGHT as f32 - top - OUTER_PADDING,
        )
    }

    /// The furthest logical offset that still fills the viewport from the content's trailing edge.
    #[cfg(test)]
    pub(crate) fn max_scroll_offset(self, records: &[CardRecord<'_>]) -> f32 {
        let extents: Vec<_> = records.iter().map(CardRecord::height).collect();
        RowGeometry::new(&extents, self.viewport().height, CARD_GAP).max_offset()
    }

    pub(crate) fn clamp_scroll_offset(self, scroll_offset: f32, records: &[CardRecord<'_>]) -> f32 {
        let extents: Vec<_> = records.iter().map(CardRecord::height).collect();
        RowGeometry::new(&extents, self.viewport().height, CARD_GAP).clamp_offset(scroll_offset)
    }

    pub(crate) fn scroll_by(
        self,
        scroll_offset: f32,
        delta_rows: i32,
        records: &[CardRecord<'_>],
    ) -> f32 {
        let extents: Vec<_> = records.iter().map(CardRecord::height).collect();
        RowGeometry::new(&extents, self.viewport().height, CARD_GAP).scroll_offset_by(
            scroll_offset,
            delta_rows,
            SCROLL_STEP,
        )
    }

    pub(crate) fn reveal(
        self,
        scroll_offset: f32,
        target: usize,
        records: &[CardRecord<'_>],
    ) -> f32 {
        let extents: Vec<_> = records.iter().map(CardRecord::height).collect();
        RowGeometry::new(&extents, self.viewport().height, CARD_GAP)
            .reveal_at(scroll_offset, target)
    }

    /// Places only the visible window, so a full 500-record history stays bounded work.
    pub(crate) fn rows(self, records: &[CardRecord<'_>], scroll_offset: f32) -> Vec<CenterRow> {
        let viewport = self.viewport();
        let extents: Vec<_> = records.iter().map(CardRecord::height).collect();
        let geometry = RowGeometry::new(&extents, viewport.height, CARD_GAP);
        let offset = geometry.clamp_offset(scroll_offset);
        geometry
            .window_at(offset)
            .visible
            .map(|index| {
                let record = &records[index];
                let top = viewport.y + geometry.item_offset_at(offset, index);
                let card = Card::new(viewport.x, top, record);
                let bottom = card.layout.bounds.y + card.layout.bounds.height;
                CenterRow {
                    index,
                    id: record.id,
                    clip: (card.layout.bounds.y < viewport.y
                        || bottom > viewport.y + viewport.height)
                        .then_some(viewport),
                    card,
                }
            })
            .collect()
    }

    /// Composes one frame: the center's own chrome, then each visible card.
    ///
    /// `hover` names at most one zone, [`Self::hover`]'s own result. The clear button swaps its
    /// existing fill, like a card's own controls; the DND toggle has no fill of its own to swap
    /// (its track already carries the on/off state), so hovering it adds one rect sized to
    /// exactly the bounds [`Self::hover`] tests, never more or less than what actually responds.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn scene<'a>(
        self,
        records: &[CardRecord<'a>],
        dnd_enabled: bool,
        scroll_offset: f32,
        hover: Option<CenterZone>,
        factor: f32,
        palette: CenterPalette,
        title_scratch: &'a mut String,
        tint_scratch: &'a mut Vec<Vec<Tint>>,
    ) -> CenterScene<'a> {
        self.scene_in(
            records,
            dnd_enabled,
            scroll_offset,
            hover,
            factor,
            palette,
            crate::shared::i18n::Language::En,
            title_scratch,
            tint_scratch,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn scene_in<'a>(
        self,
        records: &[CardRecord<'a>],
        dnd_enabled: bool,
        scroll_offset: f32,
        hover: Option<CenterZone>,
        factor: f32,
        palette: CenterPalette,
        language: crate::shared::i18n::Language,
        title_scratch: &'a mut String,
        // Where the body links' tinted ranges live while the scene borrows them, for the reason
        // the title's own scratch exists: a run holds them for as long as it is drawn, and this
        // function's locals do not outlive what it returns.
        tint_scratch: &'a mut Vec<Vec<Tint>>,
    ) -> CenterScene<'a> {
        let CenterPalette {
            chrome,
            cards: colors,
        } = palette;
        let rows = self.rows(records, scroll_offset);
        let mut shapes = Vec::with_capacity(5 + rows.len() * 4);
        shapes.push(self.panel(chrome).scaled(factor));
        // The clear pill rests transparent and only takes a fill under the pointer — and it is
        // not offered at all over an empty list, a control that could only ever do nothing.
        if !rows.is_empty() && hover == Some(CenterZone::ClearButton) {
            shapes.push(
                RoundedRect::new(
                    self.clear_bounds(),
                    CornerRadii::all(HEADER_CONTROL * 0.5),
                    colors.control.hover,
                )
                .scaled(factor),
            );
        }
        // The do-not-disturb circle is filled while it is in force — the button IS the state —
        // and otherwise takes a fill only under the pointer.
        if dnd_enabled || hover == Some(CenterZone::Dnd) {
            shapes.push(
                RoundedRect::new(
                    self.dnd_bounds(),
                    CornerRadii::all(HEADER_CONTROL * 0.5),
                    if dnd_enabled {
                        chrome.dnd_active
                    } else {
                        colors.control.hover
                    },
                )
                .scaled(factor),
            );
        }

        let title = self.title();
        let clear = self.clear_bounds();
        let dnd = self.dnd_bounds();
        let viewport = self.viewport();
        let mut text = Vec::with_capacity(4 + rows.len() * 4);
        let mut clipped_text = Vec::new();
        let mut icon_glyphs = Vec::with_capacity(rows.len() * 2);
        let mut clipped_icon_glyphs = Vec::new();
        // The count rides the title: how much the center holds, without opening anything.
        // Written into caller-owned scratch, exactly as the bar writes its pill labels.
        let title_label = crate::shared::i18n::tr(language, TITLE_LABEL);
        *title_scratch = if records.is_empty() {
            title_label.to_owned()
        } else {
            format!("{title_label} ({})", records.len())
        };
        let mut heading = label(
            title_scratch.as_str(),
            (title.x, title.y + TITLE_BASELINE),
            TITLE_SIZE,
            colors.text_primary,
            title.width,
            TextAlignment::Start,
            factor,
        );
        heading.style = heading
            .style
            .with_weight(crate::shared::ui::FontWeight::Semibold);
        text.push(heading);
        if !rows.is_empty() {
            text.push(label(
                CLEAR_LABEL,
                (
                    clear.x,
                    clear.y + HEADER_CONTROL * 0.5 + CLEAR_GLYPH_SIZE * 0.35,
                ),
                CLEAR_GLYPH_SIZE,
                colors.control.mark(hover == Some(CenterZone::ClearButton)),
                clear.width,
                TextAlignment::Center,
                factor,
            ));
        }
        text.push(label(
            DND_GLYPH,
            (
                dnd.x,
                dnd.y + HEADER_CONTROL * 0.5 + CLEAR_GLYPH_SIZE * 0.35,
            ),
            CLEAR_GLYPH_SIZE,
            if dnd_enabled {
                chrome.dnd_active_ink
            } else {
                colors.control.mark(hover == Some(CenterZone::Dnd))
            },
            dnd.width,
            TextAlignment::Center,
            factor,
        ));
        if rows.is_empty() {
            // In the middle of the space the cards would have filled, both ways — an empty
            // center says so where the eye is already looking, not tucked under the header.
            text.push(label(
                crate::shared::i18n::tr(language, EMPTY_LABEL),
                (
                    viewport.x,
                    viewport.y + viewport.height * 0.5 + EMPTY_SIZE * 0.35,
                ),
                EMPTY_SIZE,
                colors.text_muted,
                viewport.width,
                TextAlignment::Center,
                factor,
            ));
        }
        *tint_scratch = records
            .iter()
            .map(|record| body_tints(record.links, colors.link))
            .collect();
        let tints = &*tint_scratch;
        for row in &rows {
            let zone = hover.and_then(|zone| match zone {
                CenterZone::Card(index, zone) if index == row.index => Some(zone),
                _ => None,
            });
            let first_shape = shapes.len();
            let first_text = text.len();
            let first_icon_glyph = icon_glyphs.len();
            // A card opening or closing composes its body already clipped to its own band, so the
            // rows written here are the ones the viewport has still to narrow.
            let first_band = clipped_text.len();
            row.card.compose(
                &records[row.index],
                zone,
                factor,
                colors,
                &tints[row.index],
                (&mut shapes, &mut text, &mut icon_glyphs, &mut clipped_text),
            );
            if let Some(clip) = row.clip {
                let physical_clip = Rect::new(
                    clip.x * factor,
                    clip.y * factor,
                    clip.width * factor,
                    clip.height * factor,
                );
                let shape_clip = Clip {
                    bounds: physical_clip,
                    radii: CornerRadii::all(0.0),
                };
                for shape in &mut shapes[first_shape..] {
                    if shape.clip.is_some() {
                        shape.bounds = intersection(shape.bounds, physical_clip);
                    } else {
                        shape.clip = Some(shape_clip);
                    }
                }
                // Both bounds hold: the band says how much of the body has opened, the viewport
                // how much of the row the panel shows. Replacing either with the other would draw
                // a half-open body whole, or a scrolled row past the panel's edge. Narrowed
                // before the drain below, whose own rows carry the viewport bound already.
                for (band, _) in &mut clipped_text[first_band..] {
                    *band = intersection(*band, physical_clip);
                }
                clipped_text.extend(text.drain(first_text..).map(|text| (physical_clip, text)));
                clipped_icon_glyphs.extend(
                    icon_glyphs
                        .drain(first_icon_glyph..)
                        .map(|glyph| (physical_clip, glyph)),
                );
            }
        }
        CenterScene {
            shapes,
            text,
            clipped_text,
            icon_glyphs,
            clipped_icon_glyphs,
        }
    }

    /// Resolves a pointer press. The center's own controls win, then each card resolves its own.
    pub(crate) fn hit(
        self,
        x: f32,
        y: f32,
        records: &[CardRecord<'_>],
        scroll_offset: f32,
    ) -> Option<CenterIntent> {
        if !records.is_empty() && self.clear_bounds().contains(x, y) {
            return Some(CenterIntent::ClearHistory);
        }
        if self.dnd_bounds().contains(x, y) {
            return Some(CenterIntent::ToggleDoNotDisturb);
        }
        if !self.viewport().contains(x, y) {
            return None;
        }
        for row in self.rows(records, scroll_offset) {
            let Some(intent) = row.card.hit(x, y, &records[row.index]) else {
                continue;
            };
            return Some(match intent {
                CardIntent::Dismiss => CenterIntent::Dismiss(row.id),
                CardIntent::InvokeAction { key } => CenterIntent::InvokeAction { id: row.id, key },
                CardIntent::PressBody {
                    x,
                    y,
                    maximum_lines,
                } => CenterIntent::PressBody {
                    index: row.index,
                    x,
                    y,
                    maximum_lines,
                },
                CardIntent::ToggleExpanded => CenterIntent::ToggleExpanded(row.id),
            });
        }
        None
    }

    /// The control or card zone under a point. Card surface zones are visual-only; [`Self::hit`]
    /// still rejects inert card content.
    pub(crate) fn hover(
        self,
        x: f32,
        y: f32,
        records: &[CardRecord<'_>],
        scroll_offset: f32,
    ) -> Option<CenterZone> {
        if !records.is_empty() && self.clear_bounds().contains(x, y) {
            return Some(CenterZone::ClearButton);
        }
        if self.dnd_bounds().contains(x, y) {
            return Some(CenterZone::Dnd);
        }
        if !self.viewport().contains(x, y) {
            return None;
        }
        self.rows(records, scroll_offset)
            .into_iter()
            .find_map(|row| {
                row.card
                    .locate(x, y, &records[row.index])
                    .map(|zone| CenterZone::Card(row.index, zone))
            })
    }
}

/// What two bounds both allow, empty rather than negative where they miss each other entirely.
fn intersection(one: Rect, other: Rect) -> Rect {
    let left = one.x.max(other.x);
    let top = one.y.max(other.y);
    let right = (one.x + one.width).min(other.x + other.width);
    let bottom = (one.y + one.height).min(other.y + other.height);
    Rect::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0))
}

#[cfg(test)]
mod tests {
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: CardColors = CardColors::resolve(&Theme::DEFAULT.palette);
    const CHROME: CenterColors = CenterColors::resolve(&Theme::DEFAULT.palette);
    const PALETTE: CenterPalette = CenterPalette::resolve(&Theme::DEFAULT.palette);
    use super::*;
    use crate::features::notifications::card::{BODY_LINES, EXPANDED_BODY_LINES};
    use crate::features::notifications::markup::BodyLink;
    use crate::features::notifications::model::{NotificationAction, Urgency};

    /// Owned backing for the borrowed card view.
    struct Entry {
        id: NotificationId,
        summary: String,
        body: String,
        actions: Vec<NotificationAction>,
        links: Vec<BodyLink>,
    }

    fn entries(count: usize) -> Vec<Entry> {
        (1..=count)
            .rev()
            .map(|index| Entry {
                id: NotificationId::new(index as u32).expect("nonzero identifier"),
                summary: format!("summary {index}"),
                body: format!("body {index}"),
                actions: Vec::new(),
                links: Vec::new(),
            })
            .collect()
    }

    fn records(entries: &[Entry]) -> Vec<CardRecord<'_>> {
        entries
            .iter()
            .map(|entry| CardRecord {
                // A record in the center is thrown out, not put away.
                deletes: true,
                focused: false,
                allows_expansion: true,
                // Never set in the center: a record being read is not on its way anywhere.
                expiry_fraction: None,
                app_name: "Example App",
                age: "2m",
                app_name_width: 64.0,
                body_lines: BODY_LINES,
                expanded: false,
                arrival: 1.0,
                departure: 0.0,
                opening: 1.0,
                id: entry.id,
                icon_name: "example",
                image: None,
                desktop_entry: "org.example.App",
                summary: entry.summary.as_str(),
                body: entry.body.as_str(),
                actions: entry.actions.as_slice(),
                action_widths: &[],
                links: entry.links.as_slice(),
                urgency: Urgency::Normal,
                actionable: true,
            })
            .collect()
    }

    #[test]
    fn the_center_offers_to_throw_a_record_out_rather_than_to_close_it() {
        // The two are different acts and the mark has to say which. A cross puts a toast away
        // and leaves the record here to come back to; here there is nothing to close, so a cross
        // would be offering to shut something that is not open.
        let entries = entries(2);

        assert!(records(&entries).iter().all(|card| card.deletes));
    }

    fn contents<'a>(scene: &CenterScene<'a>) -> Vec<&'a str> {
        scene
            .text
            .iter()
            .map(|text| text.content)
            .chain(scene.clipped_text.iter().map(|(_, text)| text.content))
            .collect()
    }

    #[test]
    fn panel_uses_the_decided_center_size_and_stacked_header() {
        let layout = CenterLayout::new();

        assert_eq!(
            layout.panel(CHROME).bounds,
            Rect::new(0.0, 0.0, 412.0, 720.0)
        );
        assert_eq!(layout.title(), Rect::new(16.0, 16.0, 296.0, 30.0));
        // Both header controls sit centered in the header row, the circle left of the pill.
        assert_eq!(layout.clear_bounds(), Rect::new(324.0, 18.0, 72.0, 26.0));
        assert_eq!(layout.dnd_bounds(), Rect::new(286.0, 18.0, 26.0, 26.0));
        // The viewport is exactly one card wide, so the shared card needs no center-specific size.
        assert_eq!(layout.viewport(), Rect::new(16.0, 58.0, CARD_WIDTH, 646.0));
    }

    #[test]
    fn rows_place_only_intersecting_cards_and_clip_partial_edges() {
        let layout = CenterLayout::new();
        let viewport = layout.viewport();
        let mut entries = entries(40);
        entries[4].actions.push(NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        });
        let records = records(&entries);
        let rows = layout.rows(&records, 20.0);

        assert!(rows.len() >= 3, "a usable center shows several cards");
        for row in &rows {
            let bounds = row.card.layout.bounds;
            assert!(bounds.y < viewport.y + viewport.height);
            assert!(bounds.y + bounds.height > viewport.y);
            assert_eq!(
                row.clip,
                (bounds.y < viewport.y || bounds.y + bounds.height > viewport.y + viewport.height)
                    .then_some(viewport)
            );
        }
        assert_eq!(
            rows[1].card.layout.bounds.y
                - (rows[0].card.layout.bounds.y + rows[0].card.layout.bounds.height),
            CARD_GAP
        );
        let leading_dismiss = rows[0].card.dismiss;
        assert!(leading_dismiss.y < viewport.y);
        assert_eq!(
            layout.hit(
                leading_dismiss.x + 1.0,
                leading_dismiss.y + 1.0,
                &records,
                20.0,
            ),
            None
        );
        let trailing_action = rows
            .last()
            .expect("a trailing partial card is visible")
            .card
            .actions()[0]
            .bounds;
        assert!(trailing_action.y >= viewport.y + viewport.height);
        assert_eq!(
            layout.hover(
                trailing_action.x + 1.0,
                trailing_action.y + 1.0,
                &records,
                20.0,
            ),
            None
        );
    }

    #[test]
    fn a_partial_center_card_clips_both_header_controls_and_their_glyphs() {
        let layout = CenterLayout::new();
        let entries = entries(8);
        let mut records = records(&entries);
        records[0].body_lines = BODY_LINES + 1;
        let offset = 20.0;
        let row = layout.rows(&records, offset).remove(0);
        let viewport = layout.viewport();
        let expand = row.card.expand.expect("center card offers expansion");
        assert!(row.card.dismiss.y < viewport.y);
        assert!(row.card.dismiss.y + row.card.dismiss.height > viewport.y);

        let mut scratch = String::new();
        let mut tints = Vec::new();
        let scene = layout.scene(
            &records,
            false,
            offset,
            None,
            1.0,
            PALETTE,
            &mut scratch,
            &mut tints,
        );
        for control in [expand, row.card.dismiss] {
            let shape = scene
                .shapes
                .iter()
                .find(|shape| shape.bounds == control)
                .expect("the partially visible control keeps its button shape");
            assert_eq!(shape.clip.map(|clip| clip.bounds), Some(viewport));
            assert!(scene.clipped_icon_glyphs.iter().any(|(clip, glyph)| {
                *clip == viewport
                    && glyph.visual_bounds == control
                    && glyph.style.font_stack == crate::shared::ui::FontStack::SYMBOLS
            }));
        }
        assert_eq!(
            scene
                .clipped_icon_glyphs
                .iter()
                .filter(|(clip, glyph)| {
                    *clip == viewport && [expand, row.card.dismiss].contains(&glyph.visual_bounds)
                })
                .count(),
            2,
            "one clipped glyph per visible card control"
        );
    }

    #[test]
    fn mixed_height_cards_keep_continuous_placement_at_an_offset() {
        let layout = CenterLayout::new();
        let entries = entries(4);
        let mut records = records(&entries);
        records[1].body_lines = 12;
        records[1].expanded = true;

        assert_eq!(records[0].height(), 138.0);
        assert_eq!(records[1].height(), 328.0);
        let rows = layout.rows(&records, 104.0);

        assert_eq!(
            rows.iter().map(|row| row.index).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        assert_eq!(rows[0].card.layout.bounds.y, layout.viewport().y - 104.0);
        assert_eq!(
            rows[1].card.layout.bounds.y,
            layout.viewport().y + 138.0 + CARD_GAP - 104.0
        );
        assert_eq!(
            rows[2].card.layout.bounds.y
                - (rows[1].card.layout.bounds.y + rows[1].card.layout.bounds.height),
            CARD_GAP
        );
    }

    #[test]
    fn scrolling_uses_a_fixed_distance_and_clamps_at_both_edges() {
        let layout = CenterLayout::new();
        let entries = entries(8);
        let mut records = records(&entries);
        records[1].body_lines = 12;
        records[1].expanded = true;

        let maximum = layout.max_scroll_offset(&records);
        let collapsed = records
            .iter()
            .copied()
            .map(|mut record| {
                record.expanded = false;
                record
            })
            .collect::<Vec<_>>();

        // A list that fits entirely cannot scroll at all.
        assert_eq!(layout.max_scroll_offset(&records[..1]), 0.0);
        assert_eq!(layout.scroll_by(0.0, -4, &records), 0.0);
        assert_eq!(layout.scroll_by(0.0, 1, &collapsed), SCROLL_STEP);
        assert_eq!(layout.scroll_by(0.0, 1, &records), SCROLL_STEP);
        assert_eq!(layout.scroll_by(0.0, 5, &records), SCROLL_STEP * 5.0);
        assert_eq!(layout.scroll_by(0.0, 99, &records), maximum);
        assert_eq!(layout.scroll_by(maximum, 1, &records), maximum);
    }

    #[test]
    fn header_controls_resolve_their_own_intents() {
        let layout = CenterLayout::new();
        let entries = entries(3);
        let records = records(&entries);
        let clear = layout.clear_bounds();
        let toggle = layout.dnd_bounds();

        assert_eq!(
            layout.hit(clear.x + 1.0, clear.y + 1.0, &records, 0.0),
            Some(CenterIntent::ClearHistory)
        );
        assert_eq!(
            layout.hit(toggle.x + 1.0, toggle.y + 1.0, &records, 0.0),
            Some(CenterIntent::ToggleDoNotDisturb)
        );
        assert_eq!(
            layout.hit(layout.title().x, layout.title().y, &records, 0.0),
            None
        );
    }

    #[test]
    fn a_card_intent_is_named_after_the_record_it_belongs_to() {
        let layout = CenterLayout::new();
        let mut entries = entries(2);
        entries[1].actions = vec![NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        }];
        entries[1].links = vec![BodyLink {
            range: 0..4,
            target: "https://example.com".into(),
        }];
        let records = records(&entries);
        let rows = layout.rows(&records, 0.0);
        let second = &rows[1];

        assert_eq!(
            layout.hit(
                second.card.dismiss.x + 1.0,
                second.card.dismiss.y + 1.0,
                &records,
                0.0
            ),
            Some(CenterIntent::Dismiss(second.id))
        );
        assert_eq!(
            layout.hit(
                second.card.actions()[0].bounds.x + 1.0,
                second.card.actions()[0].bounds.y + 1.0,
                &records,
                0.0
            ),
            Some(CenterIntent::InvokeAction {
                id: second.id,
                key: "open".into(),
            })
        );
        assert_eq!(
            layout.hit(
                second.card.layout.body_row.x + 9.0,
                second.card.layout.body_row.y + 1.0,
                &records,
                0.0
            ),
            Some(CenterIntent::PressBody {
                index: 1,
                x: 9.0,
                y: -14.0,
                maximum_lines: BODY_LINES,
            })
        );
    }

    #[test]
    fn a_long_center_card_keeps_its_control_and_twelve_line_cap() {
        let layout = CenterLayout::new();
        let entries = entries(1);
        let mut records = records(&entries);
        records[0].body_lines = u16::MAX;
        let collapsed = layout.rows(&records, 0.0).remove(0).card;
        let expand = collapsed.expand.expect("center offers expansion");

        assert_eq!(records[0].body_lines, u16::MAX);
        assert_eq!(
            layout.hover(expand.x + 1.0, expand.y + 1.0, &records, 0.0),
            Some(CenterZone::Card(0, CardZone::Expand))
        );
        assert_eq!(
            layout.hit(expand.x + 1.0, expand.y + 1.0, &records, 0.0),
            Some(CenterIntent::ToggleExpanded(records[0].id))
        );

        records[0].expanded = true;
        assert_eq!(records[0].visible_body_lines(), EXPANDED_BODY_LINES);
    }

    #[test]
    fn hover_reports_header_controls_action_zones_and_inert_card_surface() {
        let layout = CenterLayout::new();
        let mut entries = entries(2);
        entries[1].actions = vec![NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        }];
        let records = records(&entries);
        let clear = layout.clear_bounds();
        let toggle = layout.dnd_bounds();
        let rows = layout.rows(&records, 0.0);
        let second = &rows[1];

        assert_eq!(
            layout.hover(clear.x + 1.0, clear.y + 1.0, &records, 0.0),
            Some(CenterZone::ClearButton)
        );
        assert_eq!(
            layout.hover(toggle.x + 1.0, toggle.y + 1.0, &records, 0.0),
            Some(CenterZone::Dnd)
        );
        assert_eq!(
            layout.hover(
                second.card.dismiss.x + 1.0,
                second.card.dismiss.y + 1.0,
                &records,
                0.0
            ),
            Some(CenterZone::Card(1, CardZone::Dismiss))
        );
        let first = &rows[0].card.layout.bounds;
        assert_eq!(
            layout.hover(first.x + 4.0, first.y + 4.0, &records, 0.0),
            Some(CenterZone::Card(0, CardZone::Surface))
        );
        assert_eq!(
            layout.hit(first.x + 4.0, first.y + 4.0, &records, 0.0),
            None
        );
        assert_eq!(
            layout.hover(
                first.x + 4.0,
                first.y + first.height + CARD_GAP * 0.5,
                &records,
                0.0,
            ),
            None
        );
        assert_eq!(
            layout.hover(layout.title().x, layout.title().y, &records, 0.0),
            None
        );
    }

    #[test]
    fn header_controls_rest_bare_and_light_up_under_the_pointer() {
        let layout = CenterLayout::new();
        let mut a = String::new();
        let mut tints = Vec::new();
        let mut b = String::new();
        let unhovered = layout.scene(&[], false, 0.0, None, 1.0, PALETTE, &mut a, &mut tints);
        let mut tints = Vec::new();
        let dnd_hovered = layout.scene(
            &[],
            false,
            0.0,
            Some(CenterZone::Dnd),
            1.0,
            PALETTE,
            &mut b,
            &mut tints,
        );

        // Both header controls rest with no fill of their own; hovering one adds exactly its
        // own shape. The clear control is not offered at all over an empty list.
        assert_eq!(dnd_hovered.shapes.len(), unhovered.shapes.len() + 1);
        assert_eq!(dnd_hovered.shapes[1].fill, COLORS.control.hover);
    }

    #[test]
    fn an_empty_center_draws_its_header_and_an_empty_state_instead_of_cards() {
        let mut scratch = String::new();
        let mut tints = Vec::new();
        let scene = CenterLayout::new().scene(
            &[],
            false,
            0.0,
            None,
            1.0,
            PALETTE,
            &mut scratch,
            &mut tints,
        );

        // No clear control over an empty list: it could only ever do nothing.
        assert_eq!(contents(&scene), vec![TITLE_LABEL, DND_GLYPH, EMPTY_LABEL]);
        assert_eq!(scene.shapes.len(), 1);
    }

    #[test]
    fn each_card_contributes_its_own_primitives_to_the_scene() {
        let entries = entries(2);
        let records = records(&entries);

        let mut scratch1 = String::new();
        let mut tints = Vec::new();
        let scene = CenterLayout::new().scene(
            &records,
            false,
            0.0,
            None,
            1.0,
            PALETTE,
            &mut scratch1,
            &mut tints,
        );

        // The panel alone, plus two shapes per card: the header controls rest bare.
        assert_eq!(scene.shapes.len(), 1 + 2 * 2);
        assert!(contents(&scene).contains(&"summary 2"));
        assert!(contents(&scene).contains(&"body 2"));
        assert!(!contents(&scene).contains(&EMPTY_LABEL));
    }

    #[test]
    fn exactly_one_center_card_gets_the_hover_border() {
        let entries = entries(2);
        let records = records(&entries);
        let mut scratch = String::new();
        let mut tints = Vec::new();
        let scene = CenterLayout::new().scene(
            &records,
            false,
            0.0,
            Some(CenterZone::Card(0, CardZone::Surface)),
            1.0,
            PALETTE,
            &mut scratch,
            &mut tints,
        );

        assert_eq!(
            scene.shapes[1].border.map(|border| border.color),
            Some(COLORS.card_hover_border)
        );
        assert_eq!(
            scene.shapes[3].border.map(|border| border.color),
            Some(COLORS.card_border)
        );
    }

    #[test]
    fn the_scene_shows_only_the_scrolled_window_of_a_long_history() {
        let layout = CenterLayout::new();
        let entries = entries(40);
        let records = records(&entries);

        let mut scratch2 = String::new();
        let offset = SCROLL_STEP * 10.0;
        let rows = layout.rows(&records, offset);
        let mut tints = Vec::new();
        let scene = layout.scene(
            &records,
            false,
            offset,
            None,
            1.0,
            PALETTE,
            &mut scratch2,
            &mut tints,
        );

        assert_eq!(scene.shapes.len(), 1 + rows.len() * 2);
        assert!(rows[0].index > 0);
        assert!(!contents(&scene).contains(&"summary 40"));
    }

    #[test]
    fn the_dnd_button_reflects_state_and_the_scene_follows_the_scale_factor() {
        let layout = CenterLayout::new();

        let mut scratch3 = String::new();
        let mut tints = Vec::new();
        let off = layout.scene(
            &[],
            false,
            0.0,
            None,
            1.0,
            PALETTE,
            &mut scratch3,
            &mut tints,
        );
        let mut scratch4 = String::new();
        let mut tints = Vec::new();
        let on = layout.scene(
            &[],
            true,
            0.0,
            None,
            1.0,
            PALETTE,
            &mut scratch4,
            &mut tints,
        );
        let mut scratch5 = String::new();
        let mut tints = Vec::new();
        let scaled = layout.scene(
            &[],
            false,
            0.0,
            None,
            2.0,
            PALETTE,
            &mut scratch5,
            &mut tints,
        );

        // In force, the button is a filled circle; at rest it draws nothing at all.
        assert_eq!(on.shapes.len(), off.shapes.len() + 1);
        assert_eq!(on.shapes[1].fill, CHROME.dnd_active);
        assert_eq!(
            scaled.shapes[0].bounds.width,
            off.shapes[0].bounds.width * 2.0
        );
        assert_eq!(scaled.text[0].baseline.1, off.text[0].baseline.1 * 2.0);
    }

    #[test]
    fn focus_reveal_moves_minimally_and_leaves_the_target_last() {
        let layout = CenterLayout::new();
        let entries = entries(12);
        let mut records = records(&entries);
        records[2].body_lines = 10;
        records[2].expanded = true;
        records[5].body_lines = 8;
        records[5].expanded = true;
        let target = 7;

        let first = layout.reveal(0.0, target, &records);
        let rows = layout.rows(&records, first);

        assert!(first > 0.0, "reveal must move only as far as needed");
        assert_eq!(rows.last().map(|row| row.index), Some(target));
        assert_eq!(layout.reveal(first, target, &records), first);
    }

    #[test]
    fn mixed_height_windows_have_no_duplicates_or_overflow() {
        let layout = CenterLayout::new();
        let entries = entries(50);
        let mut records = records(&entries);
        for (index, record) in records.iter_mut().enumerate() {
            if index % 3 == 0 {
                record.body_lines = 10;
                record.expanded = true;
            }
        }
        let viewport = layout.viewport();

        let maximum = layout.max_scroll_offset(&records);
        for offset in [0.0, SCROLL_STEP, maximum * 0.5, maximum] {
            let rows = layout.rows(&records, offset);
            let ids: std::collections::HashSet<_> = rows.iter().map(|row| row.id).collect();
            assert_eq!(ids.len(), rows.len());
            assert!(rows.iter().all(|row| {
                let bounds = row.card.layout.bounds;
                bounds.y < viewport.y + viewport.height
                    && bounds.y + bounds.height > viewport.y
                    && row.clip.is_some()
                        == (bounds.y < viewport.y
                            || bounds.y + bounds.height > viewport.y + viewport.height)
            }));
        }
    }

    #[test]
    fn the_terminal_page_keeps_and_clips_its_partially_visible_leading_card() {
        let layout = CenterLayout::new();
        let entries = entries(4);
        let mut records = records(&entries);
        for record in &mut records[..3] {
            record.body_lines = 12;
            record.expanded = true;
        }
        let offset = layout.max_scroll_offset(&records);
        let rows = layout.rows(&records, offset);
        let viewport = layout.viewport();

        assert_eq!(
            rows.iter().map(|row| row.index).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert!(rows[0].card.layout.bounds.y < viewport.y);
        assert_eq!(rows[0].clip, Some(viewport));
        assert!(rows[1..].iter().all(|row| row.clip.is_none()));

        let mut scratch = String::new();
        let mut tints = Vec::new();
        let scene = layout.scene(
            &records,
            false,
            offset,
            None,
            1.0,
            PALETTE,
            &mut scratch,
            &mut tints,
        );
        assert!(
            scene
                .clipped_text
                .iter()
                .any(|(clip, text)| *clip == viewport && text.content == records[1].summary)
        );
        assert!(scene.shapes.iter().any(|shape| {
            shape.bounds == rows[0].card.layout.bounds
                && shape.clip.is_some_and(|clip| clip.bounds == viewport)
        }));
        assert_eq!(
            layout.hit(viewport.x + 100.0, viewport.y - 1.0, &records, offset),
            None
        );
        assert_eq!(
            layout.hover(viewport.x + 100.0, viewport.y - 1.0, &records, offset),
            None
        );
        let visible_hover = layout.hover(viewport.x + 4.0, viewport.y + 1.0, &records, offset);
        assert_eq!(visible_hover, Some(CenterZone::Card(1, CardZone::Surface)));
        let mut hovered_scratch = String::new();
        let mut tints = Vec::new();
        let hovered = layout.scene(
            &records,
            false,
            offset,
            visible_hover,
            1.0,
            PALETTE,
            &mut hovered_scratch,
            &mut tints,
        );
        let clipped_surface = hovered
            .shapes
            .iter()
            .find(|shape| {
                shape.bounds == rows[0].card.layout.bounds
                    && shape
                        .border
                        .is_some_and(|border| border.color == COLORS.card_hover_border)
            })
            .expect("the visible card portion keeps its hover outline");
        assert_eq!(clipped_surface.clip.map(|clip| clip.bounds), Some(viewport));
        assert_eq!(
            offset + viewport.height,
            3.0 * 328.0 + 138.0 + 3.0 * CARD_GAP
        );
    }

    #[test]
    fn an_opening_card_in_the_center_is_revealed_through_its_band() {
        // The card is shared, so it must animate the same way whoever draws it: the body is
        // shaped once at the height it is opening toward and uncovered through the band. Where
        // the viewport also cuts the row, both bounds hold — the band says how much of the body
        // has opened, the viewport how much of the row the panel shows.
        let layout = CenterLayout::new();
        let entries = entries(6);
        let mut records = records(&entries);
        for record in &mut records {
            record.body_lines = EXPANDED_BODY_LINES;
            record.expanded = true;
            record.opening = 0.5;
        }
        let viewport = layout.viewport();
        let mut narrowed = false;

        for offset in [0.0, 150.0, layout.max_scroll_offset(&records)] {
            let mut scratch = String::new();
            let mut tints = Vec::new();
            let scene = layout.scene(
                &records,
                false,
                offset,
                None,
                1.0,
                PALETTE,
                &mut scratch,
                &mut tints,
            );
            for row in layout.rows(&records, offset) {
                let band = row.card.body_band(1.0);
                let (clip, body) = scene
                    .clipped_text
                    .iter()
                    .find(|(_, text)| text.content == records[row.index].body)
                    .expect("an opening body is confined to its band");
                assert_eq!(
                    body.constraint
                        .expect("the body stays constrained")
                        .maximum_lines,
                    EXPANDED_BODY_LINES
                );
                assert_eq!(
                    *clip,
                    row.clip.map_or(band, |_| intersection(band, viewport))
                );
                narrowed |= *clip != band;
            }
            assert!(
                !scene
                    .text
                    .iter()
                    .any(|text| records.iter().any(|record| record.body == text.content))
            );
        }

        assert!(narrowed, "no scrolled row ever had its band cut");
    }

    #[test]
    fn one_five_and_fifty_records_keep_unique_visible_ids() {
        let layout = CenterLayout::new();
        for count in [1, 5, 50] {
            let entries = entries(count);
            let records = records(&entries);
            let maximum = layout.max_scroll_offset(&records);
            for offset in [0.0, SCROLL_STEP.min(maximum), maximum] {
                let rows = layout.rows(&records, offset);
                let ids: std::collections::HashSet<_> = rows.iter().map(|row| row.id).collect();
                assert!(!rows.is_empty());
                assert_eq!(ids.len(), rows.len());
                assert!(rows.iter().all(|row| row.index < count));
            }
        }
    }
}
