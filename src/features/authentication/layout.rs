//! Logical hit regions. Text wrapping belongs to the Pango adapter, never character estimates.
use crate::shared::ui::{InputViewport, LineMetrics, Rect, field, modal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Body,
    Above,
    Error,
    Identity,
    Response,
    Cancel,
    Continue,
}

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub card: Rect,
    pub heading: Rect,
    pub identity: Rect,
    pub body: Rect,
    pub above: Rect,
    pub error: Rect,
    pub response: Rect,
    pub cancel: Rect,
    pub proceed: Rect,
}
impl Layout {
    /// Shaped display-run X is logical and may name the far side of an ellipsis.
    pub(crate) fn response_caret(self, x: f32, metrics: LineMetrics) -> Rect {
        let viewport = self.response_viewport(metrics);
        let bounds = viewport.clip_bounds;
        let width = field::CARET_WIDTH.min(bounds.width);
        let top = viewport
            .line_bounds
            .y
            .max(bounds.y)
            .min(bounds.y + bounds.height);
        let bottom = (viewport.line_bounds.y + viewport.line_bounds.height)
            .min(bounds.y + bounds.height)
            .max(top);
        Rect::new(
            bounds.x + x.clamp(0.0, (bounds.width - width).max(0.0)),
            top,
            width,
            bottom - top,
        )
    }

    pub(crate) fn response_viewport(self, metrics: LineMetrics) -> InputViewport {
        field::Field::new(self.response, field::FieldLead::Plain).viewport(metrics)
    }

    /// The same presented geometry governs clicks and hover, independently of keyboard focus.
    pub(crate) fn control_at(
        self,
        x: i32,
        y: i32,
        editable: bool,
        identities: bool,
    ) -> Option<Control> {
        [
            (self.cancel, Control::Cancel, true),
            (self.proceed, Control::Continue, editable),
            (self.identity, Control::Identity, identities),
            (self.response, Control::Response, editable),
        ]
        .into_iter()
        .find_map(|(bounds, control, enabled)| {
            (enabled && bounds.contains(x as f32, y as f32)).then_some(control)
        })
    }

    #[cfg(test)]
    pub(crate) fn new(width: i32, height: i32) -> Option<Self> {
        Self::with_metrics(width, height, 20.0, [80.0, 100.0], true)
    }

    /// Provisional geometry for callers without measured public text yet.
    #[cfg(test)]
    pub(crate) fn with_metrics(
        width: i32,
        height: i32,
        line: f32,
        buttons: [f32; 2],
        identities: bool,
    ) -> Option<Self> {
        Self::content(
            width,
            height,
            line,
            buttons,
            identities,
            TextRows {
                body: 2,
                ..TextRows::default()
            },
        )
    }

    pub(crate) fn column_width(width: i32) -> f32 {
        (width as f32 - modal::MARGIN * 2.0).min(480.0) - modal::PADDING * 2.0
    }

    /// Only present blocks and the seams between them contribute to the preferred height.
    /// Under pressure each nonempty public region retains a readable line and scrolls.
    pub(crate) fn content(
        width: i32,
        height: i32,
        line: f32,
        buttons: [f32; 2],
        identities: bool,
        rows: TextRows,
    ) -> Option<Self> {
        let inner = Self::column_width(width);
        if !line.is_finite()
            || line <= 0.0
            || line > modal::ANSWER_PILL.height
            || buttons
                .iter()
                .any(|value| !value.is_finite() || *value <= 0.0)
            || buttons[0] + buttons[1] + modal::GAP > inner
        {
            return None;
        }
        let gap = modal::GAP;
        let mut shown = TextRows {
            body: usize::from(rows.body > 0),
            above: usize::from(rows.above > 0),
            error: usize::from(rows.error > 0),
        };
        let minimum = shown.total();
        let blocks = 3 + usize::from(identities) + minimum;
        let fixed = modal::PADDING * 2.0
            + line * (1.0 + usize::from(identities) as f32)
            + field::HEIGHT
            + modal::ANSWER_PILL.height
            + gap * (blocks - 1) as f32;
        let available = height as f32 - modal::MARGIN * 2.0 - fixed;
        if available < line * minimum as f32 {
            return None;
        }
        let wanted = rows.total();
        let capacity = ((available / line).floor() as usize).min(wanted);
        let mut remaining = capacity.saturating_sub(minimum);
        while remaining > 0 {
            for (shown, wanted) in [
                (&mut shown.body, rows.body),
                (&mut shown.above, rows.above),
                (&mut shown.error, rows.error),
            ] {
                if remaining > 0 && *shown < wanted {
                    *shown += 1;
                    remaining -= 1;
                }
            }
        }
        let h = fixed + shown.total() as f32 * line;
        let w = inner + modal::PADDING * 2.0;
        let x = (width as f32 - w) / 2.0;
        let y = (height as f32 - h) / 2.0;
        let left = x + modal::PADDING;
        let mut cursor = y + modal::PADDING;
        let mut first = true;
        let mut place = |size: f32| {
            if size > 0.0 && !first {
                cursor += gap;
            }
            let bounds = Rect::new(left, cursor, inner, size);
            if size > 0.0 {
                cursor += size;
                first = false;
            }
            bounds
        };
        let heading = place(line);
        let identity = place(if identities { line } else { 0.0 });
        let body = place(shown.body as f32 * line);
        let above = place(shown.above as f32 * line);
        let response = place(field::HEIGHT);
        let error = place(shown.error as f32 * line);
        let button_y = place(modal::ANSWER_PILL.height).y;
        let [cancel, proceed] = buttons;
        Some(Self {
            card: Rect::new(x, y, w, h),
            heading,
            identity,
            body,
            above,
            response,
            error,
            cancel: Rect::new(
                left + inner - proceed - gap - cancel,
                button_y,
                cancel,
                modal::ANSWER_PILL.height,
            ),
            proceed: Rect::new(
                left + inner - proceed,
                button_y,
                proceed,
                modal::ANSWER_PILL.height,
            ),
        })
    }
}

/// Counts for the dialog's three independently scrolling public text regions.
#[derive(Default, Clone, Copy)]
pub(crate) struct TextRows {
    pub(crate) body: usize,
    pub(crate) above: usize,
    pub(crate) error: usize,
}

impl TextRows {
    fn total(self) -> usize {
        self.body + self.above + self.error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_outputs_keep_input_and_both_buttons_inside_card() {
        for (w, h) in [(320, 360), (640, 480), (1920, 1080)] {
            let l = Layout::new(w, h).unwrap();
            for r in [
                l.identity, l.body, l.above, l.error, l.response, l.cancel, l.proceed,
            ] {
                assert!(r.x >= l.card.x && r.y >= l.card.y);
                assert!(r.x + r.width <= l.card.x + l.card.width + 0.01);
                assert!(r.y + r.height <= l.card.y + l.card.height + 0.01);
            }
            assert!(l.body.y + l.body.height <= l.response.y);
        }
    }
    #[test]
    fn unusable_outputs_are_refused_instead_of_hiding_controls() {
        assert!(Layout::new(100, 100).is_none());
        assert!(Layout::new(220, 224).is_none());
    }

    #[test]
    fn preferred_height_counts_only_present_content_and_shared_seams() {
        let line = 20.0;
        let short = Layout::content(
            640,
            900,
            line,
            [80.0, 100.0],
            false,
            TextRows {
                body: 2,
                ..TextRows::default()
            },
        )
        .unwrap();
        let expected = modal::PADDING * 2.0
            + line * 3.0
            + field::HEIGHT
            + modal::ANSWER_PILL.height
            + modal::GAP * 3.0;
        assert_eq!(short.card.height, expected);
        assert_eq!(short.above.height, 0.0);
        assert_eq!(short.error.height, 0.0);
        assert_eq!(short.identity.height, 0.0);
        for rows in [
            TextRows {
                body: 2,
                above: 1,
                error: 0,
            },
            TextRows {
                body: 2,
                above: 0,
                error: 1,
            },
        ] {
            let notice = Layout::content(640, 900, line, [80.0, 100.0], false, rows).unwrap();
            assert_eq!(notice.card.height, expected + line + modal::GAP);
        }
        let fits = (expected + modal::MARGIN * 2.0).ceil() as i32;
        assert!(fits < 360);
        assert_eq!(
            Layout::content(
                640,
                fits,
                line,
                [80.0, 100.0],
                false,
                TextRows {
                    body: 2,
                    ..TextRows::default()
                }
            )
            .unwrap()
            .card
            .height,
            expected
        );
    }

    #[test]
    fn long_content_uses_only_available_whole_rows_and_keeps_controls_reachable() {
        let layout = Layout::content(
            640,
            400,
            20.0,
            [80.0, 100.0],
            false,
            TextRows {
                body: 4097,
                above: 4097,
                error: 4097,
            },
        )
        .unwrap();
        assert!(layout.card.height <= 400.0 - modal::MARGIN * 2.0);
        for region in [layout.body, layout.above, layout.error] {
            assert!(region.height >= 20.0);
        }
        assert!(layout.response.y + layout.response.height <= layout.error.y);
        assert!(layout.error.y + layout.error.height <= layout.cancel.y);
        assert_eq!(
            layout.cancel.y + layout.cancel.height + modal::PADDING,
            layout.card.y + layout.card.height
        );
    }

    #[test]
    fn measured_content_hugs_the_shared_field_and_trailing_answer_pills() {
        let short = Layout::with_metrics(1920, 1080, 20.0, [74.0, 92.0], false).unwrap();
        let long = Layout::with_metrics(1920, 1080, 24.0, [74.0, 92.0], true).unwrap();
        assert!(long.card.height > short.card.height);
        assert_eq!(short.response.height, field::HEIGHT);
        assert_eq!(short.cancel.height, modal::ANSWER_PILL.height);
        assert_eq!(short.cancel.width, 74.0);
        assert_eq!(
            short.proceed.x - short.cancel.x - short.cancel.width,
            modal::GAP
        );
        assert_eq!(
            short.proceed.x + short.proceed.width,
            short.card.x + short.card.width - modal::PADDING
        );
        for layout in [short, long] {
            assert!(layout.body.y + layout.body.height <= layout.response.y);
            assert!(layout.response.y + layout.response.height <= layout.cancel.y);
            assert!(layout.card.y >= modal::MARGIN);
        }
    }

    #[test]
    fn measured_bands_reserve_readable_status_and_error_without_a_single_account_row() {
        for (width, height) in [(320, 360), (640, 480), (1920, 1080)] {
            for line in [20.0, 24.0, 28.0] {
                for identities in [false, true] {
                    let layout = Layout::content(
                        width,
                        height,
                        line,
                        [90.0, 112.0],
                        identities,
                        TextRows {
                            body: 20,
                            above: 20,
                            error: 20,
                        },
                    )
                    .unwrap();
                    assert_eq!(layout.identity.height > 0.0, identities);
                    assert!(layout.body.height >= line);
                    assert!(layout.above.height >= line);
                    assert!(layout.error.height >= line);
                    assert!(layout.body.y + layout.body.height <= layout.above.y);
                    assert!(layout.above.y + layout.above.height <= layout.response.y);
                    assert!(layout.response.y + layout.response.height <= layout.error.y);
                    assert!(layout.error.y + layout.error.height <= layout.cancel.y);
                }
            }
        }
        assert!(Layout::with_metrics(320, 360, 100.0, [90.0, 112.0], true).is_none());
        assert!(Layout::with_metrics(320, 360, 20.0, [190.0, 212.0], true).is_none());
    }
}
