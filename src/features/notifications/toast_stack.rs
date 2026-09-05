//! Pure placement of shared cards on the toast surface, and the input region that surface needs.
//!
//! The toast host differs from the center in exactly three ways: its cards leave on their own
//! deadline, it shows a bounded stack with no scrolling, and its dismiss control ends a
//! presentation rather than deleting a record. Everything a card draws is decided in
//! [`super::card`], not here.

use super::card::{
    BODY_LINE_HEIGHT, BODY_LINES, CARD_GAP, CARD_WIDTH, Card, CardColors, CardIntent, CardRecord,
    CardZone, EXPANDED_BODY_LINES, TYPICAL_CARD_HEIGHT, body_tints,
};
use super::model::{LifecycleToken, NotificationRecord};
use crate::shared::ui::motion::{self, Motion};
use crate::shared::ui::{IconGlyph, Rect, RoundedRect, Text, Tint};
use std::time::Duration;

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
/// What one more card costs: an ordinary card's height and the gap above it.
///
/// [`TYPICAL_CARD_HEIGHT`] rather than the worst case, because this number decides how long the
/// column is and how tall the surface holding it is at once. Counting a block of buttons into
/// every slot spends the screen on room that most notifications never ask for; counting the
/// ordinary card spends it on cards. What that costs is stated on [`ToastStack::cards`], which is
/// where the column runs out.
const CARD_STEP: u32 = TYPICAL_CARD_HEIGHT as u32 + CARD_GAP as u32;
/// How many cards to keep before any output has said how tall it is.
///
/// Only ever used for the moment between the shell starting and the compositor answering, and
/// for the pure tests that have no compositor to ask. Held at what [`visible_cards`] answers for
/// an ordinary 1080p panel, so the first surface a common setup allocates is already the right
/// one and the count never has to move once the output reports its mode.
pub(crate) const DEFAULT_VISIBLE_CARDS: usize = 6;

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
/// its own edge, and a tall monitor has no reason to stop at six when it could show fourteen. The
/// count is measured against [`TYPICAL_CARD_HEIGHT`] — the card an application that sends no
/// buttons gets, which is nearly all of them — rather than against a card carrying a full block
/// of them. Counting the worst case gives every slot room for two rows of buttons that most
/// columns never draw, and on a 1080p panel that is two whole cards spent on nothing.
///
/// The cost is that a column whose cards *do* carry buttons is longer than the surface counted
/// for it. [`ToastStack::cards`] is where that is answered, and it answers by dropping the cards
/// that no longer fit rather than drawing them past the surface's edge.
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

/// How tall the surface must be to hold that many ordinary cards.
///
/// The collapsed column only: the cards themselves, with no room for an opened one. The surface a
/// column is actually allocated is [`expanded_surface_height`], which adds that room permanently;
/// this is the geometry the cards are laid out against inside it.
///
/// Sized from the same [`CARD_STEP`] the count is measured against, which is what keeps the two
/// from disagreeing: a screen that reports six has a surface six ordinary cards fit exactly.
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

/// The lowest a card may be drawn to: the allocated surface, less the margin it keeps off its own
/// bottom edge.
///
/// Measured against the full [`EXPANDED_BODY_LINES`] surface rather than the collapsed one, and
/// that is not a shortcut. A column of two or more is only ever reported for a screen that had
/// room for the whole reservation — [`visible_cards`] subtracts it before counting a single card —
/// so a surface that tall is exactly what those columns are allocated. Below that the count falls
/// to its floor of one, and the floor outranks this bound: the one card is drawn whatever it
/// measures, because a screen too short for it is one the column was never readable on.
///
/// The band the reservation holds is fair game for cards to grow into. It is room the screen
/// already gave up, and whether it is spent on one card opening or on the last card of a column
/// that ran long, it is spent on a notification either way.
const fn column_bottom(visible: usize) -> f32 {
    expanded_surface_height(visible, EXPANDED_BODY_LINES) as f32 - BOTTOM_MARGIN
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
    ///
    /// # Where the column runs out
    ///
    /// The count is measured against an ordinary card, so a column can be handed cards that add
    /// up to more than the surface counted for them: every card carrying a full block of buttons,
    /// or an opened card underneath several of them. The rule is that a card is placed only if it
    /// ends inside [`column_bottom`], and the first card is placed regardless.
    ///
    /// Dropped, not truncated. A card half outside the surface would keep its dismiss control
    /// somewhere the pointer cannot reach and read as a rendering fault rather than as a full
    /// column, and everything downstream of this function — the scene, the hit test, the input
    /// region — takes its cards from here, so a card that is not placed is not drawn, not pressed
    /// and not hovered either. What the user loses is the oldest toast in a column that was
    /// already overfull; it is still in the center, and the ones above it are whole.
    pub(crate) fn cards(self, records: &[CardRecord<'_>]) -> Vec<Card> {
        let bottom = column_bottom(self.visible);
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
            .enumerate()
            .take_while(|(index, card)| {
                *index == 0 || card.layout.bounds.y + card.layout.bounds.height <= bottom
            })
            .map(|(_, card)| card)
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
        // Where the body links' tinted ranges live while the scene borrows them: a run holds them
        // for as long as it is drawn, the card is `Copy` and cannot own them, and this function's
        // locals do not outlive what it returns.
        tint_scratch: &'a mut Vec<Vec<Tint>>,
    ) -> ToastScene<'a> {
        let cards = self.cards(records);
        *tint_scratch = records
            .iter()
            .map(|record| body_tints(record.links, colors.link))
            .collect();
        let tints = &*tint_scratch;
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
                &tints[index],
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
    use crate::features::notifications::card::{
        BODY_LINES, DEFAULT_ACTION, MAX_CARD_HEIGHT, TIMEOUT_BAR_HEIGHT,
    };
    use crate::features::notifications::markup::BodyLink;
    use crate::features::notifications::model::{
        LifecycleGeneration, NotificationAction, NotificationId, Urgency,
    };

    fn token(id: u32) -> LifecycleToken {
        LifecycleToken {
            id: NotificationId::new(id).expect("a nonzero id"),
            generation: LifecycleGeneration::new(0),
        }
    }

    fn departing_record(id: u32) -> NotificationRecord {
        NotificationRecord {
            lifecycle: token(id),
            app_name: format!("app {id}"),
            app_icon: String::new(),
            desktop_entry: String::new(),
            summary: format!("summary {id}"),
            body: String::new(),
            actions: Vec::new(),
            urgency: Urgency::Normal,
            body_links: Vec::new(),
            resident: false,
            received_at: Duration::ZERO,
            received_unix: 0,
            timeout: None,
            deadline: None,
            paused_remaining: None,
            image: None,
            file: None,
        }
    }

    struct Frame {
        visible: Vec<LifecycleToken>,
        records: Vec<NotificationRecord>,
        ages: Vec<String>,
        widths: Vec<f32>,
        lines: Vec<u16>,
    }

    fn frame_of(ids: &[u32]) -> Frame {
        let visible: Vec<_> = ids.iter().map(|id| token(*id)).collect();
        let records: Vec<_> = ids.iter().map(|id| departing_record(*id)).collect();
        let ages: Vec<_> = ids.iter().map(|id| format!("{id}m")).collect();
        let widths: Vec<_> = ids.iter().map(|id| f32::from(*id as u16) * 10.0).collect();
        let lines: Vec<_> = ids.iter().map(|id| *id as u16).collect();
        Frame {
            visible,
            records,
            ages,
            widths,
            lines,
        }
    }

    fn settle(departures: &mut Departures, ids: &[u32], now: Duration) {
        let f = frame_of(ids);
        departures.settle(
            &ColumnFrame {
                visible: &f.visible,
                records: &f.records,
                ages: &f.ages,
                app_name_widths: &f.widths,
                body_lines: &f.lines,
            },
            now,
        );
    }

    /// A card leaving keeps the slot it was in, and the measurements taken for that slot.
    ///
    /// Both are index-parallel to what is *visible*, and a departing card no longer is. Taking
    /// them by its position in the new list would dress it in another card's age and width; a
    /// zeroed slot would close the column from the top whatever left.
    #[test]
    fn a_departing_card_keeps_the_slot_and_the_measurements_it_had() {
        let mut departures = Departures::default();
        settle(&mut departures, &[1, 2, 3], Duration::ZERO);
        assert!(departures.leaving().is_empty(), "nothing has left yet");

        // The middle one goes.
        settle(&mut departures, &[1, 3], Duration::from_millis(1));
        let leaving = departures.leaving();
        assert_eq!(leaving.len(), 1);
        assert_eq!(
            leaving[0].age, "2m",
            "its own age, not the one now at that index"
        );
        assert_eq!(leaving[0].app_name_width, 20.0);
        assert_eq!(leaving[0].body_lines, 2);
        assert_eq!(leaving[0].record.summary, "summary 2");
    }

    /// Several leaving at once come back in column order, so re-inserting them is one pass.
    #[test]
    fn cards_that_left_together_are_ordered_by_where_they_were() {
        let mut departures = Departures::default();
        settle(&mut departures, &[1, 2, 3, 4], Duration::ZERO);
        // The first and the third go on the same turn, in the wrong order for the column.
        settle(&mut departures, &[2, 4], Duration::from_millis(1));

        // Their own summaries, in the order the column will re-insert them.
        let order: Vec<_> = departures
            .leaving()
            .iter()
            .map(|d| d.record.summary.clone())
            .collect();
        assert_eq!(
            order,
            vec!["summary 1".to_owned(), "summary 3".to_owned()],
            "earliest slot first, whatever order the map yielded them in"
        );
    }

    /// A card is dropped once its movement is over, and not before.
    #[test]
    fn a_card_is_kept_until_it_has_finished_leaving_and_then_dropped() {
        let mut departures = Departures::default();
        let start = Duration::from_secs(10);
        settle(&mut departures, &[1], start);
        settle(&mut departures, &[], start);
        assert_eq!(departures.leaving().len(), 1, "still on its way out");
        assert!(departures.remaining(start).is_some());

        settle(&mut departures, &[], start + motion::SHORT / 2);
        assert_eq!(departures.leaving().len(), 1, "halfway is still on screen");

        settle(&mut departures, &[], start + motion::SHORT);
        assert!(
            departures.leaving().is_empty(),
            "past the edge, nothing to draw"
        );
        assert!(departures.remaining(start + motion::SHORT).is_none());
        assert!(departures.is_empty(), "and the column is holding nothing");
    }

    /// What is shown is swept against what is visible, or the mirror grows for the session.
    #[test]
    fn the_column_stops_holding_what_it_is_no_longer_showing() {
        let mut departures = Departures::default();
        settle(&mut departures, &[1, 2], Duration::ZERO);
        assert!(departures.is_showing(&token(1)));

        settle(&mut departures, &[2], Duration::ZERO);
        assert!(
            !departures.is_showing(&token(1)),
            "it left, so it is not shown"
        );
        assert!(departures.is_showing(&token(2)));
    }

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
        // the room one opened card needs is a little over one card's step, so which side of a
        // step it lands on decides whether it takes one slot or two.
        //
        // These counts rose when the step stopped reserving a block of buttons in every slot:
        // 1080p went from four to the six it has room for, and every other screen gained with it.
        for (height, cards) in [(768, 3), (1080, 6), (1440, 8), (1600, 9), (2160, 13)] {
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
        let mut tints = Vec::new();
        let stale_hover = stack.scene(
            &records,
            Some((0, CardZone::Dismiss)),
            1.0,
            COLORS,
            &mut tints,
        );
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
    fn the_surface_holds_a_full_stack_of_ordinary_cards() {
        let entries = entries(DEFAULT_VISIBLE_CARDS);
        let mut records = records(&entries);
        let cards = ToastStack::default().cards(&records);
        let last = cards[DEFAULT_VISIBLE_CARDS - 1].layout.bounds;

        assert_eq!(SURFACE_WIDTH, 404);
        assert_eq!(cards.len(), DEFAULT_VISIBLE_CARDS);
        assert_eq!(cards[0].layout.bounds.y, TOP_PADDING);
        assert_eq!(cards[0].layout.bounds.x, OUTER_PADDING);
        assert_eq!(SURFACE_WIDTH as f32 - (last.x + last.width), OUTER_PADDING);
        // The count and the surface come off one step, so a full column of ordinary cards lands
        // exactly one bottom margin above the collapsed surface. Not slack that happened to be
        // left over — the same arithmetic on both sides, which is what stops the two disagreeing.
        assert_eq!(
            last.y + last.height + BOTTOM_MARGIN,
            surface_height(DEFAULT_VISIBLE_CARDS) as f32
        );

        // A body longer than the cap changes none of it: a collapsed card draws two lines
        // whatever the sender wrote, so the column ends exactly where it did before.
        for record in &mut records {
            record.body_lines = u16::MAX;
        }
        let flooded = ToastStack::default().cards(&records);
        assert_eq!(flooded.len(), DEFAULT_VISIBLE_CARDS);
        let bottom = flooded[DEFAULT_VISIBLE_CARDS - 1].layout.bounds;
        assert_eq!(bottom.y + bottom.height, last.y + last.height);
    }

    /// Three commands too wide to share a row, which is what makes a card wrap onto the second
    /// row [`MAX_CARD_HEIGHT`] reserves and pay for the tallest block a card ever draws.
    const WIDE_ACTION_WIDTHS: &[f32] = &[200.0, 200.0, 200.0];

    fn wide_actions() -> Vec<NotificationAction> {
        ["one", "two", "three"]
            .into_iter()
            .map(|key| NotificationAction {
                key: key.into(),
                label: "A command with a long label".into(),
            })
            .collect()
    }

    #[test]
    fn a_common_panel_shows_six_cards() {
        // The number this whole measurement exists to produce. Counting a block of buttons into
        // every slot only ever answered four on the panel most people are looking at.
        assert_eq!(visible_cards(1080), 6);
        // And the pre-compositor default stands on it, so the first surface an ordinary setup
        // allocates is already the right one.
        assert_eq!(DEFAULT_VISIBLE_CARDS, visible_cards(1080));

        // Six that genuinely fit, reservation intact — not six that overflow the screen.
        assert!(expanded_surface_height(6, EXPANDED_BODY_LINES) <= 1080);
        assert_eq!(expanded_body_budget(1080), EXPANDED_BODY_LINES);

        let entries = entries(6);
        let records = records(&entries);
        let cards = ToastStack::new(6).cards(&records);
        assert_eq!(cards.len(), 6);
        let last = cards[5].layout.bounds;
        assert!(last.y + last.height <= column_bottom(6));

        // Six is the floor the screen earns, not a cap. A bigger panel still gets more.
        assert!(visible_cards(1440) > 6);
        assert!(visible_cards(2160) > visible_cards(1440));
    }

    #[test]
    fn a_column_that_runs_long_drops_its_last_card_instead_of_drawing_it_outside() {
        // The stated trade. Slots are counted against an ordinary card, so six cards that each
        // carry a full block of buttons add up to more than the surface allocated for them.
        let mut entries = entries(6);
        let actions = wide_actions();
        for entry in &mut entries {
            entry.actions = actions.clone();
        }
        let mut records = records(&entries);
        for record in &mut records {
            record.action_widths = WIDE_ACTION_WIDTHS;
        }
        assert_eq!(records[0].height(), MAX_CARD_HEIGHT);

        let stack = ToastStack::new(6);
        let cards = stack.cards(&records);

        // Exactly one card short, and the one that went is gone whole rather than hanging off
        // the bottom edge of the surface.
        assert_eq!(cards.len(), 5);
        let last = cards[4].layout.bounds;
        assert!(
            last.y + last.height <= column_bottom(6),
            "a drawn card ends at {} past a surface that stops at {}",
            last.y + last.height,
            column_bottom(6)
        );

        // Everything downstream takes its cards from one place, so the dropped card is not in
        // the input region and answers neither a press nor a hover.
        assert_eq!(stack.input_region(&records).len(), 5);
        let past = last.y + last.height + CARD_GAP + 1.0;
        assert_eq!(stack.card_at(last.x + 4.0, past, &records), None);
        assert_eq!(stack.hover(last.x + 4.0, past, &records), None);
        assert_eq!(stack.hit(last.x + 4.0, past, &records), None);
        // And the scene draws the five it kept, never the six it was handed.
        let mut tints = Vec::new();
        assert_eq!(
            stack
                .scene(&records, None, 1.0, COLORS, &mut tints)
                .icon_glyphs
                .len(),
            5
        );
    }

    #[test]
    fn the_first_card_is_drawn_however_tall_it_is() {
        // The floor outranks the bound. A card opened to the full budget and carrying a wrapped
        // block of commands is taller than the column a one-card screen was allocated, and it is
        // still the notification the user was sent — dropping it would lose it outright.
        let mut entries = entries(1);
        entries[0].actions = wide_actions();
        let mut records = records(&entries);
        records[0].action_widths = WIDE_ACTION_WIDTHS;
        records[0].body_lines = EXPANDED_BODY_LINES;
        records[0].expanded = true;

        let stack = ToastStack::new(1);
        let cards = stack.cards(&records);

        assert_eq!(cards.len(), 1);
        assert!(
            cards[0].layout.bounds.y + cards[0].layout.bounds.height > column_bottom(1),
            "the card no longer overruns, so this no longer tests the floor"
        );
    }

    #[test]
    fn no_card_is_ever_drawn_past_the_surface_it_was_counted_for() {
        // The whole safety property of counting against an ordinary card: whatever a column is
        // handed, only the first card may exceed the room the screen gave it.
        let actions = wide_actions();
        for height in [240, 600, 720, 768, 800, 1080, 1200, 1440, 1600, 2160, 4320] {
            let visible = visible_cards(height);
            let mut entries = entries(visible);
            for entry in &mut entries {
                entry.actions = actions.clone();
            }
            let mut records = records(&entries);
            for record in &mut records {
                record.action_widths = WIDE_ACTION_WIDTHS;
                record.body_lines = u16::MAX;
            }
            // The worst a column can be asked to hold: every card at its cap, and one of them
            // opened into the band the reservation kept back.
            records[0].body_lines = EXPANDED_BODY_LINES;
            records[0].expanded = true;

            let cards = ToastStack::new(visible).cards(&records);
            assert!(!cards.is_empty(), "the floor held nothing on {height}");
            for card in cards.iter().skip(1) {
                let bottom = card.layout.bounds.y + card.layout.bounds.height;
                assert!(
                    bottom <= column_bottom(visible),
                    "a card ends at {bottom} past the {} a screen of {height} allows",
                    column_bottom(visible)
                );
            }
        }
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
        let mut tints = Vec::new();
        assert_eq!(
            stack.hit(aim.0, aim.1, &records),
            Some((0, CardIntent::ToggleExpanded))
        );

        let scene = stack.scene(&records, None, 1.0, COLORS, &mut tints);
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
        let mut tints = Vec::new();
        let cards = stack.cards(&records);

        let scene = stack.scene(&records, None, 1.0, COLORS, &mut tints);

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
        let mut tints = Vec::new();
        assert_eq!(
            stack
                .scene(&records, None, 1.0, COLORS, &mut tints)
                .icon_glyphs
                .len(),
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
        let mut hovered_tints = Vec::new();
        let mut unhovered_tints = Vec::new();
        let hovered = ToastStack::default().scene(
            &records,
            Some((0, CardZone::Surface)),
            1.0,
            COLORS,
            &mut hovered_tints,
        );
        let unhovered =
            ToastStack::default().scene(&records, None, 1.0, COLORS, &mut unhovered_tints);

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
        let mut tints = Vec::new();
        let mut records = records(&entries);
        records[0].expiry_fraction = Some(0.5);

        let scene = ToastStack::default().scene(&records, None, 1.0, COLORS, &mut tints);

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
        let mut tints = Vec::new();
        let records = records(&entries);

        let scene = ToastStack::default().scene(&records, None, 1.0, COLORS, &mut tints);

        assert_eq!(scene.shapes.len(), 2 * 2);
        let contents: Vec<_> = scene.text.iter().map(|item| item.content).collect();
        assert!(contents.contains(&"summary 1"));
        // The body reaches the toast, which is the whole point of sharing the card.
        assert!(contents.contains(&"body 1"));
        assert!(contents.contains(&"body 2"));
    }
}

/// A card the column is showing, remembered so it can still be drawn once it is not.
///
/// Everything here is frozen at the moment the card left. The state stops being able to answer
/// for a record it no longer holds, and the measurements a frame takes are index-parallel to what
/// is *visible* — which this card no longer is. Carrying its own copies is what lets it slide out
/// looking like the card that was there, rather than one that was never measured.
pub(crate) struct DepartingToast {
    /// The whole record as it was, because everything the card draws is read from it.
    pub(crate) record: NotificationRecord,
    /// Its age at the moment it left. Frozen: a card on its way out reporting a fresher age every
    /// frame would be a notification still happening.
    pub(crate) age: String,
    /// The sender's drawn width when it was last measured.
    pub(crate) app_name_width: f32,
    /// How many lines its body wrapped onto, so it keeps the height it had rather than collapsing
    /// to one line on its way out.
    pub(crate) body_lines: u16,
    pub(crate) motion: Motion,
}

/// What one frame knew about the column, for the cards that are about to stop being in it.
///
/// Passed as one value because these are one fact — the shaping and the ordering the last frame
/// did — and a caller that supplied some and defaulted the rest would freeze a departing card
/// against measurements nobody took.
pub(crate) struct ColumnFrame<'a> {
    pub(crate) visible: &'a [LifecycleToken],
    pub(crate) records: &'a [NotificationRecord],
    pub(crate) ages: &'a [String],
    pub(crate) app_name_widths: &'a [f32],
    pub(crate) body_lines: &'a [u16],
}

/// One card as the column last saw it, kept so it can leave looking like itself.
struct Shown {
    slot: usize,
    record: NotificationRecord,
    age: String,
    app_name_width: f32,
    body_lines: u16,
}

/// What the column is showing, and what is on its way out of it.
///
/// The two belong together and could not be split: a card can only start leaving because it was
/// being shown, and what it takes with it — its record, its age, its measured width, its slot —
/// is exactly what the showing half was holding. Kept apart, one would be a mirror of the state
/// nobody swept and the other a list of cards with nothing to draw.
#[derive(Default)]
pub(crate) struct Departures {
    /// What each visible token looked like on the last frame it was visible.
    ///
    /// Updated every frame rather than captured once, because a card's age and measurements
    /// change while it is on screen and what it must leave with is the last ones it actually had.
    shown: std::collections::HashMap<LifecycleToken, Shown>,
    /// Cards still sliding out, earliest slot first.
    leaving: Vec<DepartingToast>,
}

impl Departures {
    /// Takes one frame's account of the column: remembers what is on screen, starts anything that
    /// has just left, and drops anything that has finished going.
    pub(crate) fn settle(&mut self, frame: &ColumnFrame<'_>, now: Duration) {
        // What is on screen now is what can leave later, so its content is kept while it is there
        // and dropped once it has finished going. The slot is kept with it, because where a card
        // was is the only thing about it the state stops being able to answer.
        for (slot, token) in frame.visible.iter().enumerate() {
            let Some(record) = frame
                .records
                .iter()
                .find(|record| record.lifecycle == *token)
            else {
                continue;
            };
            // Everything is read at this card's own index in the frame it is still part of.
            // Reading it later, at the index it used to hold, would dress it in whatever card
            // has since moved into that slot.
            self.shown.insert(
                *token,
                Shown {
                    slot,
                    record: record.clone(),
                    age: frame.ages.get(slot).cloned().unwrap_or_default(),
                    app_name_width: frame.app_name_widths.get(slot).copied().unwrap_or(0.0),
                    body_lines: frame.body_lines.get(slot).copied().unwrap_or(BODY_LINES),
                },
            );
        }

        // Gathered in column order rather than in whatever order the map yields, so what goes
        // into `leaving` is ordered by construction. Sorting afterwards would give the same
        // answer and be untestable: a map's order is arbitrary, so a test could only catch a
        // missing sort on the runs where the arbitrary order happened to be wrong.
        let mut left: Vec<_> = self
            .shown
            .iter()
            .filter(|(token, _)| !frame.visible.contains(token))
            .map(|(token, shown)| (shown.slot, *token))
            .collect();
        left.sort_unstable_by_key(|(slot, _)| *slot);
        for (_, token) in left {
            let Some(shown) = self.shown.remove(&token) else {
                continue;
            };
            self.leaving.push(DepartingToast {
                record: shown.record,
                age: shown.age,
                app_name_width: shown.app_name_width,
                body_lines: shown.body_lines,
                motion: Motion::starting(now, motion::SHORT),
            });
        }
        // Gone once the movement is: a card past the edge is one nothing is left to draw.
        self.leaving
            .retain(|departing| departing.motion.remaining(now).is_some());
        self.shown.retain(|token, _| frame.visible.contains(token));
    }

    /// The cards still going, earliest slot first.
    pub(crate) fn leaving(&self) -> &[DepartingToast] {
        &self.leaving
    }

    /// How long until every leaving card is gone, or nothing when they all are.
    pub(crate) fn remaining(&self, now: Duration) -> Option<Duration> {
        self.leaving
            .iter()
            .filter_map(|departing| departing.motion.remaining(now))
            .max()
    }

    /// Whether the column is holding anything at all — shown or leaving.
    pub(crate) fn is_empty(&self) -> bool {
        self.shown.is_empty() && self.leaving.is_empty()
    }

    /// Whether a token is one the column is currently showing.
    #[cfg(test)]
    pub(crate) fn is_showing(&self, token: &LifecycleToken) -> bool {
        self.shown.contains_key(token)
    }

    /// Forgets everything, for a column being torn down.
    pub(crate) fn clear(&mut self) {
        self.shown.clear();
        self.leaving.clear();
    }

    /// Starts a card leaving, for a test that wants one mid-flight without a frame to produce it.
    #[cfg(test)]
    pub(crate) fn push_leaving(&mut self, departing: DepartingToast) {
        self.leaving.push(departing);
    }
}
