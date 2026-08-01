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

impl InputViewport {
    pub fn scroll_offset(self, caret_offset: f32, caret_width: f32) -> f32 {
        let visible_width = (self.clip_bounds.width - caret_width.max(0.0)).max(0.0);
        (caret_offset - visible_width).max(0.0)
    }

    pub fn caret_width(text_size: f32) -> f32 {
        (text_size * 0.08).max(1.0)
    }
}

/// Chooses the UTF-8 scalar boundary nearest to a horizontal text offset.
pub fn nearest_text_boundary(text: &str, x: f32, mut advance: impl FnMut(char) -> f32) -> usize {
    if !x.is_finite() || x <= 0.0 {
        return 0;
    }
    let mut boundary = 0;
    let mut offset = 0.0;
    for character in text.chars() {
        let next_boundary = boundary + character.len_utf8();
        let advance = advance(character);
        let next_offset = offset
            + if advance.is_finite() {
                advance.max(0.0)
            } else {
                0.0
            };
        if x < offset + (next_offset - offset) * 0.5 {
            return boundary;
        }
        boundary = next_boundary;
        offset = next_offset;
    }
    boundary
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

    #[test]
    fn nearest_boundary_uses_utf8_scalar_offsets() {
        let text = "a\u{e9}z";
        assert_eq!(nearest_text_boundary(text, 2.0, |_| 4.0), 1);
        assert_eq!(nearest_text_boundary(text, 100.0, |_| 4.0), text.len());
    }
}
