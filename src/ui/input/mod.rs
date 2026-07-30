use super::{LineMetrics, Rect};
use std::ops::Range;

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

/// UTF-8 text with a byte-indexed caret and optional selection anchor.
///
/// Both indices always point to a Unicode scalar boundary. Byte indices avoid a
/// second character-index cache while keeping slicing and replacement safe.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TextInput {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

impl TextInput {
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

/// Caller-provided space reserved around editable text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputInsets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl InputInsets {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// Caller-owned bounds and insets used to derive editable text geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputLayout {
    pub bounds: Rect,
    pub insets: InputInsets,
}

impl InputLayout {
    pub const fn new(bounds: Rect, insets: InputInsets) -> Self {
        Self { bounds, insets }
    }

    pub fn text_bounds(self) -> Rect {
        Rect::new(
            self.bounds.x + self.insets.left,
            self.bounds.y + self.insets.top,
            (self.bounds.width - self.insets.left - self.insets.right).max(0.0),
            (self.bounds.height - self.insets.top - self.insets.bottom).max(0.0),
        )
    }

    /// Derives the editable viewport and centers the face's actual line box in it.
    pub fn viewport(self, metrics: LineMetrics) -> InputViewport {
        let clip_bounds = self.text_bounds();
        let line_top = clip_bounds.y + (clip_bounds.height - metrics.line_height) * 0.5;
        let glyph_height = metrics.ascender - metrics.descender;
        let baseline_y = line_top + (metrics.line_height - glyph_height) * 0.5 + metrics.ascender;
        InputViewport {
            clip_bounds,
            line_bounds: Rect::new(
                clip_bounds.x,
                baseline_y - metrics.ascender,
                clip_bounds.width,
                glyph_height,
            ),
            baseline_y,
        }
    }
}

/// The viewport and line geometry for editable text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputViewport {
    pub clip_bounds: Rect,
    pub line_bounds: Rect,
    pub baseline_y: f32,
}

impl InputViewport {
    /// Returns the leftward content offset that makes a caret visible.
    pub fn scroll_offset(self, caret_offset: f32, caret_width: f32) -> f32 {
        let visible_width = (self.clip_bounds.width - caret_width.max(0.0)).max(0.0);
        (caret_offset - visible_width).max(0.0)
    }

    /// Returns an editor caret width for a physical font size.
    pub fn caret_width(text_size: f32) -> f32 {
        (text_size * 0.08).max(1.0)
    }
}

/// Chooses the UTF-8 scalar boundary nearest to a horizontal text offset.
///
/// `advance` must return the physical-pixel advance of each scalar using the
/// same font settings as the rendered text. Negative or non-finite advances
/// are ignored so an invalid external metric cannot move the caret backwards.
pub fn nearest_text_boundary(text: &str, x: f32, mut advance: impl FnMut(char) -> f32) -> usize {
    if !x.is_finite() || x <= 0.0 {
        return 0;
    }

    let mut boundary = 0;
    let mut offset = 0.0;
    for character in text.chars() {
        let next_boundary = boundary + character.len_utf8();
        let advance = advance(character);
        let next_offset = offset
            + if advance.is_finite() {
                advance.max(0.0)
            } else {
                0.0
            };
        if x < offset + (next_offset - offset) * 0.5 {
            return boundary;
        }
        boundary = next_boundary;
        offset = next_offset;
    }
    boundary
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
    use super::{
        EditAction, InputInsets, InputLayout, InputViewport, TextInput, nearest_text_boundary,
    };
    use crate::ui::{LineMetrics, Rect};

    #[test]
    fn edits_utf8_at_the_caret_without_splitting_scalars() {
        let mut input = TextInput::default();
        assert!(input.insert("caf\u{e9}"));
        assert!(input.apply(EditAction::MoveLeft {
            extend: false,
            by_word: false,
        }));
        assert!(input.insert("!"));
        assert_eq!(input.text(), "caf!\u{e9}");
        assert!(input.apply(EditAction::Backspace { by_word: false }));
        assert_eq!(input.text(), "caf\u{e9}");
    }

    #[test]
    fn selection_replaces_and_unshifted_motion_collapses_in_direction() {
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
        input.insert("p");
        assert_eq!(input.text(), "help");
        input.apply(EditAction::Home { extend: true });
        assert!(input.apply(EditAction::MoveRight {
            extend: false,
            by_word: false,
        }));
        assert_eq!(input.cursor(), 4);
        assert_eq!(input.selection(), None);
    }

    #[test]
    fn word_edits_and_pointer_selection_preserve_utf8_boundaries() {
        let mut input = TextInput::default();
        input.insert("open file caf\u{e9}!");
        assert!(input.select_word_at(13));
        assert_eq!(input.selected_text(), Some("caf\u{e9}"));
        assert!(input.place_caret(3));
        assert!(!input.place_caret(14));
        assert!(input.apply(EditAction::Backspace { by_word: true }));
        assert_eq!(input.text(), "n file caf\u{e9}!");
    }

    #[test]
    fn nearest_boundary_uses_utf8_scalar_offsets() {
        let text = "a\u{e9}z";
        let advance = |_| 4.0;
        assert_eq!(nearest_text_boundary(text, -1.0, advance), 0);
        assert_eq!(nearest_text_boundary(text, 1.9, advance), 0);
        assert_eq!(nearest_text_boundary(text, 2.0, advance), 1);
        assert_eq!(nearest_text_boundary(text, 9.0, advance), 3);
        assert_eq!(nearest_text_boundary(text, 100.0, advance), text.len());
    }

    #[test]
    fn caller_provided_insets_define_the_clipped_editable_bounds() {
        let layout = InputLayout::new(
            Rect::new(32.0, 302.0, 424.0, 42.0),
            InputInsets::new(20.0, 6.0, 32.0, 6.0),
        );
        let viewport = layout.viewport(LineMetrics {
            ascender: 11.0,
            descender: -3.0,
            line_height: 18.0,
        });

        assert_eq!(viewport.clip_bounds, Rect::new(52.0, 308.0, 372.0, 30.0));
        assert_eq!(viewport.line_bounds, Rect::new(52.0, 316.0, 372.0, 14.0));
        assert_eq!(viewport.baseline_y, 327.0);
    }

    #[test]
    fn viewport_clamps_small_bounds_and_scrolls_only_after_the_caret_reaches_the_edge() {
        let layout = InputLayout::new(
            Rect::new(0.0, 0.0, 20.0, 10.0),
            InputInsets::new(12.0, 6.0, 12.0, 6.0),
        );
        assert_eq!(layout.text_bounds(), Rect::new(12.0, 6.0, 0.0, 0.0));

        let viewport = InputLayout::new(
            Rect::new(0.0, 0.0, 100.0, 42.0),
            InputInsets::new(20.0, 6.0, 32.0, 6.0),
        )
        .viewport(LineMetrics {
            ascender: 11.0,
            descender: -3.0,
            line_height: 14.0,
        });
        assert_eq!(viewport.scroll_offset(47.0, 1.0), 0.0);
        assert_eq!(viewport.scroll_offset(70.0, 1.0), 23.0);
        assert_eq!(InputViewport::caret_width(8.0), 1.0);
    }
}
