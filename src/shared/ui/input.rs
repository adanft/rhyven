use super::{LineMetrics, Rect, stable_baseline_in_box};

/// Caller-provided space reserved around editable text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputInsets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl InputInsets {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// Caller-owned bounds and insets used to derive editable text geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputLayout {
    pub bounds: Rect,
    pub insets: InputInsets,
}

impl InputLayout {
    pub const fn new(bounds: Rect, insets: InputInsets) -> Self {
        Self { bounds, insets }
    }

    pub fn text_bounds(self) -> Rect {
        Rect::new(
            self.bounds.x + self.insets.left,
            self.bounds.y + self.insets.top,
            (self.bounds.width - self.insets.left - self.insets.right).max(0.0),
            (self.bounds.height - self.insets.top - self.insets.bottom).max(0.0),
        )
    }

    /// Derives an editor viewport from stable, font-level line metrics.
    pub fn viewport(self, metrics: LineMetrics) -> InputViewport {
        let clip_bounds = self.text_bounds();
        let line_height = metrics.line_height.max(0.0);
        let baseline_y = stable_baseline_in_box(clip_bounds, metrics).round();
        let line_top = baseline_y - metrics.ascender;
        InputViewport {
            clip_bounds,
            line_bounds: Rect::new(clip_bounds.x, line_top, clip_bounds.width, line_height),
            baseline_y,
        }
    }
}

/// The viewport and line geometry for editable text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputViewport {
    pub clip_bounds: Rect,
    pub line_bounds: Rect,
    pub baseline_y: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_provided_insets_define_the_clipped_editable_bounds() {
        let layout = InputLayout::new(
            Rect::new(32.0, 302.0, 424.0, 42.0),
            InputInsets::new(20.0, 6.0, 32.0, 6.0),
        );
        let viewport = layout.viewport(LineMetrics {
            ascender: 11.0,
            descender: -3.0,
            line_height: 18.0,
        });
        assert_eq!(viewport.clip_bounds, Rect::new(52.0, 308.0, 372.0, 30.0));
        assert_eq!(viewport.line_bounds, Rect::new(52.0, 314.0, 372.0, 18.0));
        assert_eq!(viewport.baseline_y, 325.0);
    }
}
