//! Pure placement of shared cards on the toast surface, and the input region that surface needs.
//!
//! The toast host differs from the center in exactly three ways: its cards leave on their own
//! deadline, it shows a bounded stack with no scrolling, and its dismiss control ends a
//! presentation rather than deleting a record. Everything a card draws is decided in
//! [`super::card`], not here.

use super::card::{
    CARD_GAP, CARD_WIDTH, Card, CardColors, CardIntent, CardRecord, CardZone, MAX_CARD_HEIGHT,
};
use crate::shared::ui::{Rect, RoundedRect, Text};

const OUTER_PADDING: f32 = 12.0;
const TOP_PADDING: f32 = 12.0;
/// The same five cards the admission policy keeps visible.
pub(crate) const VISIBLE_CARDS: usize = 5;

pub(crate) const SURFACE_WIDTH: u32 = (CARD_WIDTH + OUTER_PADDING * 2.0) as u32;
pub(crate) const SURFACE_HEIGHT: u32 = (TOP_PADDING * 2.0
    + MAX_CARD_HEIGHT * VISIBLE_CARDS as f32
    + CARD_GAP * (VISIBLE_CARDS as f32 - 1.0)) as u32;

/// Everything the toast surface draws for one frame, already scaled to physical pixels.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ToastScene<'a> {
    pub shapes: Vec<RoundedRect>,
    pub text: Vec<Text<'a>>,
}

/// Fixed toast-surface geometry in logical surface coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ToastStack;

impl ToastStack {
    pub(crate) const fn new() -> Self {
        Self
    }

    /// Places the visible cards top down. Anything past the visible bound is not drawn, because
    /// the surface is sized for exactly this many.
    pub(crate) fn cards(self, records: &[CardRecord<'_>]) -> Vec<Card> {
        records
            .iter()
            .take(VISIBLE_CARDS)
            .scan(TOP_PADDING, |top, record| {
                let card = Card::new(OUTER_PADDING, *top, record);
                *top += card.layout.bounds.height + CARD_GAP;
                Some(card)
            })
            .collect()
    }

    /// `hover` names at most one card and the zone within it, [`Self::hover`]'s own result —
    /// never a separate guess. Every other card composes with no hover zone.
    pub(crate) fn scene<'a>(
        self,
        records: &[CardRecord<'a>],
        hover: Option<(usize, CardZone)>,
        factor: f32,
        colors: CardColors,
    ) -> ToastScene<'a> {
        let cards = self.cards(records);
        let mut shapes = Vec::with_capacity(cards.len() * 4);
        let mut text = Vec::with_capacity(cards.len() * 4);
        for (index, card) in cards.iter().enumerate() {
            let zone = hover.and_then(|(hovered, zone)| (hovered == index).then_some(zone));
            card.compose(
                &records[index],
                zone,
                factor,
                colors,
                &mut shapes,
                &mut text,
            );
        }
        ToastScene { shapes, text }
    }

    /// Resolves a press to the card that owns it. The surface between cards stays inert.
    pub(crate) fn hit(
        self,
        x: f32,
        y: f32,
        records: &[CardRecord<'_>],
    ) -> Option<(usize, CardIntent)> {
        self.cards(records)
            .into_iter()
            .enumerate()
            .find_map(|(index, card)| {
                card.hit(x, y, &records[index])
                    .map(|intent| (index, intent))
            })
    }

    /// The card and zone under a point, or none between cards. Mirrors [`Self::hit`] exactly,
    /// using [`Card::locate`] instead of [`Card::hit`] so a non-actionable card cannot show hover
    /// feedback for a press it would not accept.
    pub(crate) fn hover(
        self,
        x: f32,
        y: f32,
        records: &[CardRecord<'_>],
    ) -> Option<(usize, CardZone)> {
        self.cards(records)
            .into_iter()
            .enumerate()
            .find_map(|(index, card)| card.locate(x, y, &records[index]).map(|zone| (index, zone)))
    }

    /// Which card's own bounds contain a point, regardless of whether anything inside it is
    /// actionable. Pausing a card's countdown on hover is unconditional — plain body text pauses
    /// exactly as much as a button does — unlike [`Self::hover`], which only names a zone the
    /// card can actually respond to and exists to drive the cursor and visual highlight instead.
    pub(crate) fn card_at(self, x: f32, y: f32, records: &[CardRecord<'_>]) -> Option<usize> {
        self.cards(records)
            .into_iter()
            .position(|card| card.layout.bounds.contains(x, y))
    }

    /// The only part of the surface that may accept input.
    ///
    /// A layer surface defaults to an infinite input region, which would swallow every click
    /// across the whole column even where nothing is drawn. Restricting it to the drawn cards
    /// keeps the empty space click-through.
    pub(crate) fn input_region(self, records: &[CardRecord<'_>]) -> Vec<Rect> {
        self.cards(records)
            .into_iter()
            .map(|card| card.layout.bounds)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: CardColors = CardColors::resolve(&Theme::DEFAULT.palette);
    use super::*;
    use crate::notification::card::BODY_LINES;
    use crate::notification::markup::BodyLink;
    use crate::notification::model::{NotificationAction, NotificationId, Urgency};

    struct Entry {
        id: NotificationId,
        summary: String,
        body: String,
        actions: Vec<NotificationAction>,
        links: Vec<BodyLink>,
    }

    fn entries(count: usize) -> Vec<Entry> {
        (1..=count)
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
                action_widths: &[],
                links: entry.links.as_slice(),
                urgency: Urgency::Normal,
                actionable: true,
            })
            .collect()
    }

    #[test]
    fn the_surface_holds_a_full_stack_of_the_tallest_cards() {
        let entries = entries(VISIBLE_CARDS);
        let mut records = records(&entries);
        let cards = ToastStack::new().cards(&records);
        let last = cards[VISIBLE_CARDS - 1].layout.bounds;

        assert_eq!(SURFACE_WIDTH, 404);
        assert_eq!(cards.len(), VISIBLE_CARDS);
        assert_eq!(cards[0].layout.bounds.y, TOP_PADDING);
        assert_eq!(cards[0].layout.bounds.x, OUTER_PADDING);
        assert_eq!(SURFACE_WIDTH as f32 - (last.x + last.width), OUTER_PADDING);
        // Ordinary cards leave the surface with room to spare — it is allocated once for the
        // worst case rather than resized every time a body grows.
        assert!(last.y + last.height < SURFACE_HEIGHT as f32 - TOP_PADDING);

        // And the worst case is a full stack of cards at the body cap, which still fits.
        for record in &mut records {
            record.body_lines = u16::MAX;
        }
        let tallest = ToastStack::new().cards(&records);
        let bottom = tallest[VISIBLE_CARDS - 1].layout.bounds;
        assert!(bottom.y + bottom.height <= SURFACE_HEIGHT as f32 - TOP_PADDING);
    }

    #[test]
    fn cards_stack_downward_without_touching() {
        let entries = entries(3);
        let cards = ToastStack::new().cards(&records(&entries));

        assert_eq!(
            cards[1].layout.bounds.y - (cards[0].layout.bounds.y + cards[0].layout.bounds.height),
            CARD_GAP
        );
        assert_eq!(
            cards[2].layout.bounds.y - (cards[1].layout.bounds.y + cards[1].layout.bounds.height),
            CARD_GAP
        );
        assert_eq!(cards[0].layout.bounds.x, cards[2].layout.bounds.x);
    }

    #[test]
    fn the_stack_never_draws_past_its_visible_bound() {
        let entries = entries(VISIBLE_CARDS + 4);

        let cards = ToastStack::new().cards(&records(&entries));

        assert_eq!(cards.len(), VISIBLE_CARDS);
        let last = cards[VISIBLE_CARDS - 1].layout.bounds;
        assert!(last.y + last.height <= SURFACE_HEIGHT as f32);
    }

    #[test]
    fn the_input_region_covers_the_cards_and_nothing_else() {
        let entries = entries(2);
        let stack = ToastStack::new();
        let records = records(&entries);

        let region = stack.input_region(&records);

        assert_eq!(region.len(), 2);
        assert_eq!(region[0], stack.cards(&records)[0].layout.bounds);
        // The gap between cards and the padding around them stay outside the region, so those
        // clicks reach whatever is underneath.
        let gap_y = region[0].y + region[0].height + CARD_GAP * 0.5;
        assert!(!region.iter().any(|rect| rect.contains(region[0].x, gap_y)));
        assert!(!region.iter().any(|rect| rect.contains(1.0, 1.0)));
        assert!(ToastStack::new().input_region(&[]).is_empty());
    }

    #[test]
    fn a_press_names_the_card_that_owns_it() {
        let mut entries = entries(3);
        entries[1].actions = vec![NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        }];
        let stack = ToastStack::new();
        let records = records(&entries);
        let cards = stack.cards(&records);

        let dismiss = cards[2].dismiss;
        assert_eq!(
            stack.hit(dismiss.x + 1.0, dismiss.y + 1.0, &records),
            Some((2, CardIntent::Dismiss))
        );
        let button = cards[1].actions()[0].bounds;
        assert_eq!(
            stack.hit(button.x + 1.0, button.y + 1.0, &records),
            Some((1, CardIntent::InvokeAction { key: "open".into() }))
        );
        // Between two cards there is nothing to press.
        assert_eq!(
            stack.hit(
                cards[0].layout.bounds.x + 1.0,
                cards[0].layout.bounds.y + cards[0].layout.bounds.height + CARD_GAP * 0.5,
                &records
            ),
            None
        );
    }

    #[test]
    fn hover_names_the_card_and_zone_under_the_point() {
        let mut entries = entries(3);
        entries[1].actions = vec![NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        }];
        let stack = ToastStack::new();
        let records = records(&entries);
        let cards = stack.cards(&records);

        let dismiss = cards[2].dismiss;
        assert_eq!(
            stack.hover(dismiss.x + 1.0, dismiss.y + 1.0, &records),
            Some((2, CardZone::Dismiss))
        );
        let button = cards[1].actions()[0].bounds;
        assert_eq!(
            stack.hover(button.x + 1.0, button.y + 1.0, &records),
            Some((1, CardZone::Action(0)))
        );
        // Between two cards there is nothing to hover, same as nothing to press.
        assert_eq!(
            stack.hover(
                cards[0].layout.bounds.x + 1.0,
                cards[0].layout.bounds.y + cards[0].layout.bounds.height + CARD_GAP * 0.5,
                &records
            ),
            None
        );
    }

    #[test]
    fn card_at_finds_plain_body_text_that_hover_would_ignore() {
        let entries = entries(2);
        let stack = ToastStack::new();
        let records = records(&entries);
        let cards = stack.cards(&records);
        let body = cards[0].layout.bounds;

        // No default action and no links: `hover` reports nothing here, since nothing on the
        // card would respond to a press. `card_at` still finds it — a countdown pauses on any
        // part of the card, actionable or not.
        assert_eq!(stack.hover(body.x + 1.0, body.y + 1.0, &records), None);
        assert_eq!(stack.card_at(body.x + 1.0, body.y + 1.0, &records), Some(0));

        // Between two cards there is nothing to pause either.
        assert_eq!(
            stack.card_at(
                cards[0].layout.bounds.x + 1.0,
                cards[0].layout.bounds.y + cards[0].layout.bounds.height + CARD_GAP * 0.5,
                &records
            ),
            None
        );
    }

    #[test]
    fn only_the_hovered_card_receives_its_zone() {
        let entries = entries(2);
        let records = records(&entries);

        // Hovering card 0's dismiss must not tint card 1's, and vice versa: each scene call only
        // ever carries one (index, zone) pair, so this is really checking the routing, not the
        // per-card fill logic already covered in card.rs's own tests.
        let hovered = ToastStack::new().scene(&records, Some((0, CardZone::Dismiss)), 1.0, COLORS);
        let unhovered = ToastStack::new().scene(&records, None, 1.0, COLORS);

        assert_ne!(hovered.shapes, unhovered.shapes);
        // Card 1's shapes (surface, accent, dismiss) sit right after card 0's in the flat list.
        let card_shape_count = 3;
        assert_eq!(
            hovered.shapes[card_shape_count..],
            unhovered.shapes[card_shape_count..]
        );
    }

    #[test]
    fn every_card_contributes_its_own_primitives() {
        let entries = entries(2);
        let records = records(&entries);

        let scene = ToastStack::new().scene(&records, None, 1.0, COLORS);

        assert_eq!(scene.shapes.len(), 2 * 3);
        let contents: Vec<_> = scene.text.iter().map(|item| item.content).collect();
        assert!(contents.contains(&"summary 1"));
        // The body reaches the toast, which is the whole point of sharing the card.
        assert!(contents.contains(&"body 1"));
        assert!(contents.contains(&"body 2"));
    }
}
