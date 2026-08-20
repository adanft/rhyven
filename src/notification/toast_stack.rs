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

/// How far in from the right edge of the output the cards sit.
///
/// Expressed as padding inside the surface rather than as a margin asked of the compositor, and
/// the two are the same thing here: the surface is transparent, anchored flush into the corner,
/// and draws nothing outside the cards. Splitting one gap across both would only make it
/// possible for them to disagree.
const OUTER_PADDING: f32 = 12.0;
/// How far off its resting place a card starts.
///
/// Its whole width plus the padding, so it begins entirely past the surface's edge and is never
/// drawn half-clipped by it — a toast that faded in from the middle of the column would read as
/// something appearing rather than as something arriving.
const ARRIVAL_SLIDE: f32 = CARD_WIDTH + OUTER_PADDING;
/// How far below the bar the first card's top edge sits.
///
/// Counted from what the compositor hands this surface, not from the top of the output. The bar
/// reserves its own height through its exclusive zone, so a margin measured from the screen edge
/// would spend that height a second time and push the whole column down by a bar.
const TOP_PADDING: f32 = 10.0;
/// The same five cards the admission policy keeps visible.
pub(crate) const VISIBLE_CARDS: usize = 5;

pub(crate) const SURFACE_WIDTH: u32 = (CARD_WIDTH + OUTER_PADDING * 2.0) as u32;
pub(crate) const SURFACE_HEIGHT: u32 = (TOP_PADDING * 2.0
    + MAX_CARD_HEIGHT * VISIBLE_CARDS as f32
    + CARD_GAP * (VISIBLE_CARDS as f32 - 1.0)) as u32;

/// Whether this card has stopped being a control.
///
/// The moment it starts leaving, not the moment it finishes: a card sliding away is one the user
/// has already been answered about, and the whole stack is moving past the pointer while it goes.
fn leaving(record: &CardRecord<'_>) -> bool {
    record.departure > 0.0
}

/// How far right of its resting place a card is, arriving or leaving.
///
/// One number for both, because they are the same movement in opposite directions: a card
/// arrives from the edge it leaves by, so nothing has to decide which of the two it is watching.
fn slide_offset(record: &CardRecord<'_>) -> f32 {
    let away = (1.0 - record.arrival.clamp(0.0, 1.0)).max(record.departure.clamp(0.0, 1.0));
    away * ARRIVAL_SLIDE
}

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
    ///
    /// A card that has not finished arriving is offset toward the edge it came in from, and the
    /// stack below it is not: a toast slides in over the column rather than pushing it, so an
    /// arrival never moves a card somebody is already reading. Its own height still counts from
    /// the moment it exists, which is what keeps the one behind it from being drawn through.
    ///
    /// The offset lives here rather than in the scene because [`Self::hit`] and [`Self::hover`]
    /// share this function: a card is pressed exactly where it is drawn, mid-arrival included.
    pub(crate) fn cards(self, records: &[CardRecord<'_>]) -> Vec<Card> {
        records
            .iter()
            .take(VISIBLE_CARDS)
            .scan(TOP_PADDING, |top, record| {
                let card = Card::new(OUTER_PADDING + slide_offset(record), *top, record);
                // The room a card takes closes as it leaves, which is the whole of the reflow:
                // every card after it is placed against this running total, so they rise into
                // the gap rather than jumping into it once it is empty.
                let share = 1.0 - record.departure.clamp(0.0, 1.0);
                *top += (card.layout.bounds.height + CARD_GAP) * share;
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
    ///
    /// A card on its way out answers nothing at all. It is still drawn, and it is no longer a
    /// control: a card the user is watching leave is not one they are choosing, and the stack
    /// rising past the pointer must not hand a press to whatever slid under it.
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
                leaving(&records[index])
                    .then_some(())
                    .map_or_else(|| card.hit(x, y, &records[index]), |()| None)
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
            .find_map(|(index, card)| {
                (!leaving(&records[index]))
                    .then(|| card.locate(x, y, &records[index]))
                    .flatten()
                    .map(|zone| (index, zone))
            })
    }

    /// Which card's own bounds contain a point, regardless of whether anything inside it is
    /// actionable. Pausing a card's countdown on hover is unconditional — plain body text pauses
    /// exactly as much as a button does — unlike [`Self::hover`], which only names a zone the
    /// card can actually respond to and exists to drive the cursor and visual highlight instead.
    pub(crate) fn card_at(self, x: f32, y: f32, records: &[CardRecord<'_>]) -> Option<usize> {
        self.cards(records)
            .into_iter()
            .enumerate()
            .find(|(index, card)| !leaving(&records[*index]) && card.layout.bounds.contains(x, y))
            .map(|(index, _)| index)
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
    fn a_leaving_card_closes_its_own_room_and_the_stack_rises_into_it() {
        // The reflow is the point. A card that vanished and left the ones below it to jump is
        // the whole column moving at once, which reads as the list being rebuilt rather than as
        // one notification going away.
        let entries = entries(3);
        let mut records = records(&entries);
        let settled = ToastStack::new().cards(&records);

        records[0].departure = 1.0;
        let closed = ToastStack::new().cards(&records);

        // Everything below has risen by exactly the room the first one gave up.
        let freed = settled[1].layout.bounds.y - settled[0].layout.bounds.y;
        assert_eq!(
            closed[1].layout.bounds.y,
            settled[1].layout.bounds.y - freed
        );
        assert_eq!(
            closed[2].layout.bounds.y,
            settled[2].layout.bounds.y - freed
        );

        // Half way, they are half way. A gap that closed in one step would be the jump again,
        // just later.
        records[0].departure = 0.5;
        let halfway = ToastStack::new().cards(&records);
        assert!(halfway[1].layout.bounds.y < settled[1].layout.bounds.y);
        assert!(halfway[1].layout.bounds.y > closed[1].layout.bounds.y);

        // And it leaves the way it arrived, by the same edge.
        assert!(halfway[0].layout.bounds.x > settled[0].layout.bounds.x);
    }

    #[test]
    fn a_card_on_its_way_out_answers_nothing() {
        // A card the user is watching leave is not one they are choosing, and the stack is
        // rising past the pointer the whole time it goes. Anything it still accepted would be a
        // press landing on a notification that has already been answered.
        let entries = entries(2);
        let mut records = records(&entries);
        let stack = ToastStack::new();
        let card = stack.cards(&records)[0];
        // The one control every toast has, so the baseline below is a press that really would
        // have done something.
        let dismiss = (
            card.dismiss.x + card.dismiss.width * 0.5,
            card.dismiss.y + card.dismiss.height * 0.5,
        );

        assert!(stack.card_at(dismiss.0, dismiss.1, &records).is_some());
        assert!(stack.hover(dismiss.0, dismiss.1, &records).is_some());
        assert!(stack.hit(dismiss.0, dismiss.1, &records).is_some());

        // The moment it starts leaving, not the moment it finishes.
        records[0].departure = 0.01;
        assert!(stack.hit(dismiss.0, dismiss.1, &records).is_none());
        assert!(stack.hover(dismiss.0, dismiss.1, &records).is_none());
        assert!(stack.card_at(dismiss.0, dismiss.1, &records).is_none());

        // The one below it is still a control, and still where it is drawn.
        let below = stack.cards(&records)[1];
        let under = (
            below.layout.bounds.x + below.layout.bounds.width * 0.5,
            below.layout.bounds.y + 8.0,
        );
        assert_eq!(stack.card_at(under.0, under.1, &records), Some(1));
    }

    #[test]
    fn a_toast_slides_in_over_the_column_rather_than_pushing_it() {
        // An arrival that moved the cards below it would shift a card somebody is already
        // reading, which is the one thing a notification must not do to the one before it.
        let entries = entries(2);
        let mut records = records(&entries);
        let settled = ToastStack::new().cards(&records);

        records[0].arrival = 0.0;
        let arriving = ToastStack::new().cards(&records);

        // The new card starts entirely past the edge, never half-clipped by it.
        assert!(arriving[0].layout.bounds.x >= SURFACE_WIDTH as f32);
        // Every card keeps its row, the arriving one included: only the horizontal offset moves.
        for (before, after) in settled.iter().zip(&arriving) {
            assert_eq!(before.layout.bounds.y, after.layout.bounds.y);
            assert_eq!(before.layout.bounds.height, after.layout.bounds.height);
        }
        assert_eq!(settled[1].layout.bounds.x, arriving[1].layout.bounds.x);

        // And it travels the whole way, arriving exactly where a settled card sits.
        records[0].arrival = 0.5;
        let halfway = ToastStack::new().cards(&records)[0].layout.bounds.x;
        assert!(halfway > settled[0].layout.bounds.x);
        assert!(halfway < arriving[0].layout.bounds.x);
        records[0].arrival = 1.0;
        assert_eq!(
            ToastStack::new().cards(&records)[0].layout.bounds.x,
            settled[0].layout.bounds.x
        );
    }

    #[test]
    fn a_card_is_pressed_where_it_is_drawn_even_while_it_is_still_arriving() {
        // `cards`, `hit` and `hover` share one placement, so a card halfway in cannot be pressed
        // at the place it is going to be.
        let entries = entries(1);
        let mut records = records(&entries);
        records[0].arrival = 0.25;
        let card = ToastStack::new().cards(&records)[0];
        let inside = (card.layout.bounds.x + 4.0, card.layout.bounds.y + 4.0);
        let resting = (OUTER_PADDING + 4.0, card.layout.bounds.y + 4.0);

        assert!(
            ToastStack::new()
                .card_at(inside.0, inside.1, &records)
                .is_some()
        );
        // Where it will be is not where it is.
        assert!(
            ToastStack::new()
                .card_at(resting.0, resting.1, &records)
                .is_none()
        );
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
