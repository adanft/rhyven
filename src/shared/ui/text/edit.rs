use super::TextCursorMap;
use crate::shared::ui::field::MASK;
use std::ops::Range;

// The 16 px launcher query may occupy at most 128 scalar positions: at scale 2,
// that reserves the 4096 px text-texture dimension for the widest glyph slots.
const MAX_TEXT_INPUT_SCALARS: usize = 128;
const HISTORY_LIMIT: usize = 32;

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
    Undo,
    Redo,
}

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct History {
    undo: std::collections::VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
}

/// UTF-8 text with a byte-indexed caret, selection anchor, and revision.
#[derive(PartialEq, Eq)]
pub struct TextInput {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
    revision: u64,
    /// Presentation only. Revealing a credential must not enable history or copy.
    password: bool,
    max_chars: usize,
    digits_only: bool,
    sensitive: bool,
    history: Option<Box<History>>,
}

impl std::fmt::Debug for TextInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextInput")
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

impl Default for TextInput {
    fn default() -> Self {
        Self::new(MAX_TEXT_INPUT_SCALARS, false)
    }
}

impl TextInput {
    /// Restrict the value, not the source: paste, typing and Compose all use `insert`.
    pub(crate) fn new(max_chars: usize, digits_only: bool) -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            anchor: None,
            revision: 0,
            password: false,
            max_chars: max_chars.min(MAX_TEXT_INPUT_SCALARS),
            digits_only,
            sensitive: false,
            history: None,
        }
    }

    /// A revealed credential remains sensitive. Neither history nor clipboard writes
    /// should depend on whether the eye button happens to be down.
    pub(crate) fn sensitive(mut self) -> Self {
        self.sensitive = true;
        self.history = None;
        self
    }

    pub(crate) fn can_copy(&self) -> bool {
        !self.sensitive
    }

    /// Marks this field as holding a secret.
    ///
    /// Two things follow, and both are about the same fact: the characters are not on screen.
    /// They are drawn as bullets, and a word-wise delete clears the whole field rather than the
    /// last word — because in a masked field there is no visible word boundary to delete back to,
    /// so "delete the last word" would remove an amount the user cannot predict.
    pub fn set_password(&mut self, password: bool) {
        if self.password == password {
            return;
        }
        self.password = password;
        if password {
            self.sensitive = true;
            self.history = None;
        }
        // The revision says which string every measurement of this field describes, and lifting
        // the mask changes that string without touching a character of the text. Advanced only
        // on a real change: a field that bumped it on every redraw would never hold a map long
        // enough to place its own caret.
        self.revision = self.revision.wrapping_add(1);
    }

    /// What a renderer should draw: the text itself, or one bullet per character.
    ///
    /// Per character rather than a fixed run, so the field still shows how much has been typed —
    /// which is the one piece of feedback a masked field can honestly give.
    pub fn display_text(&self) -> String {
        if !self.password {
            return self.text.clone();
        }
        MASK.repeat(self.text.chars().count())
    }

    /// Where the caret sits within `display_text()`.
    ///
    /// Every measurement of a field is taken over what it draws, so every offset handed to one
    /// has to be in that string's coordinates. Masked, a character becomes a mark of a different
    /// byte length, and the two only agree while the text is shown as itself.
    pub fn display_cursor(&self) -> usize {
        // The caret is always on a character boundary of the text, so this always answers.
        self.display_offset(self.cursor()).unwrap_or(0)
    }

    /// The selection expressed within `display_text()`, for the same reason.
    pub fn display_selection(&self) -> Option<Range<usize>> {
        let range = self.selection()?;
        Some(self.display_offset(range.start)?..self.display_offset(range.end)?)
    }

    /// Which offset in the text a `display_text()` offset names.
    ///
    /// Nothing when it names no boundary of the drawn string: a position measured in some other
    /// text cannot be turned into one in this one, and half a mark names no character at all.
    pub fn plain_offset(&self, display: usize) -> Option<usize> {
        if !self.password {
            return (display <= self.text.len() && self.text.is_char_boundary(display))
                .then_some(display);
        }
        if !display.is_multiple_of(MASK.len()) {
            return None;
        }
        self.text
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(self.text.len()))
            .nth(display / MASK.len())
    }

    /// Whether a measured map still describes what this field draws.
    ///
    /// Checked against the drawn string rather than the held one, because that is what was
    /// measured — a masked field whose text happens to share the marks' length would otherwise
    /// accept a map of a string nobody is editing.
    pub fn measures(&self, map: &TextCursorMap) -> bool {
        map.valid_for_len(self.display_len(), self.revision)
    }

    /// That same map, kept only while it does.
    pub fn measured<'a>(&self, map: Option<&'a TextCursorMap>) -> Option<&'a TextCursorMap> {
        map.filter(|map| self.measures(map))
    }

    /// How long `display_text()` is, without building it.
    fn display_len(&self) -> usize {
        if !self.password {
            return self.text.len();
        }
        MASK.len() * self.text.chars().count()
    }

    /// A text offset expressed in `display_text()`, or nothing when it names no character.
    fn display_offset(&self, plain: usize) -> Option<usize> {
        if plain > self.text.len() || !self.text.is_char_boundary(plain) {
            return None;
        }
        if !self.password {
            return Some(plain);
        }
        Some(MASK.len() * self.text[..plain].chars().count())
    }

    /// One question put to a map in the coordinates it measures, answered in the text's own.
    fn mapped(
        &self,
        map: Option<&TextCursorMap>,
        ask: impl FnOnce(&TextCursorMap, usize) -> Option<usize>,
    ) -> Option<usize> {
        ask(map?, self.display_cursor()).and_then(|at| self.plain_offset(at))
    }

    pub fn insert(&mut self, text: &str) -> bool {
        if text.is_empty()
            || text.len() > 4 * self.max_chars
            || text
                .chars()
                .any(|c| c.is_control() || (self.digits_only && !c.is_ascii_digit()))
        {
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
        if new_len > self.max_chars {
            return false;
        }
        self.replace(self.selection().unwrap_or(self.cursor..self.cursor), text);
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
        let cursor_map = self.measured(cursor_map);
        match action {
            EditAction::Undo => self.restore(false),
            EditAction::Redo => self.restore(true),
            // A word-wise delete in a masked field takes everything: see `set_password`.
            EditAction::Backspace { by_word } => {
                if by_word && self.password && self.selection().is_none() {
                    return self.clear();
                }
                self.delete_before(by_word, cursor_map)
            }
            EditAction::Delete { by_word } => {
                if by_word && self.password && self.selection().is_none() {
                    return self.clear();
                }
                self.delete_after(by_word, cursor_map)
            }
            EditAction::MoveLeft { extend, by_word } => {
                let destination = if by_word {
                    self.previous_boundary(true)
                } else {
                    self.mapped(cursor_map, |map, at| map.visual_move(at, true))
                        .unwrap_or_else(|| self.previous_boundary(false))
                };
                self.move_for_keyboard(destination, extend, true)
            }
            EditAction::MoveRight { extend, by_word } => {
                let destination = if by_word {
                    self.next_boundary(true)
                } else {
                    self.mapped(cursor_map, |map, at| map.visual_move(at, false))
                        .unwrap_or_else(|| self.next_boundary(false))
                };
                self.move_for_keyboard(destination, extend, false)
            }
            EditAction::Home { extend } => self.move_cursor(0, extend),
            EditAction::End { extend } => self.move_cursor(self.text.len(), extend),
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
        self.replace(0..self.text.len(), "");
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
        if self.password {
            return self.apply(EditAction::SelectAll);
        }
        let range = self
            .measured(cursor_map)
            .zip(self.display_offset(position))
            .and_then(|(map, at)| map.word_range_at(at))
            .and_then(|range| Some(self.plain_offset(range.start)?..self.plain_offset(range.end)?))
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
            self.replace(range, "");
            return true;
        }
        let start = if by_word {
            self.mapped(map, TextCursorMap::word_before)
                .unwrap_or_else(|| self.previous_boundary(true))
        } else {
            self.mapped(map, TextCursorMap::cluster_before)
                .unwrap_or_else(|| self.previous_boundary(false))
        };
        if start == self.cursor {
            return false;
        }
        self.replace(start..self.cursor, "");
        true
    }

    fn delete_after(&mut self, by_word: bool, map: Option<&TextCursorMap>) -> bool {
        if let Some(range) = self.selection() {
            self.replace(range, "");
            return true;
        }
        let end = if by_word {
            self.mapped(map, TextCursorMap::word_after)
                .unwrap_or_else(|| self.next_boundary(true))
        } else {
            self.mapped(map, TextCursorMap::cluster_after)
                .unwrap_or_else(|| self.next_boundary(false))
        };
        if end == self.cursor {
            return false;
        }
        self.replace(self.cursor..end, "");
        true
    }

    fn restore(&mut self, redo: bool) -> bool {
        let Some(history) = self.history.as_mut() else {
            return false;
        };
        let Some(mut state) = (if redo {
            history.redo.pop()
        } else {
            history.undo.pop_back()
        }) else {
            return false;
        };
        std::mem::swap(&mut self.text, &mut state.text);
        std::mem::swap(&mut self.cursor, &mut state.cursor);
        std::mem::swap(&mut self.anchor, &mut state.anchor);
        if redo {
            history.undo.push_back(state);
        } else {
            history.redo.push(state);
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    fn replace(&mut self, range: Range<usize>, replacement: &str) {
        if !self.sensitive {
            let history = self.history.get_or_insert_with(Default::default);
            history.redo.clear();
            if history.undo.len() == HISTORY_LIMIT {
                history.undo.pop_front();
            }
            history.undo.push_back(Snapshot {
                text: self.text.clone(),
                cursor: self.cursor,
                anchor: self.anchor,
            });
        }
        self.text.replace_range(range.clone(), replacement);
        self.cursor = range.start + replacement.len();
        self.anchor = None;
        self.revision = self.revision.wrapping_add(1);
    }

    fn move_cursor(&mut self, destination: usize, extend: bool) -> bool {
        if !extend {
            return self.place_caret(destination);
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
        if by_word && self.password {
            0
        } else if by_word {
            word_boundary_before(&self.text, self.cursor)
        } else {
            previous_char_boundary(&self.text, self.cursor)
        }
    }

    fn next_boundary(&self, by_word: bool) -> usize {
        if by_word && self.password {
            self.text.len()
        } else if by_word {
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
    fn digit_limits_apply_to_the_result_and_invalid_replacements_are_atomic() {
        let mut field = TextInput::new(6, true);
        assert!(field.insert("001234"));
        field.move_to(2, true);
        let revision = field.revision();
        for invalid in ["12345", "4a", "١", "-3", "7\n"] {
            assert!(!field.insert(invalid));
            assert_eq!(field.text(), "001234");
            assert_eq!(field.selected_text(), Some("1234"));
            assert_eq!(field.revision(), revision);
        }
        assert!(field.insert("0056"));
        assert_eq!(field.text(), "000056");
    }

    #[test]
    fn undo_restores_utf8_selection_and_only_accepted_edits_discard_redo() {
        let mut field = TextInput::new(3, false);
        field.insert("aé🙂");
        field.move_to(1, true);
        field.insert("ñ");
        let revision = field.revision();
        assert!(field.apply(EditAction::Undo));
        assert_ne!(field.revision(), revision);
        assert_eq!(field.selected_text(), Some("é🙂"));
        assert_eq!(field.cursor(), 1);
        assert!(!field.insert("xyz"));
        assert!(field.apply(EditAction::Redo));
        assert_eq!(field.text(), "añ");
        assert_eq!(field.cursor(), "añ".len());
        assert!(field.apply(EditAction::Undo));
        assert!(field.clear());
        assert!(!field.apply(EditAction::Redo));
    }

    #[test]
    fn history_evicts_the_oldest_edit() {
        let mut field = TextInput::default();
        for _ in 0..=HISTORY_LIMIT {
            assert!(field.insert("x"));
        }
        for _ in 0..HISTORY_LIMIT {
            assert!(field.apply(EditAction::Undo));
        }
        assert!(!field.apply(EditAction::Undo));
        assert_eq!(field.text(), "x");
    }

    #[test]
    fn masking_drops_existing_history_and_reveal_does_not_reenable_it() {
        let mut field = TextInput::default();
        field.insert("sample");
        field.set_password(true);
        assert!(!field.apply(EditAction::Undo));
        field.move_to(3, true);
        assert!(field.apply(EditAction::Backspace { by_word: true }));
        assert_eq!(field.text(), "sam");
        field.set_password(false);
        assert_eq!(field.display_text(), "sam");
        assert!(!field.can_copy());
        assert!(!format!("{field:?}").contains("sam"));
        field.clear();
        assert!(!field.apply(EditAction::Undo));
        assert!(!field.apply(EditAction::Redo));
    }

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
