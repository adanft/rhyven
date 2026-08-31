//! The launcher's own geometry, named against the shared theme.
//!
//! Colors and the size ladder come from [`crate::theme`]; what stays here is the arrangement
//! only this panel knows — how wide it is, how many columns its grid has. The theme owns the
//! vocabulary, the feature owns its layout.

use crate::shared::ui::Color;
use crate::shared::ui::role;
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

pub const PANEL_WIDTH: i32 = 476;
pub const PANEL_HEIGHT: i32 = 536;
pub const PANEL_RADIUS: f32 = METRICS.radius.xl;
/// Space kept between the panel and every output edge while the output can fit one grid cell.
pub const PANEL_OUTPUT_MARGIN: f32 = 64.0;

/// The panel's own margin, and the gap between the field and the grid: one distance, because the
/// grid should sit as far from the field as it does from the edge. Written as a sum because the
/// ladder has no single step here — the surrounding steps, 16 and 24, both leave the four columns
/// of 110 either overflowing the panel or rattling around inside it.
pub const LAUNCHER_OUTER_SPACING: f32 = METRICS.space.lg + METRICS.space.sm;
pub const LAUNCHER_SECTION_GAP: f32 = LAUNCHER_OUTER_SPACING;

pub const APP_GRID_COLUMNS: usize = 4;
pub const APP_GRID_ROWS: usize = 4;
pub const APP_GRID_CELL_HEIGHT: f32 = 110.0;
pub const APP_CARD_SIZE: f32 = 104.0;
/// One radius for a card in every state. A tile that re-rounded when it was picked would be
/// changing shape to say something its fill already says.
pub const APP_GRID_TILE_RADIUS: f32 = METRICS.radius.lg;
pub const APP_CARD_ICON_SIZE: f32 = 52.0;
pub const APP_CARD_ICON_LABEL_GAP: f32 = METRICS.space.sm;
pub const APP_CARD_LABEL_SIZE: f32 = METRICS.typography.title;
pub const APP_CARD_CONTENT_PADDING: f32 = METRICS.space.md;

#[cfg(test)]
mod tests {
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: super::Colors = super::Colors::resolve(&Theme::DEFAULT.palette);

    #[test]
    fn a_picked_card_and_a_hovered_one_are_told_apart_by_hue() {
        // Hovering the card that is already picked has to change something, so the two fills
        // cannot be the same tone at different strengths.
        assert_ne!(COLORS.app_grid_selected_fill, COLORS.app_grid_hover_fill);
        // Both are strong enough that the resting label tone would vanish into them.
        assert_ne!(COLORS.app_grid_label_on_fill, COLORS.input_text);
    }
}

/// Every colour the launcher draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is chosen at run time now. Each
/// drawing site still reads a named field, exactly as it read a named constant before.
#[derive(Debug, Clone, Copy)]
pub struct Colors {
    /// The deepest surface there is. Nothing outlines it: it sits directly on the wallpaper, and
    /// depth is what tells it apart from what is behind it.
    pub panel_background: Color,
    pub input_placeholder: Color,
    pub input_text: Color,
    pub input_selection: Color,
    /// The ink of the glyphs inside the selection, sitting on the accent highlight.
    pub input_selected_text: Color,
    pub input_caret: Color,
    /// The picked card, filled solid rather than outlined. A border would put the mark on the
    /// edge of the tile, where it competes with the three neighbours' edges; a fill puts it on
    /// the whole tile, which is the thing being picked.
    pub app_grid_selected_fill: Color,
    /// The card under the pointer. Its own hue rather than a lighter selection, so hovering the
    /// picked card still says something instead of looking like a repaint of what was there.
    pub app_grid_hover_fill: Color,
    /// A label sitting on either of those fills. Both are saturated enough that the resting text
    /// tone would disappear into them, and both are light enough to take the same dark one.
    pub app_grid_label_on_fill: Color,
}

impl Colors {
    pub const fn resolve(palette: &Palette) -> Self {
        Self {
            panel_background: role::panel_plate(palette),
            input_placeholder: palette.text_muted,
            input_text: palette.text,
            input_selection: palette.primary,
            input_selected_text: role::on_accent_fill(palette),
            input_caret: palette.text,
            app_grid_selected_fill: palette.primary,
            app_grid_hover_fill: role::under_pointer(palette),
            app_grid_label_on_fill: role::on_accent_fill(palette),
        }
    }
}
