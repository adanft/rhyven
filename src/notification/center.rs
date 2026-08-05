//! Pure notification-center layout, hit testing, and interaction intents.
//! It owns no storage, D-Bus signal, timer, or Wayland resource.

use super::model::{HistoryRecord, NotificationId, Urgency};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Rect, RoundedRect, Text, TextAlignment, TextConstraint,
    TextOverflow, TextStyle, ToggleSwitch,
};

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
const ROW_HEIGHT: f32 = 96.0;
const ROW_GAP: f32 = 8.0;
const ROW_RADIUS: f32 = 12.0;
const ACCENT_WIDTH: f32 = 3.0;
const DISMISS_SIZE: f32 = 24.0;
const DISMISS_INSET: f32 = 10.0;
const ACTION_TOP: f32 = 62.0;
const ACTION_HEIGHT: f32 = 24.0;
const ACTION_WIDTH: f32 = 96.0;
const ACTION_GAP: f32 = 6.0;
const ACTION_RADIUS: f32 = 6.0;
/// How many action buttons fit on one fixed-height row. Rows cannot grow without breaking
/// row-granular scrolling, so a record with more actions than this shows only the first few.
const VISIBLE_ACTIONS: usize = 3;

pub(crate) const PANEL_BACKGROUND: Color = Color::srgb8(24, 24, 32);
pub(crate) const PANEL_BORDER: Color = Color::srgb8(58, 58, 72);
pub(crate) const ROW_BACKGROUND: Color = Color::srgb8(30, 30, 38);
pub(crate) const CLEAR_BACKGROUND: Color = Color::srgb8(40, 40, 52);
pub(crate) const ACTION_BACKGROUND: Color = Color::srgb8(49, 50, 68);
pub(crate) const TEXT_PRIMARY: Color = Color::srgb8(245, 245, 250);
pub(crate) const TEXT_MUTED: Color = Color::srgb8(166, 173, 200);
pub(crate) const ACCENT_LOW: Color = Color::srgb8(166, 173, 200);
pub(crate) const ACCENT_NORMAL: Color = Color::srgb8(137, 180, 250);
pub(crate) const ACCENT_CRITICAL: Color = Color::srgb8(243, 139, 168);
const TOGGLE_ON_TRACK: Color = ACCENT_NORMAL;
const TOGGLE_OFF_TRACK: Color = Color::srgb8(49, 50, 68);
const TOGGLE_ON_THUMB: Color = Color::srgb8(24, 24, 37);
const TOGGLE_OFF_THUMB: Color = Color::srgb8(186, 194, 222);
const PANEL_BORDER_WIDTH: f32 = 1.0;
const UNREAD_BORDER_WIDTH: f32 = 1.0;

/// Baselines are measured down from the top of the box that owns each label, matching the
/// fixed-metric approach the toast stack already uses.
const TITLE_SIZE: f32 = 17.0;
const TITLE_BASELINE: f32 = 20.0;
pub(crate) const LABEL_SIZE: f32 = 13.0;
const LABEL_BASELINE: f32 = 18.0;
const EMPTY_BASELINE: f32 = 40.0;
const SUMMARY_SIZE: f32 = 15.0;
const SUMMARY_BASELINE: f32 = 30.0;
const BODY_BASELINE: f32 = 54.0;
const DISMISS_BASELINE: f32 = 17.0;
const ACTION_LABEL_BASELINE: f32 = 16.0;
/// The band the body line occupies, used to hit-test hyperlinks inside it.
const BODY_TOP: f32 = 40.0;
const BODY_HEIGHT: f32 = 20.0;
pub(crate) const BODY_UNDERLINE_OFFSET: f32 = 18.0;
pub(crate) const BODY_UNDERLINE_HEIGHT: f32 = 1.0;
const ROW_TEXT_INSET: f32 = 16.0;
const TITLE_LABEL: &str = "Notifications";
const CLEAR_LABEL: &str = "Clear";
const DND_LABEL: &str = "Do Not Disturb";
const EMPTY_LABEL: &str = "No notifications";
const DISMISS_LABEL: &str = "\u{00d7}";

/// Everything the center draws for one frame, already scaled to physical pixels.
/// Borrowing the history keeps record text out of this owned composition.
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
}

/// One action button placed on its row. `index` addresses the record's own action list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CenterAction {
    pub index: usize,
    pub bounds: Rect,
}

/// One fully visible history card. Partial rows never exist, so no clipping is required.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CenterRow {
    pub index: usize,
    pub id: NotificationId,
    pub unread: bool,
    pub card: RoundedRect,
    pub accent: RoundedRect,
    pub dismiss: Rect,
    pub actions: Vec<CenterAction>,
    /// The box the body line is laid out in. The runtime owns fonts, so only it can resolve a
    /// position inside this box to a byte offset.
    pub body: Rect,
}

/// Fixed-size center geometry in logical surface coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CenterLayout;

impl CenterLayout {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) fn panel(self) -> RoundedRect {
        let mut panel = RoundedRect::new(
            Rect::new(0.0, 0.0, PANEL_WIDTH as f32, PANEL_HEIGHT as f32),
            CornerRadii::all(PANEL_RADIUS),
            PANEL_BACKGROUND,
        );
        panel.border = Some(Border {
            width: PANEL_BORDER_WIDTH,
            color: PANEL_BORDER,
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

    pub(crate) fn clear_button(self) -> RoundedRect {
        RoundedRect::new(
            Rect::new(
                PANEL_WIDTH as f32 - OUTER_PADDING - CLEAR_WIDTH,
                OUTER_PADDING,
                CLEAR_WIDTH,
                HEADER_HEIGHT,
            ),
            CornerRadii::all(CLEAR_RADIUS),
            CLEAR_BACKGROUND,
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

    pub(crate) fn dnd_switch(self, enabled: bool) -> ToggleSwitch {
        ToggleSwitch::new(
            self.dnd_bounds(),
            enabled,
            TOGGLE_ON_TRACK,
            TOGGLE_OFF_TRACK,
            TOGGLE_ON_THUMB,
            TOGGLE_OFF_THUMB,
        )
    }

    /// The scrolling history region. Rows are laid out from its top edge.
    pub(crate) const fn viewport(self) -> Rect {
        let top = Self::DND_ROW_TOP + DND_ROW_HEIGHT + SECTION_GAP;
        Rect::new(
            OUTER_PADDING,
            top,
            PANEL_WIDTH as f32 - OUTER_PADDING * 2.0,
            PANEL_HEIGHT as f32 - top - OUTER_PADDING,
        )
    }

    /// Scrolling advances by whole rows, so every laid-out row is fully inside the viewport.
    pub(crate) const fn visible_row_capacity(self) -> usize {
        ((self.viewport().height + ROW_GAP) / (ROW_HEIGHT + ROW_GAP)) as usize
    }

    pub(crate) const fn max_scroll_rows(self, history_len: usize) -> usize {
        history_len.saturating_sub(self.visible_row_capacity())
    }

    pub(crate) const fn clamp_scroll_rows(self, scroll_rows: usize, history_len: usize) -> usize {
        let maximum = self.max_scroll_rows(history_len);
        if scroll_rows > maximum {
            maximum
        } else {
            scroll_rows
        }
    }

    pub(crate) fn scroll_by(
        self,
        scroll_rows: usize,
        delta_rows: i32,
        history_len: usize,
    ) -> usize {
        let moved = if delta_rows < 0 {
            scroll_rows.saturating_sub(delta_rows.unsigned_abs() as usize)
        } else {
            scroll_rows.saturating_add(delta_rows as usize)
        };
        self.clamp_scroll_rows(moved, history_len)
    }

    /// Builds only the visible window, so a full 500-record history stays bounded work.
    pub(crate) fn rows(self, history: &[HistoryRecord], scroll_rows: usize) -> Vec<CenterRow> {
        let viewport = self.viewport();
        let first = self.clamp_scroll_rows(scroll_rows, history.len());
        history
            .iter()
            .enumerate()
            .skip(first)
            .take(self.visible_row_capacity())
            .map(|(index, record)| {
                let bounds = Rect::new(
                    viewport.x,
                    viewport.y + (index - first) as f32 * (ROW_HEIGHT + ROW_GAP),
                    viewport.width,
                    ROW_HEIGHT,
                );
                let mut card =
                    RoundedRect::new(bounds, CornerRadii::all(ROW_RADIUS), ROW_BACKGROUND);
                if record.unread {
                    card.border = Some(Border {
                        width: UNREAD_BORDER_WIDTH,
                        color: accent_color(record.urgency),
                    });
                }
                CenterRow {
                    index,
                    id: record.id,
                    unread: record.unread,
                    card,
                    accent: RoundedRect::new(
                        Rect::new(bounds.x, bounds.y, ACCENT_WIDTH, ROW_HEIGHT),
                        CornerRadii::all(ACCENT_WIDTH * 0.5),
                        accent_color(record.urgency),
                    ),
                    dismiss: Rect::new(
                        bounds.x + bounds.width - DISMISS_INSET - DISMISS_SIZE,
                        bounds.y + DISMISS_INSET,
                        DISMISS_SIZE,
                        DISMISS_SIZE,
                    ),
                    body: Rect::new(
                        bounds.x + ROW_TEXT_INSET,
                        bounds.y + BODY_TOP,
                        body_width(bounds.width),
                        BODY_HEIGHT,
                    ),
                    actions: (0..record.actions.len().min(VISIBLE_ACTIONS))
                        .map(|slot| CenterAction {
                            index: slot,
                            bounds: Rect::new(
                                bounds.x
                                    + ROW_TEXT_INSET
                                    + slot as f32 * (ACTION_WIDTH + ACTION_GAP),
                                bounds.y + ACTION_TOP,
                                ACTION_WIDTH,
                                ACTION_HEIGHT,
                            ),
                        })
                        .collect(),
                }
            })
            .collect()
    }

    /// Composes one frame. It reads state and produces primitives; it decides no policy.
    pub(crate) fn scene<'a>(
        self,
        history: &'a [HistoryRecord],
        dnd_enabled: bool,
        scroll_rows: usize,
        factor: f32,
    ) -> CenterScene<'a> {
        let rows = self.rows(history, scroll_rows);
        let switch = self.dnd_switch(dnd_enabled);
        let mut shapes = Vec::with_capacity(4 + rows.len() * 3);
        shapes.push(self.panel().scaled(factor));
        shapes.push(self.clear_button().scaled(factor));
        shapes.push(switch.track.scaled(factor));
        shapes.push(switch.thumb.scaled(factor));

        let title = self.title();
        let clear = self.clear_button().bounds;
        let dnd = self.dnd_label();
        let viewport = self.viewport();
        let mut text = Vec::with_capacity(4 + rows.len() * 3);
        text.push(label(
            TITLE_LABEL,
            (title.x, title.y + TITLE_BASELINE),
            TITLE_SIZE,
            TEXT_PRIMARY,
            title.width,
            TextAlignment::Start,
            factor,
        ));
        text.push(label(
            CLEAR_LABEL,
            (clear.x, clear.y + LABEL_BASELINE),
            LABEL_SIZE,
            TEXT_PRIMARY,
            clear.width,
            TextAlignment::Center,
            factor,
        ));
        text.push(label(
            DND_LABEL,
            (dnd.x, dnd.y + LABEL_BASELINE),
            LABEL_SIZE,
            TEXT_MUTED,
            dnd.width,
            TextAlignment::Start,
            factor,
        ));
        if rows.is_empty() {
            text.push(label(
                EMPTY_LABEL,
                (viewport.x, viewport.y + EMPTY_BASELINE),
                LABEL_SIZE,
                TEXT_MUTED,
                viewport.width,
                TextAlignment::Center,
                factor,
            ));
        }

        for row in &rows {
            let record = &history[row.index];
            let bounds = row.card.bounds;
            shapes.push(row.card.scaled(factor));
            shapes.push(row.accent.scaled(factor));
            shapes.push(
                RoundedRect::new(
                    row.dismiss,
                    CornerRadii::all(row.dismiss.width * 0.5),
                    CLEAR_BACKGROUND,
                )
                .scaled(factor),
            );
            text.push(label(
                record.summary.as_str(),
                (bounds.x + ROW_TEXT_INSET, bounds.y + SUMMARY_BASELINE),
                SUMMARY_SIZE,
                TEXT_PRIMARY,
                bounds.width - ROW_TEXT_INSET * 2.0 - row.dismiss.width,
                TextAlignment::Start,
                factor,
            ));
            text.push(label(
                record.body.as_str(),
                (bounds.x + ROW_TEXT_INSET, bounds.y + BODY_BASELINE),
                LABEL_SIZE,
                TEXT_MUTED,
                body_width(bounds.width),
                TextAlignment::Start,
                factor,
            ));
            for action in &row.actions {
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
            text.push(label(
                DISMISS_LABEL,
                (row.dismiss.x, row.dismiss.y + DISMISS_BASELINE),
                LABEL_SIZE,
                TEXT_MUTED,
                row.dismiss.width,
                TextAlignment::Center,
                factor,
            ));
        }

        CenterScene { shapes, text }
    }

    /// Resolves a pointer press. A card body without a dismiss target is intentionally inert.
    pub(crate) fn hit(
        self,
        x: f32,
        y: f32,
        history: &[HistoryRecord],
        scroll_rows: usize,
    ) -> Option<CenterIntent> {
        if self.clear_button().bounds.contains(x, y) {
            return Some(CenterIntent::ClearHistory);
        }
        if self.dnd_bounds().contains(x, y) {
            return Some(CenterIntent::ToggleDoNotDisturb);
        }
        for row in self.rows(history, scroll_rows) {
            if row.dismiss.contains(x, y) {
                return Some(CenterIntent::Dismiss(row.id));
            }
            for action in &row.actions {
                if action.bounds.contains(x, y) {
                    return Some(CenterIntent::InvokeAction {
                        id: row.id,
                        key: history[row.index].actions[action.index].key.clone(),
                    });
                }
            }
            if row.body.contains(x, y) && !history[row.index].body_links.is_empty() {
                return Some(CenterIntent::PressBody {
                    index: row.index,
                    offset: x - row.body.x,
                });
            }
        }
        None
    }

    /// The width the body line is constrained to, which the runtime must reuse when it shapes
    /// the same line for measurement.
    pub(crate) fn body_width(self) -> f32 {
        body_width(self.viewport().width)
    }

    const DND_ROW_TOP: f32 = OUTER_PADDING + HEADER_HEIGHT + SECTION_GAP;
}

const fn body_width(row_width: f32) -> f32 {
    row_width - ROW_TEXT_INSET * 2.0
}

/// One scaled single-line label positioned by its logical baseline.
fn label(
    content: &str,
    baseline: (f32, f32),
    size: f32,
    color: Color,
    maximum_width: f32,
    alignment: TextAlignment,
    factor: f32,
) -> Text<'_> {
    Text {
        content,
        baseline: (baseline.0 * factor, baseline.1 * factor),
        style: TextStyle::new(FontStack::UI, size * factor, color),
        constraint: Some(TextConstraint {
            maximum_width: (maximum_width * factor).max(0.0),
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
    }
}

const fn accent_color(urgency: Urgency) -> Color {
    match urgency {
        Urgency::Low => ACCENT_LOW,
        Urgency::Normal => ACCENT_NORMAL,
        Urgency::Critical => ACCENT_CRITICAL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notification::model::NotificationAction;

    fn with_actions(count: usize, labels: &[&str]) -> Vec<HistoryRecord> {
        let mut records = history(count);
        for record in &mut records {
            record.actions = labels
                .iter()
                .map(|label| NotificationAction {
                    key: label.to_lowercase(),
                    label: (*label).to_owned(),
                })
                .collect();
        }
        records
    }

    fn history(count: usize) -> Vec<HistoryRecord> {
        (1..=count)
            .rev()
            .map(|index| HistoryRecord {
                id: NotificationId::new(index as u32).expect("nonzero identifier"),
                summary: format!("summary {index}"),
                body: format!("body {index}"),
                actions: Vec::new(),
                body_links: Vec::new(),
                urgency: Urgency::Normal,
                unread: true,
            })
            .collect()
    }

    #[test]
    fn panel_uses_the_decided_center_size_and_stacked_header() {
        let layout = CenterLayout::new();

        assert_eq!(layout.panel().bounds, Rect::new(0.0, 0.0, 420.0, 640.0));
        assert_eq!(layout.title(), Rect::new(16.0, 16.0, 304.0, 28.0));
        assert_eq!(
            layout.clear_button().bounds,
            Rect::new(332.0, 16.0, 72.0, 28.0)
        );
        assert_eq!(layout.dnd_label(), Rect::new(16.0, 56.0, 340.0, 24.0));
        assert_eq!(layout.dnd_bounds(), Rect::new(368.0, 58.0, 36.0, 20.0));
        assert_eq!(layout.viewport(), Rect::new(16.0, 92.0, 388.0, 532.0));
    }

    #[test]
    fn every_laid_out_row_stays_fully_inside_the_viewport() {
        let layout = CenterLayout::new();
        let viewport = layout.viewport();
        let rows = layout.rows(&history(40), 0);

        assert_eq!(rows.len(), layout.visible_row_capacity());
        assert_eq!(rows.len(), 5);
        for row in &rows {
            assert!(row.card.bounds.y >= viewport.y);
            assert!(row.card.bounds.y + row.card.bounds.height <= viewport.y + viewport.height);
            assert!(viewport.contains(row.dismiss.x, row.dismiss.y));
        }
        assert_eq!(
            rows[1].card.bounds.y - (rows[0].card.bounds.y + rows[0].card.bounds.height),
            ROW_GAP
        );
    }

    #[test]
    fn rows_follow_the_newest_first_history_order_from_the_scroll_offset() {
        let layout = CenterLayout::new();
        let history = history(8);

        let rows = layout.rows(&history, 2);

        assert_eq!(
            rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            history[2..7]
                .iter()
                .map(|record| record.id)
                .collect::<Vec<_>>()
        );
        assert_eq!(rows[0].index, 2);
        assert_eq!(rows[0].card.bounds.y, layout.viewport().y);
    }

    #[test]
    fn scrolling_is_bounded_by_the_last_full_page() {
        let layout = CenterLayout::new();

        assert_eq!(layout.max_scroll_rows(3), 0);
        assert_eq!(layout.max_scroll_rows(8), 3);
        assert_eq!(layout.scroll_by(0, -4, 8), 0);
        assert_eq!(layout.scroll_by(1, 9, 8), 3);
        assert_eq!(layout.scroll_by(3, 1, 8), 3);
        assert_eq!(layout.rows(&history(8), 99).len(), 5);
        assert_eq!(layout.rows(&history(8), 99)[0].index, 3);
    }

    #[test]
    fn header_controls_resolve_their_own_intents() {
        let layout = CenterLayout::new();
        let history = history(3);
        let clear = layout.clear_button().bounds;
        let toggle = layout.dnd_bounds();

        assert_eq!(
            layout.hit(clear.x + 1.0, clear.y + 1.0, &history, 0),
            Some(CenterIntent::ClearHistory)
        );
        assert_eq!(
            layout.hit(toggle.x + 1.0, toggle.y + 1.0, &history, 0),
            Some(CenterIntent::ToggleDoNotDisturb)
        );
        assert_eq!(
            layout.hit(layout.title().x, layout.title().y, &history, 0),
            None
        );
    }

    #[test]
    fn action_buttons_sit_below_the_body_aligned_to_the_left_edge() {
        let layout = CenterLayout::new();
        let history = with_actions(1, &["Open", "Archive"]);

        let row = layout.rows(&history, 0).remove(0);
        let card = row.card.bounds;

        assert_eq!(row.actions.len(), 2);
        // Below the body baseline, inside the card, and flush with the text inset.
        assert_eq!(row.actions[0].bounds.x, card.x + ROW_TEXT_INSET);
        assert!(row.actions[0].bounds.y > card.y + BODY_BASELINE);
        assert!(row.actions[1].bounds.y + row.actions[1].bounds.height <= card.y + card.height);
        assert_eq!(row.actions[0].bounds.y, row.actions[1].bounds.y);
        assert_eq!(
            row.actions[1].bounds.x - (row.actions[0].bounds.x + row.actions[0].bounds.width),
            ACTION_GAP
        );
        // Buttons must not run under the dismiss control.
        assert!(
            row.actions[row.actions.len() - 1].bounds.x
                + row.actions[row.actions.len() - 1].bounds.width
                <= card.x + card.width - ROW_TEXT_INSET
        );
    }

    #[test]
    fn a_row_shows_only_the_actions_that_fit_on_it() {
        let layout = CenterLayout::new();
        let history = with_actions(1, &["A", "B", "C", "D", "E"]);

        let row = layout.rows(&history, 0).remove(0);

        assert_eq!(row.actions.len(), VISIBLE_ACTIONS);
        let last = row.actions[VISIBLE_ACTIONS - 1].bounds;
        assert!(last.x + last.width <= row.card.bounds.x + row.card.bounds.width);
        assert!(layout.rows(&with_actions(1, &[]), 0)[0].actions.is_empty());
    }

    fn with_link(text: &str, target: &str) -> Vec<HistoryRecord> {
        let mut records = history(1);
        let start = records[0]
            .body
            .find(text)
            .expect("link text is in the body");
        records[0].body_links = vec![crate::notification::markup::BodyLink {
            range: start..start + text.len(),
            target: target.to_owned(),
        }];
        records
    }

    #[test]
    fn a_body_press_is_located_but_left_for_the_runtime_to_resolve() {
        let layout = CenterLayout::new();
        let history = with_link("body", "https://example.com");
        let row = layout.rows(&history, 0).remove(0);
        let body = row.body;

        // The layout reports where inside the line the press landed; only the runtime owns the
        // font metrics that turn that into a byte offset.
        assert_eq!(
            layout.hit(body.x + 12.0, body.y + 1.0, &history, 0),
            Some(CenterIntent::PressBody {
                index: 0,
                offset: 12.0,
            })
        );
        assert_eq!(row.body.x, row.card.bounds.x + ROW_TEXT_INSET);
        assert_eq!(row.body.width, layout.body_width());
    }

    #[test]
    fn a_body_without_links_stays_inert() {
        let layout = CenterLayout::new();
        let plain = history(1);
        let body = layout.rows(&plain, 0)[0].body;

        assert_eq!(layout.hit(body.x + 12.0, body.y + 1.0, &plain, 0), None);
    }

    #[test]
    fn the_body_band_never_reaches_the_action_row_or_the_summary() {
        let layout = CenterLayout::new();
        let history = with_link("body", "https://example.com");
        let row = layout.rows(&history, 0).remove(0);
        let card = row.card.bounds;

        assert!(row.body.y > card.y + SUMMARY_BASELINE);
        assert!(row.body.y + row.body.height <= card.y + ACTION_TOP);
    }

    #[test]
    fn pressing_an_action_button_names_the_action_it_invokes() {
        let layout = CenterLayout::new();
        let history = with_actions(1, &["Open", "Archive"]);
        let row = layout.rows(&history, 0).remove(0);
        let second = row.actions[1].bounds;

        assert_eq!(
            layout.hit(second.x + 1.0, second.y + 1.0, &history, 0),
            Some(CenterIntent::InvokeAction {
                id: row.id,
                key: "archive".into(),
            })
        );
        // The space beside the buttons stays inert.
        let beside = row.actions[1].bounds.x + row.actions[1].bounds.width + 2.0;
        assert_eq!(layout.hit(beside, second.y + 1.0, &history, 0), None);
    }

    #[test]
    fn each_action_adds_its_own_button_and_label_to_the_scene() {
        let layout = CenterLayout::new();
        let history = with_actions(1, &["Open", "Archive"]);

        let scene = layout.scene(&history, false, 0, 1.0);

        assert_eq!(scene.shapes.len(), 4 + 3 + 2);
        assert!(contents(&scene).contains(&"Open"));
        assert!(contents(&scene).contains(&"Archive"));
    }

    #[test]
    fn only_the_dismiss_control_closes_its_own_row() {
        let layout = CenterLayout::new();
        let history = history(3);
        let rows = layout.rows(&history, 0);
        let dismiss = rows[1].dismiss;

        assert_eq!(
            layout.hit(dismiss.x + 1.0, dismiss.y + 1.0, &history, 0),
            Some(CenterIntent::Dismiss(rows[1].id))
        );
        assert_eq!(
            layout.hit(
                rows[1].card.bounds.x + 1.0,
                rows[1].card.bounds.y + 1.0,
                &history,
                0
            ),
            None
        );
    }

    #[test]
    fn empty_history_lays_out_no_rows_and_keeps_its_header_controls() {
        let layout = CenterLayout::new();
        let clear = layout.clear_button().bounds;

        assert!(layout.rows(&[], 0).is_empty());
        assert_eq!(layout.max_scroll_rows(0), 0);
        assert_eq!(
            layout.hit(clear.x + 1.0, clear.y + 1.0, &[], 0),
            Some(CenterIntent::ClearHistory)
        );
    }

    fn contents<'a>(scene: &CenterScene<'a>) -> Vec<&'a str> {
        scene.text.iter().map(|text| text.content).collect()
    }

    #[test]
    fn an_empty_center_draws_its_header_and_an_empty_state_instead_of_rows() {
        let scene = CenterLayout::new().scene(&[], false, 0, 1.0);

        assert_eq!(
            contents(&scene),
            vec![TITLE_LABEL, CLEAR_LABEL, DND_LABEL, EMPTY_LABEL]
        );
        assert_eq!(scene.shapes.len(), 4);
    }

    #[test]
    fn each_row_contributes_its_own_shapes_and_record_text() {
        let history = history(2);

        let scene = CenterLayout::new().scene(&history, false, 0, 1.0);

        assert_eq!(
            contents(&scene),
            vec![
                TITLE_LABEL,
                CLEAR_LABEL,
                DND_LABEL,
                "summary 2",
                "body 2",
                DISMISS_LABEL,
                "summary 1",
                "body 1",
                DISMISS_LABEL,
            ]
        );
        assert_eq!(scene.shapes.len(), 4 + 2 * 3);
        assert!(!contents(&scene).contains(&EMPTY_LABEL));
    }

    #[test]
    fn the_scene_shows_only_the_scrolled_window_of_a_long_history() {
        let history = history(40);
        let layout = CenterLayout::new();

        let scene = layout.scene(&history, false, 10, 1.0);

        assert_eq!(scene.shapes.len(), 4 + layout.visible_row_capacity() * 3);
        assert!(contents(&scene).contains(&"summary 30"));
        assert!(!contents(&scene).contains(&"summary 40"));
    }

    #[test]
    fn the_dnd_switch_reflects_state_and_the_scene_follows_the_scale_factor() {
        let layout = CenterLayout::new();

        let off = layout.scene(&[], false, 0, 1.0);
        let on = layout.scene(&[], true, 0, 1.0);
        let scaled = layout.scene(&[], false, 0, 2.0);

        assert_ne!(off.shapes[2].fill, on.shapes[2].fill);
        assert_ne!(off.shapes[3].bounds.x, on.shapes[3].bounds.x);
        assert_eq!(
            scaled.shapes[0].bounds.width,
            off.shapes[0].bounds.width * 2.0
        );
        assert_eq!(scaled.text[0].baseline.1, off.text[0].baseline.1 * 2.0);
        assert_eq!(scaled.text[0].style.size, off.text[0].style.size * 2.0);
    }

    #[test]
    fn urgency_and_unread_state_drive_the_card_accent() {
        let layout = CenterLayout::new();
        let mut history = history(2);
        history[0].urgency = Urgency::Critical;
        history[1].urgency = Urgency::Low;
        history[1].unread = false;

        let rows = layout.rows(&history, 0);

        assert_eq!(rows[0].accent.fill, ACCENT_CRITICAL);
        assert_eq!(
            rows[0].card.border,
            Some(Border {
                width: UNREAD_BORDER_WIDTH,
                color: ACCENT_CRITICAL,
            })
        );
        assert_eq!(rows[1].accent.fill, ACCENT_LOW);
        assert_eq!(rows[1].card.border, None);
    }
}
