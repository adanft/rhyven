//! The one notification card, shared by the toast stack and the center.
//!
//! A card is placed by its host and composed here, so there is no second notification interface
//! to style or keep in sync. It varies only by record state — urgency, actionable, resident —
//! never by which surface is drawing it.

use super::markup::BodyLink;
use super::model::{NotificationAction, NotificationId, Urgency};
use crate::theme::{Palette, Theme};

/// Every color below names a role; the shades themselves live in [`crate::theme`].
const PALETTE: Palette = Theme::DEFAULT.palette;

use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, FontWeight, Rect, RoundedRect, Text, TextAlignment,
    TextConstraint, TextOverflow, TextStyle,
};

pub(crate) const CARD_WIDTH: f32 = 388.0;
/// The tallest a card can be: a fully expanded body with a disclosure and a row of buttons.
///
/// No card is drawn at this height unless its message earns it. It exists so a surface can be
/// allocated once, up front, for the worst case it may have to show.
pub(crate) const MAX_CARD_HEIGHT: f32 = BODY_TOP
    + BODY_LINE_HEIGHT * EXPANDED_BODY_LINES as f32
    + ROW_GAP
    + ACTION_HEIGHT
    + BOTTOM_INSET;
pub(crate) const CARD_GAP: f32 = 6.0;

const CARD_RADIUS: f32 = 16.0;
const BORDER_WIDTH: f32 = 1.0;
/// The urgency strip. It is the one thing Wayface keeps that the reference design does not have.
///
/// It is a plain square-edged bar spanning the whole height, clipped to the card. The clip is
/// what makes its ends follow the corner curve, so the strip itself needs no rounding and no
/// arithmetic about where the curve begins.
const ACCENT_WIDTH: f32 = 4.0;
/// The right margin. It matches the top one so the close control sits as far from the card's
/// right edge as it does from its top edge.
const RIGHT_INSET: f32 = TOP_INSET;
/// The top margin. It matches the bottom one so the block of content sits centred between the
/// card's two horizontal edges rather than riding high in it.
const TOP_INSET: f32 = BOTTOM_INSET;
/// The left margin. The urgency strip lives inside it, so content clears the strip and the
/// border together rather than each being measured from a different edge.
const LEFT_INSET: f32 = 12.0;
/// The bottom margin under a row of controls: the same as the top, so an action pill sits as
/// far from its edge as the close control does from its own.
const BOTTOM_INSET: f32 = 12.0;
/// The bottom margin under text.
///
/// Deeper than the top by exactly the half-leading the header row puts above its own text. The
/// sender is a 12 px run optically centred in a 24 px row, so the white space the eye reads
/// above it is the margin plus that leading; matching only the margins would leave the card
/// looking top-heavy even though the numbers agreed.
const TEXT_BOTTOM_INSET: f32 = BOTTOM_INSET + (HEADER_HEIGHT - HEADER_SIZE) * 0.5;
/// The icon slot is reserved whether or not an icon resolves, and the icon is centred inside it.
/// A card that shifted its text depending on icon availability would jitter as bitmaps arrive.
const ICON_SLOT: f32 = 32.0;
const ICON_SIZE: f32 = 24.0;
const ROW_GAP: f32 = 8.0;
const TEXT_INSET: f32 = LEFT_INSET + ICON_SLOT + ROW_GAP;

const DISMISS_SIZE: f32 = 24.0;
const DISMISS_BASELINE: f32 = 17.0;

/// Sender name and age. Small and quiet: it says who and when, and never competes with the
/// summary for attention.
pub(crate) const HEADER_SIZE: f32 = 12.0;
const HEADER_TOP: f32 = TOP_INSET;
/// The header is a row, not a line of text: the sender, the age and the close control share it
/// and share a centre. Its height is the tallest thing in it, which is the control.
const HEADER_HEIGHT: f32 = DISMISS_SIZE;
const HEADER_BASELINE: f32 = HEADER_TOP + 16.0;
/// The age reads at a glance without being read: its color is the urgency.
/// The narrowest the age may be squeezed before the sender's name has to give way instead.
const AGE_WIDTH: f32 = 44.0;
/// Between the sender and the age, drawn only when there is something on both sides of it.
const HEADER_SEPARATOR: &str = "\u{00b7}";
const SEPARATOR_WIDTH: f32 = 4.0;
const SEPARATOR_GAP: f32 = 5.0;
/// Gap, glyph, gap: what the separator costs the sender's slot.
const SEPARATOR_SPAN: f32 = SEPARATOR_GAP * 2.0 + SEPARATOR_WIDTH;

const SUMMARY_SIZE: f32 = 16.0;
const SUMMARY_TOP: f32 = HEADER_TOP + HEADER_HEIGHT + ROW_GAP;
const SUMMARY_HEIGHT: f32 = 22.0;
const SUMMARY_BASELINE: f32 = SUMMARY_TOP + 17.0;

/// What a collapsed card shows. Mail and chat clients send paragraphs, and one ellipsized line
/// hides almost all of them; two is enough to recognise the message without letting one sender
/// take over the screen.
pub(crate) const COLLAPSED_BODY_LINES: u16 = 2;
/// What an expanded card shows at most. Past this the body is ellipsized and stays ellipsized:
/// a notification is a summary of something, and a card taller than the output it is drawn on
/// could not be dismissed without scrolling to find its own close control.
pub(crate) const EXPANDED_BODY_LINES: u16 = 16;
/// One more than the cap, so a measurement that comes back full also answers "and there is more
/// past this" without a second pass.
pub(crate) const MEASURED_BODY_LINES: u16 = EXPANDED_BODY_LINES + 1;
pub(crate) const BODY_SIZE: f32 = 14.0;
const BODY_LINE_HEIGHT: f32 = 19.0;
const BODY_TOP: f32 = SUMMARY_TOP + SUMMARY_HEIGHT + ROW_GAP;
/// The first line's baseline, measured from the top of the body band.
const BODY_FIRST_BASELINE: f32 = 15.0;

/// The control that reveals the rest of a body, drawn only when there is a rest to reveal.
///
/// It sits at the end of the last visible line rather than on a row of its own, which is where
/// every reader has learnt to look for it. That is why the last line is drawn separately from
/// the ones above it: only that line gives up the width the control needs.
const DISCLOSURE_SIZE: f32 = 13.0;
const DISCLOSURE_WIDTH: f32 = 72.0;
/// Space between the truncated line and the control, so the ellipsis does not touch it.
const DISCLOSURE_GAP: f32 = 6.0;
const DISCLOSURE_SPAN: f32 = DISCLOSURE_WIDTH + DISCLOSURE_GAP;
const EXPAND_LABEL: &str = "Show more";
const COLLAPSE_LABEL: &str = "Show less";
const ACTION_HEIGHT: f32 = 24.0;
const ACTION_WIDTH: f32 = 96.0;
const ACTION_GAP: f32 = 6.0;
const ACTION_LABEL_BASELINE: f32 = 16.0;
const DISMISS_LABEL: &str = "\u{00d7}";
/// The specification's name for the action a click on the notification itself invokes. It is
/// never drawn as a button: the card *is* its button.
pub(crate) const DEFAULT_ACTION: &str = "default";

pub(crate) const LABEL_SIZE: f32 = 13.0;
pub(crate) const UNDERLINE_OFFSET: f32 = 18.0;
pub(crate) const UNDERLINE_HEIGHT: f32 = 1.0;

pub(crate) const CARD_BACKGROUND: Color = PALETTE.surface_raised;
/// The card's outline. It never varies: urgency is the strip's job and the age's, and an outline
/// that also changed would say the same thing a third time while looking like its own state.
pub(crate) const CARD_BORDER: Color = PALETTE.border_strong;
pub(crate) const HEADER_TEXT: Color = PALETTE.text_subtle;
pub(crate) const CONTROL_BACKGROUND: Color = PALETTE.surface;
pub(crate) const ACTION_BACKGROUND: Color = PALETTE.surface;
pub(crate) const TEXT_PRIMARY: Color = PALETTE.text;
/// The summary carries the theme's accent. It is the one line that says what happened, and the
/// only run on the card that is allowed to compete with the urgency strip for attention.
pub(crate) const SUMMARY_TEXT: Color = PALETTE.primary;
pub(crate) const TEXT_MUTED: Color = PALETTE.text_muted;
pub(crate) const ACCENT_LOW: Color = PALETTE.text_muted;
pub(crate) const ACCENT_NORMAL: Color = PALETTE.info;
pub(crate) const ACCENT_CRITICAL: Color = PALETTE.danger;

/// How many action buttons fit in the text column.
///
/// Derived rather than chosen: a button that does not fit is not drawn at all. The alternative
/// is a row that reaches past the column every other band respects, and a card whose right edge
/// depends on whether the sender happened to attach a third action.
pub(crate) const VISIBLE_ACTIONS: usize =
    ((body_width() + ACTION_GAP) / (ACTION_WIDTH + ACTION_GAP)) as usize;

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
    pub summary: &'a str,
    pub body: &'a str,
    pub actions: &'a [NotificationAction],
    pub links: &'a [BodyLink],
    pub urgency: Urgency,
    /// Whether an action can still be invoked. A closed, expired, or restored record cannot
    /// invoke one without emitting `ActionInvoked` after `NotificationClosed`, so its buttons
    /// are not drawn at all rather than drawn dead.
    pub actionable: bool,
    /// How many lines the body wraps onto at [`body_width`], measured by the host and capped at
    /// [`MEASURED_BODY_LINES`]. Zero for a body that draws nothing.
    pub body_lines: u16,
    /// Whether the reader asked to see the rest of the body.
    pub expanded: bool,
    /// Where the body's last drawn line ends, measured by the host at the card's own layout
    /// width. Zero means it was not measured, or that the line runs the full width anyway.
    pub body_end: f32,
}

impl<'a> CardRecord<'a> {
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

    fn has_default_action(&self) -> bool {
        self.actions
            .iter()
            .any(|action| action.key == DEFAULT_ACTION)
    }

    /// The width the body is laid out to, for its whole height.
    ///
    /// A truncated body gives up the control's room on *every* line, not only the last. Taking
    /// it from the last line alone would re-wrap that line at a different width from the ones
    /// above it, and the reader sees a line that changed shape for no reason they can name —
    /// and sees it change again every time the card is folded or unfolded.
    pub(crate) fn body_layout_width(&self) -> f32 {
        if self.is_truncated() {
            narrow_body_width()
        } else {
            body_width()
        }
    }

    /// Whether every line of the body is on screen. When something is still hidden the last
    /// line is ellipsized and therefore fills the column, so where it ends is already known.
    pub(crate) fn shows_whole_body(&self) -> bool {
        self.body_lines <= self.visible_body_lines()
    }

    /// How many body lines this card draws right now.
    pub(crate) fn visible_body_lines(&self) -> u16 {
        let budget = if self.expanded {
            EXPANDED_BODY_LINES
        } else {
            COLLAPSED_BODY_LINES
        };
        self.body_lines.min(budget)
    }

    /// Whether the body has more to show than the collapsed view fits. A card whose whole body
    /// already fits offers nothing to press: a control that only ever collapses what was never
    /// truncated is noise.
    pub(crate) fn is_truncated(&self) -> bool {
        self.body_lines > COLLAPSED_BODY_LINES
    }

    /// How many action buttons this card draws.
    pub(crate) fn visible_action_count(&self) -> usize {
        if self.actionable {
            self.button_actions().len().min(VISIBLE_ACTIONS)
        } else {
            0
        }
    }

    /// The height this card needs. Every host asks before placing it, which is what lets a card
    /// grow with its message instead of reserving room for the longest one it might hold.
    pub(crate) fn height(&self) -> f32 {
        let body = f32::from(self.visible_body_lines()) * BODY_LINE_HEIGHT;
        // The bottom margin answers to whatever the last band is: a control matches the control
        // at the top, text matches the text at the top.
        let (actions, bottom) = if self.visible_action_count() > 0 {
            (ROW_GAP + ACTION_HEIGHT, BOTTOM_INSET)
        } else {
            (0.0, TEXT_BOTTOM_INSET)
        };
        BODY_TOP + body + actions + bottom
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
    InvokeAction {
        key: String,
    },
    /// Resolving a body press to a link needs font metrics, which no pure layout owns.
    PressBody {
        offset: f32,
    },
    /// Reveal the rest of the body, or fold it back.
    ToggleExpanded,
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
    /// bitmaps arrive or fail. Spans the card's height; the icon centres inside it.
    pub icon_column: Rect,
    /// Every run of text is laid out to this column and to no other width. Its right edge is
    /// what keeps the header, the summary and the body from ending in three different places.
    pub text_column: Rect,
    /// What the close control takes out of the text column, separated from it by one gap.
    pub close_column: Rect,
    /// The sender, the age and the close control share this row, and therefore its centre.
    pub header_row: Rect,
    pub summary_row: Rect,
    /// As tall as the lines currently shown, which is what makes the card grow with its message.
    pub body_row: Rect,
    /// Absent when the record offers no actions. The one row that reaches past the close
    /// column, because it is the only one with nothing above it to clear.
    pub action_row: Option<Rect>,
}

impl CardLayout {
    pub(crate) fn new(x: f32, y: f32, record: &CardRecord<'_>) -> Self {
        let height = record.height();
        let bounds = Rect::new(x, y, CARD_WIDTH, height);
        let icon_column = Rect::new(x + LEFT_INSET, y, ICON_SLOT, height);
        let close_column = Rect::new(
            x + CARD_WIDTH - RIGHT_INSET - DISMISS_SIZE,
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
        let row = |top: f32, height: f32| Rect::new(text_left, y + top, text_column.width, height);
        let body_row = row(
            BODY_TOP,
            f32::from(record.visible_body_lines()) * BODY_LINE_HEIGHT,
        );
        Self {
            bounds,
            icon_column,
            text_column,
            close_column,
            header_row: row(HEADER_TOP, HEADER_HEIGHT),
            summary_row: row(SUMMARY_TOP, SUMMARY_HEIGHT),
            body_row,
            action_row: (record.visible_action_count() > 0).then(|| {
                Rect::new(
                    text_left,
                    body_row.y + body_row.height + ROW_GAP,
                    text_column.width,
                    ACTION_HEIGHT,
                )
            }),
        }
    }

    /// A square centred inside a box, for a control that is smaller than the slot holding it.
    fn centred(slot: Rect, size: f32) -> Rect {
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
    pub accent: RoundedRect,
    /// The host fills it with a bitmap or a glyph fallback.
    pub icon: Rect,
    pub dismiss: Rect,
    /// The show-more control, absent when the whole body already fits.
    pub disclosure: Option<Rect>,
    actions: [CardAction; VISIBLE_ACTIONS],
    action_count: usize,
}

impl Card {
    pub(crate) fn new(x: f32, y: f32, record: &CardRecord<'_>) -> Self {
        let layout = CardLayout::new(x, y, record);
        let accent = accent_color(record.urgency);
        let mut surface = RoundedRect::new(
            layout.bounds,
            CornerRadii::all(CARD_RADIUS),
            CARD_BACKGROUND,
        );
        surface.border = Some(Border {
            width: BORDER_WIDTH,
            color: CARD_BORDER,
        });
        // Square edges, cut to the card. The strip is a child of the card's content box, so it
        // starts where the outline ends and spans exactly what that box spans — nothing here
        // restates the card's radius or the width of its border.
        let content = surface.content_clip();
        let edge = RoundedRect::new(
            Rect::new(
                content.bounds.x,
                content.bounds.y,
                ACCENT_WIDTH,
                content.bounds.height,
            ),
            CornerRadii::all(0.0),
            accent,
        )
        .clipped(content);

        let empty = CardAction {
            index: 0,
            bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
        };
        let mut actions = [empty; VISIBLE_ACTIONS];
        let mut action_count = 0;
        if let Some(action_row) = layout.action_row {
            for (slot, index) in record
                .button_actions()
                .into_iter()
                .take(record.visible_action_count())
                .enumerate()
            {
                actions[slot] = CardAction {
                    index,
                    bounds: Rect::new(
                        action_row.x + slot as f32 * (ACTION_WIDTH + ACTION_GAP),
                        action_row.y,
                        ACTION_WIDTH,
                        action_row.height,
                    ),
                };
                action_count += 1;
            }
        }

        Self {
            surface,
            accent: edge,
            icon: CardLayout::centred(layout.icon_column, ICON_SIZE),
            // The close control is where its column crosses the header row, so it can only ever
            // share that row's centre.
            dismiss: CardLayout::centred(
                Rect::new(
                    layout.close_column.x,
                    layout.header_row.y,
                    layout.close_column.width,
                    layout.header_row.height,
                ),
                DISMISS_SIZE,
            ),
            disclosure: record.is_truncated().then(|| {
                // The control follows the text it belongs to. An ellipsized last line fills the
                // column, so its end is the column's end; a line that simply ran out is measured
                // and the control sits a gap past it, never further right than the column.
                let ends = if record.shows_whole_body() && record.body_end > 0.0 {
                    record.body_end
                } else {
                    record.body_layout_width()
                };
                let after = layout.text_column.x + ends + DISCLOSURE_GAP;
                let furthest = layout.text_column.x + layout.text_column.width - DISCLOSURE_WIDTH;
                Rect::new(
                    after.min(furthest),
                    layout.body_row.y + layout.body_row.height - BODY_LINE_HEIGHT,
                    DISCLOSURE_WIDTH,
                    BODY_LINE_HEIGHT,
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

    /// Resolves a press inside this card. Anywhere without a control is inert.
    pub(crate) fn hit(&self, x: f32, y: f32, record: &CardRecord<'_>) -> Option<CardIntent> {
        if self.dismiss.contains(x, y) {
            return Some(CardIntent::Dismiss);
        }
        for action in self.actions() {
            if action.bounds.contains(x, y) {
                return Some(CardIntent::InvokeAction {
                    key: record.actions[action.index].key.clone(),
                });
            }
        }
        if self
            .disclosure
            .is_some_and(|disclosure| disclosure.contains(x, y))
        {
            return Some(CardIntent::ToggleExpanded);
        }
        if self.layout.body_row.contains(x, y) && !record.links.is_empty() {
            return Some(CardIntent::PressBody {
                offset: x - self.layout.body_row.x,
            });
        }
        // Pressing the card itself invokes the default action, which is how the specification
        // says a notification is activated. Without one, the card stays inert.
        (self.layout.bounds.contains(x, y) && record.actionable && record.has_default_action())
            .then(|| CardIntent::InvokeAction {
                key: DEFAULT_ACTION.to_owned(),
            })
    }

    /// Appends this card's primitives, already scaled to physical pixels.
    pub(crate) fn compose<'a>(
        &self,
        record: &CardRecord<'a>,
        factor: f32,
        shapes: &mut Vec<RoundedRect>,
        text: &mut Vec<Text<'a>>,
    ) {
        shapes.push(self.surface.scaled(factor));
        shapes.push(self.accent.scaled(factor));
        shapes.push(
            RoundedRect::new(
                self.dismiss,
                CornerRadii::all(self.dismiss.width * 0.5),
                CONTROL_BACKGROUND,
            )
            .scaled(factor),
        );
        // Header: sender, a separator, then the age — set adjacently, the way the reference
        // design does it. The sender's drawn width arrives with the record because a card cannot
        // shape text itself, and it is clamped so a long name can never push the age off the
        // card; past the clamp the name ellipsizes instead.
        let header_width = body_width();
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
            HEADER_TEXT,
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
                HEADER_TEXT,
                SEPARATOR_WIDTH,
                TextAlignment::Start,
                factor,
            ));
        }
        text.push(label(
            record.age,
            (age_x, self.layout.bounds.y + HEADER_BASELINE),
            HEADER_SIZE,
            accent_color(record.urgency),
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
            SUMMARY_TEXT,
            body_width(),
            TextAlignment::Start,
            factor,
            FontWeight::Semibold,
        ));
        text.push(lines_label(
            record.body,
            (
                self.layout.bounds.x + TEXT_INSET,
                self.layout.bounds.y + BODY_TOP + BODY_FIRST_BASELINE,
            ),
            BODY_SIZE,
            TEXT_MUTED,
            record.body_layout_width(),
            TextAlignment::Start,
            factor,
            record.visible_body_lines(),
        ));
        text.push(label(
            DISMISS_LABEL,
            (self.dismiss.x, self.dismiss.y + DISMISS_BASELINE),
            LABEL_SIZE,
            TEXT_MUTED,
            self.dismiss.width,
            TextAlignment::Center,
            factor,
        ));
        // The control says what pressing it will do, not what the body currently is.
        if let Some(disclosure) = self.disclosure {
            text.push(label(
                if record.expanded {
                    COLLAPSE_LABEL
                } else {
                    EXPAND_LABEL
                },
                (disclosure.x, disclosure.y + BODY_FIRST_BASELINE),
                DISCLOSURE_SIZE,
                PALETTE.primary,
                disclosure.width,
                TextAlignment::Start,
                factor,
            ));
        }
        for action in self.actions() {
            shapes.push(
                // A pill, like every other control on the card: the radius is half the height,
                // so it stays a capsule whatever the button measures.
                RoundedRect::new(
                    action.bounds,
                    CornerRadii::all(action.bounds.height * 0.5),
                    ACTION_BACKGROUND,
                )
                .scaled(factor),
            );
            text.push(label(
                record.actions[action.index].label.as_str(),
                (action.bounds.x, action.bounds.y + ACTION_LABEL_BASELINE),
                LABEL_SIZE,
                TEXT_PRIMARY,
                action.bounds.width,
                TextAlignment::Center,
                factor,
            ));
        }
    }
}

/// The width the body line is constrained to. Measurement and drawing must agree on it, so the
/// runtime reuses this exact value when it shapes the same line to hit-test a hyperlink.
/// The width every run in the text column is laid out to.
///
/// The close control sets it, even for the lines that sit well below the control itself: a
/// summary allowed to run the full width while the header stops short of it leaves the column
/// with a ragged right edge, and the eye reads that as a mistake rather than as more room.
pub(crate) const fn body_width() -> f32 {
    content_width() - DISMISS_SIZE - ROW_GAP
}

/// The width a truncated body is laid out to: the column less the room its control needs.
/// Measurement and drawing must both use it, or the count would describe a paragraph that is
/// never rendered.
pub(crate) const fn narrow_body_width() -> f32 {
    body_width() - DISCLOSURE_SPAN
}

/// The card's full inner width, before the close control takes its share. Nothing is laid out
/// to it directly; it exists so [`body_width`] is a subtraction from one place.
const fn content_width() -> f32 {
    CARD_WIDTH - TEXT_INSET - RIGHT_INSET
}

pub(crate) const fn accent_color(urgency: Urgency) -> Color {
    match urgency {
        Urgency::Low => ACCENT_LOW,
        Urgency::Normal => ACCENT_NORMAL,
        Urgency::Critical => ACCENT_CRITICAL,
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::ui::TextOverflow;

    fn action(key: &str) -> NotificationAction {
        NotificationAction {
            key: key.to_owned(),
            label: format!("Label {key}"),
        }
    }

    fn record<'a>(actions: &'a [NotificationAction], links: &'a [BodyLink]) -> CardRecord<'a> {
        CardRecord {
            app_name: "Example App",
            age: "2m",
            app_name_width: 64.0,
            body_lines: COLLAPSED_BODY_LINES,
            expanded: false,
            body_end: 0.0,
            id: NotificationId::new(1).expect("nonzero identifier"),
            icon_name: "example",
            desktop_entry: "org.example.App",
            summary: "summary",
            body: "body",
            actions,
            links,
            urgency: Urgency::Normal,
            actionable: true,
        }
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
    fn the_body_gets_two_lines_and_everything_else_stays_on_one() {
        let actions = [action("a")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut shapes = Vec::new();
        let mut text = Vec::new();

        card.compose(&subject, 1.0, &mut shapes, &mut text);

        let lines = |content: &str| {
            text.iter()
                .find(|item| item.content == content)
                .and_then(|item| item.constraint)
                .map(|constraint| constraint.maximum_lines)
        };
        // Only the body may wrap: anything else would change a height hosts rely on being fixed.
        assert_eq!(lines("body"), Some(COLLAPSED_BODY_LINES));
        assert_eq!(lines("summary"), Some(1));
        assert_eq!(lines("Label a"), Some(1));
        assert_eq!(lines(DISMISS_LABEL), Some(1));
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

        let card = Card::new(16.0, 92.0, &record(&actions, &[]));

        assert_eq!(card.actions().len(), VISIBLE_ACTIONS);
        // Buttons align with the text, past the icon slot, and still clear the card's edge.
        let last = card.actions()[VISIBLE_ACTIONS - 1].bounds;
        assert_eq!(
            card.actions()[0].bounds.x,
            card.layout.bounds.x + TEXT_INSET
        );
        assert!(
            last.x + last.width <= card.layout.bounds.x + card.layout.bounds.width - RIGHT_INSET
        );
    }

    #[test]
    fn the_age_follows_the_sender_instead_of_sitting_at_a_fixed_column() {
        let compose = |app_name, width| {
            let mut subject = record(&[], &[]);
            subject.app_name = app_name;
            subject.app_name_width = width;
            let card = Card::new(16.0, 92.0, &subject);
            let mut text = Vec::new();
            card.compose(&subject, 1.0, &mut Vec::new(), &mut text);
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

    #[test]
    fn the_strip_fills_the_cards_content_box_and_never_covers_its_outline() {
        let card = Card::new(16.0, 92.0, &record(&[], &[]));
        let content = card.surface.content_clip();
        let strip = card.accent;

        // A plain bar with no rounding of its own: the clip is what makes its ends follow the
        // corner, so nothing here restates the card's radius.
        assert_eq!(strip.radii, CornerRadii::all(0.0));
        assert_eq!(strip.clip, Some(content));

        // It is a child of the content box — it starts where the outline ends and spans exactly
        // what that box spans, so the border stays visible all the way around.
        assert_eq!(strip.bounds.x, content.bounds.x);
        assert_eq!(strip.bounds.y, content.bounds.y);
        assert_eq!(strip.bounds.height, content.bounds.height);
        assert_eq!(strip.bounds.width, ACCENT_WIDTH);
        assert!(strip.bounds.x > card.layout.bounds.x);
        assert!(strip.bounds.y > card.layout.bounds.y);
        assert!(
            strip.bounds.y + strip.bounds.height < card.layout.bounds.y + card.layout.bounds.height
        );

        // The card itself is one plain shape, and the text clears the strip.
        assert_eq!(card.surface.bounds, card.layout.bounds);
        assert_eq!(card.surface.clip, None);
        assert!(LEFT_INSET > ACCENT_WIDTH);
    }

    #[test]
    fn the_header_row_shares_one_centre() {
        let subject = record(&[], &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut text = Vec::new();
        card.compose(&subject, 1.0, &mut Vec::new(), &mut text);
        let row_centre = card.layout.bounds.y + HEADER_TOP + HEADER_HEIGHT * 0.5;

        // The close control fills the row, so the row is exactly as tall as it is.
        assert_eq!(card.dismiss.height, HEADER_HEIGHT);
        assert_eq!(card.dismiss.y + card.dismiss.height * 0.5, row_centre);
        // Sender, age and control read as one line rather than three things at three heights.
        for content in ["Example App", HEADER_SEPARATOR, "2m"] {
            let baseline = text
                .iter()
                .find(|item| item.content == content)
                .map(|item| item.baseline.1)
                .expect("the run was composed");
            // A baseline sits below the optical centre by roughly a third of the size.
            assert!((baseline - row_centre - HEADER_SIZE * 0.33).abs() < 2.0);
        }
    }

    #[test]
    fn a_card_grows_with_its_message_and_stops_at_the_ceiling() {
        let actions = [action("a")];
        let sized = |lines, expanded| {
            let mut subject = record(&actions, &[]);
            subject.body_lines = lines;
            subject.expanded = expanded;
            subject
        };

        // A body that fits shows all of it and offers nothing to press.
        let short = sized(1, false);
        assert_eq!(short.visible_body_lines(), 1);
        assert!(!short.is_truncated());
        assert!(Card::new(0.0, 0.0, &short).disclosure.is_none());

        // A longer one is folded to the collapsed budget, and says so.
        let long = sized(9, false);
        assert_eq!(long.visible_body_lines(), COLLAPSED_BODY_LINES);
        assert!(long.is_truncated());
        assert!(Card::new(0.0, 0.0, &long).disclosure.is_some());
        assert!(long.height() > short.height());

        // Unfolding it shows the rest and makes the card taller by exactly those lines.
        let unfolded = sized(9, true);
        assert_eq!(unfolded.visible_body_lines(), 9);
        assert_eq!(
            unfolded.height() - long.height(),
            f32::from(9 - COLLAPSED_BODY_LINES) * BODY_LINE_HEIGHT
        );

        // Past the cap the body stops growing: a card taller than the output it is drawn on
        // could not be dismissed without scrolling to find its own close control.
        let huge = sized(MEASURED_BODY_LINES, true);
        assert_eq!(huge.visible_body_lines(), EXPANDED_BODY_LINES);
        assert_eq!(huge.height(), MAX_CARD_HEIGHT);
        assert!(huge.height() <= MAX_CARD_HEIGHT);

        // And the ceiling really is the worst case: nothing a record can say exceeds it.
        let mut every = sized(u16::MAX, true);
        every.actions = &actions;
        assert!(every.height() <= MAX_CARD_HEIGHT);
    }

    #[test]
    fn the_disclosure_shares_the_last_line_without_reflowing_it() {
        let mut subject = record(&[], &[]);
        subject.body = "one two three four five six seven eight nine ten";
        subject.body_lines = 6;
        let card = Card::new(16.0, 92.0, &subject);
        let control = card.disclosure.expect("a truncated body discloses");

        // Same line as the body's last one, at the far end of the full column.
        let last_line_top =
            card.layout.body_row.y + f32::from(subject.visible_body_lines() - 1) * BODY_LINE_HEIGHT;
        assert_eq!(control.y, last_line_top);
        assert_eq!(control.height, BODY_LINE_HEIGHT);
        assert_eq!(
            control.x + control.width,
            card.layout.bounds.x + TEXT_INSET + body_width()
        );
        // It costs the card no height at all.
        let mut untruncated = subject;
        untruncated.body_lines = COLLAPSED_BODY_LINES;
        assert_eq!(subject.height(), untruncated.height());

        let mut text = Vec::new();
        card.compose(&subject, 1.0, &mut Vec::new(), &mut text);
        let body = text
            .iter()
            .find(|item| item.content == subject.body)
            .expect("the body was composed");
        let constraint = body.constraint.expect("constrained");

        // One run, one width, for the body's whole height. Taking the control's room from the
        // last line alone would re-wrap that line narrower than the ones above it — a line that
        // visibly changes shape, and changes again on every fold and unfold.
        assert_eq!(constraint.maximum_width, narrow_body_width());
        assert_eq!(constraint.maximum_width, subject.body_layout_width());
        assert_eq!(constraint.maximum_lines, subject.visible_body_lines());
        assert_eq!(
            text.iter()
                .filter(|item| item.content == subject.body)
                .count(),
            1
        );
        // And the body stops a gap short of the control rather than under it.
        assert_eq!(
            card.layout.bounds.x + TEXT_INSET + constraint.maximum_width + DISCLOSURE_GAP,
            control.x
        );

        // Unfolding changes how many lines are drawn, never how wide they are, so nothing above
        // the last line moves.
        let mut open = subject;
        open.expanded = true;
        assert_eq!(open.body_layout_width(), subject.body_layout_width());
        assert!(open.visible_body_lines() > subject.visible_body_lines());
    }

    #[test]
    fn every_run_in_the_text_column_ends_at_the_same_edge() {
        let actions = [action("a"), action("b"), action("c")];
        let subject = record(&actions, &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut text = Vec::new();
        card.compose(&subject, 1.0, &mut Vec::new(), &mut text);
        let right = |content: &str| {
            text.iter()
                .find(|item| item.content == content)
                .map(|item| item.baseline.0 + item.constraint.expect("constrained").maximum_width)
                .expect("the run was composed")
        };

        // Sender, summary and body share one right edge. A summary running the full width while
        // the header stops short of the close control leaves the column visibly ragged.
        let edge = card.layout.bounds.x + TEXT_INSET + body_width();
        assert_eq!(right("summary"), edge);
        assert_eq!(right(subject.body), edge);
        // And that edge is the one the close control dictates, clear of it by a full gap.
        assert_eq!(edge + ROW_GAP, card.dismiss.x);
        assert!(edge < card.layout.bounds.x + CARD_WIDTH - RIGHT_INSET);

        // The buttons answer to the same edge as everything else: a row that reached past it
        // would be the only band on the card that did.
        let last = card.actions()[card.actions().len() - 1].bounds;
        assert!(last.x + last.width <= edge);
    }

    #[test]
    fn no_body_run_can_outgrow_the_height_the_card_reserved() {
        let mut subject = record(&[], &[]);
        subject.body = "one two three four five six seven eight nine ten eleven twelve";
        subject.body_lines = 9;
        let card = Card::new(16.0, 92.0, &subject);
        let mut text = Vec::new();
        card.compose(&subject, 1.0, &mut Vec::new(), &mut text);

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
        // The text column is the one every run is laid out to.
        assert_eq!(layout.text_column.width, body_width());

        // Controls sit centred in the box that owns them, so neither can drift on its own.
        assert_eq!(
            card.icon.x + card.icon.width * 0.5,
            layout.icon_column.x + layout.icon_column.width * 0.5
        );
        assert_eq!(
            card.icon.y + card.icon.height * 0.5,
            layout.bounds.y + layout.bounds.height * 0.5
        );
        assert_eq!(
            card.dismiss.x + card.dismiss.width * 0.5,
            layout.close_column.x + layout.close_column.width * 0.5
        );
        // The close control shares the header row's centre because it is placed from that row.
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

        // Header, summary, body and buttons are the text column, sliced. None of them can end
        // anywhere else, which is what the ragged right edge used to be.
        for row in [
            layout.header_row,
            layout.summary_row,
            layout.body_row,
            action_row,
        ] {
            assert_eq!(row.x, layout.text_column.x);
            assert_eq!(row.width, layout.text_column.width);
        }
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
        assert_eq!(card.actions().len(), VISIBLE_ACTIONS);
        assert!(subject.actions.len() > VISIBLE_ACTIONS);
        let last = card_last_action(&subject);
        assert!(last.x + last.width <= action_row.x + action_row.width);
        // And one more would not have fitted, which is what makes the count a fit and not a
        // number somebody picked.
        assert!(last.x + last.width + ACTION_GAP + ACTION_WIDTH > action_row.x + action_row.width);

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
    fn the_disclosure_follows_the_text_it_belongs_to() {
        let placed = |lines, expanded, end| {
            let mut subject = record(&[], &[]);
            subject.body = "one two three four five six seven eight";
            subject.body_lines = lines;
            subject.expanded = expanded;
            subject.body_end = end;
            let card = Card::new(16.0, 92.0, &subject);
            let control = card.disclosure.expect("a truncated body discloses");
            (
                control.x - (card.layout.text_column.x),
                card.layout.text_column.width,
            )
        };

        // Something still hidden means the last line was ellipsized, so it fills the column and
        // the control sits at the far end of it.
        let (folded, width) = placed(9, false, 0.0);
        assert_eq!(folded, width - DISCLOSURE_WIDTH);

        // Unfolded and complete, the last line simply ran out. The control follows it a gap
        // later instead of floating at a column edge the text never reached.
        let (after_short, _) = placed(4, true, 60.0);
        assert_eq!(after_short, 60.0 + DISCLOSURE_GAP);
        let (after_long, _) = placed(4, true, 150.0);
        assert!(after_long > after_short);

        // However long that line runs, the control never leaves the column.
        let (clamped, width) = placed(4, true, 10_000.0);
        assert_eq!(clamped, width - DISCLOSURE_WIDTH);

        // An unmeasured end falls back to the column, which is where it used to sit.
        let (unmeasured, width) = placed(4, true, 0.0);
        assert_eq!(unmeasured, width - DISCLOSURE_WIDTH);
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
        assert!(HEADER_TOP + HEADER_HEIGHT <= SUMMARY_TOP);
        assert!(SUMMARY_TOP + SUMMARY_HEIGHT <= BODY_TOP);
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
        // Text clears the accent strip, and the icon is centred against the whole card.
        assert!(TEXT_INSET > ACCENT_WIDTH);
        assert_eq!(
            card.icon.y + card.icon.height * 0.5,
            card.layout.bounds.y + card.layout.bounds.height * 0.5
        );
    }

    #[test]
    fn only_the_strip_and_the_age_carry_the_urgency() {
        let mut subject = record(&[], &[]);
        subject.urgency = Urgency::Critical;
        let critical = Card::new(16.0, 92.0, &subject);
        subject.urgency = Urgency::Normal;
        let normal = Card::new(16.0, 92.0, &subject);

        assert_eq!(critical.accent.fill, ACCENT_CRITICAL);
        assert_eq!(normal.accent.fill, ACCENT_NORMAL);
        // The outline says the same thing for every notification. One that also changed would
        // repeat the urgency a third time while reading like a state of its own.
        let outline = Some(Border {
            width: BORDER_WIDTH,
            color: CARD_BORDER,
        });
        assert_eq!(critical.surface.border, outline);
        assert_eq!(normal.surface.border, outline);
        // And the card's own fill never carries it either.
        assert_eq!(critical.surface.fill, CARD_BACKGROUND);
        assert_eq!(normal.surface.fill, CARD_BACKGROUND);
        assert_eq!(critical.accent.border, None);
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
            Some(CardIntent::PressBody { offset: 7.0 })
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

        card.compose(&subject, 1.0, &mut shapes, &mut text);

        // Surface, accent and dismiss, plus one button.
        assert_eq!(shapes.len(), 4);
        let contents: Vec<_> = text.iter().map(|item| item.content).collect();
        assert_eq!(
            contents,
            vec![
                "Example App",
                HEADER_SEPARATOR,
                "2m",
                "summary",
                "body",
                DISMISS_LABEL,
                "Label open"
            ]
        );
        // The age carries the urgency, and the summary is the only run drawn heavier.
        let styled = |content: &str| {
            text.iter()
                .find(|item| item.content == content)
                .map(|item| (item.style.color, item.style.weight))
                .expect("the run was composed")
        };
        assert_eq!(styled("2m").0, accent_color(subject.urgency));
        assert_eq!(styled("summary").1, FontWeight::Semibold);
        assert_eq!(styled("body").1, FontWeight::Medium);
        assert_eq!(styled("Example App").0, HEADER_TEXT);
    }

    #[test]
    fn composition_follows_the_scale_factor() {
        let subject = record(&[], &[]);
        let card = Card::new(16.0, 92.0, &subject);
        let mut plain = (Vec::new(), Vec::new());
        let mut scaled = (Vec::new(), Vec::new());

        card.compose(&subject, 1.0, &mut plain.0, &mut plain.1);
        card.compose(&subject, 2.0, &mut scaled.0, &mut scaled.1);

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
}
