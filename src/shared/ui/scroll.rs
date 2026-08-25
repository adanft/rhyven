use std::ops::Range;

/// Pure geometry for a row-based viewport with variable item extents.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RowGeometry<'a> {
    extents: &'a [f32],
    viewport: f32,
    gap: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowWindow {
    pub visible: Range<usize>,
    pub fully_visible: Range<usize>,
}

impl<'a> RowGeometry<'a> {
    pub(crate) fn new(extents: &'a [f32], viewport: f32, gap: f32) -> Self {
        Self {
            extents,
            viewport: viewport.max(0.0),
            gap: gap.max(0.0),
        }
    }

    pub(crate) fn last_page_first(self) -> usize {
        if self.extents.is_empty() || self.max_offset() <= 0.0 {
            return 0;
        }
        let offset = self.max_offset();
        for index in 1..self.extents.len() {
            if self.item_start(index) >= offset {
                return index;
            }
        }
        self.extents.len() - 1
    }

    pub(crate) fn clamp(self, first: usize) -> usize {
        first.min(self.last_page_first())
    }

    pub(crate) fn scroll_by(self, first: usize, delta: i32) -> usize {
        let moved = if delta < 0 {
            first.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            first.saturating_add(delta as usize)
        };
        self.clamp(moved)
    }

    pub(crate) fn offset(self, first: usize) -> f32 {
        let first = self.clamp(first);
        if self
            .extents
            .get(first)
            .is_some_and(|extent| *extent > self.viewport)
        {
            return self.item_start(first);
        }
        if first == self.last_page_first() {
            self.max_offset()
        } else {
            self.item_start(first)
        }
    }

    pub(crate) fn item_offset(self, first: usize, index: usize) -> f32 {
        self.item_start(index) - self.offset(first)
    }

    pub(crate) fn window(self, first: usize) -> RowWindow {
        if self.extents.is_empty() {
            return RowWindow {
                visible: 0..0,
                fully_visible: 0..0,
            };
        }
        let top = self.offset(first);
        let bottom = top + self.viewport;
        let visible_start = (0..self.extents.len())
            .find(|index| self.item_end(*index) > top)
            .unwrap_or(self.extents.len());
        let visible_end = (visible_start..self.extents.len())
            .find(|index| self.item_start(*index) >= bottom)
            .unwrap_or(self.extents.len());
        let fully_visible_start = (visible_start..visible_end)
            .find(|index| self.item_start(*index) >= top && self.item_end(*index) <= bottom)
            .unwrap_or(visible_end);
        let fully_visible_end = (fully_visible_start..visible_end)
            .take_while(|index| self.item_end(*index) <= bottom)
            .last()
            .map_or(fully_visible_start, |index| index + 1);
        RowWindow {
            visible: visible_start..visible_end,
            fully_visible: fully_visible_start..fully_visible_end,
        }
    }

    #[cfg(test)]
    pub(crate) fn fully_visible_end(self, first: usize) -> usize {
        self.window(first).fully_visible.end
    }

    pub(crate) fn reveal(self, first: usize, target: usize) -> usize {
        let Some(target) = target
            .checked_add(1)
            .filter(|end| *end <= self.extents.len())
        else {
            return self.clamp(first);
        };
        let target = target - 1;
        let first = self.clamp(first);
        let top = self.offset(first);
        let bottom = top + self.viewport;
        let target_start = self.item_start(target);
        let target_end = self.item_end(target);
        if self.extents[target] > self.viewport {
            if target_end > top && target_start < bottom {
                return first;
            }
            return self.clamp(target);
        }
        if target_start >= top && target_end <= bottom {
            return first;
        }
        if target_start < top {
            return self.clamp(target);
        }

        let needed = (target_end - self.viewport).max(0.0);
        for candidate in first.saturating_add(1)..=self.last_page_first() {
            if self.offset(candidate) >= needed && self.offset(candidate) <= target_start {
                return candidate;
            }
        }
        self.last_page_first()
    }

    fn item_start(self, index: usize) -> f32 {
        self.extents
            .iter()
            .take(index.min(self.extents.len()))
            .copied()
            .sum::<f32>()
            + self.gap * index.min(self.extents.len()) as f32
    }

    fn item_end(self, index: usize) -> f32 {
        self.item_start(index) + self.extents.get(index).copied().unwrap_or(0.0)
    }

    fn content_extent(self) -> f32 {
        self.extents.iter().copied().sum::<f32>()
            + self.gap * self.extents.len().saturating_sub(1) as f32
    }

    fn max_offset(self) -> f32 {
        (self.content_extent() - self.viewport).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_item_never_scrolls() {
        let extents = [40.0];
        let rows = RowGeometry::new(&extents, 100.0, 6.0);
        assert_eq!(rows.last_page_first(), 0);
        assert_eq!(rows.scroll_by(0, i32::MAX), 0);
        assert_eq!(rows.window(99).fully_visible, 0..1);
    }

    #[test]
    fn mixed_height_last_page_is_clamped_without_a_terminal_tail() {
        let extents = [28.0, 72.0, 48.0, 48.0, 56.0];
        let rows = RowGeometry::new(&extents, 170.0, 6.0);
        let first = rows.last_page_first();
        let last = extents.len() - 1;
        assert_eq!(rows.offset(first) + 170.0, rows.item_end(last));
        assert_eq!(rows.clamp(usize::MAX), first);
        assert_eq!(rows.fully_visible_end(first), extents.len());
    }

    #[test]
    fn reveal_moves_only_until_the_target_is_fully_visible() {
        let extents = [40.0, 70.0, 30.0, 60.0, 50.0];
        let rows = RowGeometry::new(&extents, 130.0, 5.0);
        let first = rows.reveal(0, 2);
        assert_eq!(first, 1);
        assert_eq!(rows.fully_visible_end(first), 3);
        assert_eq!(rows.reveal(first, 2), first);
    }

    #[test]
    fn shrinking_content_cannot_leave_an_empty_window() {
        let extents = [40.0, 40.0];
        let rows = RowGeometry::new(&extents, 45.0, 5.0);
        let first = rows.clamp(49);
        assert!(rows.window(first).visible.contains(&1));

        let shrunk = [40.0];
        let rows = RowGeometry::new(&shrunk, 45.0, 5.0);
        assert_eq!(rows.clamp(first), 0);
        assert_eq!(rows.window(first).visible, 0..1);
    }

    #[test]
    fn an_oversized_row_is_top_aligned_and_intersection_counts_as_revealed() {
        let extents = [40.0, 180.0, 40.0, 40.0, 40.0];
        let rows = RowGeometry::new(&extents, 100.0, 5.0);

        assert_eq!(rows.reveal(0, 1), 0);
        let first = rows.reveal(rows.last_page_first(), 1);
        assert_eq!(first, 1);
        assert_eq!(rows.offset(first), rows.item_start(1));
        assert_eq!(rows.reveal(first, 1), first);
        assert!(rows.window(first).visible.contains(&1));
    }

    #[test]
    fn fifty_items_keep_unique_bounded_indices() {
        let extents = vec![20.0; 50];
        let rows = RowGeometry::new(&extents, 101.0, 4.0);
        for first in 0..=rows.last_page_first() {
            let window = rows.window(first).visible;
            assert!(window.start <= window.end && window.end <= 50);
            assert_eq!(
                window
                    .clone()
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                window.len()
            );
        }
    }
}
