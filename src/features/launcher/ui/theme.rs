//! Built-in theme values. A future configuration loader will replace these defaults.

use crate::shared::ui::Color;

pub const PANEL_BACKGROUND: Color = Color::srgb8(0x18, 0x18, 0x25);
pub const PANEL_BORDER: Color = Color::srgb8(0x45, 0x47, 0x5a);
pub const PANEL_WIDTH: i32 = 488;
pub const PANEL_HEIGHT: i32 = 548;
pub const PANEL_RADIUS: f32 = 18.0;
pub const PANEL_BORDER_WIDTH: f32 = 2.0;
pub const LAUNCHER_OUTER_SPACING: f32 = 24.0;
pub const LAUNCHER_SECTION_GAP: f32 = 18.0;

pub const INPUT_BACKGROUND: Color = Color::srgb8(0x31, 0x32, 0x44);
pub const INPUT_BORDER: Color = Color::srgb8(0xcb, 0xa6, 0xf7);
pub const INPUT_PLACEHOLDER: Color = Color::srgb8(0x7f, 0x84, 0x9c);
pub const INPUT_TEXT: Color = Color::srgb8(0xcd, 0xd6, 0xf4);
pub const INPUT_SELECTION: Color = Color::rgba(
    0xcb as f32 / 255.0,
    0xa6 as f32 / 255.0,
    0xf7 as f32 / 255.0,
    0.35,
);
pub const INPUT_CARET: Color = Color::srgb8(0xcd, 0xd6, 0xf4);
pub const INPUT_HEIGHT: f32 = 42.0;
pub const INPUT_RADIUS: f32 = 999.0;
pub const INPUT_BORDER_WIDTH: f32 = 2.0;
pub const INPUT_ICON_SIZE: f32 = 16.0;
pub const INPUT_ICON_INSET: f32 = 14.0;
pub const INPUT_TEXT_GAP_AFTER_ICON: f32 = 8.0;
pub const INPUT_TEXT_INSET: f32 = INPUT_ICON_INSET + INPUT_ICON_SIZE + INPUT_TEXT_GAP_AFTER_ICON;
pub const INPUT_TEXT_SIZE: f32 = 16.0;

pub const APP_GRID_COLUMNS: usize = 4;
pub const APP_GRID_ROWS: usize = 4;
pub const APP_GRID_CELL_HEIGHT: f32 = 110.0;
pub const APP_CARD_SIZE: f32 = 104.0;
pub const APP_GRID_TILE_RADIUS: f32 = 12.0;
pub const APP_GRID_SELECTION_RADIUS: f32 = 12.0;
pub const APP_GRID_SELECTION_BORDER_WIDTH: f32 = 2.0;
pub const APP_GRID_TILE_FILL: Color = INPUT_BACKGROUND;
pub const APP_GRID_SELECTION_BORDER: Color = INPUT_BORDER;
pub const APP_CARD_ICON_SIZE: f32 = 52.0;
pub const APP_CARD_ICON_LABEL_GAP: f32 = 6.0;
pub const APP_CARD_LABEL_SIZE: f32 = 16.0;
pub const APP_CARD_CONTENT_PADDING: f32 = 8.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_grid_tile_fill_matches_input_background() {
        assert_eq!(APP_GRID_TILE_FILL, INPUT_BACKGROUND);
    }

    #[test]
    fn search_input_uses_compact_horizontal_geometry() {
        assert_eq!(INPUT_ICON_INSET, 14.0);
        assert_eq!(INPUT_ICON_SIZE, 16.0);
        assert_eq!(INPUT_TEXT_GAP_AFTER_ICON, 8.0);
        assert_eq!(INPUT_TEXT_INSET, 38.0);
    }
}
