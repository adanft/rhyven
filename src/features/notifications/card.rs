//! The one notification card, shared by the toast stack and the center.
//!
//! A card is placed by its host and composed here, so there is no second notification interface
//! to style or keep in sync. It varies only by record state — urgency, actionable, resident —
//! never by which surface is drawing it.

use super::markup::BodyLink;
use super::model::{NotificationAction, NotificationId, Urgency};
use crate::shared::ui::role;
use crate::theme::{Metrics, Palette};

/// Every color below names a role; the shades themselves live in [`crate::theme`].
use crate::platform::icon::IconPixels;
use crate::shared::ui::{
    Border, Color, ConstrainedTextGeometry, ControlColors, CornerRadii, FontStack, FontWeight,
    IconGlyph, Pill, Rect, RoundedRect, Text, TextAlignment, TextConstraint, TextOverflow,
    TextStyle, Tint, control, pill,
};

type CardOutput<'text, 'output> = (
    &'output mut Vec<RoundedRect>,
    &'output mut Vec<Text<'text>>,
    &'output mut Vec<IconGlyph<'text>>,
    &'output mut Vec<(Rect, Text<'text>)>,
);

pub(crate) const CARD_WIDTH: f32 = 380.0;
/// The tallest a card can be: a body at its line cap with a full block of buttons under it.
///
/// No card is drawn at this height unless its message earns it. The block is [`ACTION_ROWS`] deep
/// because that is the most a card ever wraps its commands onto. A card whose buttons all fit on
/// one row is exactly one row shorter, and a card with no buttons pays nothing for the cap at all.
///
/// Test-only, and that is the point of it. It is the bound [`CardRecord::height`] must never
/// exceed — the proof that [`ACTION_ROWS`] really does cap what a sender can make a card cost —
/// and nothing in the shell counts room against it any more. The columns count against
/// [`TYPICAL_CARD_HEIGHT`] instead, because reserving two rows of buttons in every slot spends a
/// screen on room almost no notification asks for. Left here as an assertion rather than deleted:
/// a cap nothing checks is a cap that stops holding.
#[cfg(test)]
pub(crate) const MAX_CARD_HEIGHT: f32 = BODY_TOP
    + BODY_LINE_HEIGHT * BODY_LINES as f32
    + ROW_GAP
    + action_block_height(ACTION_ROWS)
    + BOTTOM_INSET;
/// The height a card is drawn at when it carries no buttons: header, summary, a full collapsed
/// body, and the deeper margin text ends on.
///
/// The ordinary card, not the smallest one. A card whose body is a single line is shorter still,
/// but nothing may be counted on to be: a body is whatever the sender wrote, and the cap is the
/// one part of it the card controls. So this is the tallest a card gets without buttons — the
/// height every notification that sends none is drawn at, which is most of them.
///
/// It exists because a column counted against [`MAX_CARD_HEIGHT`] reserves two rows of buttons for
/// every card whether or not any card has one. That is the right measure for a single card's own
/// worst case and the wrong one for how many fit on a screen: the difference is
/// [`action_block_height`] plus a row gap per card, which costs a 1080p column two of its slots to
/// hold room no ordinary notification asks for.
///
/// The trade this buys is real and is named where it bites, in [`super::toast_stack::ToastStack`]:
/// a column of cards that do carry buttons runs longer than the surface counted for it, and the
/// cards past the end are dropped rather than drawn outside it.
pub(crate) const TYPICAL_CARD_HEIGHT: f32 =
    BODY_TOP + BODY_LINE_HEIGHT * BODY_LINES as f32 + TEXT_BOTTOM_INSET;
pub(crate) const CARD_GAP: f32 = 6.0;

const CARD_RADIUS: f32 = 16.0;
const BORDER_WIDTH: f32 = 1.0;
/// The countdown bar: a pill flush under the card's top border. Its radius is half its height,
/// so it stays a capsule at any width like every other pill on the card.
pub(crate) const TIMEOUT_BAR_HEIGHT: f32 = 3.0;
/// How far the countdown bar stays in from either side of the card, so its ends clear the
/// rounded top corners instead of poking out of the curve.
pub(crate) const TIMEOUT_BAR_INSET: f32 = 12.0;
/// The right margin. It matches the top one so the close control sits as far from the card's
/// right edge as it does from its top edge.
const RIGHT_INSET: f32 = TOP_INSET;
/// The top margin. It matches the bottom one so the block of content sits centered between the
/// card's two horizontal edges rather than riding high in it.
const TOP_INSET: f32 = BOTTOM_INSET;
/// The left margin, measured from the card's edge so content clears the border with it.
const LEFT_INSET: f32 = 12.0;
/// The bottom margin under a row of controls: the same as the top, so an action pill sits as
/// far from its edge as the close control does from its own.
const BOTTOM_INSET: f32 = 12.0;
/// The bottom margin under text.
///
/// Deeper than the top by exactly the half-leading the header row puts above its own text. The
/// sender is a 12 px run optically centered in a 24 px row, so the white space the eye reads
/// above it is the margin plus that leading; matching only the margins would leave the card
/// looking top-heavy even though the numbers agreed.
const TEXT_BOTTOM_INSET: f32 = BOTTOM_INSET + (HEADER_HEIGHT - HEADER_SIZE) * 0.5;
/// The icon slot is reserved whether or not an icon resolves, and the icon is centered inside it.
/// A card that shifted its text depending on icon availability would jitter as bitmaps arrive.
const ICON_SLOT: f32 = 36.0;
const ICON_SIZE: f32 = 36.0;
const ROW_GAP: f32 = 12.0;
const TEXT_INSET: f32 = LEFT_INSET + ICON_SLOT + ROW_GAP;

/// The close control, at the one measurement this shell gives a glyph control.
const DISMISS_SIZE: f32 = control::SIZE;
/// Space between the expand and dismiss controls in the shared header row.
const HEADER_CONTROL_GAP: f32 = 6.0;

/// Sender name and age. Small and quiet: it says who and when, and never competes with the
/// summary for attention.
pub(crate) const HEADER_SIZE: f32 = 12.0;
const HEADER_TOP: f32 = TOP_INSET;
/// The header is a row, not a line of text: the sender, the age and the close control share it
/// and share a center. Its height is the tallest thing in it, which is the control.
const HEADER_HEIGHT: f32 = DISMISS_SIZE;
const HEADER_BASELINE: f32 = HEADER_TOP + 16.0;
/// The narrowest the age may be squeezed before the sender's name has to give way instead.
const AGE_WIDTH: f32 = 44.0;
/// Between the sender and the age, drawn only when there is something on both sides of it.
const HEADER_SEPARATOR: &str = "\u{2022}";
/// Room for the separator glyph itself, derived from the size it is set at rather than fixed.
///
/// What has to fit is one character at [`HEADER_SIZE`]. A slot pinned to a number that happened
/// to hold it once is a slot the text engine ellipsizes the moment the glyph is a hair wider —
/// and an ellipsized separator is what put "notify-send …now" in every card header, which reads
/// as a truncated sender name rather than as the bullet it is.
const SEPARATOR_WIDTH: f32 = HEADER_SIZE * 0.5;
const SEPARATOR_GAP: f32 = 5.0;
/// Gap, glyph, gap: what the separator costs the sender's slot.
const SEPARATOR_SPAN: f32 = SEPARATOR_GAP * 2.0 + SEPARATOR_WIDTH;

const SUMMARY_SIZE: f32 = 16.0;
const SUMMARY_TOP: f32 = HEADER_TOP + HEADER_HEIGHT + ROW_GAP;
const SUMMARY_HEIGHT: f32 = 22.0;
const SUMMARY_BASELINE: f32 = SUMMARY_TOP + 17.0;

/// What a card shows of a body, at most. Past this it is ellipsized and stays that way.
///
/// A notification is a summary of something, not the thing itself: whoever needs the rest opens
/// the application that sent it. Two lines is enough to recognise a message without letting one
/// sender take over the screen — and a fixed cap means no card can be taller than the four above
/// it put together.
pub(crate) const BODY_LINES: u16 = 2;
/// How many lines an expanded card shows.
///
/// Bounded rather than unbounded: a body is untrusted text from any application on the machine,
/// and one that expanded to whatever it wanted could push every other card off a screen the user
/// opened to read them. Twelve is six times the collapsed budget, which is enough to hold a
/// message somebody actually wrote and short of a card that fills the panel by itself.
pub(crate) const EXPANDED_BODY_LINES: u16 = 12;
pub(crate) const BODY_SIZE: f32 = 14.0;
/// What one more body line costs a card. Shared with the hosts, because a host that has to find
/// room for an opened card is finding room for exactly this per line it opens.
pub(crate) const BODY_LINE_HEIGHT: f32 = 19.0;
const BODY_TOP: f32 = SUMMARY_TOP + SUMMARY_HEIGHT + ROW_GAP;
/// The first line's baseline, measured from the top of the body band.
const BODY_FIRST_BASELINE: f32 = 15.0;

/// What a card's commands measure: the shell's labelled pill at the height a card's two-row block
/// reserves. Taken from [`pill`] rather than restated, so this surface and the two others that draw
/// one cannot fork the rule that a button is its label plus its padding.
const ACTION_PILL: Pill = Pill::new(pill::DENSE_HEIGHT, pill::PADDING);
const ACTION_HEIGHT: f32 = ACTION_PILL.height;
/// How many rows of buttons a card ever lays out.
///
/// Two. A row is bounded by the column it sits in, so a card with more commands than fit across
/// it has to either wrap or drop them; wrapping once keeps the second and third command visible
/// for the price of one row, which [`MAX_CARD_HEIGHT`] reserves for every card. Past these rows a
/// button is not drawn at all — the same answer a button that overflowed a single row has always
/// received — because an unbounded stack of rows is a card whose height the sender chooses.
const ACTION_ROWS: usize = 2;
/// The padding a button adds around its measured label: half of it on either side of the text.
///
/// Also the narrowest a button is ever drawn, because nothing else is added: a button is its
/// measured label plus this. A short label therefore yields a short pill, and a label that
/// measured nothing yields the padding alone — still a pill that answers a press, never a
/// zero-width nothing.
const ACTION_PADDING: f32 = ACTION_PILL.padding;
/// Between two buttons, which is what the shell keeps between any two pills side by side.
const ACTION_GAP: f32 = pill::GAP;
const ACTION_LABEL_BASELINE: f32 = 16.0;
/// The cross that puts a toast away, and the bin that throws a record out. The cross is the shell's
/// own, shared with every other surface that closes with one.
const DISMISS_LABEL: &str = control::DISMISS_GLYPH;
const DELETE_LABEL: &str = "\u{f48e}";
/// The control that opens and closes a long body. Chevrons, from the same icon font every other
/// glyph in this shell comes from.
const EXPAND_LABEL: &str = "\u{f0140}";
const COLLAPSE_LABEL: &str = "\u{f0143}";
/// The expand control shares the close control's size and header row.
const EXPAND_SIZE: f32 = control::SIZE;
/// The specification's name for the action a click on the notification itself invokes. It is
/// never drawn as a button: the card *is* its button.
pub(crate) const DEFAULT_ACTION: &str = "default";

/// The text on an action button, and the one label on a card smaller than its body.
///
/// A button's label is not prose: it is a word the eye lands on, and it sits in a row that has
/// to hold up to three of them across the text column. The reference sizes it at the same step
/// it uses for the sender's name above.
pub(crate) const LABEL_SIZE: f32 = 12.0;
pub(crate) const UNDERLINE_OFFSET: f32 = 18.0;
pub(crate) const UNDERLINE_HEIGHT: f32 = 1.0;

/// Holds every number above that is a step on one of the theme's ladders to that step.
///
/// Checked at compile time rather than read out of [`Metrics`] at run time. The card's layout is
/// `const` — [`VISIBLE_ACTIONS`] is an array size — so it cannot follow a themeable struct, and
/// binding it to one would promise a responsiveness it has no way to honour. Asserting instead
/// keeps the card on the scale and records which step each number is, without offering anything
/// it cannot deliver: change a step in the theme and this stops compiling rather than letting the
/// card walk quietly off the system.
///
/// Only spacing, rounding and text sizes are here, because only those are steps. A control's
/// size, the icon slot, a line height, a baseline and the card's own width are component
/// dimensions; putting them on a spacing ladder would invent a relationship rather than record
/// one, and the next person to move a step would break geometry that never depended on it.
const _: () = {
    let metrics = Metrics::DEFAULT;
    assert!(CARD_GAP == metrics.space.sm);
    assert!(HEADER_CONTROL_GAP == metrics.space.sm);
    assert!(ACTION_GAP == metrics.space.sm);
    assert!(LEFT_INSET == metrics.space.lg);
    assert!(BOTTOM_INSET == metrics.space.lg);
    assert!(ROW_GAP == metrics.space.lg);
    assert!(TIMEOUT_BAR_INSET == metrics.space.lg);
    assert!(ACTION_PADDING == metrics.space.xl);
    assert!(CARD_RADIUS == metrics.radius.xl);
    assert!(HEADER_SIZE == metrics.typography.caption);
    assert!(LABEL_SIZE == metrics.typography.caption);
    assert!(BODY_SIZE == metrics.typography.body);
    assert!(SUMMARY_SIZE == metrics.typography.title);
};

/// How many action buttons a card can place.
///
/// Derived rather than chosen: this is an array size, so it has to hold every button the packer
/// can place and not one more. The narrowest a button gets is [`ACTION_PADDING`], since an empty
/// label still costs the padding drawn around it, so one row holds
/// `(row + gap) / (narrowest + gap)` of them and a card draws at most [`ACTION_ROWS`] rows. A
/// button that does not fit in those rows is not drawn at all; the alternative is a card whose
/// height the sender chooses by how many commands it attached.
///
/// Derived from the row's own width and not from the body's. The body is wider — nothing shares
/// its band — and counting buttons at that width would size the array for a row that only ever
/// draws to the narrower one.
pub(crate) const VISIBLE_ACTIONS: usize =
    ((action_row_width() + ACTION_GAP) / (ACTION_PADDING + ACTION_GAP)) as usize * ACTION_ROWS;

/// Every colour a notification card draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is chosen at run time now. Shared by
/// the toast stack and the center, so a card cannot look different depending on which host drew
/// it — the same rule the shared card already enforces for its layout.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CardColors {
    pub card_background: Color,
    pub card_border: Color,
    /// The outline of whichever card the pointer is currently inside.
    pub card_hover_border: Color,
    /// What a stretch of the body pointing somewhere else reads in.
    pub link: Color,
    pub header_text: Color,
    /// Behind every pressable thing on a card, and what its mark reads in: the glyph circles that
    /// close and open it, and the buttons the sender attached.
    ///
    /// One role rather than two. A card offers exactly one kind of affordance — a shape that
    /// answers a press — and giving the labelled ones their own tone made the row of commands read
    /// as a different material from the controls above it.
    ///
    /// The shell's, not the card's: the control center's own circles and the modal's close resolve
    /// from this same definition, so a control cannot look like a near miss of itself depending on
    /// which surface drew it.
    pub control: ControlColors,
    pub text_primary: Color,
    pub summary_text: Color,
    pub text_muted: Color,
    /// The age beside the sender: the header's own subtle tone.
    ///
    /// Quieter than any accent on purpose. An age drawn in the accent a normal notification's
    /// name already wears makes the two runs one, and the urgency the name carries disappears in
    /// the case it has to read in most.
    pub age_text: Color,
    /// Urgency accents, worn by the sender's name. A ramp that runs quiet to loud: low is the
    /// header's own subtle tone, so a notification nobody needs to act on carries no more weight
    /// than the age beside it, and every step above it is louder than the one below.
    pub accent_low: Color,
    pub accent_normal: Color,
    pub accent_critical: Color,
    /// What marks the card the keyboard is on. The border rather than a fill: a card being read
    /// with the keyboard should look like the same card, outlined.
    pub focus_ring: Color,
}

impl CardColors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self::resolve_for(palette, false)
    }

    /// Resolved for one host: a popup floats on the deepest tone, a history entry sits on the
    /// center's own surface — the reference draws exactly this split.
    pub(crate) const fn resolve_for(palette: &Palette, history: bool) -> Self {
        Self {
            card_background: if history {
                palette.surface
            } else {
                palette.background
            },
            card_border: palette.border,
            card_hover_border: role::under_pointer(palette),
            link: role::link(palette),
            focus_ring: palette.primary,
            header_text: palette.text_subtle,
            control: ControlColors::resolve(palette),
            text_primary: palette.text,
            summary_text: palette.primary,
            text_muted: palette.text_muted,
            // The sender's name is the one run in the header that carries urgency, so the age
            // beside it stays out of the accent range entirely.
            age_text: palette.text_subtle,
            // Muted text is brighter than the header's own tone, so a low card drawn in it shouted
            // louder than the quiet things around it. The bottom of the ramp has to be the
            // quietest thing on the card, not merely a step down from normal.
            accent_low: palette.text_subtle,
            accent_normal: palette.info,
            accent_critical: palette.danger,
        }
    }
}

/// The body's hyperlinks as ranges of ink, for the run that draws them.
///
/// Built by the host rather than inside `compose`, because the run borrows them for as long as it
/// is drawn and a list made inside would die at the end of the call. The card is `Copy` and cannot
/// own one either, so the host holds it beside the records it is already holding.
pub(crate) fn body_tints(links: &[BodyLink], color: Color) -> Vec<Tint> {
    links
        .iter()
        .map(|link| Tint {
            start: link.range.start,
            end: link.range.end,
            color,
        })
        .collect()
}

/// Everything a card draws, borrowed from whichever record its host holds. The center reads it
/// from history and the toast from the active records; the card cannot tell them apart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CardRecord<'a> {
    pub id: NotificationId,
    /// The sending application, shown in the header. Empty when the sender gave no name.
    pub app_name: &'a str,
    /// How long ago the notification arrived, already formatted by the host.
    pub age: &'a str,
    /// How wide `app_name` draws at the header size, measured by the host.
    ///
    /// The card cannot shape text, and the age has to sit immediately after the sender rather
    /// than at a fixed column, so the one number the layout is missing comes in with the record.
    /// Zero is a safe answer: the age simply starts where the name would have.
    pub app_name_width: f32,
    /// Identifies the sending application's icon. Either half may be empty.
    pub icon_name: &'a str,
    pub desktop_entry: &'a str,
    /// A picture the sender attached, which outranks the application's icon when there is one.
    ///
    /// Borrowed rather than owned: a card is built for every visible record on every frame, and
    /// copying an avatar per frame would be copying it sixty times a second.
    pub image: Option<&'a IconPixels>,
    pub summary: &'a str,
    pub body: &'a str,
    pub actions: &'a [NotificationAction],
    /// Each action label's drawn width, index-parallel to [`Self::actions`], measured by the host
    /// at the size the buttons draw their labels.
    ///
    /// Measured by the host for the same reason [`Self::app_name_width`] is: shaping needs a
    /// renderer, and a card is geometry. A short or absent slice is not a failure — a button that
    /// was not measured contributes no width of its own and is drawn as its padding alone, which
    /// is a small pill that still answers a press rather than a missing one. Inventing a width
    /// for text nobody has measured is the one thing the card must not do: the button would be
    /// sized for a label it never saw.
    pub action_widths: &'a [f32],
    pub links: &'a [BodyLink],
    pub urgency: Urgency,
    /// Whether an action can still be invoked. A closed, expired, or restored record cannot
    /// invoke one without emitting `ActionInvoked` after `NotificationClosed`, so its buttons
    /// are not drawn at all rather than drawn dead.
    pub actionable: bool,
    /// How many lines the body wraps onto at [`body_width`], measured by the host at the expanded
    /// budget. Zero for a body that draws nothing.
    ///
    /// Measured uncollapsed even when the card is collapsed: what separates a body with more to
    /// read from one that simply ends is the difference between this and [`BODY_LINES`], and a
    /// count already capped at two cannot express it.
    pub body_lines: u16,
    /// Whether this host offers expansion for long bodies.
    ///
    /// Both hosts do, and each bounds it its own way: the center scrolls, so an open card only
    /// has to fit the panel, while the toast column keeps one card open at a time and grows its
    /// surface by exactly that card. Kept separate from [`Self::body_lines`] so hosts preserve
    /// measured content geometry while choosing which presentation capabilities they offer.
    pub allows_expansion: bool,
    /// How much of this card's countdown is left, from one at arrival to zero at expiry, or
    /// nothing for a card with no bar to draw.
    ///
    /// The host owns it, not the card: only the host has a clock, and only the toast counts —
    /// the center always passes nothing, because a record being read in the panel is not on its
    /// way anywhere. Pure decoration: it moves no layout and answers no press, so a card with a
    /// bar is pressed exactly like a card without one.
    pub expiry_fraction: Option<f32>,
    /// Whether this is the card the keyboard is on.
    ///
    /// The host owns it, not the card: the center remembers which record has the keyboard across
    /// repaints, and a toast takes no focus at all.
    pub focused: bool,
    /// Whether pressing this card's dismiss control deletes the record rather than ending the
    /// presentation of it.
    ///
    /// The two are different acts, and the mark says which: a cross puts a toast away and leaves
    /// the record in the center to come back to, a bin throws it out. Drawn the same, the center
    /// would be offering to close something that is not open.
    pub deletes: bool,
    /// How far this card has left, from fully present at zero to gone at one.
    ///
    /// A card on its way out is still drawn and is no longer a control: it answers no press,
    /// because a card the user is watching leave is not one they are choosing. The host owns it
    /// for the same reason it owns the arrival — a record that has left the presentation is one
    /// only the host still has anything to say about.
    pub departure: f32,
    /// How far this card has arrived, from nothing at zero to fully in place at one.
    ///
    /// The host owns it, not the card: only the host knows when this record became visible, and
    /// only the host has a clock. Everything that is already here reads one — a card that
    /// animated on every repaint would be arriving over and over.
    pub arrival: f32,
    /// How far this card has opened, from fully collapsed at zero to fully expanded at one.
    ///
    /// The host owns it, not the card: only the host knows when the control was pressed and only
    /// the host has a clock. A card nobody is opening reads whichever end `expanded` names, so
    /// every other frame draws exactly what it always did.
    pub opening: f32,
    /// Whether the user asked to see the whole body.
    ///
    /// The host owns this, not the card: each remembers which of its own cards are open across
    /// repaints. The center may hold any number of them; the toast column holds at most one, and
    /// a card on its way out holds none — a card the user is watching leave is not one they are
    /// still reading.
    pub expanded: bool,
}

impl<'a> CardRecord<'a> {
    /// Attached pictures already have pixels. Otherwise even a sender name alone
    /// can identify an installed application's icon.
    pub(crate) fn needs_icon_lookup(&self) -> bool {
        self.image.is_none()
            && !(self.icon_name.is_empty()
                && self.desktop_entry.is_empty()
                && self.app_name.trim().is_empty())
    }

    /// The actions that get a button. `default` is excluded because pressing the card is how it
    /// is invoked; drawing it too would offer the same thing twice, often with an empty label.
    pub(crate) fn button_actions(&self) -> Vec<usize> {
        self.actions
            .iter()
            .enumerate()
            .filter(|(_, action)| action.key != DEFAULT_ACTION)
            .map(|(index, _)| index)
            .collect()
    }

    /// The width one action button draws at.
    ///
    /// Its own label plus the padding, capped at the row. Nothing raises it: a button is sized by
    /// what is written on it, so a one-word command is a small pill rather than a wide one with
    /// a word floating in the middle.
    ///
    /// The row is what bounds it, and only the row: a label is text the sender chose, of a length
    /// nobody promised, and one long enough would otherwise reach past the column every other
    /// band respects. Past the cap it ellipsizes inside its own padding instead.
    fn action_button_width(&self, index: usize, row_width: f32) -> f32 {
        let measured = self.action_widths.get(index).copied().unwrap_or(0.0);
        ACTION_PILL.around(measured).min(row_width.max(0.0))
    }

    /// Packs this record's buttons and reports how many rows they took, from none to
    /// [`ACTION_ROWS`].
    ///
    /// Left to right at each button's own width, starting a new row whenever the next one does
    /// not fit in the room left on the current one. `place` receives every button that is drawn:
    /// its index into the record's own action list, its row, its offset from the row's left edge
    /// and its width. Buttons past the last row are never handed over.
    ///
    /// The one place the wrap lives. The height a record reports and the geometry a card lays out
    /// both come from here, so they cannot disagree about how many rows there are.
    fn pack_actions(&self, row_width: f32, mut place: impl FnMut(usize, usize, f32, f32)) -> usize {
        if !self.actionable {
            return 0;
        }
        let mut rows = 0;
        let mut left = 0.0;
        // Capped at the slot count as well as at the rows, because [`Card`] places these into a
        // fixed array. Two rows of the narrowest button is exactly that count, so the cap keeps
        // the packer and the array agreeing however the arithmetic behind either one moves.
        for index in self.button_actions().into_iter().take(VISIBLE_ACTIONS) {
            let width = self.action_button_width(index, row_width);
            if rows == 0 {
                // The first button opens the first row whatever it measures: a row too narrow to
                // hold even one is a row nothing could ever be drawn on.
                rows = 1;
            } else if left + width > row_width {
                if rows == ACTION_ROWS {
                    break;
                }
                rows += 1;
                left = 0.0;
            }
            place(index, rows - 1, left, width);
            left += width + ACTION_GAP;
        }
        rows
    }

    /// How many rows of buttons this card draws at `card_width`, from none to [`ACTION_ROWS`].
    fn action_rows_for(&self, card_width: f32) -> usize {
        self.pack_actions(action_row_width_for(card_width), |_, _, _, _| {})
    }

    /// How many rows of buttons this card draws, from none to [`ACTION_ROWS`].
    #[cfg(test)]
    fn action_rows(&self) -> usize {
        self.action_rows_for(CARD_WIDTH)
    }

    fn has_default_action(&self) -> bool {
        self.actions
            .iter()
            .any(|action| action.key == DEFAULT_ACTION)
    }

    /// How tall the body band is, in lines.
    ///
    /// Fractional while a card is opening, because that is what a card growing means: the band
    /// is the only part whose size changes, and everything below it in the list moves with it.
    pub(crate) fn body_band_lines(&self) -> f32 {
        let collapsed = f32::from(self.body_lines.min(BODY_LINES));
        let expanded = f32::from(self.body_lines.min(EXPANDED_BODY_LINES));
        let opening = if self.expanded {
            self.opening
        } else {
            1.0 - self.opening
        };
        collapsed + (expanded - collapsed) * opening.clamp(0.0, 1.0)
    }

    /// How many body lines fit in the band as it stands.
    ///
    /// What fits rather than what the card is entitled to. Nothing may be painted past the band,
    /// because a line drawn into room that has not arrived yet would land on the card below it.
    pub(crate) fn visible_body_lines(&self) -> u16 {
        let fits = self.body_band_lines().floor().max(0.0);
        // Saturating rather than casting: the count is bounded by `body_lines` above, and a cast
        // is the wrong tool for a bound this already has.
        self.body_lines.min(fits.min(f32::from(u16::MAX)) as u16)
    }

    /// The line count the band is moving toward, which is the same one in both directions: a card
    /// closing is a card whose expanded body is being taken away, not a shorter body being drawn.
    fn target_body_lines(&self) -> u16 {
        self.body_lines.min(EXPANDED_BODY_LINES)
    }

    /// Whether the band is between its collapsed and expanded heights.
    ///
    /// Either end is a card at rest, and a body short enough that both heights agree has nothing
    /// to move: the fold it would open onto is empty.
    pub(crate) fn body_band_moving(&self) -> bool {
        let collapsed = f32::from(self.body_lines.min(BODY_LINES));
        let expanded = f32::from(self.target_body_lines());
        let band = self.body_band_lines();
        band > collapsed && band < expanded
    }

    /// How many lines the body is shaped at.
    ///
    /// The line count is what an ellipsizing run wraps and truncates against, so changing it
    /// re-shapes the text: the last visible line loses its ellipsis and gains its real tail the
    /// moment one more line is allowed. A body re-shaped per frame therefore rewrites itself as
    /// the card opens, which is why a moving band shapes once at the height it is moving toward
    /// and is revealed through [`Card::body_band`] instead. At rest the visible count stands, so
    /// a collapsed card keeps the ellipsis that says there is more to read.
    ///
    /// That ellipsis is what keeps this from being free: the count still swaps at each endpoint —
    /// to the target on the first frame of a movement, back to the visible count on the last — so
    /// an open costs one rewrite and a close one more. Two per movement is the trade for a card
    /// that ellipsizes honestly while it sits still, against one per frame if the count simply
    /// followed the band.
    pub(crate) fn shaped_body_lines(&self) -> u16 {
        if self.body_band_moving() {
            self.target_body_lines()
        } else {
            self.visible_body_lines()
        }
    }

    /// Whether this host offers expansion and there is more body than the collapsed card shows.
    ///
    /// What the control's presence answers. A card whose body ends inside two lines gets no
    /// control at all, rather than one that expands nothing.
    pub(crate) fn can_expand(&self) -> bool {
        self.allows_expansion && self.body_lines > BODY_LINES
    }

    /// The height this card needs at `card_width`.
    pub(crate) fn height_for(&self, card_width: f32) -> f32 {
        let body = self.body_band_lines() * BODY_LINE_HEIGHT;
        // The bottom margin answers to whatever the last band is: a control matches the control
        // at the top, text matches the text at the top. The block is as deep as the buttons
        // actually wrapped onto, so only a card that genuinely wraps pays for a second row.
        let rows = self.action_rows_for(card_width);
        let (actions, bottom) = if rows > 0 {
            (ROW_GAP + action_block_height(rows), BOTTOM_INSET)
        } else {
            (0.0, TEXT_BOTTOM_INSET)
        };
        BODY_TOP + body + actions + bottom
    }

    /// The height this card needs at `CARD_WIDTH`.
    #[cfg(test)]
    pub(crate) fn height(&self) -> f32 {
        self.height_for(CARD_WIDTH)
    }
}

/// One action button. `index` addresses the record's own action list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CardAction {
    pub index: usize,
    pub bounds: Rect,
}

/// What a press on a card means, before the host decides which record it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CardIntent {
    Dismiss,
    /// Show the rest of this body, or stop showing it. The host owns which cards are open.
    ToggleExpanded,
    InvokeAction {
        key: String,
    },
    /// Resolving a body press to a link needs font metrics, which no pure layout owns.
    PressBody {
        x: f32,
        /// Relative to the first body baseline, matching Pango's multiline line geometry.
        y: f32,
        maximum_lines: u16,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyActivation<'a> {
    Link(&'a str),
    DefaultAction,
    Inert,
}

/// Resolves actual visible link geometry before the card's default action.
pub(crate) fn resolve_body_activation<'a>(
    links: &'a [BodyLink],
    geometry: &ConstrainedTextGeometry,
    x: f32,
    y: f32,
    has_default_action: bool,
) -> BodyActivation<'a> {
    if let Some(byte) = geometry.pointer_byte_from_baseline(x, y)
        && let Some(link) = links.iter().find(|link| link.range.contains(&byte))
    {
        return BodyActivation::Link(&link.target);
    }
    if has_default_action {
        BodyActivation::DefaultAction
    } else {
        BodyActivation::Inert
    }
}

/// Which zone of a card the pointer sits over, for hover feedback.
///
/// Distinct from [`CardIntent`]: hover only needs to know which zone, never an action's key or
/// whether a link actually resolves under the body. `Copy` and cheap to compare on every motion
/// event, unlike `CardIntent` which clones a key on press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardZone {
    Dismiss,
    /// Addresses the record's own action list, the same index [`CardAction::index`] carries.
    Action(usize),
    Body,
    /// The control that opens or closes a long body.
    Expand,
    WholeCard,
    /// Pointer-only feedback for inert content inside the visible card bounds.
    Surface,
}

impl CardZone {
    /// Whether this zone is an explicit control or a link-capable body region.
    pub(crate) const fn uses_pointer_cursor(self) -> bool {
        matches!(
            self,
            Self::Dismiss | Self::Action(_) | Self::Body | Self::Expand
        )
    }
}

/// Where everything on a card sits.
///
/// **Nothing here is painted.** The card draws one surface, one strip and its controls; these
/// boxes exist so that two elements which have to line up are measured from one rectangle
/// instead of from two chains of constants that happen to agree today. Every alignment defect
/// this card has had was the same shape: a close control and a sender name with no row between
/// them, a summary and a header with no column between them.
///
/// It is `Copy` and allocates nothing, so expressing the structure costs a frame less than the
/// arithmetic it replaces, not more.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CardLayout {
    /// The card itself, and the only box with a fill.
    pub bounds: Rect,
    /// Reserved for the sender's icon whether one resolves or not, so text never shifts as
    /// bitmaps arrive or fail.
    ///
    /// The summary row's own band, not the card's height: a slot measured against the whole card
    /// moves every time the body under it grows, so the icon would sit beside the summary on a
    /// collapsed card and halfway down the paragraph on an open one. The icon centers inside it
    /// and is therefore body-length independent.
    pub icon_column: Rect,
    /// What is left of the card's inner width once the close control takes its share. The rows
    /// that share their band with a control are laid out to it; the summary and the body are not,
    /// because nothing sits beside them.
    pub text_column: Rect,
    /// What the close control takes out of the text column, separated from it by one gap.
    pub close_column: Rect,
    /// The sender, the age and the close control share this row, and therefore its center.
    pub header_row: Rect,
    pub summary_row: Rect,
    /// As tall as the lines currently shown, which is what makes the card grow with its message.
    pub body_row: Rect,
    /// Absent when the record offers no actions. The one band that reaches past the close
    /// column, because it is the only one with nothing above it to clear.
    ///
    /// As tall as the rows the buttons actually wrapped onto, gaps between them included, so the
    /// band is the room the buttons occupy rather than the room the cap allows for.
    pub action_row: Option<Rect>,
}

impl CardLayout {
    pub(crate) fn new_with_width(x: f32, y: f32, card_width: f32, record: &CardRecord<'_>) -> Self {
        let height = record.height_for(card_width);
        let bounds = Rect::new(x, y, card_width, height);
        let icon_column = Rect::new(x + LEFT_INSET, y + SUMMARY_TOP, ICON_SLOT, SUMMARY_HEIGHT);
        let close_column = Rect::new(
            x + card_width - RIGHT_INSET - DISMISS_SIZE,
            y,
            DISMISS_SIZE,
            height,
        );
        let text_left = icon_column.x + icon_column.width + ROW_GAP;
        let text_column = Rect::new(
            text_left,
            y,
            (close_column.x - ROW_GAP - text_left).max(0.0),
            height,
        );
        let body_w = body_width_for(card_width);
        let row = |top: f32, width: f32, height: f32| Rect::new(text_left, y + top, width, height);
        // The body band is as wide as the body draws, so the region that answers a press on a
        // hyperlink is the region the link was shaped into.
        let body_row = row(
            BODY_TOP,
            body_w,
            record.body_band_lines() * BODY_LINE_HEIGHT,
        );
        Self {
            bounds,
            icon_column,
            text_column,
            close_column,
            header_row: row(HEADER_TOP, text_column.width, HEADER_HEIGHT),
            summary_row: row(SUMMARY_TOP, body_w, SUMMARY_HEIGHT),
            body_row,
            action_row: {
                let rows = record.action_rows_for(card_width);
                (rows > 0).then(|| {
                    Rect::new(
                        text_left,
                        body_row.y + body_row.height + ROW_GAP,
                        text_column.width,
                        action_block_height(rows),
                    )
                })
            },
        }
    }

    /// A square centered inside a box, for a control that is smaller than the slot holding it.
    fn centered(slot: Rect, size: f32) -> Rect {
        Rect::new(
            slot.x + (slot.width - size) * 0.5,
            slot.y + (slot.height - size) * 0.5,
            size,
            size,
        )
    }
}

/// One placed card. Hosts choose the origin; everything inside it is decided here.
///
/// `Copy`, and free of heap allocation: a card is built for every visible record on every frame,
/// so the action list is a fixed slot count rather than a vector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Card {
    pub layout: CardLayout,
    /// The one box that is filled.
    pub surface: RoundedRect,
    /// The host fills it with a bitmap or a glyph fallback.
    pub icon: Rect,
    pub dismiss: Rect,
    /// Absent when the body already fits, which is what makes the control's presence mean
    /// something rather than being a chevron that expands nothing.
    pub expand: Option<Rect>,
    actions: [CardAction; VISIBLE_ACTIONS],
    action_count: usize,
}

impl Card {
    /// Builds a card's geometry. Deliberately takes no palette: hit testing, scrolling, and
    /// capacity all build cards to ask where things are, and none of them should have to name a
    /// colour to get an answer. The fills below are placeholders that [`Self::compose`] replaces
    /// with the frame's own palette — the shapes exist here to carry bounds and radii.
    pub(crate) fn new(x: f32, y: f32, record: &CardRecord<'_>) -> Self {
        Self::new_with_width(x, y, CARD_WIDTH, record)
    }

    pub(crate) fn new_with_width(x: f32, y: f32, card_width: f32, record: &CardRecord<'_>) -> Self {
        let layout = CardLayout::new_with_width(x, y, card_width, record);
        let colors = CardColors::resolve(&crate::theme::Theme::DEFAULT.palette);
        let mut surface = RoundedRect::new(
            layout.bounds,
            CornerRadii::all(CARD_RADIUS),
            colors.card_background,
        );
        surface.border = Some(Border {
            width: BORDER_WIDTH,
            color: colors.card_border,
        });

        let empty = CardAction {
            index: 0,
            bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
        };
        let mut actions = [empty; VISIBLE_ACTIONS];
        let mut action_count = 0;
        if let Some(action_row) = layout.action_row {
            // Packed left to right at each button's own width rather than placed on a fixed
            // grid: a row of short labels that ends early reads as a row, and one wide enough
            // to hold the longest label would leave every other button mostly empty. What no
            // longer fits starts the next row, and what does not fit in the rows the card
            // reserved is not placed at all.
            record.pack_actions(action_row.width, |index, row, left, width| {
                actions[action_count] = CardAction {
                    index,
                    bounds: Rect::new(
                        action_row.x + left,
                        action_row.y + row as f32 * (ACTION_HEIGHT + ACTION_GAP),
                        width,
                        ACTION_HEIGHT,
                    ),
                };
                action_count += 1;
            });
        }

        Self {
            surface,
            icon: CardLayout::centered(layout.icon_column, ICON_SIZE),
            // The close control is where its column crosses the header row, so it can only ever
            // share that row's center.
            dismiss: CardLayout::centered(
                Rect::new(
                    layout.close_column.x,
                    layout.header_row.y,
                    layout.close_column.width,
                    layout.header_row.height,
                ),
                DISMISS_SIZE,
            ),
            // The expand control overlays the same header row immediately left of dismiss. It
            // does not consume text-column width or move as the body it opened grows.
            expand: record.can_expand().then(|| {
                Rect::new(
                    layout.close_column.x - HEADER_CONTROL_GAP - EXPAND_SIZE,
                    layout.header_row.y,
                    EXPAND_SIZE,
                    EXPAND_SIZE,
                )
            }),
            actions,
            action_count,
            layout,
        }
    }

    /// The action buttons this card placed.
    pub(crate) fn actions(&self) -> &[CardAction] {
        &self.actions[..self.action_count]
    }

    /// Coordinates inside the body run, with Y measured from its first rendered baseline.
    pub(crate) fn body_position(&self, x: f32, y: f32) -> (f32, f32) {
        (
            x - self.layout.body_row.x,
            y - (self.layout.body_row.y + BODY_FIRST_BASELINE),
        )
    }

    /// The zone under a point, including pointer-only card surface feedback.
    ///
    /// Shared by [`Self::hit`] and hover resolution. Explicit controls resolve here; the runtime
    /// refines a link-capable body against shaped geometry before falling through to default.
    pub(crate) fn locate(&self, x: f32, y: f32, record: &CardRecord<'_>) -> Option<CardZone> {
        if self.dismiss.contains(x, y) {
            return Some(CardZone::Dismiss);
        }
        if self.expand.is_some_and(|expand| expand.contains(x, y)) {
            return Some(CardZone::Expand);
        }
        for action in self.actions() {
            if action.bounds.contains(x, y) {
                return Some(CardZone::Action(action.index));
            }
        }
        if self.layout.body_row.contains(x, y) && !record.links.is_empty() {
            return Some(CardZone::Body);
        }
        if self.layout.bounds.contains(x, y) && record.actionable && record.has_default_action() {
            return Some(CardZone::WholeCard);
        }
        self.layout
            .bounds
            .contains(x, y)
            .then_some(CardZone::Surface)
    }

    /// Resolves a press inside this card. Anywhere without a control is inert.
    pub(crate) fn hit(&self, x: f32, y: f32, record: &CardRecord<'_>) -> Option<CardIntent> {
        match self.locate(x, y, record)? {
            CardZone::Dismiss => Some(CardIntent::Dismiss),
            CardZone::Expand => Some(CardIntent::ToggleExpanded),
            CardZone::Action(index) => Some(CardIntent::InvokeAction {
                key: record.actions[index].key.clone(),
            }),
            CardZone::Body => {
                let (x, y) = self.body_position(x, y);
                Some(CardIntent::PressBody {
                    x,
                    y,
                    maximum_lines: record.shaped_body_lines(),
                })
            }
            CardZone::WholeCard => Some(CardIntent::InvokeAction {
                key: DEFAULT_ACTION.to_owned(),
            }),
            CardZone::Surface => None,
        }
    }

    /// The band the body is revealed through, in physical pixels.
    ///
    /// A card carries no clip of its own, so this is the one the host must apply: everything the
    /// body shaped past the room that has arrived belongs outside it.
    pub(crate) fn body_band(&self, factor: f32) -> Rect {
        let band = self.layout.body_row;
        Rect::new(
            band.x * factor,
            band.y * factor,
            band.width * factor,
            band.height * factor,
        )
    }

    /// Appends this card's primitives, already scaled to physical pixels.
    ///
    /// `hover` names at most one zone, [`Self::locate`]'s own result at the current pointer
    /// position — never a separate guess. The card's focus ring outranks its hover outline.
    /// A button zone still swaps its own fill; it is never layered as a second
    /// shape on top of the existing one, which would double-composite alpha against premultiplied
    /// output.
    ///
    /// The fourth output holds runs that may not paint outside a rectangle, and only a moving body
    /// band ever writes one: the band is what reveals a body shaped taller than the room it has so
    /// far. A host that drops those runs draws a card with no body while it opens, and one that
    /// draws them unclipped paints the unopened lines across the card below.
    pub(crate) fn compose<'a>(
        &self,
        record: &CardRecord<'a>,
        hover: Option<CardZone>,
        factor: f32,
        colors: CardColors,
        tints: &'a [Tint],
        output: CardOutput<'a, '_>,
    ) {
        let (shapes, text, icon_glyphs, scissored_text) = output;
        // The stored shapes carry geometry; the frame's palette supplies the ink.
        let mut surface = self.surface;
        surface.fill = colors.card_background;
        if let Some(border) = surface.border.as_mut() {
            border.color = if record.focused {
                colors.focus_ring
            } else if hover.is_some() {
                colors.card_hover_border
            } else {
                colors.card_border
            };
        }
        shapes.push(surface.scaled(factor));
        // The countdown bar joins the drawn scene and nothing else — not the layout, not the
        // input region, not the hit test. At zero nothing is pushed rather than a zero-width
        // capsule, which would still put a softness-wide dot where the bar used to be.
        //
        // It wears the urgency the sender's name wears, not the hover accent: a resting card
        // drawn in the hover role already looks pointed at, and hovering it then adds more of a
        // colour it was already showing. The accent leaves the hover role meaning one thing.
        if let Some(fraction) = record.expiry_fraction {
            let bar = timeout_bar_bounds(self.layout.bounds, fraction);
            if bar.width > 0.0 {
                shapes.push(
                    RoundedRect::new(
                        bar,
                        CornerRadii::all(TIMEOUT_BAR_HEIGHT * 0.5),
                        accent_color(record.urgency, colors),
                    )
                    .scaled(factor),
                );
            }
        }
        shapes.push(
            control::circle(
                self.dismiss,
                colors.control.fill(hover == Some(CardZone::Dismiss)),
            )
            .scaled(factor),
        );
        // Header: sender, a separator, then the age — set adjacently, the way the reference
        // design does it. The sender's name wears the urgency accent, so who is speaking and how
        // loudly are the same read. Its drawn width arrives with the record because a card cannot
        // shape text itself, and it is clamped so a long name can never push the age off the
        // card; past the clamp the name ellipsizes instead.
        let card_width = self.layout.bounds.width;
        let header_width = header_width_for(card_width, record.can_expand());
        let body_w = body_width_for(card_width);
        let name_slot = record
            .app_name_width
            .clamp(0.0, (header_width - SEPARATOR_SPAN - AGE_WIDTH).max(0.0));
        text.push(label(
            record.app_name,
            (
                self.layout.bounds.x + TEXT_INSET,
                self.layout.bounds.y + HEADER_BASELINE,
            ),
            HEADER_SIZE,
            accent_color(record.urgency, colors),
            name_slot,
            TextAlignment::Start,
            factor,
        ));
        // A separator with nothing on one side of it is punctuation floating on its own.
        let separated = !record.app_name.is_empty() && !record.age.is_empty();
        let age_x = if separated {
            self.layout.bounds.x + TEXT_INSET + name_slot + SEPARATOR_SPAN
        } else {
            self.layout.bounds.x + TEXT_INSET + name_slot
        };
        if separated {
            text.push(label(
                HEADER_SEPARATOR,
                (
                    self.layout.bounds.x + TEXT_INSET + name_slot + SEPARATOR_GAP,
                    self.layout.bounds.y + HEADER_BASELINE,
                ),
                HEADER_SIZE,
                colors.header_text,
                SEPARATOR_WIDTH,
                TextAlignment::Start,
                factor,
            ));
        }
        text.push(label(
            record.age,
            (age_x, self.layout.bounds.y + HEADER_BASELINE),
            HEADER_SIZE,
            colors.age_text,
            (self.layout.bounds.x + TEXT_INSET + header_width - age_x).max(0.0),
            TextAlignment::Start,
            factor,
        ));
        text.push(weighted_label(
            record.summary,
            (
                self.layout.bounds.x + TEXT_INSET,
                self.layout.bounds.y + SUMMARY_BASELINE,
            ),
            SUMMARY_SIZE,
            colors.summary_text,
            body_w,
            TextAlignment::Start,
            factor,
            FontWeight::Semibold,
        ));
        // The body is the one run whose room changes while the card is on screen. A moving band
        // shapes it once at the height it is moving toward and hands it to the host clipped, so
        // the extra lines are revealed rather than re-shaped into existence line by line; a
        // resting one is already exactly as tall as it shaped, and needs no clip to stay inside.
        let mut body = lines_label(
            record.body,
            (
                self.layout.bounds.x + TEXT_INSET,
                self.layout.bounds.y + BODY_TOP + BODY_FIRST_BASELINE,
            ),
            BODY_SIZE,
            colors.text_primary,
            body_w,
            TextAlignment::Start,
            factor,
            record.shaped_body_lines(),
        );
        // The stretches that point somewhere else, in the theme's own informational tone. The
        // ranges are into this exact body: the same bytes the pointer resolves a press against,
        // so what reads as a link and what answers as one cannot disagree.
        body.tints = tints;
        if record.body_band_moving() {
            scissored_text.push((self.body_band(factor), body));
        } else {
            text.push(body);
        }
        icon_glyphs.push(control_glyph(
            if record.deletes {
                DELETE_LABEL
            } else {
                DISMISS_LABEL
            },
            self.dismiss,
            colors.control.mark(hover == Some(CardZone::Dismiss)),
            factor,
        ));
        if let Some(expand) = self.expand {
            shapes.push(
                control::circle(expand, colors.control.fill(hover == Some(CardZone::Expand)))
                    .scaled(factor),
            );
            icon_glyphs.push(control_glyph(
                if record.expanded {
                    COLLAPSE_LABEL
                } else {
                    EXPAND_LABEL
                },
                expand,
                colors.control.mark(hover == Some(CardZone::Expand)),
                factor,
            ));
        }
        for action in self.actions() {
            shapes.push(
                // The shell's labelled pill: the radius is half the height, so it stays a capsule
                // whatever the button measures.
                pill::capsule(
                    action.bounds,
                    colors
                        .control
                        .fill(hover == Some(CardZone::Action(action.index))),
                )
                .scaled(factor),
            );
            // Laid out to the padded box rather than to the button, so the padding survives a
            // label too long to fit. Constrained to the whole button, an ellipsized label runs
            // edge to edge and the pill reads as text with a border drawn around it.
            let label_box = ACTION_PILL.label_box(action.bounds);
            text.push(label(
                record.actions[action.index].label.as_str(),
                (label_box.x, action.bounds.y + ACTION_LABEL_BASELINE),
                HEADER_SIZE,
                colors
                    .control
                    .mark(hover == Some(CardZone::Action(action.index))),
                label_box.width,
                TextAlignment::Center,
                factor,
            ));
        }
    }
}

/// How tall a block of `rows` button rows is, the gaps between them included.
///
/// Zero for no rows, because a card with no commands to draw pays nothing for the rows it could
/// have had.
const fn action_block_height(rows: usize) -> f32 {
    if rows == 0 {
        return 0.0;
    }
    ACTION_HEIGHT * rows as f32 + ACTION_GAP * (rows - 1) as f32
}

/// One symbol-font control mark visually centered in the exact box that receives its press.
///
/// Set at the shell's own control mark size rather than at the box it is centered in, so the circle
/// under it stays visible as the surface that answers the press.
fn control_glyph(content: &str, visual_bounds: Rect, color: Color, factor: f32) -> IconGlyph<'_> {
    IconGlyph::new(
        content,
        Rect::new(
            visual_bounds.x * factor,
            visual_bounds.y * factor,
            visual_bounds.width * factor,
            visual_bounds.height * factor,
        ),
        TextStyle::new(FontStack::SYMBOLS, control::GLYPH_SIZE * factor, color),
    )
}

/// The width the body line is constrained to for a card of `card_width`.
pub(crate) const fn body_width_for(card_width: f32) -> f32 {
    content_width_for(card_width)
}

/// The width the body line is constrained to. Measurement and drawing must agree on it, so the
/// runtime reuses this exact value when it shapes the same line to hit-test a hyperlink.
///
/// The card's whole inner width, because nothing shares the summary's band or the body's. Giving
/// those lines up a control column that exists only in the header row costs every line of every
/// message a word it did not have to lose.
pub(crate) const fn body_width() -> f32 {
    body_width_for(CARD_WIDTH)
}

/// The width the row of action buttons is laid out to for a card of `card_width`.
const fn action_row_width_for(card_width: f32) -> f32 {
    (content_width_for(card_width) - DISMISS_SIZE - ROW_GAP).max(0.0)
}

/// The width the row of action buttons is laid out to.
///
/// Narrower than the body it sits under: the row ends where the close control above it ends, so
/// the buttons stop at the same edge as the card's one persistent control rather than reaching
/// past it into the margin beside it.
const fn action_row_width() -> f32 {
    action_row_width_for(CARD_WIDTH)
}

/// The width the header row's runs are laid out to for a card of `card_width`.
const fn header_width_for(card_width: f32, can_expand: bool) -> f32 {
    let controls = if can_expand {
        EXPAND_SIZE + HEADER_CONTROL_GAP + DISMISS_SIZE
    } else {
        DISMISS_SIZE
    };
    (content_width_for(card_width) - controls - ROW_GAP).max(0.0)
}

/// The width the header row's runs are laid out to.
///
/// Its own subtraction rather than [`body_width`]'s, because the header is the one row the
/// controls sit in and an expandable card puts two of them there. A header sized for the close
/// control alone leaves the sender and the age running under the chevron beside it — latent
/// overlap that only a long name and a long age together would ever expose.
#[cfg(test)]
const fn header_width(can_expand: bool) -> f32 {
    header_width_for(CARD_WIDTH, can_expand)
}

/// The card's full inner width for `card_width`, before a row takes out whatever controls share
/// it. Nothing is laid out to it directly; it exists so every such subtraction starts from one
/// place.
const fn content_width_for(card_width: f32) -> f32 {
    (card_width - TEXT_INSET - RIGHT_INSET).max(0.0)
}

/// Where one card's countdown bar draws at `fraction`.
///
/// Flush under the top border, inset from either side so it clears the rounded corners, and
/// centered so it shrinks toward the middle from both ends at once. Linear on purpose: the bar
/// reports how much time is left, and eased time would misreport it.
pub(crate) fn timeout_bar_bounds(bounds: Rect, fraction: f32) -> Rect {
    // Bounded like every motion value: the fraction crosses from runtime state into geometry,
    // and geometry must stay usable whatever a defensive fixture hands it.
    let fraction = if fraction.is_nan() {
        0.0
    } else {
        fraction.clamp(0.0, 1.0)
    };
    let width = (bounds.width - TIMEOUT_BAR_INSET * 2.0).max(0.0) * fraction;
    Rect::new(
        bounds.x + (bounds.width - width) * 0.5,
        bounds.y + BORDER_WIDTH,
        width,
        TIMEOUT_BAR_HEIGHT,
    )
}

pub(crate) const fn accent_color(urgency: Urgency, colors: CardColors) -> Color {
    match urgency {
        Urgency::Low => colors.accent_low,
        Urgency::Normal => colors.accent_normal,
        Urgency::Critical => colors.accent_critical,
    }
}

/// One scaled single-line label positioned by its logical baseline.
pub(crate) fn label(
    content: &str,
    baseline: (f32, f32),
    size: f32,
    color: Color,
    maximum_width: f32,
    alignment: TextAlignment,
    factor: f32,
) -> Text<'_> {
    lines_label(
        content,
        baseline,
        size,
        color,
        maximum_width,
        alignment,
        factor,
        1,
    )
}

/// A label that may wrap. Everything but the body is one line by design: a wrapping summary or
/// button would change the card's height, which hosts rely on being fixed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lines_label(
    content: &str,
    baseline: (f32, f32),
    size: f32,
    color: Color,
    maximum_width: f32,
    alignment: TextAlignment,
    factor: f32,
    maximum_lines: u16,
) -> Text<'_> {
    weighted_lines_label(
        content,
        baseline,
        size,
        color,
        maximum_width,
        alignment,
        factor,
        maximum_lines,
        FontWeight::Medium,
    )
}

/// One line drawn at a chosen weight. Only the summary asks for one: it is the subject of the
/// card, and everything else is context around it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn weighted_label(
    content: &str,
    baseline: (f32, f32),
    size: f32,
    color: Color,
    maximum_width: f32,
    alignment: TextAlignment,
    factor: f32,
    weight: FontWeight,
) -> Text<'_> {
    weighted_lines_label(
        content,
        baseline,
        size,
        color,
        maximum_width,
        alignment,
        factor,
        1,
        weight,
    )
}

#[allow(clippy::too_many_arguments)]
fn weighted_lines_label(
    content: &str,
    baseline: (f32, f32),
    size: f32,
    color: Color,
    maximum_width: f32,
    alignment: TextAlignment,
    factor: f32,
    maximum_lines: u16,
    weight: FontWeight,
) -> Text<'_> {
    Text {
        content,
        baseline: (baseline.0 * factor, baseline.1 * factor),
        style: TextStyle::new(FontStack::UI, size * factor, color).with_weight(weight),
        constraint: Some(TextConstraint {
            maximum_width: (maximum_width * factor).max(0.0),
            maximum_lines,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: &[],
    }
}

#[cfg(test)]
mod tests {
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: CardColors = CardColors::resolve(&Theme::DEFAULT.palette);
    use super::*;
    use crate::shared::ui::TextOverflow;

    fn action(key: &str) -> NotificationAction {
        NotificationAction {
            key: key.to_owned(),
            label: format!("Label {key}"),
        }
    }

    /// A record whose body wraps onto `lines`, which is what every expansion rule turns on.
    fn sized(lines: u16) -> CardRecord<'static> {
        let mut subject = record(&[], &[]);
        subject.body_lines = lines;
        subject
    }

    fn record<'a>(actions: &'a [NotificationAction], links: &'a [BodyLink]) -> CardRecord<'a> {
        CardRecord {
            deletes: false,
            focused: false,
            allows_expansion: true,
            expiry_fraction: None,
            app_name: "Example App",
            age: "2m",
            app_name_width: 64.0,
            body_lines: BODY_LINES,
            expanded: false,
            arrival: 1.0,
            departure: 0.0,
            opening: 1.0,
            id: NotificationId::new(1).expect("nonzero identifier"),
            icon_name: "example",
            image: None,
            desktop_entry: "org.example.App",
            summary: "summary",
            body: "body",
            actions,
            action_widths: &[],
            links,
            urgency: Urgency::Normal,
            actionable: true,
        }
    }

    fn compose_controls<'a>(
        card: &Card,
        record: &CardRecord<'a>,
        hover: Option<CardZone>,
    ) -> (Vec<Text<'a>>, Vec<IconGlyph<'a>>) {
        let mut text = Vec::new();
        let mut glyphs = Vec::new();
        card.compose(
            record,
            hover,
            1.0,
            COLORS,
            &[],
            (&mut Vec::new(), &mut text, &mut glyphs, &mut Vec::new()),
        );
        (text, glyphs)
    }

    fn compose_text_and_shapes<'a>(
        card: &Card,
        record: &CardRecord<'a>,
        hover: Option<CardZone>,
        factor: f32,
        shapes: &mut Vec<RoundedRect>,
        text: &mut Vec<Text<'a>>,
    ) {
        card.compose(
            record,
            hover,
            factor,
            COLORS,
            &[],
            (shapes, text, &mut Vec::new(), &mut Vec::new()),
        );
    }

    #[test]
    fn every_control_stays_inside_the_card() {
        let actions = [action("a"), action("b")];
        let card = Card::new(16.0, 92.0, &record(&actions, &[]));
        let bounds = card.layout.bounds;

        for control in [card.dismiss, card.layout.body_row, card.icon] {
            assert!(control.x >= bounds.x);
            assert!(control.x + control.width <= bounds.x + bounds.width);
            assert!(control.y >= bounds.y);
            assert!(control.y + control.height <= bounds.y + bounds.height);
        }
        for placed in card.actions() {
            assert!(placed.bounds.x >= bounds.x + TEXT_INSET);
            assert!(placed.bounds.y + placed.bounds.height <= bounds.y + bounds.height);
        }
        // The body band must not overlap the summary above it or the buttons below it.
        assert!(card.layout.body_row.y > bounds.y + SUMMARY_BASELINE);
        assert!(card.layout.body_row.y + card.layout.body_row.height <= card.actions()[0].bounds.y);
    }

    #[test]
    fn header_controls_use_the_exact_top_row_geometry_at_any_origin() {
        let subject = sized(BODY_LINES + 1);
        let card = Card::new(37.0, 83.0, &subject);
        let expand = card.expand.expect("a long center card can expand");
        let bounds = card.layout.bounds;

        assert_eq!(
            card.dismiss,
            Rect::new(37.0 + CARD_WIDTH - 12.0 - 24.0, 95.0, 24.0, 24.0)
        );
        assert_eq!(
            expand,
            Rect::new(card.dismiss.x - 6.0 - 24.0, card.dismiss.y, 24.0, 24.0)
        );
        assert_eq!(
            card.dismiss.x + card.dismiss.width + RIGHT_INSET,
            bounds.x + bounds.width
        );
        assert_eq!(card.dismiss.y - bounds.y, TOP_INSET);
        assert_eq!(
            card.dismiss.x - (expand.x + expand.width),
            HEADER_CONTROL_GAP
        );

        for control in [expand, card.dismiss] {
            assert_eq!((control.width, control.height), (24.0, 24.0));
            assert!(control.x >= bounds.x && control.y >= bounds.y);
            assert!(control.x + control.width <= bounds.x + bounds.width);
            assert!(control.y + control.height <= bounds.y + bounds.height);
        }
    }

    #[test]
    fn the_body_gets_two_lines_and_everything_else_stays_on_one() {
        let actions = [action("a")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut shapes = Vec::new();
        let mut text = Vec::new();

        compose_text_and_shapes(&card, &subject, None, 1.0, &mut shapes, &mut text);

        let lines = |content: &str| {
            text.iter()
                .find(|item| item.content == content)
                .and_then(|item| item.constraint)
                .map(|constraint| constraint.maximum_lines)
        };
        // Only the body may wrap: anything else would change a height hosts rely on being fixed.
        assert_eq!(lines("body"), Some(BODY_LINES));
        assert_eq!(lines("summary"), Some(1));
        assert_eq!(lines("Label a"), Some(1));
        assert_eq!(lines(DISMISS_LABEL), None);
    }

    #[test]
    fn the_icon_slot_is_reserved_whether_or_not_one_resolves() {
        let with_icon = record(&[], &[]);
        let mut without = with_icon;
        without.icon_name = "";
        without.desktop_entry = "";

        let placed = Card::new(16.0, 92.0, &with_icon);
        let bare = Card::new(16.0, 92.0, &without);

        // Text must not shift as bitmaps arrive or fail, so the slot never depends on state.
        assert_eq!(placed.icon, bare.icon);
        assert_eq!(placed.layout.body_row.x, bare.layout.body_row.x);
        assert!(placed.layout.body_row.x >= placed.icon.x + placed.icon.width);
    }

    #[test]
    fn the_icon_sits_beside_the_summary_whatever_the_body_does() {
        let actions = [action("a")];
        let collapsed = Card::new(16.0, 92.0, &record(&[], &[]));
        let with_actions = Card::new(16.0, 92.0, &record(&actions, &[]));
        let mut long = sized(EXPANDED_BODY_LINES);
        long.expanded = true;
        let opened = Card::new(16.0, 92.0, &long);

        // A slot measured against the card's height drifts with the body under it, which puts the
        // icon halfway down the paragraph of an open card. Centered on the summary row it answers
        // to the one band whose position and size never change.
        assert_eq!(
            collapsed.icon,
            Rect::new(16.0 + LEFT_INSET, 92.0 + 41.0, ICON_SIZE, ICON_SIZE)
        );
        assert_eq!(with_actions.icon, collapsed.icon);
        assert_eq!(opened.icon, collapsed.icon);
        assert!(opened.layout.bounds.height > collapsed.layout.bounds.height);
    }

    #[test]
    fn a_card_is_placed_entirely_by_its_origin() {
        let here = Card::new(16.0, 92.0, &record(&[], &[]));
        let there = Card::new(
            16.0,
            92.0 + here.layout.bounds.height + CARD_GAP,
            &record(&[], &[]),
        );

        // Both hosts place the same card; only the origin differs.
        assert_eq!(there.layout.bounds.width, here.layout.bounds.width);
        assert_eq!(there.layout.bounds.height, here.layout.bounds.height);
        assert_eq!(
            there.dismiss.y - there.layout.bounds.y,
            here.dismiss.y - here.layout.bounds.y
        );
        assert_eq!(
            there.layout.body_row.y - there.layout.bounds.y,
            here.layout.body_row.y - here.layout.bounds.y
        );
    }

    #[test]
    fn a_record_that_can_no_longer_invoke_draws_no_buttons() {
        let actions = [action("a"), action("b")];
        let mut closed = record(&actions, &[]);
        closed.actionable = false;

        let card = Card::new(16.0, 92.0, &closed);

        // Better no button than a button that silently does nothing.
        assert!(card.actions().is_empty());
        assert_eq!(
            Card::new(16.0, 92.0, &record(&actions, &[]))
                .actions()
                .len(),
            2
        );
    }

    #[test]
    fn a_card_shows_only_the_actions_that_fit_on_it() {
        let actions: Vec<_> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|k| action(k))
            .collect();
        let widths = [90.0; 5];

        let card = Card::new(16.0, 92.0, &measured(&actions, &widths));

        // Two of these labels fill the column between them, so the third starts the second row
        // and the fifth has no row left to start.
        assert_eq!(card.actions().len(), 4);
        // Buttons align with the text, past the icon slot, and still clear the card's edge — on
        // whichever row they landed on.
        assert_eq!(
            card.actions()[0].bounds.x,
            card.layout.bounds.x + TEXT_INSET
        );
        for button in card.actions() {
            assert!(
                button.bounds.x + button.bounds.width
                    <= card.layout.bounds.x + card.layout.bounds.width - RIGHT_INSET
            );
        }
    }

    #[test]
    fn the_age_follows_the_sender_instead_of_sitting_at_a_fixed_column() {
        let compose = |app_name, width| {
            let mut subject = record(&[], &[]);
            subject.app_name = app_name;
            subject.app_name_width = width;
            let card = Card::new(16.0, 92.0, &subject);
            let mut text = Vec::new();
            compose_text_and_shapes(&card, &subject, None, 1.0, &mut Vec::new(), &mut text);
            let at = |content: &str| {
                text.iter()
                    .find(|item| item.content == content)
                    .map(|item| item.baseline.0)
            };
            (at("2m"), at(HEADER_SEPARATOR), text.len())
        };

        // A wider sender pushes the age further right; that is the whole point of measuring it.
        let (narrow, _, _) = compose("Mail", 30.0);
        let (wide, _, _) = compose("A Much Longer Sender", 150.0);
        assert!(wide.expect("an age") > narrow.expect("an age") + 100.0);

        // A name too long to fit cannot push the age off the card: past the clamp it ellipsizes.
        let (clamped, _, _) = compose("Endless", 10_000.0);
        let card = Card::new(16.0, 92.0, &record(&[], &[]));
        assert!(clamped.expect("an age") + AGE_WIDTH <= card.layout.bounds.x + CARD_WIDTH);

        // A separator with nothing on one side of it is punctuation floating on its own.
        let (_, separator, with_name) = compose("Mail", 30.0);
        assert!(separator.is_some());
        let (_, absent, without_name) = compose("", 0.0);
        assert_eq!(absent, None);
        assert_eq!(without_name, with_name - 1);
    }

    /// The one shape composed at the bar's height, or nothing when no bar was drawn.
    fn countdown_bar(record: &CardRecord<'_>) -> Option<RoundedRect> {
        let card = Card::new(16.0, 92.0, record);
        let mut shapes = Vec::new();
        compose_text_and_shapes(&card, record, None, 1.0, &mut shapes, &mut Vec::new());
        shapes
            .into_iter()
            .find(|shape| shape.bounds.height == TIMEOUT_BAR_HEIGHT)
    }

    #[test]
    fn the_countdown_bar_sits_flush_under_the_top_border_and_clear_of_the_corners() {
        let mut subject = record(&[], &[]);
        subject.expiry_fraction = Some(1.0);
        let card = Card::new(16.0, 92.0, &subject);
        let bounds = card.layout.bounds;

        let bar = countdown_bar(&subject).expect("a full countdown draws a full bar");
        assert_eq!(bar.bounds.y, bounds.y + BORDER_WIDTH);
        assert_eq!(bar.bounds.x, bounds.x + TIMEOUT_BAR_INSET);
        assert_eq!(bar.bounds.width, bounds.width - TIMEOUT_BAR_INSET * 2.0);
        // A capsule like every other pill, in the accent the sender's name already wears.
        assert_eq!(bar.radii, CornerRadii::all(TIMEOUT_BAR_HEIGHT * 0.5));
        assert_eq!(bar.fill, accent_color(subject.urgency, COLORS));
        // The inset is what keeps its ends out of the corner curve.
        const { assert!(TIMEOUT_BAR_INSET < CARD_RADIUS) };
    }

    #[test]
    fn the_countdown_bar_says_urgency_and_the_border_says_hover() {
        let filled = |urgency| {
            let mut subject = record(&[], &[]);
            subject.urgency = urgency;
            subject.expiry_fraction = Some(1.0);
            countdown_bar(&subject)
                .expect("a full countdown draws a full bar")
                .fill
        };

        // The bar reinforces the one thing the sender's name already says, rather than borrowing
        // a role that means something else.
        assert_eq!(filled(Urgency::Low), COLORS.accent_low);
        assert_eq!(filled(Urgency::Normal), COLORS.accent_normal);
        assert_eq!(filled(Urgency::Critical), COLORS.accent_critical);

        // And the hover accent stays the pointer's alone: a resting card wearing it would leave
        // hovering with nothing left to add.
        let mut subject = record(&[], &[]);
        subject.expiry_fraction = Some(1.0);
        let card = Card::new(16.0, 92.0, &subject);
        let border = |hover| {
            let mut shapes = Vec::new();
            compose_text_and_shapes(&card, &subject, hover, 1.0, &mut shapes, &mut Vec::new());
            shapes[0].border.map(|border| border.color)
        };
        assert_eq!(border(None), Some(COLORS.card_border));
        assert_eq!(
            border(Some(CardZone::Surface)),
            Some(COLORS.card_hover_border)
        );
        assert_ne!(filled(Urgency::Normal), COLORS.card_hover_border);
    }

    #[test]
    fn the_countdown_bar_shrinks_toward_the_center_from_both_ends() {
        let mut subject = record(&[], &[]);
        subject.expiry_fraction = Some(1.0);
        let full = countdown_bar(&subject).expect("a full countdown draws a full bar");

        subject.expiry_fraction = Some(0.5);
        let half = countdown_bar(&subject).expect("half a countdown draws half a bar");

        // Linear width, and both ends give way equally: the gap opening on the left is the gap
        // opening on the right, so the bar drains toward its own middle.
        assert_eq!(half.bounds.width, full.bounds.width * 0.5);
        let left = half.bounds.x - full.bounds.x;
        let right = (full.bounds.x + full.bounds.width) - (half.bounds.x + half.bounds.width);
        assert_eq!(left, right);
        assert_eq!(half.bounds.y, full.bounds.y);
    }

    #[test]
    fn a_card_with_no_countdown_draws_no_bar_and_a_spent_one_draws_none_either() {
        // The center always passes nothing, so this is also what every history card draws.
        assert_eq!(countdown_bar(&record(&[], &[])), None);

        let mut subject = record(&[], &[]);
        subject.expiry_fraction = Some(0.0);
        assert_eq!(countdown_bar(&subject), None);

        // Out-of-range values cross from runtime state into geometry, so they are bounded here
        // rather than trusted: past-full reads full, and garbage reads as no bar at all.
        subject.expiry_fraction = Some(1.5);
        let clamped = countdown_bar(&subject).expect("past-full clamps to full");
        subject.expiry_fraction = Some(1.0);
        let full = countdown_bar(&subject).expect("a full countdown draws a full bar");
        assert_eq!(clamped, full);
        subject.expiry_fraction = Some(f32::NAN);
        assert_eq!(countdown_bar(&subject), None);
        subject.expiry_fraction = Some(-0.5);
        assert_eq!(countdown_bar(&subject), None);
    }

    #[test]
    fn the_header_gives_way_to_the_control_that_opens_the_card() {
        let right_edge = |subject: &CardRecord<'_>| {
            let card = Card::new(16.0, 92.0, subject);
            let mut text = Vec::new();
            compose_text_and_shapes(&card, subject, None, 1.0, &mut Vec::new(), &mut text);
            let age = text
                .iter()
                .find(|item| item.content == "2m")
                .expect("an age");
            (
                card,
                age.baseline.0 + age.constraint.expect("constrained").maximum_width,
            )
        };

        // A header sized for the close control alone runs under the chevron beside it, which only
        // a long name and a long age together would ever make visible.
        let expandable = sized(BODY_LINES + 1);
        let (card, edge) = right_edge(&expandable);
        let expand = card.expand.expect("a long center card can expand");
        assert!(
            edge <= expand.x,
            "header ran to {edge}, chevron at {}",
            expand.x
        );
        assert_eq!(expand.x - edge, ROW_GAP);
        assert_eq!(edge, card.layout.bounds.x + TEXT_INSET + header_width(true));

        // Without a control to clear, the header keeps the whole column the close control leaves.
        let (plain, plain_edge) = right_edge(&record(&[], &[]));
        assert!(plain.expand.is_none());
        assert_eq!(plain_edge + ROW_GAP, plain.dismiss.x);
        assert_eq!(
            header_width(false) - header_width(true),
            HEADER_CONTROL_GAP + EXPAND_SIZE
        );
    }

    #[test]
    fn the_header_row_shares_one_center() {
        let subject = record(&[], &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut text = Vec::new();
        compose_text_and_shapes(&card, &subject, None, 1.0, &mut Vec::new(), &mut text);
        let row_center = card.layout.bounds.y + HEADER_TOP + HEADER_HEIGHT * 0.5;

        // The close control fills the row, so the row is exactly as tall as it is.
        assert_eq!(card.dismiss.height, HEADER_HEIGHT);
        assert_eq!(card.dismiss.y + card.dismiss.height * 0.5, row_center);
        // Sender, age and control read as one line rather than three things at three heights.
        for content in ["Example App", HEADER_SEPARATOR, "2m"] {
            let baseline = text
                .iter()
                .find(|item| item.content == content)
                .map(|item| item.baseline.1)
                .expect("the run was composed");
            // A baseline sits below the optical center by roughly a third of the size.
            assert!((baseline - row_center - HEADER_SIZE * 0.33).abs() < 2.0);
        }
    }

    #[test]
    fn a_card_grows_with_its_message_and_stops_at_the_cap() {
        let actions = [action("a")];
        let sized = |lines| {
            let mut subject = record(&actions, &[]);
            subject.body_lines = lines;
            subject
        };

        // A short body takes only the room it needs; nothing is reserved for lines it does not
        // have.
        let one = sized(1);
        let two = sized(2);
        assert_eq!(one.visible_body_lines(), 1);
        assert_eq!(two.height() - one.height(), BODY_LINE_HEIGHT);

        // Past the cap the body stops growing and is ellipsized instead. A notification is a
        // summary of something; whoever needs the rest opens the application that sent it.
        let capped = sized(BODY_LINES);
        let flood = sized(u16::MAX);
        assert_eq!(flood.visible_body_lines(), BODY_LINES);
        assert_eq!(flood.height(), capped.height());

        // The ceiling is that body under the deepest block of commands a card ever draws, which
        // one row of buttons does not reach: a card only pays for the row it wrapped onto.
        assert!(flood.height() < MAX_CARD_HEIGHT);
        let pair = [action("a"), action("b")];
        let widths = [200.0, 200.0];
        let mut wrapped = measured(&pair, &widths);
        wrapped.body_lines = u16::MAX;
        assert_eq!(wrapped.action_rows(), ACTION_ROWS);
        assert_eq!(wrapped.height(), MAX_CARD_HEIGHT);

        // And no record can name a height above the ceiling the surfaces are sized for.
        assert!(wrapped.height() <= MAX_CARD_HEIGHT);
    }

    #[test]
    fn each_band_is_laid_out_to_whatever_shares_its_own_row() {
        let actions = [action("a"), action("b"), action("c")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut text = Vec::new();
        compose_text_and_shapes(&card, &subject, None, 1.0, &mut Vec::new(), &mut text);
        let width = |content: &str| {
            text.iter()
                .find(|item| item.content == content)
                .map(|item| item.constraint.expect("constrained").maximum_width)
                .expect("the run was composed")
        };

        // Three widths, one per band, each answering to what actually sits beside it. The header
        // gives way to the close control, and to the chevron as well once a record offers one;
        // the buttons stop where the close control stops; and the summary and the body keep the
        // whole inner width, because nothing shares their rows at all.
        assert_eq!(header_width(false), 272.0);
        assert_eq!(header_width(true), 242.0);
        assert_eq!(body_width(), 308.0);
        assert_eq!(action_row_width(), 272.0);

        let age = text
            .iter()
            .find(|item| item.content == "2m")
            .expect("an age");
        assert_eq!(
            age.baseline.0 + width("2m"),
            card.layout.bounds.x + TEXT_INSET + header_width(false)
        );
        assert_eq!(width("summary"), body_width());
        assert_eq!(width(subject.body), body_width());
        let row = card.layout.action_row.expect("the record offers actions");
        assert_eq!(row.width, action_row_width());

        // Widening the body must not widen the row under it: the slot count is derived from this
        // row's width — twelve of the narrowest button across it, on each of two rows — and
        // counting at the body's 308 would size the array for a row that is never drawn.
        assert_eq!(VISIBLE_ACTIONS, 24);
        let last = card.actions()[card.actions().len() - 1].bounds;
        assert!(last.x + last.width <= row.x + action_row_width());
        assert_eq!(row.x + action_row_width() + ROW_GAP, card.dismiss.x);
        // And the body reaches past that edge to the card's own inset, which is the room it
        // gained.
        assert_eq!(
            card.layout.body_row.x + body_width(),
            card.layout.bounds.x + CARD_WIDTH - RIGHT_INSET
        );
    }

    #[test]
    fn no_body_run_can_outgrow_the_height_the_card_reserved() {
        let mut subject = record(&[], &[]);
        subject.body = "one two three four five six seven eight nine ten eleven twelve";
        subject.body_lines = 9;
        let card = Card::new(16.0, 92.0, &subject);
        let mut text = Vec::new();
        compose_text_and_shapes(&card, &subject, None, 1.0, &mut Vec::new(), &mut text);

        for item in &text {
            let constraint = item.constraint.expect("every run is constrained");
            // Pango only honours a line budget while ellipsization is on: with none, it lays
            // out every line the text needs and overflows the card.
            if constraint.maximum_lines > 1 {
                assert_eq!(constraint.overflow, TextOverflow::EndEllipsis);
            }
            assert!(constraint.maximum_width <= body_width());
        }
        assert_eq!(card.layout.bounds.height, subject.height());
    }

    #[test]
    fn the_columns_partition_the_card_and_meet_at_one_gap_each() {
        let actions = [action("a")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let layout = card.layout;

        // Left margin, icon column, gap, text column, gap, close column, right margin — and
        // nothing left over. A column that disagreed with its neighbour would show up here
        // rather than as a stray pixel on screen.
        assert_eq!(layout.icon_column.x - layout.bounds.x, LEFT_INSET);
        assert_eq!(
            layout.icon_column.x + layout.icon_column.width + ROW_GAP,
            layout.text_column.x
        );
        assert_eq!(
            layout.text_column.x + layout.text_column.width + ROW_GAP,
            layout.close_column.x
        );
        assert_eq!(
            layout.close_column.x + layout.close_column.width + RIGHT_INSET,
            layout.bounds.x + layout.bounds.width
        );
        // The text column is what the close control leaves, which is what the rows sharing a band
        // with a control are laid out to.
        assert_eq!(layout.text_column.width, action_row_width());

        // Controls sit centered in the box that owns them, so neither can drift on its own.
        assert_eq!(
            card.icon.x + card.icon.width * 0.5,
            layout.icon_column.x + layout.icon_column.width * 0.5
        );
        assert_eq!(
            card.icon.y + card.icon.height * 0.5,
            layout.summary_row.y + layout.summary_row.height * 0.5
        );
        assert_eq!(
            card.dismiss.x + card.dismiss.width * 0.5,
            layout.close_column.x + layout.close_column.width * 0.5
        );
        // The close control shares the header row's center because it is placed from that row.
        assert_eq!(
            card.dismiss.y + card.dismiss.height * 0.5,
            layout.header_row.y + layout.header_row.height * 0.5
        );
    }

    #[test]
    fn every_row_including_the_actions_lives_inside_the_text_column() {
        let actions = [action("a"), action("b"), action("c"), action("d")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let layout = card.layout;
        let action_row = layout.action_row.expect("the record offers actions");

        // Every band starts at the same left edge, whatever it ends at: a column that began in
        // four places would be four columns.
        for row in [
            layout.header_row,
            layout.summary_row,
            layout.body_row,
            action_row,
        ] {
            assert_eq!(row.x, layout.text_column.x);
        }
        // The rows that share their band with a control stop where it does; the summary and the
        // body have nothing beside them and keep the whole inner width.
        assert_eq!(layout.header_row.width, layout.text_column.width);
        assert_eq!(action_row.width, layout.text_column.width);
        assert_eq!(layout.summary_row.width, body_width());
        assert_eq!(layout.body_row.width, body_width());
        assert_eq!(
            layout.header_row.y + layout.header_row.height + ROW_GAP,
            layout.summary_row.y
        );
        assert_eq!(
            layout.summary_row.y + layout.summary_row.height + ROW_GAP,
            layout.body_row.y
        );
        assert_eq!(
            layout.body_row.y + layout.body_row.height + ROW_GAP,
            action_row.y
        );

        // A record offering more buttons than fit shows the ones that fit and drops the rest,
        // rather than widening the row or letting one hang over the edge.
        let widths = [200.0; 4];
        let crowded = measured(&actions, &widths);
        let filled = Card::new(16.0, 92.0, &crowded);
        let filled_row = filled.layout.action_row.expect("the record offers actions");
        assert!(crowded.actions.len() > filled.actions().len());
        for button in filled.actions() {
            assert!(button.bounds.x + button.bounds.width <= filled_row.x + filled_row.width);
        }
        // And the one that was dropped had no room left on the last row, which is what makes the
        // count a fit and not a number somebody picked.
        let last = card_last_action(&crowded);
        let dropped = crowded.action_button_width(filled.actions().len(), filled_row.width);
        assert!(
            last.x + last.width + ACTION_GAP + dropped > filled_row.x + filled_row.width,
            "the button after the last one would still have fitted"
        );

        // A record with no actions has no row at all rather than an empty one.
        assert!(
            Card::new(16.0, 92.0, &record(&[], &[]))
                .layout
                .action_row
                .is_none()
        );
    }

    fn card_last_action(record: &CardRecord<'_>) -> Rect {
        let card = Card::new(16.0, 92.0, record);
        card.actions()[card.actions().len() - 1].bounds
    }

    /// A record whose action labels measured `widths`, index-parallel to its actions — what a
    /// host hands the card after shaping them.
    fn measured<'a>(actions: &'a [NotificationAction], widths: &'a [f32]) -> CardRecord<'a> {
        let mut subject = record(actions, &[]);
        subject.action_widths = widths;
        subject
    }

    #[test]
    fn a_card_grows_into_its_expansion_rather_than_snapping_open() {
        // The band is the only part whose size changes, and everything below it in the list
        // moves with it. Snapping means every card under the one being read jumps at once.
        let mut subject = sized(EXPANDED_BODY_LINES);
        subject.expanded = true;
        let collapsed = f32::from(BODY_LINES);
        let expanded = f32::from(EXPANDED_BODY_LINES);

        subject.opening = 0.0;
        assert_eq!(subject.body_band_lines(), collapsed);
        subject.opening = 1.0;
        assert_eq!(subject.body_band_lines(), expanded);
        subject.opening = 0.5;
        let halfway = subject.body_band_lines();
        assert!(halfway > collapsed && halfway < expanded);

        // Closing runs the same movement the other way rather than being its own case.
        subject.expanded = false;
        subject.opening = 0.0;
        assert_eq!(subject.body_band_lines(), expanded);
        subject.opening = 1.0;
        assert_eq!(subject.body_band_lines(), collapsed);
    }

    #[test]
    fn a_line_is_only_drawn_once_there_is_room_for_it() {
        // The count a resting card shapes at is what it has room for: a line drawn into room that
        // has not arrived yet would be painted straight across the card below it.
        let mut subject = sized(EXPANDED_BODY_LINES);
        subject.expanded = true;

        for step in 0..=10 {
            subject.opening = step as f32 / 10.0;
            let band = subject.body_band_lines();
            let drawn = f32::from(subject.visible_body_lines());
            assert!(drawn <= band, "drew {drawn} lines into room for {band}");
        }

        // And a body shorter than the collapsed budget never grows at all: there is nothing
        // behind the fold for the card to open onto.
        let mut short = sized(1);
        short.expanded = true;
        short.opening = 0.5;
        assert_eq!(short.body_band_lines(), 1.0);
        assert_eq!(short.visible_body_lines(), 1);
    }

    /// The plain and the confined body runs this card composes, in that order.
    fn compose_body<'a>(
        card: &Card,
        record: &CardRecord<'a>,
        factor: f32,
    ) -> (Vec<Text<'a>>, Vec<(Rect, Text<'a>)>) {
        let mut text = Vec::new();
        let mut scissored = Vec::new();
        card.compose(
            record,
            None,
            factor,
            COLORS,
            &[],
            (&mut Vec::new(), &mut text, &mut Vec::new(), &mut scissored),
        );
        (text, scissored)
    }

    fn shaped_lines(run: &Text<'_>) -> u16 {
        run.constraint
            .expect("the body is constrained")
            .maximum_lines
    }

    #[test]
    fn an_opening_body_is_revealed_rather_than_re_shaped() {
        // The line count is what an ellipsizing run truncates against, so stepping it per frame
        // rewrites the run's last line: at two lines it ends in an ellipsis, at three that same
        // line loses the ellipsis and gains its real tail. Shaped once at the height the band is
        // moving toward, the extra lines are uncovered instead — which is what opening means.
        let mut subject = sized(EXPANDED_BODY_LINES);
        subject.expanded = true;

        for step in 1..10 {
            subject.opening = step as f32 / 10.0;
            assert!(subject.body_band_moving());
            let card = Card::new(16.0, 92.0, &subject);
            let (text, scissored) = compose_body(&card, &subject, 1.0);

            // Confined rather than plain: an unclipped run this tall would paint the lines the
            // band has not reached yet across the card below.
            assert!(!text.iter().any(|run| run.content == subject.body));
            assert_eq!(scissored.len(), 1);
            let (band, body) = scissored[0];
            assert_eq!(body.content, subject.body);
            assert_eq!(shaped_lines(&body), EXPANDED_BODY_LINES);
            assert!(shaped_lines(&body) > subject.visible_body_lines());
            assert_eq!(band, card.body_band(1.0));
        }

        // Closing runs the same movement the other way, and re-shaping it would rewrite the text
        // on the way out just as visibly.
        subject.expanded = false;
        subject.opening = 0.5;
        let card = Card::new(16.0, 92.0, &subject);
        let (_, scissored) = compose_body(&card, &subject, 1.0);
        assert_eq!(shaped_lines(&scissored[0].1), EXPANDED_BODY_LINES);
    }

    #[test]
    fn a_resting_body_keeps_the_ellipsis_that_says_there_is_more() {
        // The ellipsis on a collapsed card is the signal that there is more to read, so a card at
        // rest shapes at what it shows rather than at what it could open onto.
        let mut subject = sized(EXPANDED_BODY_LINES);
        let card = Card::new(16.0, 92.0, &subject);
        let (text, scissored) = compose_body(&card, &subject, 1.0);

        assert!(!subject.body_band_moving());
        assert!(scissored.is_empty());
        let body = text
            .iter()
            .find(|run| run.content == subject.body)
            .expect("a resting body is drawn plainly");
        assert_eq!(shaped_lines(body), BODY_LINES);
        assert_eq!(
            body.constraint.expect("the body is constrained").overflow,
            TextOverflow::EndEllipsis
        );

        // And an open card at rest shapes at everything it has room for, ellipsis or not.
        subject.expanded = true;
        let card = Card::new(16.0, 92.0, &subject);
        let (text, scissored) = compose_body(&card, &subject, 1.0);
        assert!(scissored.is_empty());
        let body = text
            .iter()
            .find(|run| run.content == subject.body)
            .expect("a resting body is drawn plainly");
        assert_eq!(shaped_lines(body), EXPANDED_BODY_LINES);
    }

    #[test]
    fn an_opening_body_never_paints_outside_its_band() {
        let mut subject = sized(EXPANDED_BODY_LINES);
        subject.expanded = true;
        subject.opening = 0.5;
        let card = Card::new(16.0, 92.0, &subject);
        let band = card.body_band(1.0);

        // The band is exactly the room that has opened, and the run inside it is taller than that
        // room — which is the whole reason the clip has to be applied.
        assert_eq!(band, card.layout.body_row);
        assert_eq!(band.height, subject.body_band_lines() * BODY_LINE_HEIGHT);
        assert!(band.height < f32::from(EXPANDED_BODY_LINES) * BODY_LINE_HEIGHT);

        // And the band itself stays within the card, so nothing it lets through can land on the
        // card below.
        assert!(band.y >= card.layout.bounds.y);
        assert!(band.y + band.height <= card.layout.bounds.y + card.layout.bounds.height);

        // Physical pixels, like every other primitive a card composes.
        let scaled = card.body_band(2.0);
        assert_eq!(scaled.y, band.y * 2.0);
        assert_eq!(scaled.height, band.height * 2.0);
    }

    #[test]
    fn an_action_button_is_as_wide_as_the_label_inside_it() {
        let actions = [action("a"), action("b")];

        // Its own measured label plus the padding, and nothing else. A short label is a short
        // pill: there is no floor to raise it to, so a one-word command does not draw as a wide
        // button with a word floating in the middle of it.
        let narrow = Card::new(16.0, 92.0, &measured(&actions, &[10.0, 40.0]));
        assert_eq!(narrow.actions()[0].bounds.width, 10.0 + ACTION_PADDING);
        assert_eq!(narrow.actions()[1].bounds.width, 40.0 + ACTION_PADDING);

        // A longer one grows with its own text and takes nothing from the button beside it.
        let grown = Card::new(16.0, 92.0, &measured(&actions, &[100.0, 10.0]));
        assert_eq!(grown.actions()[0].bounds.width, 100.0 + ACTION_PADDING);
        assert_eq!(grown.actions()[1].bounds.width, 10.0 + ACTION_PADDING);

        // And the second starts where the first ended: a row of short labels ends early rather
        // than leaving every button spaced for the longest label anyone might send.
        let first = grown.actions()[0].bounds;
        assert_eq!(
            grown.actions()[1].bounds.x,
            first.x + first.width + ACTION_GAP
        );

        // Nothing measured it — no renderer yet, or a shaping failure — is the padding on its
        // own: small enough to say it holds no text, and still a pill that answers a press.
        let unmeasured = Card::new(16.0, 92.0, &measured(&actions, &[]));
        for button in unmeasured.actions() {
            assert_eq!(button.bounds.width, ACTION_PADDING);
            assert!(button.bounds.width > 0.0);
        }
    }

    #[test]
    fn a_button_that_does_not_fit_starts_the_next_row() {
        let actions = [action("a"), action("b"), action("c")];
        // Two labels that fill the column between them, and a third that cannot follow either.
        let subject = measured(&actions, &[120.0, 110.0, 60.0]);
        let card = Card::new(16.0, 92.0, &subject);
        let row = card.layout.action_row.expect("the record offers actions");
        let [first, second, third] = [0, 1, 2].map(|slot| card.actions()[slot].bounds);

        assert_eq!(card.actions().len(), 3);
        assert_eq!(second.y, first.y);
        assert_eq!(second.x, first.x + first.width + ACTION_GAP);
        // The third has nowhere left beside them, so it starts the next row at the column's own
        // left edge rather than being dropped or squeezed in.
        assert!(second.x + second.width + ACTION_GAP + third.width > row.x + row.width);
        assert_eq!(third.x, row.x);
        assert_eq!(third.y, first.y + ACTION_HEIGHT + ACTION_GAP);
        // Rows are the same height as each other and separated by the same gap the buttons use
        // beside each other, and the band is exactly as deep as the two of them.
        assert_eq!(third.height, first.height);
        assert_eq!(subject.action_rows(), 2);
        assert_eq!(row.height, ACTION_HEIGHT * 2.0 + ACTION_GAP);
        assert_eq!(row.y + row.height + BOTTOM_INSET, subject.height() + 92.0);
    }

    #[test]
    fn only_a_card_that_wraps_pays_for_the_second_row() {
        let actions = [action("a"), action("b"), action("c")];
        let none = record(&[], &[]);
        let one_row = measured(&actions, &[40.0, 40.0, 40.0]);
        let two_rows = measured(&actions, &[120.0, 110.0, 60.0]);

        // A card with no commands pays nothing for a row cap it never reaches, and still ends on
        // the deeper margin text gets rather than the one a control gets.
        assert_eq!(none.action_rows(), 0);
        assert_eq!(
            none.height(),
            BODY_TOP + BODY_LINE_HEIGHT * BODY_LINES as f32 + TEXT_BOTTOM_INSET
        );

        // A card whose commands fit across the column is exactly the card it always was.
        assert_eq!(one_row.action_rows(), 1);
        assert_eq!(
            one_row.height(),
            BODY_TOP
                + BODY_LINE_HEIGHT * BODY_LINES as f32
                + ROW_GAP
                + ACTION_HEIGHT
                + BOTTOM_INSET
        );

        // Only a card that genuinely wraps pays, and it pays exactly one row.
        assert_eq!(two_rows.action_rows(), 2);
        assert_eq!(
            two_rows.height() - one_row.height(),
            ACTION_HEIGHT + ACTION_GAP
        );
        assert_eq!(two_rows.height(), MAX_CARD_HEIGHT);
    }

    #[test]
    fn nothing_is_drawn_past_the_last_row_the_card_reserved() {
        let all: Vec<_> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|k| action(k))
            .collect();
        // Each of these fills most of a row, so one row each is all there is room for.
        let wide = [200.0; 5];
        let subject = measured(&all, &wide);
        let card = Card::new(16.0, 92.0, &subject);
        let bounds = card.layout.bounds;

        // Dropped rather than stacked onto a third row: a card whose height the sender chooses by
        // how many commands it attached is a card no host can size a surface for.
        assert_eq!(subject.action_rows(), ACTION_ROWS);
        assert_eq!(card.actions().len(), ACTION_ROWS);
        assert_eq!(subject.height(), MAX_CARD_HEIGHT);
        for button in card.actions() {
            assert!(
                button.bounds.y + button.bounds.height + BOTTOM_INSET <= bounds.y + bounds.height
            );
        }

        // Everything that does fit is still drawn, however many the sender attached.
        let narrow = [30.0; 5];
        for count in 0..=all.len() {
            let fitting = measured(&all[..count], &narrow);
            assert_eq!(Card::new(16.0, 92.0, &fitting).actions().len(), count);
        }
    }

    #[test]
    fn a_press_on_the_second_row_finds_the_button_under_it() {
        let actions = [action("open"), action("snooze"), action("archive")];
        let subject = measured(&actions, &[120.0, 110.0, 60.0]);
        let card = Card::new(16.0, 92.0, &subject);
        let wrapped = card.actions()[2].bounds;

        // The wrap moves a button; it does not stop it being a control.
        assert!(wrapped.y > card.actions()[0].bounds.y);
        assert_eq!(
            card.locate(wrapped.x + 1.0, wrapped.y + 1.0, &subject),
            Some(CardZone::Action(2))
        );
        assert_eq!(
            card.hit(wrapped.x + 1.0, wrapped.y + 1.0, &subject),
            Some(CardIntent::InvokeAction {
                key: "archive".into()
            })
        );
        // And the room beside it on that row belongs to no button, so the zone order answers
        // there exactly as it does anywhere else the card has no control.
        assert_eq!(
            card.locate(
                wrapped.x + wrapped.width + ACTION_GAP + 1.0,
                wrapped.y + 1.0,
                &subject
            ),
            Some(CardZone::Surface)
        );
    }

    #[test]
    fn the_slot_count_holds_every_button_the_packer_can_place() {
        // The array is a fixed size, so it has to hold the worst case the wrap can produce: the
        // narrowest button there is, repeated until both rows are full.
        let all: Vec<_> = (0..VISIBLE_ACTIONS + 8)
            .map(|slot| action(&slot.to_string()))
            .collect();
        let subject = record(&all, &[]);
        let card = Card::new(16.0, 92.0, &subject);

        // Nothing was measured, so every pill is its padding alone — the smallest a button gets,
        // and the width the slot count is derived from.
        for button in card.actions() {
            assert_eq!(button.bounds.width, ACTION_PADDING);
        }
        assert_eq!(card.actions().len(), VISIBLE_ACTIONS);
        assert_eq!(subject.action_rows(), ACTION_ROWS);
        assert!(subject.actions.len() > VISIBLE_ACTIONS);
    }

    #[test]
    fn a_label_keeps_its_padding_whether_it_fits_or_is_cut_short() {
        let actions = [action("a"), action("b"), action("c")];

        // A label longer than the row it sits in is the case that used to lose the padding: laid
        // out to the whole pill, its ellipsis lands on the button's own edge.
        let crowded = Card::new(16.0, 92.0, &measured(&actions, &[400.0, 400.0, 400.0]));
        // One that fits comfortably must land in the same box, so the padding is a property of
        // the button rather than something short labels get for free by being centered.
        let roomy = Card::new(16.0, 92.0, &measured(&actions, &[20.0, 20.0, 20.0]));

        // The row is the only thing that caps a button, so an over-long label stops there rather
        // than at a share of it — and it still keeps the padding box below.
        let row = crowded
            .layout
            .action_row
            .expect("the record offers actions");
        for button in crowded.actions() {
            assert_eq!(button.bounds.width, row.width);
        }

        for card in [&crowded, &roomy] {
            for button in card.actions() {
                let text = ACTION_PILL.label_box(button.bounds);
                assert_eq!(text.x - button.bounds.x, ACTION_PADDING * 0.5);
                assert_eq!(
                    (button.bounds.x + button.bounds.width) - (text.x + text.width),
                    ACTION_PADDING * 0.5
                );
                assert!(text.width < button.bounds.width);
            }
        }
    }

    #[test]
    fn a_label_of_a_length_nobody_promised_cannot_push_the_row_past_the_column() {
        let actions = [action("a"), action("b"), action("c")];
        let row = Card::new(16.0, 92.0, &record(&actions, &[]))
            .layout
            .action_row
            .expect("the record offers actions");

        // A label is text the sender chose. Every one of these still ends inside the column, on
        // whichever row it wrapped onto, and every button still draws the padding it reserved.
        for widths in [
            [4_000.0, 4_000.0, 4_000.0],
            [4_000.0, 12.0, 12.0],
            [12.0, 4_000.0, 12.0],
            [0.0, 0.0, 0.0],
        ] {
            let subject = measured(&actions, &widths);
            let card = Card::new(16.0, 92.0, &subject);
            assert!(subject.action_rows() <= ACTION_ROWS);
            for button in card.actions() {
                assert!(button.bounds.x >= row.x);
                assert!(button.bounds.x + button.bounds.width <= row.x + row.width + 0.001);
                assert!(button.bounds.width >= ACTION_PADDING);
            }
        }
    }

    #[test]
    fn a_button_and_its_label_are_drawn_to_exactly_one_width() {
        let actions = [
            NotificationAction {
                key: "reply".to_owned(),
                label: "Responder ahora".to_owned(),
            },
            NotificationAction {
                key: "open".to_owned(),
                label: "\u{95fb}\u{304d}\u{307e}\u{3059} \u{2014} ok".to_owned(),
            },
        ];
        let subject = measured(&actions, &[130.0, 4_000.0]);
        let card = Card::new(16.0, 92.0, &subject);
        let factor = 2.0;
        let mut shapes = Vec::new();
        let mut text = Vec::new();
        compose_text_and_shapes(&card, &subject, None, factor, &mut shapes, &mut text);

        // What the user presses and what the user reads are one rectangle, inset by the padding
        // the button reserved for it. A label laid out to a width its box does not have is one
        // that elides where nothing was cut off, or one that runs past the fill it sits inside —
        // and laid out to the whole pill, an elided label ends on the button's own edge.
        for button in card.actions() {
            let label = text
                .iter()
                .find(|run| run.content == actions[button.index].label)
                .expect("every button draws its label");
            let constraint = label.constraint.expect("a button label is constrained");
            assert_eq!(
                constraint.maximum_width,
                ACTION_PILL.label_box(button.bounds).width * factor
            );
            assert!(shapes.iter().any(|shape| {
                shape.bounds.x == button.bounds.x * factor
                    && shape.bounds.width == button.bounds.width * factor
            }));
        }
    }

    #[test]
    fn a_buttons_press_rect_is_the_pill_that_was_painted() {
        // A target that is not the shape under it is a control that answers presses beside itself
        // and refuses ones on its own edge, and neither is visible until somebody misses.
        let actions = [action("Connect"), action("Disconnect")];
        let subject = measured(&actions, &[48.0, 72.0]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut shapes = Vec::new();
        let mut text = Vec::new();
        compose_text_and_shapes(&card, &subject, None, 1.0, &mut shapes, &mut text);

        for button in card.actions() {
            let painted = shapes
                .iter()
                .find(|shape| shape.bounds == button.bounds)
                .expect("every button paints its own pill");
            assert_eq!(painted.radii, CornerRadii::all(ACTION_PILL.height * 0.5));
            assert_eq!(
                card.locate(
                    button.bounds.x + button.bounds.width * 0.5,
                    button.bounds.y + button.bounds.height * 0.5,
                    &subject,
                ),
                Some(CardZone::Action(button.index))
            );
            // And nothing a hair outside it: the pill is the whole target and no more.
            assert_ne!(
                card.locate(button.bounds.x - 1.0, button.bounds.y - 1.0, &subject),
                Some(CardZone::Action(button.index))
            );
        }
    }

    #[test]
    fn the_cards_buttons_are_the_shells_pill_and_not_a_copy_of_it() {
        // Height, radius and padding all come from the shared definition, so this surface cannot
        // drift away from the device row and the modal answers that draw the same thing.
        const {
            assert!(ACTION_PILL.height == pill::DENSE_HEIGHT);
            assert!(ACTION_PILL.padding == pill::PADDING);
            assert!(ACTION_GAP == pill::GAP);
        }
        let bounds = Rect::new(0.0, 0.0, ACTION_PILL.around(40.0), ACTION_HEIGHT);
        assert_eq!(
            pill::capsule(bounds, Color::TRANSPARENT).radii,
            CornerRadii::all(ACTION_HEIGHT * 0.5)
        );
        assert_eq!(ACTION_PILL.label_box(bounds).width, 40.0);
    }

    #[test]
    fn a_card_holds_no_heap_allocation() {
        // A card is rebuilt for every visible record on every frame. Expressing the layout as
        // boxes has to cost less than the arithmetic it replaced, not more, so the action list
        // is a fixed slot count and the whole card is Copy.
        let actions = [action("a"), action("b")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let copied = card;

        assert_eq!(copied.actions().len(), 2);
        assert_eq!(copied.layout, card.layout);
        assert_eq!(card.actions().len(), 2);
    }

    #[test]
    fn the_vertical_bands_stack_without_overlapping_or_overflowing() {
        let actions = [action("a")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let button = card.actions()[0].bounds;

        // Header, summary, body and buttons are laid out one after another; if any two met, the
        // card would draw text on top of text with no way to tell from a screenshot which ran
        // over which.
        const { assert!(HEADER_TOP + HEADER_HEIGHT <= SUMMARY_TOP) };
        const { assert!(SUMMARY_TOP + SUMMARY_HEIGHT <= BODY_TOP) };
        assert!(card.layout.body_row.y + card.layout.body_row.height <= button.y);
        // The card is exactly as tall as what it holds — no reserved slack, no overflow.
        assert_eq!(card.layout.bounds.height, subject.height());
        assert_eq!(
            button.y + button.height + BOTTOM_INSET,
            card.layout.bounds.y + card.layout.bounds.height
        );
        // A control at the bottom matches the control at the top, edge for edge.
        assert_eq!(TOP_INSET, BOTTOM_INSET);
        assert_eq!(card.dismiss.y - card.layout.bounds.y, TOP_INSET);
        // The dismiss control and the buttons stay inside the padding on every side.
        assert!(card.dismiss.y >= card.layout.bounds.y + TOP_INSET);
        assert!(
            card.dismiss.x + card.dismiss.width <= card.layout.bounds.x + CARD_WIDTH - RIGHT_INSET
        );
        // The icon is centered against the summary row, which is the one band that never moves.
        assert_eq!(
            card.icon.y + card.icon.height * 0.5,
            card.layout.summary_row.y + card.layout.summary_row.height * 0.5
        );
    }

    #[test]
    fn only_the_sender_name_carries_the_urgency() {
        let compose = |urgency| {
            let mut subject = record(&[], &[]);
            subject.urgency = urgency;
            let card = Card::new(16.0, 92.0, &subject);
            let mut shapes = Vec::new();
            let mut text = Vec::new();
            compose_text_and_shapes(&card, &subject, None, 1.0, &mut shapes, &mut text);
            let ink = |content: &str| {
                text.iter()
                    .find(|item| item.content == content)
                    .map(|item| item.style.color)
                    .expect("the run was composed")
            };
            (shapes, ink("Example App"), ink("2m"))
        };

        // The name is the one run wearing the urgency; the age beside it stays constant, so who
        // is speaking and how loudly read as one thing while when it spoke stays quiet.
        let (critical_shapes, critical_name, critical_age) = compose(Urgency::Critical);
        let (normal_shapes, normal_name, normal_age) = compose(Urgency::Normal);
        assert_eq!(critical_name, COLORS.accent_critical);
        assert_eq!(normal_name, COLORS.accent_normal);
        assert_eq!(critical_age, COLORS.age_text);
        assert_eq!(normal_age, COLORS.age_text);

        // And the age is quieter than every accent it sits beside, not one of them. Sharing a
        // colour with the ordinary urgency would hide that urgency in the most common card there
        // is, and the header would read as one run rather than a name and a time.
        assert_eq!(COLORS.age_text, COLORS.header_text);
        assert_ne!(COLORS.age_text, COLORS.accent_normal);
        assert_ne!(COLORS.age_text, COLORS.accent_critical);

        // No accent bar joins the scene any more: an actionless card without a countdown is its
        // surface and its dismiss control, nothing else.
        assert_eq!(critical_shapes.len(), 2);
        assert_eq!(normal_shapes.len(), 2);

        // The outline says the same thing for every notification. One that also changed would
        // repeat the urgency a second time while reading like a state of its own.
        let outline = Some(Border {
            width: BORDER_WIDTH,
            color: COLORS.card_border,
        });
        assert_eq!(critical_shapes[0].border, outline);
        assert_eq!(normal_shapes[0].border, outline);
        // And the card's own fill never carries it either.
        assert_eq!(critical_shapes[0].fill, COLORS.card_background);
        assert_eq!(normal_shapes[0].fill, COLORS.card_background);
    }

    #[test]
    fn a_low_notification_is_the_quietest_thing_in_its_own_header() {
        let mut subject = record(&[], &[]);
        subject.urgency = Urgency::Low;
        let card = Card::new(16.0, 92.0, &subject);
        let mut text = Vec::new();
        compose_text_and_shapes(&card, &subject, None, 1.0, &mut Vec::new(), &mut text);

        // The bottom of the ramp is the header's own tone, so nothing in a low card's header
        // stands out from anything else in it — which is the whole claim a low urgency makes.
        for content in ["Example App", HEADER_SEPARATOR, "2m"] {
            let ink = text
                .iter()
                .find(|item| item.content == content)
                .map(|item| item.style.color)
                .expect("the run was composed");
            assert_eq!(ink, COLORS.header_text, "{content}");
        }
        // And the three steps still say three different things.
        assert_ne!(COLORS.accent_low, COLORS.accent_normal);
        assert_ne!(COLORS.accent_normal, COLORS.accent_critical);
        assert_ne!(COLORS.accent_low, COLORS.accent_critical);
    }

    #[test]
    fn each_control_resolves_its_own_intent() {
        let actions = [action("open"), action("archive")];
        let links = [BodyLink {
            range: 0..4,
            target: "https://example.com".into(),
        }];
        let subject = record(&actions, &links);
        let card = Card::new(16.0, 92.0, &subject);

        assert_eq!(
            card.hit(card.dismiss.x + 1.0, card.dismiss.y + 1.0, &subject),
            Some(CardIntent::Dismiss)
        );
        assert_eq!(
            card.hit(
                card.actions()[1].bounds.x + 1.0,
                card.actions()[1].bounds.y + 1.0,
                &subject
            ),
            Some(CardIntent::InvokeAction {
                key: "archive".into()
            })
        );
        assert_eq!(
            card.hit(
                card.layout.body_row.x + 7.0,
                card.layout.body_row.y + 1.0,
                &subject
            ),
            Some(CardIntent::PressBody {
                x: 7.0,
                y: 1.0 - BODY_FIRST_BASELINE,
                maximum_lines: BODY_LINES,
            })
        );
        // Bare card surface is inert, and a body without links stays inert too.
        assert_eq!(
            card.hit(
                card.layout.bounds.x + 1.0,
                card.layout.bounds.y + 1.0,
                &subject
            ),
            None
        );
        let linkless = record(&actions, &[]);
        assert_eq!(
            Card::new(16.0, 92.0, &linkless).hit(
                card.layout.body_row.x + 7.0,
                card.layout.body_row.y + 1.0,
                &linkless
            ),
            None
        );
    }

    #[test]
    fn composing_a_card_emits_its_shapes_and_its_record_text() {
        let actions = [action("open")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut shapes = Vec::new();
        let mut text = Vec::new();

        let mut icon_glyphs = Vec::new();
        card.compose(
            &subject,
            None,
            1.0,
            COLORS,
            &[],
            (&mut shapes, &mut text, &mut icon_glyphs, &mut Vec::new()),
        );

        // Surface and dismiss, plus one button.
        assert_eq!(shapes.len(), 3);
        let contents: Vec<_> = text.iter().map(|item| item.content).collect();
        assert_eq!(
            contents,
            vec![
                "Example App",
                HEADER_SEPARATOR,
                "2m",
                "summary",
                "body",
                "Label open"
            ]
        );
        assert_eq!(icon_glyphs.len(), 1);
        assert_eq!(icon_glyphs[0].content, DISMISS_LABEL);
        // The sender's name carries the urgency, and the summary is the only run drawn heavier.
        let styled = |content: &str| {
            text.iter()
                .find(|item| item.content == content)
                .map(|item| (item.style.color, item.style.weight))
                .expect("the run was composed")
        };
        assert_eq!(styled("2m").0, COLORS.age_text);
        assert_eq!(styled("summary").1, FontWeight::Semibold);
        assert_eq!(styled("body").1, FontWeight::Medium);
        assert_eq!(
            styled("Example App").0,
            accent_color(subject.urgency, COLORS)
        );
    }

    #[test]
    fn control_marks_are_centered_symbol_glyphs_and_never_baseline_text() {
        let mut subject = sized(BODY_LINES + 1);
        subject.deletes = true;
        let card = Card::new(37.0, 83.0, &subject);
        let expand = card.expand.expect("a long center card can expand");
        let (text, resting) = compose_controls(&card, &subject, None);
        assert!(text.iter().all(|run| {
            ![DELETE_LABEL, DISMISS_LABEL, EXPAND_LABEL, COLLAPSE_LABEL].contains(&run.content)
        }));
        assert_eq!(resting.len(), 2, "one glyph per visible control");
        assert_eq!(resting[0].content, DELETE_LABEL);
        assert_eq!(resting[0].visual_bounds, card.dismiss);
        assert_eq!(resting[1].content, EXPAND_LABEL);
        assert_eq!(resting[1].visual_bounds, expand);
        assert!(resting.iter().all(|glyph| {
            glyph.style.font_stack == FontStack::SYMBOLS && glyph.style.color == COLORS.text_muted
        }));

        let (_, dismiss_hovered) = compose_controls(&card, &subject, Some(CardZone::Dismiss));
        assert_eq!(dismiss_hovered[0].style.color, COLORS.control.hover_ink);
        assert_eq!(dismiss_hovered[1].style.color, COLORS.text_muted);
        let (_, expand_hovered) = compose_controls(&card, &subject, Some(CardZone::Expand));
        assert_eq!(expand_hovered[0].style.color, COLORS.text_muted);
        assert_eq!(expand_hovered[1].style.color, COLORS.control.hover_ink);

        subject.expanded = true;
        let (_, expanded) = compose_controls(&card, &subject, None);
        assert_eq!(expanded[1].content, COLLAPSE_LABEL);
    }

    #[test]
    fn scaling_preserves_header_control_centers_and_gap() {
        let subject = sized(BODY_LINES + 1);
        let card = Card::new(37.0, 83.0, &subject);
        let expand = card.expand.expect("a long center card can expand");

        for factor in [1.0, 2.0] {
            let mut glyphs = Vec::new();
            card.compose(
                &subject,
                None,
                factor,
                COLORS,
                &[],
                (
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut glyphs,
                    &mut Vec::new(),
                ),
            );
            let dismiss = glyphs[0].visual_bounds;
            let expanded = glyphs[1].visual_bounds;
            assert_eq!(
                dismiss,
                Rect::new(
                    card.dismiss.x * factor,
                    card.dismiss.y * factor,
                    24.0 * factor,
                    24.0 * factor
                )
            );
            assert_eq!(
                expanded,
                Rect::new(
                    expand.x * factor,
                    expand.y * factor,
                    24.0 * factor,
                    24.0 * factor
                )
            );
            assert_eq!(
                dismiss.y + dismiss.height * 0.5,
                expanded.y + expanded.height * 0.5
            );
            assert_eq!(
                dismiss.x - (expanded.x + expanded.width),
                HEADER_CONTROL_GAP * factor
            );
        }
    }

    #[test]
    fn composition_follows_the_scale_factor() {
        let subject = record(&[], &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut plain = (Vec::new(), Vec::new());
        let mut scaled = (Vec::new(), Vec::new());

        compose_text_and_shapes(&card, &subject, None, 1.0, &mut plain.0, &mut plain.1);
        compose_text_and_shapes(&card, &subject, None, 2.0, &mut scaled.0, &mut scaled.1);

        assert_eq!(scaled.0[0].bounds.width, plain.0[0].bounds.width * 2.0);
        assert_eq!(scaled.1[0].baseline.1, plain.1[0].baseline.1 * 2.0);
        assert_eq!(scaled.1[0].style.size, plain.1[0].style.size * 2.0);
    }

    #[test]
    fn the_default_action_is_the_card_itself_and_never_a_button() {
        let actions = [action(DEFAULT_ACTION), action("archive")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);

        // Drawing `default` would offer the same thing twice, and its label is often empty.
        assert_eq!(card.actions().len(), 1);
        assert_eq!(subject.actions[card.actions()[0].index].key, "archive");

        // Pressing the card where no control sits activates it, which is how the specification
        // says a notification is invoked.
        let intent = card.hit(
            card.layout.bounds.x + 4.0,
            card.layout.bounds.y + 4.0,
            &subject,
        );
        assert_eq!(
            intent,
            Some(CardIntent::InvokeAction {
                key: DEFAULT_ACTION.to_owned()
            })
        );
    }

    #[test]
    fn a_card_without_a_default_action_stays_inert() {
        let actions = [action("archive")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);

        assert_eq!(card.actions().len(), 1);
        // Every other press still resolves, so inertness is about the card, not the controls.
        assert!(
            card.hit(
                card.layout.bounds.x + 4.0,
                card.layout.bounds.y + 4.0,
                &subject
            )
            .is_none()
        );
        assert_eq!(
            card.hit(card.dismiss.x + 1.0, card.dismiss.y + 1.0, &subject),
            Some(CardIntent::Dismiss)
        );
    }

    #[test]
    fn nearer_controls_win_over_the_card_press() {
        let actions = [action(DEFAULT_ACTION), action("archive")];
        let links = [BodyLink {
            range: 0..4,
            target: "https://example.invalid".to_owned(),
        }];
        let subject = record(&actions, &links);
        let card = Card::new(16.0, 92.0, &subject);

        // A press on the close control dismisses rather than activating the notification.
        assert_eq!(
            card.hit(card.dismiss.x + 1.0, card.dismiss.y + 1.0, &subject),
            Some(CardIntent::Dismiss)
        );
        // An explicit button invokes its own action.
        let button = card.actions()[0].bounds;
        assert_eq!(
            card.hit(button.x + 1.0, button.y + 1.0, &subject),
            Some(CardIntent::InvokeAction {
                key: "archive".to_owned()
            })
        );
        // The body resolves to its links, so a hyperlink is never swallowed by the card.
        assert!(matches!(
            card.hit(
                card.layout.body_row.x + 1.0,
                card.layout.body_row.y + 1.0,
                &subject
            ),
            Some(CardIntent::PressBody { .. })
        ));
    }

    #[test]
    fn a_card_that_cannot_act_ignores_its_default_action() {
        let actions = [action(DEFAULT_ACTION)];
        let mut subject = record(&actions, &[]);
        subject.actionable = false;
        let card = Card::new(16.0, 92.0, &subject);

        // A sender that never asked for actions gets none, whatever keys it happened to send.
        assert!(card.actions().is_empty());
        assert!(
            card.hit(
                card.layout.bounds.x + 4.0,
                card.layout.bounds.y + 4.0,
                &subject
            )
            .is_none()
        );
    }

    #[test]
    fn locate_prioritizes_actionable_zones_over_the_card_surface() {
        let actions = [action(DEFAULT_ACTION), action("archive")];
        let links = [BodyLink {
            range: 0..4,
            target: "https://example.com".into(),
        }];
        let subject = record(&actions, &links);
        let card = Card::new(16.0, 92.0, &subject);

        assert_eq!(
            card.locate(card.dismiss.x + 1.0, card.dismiss.y + 1.0, &subject),
            Some(CardZone::Dismiss)
        );
        let button = card.actions()[0].bounds;
        assert_eq!(
            card.locate(button.x + 1.0, button.y + 1.0, &subject),
            Some(CardZone::Action(card.actions()[0].index))
        );
        assert_eq!(
            card.locate(
                card.layout.body_row.x + 7.0,
                card.layout.body_row.y + 1.0,
                &subject
            ),
            Some(CardZone::Body)
        );
        assert_eq!(
            card.locate(
                card.layout.bounds.x + 1.0,
                card.layout.bounds.y + 1.0,
                &subject
            ),
            Some(CardZone::WholeCard)
        );
        assert_eq!(
            card.locate(card.layout.bounds.x - 1.0, card.layout.bounds.y, &subject),
            None
        );
    }

    #[test]
    fn a_card_without_a_default_action_has_surface_hover_but_no_press() {
        let actions = [action("archive")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);

        assert_eq!(
            card.locate(
                card.layout.bounds.x + 4.0,
                card.layout.bounds.y + 4.0,
                &subject
            ),
            Some(CardZone::Surface)
        );
        assert_eq!(
            card.hit(
                card.layout.bounds.x + 4.0,
                card.layout.bounds.y + 4.0,
                &subject
            ),
            None
        );
    }

    #[test]
    fn every_hover_zone_outlines_the_card_without_changing_its_fill() {
        let actions = [action("open")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut unhovered = Vec::new();
        let mut hovered_dismiss = Vec::new();
        let mut hovered_action = Vec::new();
        let mut hovered_card = Vec::new();

        compose_text_and_shapes(&card, &subject, None, 1.0, &mut unhovered, &mut Vec::new());
        compose_text_and_shapes(
            &card,
            &subject,
            Some(CardZone::Dismiss),
            1.0,
            &mut hovered_dismiss,
            &mut Vec::new(),
        );
        compose_text_and_shapes(
            &card,
            &subject,
            Some(CardZone::Action(card.actions()[0].index)),
            1.0,
            &mut hovered_action,
            &mut Vec::new(),
        );
        compose_text_and_shapes(
            &card,
            &subject,
            Some(CardZone::WholeCard),
            1.0,
            &mut hovered_card,
            &mut Vec::new(),
        );

        // Surface, dismiss, one action: hovering never adds or removes a shape.
        assert_eq!(unhovered.len(), 3);
        assert_eq!(hovered_dismiss.len(), 3);
        assert_eq!(hovered_action.len(), 3);
        assert_eq!(hovered_card.len(), 3);

        // Everything a card can be pressed on rests on one tone, so a row of commands cannot read
        // as a different material from the controls above it.
        assert_eq!(unhovered[1].fill, unhovered[2].fill);

        // A button keeps its stronger local feedback while the card also gains its hover outline.
        assert_eq!(unhovered[1].fill, COLORS.control.background);
        assert_eq!(hovered_dismiss[1].fill, COLORS.control.hover);
        assert_eq!(hovered_dismiss[0].fill, unhovered[0].fill);
        assert_eq!(
            hovered_dismiss[0].border.map(|border| border.color),
            Some(COLORS.card_hover_border)
        );

        assert_eq!(unhovered[2].fill, COLORS.control.background);
        assert_eq!(hovered_action[2].fill, COLORS.control.hover);
        assert_eq!(hovered_action[0].fill, unhovered[0].fill);
        assert_eq!(
            hovered_action[0].border.map(|border| border.color),
            Some(COLORS.card_hover_border)
        );

        // Whole-card/default actions and inert surface hover alter only the outline, never fill.
        assert_eq!(unhovered[0].fill, COLORS.card_background);
        assert_eq!(hovered_card[0].fill, COLORS.card_background);
        assert_eq!(hovered_card[1].fill, unhovered[1].fill);
        assert_eq!(
            hovered_card[0].border.map(|border| border.color),
            Some(COLORS.card_hover_border)
        );
        let mut hovered_surface = Vec::new();
        compose_text_and_shapes(
            &card,
            &subject,
            Some(CardZone::Surface),
            1.0,
            &mut hovered_surface,
            &mut Vec::new(),
        );
        assert_eq!(hovered_surface[0].fill, COLORS.card_background);
        assert_eq!(
            hovered_surface[0].border.map(|border| border.color),
            Some(COLORS.card_hover_border)
        );
    }

    #[test]
    fn focus_ring_survives_hover_on_the_card_or_its_actions() {
        let mut subject = record(&[], &[]);
        subject.focused = true;
        let card = Card::new(16.0, 92.0, &subject);
        let compose_border = |hover| {
            let mut shapes = Vec::new();
            compose_text_and_shapes(&card, &subject, hover, 1.0, &mut shapes, &mut Vec::new());
            shapes[0].border.map(|border| border.color)
        };

        assert_eq!(compose_border(None), Some(COLORS.focus_ring));
        for zone in [CardZone::Surface, CardZone::Dismiss] {
            assert_eq!(compose_border(Some(zone)), Some(COLORS.focus_ring));
        }
        assert_eq!(compose_border(None), Some(COLORS.focus_ring));
    }

    #[test]
    fn a_body_that_already_fits_offers_nothing_to_open() {
        // A chevron that expanded nothing would be a control that lies about having more.
        for lines in 0..=BODY_LINES {
            let record = sized(lines);

            assert!(!record.can_expand(), "{lines} lines fit already");
            assert!(Card::new(0.0, 0.0, &record).expand.is_none());
        }
    }

    #[test]
    fn a_body_with_more_to_read_offers_to_open() {
        let record = sized(BODY_LINES + 1);

        assert!(record.can_expand());
        assert!(Card::new(0.0, 0.0, &record).expand.is_some());
    }

    #[test]
    fn a_host_that_disallows_expansion_keeps_real_overflow_without_a_control() {
        let mut record = sized(u16::MAX);
        record.allows_expansion = false;

        assert_eq!(record.body_lines, u16::MAX);
        assert!(!record.can_expand());
        assert!(Card::new(0.0, 0.0, &record).expand.is_none());
    }

    #[test]
    fn opening_a_card_shows_the_rest_and_grows_it() {
        let mut record = sized(BODY_LINES + 4);
        let collapsed = record.height();
        assert_eq!(record.visible_body_lines(), BODY_LINES);

        record.expanded = true;

        assert_eq!(record.visible_body_lines(), BODY_LINES + 4);
        assert!(record.height() > collapsed);
    }

    #[test]
    fn an_open_card_still_stops_somewhere() {
        // A body is untrusted text from any application on the machine. One that expanded to
        // whatever it wanted could push every other card off a panel opened to read them.
        let mut record = sized(u16::MAX);
        record.expanded = true;

        assert_eq!(record.visible_body_lines(), EXPANDED_BODY_LINES);
    }

    #[test]
    fn the_control_never_lands_on_the_one_beside_it() {
        // Both live in the header row. Overlapping would make dismissing and expanding the same
        // press, and one of them deletes the notification.
        let mut record = sized(BODY_LINES + 6);
        for expanded in [false, true] {
            record.expanded = expanded;
            let card = Card::new(0.0, 0.0, &record);
            let expand = card.expand.expect("a long body offers to open");

            assert_eq!(expand.y, card.dismiss.y, "expanded={expanded}");
            assert_eq!(
                card.dismiss.x - (expand.x + expand.width),
                HEADER_CONTROL_GAP
            );
            assert!(expand.y + expand.height <= card.layout.bounds.y + card.layout.bounds.height);
        }
    }

    #[test]
    fn opening_a_card_does_not_move_the_control_that_opened_it() {
        // It is anchored beside the close control rather than centered in the body, so a second
        // press lands on the same place the first one did.
        let mut record = sized(BODY_LINES + 6);
        let collapsed = Card::new(0.0, 0.0, &record).expand;
        record.expanded = true;

        assert_eq!(Card::new(0.0, 0.0, &record).expand, collapsed);
    }

    #[test]
    fn pressing_the_control_asks_to_toggle_and_nothing_else() {
        let record = sized(BODY_LINES + 2);
        let card = Card::new(0.0, 0.0, &record);
        let expand = card.expand.expect("a long body offers to open");

        let zone = card.locate(expand.x + 2.0, expand.y + 2.0, &record);
        let intent = card.hit(expand.x + 2.0, expand.y + 2.0, &record);

        assert_eq!(zone, Some(CardZone::Expand));
        assert_eq!(intent, Some(CardIntent::ToggleExpanded));
    }

    #[test]
    fn closing_still_wins_if_control_geometry_ever_approaches() {
        // Dismiss is checked first. Even a future fixture that accidentally overlaps the controls
        // must not turn a close/delete press into expansion.
        let record = sized(BODY_LINES + 2);
        let mut card = Card::new(0.0, 0.0, &record);
        card.expand = Some(card.dismiss);

        assert_eq!(
            card.locate(
                card.dismiss.x + card.dismiss.width * 0.5,
                card.dismiss.y + card.dismiss.height * 0.5,
                &record
            ),
            Some(CardZone::Dismiss)
        );
        assert_eq!(
            card.hit(
                card.dismiss.x + card.dismiss.width * 0.5,
                card.dismiss.y + card.dismiss.height * 0.5,
                &record
            ),
            Some(CardIntent::Dismiss)
        );
    }

    #[test]
    fn card_with_custom_width_scales_inner_columns_and_keeps_original_insets() {
        let record = sized(BODY_LINES + 2);
        let wide = 396.0;
        let card = Card::new_with_width(12.0, 20.0, wide, &record);
        assert_eq!(card.layout.bounds.width, wide);
        assert_eq!(
            card.dismiss.x + card.dismiss.width,
            12.0 + wide - RIGHT_INSET
        );
        assert_eq!(card.layout.body_row.width, body_width_for(wide));
        assert_eq!(card.layout.summary_row.width, body_width_for(wide));
        // Standalone toast cards keep CARD_WIDTH unchanged.
        let toast = Card::new(0.0, 0.0, &record);
        assert_eq!(toast.layout.bounds.width, CARD_WIDTH);
    }
}
