//! Pure notification-center layout: the panel, its header, and where the shared cards go.
//!
//! Card composition lives in [`super::card`]. This module only decides placement, scrolling, and
//! the controls that belong to the center itself rather than to any one notification.

use super::card::{
    CARD_GAP, CARD_WIDTH, Card, CardColors, CardIntent, CardRecord, CardZone, LABEL_SIZE, label,
};
use super::model::NotificationId;
use crate::shared::ui::{
    Border, Color, CornerRadii, Rect, RoundedRect, Text, TextAlignment, ToggleSwitch,
};
use crate::theme::Palette;

/// Every colour the centre's own chrome draws — its panel, header, and do-not-disturb switch.
///
/// The cards inside it carry their own [`CardColors`], because a card looks the same wherever it
/// is hosted and the panel around it is the centre's alone.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CenterColors {
    pub panel_background: Color,
    pub panel_border: Color,
    pub toggle_on_track: Color,
    pub toggle_off_track: Color,
    pub toggle_on_thumb: Color,
    pub toggle_off_thumb: Color,
}

/// Both colour sets the centre needs: its own chrome, and the cards it hosts.
///
/// Bundled because a caller always has both and passing them separately made this an
/// eight-argument call. They stay distinct types because a card looks the same wherever it is
/// hosted, while the panel around it is the centre's alone.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CenterPalette {
    pub chrome: CenterColors,
    pub cards: CardColors,
}

impl CenterPalette {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            chrome: CenterColors::resolve(palette),
            // History entries sit on the centre's own surface, a rung above the popups' floor.
            cards: CardColors::resolve_for(palette, true),
        }
    }
}

impl CenterColors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            panel_background: palette.background,
            panel_border: palette.border,
            toggle_on_track: palette.info,
            toggle_off_track: palette.surface,
            toggle_on_thumb: palette.background,
            toggle_off_thumb: palette.text_muted,
        }
    }
}

pub(crate) const PANEL_WIDTH: u32 = 420;
pub(crate) const PANEL_HEIGHT: u32 = 640;

const PANEL_RADIUS: f32 = 16.0;
const OUTER_PADDING: f32 = 16.0;
const SECTION_GAP: f32 = 12.0;
const HEADER_HEIGHT: f32 = 28.0;
const CLEAR_WIDTH: f32 = 72.0;
const CLEAR_RADIUS: f32 = 8.0;
const DND_ROW_HEIGHT: f32 = 24.0;
const TOGGLE_WIDTH: f32 = 36.0;
const TOGGLE_HEIGHT: f32 = 20.0;
const PANEL_BORDER_WIDTH: f32 = 1.0;

const TITLE_SIZE: f32 = 17.0;
const TITLE_BASELINE: f32 = 20.0;
const LABEL_BASELINE: f32 = 18.0;
const TITLE_LABEL: &str = "Notifications";
const CLEAR_LABEL: &str = "Clear";
const DND_LABEL: &str = "Do Not Disturb";
const EMPTY_LABEL: &str = "No Notifications";

/// Everything the center draws for one frame, already scaled to physical pixels.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct CenterScene<'a> {
    pub shapes: Vec<RoundedRect>,
    pub text: Vec<Text<'a>>,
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
    /// A press inside a body line that carries hyperlinks. Resolving it to a target needs font
    /// metrics, so the runtime finishes what the layout can only locate.
    PressBody {
        index: usize,
        offset: f32,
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

/// One placed card and the record it came from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CenterRow {
    pub index: usize,
    pub id: NotificationId,
    pub card: Card,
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
    pub(crate) fn clear_bounds(self) -> Rect {
        Rect::new(
            PANEL_WIDTH as f32 - OUTER_PADDING - CLEAR_WIDTH,
            OUTER_PADDING,
            CLEAR_WIDTH,
            HEADER_HEIGHT,
        )
    }

    pub(crate) fn clear_button(self, colors: CardColors) -> RoundedRect {
        RoundedRect::new(
            self.clear_bounds(),
            CornerRadii::all(CLEAR_RADIUS),
            colors.action_background,
        )
    }

    pub(crate) const fn dnd_label(self) -> Rect {
        Rect::new(
            OUTER_PADDING,
            Self::DND_ROW_TOP,
            PANEL_WIDTH as f32 - OUTER_PADDING * 2.0 - TOGGLE_WIDTH - SECTION_GAP,
            DND_ROW_HEIGHT,
        )
    }

    pub(crate) const fn dnd_bounds(self) -> Rect {
        Rect::new(
            PANEL_WIDTH as f32 - OUTER_PADDING - TOGGLE_WIDTH,
            Self::DND_ROW_TOP + (DND_ROW_HEIGHT - TOGGLE_HEIGHT) * 0.5,
            TOGGLE_WIDTH,
            TOGGLE_HEIGHT,
        )
    }

    pub(crate) fn dnd_switch(self, enabled: bool, chrome: CenterColors) -> ToggleSwitch {
        ToggleSwitch::new(
            self.dnd_bounds(),
            enabled,
            chrome.toggle_on_track,
            chrome.toggle_off_track,
            chrome.toggle_on_thumb,
            chrome.toggle_off_thumb,
        )
    }

    /// The scrolling card region. Cards are placed from its top edge.
    pub(crate) const fn viewport(self) -> Rect {
        let top = Self::DND_ROW_TOP + DND_ROW_HEIGHT + SECTION_GAP;
        Rect::new(
            OUTER_PADDING,
            top,
            CARD_WIDTH,
            PANEL_HEIGHT as f32 - top - OUTER_PADDING,
        )
    }

    /// How many cards fit starting at `first`. Cards no longer share a height, so this counts
    /// the ones that actually fit rather than dividing the viewport by a constant.
    ///
    /// At least one is always placed. A card taller than the viewport would otherwise report a
    /// capacity of zero and leave the reader looking at an empty panel with no way to fold it
    /// back at all. The panel is sized so the tallest a card can be still fits, and this keeps
    /// that assumption from becoming a blank screen if it ever stops holding.
    pub(crate) fn capacity_from(self, records: &[CardRecord<'_>], first: usize) -> usize {
        let available = self.viewport().height;
        let mut used = 0.0;
        let mut fitted = 0;
        for record in records.iter().skip(first) {
            let next = used + record.height() + if fitted > 0 { CARD_GAP } else { 0.0 };
            if next > available && fitted > 0 {
                break;
            }
            used = next;
            fitted += 1;
        }
        fitted.max(1)
    }

    /// The furthest the list can scroll: everything that does not fit once the newest card the
    /// viewport can end on is in view.
    pub(crate) fn max_scroll_rows(self, records: &[CardRecord<'_>]) -> usize {
        let available = self.viewport().height;
        let mut used = 0.0;
        let mut trailing = 0;
        for record in records.iter().rev() {
            let next = used + record.height() + if trailing > 0 { CARD_GAP } else { 0.0 };
            if next > available && trailing > 0 {
                break;
            }
            used = next;
            trailing += 1;
        }
        records.len().saturating_sub(trailing.max(1))
    }

    pub(crate) fn clamp_scroll_rows(self, scroll_rows: usize, records: &[CardRecord<'_>]) -> usize {
        scroll_rows.min(self.max_scroll_rows(records))
    }

    pub(crate) fn scroll_by(
        self,
        scroll_rows: usize,
        delta_rows: i32,
        records: &[CardRecord<'_>],
    ) -> usize {
        let moved = if delta_rows < 0 {
            scroll_rows.saturating_sub(delta_rows.unsigned_abs() as usize)
        } else {
            scroll_rows.saturating_add(delta_rows as usize)
        };
        self.clamp_scroll_rows(moved, records)
    }

    /// Places only the visible window, so a full 500-record history stays bounded work.
    pub(crate) fn rows(self, records: &[CardRecord<'_>], scroll_rows: usize) -> Vec<CenterRow> {
        let viewport = self.viewport();
        let first = self.clamp_scroll_rows(scroll_rows, records);
        records
            .iter()
            .enumerate()
            .skip(first)
            .take(self.capacity_from(records, first))
            .scan(viewport.y, |top, (index, record)| {
                let card = Card::new(viewport.x, *top, record);
                *top += card.layout.bounds.height + CARD_GAP;
                Some(CenterRow {
                    index,
                    id: record.id,
                    card,
                })
            })
            .collect()
    }

    /// Composes one frame: the center's own chrome, then each visible card.
    ///
    /// `hover` names at most one zone, [`Self::hover`]'s own result. The clear button swaps its
    /// existing fill, like a card's own controls; the DND toggle has no fill of its own to swap
    /// (its track already carries the on/off state), so hovering it adds one rect sized to
    /// exactly the bounds [`Self::hover`] tests, never more or less than what actually responds.
    pub(crate) fn scene<'a>(
        self,
        records: &[CardRecord<'a>],
        dnd_enabled: bool,
        scroll_rows: usize,
        hover: Option<CenterZone>,
        factor: f32,
        palette: CenterPalette,
    ) -> CenterScene<'a> {
        let CenterPalette {
            chrome,
            cards: colors,
        } = palette;
        let rows = self.rows(records, scroll_rows);
        let switch = self.dnd_switch(dnd_enabled, chrome);
        let mut shapes = Vec::with_capacity(5 + rows.len() * 4);
        shapes.push(self.panel(chrome).scaled(factor));
        let mut clear = self.clear_button(colors);
        if hover == Some(CenterZone::ClearButton) {
            clear.fill = colors.control_hover;
        }
        shapes.push(clear.scaled(factor));
        if hover == Some(CenterZone::Dnd) {
            shapes.push(
                RoundedRect::new(
                    self.dnd_bounds(),
                    CornerRadii::all(TOGGLE_HEIGHT * 0.5),
                    colors.control_hover,
                )
                .scaled(factor),
            );
        }
        shapes.push(switch.track.scaled(factor));
        shapes.push(switch.thumb.scaled(factor));

        let title = self.title();
        let clear = self.clear_bounds();
        let dnd = self.dnd_label();
        let viewport = self.viewport();
        let mut text = Vec::with_capacity(4 + rows.len() * 4);
        text.push(label(
            TITLE_LABEL,
            (title.x, title.y + TITLE_BASELINE),
            TITLE_SIZE,
            colors.text_primary,
            title.width,
            TextAlignment::Start,
            factor,
        ));
        text.push(label(
            CLEAR_LABEL,
            (clear.x, clear.y + LABEL_BASELINE),
            LABEL_SIZE,
            colors.text_primary,
            clear.width,
            TextAlignment::Center,
            factor,
        ));
        text.push(label(
            DND_LABEL,
            (dnd.x, dnd.y + LABEL_BASELINE),
            LABEL_SIZE,
            colors.text_muted,
            dnd.width,
            TextAlignment::Start,
            factor,
        ));
        if rows.is_empty() {
            // In the middle of the space the cards would have filled, both ways — an empty
            // center says so where the eye is already looking, not tucked under the header.
            text.push(label(
                EMPTY_LABEL,
                (
                    viewport.x,
                    viewport.y + viewport.height * 0.5 + LABEL_SIZE * 0.35,
                ),
                LABEL_SIZE,
                colors.text_muted,
                viewport.width,
                TextAlignment::Center,
                factor,
            ));
        }
        for row in &rows {
            let zone = hover.and_then(|zone| match zone {
                CenterZone::Card(index, zone) if index == row.index => Some(zone),
                _ => None,
            });
            row.card.compose(
                &records[row.index],
                zone,
                factor,
                colors,
                &mut shapes,
                &mut text,
            );
        }
        CenterScene { shapes, text }
    }

    /// Resolves a pointer press. The center's own controls win, then each card resolves its own.
    pub(crate) fn hit(
        self,
        x: f32,
        y: f32,
        records: &[CardRecord<'_>],
        scroll_rows: usize,
    ) -> Option<CenterIntent> {
        if self.clear_bounds().contains(x, y) {
            return Some(CenterIntent::ClearHistory);
        }
        if self.dnd_bounds().contains(x, y) {
            return Some(CenterIntent::ToggleDoNotDisturb);
        }
        for row in self.rows(records, scroll_rows) {
            let Some(intent) = row.card.hit(x, y, &records[row.index]) else {
                continue;
            };
            return Some(match intent {
                CardIntent::Dismiss => CenterIntent::Dismiss(row.id),
                CardIntent::InvokeAction { key } => CenterIntent::InvokeAction { id: row.id, key },
                CardIntent::PressBody { offset } => CenterIntent::PressBody {
                    index: row.index,
                    offset,
                },
                CardIntent::ToggleExpanded => CenterIntent::ToggleExpanded(row.id),
            });
        }
        None
    }

    /// The control or card zone under a point, mirroring [`Self::hit`] exactly but using
    /// [`Card::locate`] so a non-actionable card cannot show hover feedback for a press it would
    /// not accept.
    pub(crate) fn hover(
        self,
        x: f32,
        y: f32,
        records: &[CardRecord<'_>],
        scroll_rows: usize,
    ) -> Option<CenterZone> {
        if self.clear_bounds().contains(x, y) {
            return Some(CenterZone::ClearButton);
        }
        if self.dnd_bounds().contains(x, y) {
            return Some(CenterZone::Dnd);
        }
        self.rows(records, scroll_rows).into_iter().find_map(|row| {
            row.card
                .locate(x, y, &records[row.index])
                .map(|zone| CenterZone::Card(row.index, zone))
        })
    }

    const DND_ROW_TOP: f32 = OUTER_PADDING + HEADER_HEIGHT + SECTION_GAP;
}

#[cfg(test)]
mod tests {
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: CardColors = CardColors::resolve(&Theme::DEFAULT.palette);
    const CHROME: CenterColors = CenterColors::resolve(&Theme::DEFAULT.palette);
    const PALETTE: CenterPalette = CenterPalette::resolve(&Theme::DEFAULT.palette);
    use super::*;
    use crate::notification::card::BODY_LINES;
    use crate::notification::markup::BodyLink;
    use crate::notification::model::{NotificationAction, Urgency};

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
                focused: false,
                app_name: "Example App",
                age: "2m",
                app_name_width: 64.0,
                body_lines: BODY_LINES,
                expanded: false,
                id: entry.id,
                icon_name: "example",
                image: None,
                desktop_entry: "org.example.App",
                summary: entry.summary.as_str(),
                body: entry.body.as_str(),
                actions: entry.actions.as_slice(),
                links: entry.links.as_slice(),
                urgency: Urgency::Normal,
                actionable: true,
            })
            .collect()
    }

    fn contents<'a>(scene: &CenterScene<'a>) -> Vec<&'a str> {
        scene.text.iter().map(|text| text.content).collect()
    }

    #[test]
    fn panel_uses_the_decided_center_size_and_stacked_header() {
        let layout = CenterLayout::new();

        assert_eq!(
            layout.panel(CHROME).bounds,
            Rect::new(0.0, 0.0, 420.0, 640.0)
        );
        assert_eq!(layout.title(), Rect::new(16.0, 16.0, 304.0, 28.0));
        assert_eq!(layout.clear_bounds(), Rect::new(332.0, 16.0, 72.0, 28.0));
        assert_eq!(layout.dnd_label(), Rect::new(16.0, 56.0, 340.0, 24.0));
        assert_eq!(layout.dnd_bounds(), Rect::new(368.0, 58.0, 36.0, 20.0));
        // The viewport is exactly one card wide, so the shared card needs no center-specific size.
        assert_eq!(layout.viewport(), Rect::new(16.0, 92.0, CARD_WIDTH, 532.0));
    }

    #[test]
    fn every_placed_card_stays_fully_inside_the_viewport() {
        let layout = CenterLayout::new();
        let viewport = layout.viewport();
        let entries = entries(40);
        let records = records(&entries);
        let rows = layout.rows(&records, 0);

        // Capacity follows what the cards actually measure rather than a number written here.
        assert_eq!(rows.len(), layout.capacity_from(&records, 0));
        assert!(rows.len() >= 3, "a usable center shows several cards");
        for row in &rows {
            assert!(row.card.layout.bounds.y >= viewport.y);
            assert!(
                row.card.layout.bounds.y + row.card.layout.bounds.height
                    <= viewport.y + viewport.height
            );
        }
        assert_eq!(
            rows[1].card.layout.bounds.y
                - (rows[0].card.layout.bounds.y + rows[0].card.layout.bounds.height),
            CARD_GAP
        );
    }

    #[test]
    fn cards_follow_the_newest_first_order_from_the_scroll_offset() {
        let layout = CenterLayout::new();
        let entries = entries(8);
        let records = records(&entries);

        let rows = layout.rows(&records, 2);

        let window = 2..2 + layout.capacity_from(&records, 0);
        assert_eq!(
            rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            records[window]
                .iter()
                .map(|record| record.id)
                .collect::<Vec<_>>()
        );
        assert_eq!(rows[0].index, 2);
        assert_eq!(rows[0].card.layout.bounds.y, layout.viewport().y);
    }

    #[test]
    fn scrolling_is_bounded_by_the_last_full_page() {
        let layout = CenterLayout::new();
        let entries = entries(8);
        let records = records(&entries);

        let capacity = layout.capacity_from(&records, 0);
        let last_page = 8 - capacity;

        // A list that fits entirely cannot scroll at all.
        assert_eq!(layout.max_scroll_rows(&records[..capacity - 1]), 0);
        assert_eq!(layout.max_scroll_rows(&records), last_page);
        assert_eq!(layout.scroll_by(0, -4, &records), 0);
        assert_eq!(layout.scroll_by(1, 99, &records), last_page);
        assert_eq!(layout.scroll_by(last_page, 1, &records), last_page);
        assert_eq!(layout.rows(&records, 99).len(), capacity);
        assert_eq!(layout.rows(&records, 99)[0].index, last_page);
    }

    #[test]
    fn header_controls_resolve_their_own_intents() {
        let layout = CenterLayout::new();
        let entries = entries(3);
        let records = records(&entries);
        let clear = layout.clear_bounds();
        let toggle = layout.dnd_bounds();

        assert_eq!(
            layout.hit(clear.x + 1.0, clear.y + 1.0, &records, 0),
            Some(CenterIntent::ClearHistory)
        );
        assert_eq!(
            layout.hit(toggle.x + 1.0, toggle.y + 1.0, &records, 0),
            Some(CenterIntent::ToggleDoNotDisturb)
        );
        assert_eq!(
            layout.hit(layout.title().x, layout.title().y, &records, 0),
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
        let rows = layout.rows(&records, 0);
        let second = &rows[1];

        assert_eq!(
            layout.hit(
                second.card.dismiss.x + 1.0,
                second.card.dismiss.y + 1.0,
                &records,
                0
            ),
            Some(CenterIntent::Dismiss(second.id))
        );
        assert_eq!(
            layout.hit(
                second.card.actions()[0].bounds.x + 1.0,
                second.card.actions()[0].bounds.y + 1.0,
                &records,
                0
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
                0
            ),
            Some(CenterIntent::PressBody {
                index: 1,
                offset: 9.0,
            })
        );
    }

    #[test]
    fn hover_mirrors_hit_for_the_centers_own_controls_and_each_card() {
        let layout = CenterLayout::new();
        let mut entries = entries(2);
        entries[1].actions = vec![NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        }];
        let records = records(&entries);
        let clear = layout.clear_bounds();
        let toggle = layout.dnd_bounds();
        let rows = layout.rows(&records, 0);
        let second = &rows[1];

        assert_eq!(
            layout.hover(clear.x + 1.0, clear.y + 1.0, &records, 0),
            Some(CenterZone::ClearButton)
        );
        assert_eq!(
            layout.hover(toggle.x + 1.0, toggle.y + 1.0, &records, 0),
            Some(CenterZone::Dnd)
        );
        assert_eq!(
            layout.hover(
                second.card.dismiss.x + 1.0,
                second.card.dismiss.y + 1.0,
                &records,
                0
            ),
            Some(CenterZone::Card(1, CardZone::Dismiss))
        );
        assert_eq!(
            layout.hover(layout.title().x, layout.title().y, &records, 0),
            None
        );
    }

    #[test]
    fn hovering_the_clear_button_or_dnd_swaps_or_adds_exactly_one_shape() {
        let layout = CenterLayout::new();

        let unhovered = layout.scene(&[], false, 0, None, 1.0, PALETTE);
        let clear_hovered =
            layout.scene(&[], false, 0, Some(CenterZone::ClearButton), 1.0, PALETTE);
        let dnd_hovered = layout.scene(&[], false, 0, Some(CenterZone::Dnd), 1.0, PALETTE);

        // Panel, clear, track, thumb: hovering the clear button swaps its fill in place.
        assert_eq!(clear_hovered.shapes.len(), unhovered.shapes.len());
        assert_eq!(clear_hovered.shapes[1].fill, COLORS.control_hover);
        assert_ne!(unhovered.shapes[1].fill, COLORS.control_hover);
        // Everything but the clear button is untouched by hovering it.
        assert_eq!(clear_hovered.shapes[0], unhovered.shapes[0]);
        assert_eq!(clear_hovered.shapes[2..], unhovered.shapes[2..]);

        // The DND toggle has no fill of its own to swap, so hovering it adds one shape.
        assert_eq!(dnd_hovered.shapes.len(), unhovered.shapes.len() + 1);
    }

    #[test]
    fn an_empty_center_draws_its_header_and_an_empty_state_instead_of_cards() {
        let scene = CenterLayout::new().scene(&[], false, 0, None, 1.0, PALETTE);

        assert_eq!(
            contents(&scene),
            vec![TITLE_LABEL, CLEAR_LABEL, DND_LABEL, EMPTY_LABEL]
        );
        assert_eq!(scene.shapes.len(), 4);
    }

    #[test]
    fn each_card_contributes_its_own_primitives_to_the_scene() {
        let entries = entries(2);
        let records = records(&entries);

        let scene = CenterLayout::new().scene(&records, false, 0, None, 1.0, PALETTE);

        // Panel, clear, and the two switch parts, plus three shapes per card.
        assert_eq!(scene.shapes.len(), 4 + 2 * 3);
        assert!(contents(&scene).contains(&"summary 2"));
        assert!(contents(&scene).contains(&"body 2"));
        assert!(!contents(&scene).contains(&EMPTY_LABEL));
    }

    #[test]
    fn the_scene_shows_only_the_scrolled_window_of_a_long_history() {
        let layout = CenterLayout::new();
        let entries = entries(40);
        let records = records(&entries);

        let scene = layout.scene(&records, false, 10, None, 1.0, PALETTE);

        assert_eq!(
            scene.shapes.len(),
            4 + layout.capacity_from(&records, 0) * 3
        );
        assert!(contents(&scene).contains(&"summary 30"));
        assert!(!contents(&scene).contains(&"summary 40"));
    }

    #[test]
    fn the_dnd_switch_reflects_state_and_the_scene_follows_the_scale_factor() {
        let layout = CenterLayout::new();

        let off = layout.scene(&[], false, 0, None, 1.0, PALETTE);
        let on = layout.scene(&[], true, 0, None, 1.0, PALETTE);
        let scaled = layout.scene(&[], false, 0, None, 2.0, PALETTE);

        assert_ne!(off.shapes[2].fill, on.shapes[2].fill);
        assert_ne!(off.shapes[3].bounds.x, on.shapes[3].bounds.x);
        assert_eq!(
            scaled.shapes[0].bounds.width,
            off.shapes[0].bounds.width * 2.0
        );
        assert_eq!(scaled.text[0].baseline.1, off.text[0].baseline.1 * 2.0);
    }
}
