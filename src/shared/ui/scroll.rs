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

    pub(crate) fn window(self, first: usize) -> RowWindow {
        self.window_at(self.offset(first))
    }

    /// Bounds a logical scroll offset to the content that can fill the viewport.
    pub(crate) fn clamp_offset(self, offset: f32) -> f32 {
        if offset.is_nan() || offset <= 0.0 {
            0.0
        } else {
            offset.min(self.max_offset())
        }
    }

    /// Moves by a fixed logical distance per signed row step while preserving its magnitude.
    pub(crate) fn scroll_offset_by(self, offset: f32, delta: i32, step: f32) -> f32 {
        let step = if step.is_finite() { step.max(0.0) } else { 0.0 };
        self.clamp_offset(offset + delta as f32 * step)
    }

    /// Places one item relative to an offset-owned viewport.
    pub(crate) fn item_offset_at(self, offset: f32, index: usize) -> f32 {
        self.item_start(index) - self.clamp_offset(offset)
    }

    /// Finds only rows intersecting an offset-owned viewport and the fully visible subset.
    pub(crate) fn window_at(self, offset: f32) -> RowWindow {
        if self.extents.is_empty() {
            return RowWindow {
                visible: 0..0,
                fully_visible: 0..0,
            };
        }
        let top = self.clamp_offset(offset);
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

    /// Minimally reveals a target at a logical offset. Oversized rows are top-aligned.
    pub(crate) fn reveal_at(self, offset: f32, target: usize) -> f32 {
        if target >= self.extents.len() {
            return self.clamp_offset(offset);
        }
        let offset = self.clamp_offset(offset);
        let target_start = self.item_start(target);
        let target_end = self.item_end(target);
        if self.extents[target] > self.viewport {
            return self.clamp_offset(target_start);
        }
        if target_start < offset {
            return self.clamp_offset(target_start);
        }
        if target_end > offset + self.viewport {
            return self.clamp_offset(target_end - self.viewport);
        }
        offset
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

    pub(crate) fn content_extent(self) -> f32 {
        self.extents.iter().copied().sum::<f32>()
            + self.gap * self.extents.len().saturating_sub(1) as f32
    }

    pub(crate) fn max_offset(self) -> f32 {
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

    #[test]
    fn offset_steps_move_a_fixed_distance_for_mixed_row_heights() {
        let extents = [138.0, 328.0, 138.0];
        let rows = RowGeometry::new(&extents, 300.0, 6.0);

        assert_eq!(rows.scroll_offset_by(0.0, 1, 52.0), 52.0);
        assert_eq!(rows.scroll_offset_by(52.0, 3, 52.0), 208.0);
        assert_eq!(rows.scroll_offset_by(208.0, -2, 52.0), 104.0);
    }

    #[test]
    fn offset_windows_keep_continuous_mixed_height_placement() {
        let extents = [138.0, 328.0, 138.0];
        let rows = RowGeometry::new(&extents, 300.0, 6.0);
        let offset = 104.0;

        assert_eq!(rows.window_at(offset).visible, 0..2);
        assert_eq!(rows.item_offset_at(offset, 0), -104.0);
        assert_eq!(rows.item_offset_at(offset, 1), 40.0);
        assert_eq!(
            rows.item_offset_at(offset, 2) - rows.item_offset_at(offset, 1),
            334.0
        );
    }

    #[test]
    fn repeated_offset_steps_reach_the_same_content_without_row_jumps() {
        let extents = [138.0, 328.0, 138.0];
        let rows = RowGeometry::new(&extents, 300.0, 6.0);
        let mut offset = 0.0;

        for _ in 0..3 {
            offset = rows.scroll_offset_by(offset, 1, 52.0);
        }

        assert_eq!(offset, 156.0);
        assert_eq!(rows.window_at(offset).visible, 1..2);
        assert_eq!(rows.item_offset_at(offset, 1), -12.0);
    }

    #[test]
    fn offset_magnitude_clamps_without_a_blank_terminal_tail() {
        let extents = [138.0, 328.0, 138.0];
        let rows = RowGeometry::new(&extents, 300.0, 6.0);
        let terminal = rows.scroll_offset_by(0.0, 50, 52.0);

        assert_eq!(terminal, rows.max_offset());
        assert_eq!(terminal + 300.0, rows.content_extent());
        assert_eq!(rows.window_at(terminal).visible, 1..3);
        assert_eq!(rows.scroll_offset_by(terminal, -50, 52.0), 0.0);
    }

    #[test]
    fn offset_reveal_is_minimal_and_top_aligns_oversized_rows() {
        let extents = [80.0, 140.0, 328.0, 80.0];
        let rows = RowGeometry::new(&extents, 200.0, 6.0);

        assert_eq!(rows.reveal_at(0.0, 1), 26.0);
        assert_eq!(rows.reveal_at(26.0, 1), 26.0);
        assert_eq!(rows.reveal_at(180.0, 0), 0.0);
        assert_eq!(rows.reveal_at(0.0, 2), 232.0);
        assert_eq!(rows.item_offset_at(rows.reveal_at(0.0, 2), 2), 0.0);
    }
}
