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
    revision: u64,
}

/// Immutable shaped cursor data owned by the renderer boundary.
///
/// The UI stores only UTF-8 byte offsets and physical coordinates; it does not
/// depend on Pango or any platform FFI. A map is usable only for the exact text
/// revision that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct TextCursorMap {
    revision: u64,
    text_len: usize,
    stops: Vec<CursorStop>,
    word_stops: Vec<usize>,
    selection: Option<Range<usize>>,
    selection_intervals: Vec<Range<f32>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CursorStop {
    pub byte: usize,
    pub strong_x: f32,
    pub visual_left: usize,
    pub visual_right: usize,
}

impl TextCursorMap {
    pub(crate) fn from_shaped(
        revision: u64,
        text_len: usize,
        stops: Vec<CursorStop>,
        word_stops: Vec<usize>,
        selection: Option<Range<usize>>,
        selection_intervals: Vec<Range<f32>>,
    ) -> Self {
        Self {
            revision,
            text_len,
            stops,
            word_stops,
            selection,
            selection_intervals,
        }
    }

    pub fn valid_for(&self, text: &str, revision: u64) -> bool {
        self.revision == revision && self.text_len == text.len()
    }

    pub fn caret_x(&self, byte: usize) -> Option<f32> {
        self.stops
            .iter()
            .find(|stop| stop.byte == byte)
            .map(|stop| stop.strong_x)
    }

    pub fn pointer_stop(&self, x: f32) -> Option<usize> {
        self.stops
            .iter()
            .min_by(|left, right| {
                (left.strong_x - x)
                    .abs()
                    .total_cmp(&(right.strong_x - x).abs())
            })
            .map(|stop| stop.byte)
    }

    pub fn visual_move(&self, byte: usize, left: bool) -> Option<usize> {
        self.stops
            .iter()
            .find(|stop| stop.byte == byte)
            .map(|stop| {
                if left {
                    stop.visual_left
                } else {
                    stop.visual_right
                }
            })
    }

    pub fn cluster_before(&self, byte: usize) -> Option<usize> {
        self.stops
            .iter()
            .map(|stop| stop.byte)
            .take_while(|&stop| stop < byte)
            .last()
    }

    pub fn cluster_after(&self, byte: usize) -> Option<usize> {
        self.stops
            .iter()
            .map(|stop| stop.byte)
            .find(|&stop| stop > byte)
    }

    pub fn word_before(&self, byte: usize) -> Option<usize> {
        self.word_stops
            .iter()
            .copied()
            .take_while(|&stop| stop < byte)
            .last()
    }

    pub fn word_after(&self, byte: usize) -> Option<usize> {
        self.word_stops.iter().copied().find(|&stop| stop > byte)
    }

    pub fn word_range_at(&self, byte: usize) -> Option<Range<usize>> {
        let start = self
            .word_stops
            .iter()
            .copied()
            .take_while(|&stop| stop <= byte)
            .last()?;
        let end = self.word_stops.iter().copied().find(|&stop| stop > byte)?;
        (start < end).then_some(start..end)
    }

    pub fn selection_intervals(&self, selection: Range<usize>) -> Option<&[Range<f32>]> {
        (self.selection.as_ref() == Some(&selection)).then_some(&self.selection_intervals)
    }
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
        self.apply_with_cursor_map(action, None)
    }

    pub fn apply_with_cursor_map(
        &mut self,
        action: EditAction,
        cursor_map: Option<&TextCursorMap>,
    ) -> bool {
        let cursor_map = cursor_map.filter(|map| map.valid_for(&self.text, self.revision));
        match action {
            EditAction::Backspace { by_word } => self.delete_before(by_word, cursor_map),
            EditAction::Delete { by_word } => self.delete_after(by_word, cursor_map),
            EditAction::MoveLeft { extend, by_word } => {
                let destination = if by_word {
                    cursor_map
                        .and_then(|map| map.word_before(self.cursor))
                        .unwrap_or_else(|| self.previous_boundary(true))
                } else {
                    cursor_map
                        .and_then(|map| map.visual_move(self.cursor, true))
                        .unwrap_or_else(|| self.previous_boundary(false))
                };
                self.move_for_keyboard(destination, extend, true)
            }
            EditAction::MoveRight { extend, by_word } => {
                let destination = if by_word {
                    cursor_map
                        .and_then(|map| map.word_after(self.cursor))
                        .unwrap_or_else(|| self.next_boundary(true))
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

    fn delete_before(&mut self, by_word: bool, cursor_map: Option<&TextCursorMap>) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range(range);
            return true;
        }
        let start = if by_word {
            cursor_map
                .and_then(|map| map.word_before(self.cursor))
                .unwrap_or_else(|| self.previous_boundary(true))
        } else {
            cursor_map
                .and_then(|map| map.cluster_before(self.cursor))
                .unwrap_or_else(|| self.previous_boundary(false))
        };
        if start == self.cursor {
            return false;
        }
        self.delete_range(start..self.cursor);
        true
    }

    fn delete_after(&mut self, by_word: bool, cursor_map: Option<&TextCursorMap>) -> bool {
        if let Some(range) = self.selection() {
            self.delete_range(range);
            return true;
        }
        let end = if by_word {
            cursor_map
                .and_then(|map| map.word_after(self.cursor))
                .unwrap_or_else(|| self.next_boundary(true))
        } else {
            cursor_map
                .and_then(|map| map.cluster_after(self.cursor))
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

    /// Derives an editor viewport from stable, font-level line metrics.
    pub fn viewport(self, metrics: LineMetrics) -> InputViewport {
        let clip_bounds = self.text_bounds();
        let line_height = metrics.line_height.max(0.0);
        let ascender = metrics.ascender;
        // Input geometry is already in physical coordinates at the call site.
        // Keep the baseline on the pixel grid so Pango's pixel raster stays crisp.
        let baseline_y =
            (clip_bounds.y + (clip_bounds.height - line_height) * 0.5 + ascender).round();
        let line_top = baseline_y - ascender;
        InputViewport {
            clip_bounds,
            line_bounds: Rect::new(clip_bounds.x, line_top, clip_bounds.width, line_height),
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
        CursorStop, EditAction, InputInsets, InputLayout, InputViewport, TextCursorMap, TextInput,
        nearest_text_boundary,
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
    fn word_edits_preserve_utf8_boundaries() {
        let mut input = TextInput::default();
        input.insert("open file caf\u{e9}!");
        assert!(input.place_caret(3));
        assert!(!input.place_caret(14));
        assert!(input.apply(EditAction::Backspace { by_word: true }));
        assert_eq!(input.text(), "n file caf\u{e9}!");
    }

    #[test]
    fn shaped_clusters_delete_combining_marks_and_emoji_zwj_as_one_unit() {
        let mut input = TextInput::default();
        input.insert("e\u{301}\u{1f469}\u{200d}\u{1f4bb}");
        let map = TextCursorMap::from_shaped(
            input.revision(),
            input.text().len(),
            vec![
                CursorStop {
                    byte: 0,
                    strong_x: 0.0,
                    visual_left: 0,
                    visual_right: 3,
                },
                CursorStop {
                    byte: 3,
                    strong_x: 8.0,
                    visual_left: 0,
                    visual_right: input.text().len(),
                },
                CursorStop {
                    byte: input.text().len(),
                    strong_x: 24.0,
                    visual_left: 3,
                    visual_right: input.text().len(),
                },
            ],
            vec![0, input.text().len()],
            None,
            Vec::new(),
        );
        assert!(input.apply_with_cursor_map(EditAction::Backspace { by_word: false }, Some(&map)));
        assert_eq!(input.text(), "e\u{301}");
        let map = TextCursorMap::from_shaped(
            input.revision(),
            input.text().len(),
            vec![
                CursorStop {
                    byte: 0,
                    strong_x: 0.0,
                    visual_left: 0,
                    visual_right: 3,
                },
                CursorStop {
                    byte: 3,
                    strong_x: 8.0,
                    visual_left: 0,
                    visual_right: 3,
                },
            ],
            vec![0, 3],
            None,
            Vec::new(),
        );
        assert!(input.apply_with_cursor_map(EditAction::Backspace { by_word: false }, Some(&map)));
        assert_eq!(input.text(), "");
    }

    #[test]
    fn shaped_map_uses_visual_moves_pointer_stops_and_multiple_selection_ranges() {
        let map = TextCursorMap::from_shaped(
            7,
            6,
            vec![
                CursorStop {
                    byte: 0,
                    strong_x: 0.0,
                    visual_left: 0,
                    visual_right: 4,
                },
                CursorStop {
                    byte: 2,
                    strong_x: 30.0,
                    visual_left: 4,
                    visual_right: 6,
                },
                CursorStop {
                    byte: 4,
                    strong_x: 10.0,
                    visual_left: 0,
                    visual_right: 2,
                },
                CursorStop {
                    byte: 6,
                    strong_x: 40.0,
                    visual_left: 2,
                    visual_right: 6,
                },
            ],
            vec![0, 2, 4, 6],
            Some(0..6),
            vec![0.0..10.0, 30.0..40.0],
        );
        assert_eq!(map.visual_move(2, true), Some(4));
        assert_eq!(map.pointer_stop(11.0), Some(4));
        assert_eq!(
            map.selection_intervals(0..6),
            Some([0.0..10.0, 30.0..40.0].as_slice())
        );
        assert!(map.valid_for("abcdef", 7));
        assert!(!map.valid_for("abcdef", 8));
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
        assert_eq!(viewport.line_bounds, Rect::new(52.0, 314.0, 372.0, 18.0));
        assert_eq!(viewport.baseline_y, 325.0);
    }

    #[test]
    fn viewport_centers_the_stable_logical_line_in_its_content_bounds() {
        let viewport = InputLayout::new(
            Rect::new(0.0, 0.0, 100.0, 42.0),
            InputInsets::new(0.0, 0.0, 0.0, 0.0),
        )
        .viewport(LineMetrics {
            ascender: 10.0,
            descender: -3.0,
            line_height: 18.0,
        });

        assert_eq!(viewport.baseline_y, 22.0);
        assert_eq!(
            viewport.line_bounds.y + viewport.line_bounds.height * 0.5,
            21.0
        );
    }

    #[test]
    fn viewport_baselines_snap_for_integer_output_scales() {
        for scale in [1.0, 2.0, 3.0] {
            let viewport = InputLayout::new(
                Rect::new(20.5 * scale, 100.5 * scale, 424.0 * scale, 42.0 * scale),
                InputInsets::new(20.0 * scale, 6.0 * scale, 32.0 * scale, 6.0 * scale),
            )
            .viewport(LineMetrics {
                ascender: 11.0 * scale,
                descender: -3.0 * scale,
                line_height: 18.0 * scale,
            });

            assert_eq!(viewport.baseline_y.fract(), 0.0);
            assert_eq!(viewport.line_bounds.y.fract(), 0.0);
        }
    }

    #[test]
    fn viewport_keeps_a_finite_baseline_for_zero_height_line_metrics() {
        let viewport = InputLayout::new(
            Rect::new(0.0, 0.0, 20.0, 10.0),
            InputInsets::new(12.0, 6.0, 12.0, 6.0),
        )
        .viewport(LineMetrics {
            ascender: 0.0,
            descender: 0.0,
            line_height: 0.0,
        });

        assert_eq!(viewport.line_bounds, Rect::new(12.0, 6.0, 0.0, 0.0));
        assert_eq!(viewport.baseline_y, 6.0);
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
