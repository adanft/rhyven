use super::theme;
use super::theme::Colors;
use crate::shared::ui::{Color, CornerRadii, LineMetrics, Rect, RoundedRect};

/// What one card is filled with, in the order the two states outrank each other.
pub fn tile_fill(selected: bool, hovered: bool, colors: Colors) -> Color {
    if hovered {
        colors.app_grid_hover_fill
    } else if selected {
        colors.app_grid_selected_fill
    } else {
        Color::TRANSPARENT
    }
}

/// The ink a card's label and fallback glyph take.
///
/// Derived from whether the card is filled at all rather than decided again from the same two
/// flags: a label that worked out its own contrast could disagree with the fill it sits on.
pub fn tile_ink(selected: bool, hovered: bool, colors: Colors) -> Color {
    if selected || hovered {
        colors.app_grid_label_on_fill
    } else {
        colors.input_text
    }
}

/// Layout for the icon and one single-line label inside an application card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AppCardContent {
    pub icon_bounds: Rect,
    pub label_bounds: Rect,
    pub label_baseline_y: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct AppGrid {
    pub bounds: Rect,
    pub columns: usize,
    pub scroll_rows: usize,
}
impl AppGrid {
    pub fn visible_rows(self) -> usize {
        (self.bounds.height / theme::APP_GRID_CELL_HEIGHT)
            .floor()
            .max(1.0) as usize
    }
    pub fn visible_range(self, count: usize) -> std::ops::Range<usize> {
        let start = self.scroll_rows.saturating_mul(self.columns).min(count);
        let end = self
            .scroll_rows
            .saturating_add(self.visible_rows())
            .saturating_mul(self.columns)
            .min(count);
        start..end
    }
    pub fn max_scroll_rows(self, count: usize) -> usize {
        count
            .div_ceil(self.columns)
            .saturating_sub(self.visible_rows())
    }
    pub fn cell(self, index: usize) -> Rect {
        let width = self.bounds.width / self.columns as f32;
        let column = index % self.columns;
        let row = index / self.columns;
        Rect::new(
            self.bounds.x + column as f32 * width,
            self.bounds.y + (row as f32 - self.scroll_rows as f32) * theme::APP_GRID_CELL_HEIGHT,
            width,
            theme::APP_GRID_CELL_HEIGHT,
        )
    }
    pub fn hit(self, x: f32, y: f32, count: usize) -> Option<usize> {
        if !self.bounds.contains(x, y) {
            return None;
        }
        let column = ((x - self.bounds.x) / (self.bounds.width / self.columns as f32)) as usize;
        let row = ((y - self.bounds.y) / theme::APP_GRID_CELL_HEIGHT) as usize + self.scroll_rows;
        let index = row.saturating_mul(self.columns).saturating_add(column);
        (index < count).then_some(index)
    }
    pub fn card(self, index: usize) -> Rect {
        let cell = self.cell(index);
        Rect::new(
            cell.x + (cell.width - theme::APP_CARD_SIZE) * 0.5,
            cell.y + (cell.height - theme::APP_CARD_SIZE) * 0.5,
            theme::APP_CARD_SIZE,
            theme::APP_CARD_SIZE,
        )
    }
    /// Hover outranks selection. The pointer is the more recent statement of intent, and a picked
    /// card that refused to acknowledge the pointer over it would read as not being a target.
    pub fn tile(self, index: usize, selected: bool, hovered: bool, colors: Colors) -> RoundedRect {
        RoundedRect::new(
            self.card(index),
            CornerRadii::all(theme::APP_GRID_TILE_RADIUS),
            tile_fill(selected, hovered, colors),
        )
    }

    pub(crate) fn card_content(self, index: usize, label_metrics: LineMetrics) -> AppCardContent {
        let card = self.card(index);
        let label_height = label_metrics.line_height.max(0.0);
        let icon_slot_height = theme::APP_CARD_ICON_SIZE + 4.0;
        let label_top = card.y
            + theme::APP_CARD_CONTENT_PADDING
            + icon_slot_height
            + theme::APP_CARD_ICON_LABEL_GAP;
        let icon_bounds = Rect::new(
            card.x + 26.0,
            card.y + 10.0,
            theme::APP_CARD_ICON_SIZE,
            theme::APP_CARD_ICON_SIZE,
        );
        let label_bounds = Rect::new(
            card.x + theme::APP_CARD_CONTENT_PADDING,
            label_top,
            (card.width - theme::APP_CARD_CONTENT_PADDING * 2.0).max(0.0),
            label_height,
        );
        let glyph_height = (label_metrics.ascender - label_metrics.descender).max(0.0);
        let label_baseline_y =
            label_bounds.y + (label_bounds.height - glyph_height) * 0.5 + label_metrics.ascender;

        AppCardContent {
            icon_bounds,
            label_bounds,
            label_baseline_y,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: super::Colors = super::Colors::resolve(&Theme::DEFAULT.palette);
    use super::{AppGrid, Color, tile_ink};
    use crate::features::launcher::ui::theme;
    use crate::shared::ui::{CornerRadii, LineMetrics, Rect};

    #[test]
    fn grid_maps_pointer_positions_to_visible_cells() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 440.0),
            columns: 4,
            scroll_rows: 0,
        };
        assert_eq!(grid.hit(150.0, 50.0, 6), Some(1));
        assert_eq!(grid.hit(109.0, 109.0, 6), Some(0));
        assert_eq!(grid.hit(350.0, 250.0, 6), None);
    }

    #[test]
    fn grid_scrolls_full_rows_and_only_exposes_visible_cells() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 220.0),
            columns: 4,
            scroll_rows: 1,
        };

        assert_eq!(grid.max_scroll_rows(15), 2);
        assert_eq!(grid.visible_range(15), 4..12);
        assert_eq!(grid.cell(4), Rect::new(0.0, 0.0, 110.0, 110.0));
        assert_eq!(grid.hit(150.0, 50.0, 15), Some(5));
    }

    #[test]
    fn cards_are_centered_in_their_layout_cells() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 440.0),
            columns: theme::APP_GRID_COLUMNS,
            scroll_rows: 0,
        };

        assert_eq!(grid.visible_rows(), theme::APP_GRID_ROWS);
        assert_eq!(grid.cell(0), Rect::new(0.0, 0.0, 110.0, 110.0));
        assert_eq!(grid.cell(15), Rect::new(330.0, 330.0, 110.0, 110.0));
        assert_eq!(grid.card(0), Rect::new(3.0, 3.0, 104.0, 104.0));
        assert_eq!(grid.tile(5, true, false, COLORS).bounds, grid.card(5));
    }

    #[test]
    fn a_card_says_its_state_with_fill_alone_and_hover_outranks_selection() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 440.0),
            columns: theme::APP_GRID_COLUMNS,
            scroll_rows: 0,
        };

        let resting = grid.tile(5, false, false, COLORS);
        let hovered = grid.tile(5, false, true, COLORS);
        let selected = grid.tile(5, true, false, COLORS);
        let selected_and_hovered = grid.tile(5, true, true, COLORS);

        // At rest a card contributes no ground of its own; the panel behind it is the ground.
        assert_eq!(resting.fill, Color::TRANSPARENT);
        assert_eq!(hovered.fill, COLORS.app_grid_hover_fill);
        assert_eq!(selected.fill, COLORS.app_grid_selected_fill);
        // The pointer is the more recent statement of intent, so it wins over the picked card.
        assert_eq!(selected_and_hovered, hovered);

        // Nothing draws a border and nothing re-rounds: fill is the whole vocabulary here, so a
        // state cannot be announced twice and end up saying two different things.
        for tile in [resting, hovered, selected, selected_and_hovered] {
            assert_eq!(tile.border, None);
            assert_eq!(tile.radii, CornerRadii::all(theme::APP_GRID_TILE_RADIUS));
        }
    }

    #[test]
    fn a_labels_ink_follows_whatever_its_card_is_filled_with() {
        assert_eq!(tile_ink(false, false, COLORS), COLORS.input_text);
        assert_eq!(tile_ink(true, false, COLORS), COLORS.app_grid_label_on_fill);
        assert_eq!(tile_ink(false, true, COLORS), COLORS.app_grid_label_on_fill);
    }

    #[test]
    fn card_content_uses_the_fixed_qsrice_composition() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 440.0),
            columns: theme::APP_GRID_COLUMNS,
            scroll_rows: 0,
        };
        let metrics = LineMetrics {
            ascender: 12.0,
            descender: -4.0,
            line_height: 20.0,
        };

        let content = grid.card_content(0, metrics);

        assert_eq!(theme::APP_CARD_LABEL_SIZE, 16.0);
        assert_eq!(content.icon_bounds, Rect::new(29.0, 13.0, 52.0, 52.0));
        assert_eq!(content.label_bounds, Rect::new(11.0, 73.0, 88.0, 20.0));
        assert_eq!(content.label_baseline_y, 87.0);
    }

    #[test]
    fn short_label_is_centered_in_its_available_width() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 440.0),
            columns: theme::APP_GRID_COLUMNS,
            scroll_rows: 0,
        };
        let content = grid.card_content(
            0,
            LineMetrics {
                ascender: 12.0,
                descender: -4.0,
                line_height: 20.0,
            },
        );
        let text_width = 36.0;

        assert_eq!(
            content.label_bounds.x + (content.label_bounds.width - text_width) * 0.5,
            37.0
        );
    }
}
