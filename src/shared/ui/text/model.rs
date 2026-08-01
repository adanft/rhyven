use crate::shared::ui::{Color, Rect};

/// An ordered, explicit font fallback stack independent of platform font APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontStack(&'static [&'static str]);

impl FontStack {
    /// The launcher text stack: regular text first, then symbols and emoji.
    pub const UI: Self = Self(&[
        "SF Pro Display",
        "Symbols Nerd Font",
        "Noto Color Emoji",
        "sans-serif",
    ]);

    /// The standalone icon adapter prefers symbol glyphs but preserves fallback.
    pub const SYMBOLS: Self = Self(&[
        "Symbols Nerd Font",
        "SF Pro Display",
        "Noto Color Emoji",
        "sans-serif",
    ]);

    pub const fn families(self) -> &'static [&'static str] {
        self.0
    }
}

/// Visual style applied to a single complete Unicode text run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub font_stack: FontStack,
    pub size: f32,
    pub color: Color,
}

impl TextStyle {
    pub const fn new(font_stack: FontStack, size: f32, color: Color) -> Self {
        Self {
            font_stack,
            size,
            color,
        }
    }
}

/// Vertical font measurements in the coordinate system of a rendered text run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineMetrics {
    pub ascender: f32,
    pub descender: f32,
    pub line_height: f32,
}

/// Logical line and visible ink measurements for a shaped text run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    pub line: LineMetrics,
    pub ink_top: f32,
    pub ink_height: f32,
}

/// Returns a stable baseline by centering logical line metrics in a caller-owned box.
pub fn stable_baseline_in_box(bounds: Rect, metrics: LineMetrics) -> f32 {
    bounds.y + (bounds.height - metrics.line_height.max(0.0)) * 0.5 + metrics.ascender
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

/// Stateless visual text positioned by its logical baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Text<'a> {
    pub content: &'a str,
    pub baseline: (f32, f32),
    pub style: TextStyle,
    pub constraint: Option<TextConstraint>,
}

impl<'a> Text<'a> {
    pub const fn new(content: &'a str, baseline: (f32, f32), style: TextStyle) -> Self {
        Self {
            content,
            baseline,
            style,
            constraint: None,
        }
    }

    pub const fn constrained(
        content: &'a str,
        baseline: (f32, f32),
        style: TextStyle,
        constraint: TextConstraint,
    ) -> Self {
        Self {
            content,
            baseline,
            style,
            constraint: Some(constraint),
        }
    }
}

/// An icon glyph whose ink is composed inside a requested visual box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconGlyph<'a> {
    pub content: &'a str,
    pub visual_bounds: Rect,
    pub style: TextStyle,
}

impl<'a> IconGlyph<'a> {
    pub const fn new(content: &'a str, visual_bounds: Rect, style: TextStyle) -> Self {
        Self {
            content,
            visual_bounds,
            style,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_stack_keeps_the_declared_fallback_order() {
        assert_eq!(
            FontStack::UI.families(),
            [
                "SF Pro Display",
                "Symbols Nerd Font",
                "Noto Color Emoji",
                "sans-serif"
            ]
        );
        assert_ne!(FontStack::UI, FontStack::SYMBOLS);
    }

    #[test]
    fn text_style_and_constraint_preserve_visual_contract() {
        let style = TextStyle::new(FontStack::UI, 16.0, Color::TRANSPARENT);
        let text = Text::constrained(
            "normal \u{f002} \u{1f642} e\u{301} \u{05e9}\u{05dc}\u{05d5}\u{05dd}",
            (10.0, 20.0),
            style,
            TextConstraint {
                maximum_width: 88.0,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            },
        );

        assert_eq!(text.style, style);
        assert_eq!(text.constraint.unwrap().maximum_width, 88.0);
    }

    #[test]
    fn stable_baseline_centers_logical_line_not_visible_ink() {
        let baseline = stable_baseline_in_box(
            Rect::new(0.0, 10.0, 100.0, 30.0),
            LineMetrics {
                ascender: 11.0,
                descender: -3.0,
                line_height: 18.0,
            },
        );

        assert_eq!(baseline, 27.0);
    }
}
