//! Which entries are picked, by where they stand in the listing. No names and no files.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

/// The picked entries, and the one among them the keyboard is on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Selection {
    picked: BTreeSet<usize>,
    /// What arrows move from, and what a preview or an Enter is about.
    cursor: Option<usize>,
    /// Where a stretch picked with Shift starts.
    anchor: Option<usize>,
}

impl Selection {
    pub(super) fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub(super) fn len(&self) -> usize {
        self.picked.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.picked.is_empty()
    }

    pub(super) fn contains(&self, index: usize) -> bool {
        self.picked.contains(&index)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = usize> {
        self.picked.iter().copied()
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// This one and no other.
    pub(super) fn only(&mut self, index: usize) {
        *self = Self {
            picked: BTreeSet::from([index]),
            cursor: Some(index),
            anchor: Some(index),
        };
    }

    /// Adds one or takes it back out, leaving the rest alone.
    pub(super) fn toggle(&mut self, index: usize) {
        if !self.picked.remove(&index) {
            self.picked.insert(index);
        }
        self.anchor = Some(index);
        self.cursor = if self.picked.contains(&index) {
            Some(index)
        } else {
            self.picked.last().copied()
        };
    }

    /// Everything from the anchor to here, and nothing else.
    pub(super) fn extend_to(&mut self, index: usize) {
        let anchor = self.anchor.unwrap_or(index);
        self.picked = between(anchor, index).collect();
        self.anchor = Some(anchor);
        self.cursor = Some(index);
    }

    /// Exactly these, keeping the cursor where it is if it is one of them.
    pub(super) fn set(&mut self, picked: impl IntoIterator<Item = usize>, cursor: Option<usize>) {
        self.picked = picked.into_iter().collect();
        self.cursor = cursor
            .filter(|cursor| self.picked.contains(cursor))
            .or_else(|| self.picked.first().copied());
        self.anchor = self.cursor;
    }
}

fn between(one: usize, other: usize) -> RangeInclusive<usize> {
    one.min(other)..=one.max(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picked(selection: &Selection) -> Vec<usize> {
        selection.iter().collect()
    }

    #[test]
    fn shift_reaches_from_where_the_last_plain_pick_was_in_either_direction() {
        let mut selection = Selection::default();
        selection.only(4);
        selection.extend_to(6);
        assert_eq!(picked(&selection), [4, 5, 6]);
        selection.extend_to(2);
        assert_eq!(picked(&selection), [2, 3, 4], "the anchor did not move");
        assert_eq!(selection.cursor(), Some(2));
        selection.only(9);
        assert_eq!(picked(&selection), [9]);
    }

    #[test]
    fn ctrl_adds_and_takes_out_one_at_a_time() {
        let mut selection = Selection::default();
        for index in [3, 7, 5] {
            selection.toggle(index);
        }
        assert_eq!(picked(&selection), [3, 5, 7]);
        selection.toggle(5);
        assert_eq!(picked(&selection), [3, 7]);
        assert_eq!(selection.cursor(), Some(7), "never on something not picked");
        selection.extend_to(6);
        assert_eq!(picked(&selection), [5, 6], "from the last one touched");
        selection.toggle(5);
        selection.toggle(6);
        assert_eq!((selection.is_empty(), selection.cursor()), (true, None));
    }

    #[test]
    fn a_new_set_keeps_the_cursor_only_if_it_is_still_in_it() {
        let mut selection = Selection::default();
        selection.set([4, 1, 2], Some(2));
        assert_eq!(selection.cursor(), Some(2));
        selection.set([4, 1], Some(2));
        assert_eq!(selection.cursor(), Some(1));
        selection.set([], Some(2));
        assert_eq!(selection, Selection::default());
    }
}
