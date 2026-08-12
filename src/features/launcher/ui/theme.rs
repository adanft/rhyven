//! The launcher's own geometry, named against the shared theme.
//!
//! Colors and the size ladder come from [`crate::theme`]; what stays here is the arrangement
//! only this panel knows — how wide it is, how many columns its grid has. The theme owns the
//! vocabulary, the feature owns its layout.

use crate::shared::ui::Color;
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

pub const PANEL_WIDTH: i32 = 488;
pub const PANEL_HEIGHT: i32 = 548;
pub const PANEL_RADIUS: f32 = METRICS.radius.xl;
pub const PANEL_BORDER_WIDTH: f32 = METRICS.border.medium;
pub const LAUNCHER_OUTER_SPACING: f32 = METRICS.space.xxl;
pub const LAUNCHER_SECTION_GAP: f32 = 18.0;

pub const INPUT_HEIGHT: f32 = 42.0;
pub const INPUT_RADIUS: f32 = METRICS.radius.full;
pub const INPUT_BORDER_WIDTH: f32 = METRICS.border.medium;
pub const INPUT_ICON_SIZE: f32 = 16.0;
pub const INPUT_ICON_INSET: f32 = 14.0;
pub const INPUT_TEXT_GAP_AFTER_ICON: f32 = METRICS.space.md;
pub const INPUT_TEXT_INSET: f32 = INPUT_ICON_INSET + INPUT_ICON_SIZE + INPUT_TEXT_GAP_AFTER_ICON;
pub const INPUT_TEXT_SIZE: f32 = METRICS.typography.title;

pub const APP_GRID_COLUMNS: usize = 4;
pub const APP_GRID_ROWS: usize = 4;
pub const APP_GRID_CELL_HEIGHT: f32 = 110.0;
pub const APP_CARD_SIZE: f32 = 104.0;
pub const APP_GRID_TILE_RADIUS: f32 = METRICS.radius.lg;
pub const APP_GRID_SELECTION_RADIUS: f32 = METRICS.radius.lg;
pub const APP_GRID_SELECTION_BORDER_WIDTH: f32 = METRICS.border.medium;
pub const APP_CARD_ICON_SIZE: f32 = 52.0;
pub const APP_CARD_ICON_LABEL_GAP: f32 = METRICS.space.sm;
pub const APP_CARD_LABEL_SIZE: f32 = METRICS.typography.title;
pub const APP_CARD_CONTENT_PADDING: f32 = METRICS.space.md;

#[cfg(test)]
mod tests {
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: super::Colors = super::Colors::resolve(&Theme::DEFAULT.palette);
    use super::*;

    #[test]
    fn app_grid_tile_fill_matches_input_background() {
        assert_eq!(COLORS.app_grid_tile_fill, COLORS.input_background);
    }

    #[test]
    fn search_input_uses_compact_horizontal_geometry() {
        assert_eq!(INPUT_ICON_INSET, 14.0);
        assert_eq!(INPUT_ICON_SIZE, 16.0);
        assert_eq!(INPUT_TEXT_GAP_AFTER_ICON, 8.0);
        assert_eq!(INPUT_TEXT_INSET, 38.0);
    }
}

/// Every colour the launcher draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is chosen at run time now. Each
/// drawing site still reads a named field, exactly as it read a named constant before.
#[derive(Debug, Clone, Copy)]
pub struct Colors {
    pub panel_background: Color,
    pub panel_border: Color,
    pub input_background: Color,
    pub input_border: Color,
    pub input_placeholder: Color,
    pub input_text: Color,
    pub input_selection: Color,
    pub input_caret: Color,
    /// A grid tile shares the input's fill: both are wells sunk into the panel, and giving them
    /// separate roles would let them drift apart for no reason anyone could name.
    pub app_grid_tile_fill: Color,
    pub app_grid_selection_border: Color,
}

impl Colors {
    pub const fn resolve(palette: &Palette) -> Self {
        Self {
            panel_background: palette.background,
            panel_border: palette.border,
            input_background: palette.surface,
            input_border: palette.primary,
            input_placeholder: palette.text_subtle,
            input_text: palette.text,
            input_selection: palette.primary.with_alpha(0.35),
            input_caret: palette.text,
            app_grid_tile_fill: palette.surface,
            app_grid_selection_border: palette.primary,
        }
    }
}
