//! The one notification card, shared by the toast stack and the center.
//!
//! A card is placed by its host and composed here, so there is no second notification interface
//! to style or keep in sync. It varies only by record state — unread, actionable, resident —
//! never by which surface is drawing it.

use super::markup::BodyLink;
use super::model::{NotificationAction, NotificationId, Urgency};
use crate::theme::{Palette, Theme};

/// Every color below names a role; the shades themselves live in [`crate::theme`].
const PALETTE: Palette = Theme::DEFAULT.palette;

use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Rect, RoundedRect, Text, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};

pub(crate) const CARD_WIDTH: f32 = 388.0;
pub(crate) const CARD_HEIGHT: f32 = 120.0;
pub(crate) const CARD_GAP: f32 = 8.0;

const CARD_RADIUS: f32 = 12.0;
const ACCENT_WIDTH: f32 = 3.0;
const ICON_SIZE: f32 = 32.0;
const ICON_INSET: f32 = 14.0;
const ICON_GAP: f32 = 12.0;
/// Text starts past the icon, so the slot is reserved whether or not one resolves. A card that
/// shifted its text depending on icon availability would jitter as bitmaps arrive.
const TEXT_INSET: f32 = ICON_INSET + ICON_SIZE + ICON_GAP;
const DISMISS_SIZE: f32 = 24.0;
const DISMISS_INSET: f32 = 10.0;
const SUMMARY_SIZE: f32 = 15.0;
const SUMMARY_BASELINE: f32 = 30.0;
const BODY_TOP: f32 = 40.0;
/// Two lines of body text. Mail and chat clients send paragraphs, and a single ellipsized line
/// hides most of them. The height stays fixed so hosts can still place cards without measuring.
const BODY_LINES: u16 = 2;
const BODY_LINE_HEIGHT: f32 = 18.0;
const BODY_HEIGHT: f32 = BODY_LINE_HEIGHT * BODY_LINES as f32;
const BODY_BASELINE: f32 = 54.0;
const DISMISS_BASELINE: f32 = 17.0;
const ACTION_TOP: f32 = BODY_TOP + BODY_HEIGHT + 8.0;
const ACTION_HEIGHT: f32 = 24.0;
const ACTION_WIDTH: f32 = 96.0;
const ACTION_GAP: f32 = 6.0;
const ACTION_RADIUS: f32 = 6.0;
const ACTION_LABEL_BASELINE: f32 = 16.0;
const UNREAD_BORDER_WIDTH: f32 = 1.0;
const DISMISS_LABEL: &str = "\u{00d7}";
/// The specification's name for the action a click on the notification itself invokes. It is
/// never drawn as a button: the card *is* its button.
pub(crate) const DEFAULT_ACTION: &str = "default";

pub(crate) const LABEL_SIZE: f32 = 13.0;
pub(crate) const UNDERLINE_OFFSET: f32 = 18.0;
pub(crate) const UNDERLINE_HEIGHT: f32 = 1.0;

pub(crate) const CARD_BACKGROUND: Color = PALETTE.surface_raised;
pub(crate) const CONTROL_BACKGROUND: Color = PALETTE.surface;
pub(crate) const ACTION_BACKGROUND: Color = PALETTE.surface;
pub(crate) const TEXT_PRIMARY: Color = PALETTE.text;
pub(crate) const TEXT_MUTED: Color = PALETTE.text_muted;
pub(crate) const ACCENT_LOW: Color = PALETTE.text_muted;
pub(crate) const ACCENT_NORMAL: Color = PALETTE.info;
pub(crate) const ACCENT_CRITICAL: Color = PALETTE.danger;

/// How many action buttons fit on one card. Cards are a fixed height so that hosts can place
/// them without measuring, which means a record with more actions shows only the first few.
pub(crate) const VISIBLE_ACTIONS: usize = 3;

/// Everything a card draws, borrowed from whichever record its host holds. The center reads it
/// from history and the toast from the active records; the card cannot tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CardRecord<'a> {
    pub id: NotificationId,
    /// Identifies the sending application's icon. Either half may be empty.
    pub icon_name: &'a str,
    pub desktop_entry: &'a str,
    pub summary: &'a str,
    pub body: &'a str,
    pub actions: &'a [NotificationAction],
    pub links: &'a [BodyLink],
    pub urgency: Urgency,
    pub unread: bool,
    /// Whether an action can still be invoked. A closed, expired, or restored record cannot
    /// invoke one without emitting `ActionInvoked` after `NotificationClosed`, so its buttons
    /// are not drawn at all rather than drawn dead.
    pub actionable: bool,
}

impl CardRecord<'_> {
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
}

/// One placed card. Hosts choose the origin; everything inside it is decided here.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Card {
    pub bounds: Rect,
    pub surface: RoundedRect,
    pub accent: RoundedRect,
    /// Always reserved. The host fills it with a bitmap or a glyph fallback.
    pub icon: Rect,
    pub dismiss: Rect,
    pub body: Rect,
    pub actions: Vec<CardAction>,
}

impl Card {
    pub(crate) fn new(x: f32, y: f32, record: &CardRecord<'_>) -> Self {
        let bounds = Rect::new(x, y, CARD_WIDTH, CARD_HEIGHT);
        let accent = accent_color(record.urgency);
        let mut surface = RoundedRect::new(bounds, CornerRadii::all(CARD_RADIUS), CARD_BACKGROUND);
        if record.unread {
            surface.border = Some(Border {
                width: UNREAD_BORDER_WIDTH,
                color: accent,
            });
        }
        let buttons = record.button_actions();
        let visible_actions = if record.actionable {
            buttons.len().min(VISIBLE_ACTIONS)
        } else {
            0
        };
        Self {
            bounds,
            surface,
            accent: RoundedRect::new(
                Rect::new(x, y, ACCENT_WIDTH, CARD_HEIGHT),
                CornerRadii::all(ACCENT_WIDTH * 0.5),
                accent,
            ),
            icon: Rect::new(x + ICON_INSET, y + ICON_INSET, ICON_SIZE, ICON_SIZE),
            dismiss: Rect::new(
                x + CARD_WIDTH - DISMISS_INSET - DISMISS_SIZE,
                y + DISMISS_INSET,
                DISMISS_SIZE,
                DISMISS_SIZE,
            ),
            body: Rect::new(x + TEXT_INSET, y + BODY_TOP, body_width(), BODY_HEIGHT),
            actions: buttons
                .into_iter()
                .take(visible_actions)
                .enumerate()
                .map(|(slot, index)| CardAction {
                    index,
                    bounds: Rect::new(
                        x + TEXT_INSET + slot as f32 * (ACTION_WIDTH + ACTION_GAP),
                        y + ACTION_TOP,
                        ACTION_WIDTH,
                        ACTION_HEIGHT,
                    ),
                })
                .collect(),
        }
    }

    /// Resolves a press inside this card. Anywhere without a control is inert.
    pub(crate) fn hit(&self, x: f32, y: f32, record: &CardRecord<'_>) -> Option<CardIntent> {
        if self.dismiss.contains(x, y) {
            return Some(CardIntent::Dismiss);
        }
        for action in &self.actions {
            if action.bounds.contains(x, y) {
                return Some(CardIntent::InvokeAction {
                    key: record.actions[action.index].key.clone(),
                });
            }
        }
        if self.body.contains(x, y) && !record.links.is_empty() {
            return Some(CardIntent::PressBody {
                offset: x - self.body.x,
            });
        }
        // Pressing the card itself invokes the default action, which is how the specification
        // says a notification is activated. Without one, the card stays inert.
        (self.bounds.contains(x, y) && record.actionable && record.has_default_action()).then(
            || CardIntent::InvokeAction {
                key: DEFAULT_ACTION.to_owned(),
            },
        )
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
        text.push(label(
            record.summary,
            (self.bounds.x + TEXT_INSET, self.bounds.y + SUMMARY_BASELINE),
            SUMMARY_SIZE,
            TEXT_PRIMARY,
            body_width() - self.dismiss.width,
            TextAlignment::Start,
            factor,
        ));
        text.push(lines_label(
            record.body,
            (self.bounds.x + TEXT_INSET, self.bounds.y + BODY_BASELINE),
            LABEL_SIZE,
            TEXT_MUTED,
            body_width(),
            TextAlignment::Start,
            factor,
            BODY_LINES,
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
        for action in &self.actions {
            shapes.push(
                RoundedRect::new(
                    action.bounds,
                    CornerRadii::all(ACTION_RADIUS),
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
pub(crate) const fn body_width() -> f32 {
    CARD_WIDTH - TEXT_INSET * 2.0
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
    Text {
        content,
        baseline: (baseline.0 * factor, baseline.1 * factor),
        style: TextStyle::new(FontStack::UI, size * factor, color),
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

    fn action(key: &str) -> NotificationAction {
        NotificationAction {
            key: key.to_owned(),
            label: format!("Label {key}"),
        }
    }

    fn record<'a>(actions: &'a [NotificationAction], links: &'a [BodyLink]) -> CardRecord<'a> {
        CardRecord {
            id: NotificationId::new(1).expect("nonzero identifier"),
            icon_name: "example",
            desktop_entry: "org.example.App",
            summary: "summary",
            body: "body",
            actions,
            links,
            urgency: Urgency::Normal,
            unread: true,
            actionable: true,
        }
    }

    #[test]
    fn every_control_stays_inside_the_card() {
        let actions = [action("a"), action("b")];
        let card = Card::new(16.0, 92.0, &record(&actions, &[]));
        let bounds = card.bounds;

        for control in [card.dismiss, card.body, card.icon] {
            assert!(control.x >= bounds.x);
            assert!(control.x + control.width <= bounds.x + bounds.width);
            assert!(control.y >= bounds.y);
            assert!(control.y + control.height <= bounds.y + bounds.height);
        }
        for placed in &card.actions {
            assert!(placed.bounds.x >= bounds.x + TEXT_INSET);
            assert!(placed.bounds.y + placed.bounds.height <= bounds.y + bounds.height);
        }
        // The body band must not overlap the summary above it or the buttons below it.
        assert!(card.body.y > bounds.y + SUMMARY_BASELINE);
        assert!(card.body.y + card.body.height <= bounds.y + ACTION_TOP);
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
        assert_eq!(lines("body"), Some(BODY_LINES));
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
        assert_eq!(placed.body.x, bare.body.x);
        assert!(placed.body.x >= placed.icon.x + placed.icon.width);
    }

    #[test]
    fn a_card_is_placed_entirely_by_its_origin() {
        let here = Card::new(16.0, 92.0, &record(&[], &[]));
        let there = Card::new(16.0, 92.0 + CARD_HEIGHT + CARD_GAP, &record(&[], &[]));

        // Both hosts place the same card; only the origin differs.
        assert_eq!(there.bounds.width, here.bounds.width);
        assert_eq!(there.bounds.height, here.bounds.height);
        assert_eq!(
            there.dismiss.y - there.bounds.y,
            here.dismiss.y - here.bounds.y
        );
        assert_eq!(there.body.y - there.bounds.y, here.body.y - here.bounds.y);
    }

    #[test]
    fn a_record_that_can_no_longer_invoke_draws_no_buttons() {
        let actions = [action("a"), action("b")];
        let mut closed = record(&actions, &[]);
        closed.actionable = false;

        let card = Card::new(16.0, 92.0, &closed);

        // Better no button than a button that silently does nothing.
        assert!(card.actions.is_empty());
        assert_eq!(
            Card::new(16.0, 92.0, &record(&actions, &[])).actions.len(),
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

        assert_eq!(card.actions.len(), VISIBLE_ACTIONS);
        // Buttons align with the text, past the icon slot, and still clear the card's edge.
        let last = card.actions[VISIBLE_ACTIONS - 1].bounds;
        assert_eq!(card.actions[0].bounds.x, card.bounds.x + TEXT_INSET);
        assert!(last.x + last.width <= card.bounds.x + card.bounds.width - ICON_INSET);
    }

    #[test]
    fn unread_state_and_urgency_drive_the_accent() {
        let mut critical = record(&[], &[]);
        critical.urgency = Urgency::Critical;
        let unread = Card::new(16.0, 92.0, &critical);
        critical.unread = false;
        let read = Card::new(16.0, 92.0, &critical);

        assert_eq!(unread.accent.fill, ACCENT_CRITICAL);
        assert_eq!(
            unread.surface.border,
            Some(Border {
                width: UNREAD_BORDER_WIDTH,
                color: ACCENT_CRITICAL,
            })
        );
        assert_eq!(read.surface.border, None);
        assert_eq!(read.accent.fill, ACCENT_CRITICAL);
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
                card.actions[1].bounds.x + 1.0,
                card.actions[1].bounds.y + 1.0,
                &subject
            ),
            Some(CardIntent::InvokeAction {
                key: "archive".into()
            })
        );
        assert_eq!(
            card.hit(card.body.x + 7.0, card.body.y + 1.0, &subject),
            Some(CardIntent::PressBody { offset: 7.0 })
        );
        // Bare card surface is inert, and a body without links stays inert too.
        assert_eq!(
            card.hit(card.bounds.x + 1.0, card.bounds.y + 1.0, &subject),
            None
        );
        let linkless = record(&actions, &[]);
        assert_eq!(
            Card::new(16.0, 92.0, &linkless).hit(card.body.x + 7.0, card.body.y + 1.0, &linkless),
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
            vec!["summary", "body", DISMISS_LABEL, "Label open"]
        );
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
        assert_eq!(card.actions.len(), 1);
        assert_eq!(subject.actions[card.actions[0].index].key, "archive");

        // Pressing the card where no control sits activates it, which is how the specification
        // says a notification is invoked.
        let intent = card.hit(card.bounds.x + 4.0, card.bounds.y + 4.0, &subject);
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

        assert_eq!(card.actions.len(), 1);
        // Every other press still resolves, so inertness is about the card, not the controls.
        assert!(
            card.hit(card.bounds.x + 4.0, card.bounds.y + 4.0, &subject)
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
        let button = card.actions[0].bounds;
        assert_eq!(
            card.hit(button.x + 1.0, button.y + 1.0, &subject),
            Some(CardIntent::InvokeAction {
                key: "archive".to_owned()
            })
        );
        // The body resolves to its links, so a hyperlink is never swallowed by the card.
        assert!(matches!(
            card.hit(card.body.x + 1.0, card.body.y + 1.0, &subject),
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
        assert!(card.actions.is_empty());
        assert!(
            card.hit(card.bounds.x + 4.0, card.bounds.y + 4.0, &subject)
                .is_none()
        );
    }
}
