use super::Color;

/// Vertical font measurements in the coordinate system of a rendered text run.
///
/// `ascender` is above the baseline, `descender` is normally negative below it,
/// and `line_height` includes the face's recommended line gap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineMetrics {
    pub ascender: f32,
    pub descender: f32,
    pub line_height: f32,
}

/// Logical line and visible ink measurements for a shaped text run.
///
/// `ink_top` is relative to the baseline and `ink_height` excludes the line
/// gap. They describe the run's visible pixels; editor placement uses stable
/// `LineMetrics` instead so content cannot change its baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    pub line: LineMetrics,
    pub ink_top: f32,
    pub ink_height: f32,
}

/// Selects a Pango font description without coupling UI layout to font files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFamily {
    SfProDisplayMedium,
    SymbolsNerd,
}

/// Horizontal alignment inside an optional single-line width constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAlignment {
    Start,
    Center,
}

/// Display-only overflow policy. The original content remains available to UI state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextOverflow {
    Clip,
    EndEllipsis,
}

/// Single-line display constraints applied during shaping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextConstraint {
    pub maximum_width: f32,
    pub alignment: TextAlignment,
    pub overflow: TextOverflow,
}

/// A single-font text run positioned by its logical baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Text<'a> {
    pub content: &'a str,
    pub family: FontFamily,
    pub baseline: (f32, f32),
    pub size: f32,
    pub color: Color,
    pub maximum_width: Option<f32>,
    pub alignment: TextAlignment,
    pub overflow: TextOverflow,
}

/// An icon glyph whose visible ink is composed inside a requested visual box.
///
/// Unlike `Text`, this has no baseline: the renderer measures the rasterized
/// ink and centers it in `visual_bounds` on physical pixel boundaries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconGlyph<'a> {
    pub content: &'a str,
    pub family: FontFamily,
    pub visual_bounds: crate::ui::Rect,
    pub size: f32,
    pub color: Color,
}

impl<'a> IconGlyph<'a> {
    pub const fn new(
        content: &'a str,
        family: FontFamily,
        visual_bounds: crate::ui::Rect,
        size: f32,
        color: Color,
    ) -> Self {
        Self {
            content,
            family,
            visual_bounds,
            size,
            color,
        }
    }
}

impl<'a> Text<'a> {
    pub const fn new(
        content: &'a str,
        family: FontFamily,
        baseline: (f32, f32),
        size: f32,
        color: Color,
    ) -> Self {
        Self {
            content,
            family,
            baseline,
            size,
            color,
            maximum_width: None,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
        }
    }

    pub const fn constrained(
        content: &'a str,
        family: FontFamily,
        baseline: (f32, f32),
        size: f32,
        color: Color,
        constraint: TextConstraint,
    ) -> Self {
        Self {
            content,
            family,
            baseline,
            size,
            color,
            maximum_width: Some(constraint.maximum_width),
            alignment: constraint.alignment,
            overflow: constraint.overflow,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FontFamily, LineMetrics, Text, TextAlignment, TextConstraint, TextMetrics, TextOverflow,
    };
    use crate::ui::Color;

    #[test]
    fn text_preserves_its_rendering_attributes() {
        let text = Text::new(
            "Search Apps",
            FontFamily::SfProDisplayMedium,
            (82.0, 336.0),
            16.0,
            Color::TRANSPARENT,
        );

        assert_eq!(text.baseline, (82.0, 336.0));
        assert_eq!(text.size, 16.0);
        assert_eq!(text.maximum_width, None);
    }

    #[test]
    fn constrained_text_keeps_the_display_constraint_separate_from_content() {
        let text = Text::constrained(
            "A long application name",
            FontFamily::SfProDisplayMedium,
            (10.0, 20.0),
            16.0,
            Color::TRANSPARENT,
            TextConstraint {
                maximum_width: 88.0,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            },
        );

        assert_eq!(text.content, "A long application name");
        assert_eq!(text.maximum_width, Some(88.0));
        assert_eq!(text.alignment, TextAlignment::Center);
        assert_eq!(text.overflow, TextOverflow::EndEllipsis);
    }

    #[test]
    fn text_metrics_keep_ink_placement_separate_from_the_logical_line() {
        let metrics = TextMetrics {
            line: LineMetrics {
                ascender: 10.0,
                descender: -4.0,
                line_height: 18.0,
            },
            ink_top: -8.0,
            ink_height: 12.0,
        };

        assert_eq!(metrics.ink_top + metrics.ink_height * 0.5, -2.0);
        assert_eq!(metrics.line.line_height, 18.0);
    }
}
