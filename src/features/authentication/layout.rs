//! Logical hit regions. Text wrapping belongs to the Pango adapter, never character estimates.
use crate::shared::ui::{InputViewport, LineMetrics, Rect, field, modal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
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

    pub(crate) fn new(width: i32, height: i32) -> Option<Self> {
        Self::measured(width, height, 60.0, [80.0, 100.0])
    }

    /// Public text is measured by Pango before placement; no response bytes enter layout.
    pub(crate) fn measured(width: i32, height: i32, body: f32, buttons: [f32; 2]) -> Option<Self> {
        if width < 220 || height < 224 {
            return None;
        }
        let w = (width as f32 - modal::MARGIN * 2.0).min(480.0);
        // Only the gaps compress on short outputs; controls retain their shared sizes.
        let gap = if height < 320 { 4.0 } else { modal::GAP };
        let fixed = modal::PADDING * 2.0
            + modal::HEADING_HEIGHT
            + field::HEIGHT
            + modal::ANSWER_PILL.height
            + gap * 3.0;
        let h = (fixed + body).min(height as f32 - modal::MARGIN * 2.0);
        let x = (width as f32 - w) / 2.0;
        let y = (height as f32 - h) / 2.0;
        let left = x + modal::PADDING;
        let inner = w - modal::PADDING * 2.0;
        let button_y = y + h - modal::PADDING - modal::ANSWER_PILL.height;
        let response_y = button_y - gap - field::HEIGHT;
        let body_y = y + modal::PADDING + modal::HEADING_HEIGHT + gap;
        let factor = ((inner - gap) / (buttons[0] + buttons[1]).max(1.0)).min(1.0);
        let [cancel, proceed] = buttons.map(|width| width * factor);
        Some(Self {
            card: Rect::new(x, y, w, h),
            heading: Rect::new(left, y + modal::PADDING, inner, modal::TITLE_SIZE),
            identity: Rect::new(
                left,
                y + modal::PADDING + modal::HEADING_HEIGHT - modal::SUBTITLE_SIZE,
                inner,
                modal::SUBTITLE_SIZE,
            ),
            body: Rect::new(left, body_y, inner, response_y - gap - body_y),
            response: Rect::new(left, response_y, inner, field::HEIGHT),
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_outputs_keep_input_and_both_buttons_inside_card() {
        for (w, h) in [(220, 224), (320, 240), (1920, 1080)] {
            let l = Layout::new(w, h).unwrap();
            for r in [l.identity, l.body, l.response, l.cancel, l.proceed] {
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
    }

    #[test]
    fn measured_content_hugs_the_shared_field_and_trailing_answer_pills() {
        let short = Layout::measured(1920, 1080, 60.0, [74.0, 92.0]).unwrap();
        let long = Layout::measured(1920, 1080, 20000.0, [74.0, 92.0]).unwrap();
        assert!(short.card.height < 320.0);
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
}
