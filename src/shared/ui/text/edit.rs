use super::TextCursorMap;
use std::ops::Range;

// The 16 px launcher query may occupy at most 128 scalar positions: at scale 2,
// that reserves the 4096 px text-texture dimension for the widest glyph slots.
const MAX_TEXT_INPUT_SCALARS: usize = 128;

/// An edit command independent of platform keycodes and rendering.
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

/// UTF-8 text with a byte-indexed caret, selection anchor, and revision.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TextInput {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
    revision: u64,
    /// Whether this field holds a secret, which changes how it is drawn and how it is edited.
    password: bool,
}

impl TextInput {
    /// Marks this field as holding a secret.
    ///
    /// Staged with `display_text`: nothing sets it yet. Both exist so the two credential prompts
    /// that need them — a wireless passphrase and a Bluetooth PIN — start from something already
    /// proven, and the allowance goes when the first of those lands.
    #[allow(dead_code)]
    ///
    /// Two things follow, and both are about the same fact: the characters are not on screen.
    /// They are drawn as bullets, and a word-wise delete clears the whole field rather than the
    /// last word — because in a masked field there is no visible word boundary to delete back to,
    /// so "delete the last word" would remove an amount the user cannot predict.
    pub fn set_password(&mut self, password: bool) {
        self.password = password;
    }

    /// What a renderer should draw: the text itself, or one bullet per character.
    ///
    /// Staged alongside `set_password`.
    ///
    /// Per character rather than a fixed run, so the field still shows how much has been typed —
    /// which is the one piece of feedback a masked field can honestly give.
    #[allow(dead_code)]
    pub fn display_text(&self) -> String {
        if !self.password {
            return self.text.clone();
        }
        "\u{2022}".repeat(self.text.chars().count())
    }

    pub fn insert(&mut self, text: &str) -> bool {
        if text.is_empty() || text.chars().any(char::is_control) {
            return false;
        }
        let replaced = self
            .selection()
            .map_or(0, |range| self.text[range].chars().count());
        let new_len = self
            .text
            .chars()
            .count()
            .saturating_sub(replaced)
            .saturating_add(text.chars().count());
        if new_len > MAX_TEXT_INPUT_SCALARS {
            return false;
        }
        self.replace_selection(text);
        true
    }

    pub fn apply(&mut self, action: EditAction) -> bool {
        self.apply_with_cursor_map(action, None)
    }

    pub fn apply_with_cursor_map(
        &mut self,
        action: EditAction,
        cursor_map: Option<&TextCursorMap>,
    ) -> bool {
        let cursor_map = cursor_map.filter(|map| map.valid_for(&self.text, self.revision));
        match action {
            // A word-wise delete in a masked field takes everything: see `set_password`.
            EditAction::Backspace { by_word } => {
                if by_word && self.password {
                    return self.clear();
                }
                self.delete_before(by_word, cursor_map)
            }
            EditAction::Delete { by_word } => {
                if by_word && self.password {
                    return self.clear();
                }
                self.delete_after(by_word, cursor_map)
            }
            EditAction::MoveLeft { extend, by_word } => {
                let destination = if by_word {
                    self.previous_boundary(true)
                } else {
                    cursor_map
                        .and_then(|map| map.visual_move(self.cursor, true))
                        .unwrap_or_else(|| self.previous_boundary(false))
                };
                self.move_for_keyboard(destination, extend, true)
            }
            EditAction::MoveRight { extend, by_word } => {
                let destination = if by_word {
                    self.next_boundary(true)
                } else {
                    cursor_map
                        .and_then(|map| map.visual_move(self.cursor, false))
                        .unwrap_or_else(|| self.next_boundary(false))
                };
                self.move_for_keyboard(destination, extend, false)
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

    /// Empties the field, reporting whether anything was there.
    pub fn clear(&mut self) -> bool {
        if self.text.is_empty() {
            return false;
        }
        self.text.clear();
        self.cursor = 0;
        self.anchor = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn selection(&self) -> Option<Range<usize>> {
        self.anchor.and_then(|anchor| {
            let range = anchor.min(self.cursor)..anchor.max(self.cursor);
            (!range.is_empty()).then_some(range)
        })
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection().map(|range| &self.text[range])
    }

    pub fn move_to(&mut self, destination: usize, extend: bool) -> bool {
        if destination > self.text.len() || !self.text.is_char_boundary(destination) {
            return false;
        }
        self.move_cursor(destination, extend)
    }

    pub fn place_caret(&mut self, position: usize) -> bool {
        if position > self.text.len() || !self.text.is_char_boundary(position) {
            return false;
        }
        let changed = self.cursor != position || self.anchor.is_some();
        self.cursor = position;
        self.anchor = None;
        changed
    }

    pub fn select_word_at_with_cursor_map(
        &mut self,
        position: usize,
        cursor_map: Option<&TextCursorMap>,
    ) -> bool {
        let range = cursor_map
            .filter(|map| map.valid_for(&self.text, self.revision))
            .and_then(|map| map.word_range_at(position))
            .or_else(|| word_range_at(&self.text, position));
        let Some(range) = range else {
            return false;
        };
        if self.cursor == range.end && self.anchor == Some(range.start) {
            return false;
        }
        self.cursor = range.end;
        self.anchor = Some(range.start);
        true
    }

    fn delete_before(&mut self, by_word: bool, map: Option<&TextCursorMap>) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range(range);
            return true;
        }
        let start = if by_word {
            map.and_then(|map| map.word_before(self.cursor))
                .unwrap_or_else(|| self.previous_boundary(true))
        } else {
            map.and_then(|map| map.cluster_before(self.cursor))
                .unwrap_or_else(|| self.previous_boundary(false))
        };
        if start == self.cursor {
            return false;
        }
        self.delete_range(start..self.cursor);
        true
    }

    fn delete_after(&mut self, by_word: bool, map: Option<&TextCursorMap>) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range(range);
            return true;
        }
        let end = if by_word {
            map.and_then(|map| map.word_after(self.cursor))
                .unwrap_or_else(|| self.next_boundary(true))
        } else {
            map.and_then(|map| map.cluster_after(self.cursor))
                .unwrap_or_else(|| self.next_boundary(false))
        };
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
        self.revision = self.revision.wrapping_add(1);
    }

    fn replace_selection(&mut self, replacement: &str) {
        let range = self.selection().unwrap_or(self.cursor..self.cursor);
        self.text.replace_range(range.clone(), replacement);
        self.cursor = range.start + replacement.len();
        self.anchor = None;
        self.revision = self.revision.wrapping_add(1);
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
        if by_word {
            word_boundary_before(&self.text, self.cursor)
        } else {
            previous_char_boundary(&self.text, self.cursor)
        }
    }

    fn next_boundary(&self, by_word: bool) -> usize {
        if by_word {
            word_boundary_after(&self.text, self.cursor)
        } else {
            next_char_boundary(&self.text, self.cursor)
        }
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
            .is_some_and(|character| is_word(character) == word)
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
            .is_some_and(|character| is_word(character) == word)
    {
        position = next_char_boundary(text, position);
    }
    position
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_utf8_selection_without_splitting_scalars() {
        let mut input = TextInput::default();
        assert!(input.insert("cafe\u{301} \u{1f4bb}"));
        assert!(input.apply(EditAction::MoveLeft {
            extend: true,
            by_word: false
        }));
        assert!(input.insert("x"));
        assert_eq!(input.text(), "cafe\u{301} x");
    }

    #[test]
    fn unshifted_motion_collapses_selection_in_direction() {
        let mut input = TextInput::default();
        input.insert("hello");
        input.apply(EditAction::MoveLeft {
            extend: true,
            by_word: false,
        });
        input.apply(EditAction::MoveLeft {
            extend: true,
            by_word: false,
        });
        assert_eq!(input.selection(), Some(3..5));
        assert!(input.apply(EditAction::MoveLeft {
            extend: false,
            by_word: false
        }));
        assert_eq!(input.cursor(), 3);
        assert_eq!(input.selection(), None);
    }

    #[test]
    fn rejects_excess_typed_text_without_changing_the_query() {
        let mut input = TextInput::default();
        assert!(input.insert(&"x".repeat(MAX_TEXT_INPUT_SCALARS)));
        assert!(input.apply(EditAction::MoveLeft {
            extend: true,
            by_word: false,
        }));
        let cursor = input.cursor();
        let selection = input.selection();

        assert!(!input.insert("yz"));

        assert_eq!(input.text(), "x".repeat(MAX_TEXT_INPUT_SCALARS));
        assert_eq!(input.cursor(), cursor);
        assert_eq!(input.selection(), selection);
    }

    #[test]
    fn rejects_excess_unicode_insertions_without_splitting_a_grapheme() {
        let mut input = TextInput::default();
        assert!(input.insert(&"x".repeat(MAX_TEXT_INPUT_SCALARS - 1)));
        assert!(!input.insert("e\u{301}"));

        assert_eq!(input.text(), "x".repeat(MAX_TEXT_INPUT_SCALARS - 1));
        assert!(input.text().is_char_boundary(input.cursor()));
    }

    #[test]
    fn a_password_field_draws_one_bullet_per_character() {
        let mut input = TextInput::default();
        input.insert("hunter2");

        // Plain until it is told otherwise.
        assert_eq!(input.display_text(), "hunter2");

        input.set_password(true);
        // One per character rather than a fixed run: how much has been typed is the one piece of
        // feedback a masked field can honestly give.
        assert_eq!(input.display_text(), "•••••••");
        // The value itself is untouched — masking is a drawing decision, not an edit.
        assert_eq!(input.text(), "hunter2");
    }

    #[test]
    fn a_word_delete_in_a_masked_field_takes_everything() {
        let mut input = TextInput::default();
        input.insert("one two three");
        input.set_password(true);

        assert!(input.apply(EditAction::Backspace { by_word: true }));

        // There is no visible word boundary to delete back to, so deleting "the last word" would
        // remove an amount the user cannot predict.
        assert!(input.text().is_empty());
        assert_eq!(input.cursor(), 0);
    }

    #[test]
    fn a_word_delete_forward_in_a_masked_field_takes_everything_too() {
        let mut input = TextInput::default();
        input.insert("one two three");
        input.set_password(true);
        input.move_to(0, false);

        assert!(input.apply(EditAction::Delete { by_word: true }));

        assert!(input.text().is_empty());
    }

    #[test]
    fn a_plain_field_still_deletes_only_a_word() {
        let mut input = TextInput::default();
        input.insert("one two");

        input.apply(EditAction::Backspace { by_word: true });

        // Unmasked, the boundary is visible and the ordinary behaviour is what the user expects.
        assert_eq!(input.text(), "one ");
    }

    #[test]
    fn a_single_character_delete_is_unchanged_by_masking() {
        let mut input = TextInput::default();
        input.insert("abc");
        input.set_password(true);

        input.apply(EditAction::Backspace { by_word: false });

        // Only the word-wise form changes; one character is still one character.
        assert_eq!(input.text(), "ab");
    }

    #[test]
    fn clearing_an_empty_field_reports_no_change() {
        let mut input = TextInput::default();

        assert!(!input.clear());
        // A revision that advanced on a no-op would redraw a field nothing happened to.
        assert_eq!(input.revision(), 0);
    }
}
