//! Logical hit regions. Text wrapping belongs to the Pango adapter, never character estimates.
use crate::shared::ui::Rect;

pub(crate) struct Layout {
    pub card: Rect,
    pub identity: Rect,
    pub body: Rect,
    pub response: Rect,
    pub cancel: Rect,
    pub proceed: Rect,
}
impl Layout {
    pub(crate) fn new(width: i32, height: i32) -> Option<Self> {
        if width < 220 || height < 224 {
            return None;
        }
        let w = (width - 24).min(480) as f32;
        let h = (height - 24).min(540) as f32;
        let x = (width as f32 - w) / 2.0;
        let y = (height as f32 - h) / 2.0;
        Some(Self {
            card: Rect::new(x, y, w, h),
            identity: Rect::new(x + 12.0, y + 42.0, w - 24.0, 28.0),
            body: Rect::new(x + 12.0, y + 78.0, w - 24.0, h - 184.0),
            response: Rect::new(x + 12.0, y + h - 96.0, w - 24.0, 36.0),
            cancel: Rect::new(x + 12.0, y + h - 48.0, (w - 36.0) / 2.0, 36.0),
            proceed: Rect::new(
                x + 24.0 + (w - 36.0) / 2.0,
                y + h - 48.0,
                (w - 36.0) / 2.0,
                36.0,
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
}
