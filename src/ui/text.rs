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

/// Selects a font through Fontconfig without coupling UI layout to font files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFamily {
    SystemUi,
    SymbolsNerd,
}

/// A single-font text run positioned by its logical baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Text<'a> {
    pub content: &'a str,
    pub family: FontFamily,
    pub baseline: (f32, f32),
    pub size: f32,
    pub color: Color,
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FontFamily, Text};
    use crate::ui::Color;

    #[test]
    fn text_preserves_its_rendering_attributes() {
        let text = Text::new(
            "Search Apps",
            FontFamily::SystemUi,
            (82.0, 336.0),
            16.0,
            Color::TRANSPARENT,
        );

        assert_eq!(text.baseline, (82.0, 336.0));
        assert_eq!(text.size, 16.0);
    }
}
