use super::{Border, CornerRadii, LineMetrics, Rect, RoundedRect, theme};

/// Renderer-independent display state for the search text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchDisplay<'a> {
    pub text: &'a str,
    pub cursor: usize,
    pub placeholder: bool,
}

/// The viewport and line geometry for editable text inside a search input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorViewport {
    /// The complete region that accepts editable text pixels.
    pub clip_bounds: Rect,
    /// FreeType-derived line used for selection and caret geometry.
    pub line_bounds: Rect,
    /// Text baseline positioned to vertically center the face's line height.
    pub baseline_y: f32,
}

impl EditorViewport {
    /// Returns the leftward content offset that makes a caret visible.
    ///
    /// `caret_offset` is measured from `clip_bounds.x`; all inputs must use the
    /// same coordinate system. This stateless rule lets cursor movement return
    /// to the start naturally instead of retaining stale scroll state.
    pub fn scroll_offset(self, caret_offset: f32, caret_width: f32) -> f32 {
        let visible_width = (self.clip_bounds.width - caret_width.max(0.0)).max(0.0);
        (caret_offset - visible_width).max(0.0)
    }

    /// Returns an editor caret width for a physical font size.
    pub fn caret_width(text_size: f32) -> f32 {
        (text_size * 0.08).max(1.0)
    }
}

/// Chooses the UTF-8 scalar boundary nearest to a horizontal text offset.
///
/// `advance` must return the physical-pixel advance of each scalar using the
/// same font settings as the rendered text. Negative or non-finite advances
/// are ignored so an invalid external metric cannot move the caret backwards.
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

/// Reusable visual model for a launcher search field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchInput {
    pub bounds: Rect,
    pub radius: f32,
}

impl SearchInput {
    pub const fn new(bounds: Rect) -> Self {
        Self {
            bounds,
            radius: theme::INPUT_RADIUS,
        }
    }

    pub fn rounded_rect(self) -> RoundedRect {
        let mut rounded_rect = RoundedRect::new(
            self.bounds,
            CornerRadii::all(self.radius),
            theme::INPUT_BACKGROUND,
        );
        rounded_rect.border = Some(Border {
            width: theme::INPUT_BORDER_WIDTH,
            color: theme::INPUT_BORDER,
        });
        rounded_rect
    }

    /// Converts input layout values to physical buffer coordinates.
    pub fn scaled(mut self, scale: f32) -> Self {
        self.bounds = scale_rect(self.bounds, scale);
        self.radius *= scale.max(0.0);
        self
    }

    /// Derives the visible permanent search text.
    pub fn display(self, query: &str, cursor: usize) -> SearchDisplay<'_> {
        SearchDisplay {
            text: query,
            cursor,
            placeholder: query.is_empty(),
        }
    }

    pub fn text_bounds(self) -> Rect {
        Rect::new(
            self.bounds.x + theme::INPUT_TEXT_INSET,
            self.bounds.y + 6.0,
            (self.bounds.width - theme::INPUT_TEXT_INSET - theme::INPUT_ICON_INSET).max(0.0),
            (self.bounds.height - 12.0).max(0.0),
        )
    }

    /// Derives the editable viewport and centers the face's actual line box in it.
    pub fn editor_viewport(self, metrics: LineMetrics) -> EditorViewport {
        let clip_bounds = self.text_bounds();
        let line_top = clip_bounds.y + (clip_bounds.height - metrics.line_height) * 0.5;
        let glyph_height = metrics.ascender - metrics.descender;
        let baseline_y = line_top + (metrics.line_height - glyph_height) * 0.5 + metrics.ascender;
        EditorViewport {
            clip_bounds,
            line_bounds: Rect::new(
                clip_bounds.x,
                baseline_y - metrics.ascender,
                clip_bounds.width,
                glyph_height,
            ),
            baseline_y,
        }
    }
}

fn scale_rect(rect: Rect, scale: f32) -> Rect {
    let scale = if scale.is_finite() {
        scale.max(0.0)
    } else {
        0.0
    };
    Rect::new(
        rect.x * scale,
        rect.y * scale,
        rect.width * scale,
        rect.height * scale,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Border, CornerRadii, LineMetrics, Rect, SearchInput, nearest_text_boundary, theme,
    };

    #[test]
    fn nearest_text_boundary_uses_the_closest_utf8_scalar_boundary() {
        let text = "aéz";
        let advance = |character| match character {
            'a' => 4.0,
            'é' => 10.0,
            'z' => 6.0,
            _ => 0.0,
        };

        assert_eq!(nearest_text_boundary(text, -1.0, advance), 0);
        assert_eq!(nearest_text_boundary(text, 1.9, advance), 0);
        assert_eq!(nearest_text_boundary(text, 2.0, advance), 1);
        assert_eq!(nearest_text_boundary(text, 8.9, advance), 1);
        assert_eq!(nearest_text_boundary(text, 9.0, advance), 3);
        assert_eq!(nearest_text_boundary(text, 100.0, advance), text.len());
    }

    #[test]
    fn search_input_uses_lavender_outline_and_placeholder_display() {
        let input = SearchInput::new(Rect::new(32.0, 302.0, 424.0, 52.0));
        let field = input.rounded_rect();
        let placeholder = input.display("", 0);

        assert_eq!(field.fill, theme::INPUT_BACKGROUND);
        assert_eq!(field.radii, CornerRadii::all(theme::INPUT_RADIUS));
        assert_eq!(
            field.border,
            Some(Border {
                width: theme::INPUT_BORDER_WIDTH,
                color: theme::INPUT_BORDER,
            })
        );
        assert!(placeholder.placeholder);
        assert!(placeholder.text.is_empty());
    }

    #[test]
    fn search_input_replaces_placeholder_with_a_query() {
        let input = SearchInput::new(Rect::new(32.0, 302.0, 424.0, 52.0));
        let text = input.display("term", 4);

        assert_eq!(text.text, "term");
        assert_eq!(text.cursor, 4);
        assert!(!text.placeholder);
    }

    #[test]
    fn editor_viewport_clips_to_editable_bounds_and_uses_font_line_metrics() {
        let input = SearchInput::new(Rect::new(32.0, 302.0, 424.0, 42.0));
        let metrics = LineMetrics {
            ascender: 11.0,
            descender: -3.0,
            line_height: 18.0,
        };
        let viewport = input.editor_viewport(metrics);

        assert_eq!(viewport.clip_bounds, input.text_bounds());
        assert_eq!(viewport.line_bounds.height, 14.0);
        assert_eq!(viewport.line_bounds.y, 316.0);
        assert_eq!(viewport.baseline_y, 327.0);
    }

    #[test]
    fn editor_viewport_scrolls_only_after_the_caret_reaches_the_right_edge() {
        let viewport =
            SearchInput::new(Rect::new(0.0, 0.0, 100.0, 42.0)).editor_viewport(LineMetrics {
                ascender: 11.0,
                descender: -3.0,
                line_height: 14.0,
            });
        let caret_width = 1.0;

        assert_eq!(viewport.scroll_offset(43.0, caret_width), 0.0);
        assert_eq!(viewport.scroll_offset(70.0, caret_width), 27.0);
        let scroll = viewport.scroll_offset(200.0, caret_width);
        assert_eq!(200.0 - scroll + caret_width, viewport.clip_bounds.width);
    }

    #[test]
    fn caret_width_scales_with_font_size_but_never_subpixel() {
        assert_eq!(super::EditorViewport::caret_width(8.0), 1.0);
        assert!((super::EditorViewport::caret_width(20.0) - 1.6).abs() < 0.001);
    }
}
