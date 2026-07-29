//! Pure, UTF-8-safe editing state for the launcher search field.

use std::ops::Range;

/// An edit command independent of Wayland keycodes and rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditAction {
    Backspace { by_word: bool },
    Delete { by_word: bool },
    MoveLeft { extend: bool, by_word: bool },
    MoveRight { extend: bool, by_word: bool },
    Home { extend: bool },
    End { extend: bool },
    SelectAll,
}

/// UTF-8 text with a byte-indexed caret and optional selection anchor.
///
/// Both indices always point to a Unicode scalar boundary. Byte indices avoid a
/// second character-index cache while keeping slicing and replacement safe.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

impl SearchQuery {
    pub fn insert(&mut self, text: &str) -> bool {
        if text.is_empty() || text.chars().any(char::is_control) {
            return false;
        }
        self.replace_selection(text);
        true
    }

    pub fn apply(&mut self, action: EditAction) -> bool {
        match action {
            EditAction::Backspace { by_word } => self.delete_before(by_word),
            EditAction::Delete { by_word } => self.delete_after(by_word),
            EditAction::MoveLeft { extend, by_word } => {
                self.move_for_keyboard(self.previous_boundary(by_word), extend, true)
            }
            EditAction::MoveRight { extend, by_word } => {
                self.move_for_keyboard(self.next_boundary(by_word), extend, false)
            }
            EditAction::Home { extend } => self.move_for_keyboard(0, extend, true),
            EditAction::End { extend } => self.move_for_keyboard(self.text.len(), extend, false),
            EditAction::SelectAll => {
                if self.text.is_empty()
                    || (self.cursor == self.text.len() && self.anchor == Some(0))
                {
                    false
                } else {
                    self.cursor = self.text.len();
                    self.anchor = Some(0);
                    true
                }
            }
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        self.anchor.and_then(|anchor| {
            let range = anchor.min(self.cursor)..anchor.max(self.cursor);
            (!range.is_empty()).then_some(range)
        })
    }

    /// Returns the selected UTF-8 text, if there is a non-empty selection.
    pub fn selected_text(&self) -> Option<&str> {
        self.selection().map(|range| &self.text[range])
    }

    /// Moves the caret to a UTF-8 scalar boundary, optionally extending from
    /// the current caret. Pointer dragging uses this instead of synthesizing
    /// keyboard navigation events.
    pub fn move_to(&mut self, destination: usize, extend: bool) -> bool {
        if destination > self.text.len() || !self.text.is_char_boundary(destination) {
            return false;
        }
        self.move_cursor(destination, extend)
    }

    /// Places the caret exactly at a UTF-8 scalar boundary and clears any selection.
    ///
    /// Pointer clicks use absolute placement, unlike keyboard navigation which collapses an
    /// existing selection toward the navigation direction.
    pub fn place_caret(&mut self, position: usize) -> bool {
        if position > self.text.len() || !self.text.is_char_boundary(position) {
            return false;
        }
        let changed = self.cursor != position || self.anchor.is_some();
        self.cursor = position;
        self.anchor = None;
        changed
    }

    /// Selects the word at `position`, preferring the word immediately before a boundary.
    ///
    /// The position must be a UTF-8 scalar boundary, as produced by pointer hit testing.
    pub fn select_word_at(&mut self, position: usize) -> bool {
        let Some(range) = word_range_at(&self.text, position) else {
            return false;
        };
        if self.cursor == range.end && self.anchor == Some(range.start) {
            return false;
        }
        self.cursor = range.end;
        self.anchor = Some(range.start);
        true
    }

    fn delete_before(&mut self, by_word: bool) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range(range);
            return true;
        }
        let start = self.previous_boundary(by_word);
        if start == self.cursor {
            return false;
        }
        self.delete_range(start..self.cursor);
        true
    }

    fn delete_after(&mut self, by_word: bool) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range(range);
            return true;
        }
        let end = self.next_boundary(by_word);
        if end == self.cursor {
            return false;
        }
        self.delete_range(self.cursor..end);
        true
    }

    fn delete_range(&mut self, range: Range<usize>) {
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = None;
    }

    fn replace_selection(&mut self, replacement: &str) {
        let range = self.selection().unwrap_or(self.cursor..self.cursor);
        self.text.replace_range(range.clone(), replacement);
        self.cursor = range.start + replacement.len();
        self.anchor = None;
    }

    fn move_cursor(&mut self, destination: usize, extend: bool) -> bool {
        if !extend {
            if destination == self.cursor {
                return false;
            }
            self.cursor = destination;
            return true;
        }
        if destination == self.cursor {
            return false;
        }
        if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = destination;
        true
    }

    fn move_for_keyboard(
        &mut self,
        destination: usize,
        extend: bool,
        collapse_to_start: bool,
    ) -> bool {
        if !extend && self.selection().is_some() {
            return self.collapse_selection(collapse_to_start);
        }
        self.move_cursor(destination, extend)
    }

    fn collapse_selection(&mut self, to_start: bool) -> bool {
        let Some(range) = self.selection() else {
            return false;
        };
        self.cursor = if to_start { range.start } else { range.end };
        self.anchor = None;
        true
    }

    fn previous_boundary(&self, by_word: bool) -> usize {
        if !by_word {
            return previous_char_boundary(&self.text, self.cursor);
        }
        word_boundary_before(&self.text, self.cursor)
    }

    fn next_boundary(&self, by_word: bool) -> usize {
        if !by_word {
            return next_char_boundary(&self.text, self.cursor);
        }
        word_boundary_after(&self.text, self.cursor)
    }
}

fn previous_char_boundary(text: &str, cursor: usize) -> usize {
    text[..cursor]
        .char_indices()
        .next_back()
        .map_or(0, |(index, _)| index)
}

fn next_char_boundary(text: &str, cursor: usize) -> usize {
    text[cursor..]
        .chars()
        .next()
        .map_or(cursor, |character| cursor + character.len_utf8())
}

fn is_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn word_range_at(text: &str, position: usize) -> Option<Range<usize>> {
    if position > text.len() || !text.is_char_boundary(position) {
        return None;
    }
    let word_position = if text[position..].chars().next().is_some_and(is_word) {
        position
    } else {
        let previous = previous_char_boundary(text, position);
        (previous < position && text[previous..].chars().next().is_some_and(is_word))
            .then_some(previous)?
    };
    let mut start = word_position;
    while start > 0 && text[..start].chars().next_back().is_some_and(is_word) {
        start = previous_char_boundary(text, start);
    }
    let mut end = word_position;
    while end < text.len() && text[end..].chars().next().is_some_and(is_word) {
        end = next_char_boundary(text, end);
    }
    Some(start..end)
}

fn word_boundary_before(text: &str, cursor: usize) -> usize {
    let mut position = cursor;
    while position > 0
        && text[..position]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        position = previous_char_boundary(text, position);
    }
    let word = text[..position].chars().next_back().is_some_and(is_word);
    while position > 0
        && text[..position]
            .chars()
            .next_back()
            .is_some_and(|c| is_word(c) == word)
    {
        position = previous_char_boundary(text, position);
    }
    position
}

fn word_boundary_after(text: &str, cursor: usize) -> usize {
    let mut position = cursor;
    while position < text.len()
        && text[position..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
    {
        position = next_char_boundary(text, position);
    }
    let word = text[position..].chars().next().is_some_and(is_word);
    while position < text.len()
        && text[position..]
            .chars()
            .next()
            .is_some_and(|c| is_word(c) == word)
    {
        position = next_char_boundary(text, position);
    }
    position
}

#[cfg(test)]
mod tests {
    use super::{EditAction, SearchQuery};

    #[test]
    fn edits_utf8_at_the_caret_without_splitting_scalars() {
        let mut query = SearchQuery::default();
        assert!(query.insert("café"));
        assert!(query.apply(EditAction::MoveLeft {
            extend: false,
            by_word: false
        }));
        assert!(query.insert("!"));
        assert_eq!(query.text(), "caf!é");
        assert!(query.apply(EditAction::Backspace { by_word: false }));
        assert_eq!(query.text(), "café");
    }

    #[test]
    fn shifted_motion_selects_and_insert_replaces_selection() {
        let mut query = SearchQuery::default();
        query.insert("hello");
        query.apply(EditAction::MoveLeft {
            extend: true,
            by_word: false,
        });
        query.apply(EditAction::MoveLeft {
            extend: true,
            by_word: false,
        });
        assert_eq!(query.selection(), Some(3..5));
        query.insert("p");
        assert_eq!(query.text(), "help");
        assert_eq!(query.cursor(), 4);
        assert_eq!(query.selection(), None);
    }

    #[test]
    fn unshifted_motion_collapses_selection_in_motion_direction() {
        let mut query = SearchQuery::default();
        query.insert("hello");
        query.apply(EditAction::Home { extend: true });
        query.apply(EditAction::MoveRight {
            extend: false,
            by_word: false,
        });
        assert_eq!(query.cursor(), 5);
        assert_eq!(query.selection(), None);
        query.apply(EditAction::Home { extend: false });
        query.apply(EditAction::End { extend: true });
        query.apply(EditAction::MoveLeft {
            extend: false,
            by_word: false,
        });
        assert_eq!(query.cursor(), 0);
    }

    #[test]
    fn left_at_the_start_of_a_reverse_selection_keeps_the_caret_at_the_start() {
        let mut query = SearchQuery::default();
        query.insert("hello");
        assert!(query.apply(EditAction::Home { extend: true }));
        assert_eq!(query.selection(), Some(0..5));
        assert_eq!(query.cursor(), 0);

        assert!(query.apply(EditAction::MoveLeft {
            extend: false,
            by_word: false,
        }));
        assert_eq!(query.cursor(), 0);
        assert_eq!(query.selection(), None);
    }

    #[test]
    fn word_deletion_includes_adjacent_whitespace_and_keeps_punctuation_distinct() {
        let mut query = SearchQuery::default();
        query.insert("open_file --force now");
        query.apply(EditAction::Backspace { by_word: true });
        assert_eq!(query.text(), "open_file --force ");
        query.apply(EditAction::Backspace { by_word: true });
        assert_eq!(query.text(), "open_file --");
        query.apply(EditAction::Home { extend: false });
        query.apply(EditAction::Delete { by_word: true });
        assert_eq!(query.text(), " --");
    }

    #[test]
    fn select_all_and_controls_are_safe_noops_when_inapplicable() {
        let mut query = SearchQuery::default();
        assert!(!query.insert("\n"));
        assert!(!query.apply(EditAction::SelectAll));
        query.insert("東京");
        assert!(query.apply(EditAction::SelectAll));
        assert_eq!(query.selection(), Some(0..6));
        assert!(query.apply(EditAction::Delete { by_word: false }));
        assert!(query.text().is_empty());
    }

    #[test]
    fn pointer_drag_extends_selection_from_the_pressed_boundary() {
        let mut query = SearchQuery::default();
        query.insert("aéz");

        assert!(query.move_to(1, false));
        assert!(query.move_to(3, true));
        assert_eq!(query.selection(), Some(1..3));
        assert_eq!(query.selected_text(), Some("é"));
        assert!(!query.move_to(2, true));
    }

    #[test]
    fn pointer_caret_placement_clears_selection_at_the_clicked_boundary() {
        let mut query = SearchQuery::default();
        query.insert("aéz");
        assert!(query.apply(EditAction::SelectAll));

        assert!(query.place_caret(3));
        assert_eq!(query.cursor(), 3);
        assert_eq!(query.selection(), None);
        assert!(!query.place_caret(2));
        assert_eq!(query.cursor(), 3);
    }

    #[test]
    fn double_click_selection_uses_the_word_at_or_before_the_pointer_boundary() {
        let mut query = SearchQuery::default();
        query.insert("open file café!");

        assert!(query.select_word_at(7));
        assert_eq!(query.selected_text(), Some("file"));
        assert!(query.select_word_at(13));
        assert_eq!(query.selected_text(), Some("café"));
        assert!(!query.select_word_at(15));
        assert_eq!(query.selected_text(), Some("café"));
    }
}
