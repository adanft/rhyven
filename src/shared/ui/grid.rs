use std::ops::Range;

/// The row window shared by bounded card grids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridWindow {
    pub(crate) columns: usize,
    pub(crate) rows: usize,
}

impl GridWindow {
    pub(crate) const fn new(columns: usize, rows: usize) -> Self {
        Self {
            columns: if columns == 0 { 1 } else { columns },
            rows: if rows == 0 { 1 } else { rows },
        }
    }

    pub(crate) const fn capacity(self) -> usize {
        self.columns.saturating_mul(self.rows)
    }

    pub(crate) fn visible(self, count: usize, scroll: usize) -> Range<usize> {
        let start = scroll.saturating_mul(self.columns).min(count);
        start..start.saturating_add(self.capacity()).min(count)
    }

    pub(crate) fn max_scroll(self, count: usize) -> usize {
        count.div_ceil(self.columns).saturating_sub(self.rows)
    }

    pub(crate) fn clamp_scroll(self, scroll: usize, count: usize) -> usize {
        scroll.min(self.max_scroll(count))
    }

    pub(crate) fn reveal(self, scroll: usize, index: usize) -> usize {
        let row = index / self.columns;
        if row < scroll {
            row
        } else if row >= scroll.saturating_add(self.rows) {
            row.saturating_add(1).saturating_sub(self.rows)
        } else {
            scroll
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grid_window_clamps_ranges_and_reveals_only_when_needed() {
        let grid = GridWindow::new(3, 2);

        assert_eq!(grid.visible(8, 0), 0..6);
        assert_eq!(grid.visible(8, 99), 8..8);
        assert_eq!(grid.max_scroll(8), 1);
        assert_eq!(grid.clamp_scroll(99, 8), 1);
        assert_eq!(grid.reveal(0, 5), 0);
        assert_eq!(grid.reveal(0, 6), 1);
        assert_eq!(grid.reveal(1, 0), 0);
    }
}
