//! Pure placement of shared cards on the toast surface, and the input region that surface needs.
//!
//! The toast host differs from the center in exactly three ways: its cards leave on their own
//! deadline, it shows a bounded stack with no scrolling, and its dismiss control ends a
//! presentation rather than deleting a record. Everything a card draws is decided in
//! [`super::card`], not here.

use super::card::{
    BODY_LINE_HEIGHT, BODY_LINES, CARD_GAP, CARD_WIDTH, Card, CardColors, CardIntent, CardRecord,
    CardZone, EXPANDED_BODY_LINES, MAX_CARD_HEIGHT,
};
use crate::shared::ui::{IconGlyph, Rect, RoundedRect, Text};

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
/// How much room the column leaves above the bottom of the output.
const BOTTOM_MARGIN: f32 = 12.0;
/// What one more card costs: its own worst-case height and the gap above it.
const CARD_STEP: u32 = MAX_CARD_HEIGHT as u32 + CARD_GAP as u32;
/// How many cards to keep before any output has said how tall it is.
///
/// Only ever used for the moment between the shell starting and the compositor answering, and
/// for the pure tests that have no compositor to ask. The reference stands on the same number
/// for the same reason.
pub(crate) const DEFAULT_VISIBLE_CARDS: usize = 4;

pub(crate) const SURFACE_WIDTH: u32 = (CARD_WIDTH + OUTER_PADDING * 2.0) as u32;

/// What opening one card to this many body lines costs the column.
///
/// The body band is the only part of a card whose size changes, so the extra room an opened card
/// needs is exactly the lines it gained. Counted in whole lines, and the budget below is derived
/// from the same step, so what the surface grows by is what a card can grow into.
const fn opened_body_extra(lines: u16) -> u32 {
    lines.saturating_sub(BODY_LINES) as u32 * BODY_LINE_HEIGHT as u32
}

/// The room the column keeps back so one card can always be opened to its full budget.
///
/// Reserved up front rather than taken from what happens to be left. Room found afterward is
/// whatever the card count rounded away — nine lines on one screen, none on the next — and a
/// control that opens a two-line message into a three-line one reads as broken rather than as
/// bounded. Reserving it makes the count and the budget agree by construction.
///
/// Paid whether or not anything is open, which is what costs the column a card. That is the
/// trade: a column one card shorter is worth more than a column that cannot open the message
/// somebody is trying to read.
const RESERVED_EXPANSION: u32 = opened_body_extra(EXPANDED_BODY_LINES);

/// How many cards an output this tall has room for, and never fewer than one.
///
/// A column is as long as the screen it is on: a laptop panel should not be asked to draw past
/// its own edge, and a tall monitor has no reason to stop at four when it could show ten. The
/// count is measured against the tallest a card can be rather than a typical one, because every
/// card is drawn inside the surface this number sizes — counting against an average would clip
/// exactly the cards that earned their height.
///
/// [`RESERVED_EXPANSION`] comes off the screen before any card is counted, so the column stops
/// one card short of what it could physically hold and the room to open one is always there.
///
/// One card is the floor, reservation included. A screen too short to fit even that is a screen
/// the column is unreadable on either way, and showing nothing would lose the notification
/// instead — a screen that short simply offers no expansion, which [`expanded_body_budget`]
/// answers on its own.
pub(crate) const fn visible_cards(output_height: u32) -> usize {
    let available = output_height
        .saturating_sub(TOP_PADDING as u32 + BOTTOM_MARGIN as u32 + RESERVED_EXPANSION);
    // The gap is added back because the last card in a column has no gap under it, so N cards
    // cost `N * CARD_STEP - CARD_GAP` rather than `N * CARD_STEP`.
    let fits = (available + CARD_GAP as u32) / CARD_STEP;
    if fits < 1 { 1 } else { fits as usize }
}

/// How tall the surface must be to hold that many cards at their worst.
///
/// The collapsed column only: the cards themselves, with no room for an opened one. The surface a
/// column is actually allocated is [`expanded_surface_height`], which adds that room permanently;
/// this is the geometry the cards are laid out against inside it.
pub(crate) const fn surface_height(visible: usize) -> u32 {
    let visible = if visible < 1 { 1 } else { visible as u32 };
    TOP_PADDING as u32 + visible * CARD_STEP - CARD_GAP as u32 + BOTTOM_MARGIN as u32
}

/// How tall a toast surface is: every card at its tallest, plus the one opened body.
///
/// One card, never more. The column keeps at most one open at a time, so the worst case this has
/// to be allocated for is every card at its tallest plus one opened body — a column where each
/// card could be open at once would have the whole screen for a worst case.
///
/// The column is allocated this height for good rather than grown when a card opens. A layer
/// surface resize is a movement the compositor animates in its own right, drawn on top of the
/// card's own opening, and a resize that lands a frame after the card has finished closing reads
/// as a second contraction — a bounce. [`RESERVED_EXPANSION`] is what makes the permanent
/// allocation safe: [`visible_cards`] already kept this room off the screen, so a surface this
/// tall always fits the output it was counted against.
///
/// The spare band costs nothing while nothing is open. [`ToastStack::input_region`] is restricted
/// to the cards actually drawn, so the height above them is transparent and clicks through.
pub(crate) const fn expanded_surface_height(visible: usize, lines: u16) -> u32 {
    surface_height(visible) + opened_body_extra(lines)
}

/// How many body lines an opened card may show on an output this tall.
///
/// The full [`EXPANDED_BODY_LINES`] on every screen the reservation fits, which is what reserving
/// it up front buys: the count already left this room, so the budget is not what rounding
/// happened to spare.
///
/// The clamp below it is the edge case that reservation cannot cover — a screen too short for
/// even one reserved slot, where the column falls back to its floor of one card. There the budget
/// is whatever the screen genuinely has left, in whole body lines, because a card opened past it
/// would be drawn off the bottom of the output and a surface grown past the screen has its last
/// card clipped rather than shown. With nothing at all to spare it answers the collapsed budget,
/// which is a column that offers no expand control rather than one whose control opens onto
/// nothing.
pub(crate) const fn expanded_body_budget(output_height: u32) -> u16 {
    let column = surface_height(visible_cards(output_height));
    let spare = output_height.saturating_sub(column) / BODY_LINE_HEIGHT as u32;
    let budget = BODY_LINES as u32 + spare;
    if budget > EXPANDED_BODY_LINES as u32 {
        EXPANDED_BODY_LINES
    } else {
        budget as u16
    }
}

/// Whether this card has stopped being a control.
///
/// The moment it starts leaving, not the moment it finishes: a card sliding away is one the user
/// has already been answered about, and the whole stack is moving past the pointer while it goes.
fn leaving(record: &CardRecord<'_>) -> bool {
    motion_progress(record.departure) > 0.0
}

/// One bounded motion value. Protocol/runtime state should already be finite, but geometry must
/// stay usable even when a defensive fixture or future producer hands it an invalid float.
fn motion_progress(progress: f32) -> f32 {
    if progress.is_nan() {
        0.0
    } else {
        progress.clamp(0.0, 1.0)
    }
}

/// How much vertical room this card currently owns.
///
/// Arrival opens the room and departure closes whatever room has opened. Multiplication keeps a
/// defensive overlap continuous and bounded instead of letting either field create extra space.
fn occupied_share(record: &CardRecord<'_>) -> f32 {
    motion_progress(record.arrival) * (1.0 - motion_progress(record.departure))
}

/// How far right of its resting place a card is, arriving or leaving.
///
/// One number for both, because they are the same movement in opposite directions: a card
/// arrives from the edge it leaves by, so nothing has to decide which of the two it is watching.
fn slide_offset(record: &CardRecord<'_>) -> f32 {
    let away = (1.0 - motion_progress(record.arrival)).max(motion_progress(record.departure));
    away * ARRIVAL_SLIDE
}

/// Everything the toast surface draws for one frame, already scaled to physical pixels.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ToastScene<'a> {
    pub shapes: Vec<RoundedRect>,
    pub text: Vec<Text<'a>>,
    /// Runs paired with the rectangle each one may not paint outside. A card opening or closing
    /// puts its body here: the column has no clip of its own, so this is what keeps the lines the
    /// band has not reached yet off the card below.
    pub scissored_text: Vec<(Rect, Text<'a>)>,
    pub icon_glyphs: Vec<IconGlyph<'a>>,
}

/// Toast-surface geometry in logical surface coordinates, for a surface holding this many cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ToastStack {
    /// However many the output this is drawn on has room for. Carried rather than read from a
    /// constant so the placement, the hit test and the surface's own height cannot disagree
    /// about how long the column is.
    visible: usize,
}

impl Default for ToastStack {
    fn default() -> Self {
        Self::new(DEFAULT_VISIBLE_CARDS)
    }
}

impl ToastStack {
    pub(crate) const fn new(visible: usize) -> Self {
        Self { visible }
    }

    /// Places the visible cards top down. Anything past the visible bound is not drawn, because
    /// the surface is sized for exactly this many.
    ///
    /// A card that has not finished arriving is offset toward the edge it came in from while its
    /// occupied room grows by the same progress. Older cards therefore reflow instead of jumping
    /// to the arriving card's final position before it can be seen.
    ///
    /// The offset lives here rather than in the scene because [`Self::hit`] and [`Self::hover`]
    /// share this function: a card is pressed or highlighted exactly where it is drawn,
    /// mid-arrival included.
    pub(crate) fn cards(self, records: &[CardRecord<'_>]) -> Vec<Card> {
        records
            .iter()
            .take(self.visible)
            .scan(TOP_PADDING, |top, record| {
                let card = Card::new(OUTER_PADDING + slide_offset(record), *top, record);
                // Every later card follows this one resolved share, so arrival and departure
                // reflow cannot disagree with the geometry scene, hit testing, and input regions
                // all consume through this function.
                *top += (card.layout.bounds.height + CARD_GAP) * occupied_share(record);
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
        let mut icon_glyphs = Vec::with_capacity(cards.len());
        let mut scissored_text = Vec::new();
        for (index, card) in cards.iter().enumerate() {
            let zone = hover.and_then(|(hovered, zone)| {
                (hovered == index && !leaving(&records[index])).then_some(zone)
            });
            card.compose(
                &records[index],
                zone,
                factor,
                colors,
                (
                    &mut shapes,
                    &mut text,
                    &mut icon_glyphs,
                    &mut scissored_text,
                ),
            );
        }
        ToastScene {
            shapes,
            text,
            scissored_text,
            icon_glyphs,
        }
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
        for (index, card) in self.cards(records).into_iter().enumerate() {
            if !card.layout.bounds.contains(x, y) {
                continue;
            }
            if leaving(&records[index]) {
                return None;
            }
            // During arrival two cards can overlap. The first one is visually on top, so inert
            // space on it must not expose an older card's action through the surface.
            return card
                .hit(x, y, &records[index])
                .map(|intent| (index, intent));
        }
        None
    }

    /// The card and zone under a point, or none between cards. Inert card surface is reported for
    /// visual feedback, while [`Self::hit`] continues to reject it.
    pub(crate) fn hover(
        self,
        x: f32,
        y: f32,
        records: &[CardRecord<'_>],
    ) -> Option<(usize, CardZone)> {
        for (index, card) in self.cards(records).into_iter().enumerate() {
            if !card.layout.bounds.contains(x, y) {
                continue;
            }
            return (!leaving(&records[index]))
                .then(|| card.locate(x, y, &records[index]))
                .flatten()
                .map(|zone| (index, zone));
        }
        None
    }

    /// Which card's own bounds contain a point, regardless of whether anything inside it is
    /// actionable. Pausing a card's countdown on hover is unconditional and resolved separately
    /// from the visual zone so cursor policy can never gate expiry.
    pub(crate) fn card_at(self, x: f32, y: f32, records: &[CardRecord<'_>]) -> Option<usize> {
        for (index, card) in self.cards(records).into_iter().enumerate() {
            if !card.layout.bounds.contains(x, y) {
                continue;
            }
            return (!leaving(&records[index])).then_some(index);
        }
        None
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
    use crate::notification::card::{BODY_LINES, DEFAULT_ACTION, TIMEOUT_BAR_HEIGHT};
    use crate::notification::markup::BodyLink;
    use crate::notification::model::{NotificationAction, NotificationId, Urgency};

    #[test]
    fn a_taller_screen_holds_a_longer_column() {
        // A laptop panel, a common desktop monitor, and a tall one, at the heights they
        // actually report.
        let short = visible_cards(1080);
        let ordinary = visible_cards(1440);
        let tall = visible_cards(2160);

        assert!(short < ordinary, "{short} < {ordinary}");
        assert!(ordinary < tall, "{ordinary} < {tall}");
    }

    #[test]
    fn every_column_it_reports_fits_the_screen_it_was_measured_from() {
        // The whole point of the count: the surface sized for it must not reach past the output
        // it is drawn on, or the last card would be drawn into nothing.
        for height in [240, 600, 720, 768, 800, 1080, 1200, 1440, 1600, 2160, 4320] {
            let visible = visible_cards(height);
            let surface = surface_height(visible);
            assert!(
                surface <= height || visible == 1,
                "{visible} cards need {surface} on a screen of {height}"
            );
            // And it takes every card the screen has room for once the room to open one has been
            // kept back — one more would fit only by spending the reservation.
            assert!(
                expanded_surface_height(visible + 1, EXPANDED_BODY_LINES) > height,
                "{} cards would still have left room to open one in {height}",
                visible + 1
            );
        }
    }

    #[test]
    fn a_screen_with_no_room_still_shows_one() {
        // Showing nothing would lose the notification outright, which is worse than a column
        // that runs past the edge of a screen it was never going to be readable on.
        assert_eq!(visible_cards(0), 1);
        assert_eq!(visible_cards(1), 1);
        assert_eq!(visible_cards(MAX_CARD_HEIGHT as u32), 1);
    }

    #[test]
    fn the_column_keeps_a_card_back_so_one_can_always_be_opened() {
        // What the reservation costs, on the screens people actually have. Roughly a slot each —
        // the room one opened card needs is a little under one card's step, so which side of a
        // step it lands on decides whether it takes one slot or two.
        for (height, cards) in [(768, 2), (1080, 4), (1440, 6), (1600, 6), (2160, 9)] {
            assert_eq!(visible_cards(height), cards, "on a screen of {height}");
        }

        // And what it buys: the whole budget, on every one of them, rather than whatever the
        // count happened to round away.
        for height in [768, 1080, 1200, 1440, 1600, 2160, 4320] {
            assert_eq!(
                expanded_body_budget(height),
                EXPANDED_BODY_LINES,
                "on a screen of {height}"
            );
        }
    }

    #[test]
    fn a_screen_too_short_to_reserve_still_shows_a_column() {
        // The floor outranks the reservation: a screen that cannot hold a card and the room to
        // open it still shows the card, and simply offers less to open — down to nothing at all.
        let floor = surface_height(1);
        assert_eq!(visible_cards(floor), 1);
        assert_eq!(visible_cards(floor + RESERVED_EXPANSION - 1), 1);
        assert!(expanded_body_budget(floor + RESERVED_EXPANSION - 1) < EXPANDED_BODY_LINES);
        assert_eq!(expanded_body_budget(floor), BODY_LINES);

        // One card and the room to open it fully is exactly where the reservation starts paying.
        assert_eq!(visible_cards(floor + RESERVED_EXPANSION), 1);
        assert_eq!(
            expanded_body_budget(floor + RESERVED_EXPANSION),
            EXPANDED_BODY_LINES
        );
    }

    #[test]
    fn an_opened_card_never_pushes_the_surface_past_the_screen() {
        // The budget exists for exactly this: the column is already sized for its worst case, so
        // whatever a card opens into has to come out of what the screen has left.
        for height in [240, 600, 720, 768, 800, 1080, 1200, 1440, 1600, 2160, 4320] {
            let visible = visible_cards(height);
            let budget = expanded_body_budget(height);
            let opened = expanded_surface_height(visible, budget);
            assert!(
                opened <= height,
                "an open card needs {opened} on a screen of {height}"
            );
            assert!(
                (BODY_LINES..=EXPANDED_BODY_LINES).contains(&budget),
                "{budget} lines is not a budget a card can draw"
            );
        }
    }

    #[test]
    fn a_screen_with_no_room_to_spare_offers_no_expansion() {
        // Collapsed is the floor. A screen that cannot hold one more line answers the budget a
        // card already has, which reads as no expand control rather than one that opens nothing.
        assert_eq!(expanded_body_budget(0), BODY_LINES);
        assert_eq!(expanded_body_budget(surface_height(1)), BODY_LINES);
        assert_eq!(expanded_body_budget(surface_height(1) - 1), BODY_LINES);
    }

    #[test]
    fn a_column_with_nothing_open_costs_exactly_the_reservation() {
        // What makes allocating for the worst case affordable: a column with nothing open is the
        // collapsed height and not a pixel more, and the band above it is exactly the room
        // `visible_cards` already kept back. Any other overhead would be a column that gave up a
        // card and then failed to fit anyway.
        for visible in 1..=8 {
            assert_eq!(
                expanded_surface_height(visible, BODY_LINES),
                surface_height(visible)
            );
            assert_eq!(
                expanded_surface_height(visible, EXPANDED_BODY_LINES),
                surface_height(visible) + RESERVED_EXPANSION
            );
        }
    }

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
                // A toast is put away, not thrown out.
                deletes: false,
                focused: false,
                expiry_fraction: None,
                app_name: "Example App",
                age: "2m",
                app_name_width: 64.0,
                body_lines: BODY_LINES,
                allows_expansion: true,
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
    fn an_opened_card_pushes_the_column_down_instead_of_over_it() {
        // A card grows into room the column gives it, never over the card under it: every later
        // top follows this one's real height, and the surface grown for it holds the result.
        let entries = entries(4);
        let mut records = records(&entries);
        records[1].body_lines = EXPANDED_BODY_LINES;
        records[1].expanded = true;

        let cards = ToastStack::new(4).cards(&records);

        for pair in cards.windows(2) {
            let above = pair[0].layout.bounds;
            let below = pair[1].layout.bounds;
            assert!(
                above.y + above.height + CARD_GAP <= below.y,
                "a card ending at {} overlaps the one starting at {}",
                above.y + above.height,
                below.y
            );
        }
        let last = cards.last().expect("the column drew every card").layout;
        assert!(
            last.bounds.y + last.bounds.height
                <= expanded_surface_height(4, EXPANDED_BODY_LINES) as f32,
            "the column runs past the surface grown for it"
        );
    }

    #[test]
    fn a_leaving_card_closes_its_own_room_and_the_stack_rises_into_it() {
        // The reflow is the point. A card that vanished and left the ones below it to jump is
        // the whole column moving at once, which reads as the list being rebuilt rather than as
        // one notification going away.
        let entries = entries(3);
        let mut records = records(&entries);
        let settled = ToastStack::default().cards(&records);

        records[0].departure = 1.0;
        let closed = ToastStack::default().cards(&records);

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
        let halfway = ToastStack::default().cards(&records);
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
        let stack = ToastStack::default();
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
        let stale_hover = stack.scene(&records, Some((0, CardZone::Dismiss)), 1.0, COLORS);
        assert_eq!(
            stale_hover.shapes[0].border.map(|border| border.color),
            Some(COLORS.card_border)
        );

        // The one below it is still a control, and still where it is drawn.
        let below = stack.cards(&records)[1];
        let under = (
            below.layout.bounds.x + below.layout.bounds.width * 0.5,
            below.layout.bounds.y + 8.0,
        );
        assert_eq!(stack.card_at(under.0, under.1, &records), Some(1));
    }

    #[test]
    fn an_arriving_toast_grows_its_room_while_sliding_in() {
        let entries = entries(2);
        let mut records = records(&entries);
        let settled = ToastStack::default().cards(&records);
        let step = settled[1].layout.bounds.y - settled[0].layout.bounds.y;

        records[0].arrival = 0.0;
        let start = ToastStack::default().cards(&records);

        // The new card starts entirely past the edge, never half-clipped by it.
        assert!(start[0].layout.bounds.x >= SURFACE_WIDTH as f32);
        // It occupies no vertical room yet, so the older card has not jumped down before the new
        // one can be seen.
        assert_eq!(start[1].layout.bounds.y, start[0].layout.bounds.y);

        // Horizontal arrival and vertical reflow are the same resolved progress.
        records[0].arrival = 0.5;
        let halfway = ToastStack::default().cards(&records);
        assert!(halfway[0].layout.bounds.x > settled[0].layout.bounds.x);
        assert!(halfway[0].layout.bounds.x < start[0].layout.bounds.x);
        assert_eq!(halfway[1].layout.bounds.y, TOP_PADDING + step * 0.5);
        let older = halfway[1].layout.bounds;
        let point = (older.x + 4.0, older.y + 4.0);
        assert_eq!(
            ToastStack::default().card_at(point.0, point.1, &records),
            Some(1)
        );
        assert_eq!(
            ToastStack::default().hover(point.0, point.1, &records),
            Some((1, CardZone::Surface))
        );
        assert_eq!(
            ToastStack::default().input_region(&records),
            halfway
                .iter()
                .map(|card| card.layout.bounds)
                .collect::<Vec<_>>()
        );

        records[0].arrival = 1.0;
        let arrived = ToastStack::default().cards(&records);
        assert_eq!(arrived, settled);
    }

    #[test]
    fn overlapping_motion_stays_bounded_and_never_clicks_through_the_newest_card() {
        let mut entries = entries(5);
        entries[1].actions = vec![NotificationAction {
            key: DEFAULT_ACTION.into(),
            label: "Open".into(),
        }];
        let mut records = records(&entries);
        records[0].arrival = 0.9;
        records[2].arrival = 0.6;
        records[2].departure = 0.2;
        records[3].arrival = f32::NAN;
        records[3].departure = f32::NAN;
        records[4].arrival = f32::INFINITY;
        records[4].departure = f32::NEG_INFINITY;
        let stack = ToastStack::new(5);
        let cards = stack.cards(&records);

        assert!(cards.iter().all(|card| {
            let bounds = card.layout.bounds;
            bounds.x.is_finite()
                && bounds.y.is_finite()
                && bounds.x >= OUTER_PADDING
                && bounds.x <= OUTER_PADDING + ARRIVAL_SLIDE
                && bounds.y >= TOP_PADDING
                && bounds.y + bounds.height <= surface_height(5) as f32
        }));
        assert_eq!(
            stack.input_region(&records),
            cards
                .iter()
                .map(|card| card.layout.bounds)
                .collect::<Vec<_>>()
        );

        let overlap = (
            cards[0].layout.bounds.x + 10.0,
            cards[1].layout.bounds.y + 2.0,
        );
        assert!(cards[0].layout.bounds.contains(overlap.0, overlap.1));
        assert!(cards[1].layout.bounds.contains(overlap.0, overlap.1));
        assert_eq!(
            stack.hover(overlap.0, overlap.1, &records),
            Some((0, CardZone::Surface))
        );
        // Inert pixels on the newest card occlude the older card's default action.
        assert_eq!(stack.hit(overlap.0, overlap.1, &records), None);
    }

    #[test]
    fn a_card_is_pressed_where_it_is_drawn_even_while_it_is_still_arriving() {
        // `cards`, `hit` and `hover` share one placement, so a card halfway in cannot be pressed
        // at the place it is going to be.
        let entries = entries(1);
        let mut records = records(&entries);
        records[0].arrival = 0.25;
        let card = ToastStack::default().cards(&records)[0];
        let inside = (card.layout.bounds.x + 4.0, card.layout.bounds.y + 4.0);
        let resting = (OUTER_PADDING + 4.0, card.layout.bounds.y + 4.0);

        assert!(
            ToastStack::default()
                .card_at(inside.0, inside.1, &records)
                .is_some()
        );
        // Where it will be is not where it is.
        assert!(
            ToastStack::default()
                .card_at(resting.0, resting.1, &records)
                .is_none()
        );
    }

    #[test]
    fn the_surface_holds_a_full_stack_of_the_tallest_cards() {
        let entries = entries(DEFAULT_VISIBLE_CARDS);
        let mut records = records(&entries);
        let cards = ToastStack::default().cards(&records);
        let last = cards[DEFAULT_VISIBLE_CARDS - 1].layout.bounds;

        assert_eq!(SURFACE_WIDTH, 404);
        assert_eq!(cards.len(), DEFAULT_VISIBLE_CARDS);
        assert_eq!(cards[0].layout.bounds.y, TOP_PADDING);
        assert_eq!(cards[0].layout.bounds.x, OUTER_PADDING);
        assert_eq!(SURFACE_WIDTH as f32 - (last.x + last.width), OUTER_PADDING);
        // Ordinary cards leave the surface with room to spare — it is allocated once for the
        // worst case rather than resized every time a body grows.
        assert!(last.y + last.height < surface_height(DEFAULT_VISIBLE_CARDS) as f32 - TOP_PADDING);

        // And the worst case is a full stack of cards at the body cap, which still fits.
        for record in &mut records {
            record.body_lines = u16::MAX;
        }
        let tallest = ToastStack::default().cards(&records);
        let bottom = tallest[DEFAULT_VISIBLE_CARDS - 1].layout.bounds;
        assert!(
            bottom.y + bottom.height <= surface_height(DEFAULT_VISIBLE_CARDS) as f32 - TOP_PADDING
        );
    }

    #[test]
    fn a_long_toast_offers_the_control_that_opens_it() {
        let entries = entries(1);
        let mut records = records(&entries);
        records[0].body_lines = u16::MAX;
        let stack = ToastStack::default();
        let card = stack.cards(&records)[0];

        assert_eq!(records[0].body_lines, u16::MAX);
        // Still two lines until it is opened: the control is what the rest is behind.
        assert_eq!(records[0].visible_body_lines(), BODY_LINES);
        let expand = card.expand.expect("a long toast offers the control");

        let aim = (
            expand.x + expand.width * 0.5,
            expand.y + expand.height * 0.5,
        );
        assert_eq!(
            stack.hover(aim.0, aim.1, &records),
            Some((0, CardZone::Expand))
        );
        assert_eq!(
            stack.hit(aim.0, aim.1, &records),
            Some((0, CardIntent::ToggleExpanded))
        );

        let scene = stack.scene(&records, None, 1.0, COLORS);
        assert_eq!(scene.icon_glyphs.len(), 2, "toast draws expand and dismiss");
        assert!(
            scene
                .icon_glyphs
                .iter()
                .all(|glyph| glyph.style.font_stack == crate::shared::ui::FontStack::SYMBOLS)
        );
        let body = scene
            .text
            .iter()
            .find(|text| text.content == records[0].body)
            .and_then(|text| text.constraint)
            .expect("toast body stays constrained");
        assert_eq!(body.maximum_lines, BODY_LINES);
        assert_eq!(body.overflow, crate::shared::ui::TextOverflow::EndEllipsis);
    }

    #[test]
    fn an_opening_toast_hands_its_body_over_confined_to_the_band() {
        // The column carries no clip of its own, so the band is the only thing keeping a body
        // shaped taller than the room it has so far off the card below it — and shaping it at
        // the height it is opening toward is what stops the text rewriting itself on the way.
        let entries = entries(2);
        let mut records = records(&entries);
        records[0].body_lines = EXPANDED_BODY_LINES;
        records[0].expanded = true;
        records[0].opening = 0.5;
        let stack = ToastStack::default();
        let cards = stack.cards(&records);

        let scene = stack.scene(&records, None, 1.0, COLORS);

        assert!(
            !scene
                .text
                .iter()
                .any(|text| text.content == records[0].body)
        );
        assert_eq!(scene.scissored_text.len(), 1);
        let (band, body) = scene.scissored_text[0];
        assert_eq!(body.content, records[0].body);
        assert_eq!(band, cards[0].body_band(1.0));
        assert_eq!(
            body.constraint
                .expect("toast body stays constrained")
                .maximum_lines,
            EXPANDED_BODY_LINES
        );
        // The next card starts below the band, so nothing the clip refuses can land on it.
        assert!(band.y + band.height <= cards[1].layout.bounds.y);

        // The settled card beside it is untouched: only a moving band needs a clip at all.
        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content == records[1].body)
        );
    }

    #[test]
    fn a_toast_whose_body_already_fits_offers_no_control() {
        // The control answers overflow, not length: a card whose body ends inside two lines has
        // nothing behind it to open.
        let entries = entries(1);
        let records = records(&entries);
        let stack = ToastStack::default();

        assert_eq!(records[0].body_lines, BODY_LINES);
        assert!(stack.cards(&records)[0].expand.is_none());
        assert_eq!(
            stack.scene(&records, None, 1.0, COLORS).icon_glyphs.len(),
            1,
            "a short toast draws only dismiss"
        );
    }

    #[test]
    fn cards_stack_downward_without_touching() {
        let entries = entries(3);
        let cards = ToastStack::default().cards(&records(&entries));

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
    fn settled_cards_keep_the_prior_full_share_placement() {
        let entries = entries(3);
        let records = records(&entries);
        assert!(
            records
                .iter()
                .all(|record| record.arrival == 1.0 && record.departure == 0.0)
        );
        let cards = ToastStack::default().cards(&records);
        let mut expected_top = TOP_PADDING;

        for card in cards {
            assert_eq!(card.layout.bounds.x, OUTER_PADDING);
            assert_eq!(card.layout.bounds.y, expected_top);
            expected_top += card.layout.bounds.height + CARD_GAP;
        }
    }

    #[test]
    fn the_stack_never_draws_past_its_visible_bound() {
        let entries = entries(DEFAULT_VISIBLE_CARDS + 4);

        let cards = ToastStack::default().cards(&records(&entries));

        assert_eq!(cards.len(), DEFAULT_VISIBLE_CARDS);
        let last = cards[DEFAULT_VISIBLE_CARDS - 1].layout.bounds;
        assert!(last.y + last.height <= surface_height(DEFAULT_VISIBLE_CARDS) as f32);
    }

    #[test]
    fn the_input_region_covers_the_cards_and_nothing_else() {
        let entries = entries(2);
        let stack = ToastStack::default();
        let records = records(&entries);

        let region = stack.input_region(&records);

        assert_eq!(region.len(), 2);
        assert_eq!(region[0], stack.cards(&records)[0].layout.bounds);
        // The gap between cards and the padding around them stay outside the region, so those
        // clicks reach whatever is underneath.
        let gap_y = region[0].y + region[0].height + CARD_GAP * 0.5;
        assert!(!region.iter().any(|rect| rect.contains(region[0].x, gap_y)));
        assert!(!region.iter().any(|rect| rect.contains(1.0, 1.0)));
        assert!(ToastStack::default().input_region(&[]).is_empty());
    }

    #[test]
    fn a_press_names_the_card_that_owns_it() {
        let mut entries = entries(3);
        entries[1].actions = vec![NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        }];
        let stack = ToastStack::default();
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
        let stack = ToastStack::default();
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
        let surface = cards[0].layout.bounds;
        assert_eq!(
            stack.hover(surface.x + 4.0, surface.y + 4.0, &records),
            Some((0, CardZone::Surface))
        );
        assert_eq!(stack.hit(surface.x + 4.0, surface.y + 4.0, &records), None);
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
    fn card_at_resolves_pause_independently_from_the_visual_zone() {
        let entries = entries(2);
        let stack = ToastStack::default();
        let records = records(&entries);
        let cards = stack.cards(&records);
        let body = cards[0].layout.bounds;

        // The visual path reports an inert surface zone. The independent pause path still names
        // the card itself, without deriving expiry behavior from cursor or action policy.
        assert_eq!(
            stack.hover(body.x + 1.0, body.y + 1.0, &records),
            Some((0, CardZone::Surface))
        );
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
    fn only_the_hovered_card_receives_the_hover_border() {
        let entries = entries(2);
        let records = records(&entries);

        // Each scene call only carries one (index, zone) pair, so card 1 must keep its ordinary
        // border while card 0 gets the hover role.
        let hovered =
            ToastStack::default().scene(&records, Some((0, CardZone::Surface)), 1.0, COLORS);
        let unhovered = ToastStack::default().scene(&records, None, 1.0, COLORS);

        assert_ne!(hovered.shapes, unhovered.shapes);
        assert_eq!(
            hovered.shapes[0].border.map(|border| border.color),
            Some(COLORS.card_hover_border)
        );
        // Card 1's shapes (surface, dismiss) sit right after card 0's in the flat list.
        let card_shape_count = 2;
        assert_eq!(
            hovered.shapes[card_shape_count..],
            unhovered.shapes[card_shape_count..]
        );
    }

    #[test]
    fn only_the_toast_carrying_a_countdown_adds_its_bar_to_the_scene() {
        let entries = entries(2);
        let mut records = records(&entries);
        records[0].expiry_fraction = Some(0.5);

        let scene = ToastStack::default().scene(&records, None, 1.0, COLORS);

        // Card 0 contributes its bar on top of the ordinary two shapes; card 1, with nothing
        // to count, keeps exactly the shapes it always had.
        assert_eq!(scene.shapes.len(), 3 + 2);
        assert_eq!(
            scene
                .shapes
                .iter()
                .filter(|shape| shape.bounds.height == TIMEOUT_BAR_HEIGHT)
                .count(),
            1
        );
    }

    #[test]
    fn every_card_contributes_its_own_primitives() {
        let entries = entries(2);
        let records = records(&entries);

        let scene = ToastStack::default().scene(&records, None, 1.0, COLORS);

        assert_eq!(scene.shapes.len(), 2 * 2);
        let contents: Vec<_> = scene.text.iter().map(|item| item.content).collect();
        assert!(contents.contains(&"summary 1"));
        // The body reaches the toast, which is the whole point of sharing the card.
        assert!(contents.contains(&"body 1"));
        assert!(contents.contains(&"body 2"));
    }
}
