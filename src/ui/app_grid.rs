use super::{Color, CornerRadii, Rect, RoundedRect, theme};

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
    pub fn tile(self, index: usize, selected: bool) -> RoundedRect {
        let rect = self.cell(index);
        RoundedRect::new(
            rect,
            CornerRadii::all(theme::APP_GRID_TILE_RADIUS),
            if selected {
                Color::rgba(0.8, 0.65, 0.97, 0.16)
            } else {
                Color::TRANSPARENT
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::AppGrid;
    use crate::ui::{Rect, theme};

    #[test]
    fn grid_maps_pointer_positions_to_visible_cells() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 400.0, 300.0),
            columns: 4,
            scroll_rows: 0,
        };
        assert_eq!(grid.hit(150.0, 50.0, 6), Some(1));
        assert_eq!(grid.hit(350.0, 250.0, 6), None);
    }

    #[test]
    fn grid_scrolls_full_rows_and_only_exposes_visible_cells() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 400.0, 220.0),
            columns: 4,
            scroll_rows: 1,
        };

        assert_eq!(grid.max_scroll_rows(15), 2);
        assert_eq!(grid.visible_range(15), 4..12);
        assert_eq!(grid.cell(4), Rect::new(0.0, 0.0, 100.0, 110.0));
        assert_eq!(grid.hit(150.0, 50.0, 15), Some(5));
    }

    #[test]
    fn tiles_fill_their_cells_without_inter_card_gaps() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 440.0),
            columns: theme::APP_GRID_COLUMNS,
            scroll_rows: 0,
        };

        assert_eq!(grid.visible_rows(), theme::APP_GRID_ROWS);
        assert_eq!(grid.cell(0), Rect::new(0.0, 0.0, 110.0, 110.0));
        assert_eq!(grid.cell(15), Rect::new(330.0, 330.0, 110.0, 110.0));
        assert_eq!(grid.tile(5, true).bounds, grid.cell(5));
    }
}
