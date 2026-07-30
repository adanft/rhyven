use super::{Border, Color, CornerRadii, LineMetrics, Rect, RoundedRect, theme};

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
    pub fn tile(self, index: usize, selected: bool, hovered: bool) -> RoundedRect {
        let rect = self.cell(index);
        let mut tile = RoundedRect::new(
            rect,
            CornerRadii::all(if selected {
                theme::APP_GRID_SELECTION_RADIUS
            } else {
                theme::APP_GRID_TILE_RADIUS
            }),
            if selected || hovered {
                theme::APP_GRID_TILE_FILL
            } else {
                Color::TRANSPARENT
            },
        );
        if selected {
            tile.border = Some(Border {
                width: theme::APP_GRID_SELECTION_BORDER_WIDTH,
                color: theme::APP_GRID_SELECTION_BORDER,
            });
        }
        tile
    }

    pub(crate) fn card_content(self, index: usize, label_metrics: LineMetrics) -> AppCardContent {
        let cell = self.cell(index);
        let label_height = label_metrics.line_height.max(0.0);
        let content_height =
            theme::APP_CARD_ICON_SIZE + theme::APP_CARD_ICON_LABEL_GAP + label_height;
        let content_y = cell.y + (cell.height - content_height) * 0.5;
        let icon_bounds = Rect::new(
            cell.x + (cell.width - theme::APP_CARD_ICON_SIZE) * 0.5,
            content_y,
            theme::APP_CARD_ICON_SIZE,
            theme::APP_CARD_ICON_SIZE,
        );
        let label_bounds = Rect::new(
            cell.x + theme::APP_CARD_LABEL_HORIZONTAL_INSET,
            icon_bounds.y + icon_bounds.height + theme::APP_CARD_ICON_LABEL_GAP,
            (cell.width - theme::APP_CARD_LABEL_HORIZONTAL_INSET * 2.0).max(0.0),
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

/// Keeps a single-line label within `maximum_width` using only UTF-8 character boundaries.
/// `measure` must use the same font settings as the eventual rendered text.
pub(crate) fn truncate_label<E>(
    label: &str,
    maximum_width: f32,
    mut measure: impl FnMut(&str) -> Result<f32, E>,
) -> Result<String, E> {
    if !maximum_width.is_finite() || maximum_width <= 0.0 {
        return Ok(String::new());
    }
    if fits(measure(label)?, maximum_width) {
        return Ok(label.into());
    }

    const ELLIPSIS: &str = "…";
    if !fits(measure(ELLIPSIS)?, maximum_width) {
        return Ok(String::new());
    }

    let mut visible = String::new();
    for character in label.chars() {
        visible.push(character);
        let mut candidate = visible.clone();
        candidate.push_str(ELLIPSIS);
        if !fits(measure(&candidate)?, maximum_width) {
            visible.pop();
            break;
        }
    }
    visible.push_str(ELLIPSIS);
    Ok(visible)
}

fn fits(width: f32, maximum_width: f32) -> bool {
    width.is_finite() && width <= maximum_width
}

#[cfg(test)]
mod tests {
    use super::{AppGrid, truncate_label};
    use crate::ui::{Border, CornerRadii, LineMetrics, Rect, theme};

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
        assert_eq!(grid.tile(5, true, false).bounds, grid.cell(5));
    }

    #[test]
    fn hover_uses_selection_fill_without_changing_selection_visuals() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 440.0),
            columns: theme::APP_GRID_COLUMNS,
            scroll_rows: 0,
        };

        let hovered = grid.tile(5, false, true);
        let selected = grid.tile(5, true, false);
        let selected_and_hovered = grid.tile(5, true, true);

        assert_eq!(hovered.fill, theme::APP_GRID_TILE_FILL);
        assert_eq!(hovered.border, None);
        assert_eq!(hovered.radii, CornerRadii::all(theme::APP_GRID_TILE_RADIUS));
        assert_eq!(selected.fill, theme::APP_GRID_TILE_FILL);
        assert_eq!(
            selected.border,
            Some(Border {
                width: theme::APP_GRID_SELECTION_BORDER_WIDTH,
                color: theme::APP_GRID_SELECTION_BORDER,
            })
        );
        assert_eq!(
            selected.radii,
            CornerRadii::all(theme::APP_GRID_SELECTION_RADIUS)
        );
        assert_eq!(selected_and_hovered, selected);
    }

    #[test]
    fn card_content_centers_a_52px_icon_and_16px_label_group() {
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
        assert_eq!(content.icon_bounds, Rect::new(29.0, 16.0, 52.0, 52.0));
        assert_eq!(content.label_bounds, Rect::new(8.0, 74.0, 94.0, 20.0));
        assert_eq!(content.label_baseline_y, 88.0);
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

    #[test]
    fn long_unicode_labels_truncate_at_character_boundaries_with_an_ellipsis() {
        let measure = |text: &str| Ok::<f32, ()>(text.chars().count() as f32 * 10.0);

        assert_eq!(
            truncate_label("Calculator", 50.0, measure),
            Ok("Calc…".into())
        );
        assert_eq!(
            truncate_label("Caf\u{00e9}Test", 50.0, measure),
            Ok("Caf\u{00e9}…".into())
        );
    }
}
