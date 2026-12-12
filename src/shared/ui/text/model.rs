use crate::shared::ui::{Color, Rect};

/// An ordered, explicit font fallback stack independent of platform font APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontStack(&'static [&'static str]);

impl FontStack {
    /// The UI text stack: system sans-serif first, then Nerd Font symbols.
    ///
    /// Color emoji fonts (such as `Noto Color Emoji`) are deliberately omitted from the explicit
    /// text stack: in Fontconfig/Pango an explicitly named emoji family receives strong binding
    /// ahead of `sans-serif`'s weak expansion and hijacks ASCII digits (`0-9`) whenever the
    /// primary family lacks them. Pango's built-in Unicode emoji segmentation still routes real
    /// emoji runs (`😀`, `❤️`, `0️⃣`) to the system `emoji` family automatically.
    pub const UI: Self = Self(&["sans-serif", "Symbols Nerd Font"]);

    /// The standalone icon adapter prefers symbol glyphs while keeping system text fallback.
    pub const SYMBOLS: Self = Self(&["Symbols Nerd Font", "sans-serif"]);

    pub const fn families(self) -> &'static [&'static str] {
        self.0
    }
}

/// How heavy a run is drawn. Pango takes a numeric weight; naming the few Rhyven uses keeps
/// call sites from carrying magic numbers and keeps the set small enough to stay consistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FontWeight {
    /// One step down from the default, for running text that should read as prose rather than
    /// as a label — a menu row, not a control's caption.
    Regular,
    /// The weight every run used before weights existed, and still the default.
    #[default]
    Medium,
    /// One step up, for a line that must read as the subject of what it labels.
    Semibold,
}

impl FontWeight {
    /// The numeric weight Pango expects.
    pub const fn pango_weight(self) -> i32 {
        match self {
            Self::Regular => 400,
            Self::Medium => 500,
            Self::Semibold => 600,
        }
    }
}

/// Visual style applied to a single complete Unicode text run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub font_stack: FontStack,
    pub size: f32,
    pub color: Color,
    pub weight: FontWeight,
}

impl TextStyle {
    pub const fn new(font_stack: FontStack, size: f32, color: Color) -> Self {
        Self {
            font_stack,
            size,
            color,
            weight: FontWeight::Medium,
        }
    }

    /// The same style drawn heavier.
    pub const fn with_weight(self, weight: FontWeight) -> Self {
        Self { weight, ..self }
    }
}

/// Vertical font measurements in the coordinate system of a rendered text run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineMetrics {
    pub ascender: f32,
    pub descender: f32,
    pub line_height: f32,
}

impl LineMetrics {
    pub fn is_valid(self) -> bool {
        self.ascender.is_finite()
            && self.descender.is_finite()
            && self.line_height.is_finite()
            && self.ascender > 0.0
            && self.descender < 0.0
            && self.line_height >= self.ascender - self.descender
    }

    pub fn scaled(self, factor: f32) -> Option<Self> {
        let metrics = Self {
            ascender: self.ascender * factor,
            descender: self.descender * factor,
            line_height: self.line_height * factor,
        };
        metrics.is_valid().then_some(metrics)
    }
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
    End,
}

/// Display-only overflow policy. The original content remains available to UI state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextOverflow {
    Clip,
    EndEllipsis,
    /// Drops the middle instead of the tail, keeping both ends.
    ///
    /// For strings whose end carries as much as their start — a filename's extension, a path's
    /// last component. Cutting the tail off `1359465.png` leaves a number that says nothing
    /// about what kind of file it is, which is exactly what a format filter asks about.
    MiddleEllipsis,
}

/// Display constraints applied during shaping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextConstraint {
    pub maximum_width: f32,
    /// How many lines the run may wrap onto before its overflow policy applies. One keeps the
    /// historical single-line behaviour; more lets a paragraph body stay readable.
    pub maximum_lines: u16,
    pub alignment: TextAlignment,
    pub overflow: TextOverflow,
}

/// A byte range of a run's content drawn in ink of its own.
///
/// Ranges rather than separate runs, because a run is shaped and wrapped as one paragraph: two
/// runs cannot flow into each other's lines, so a link split out as its own would break the line
/// the sentence was wrapping onto. The range is into `Text::content`, and the shaper is the one
/// that knows where those bytes landed on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tint {
    pub start: usize,
    pub end: usize,
    pub color: Color,
}

/// Stateless visual text positioned by its logical baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Text<'a> {
    pub content: &'a str,
    pub baseline: (f32, f32),
    pub style: TextStyle,
    pub constraint: Option<TextConstraint>,
    /// Stretches of `content` that take their own ink. Empty for every run that is one colour,
    /// which is almost all of them.
    pub tints: &'a [Tint],
}

/// An icon glyph whose ink is composed inside a requested visual box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconGlyph<'a> {
    pub content: &'a str,
    pub visual_bounds: Rect,
    pub style: TextStyle,
    pub rotation: f32,
}

impl<'a> IconGlyph<'a> {
    pub const fn new(content: &'a str, visual_bounds: Rect, style: TextStyle) -> Self {
        Self {
            content,
            visual_bounds,
            style,
            rotation: 0.0,
        }
    }

    #[must_use]
    pub fn rotated(mut self, turns: f32) -> Self {
        self.rotation = if turns.is_finite() {
            turns.rem_euclid(1.0)
        } else {
            0.0
        };
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_glyph_rotation_defaults_to_zero_and_sanitizes_turns() {
        let glyph = IconGlyph::new(
            "x",
            Rect::new(0.0, 0.0, 1.0, 1.0),
            TextStyle::new(FontStack::UI, 1.0, Color::TRANSPARENT),
        );
        assert_eq!(glyph.rotation, 0.0);
        assert_eq!(glyph.rotated(1.25).rotation, 0.25);
        assert_eq!(glyph.rotated(-0.25).rotation, 0.75);
        assert_eq!(glyph.rotated(f32::NAN).rotation, 0.0);
    }

    #[test]
    fn ui_stack_keeps_the_declared_fallback_order() {
        assert_eq!(
            FontStack::UI.families(),
            ["sans-serif", "Symbols Nerd Font"]
        );
        assert_eq!(
            FontStack::SYMBOLS.families(),
            ["Symbols Nerd Font", "sans-serif"]
        );
        assert_ne!(FontStack::UI, FontStack::SYMBOLS);
    }

    #[test]
    fn text_style_and_constraint_preserve_visual_contract() {
        let style = TextStyle::new(FontStack::UI, 16.0, Color::TRANSPARENT);
        let text = Text {
            content: "normal \u{f002} \u{1f642} e\u{301} \u{05e9}\u{05dc}\u{05d5}\u{05dd}",
            baseline: (10.0, 20.0),
            style,
            constraint: Some(TextConstraint {
                maximum_width: 88.0,
                maximum_lines: 1,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: &[],
        };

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
