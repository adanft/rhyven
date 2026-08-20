//! One single-line text field, drawn the same way wherever it appears.
//!
//! Four panels offer one: the launcher, the theme and wallpaper pickers, and the control
//! centre's two prompts. Each had drawn its own, and a field that is a separate drawing on
//! every panel is a field that behaves differently on every panel — which is how one of them
//! ended up marking its caret with a character wedged into the text and showing no selection at
//! all, while the others measured the glyphs and drew both.
//!
//! What differs between them is a colour, a size and a placeholder. Those are arguments.

use crate::runtime::overlay::scene::OverlayText;
use crate::runtime::overlay::scene::{OverlayScene, TextCursorMapRequest};
use crate::shared::ui::{
    Color, CornerRadii, EditAction, FontStack, InputViewport, Rect, RoundedRect, TextAlignment,
    TextConstraint, TextCursorMap, TextInput, TextOverflow, TextStyle,
};

/// How wide the caret is drawn. Thin enough to sit between two glyphs rather than over one.
pub(crate) const CARET_WIDTH: f32 = 1.5;
/// The selection's corners. Barely rounded: it is a highlight behind text, and a square end
/// against a round one reads as two different selections meeting.
const SELECTION_RADIUS: f32 = 2.0;

/// What a field's parts are painted in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EditorColors {
    pub text: Color,
    /// The prompt shown when nothing has been typed.
    pub placeholder: Color,
    pub selection: Color,
    pub caret: Color,
}

/// One field, and everything needed to draw it.
pub(crate) struct Editor<'a> {
    pub viewport: InputViewport,
    pub query: &'a TextInput,
    /// Last frame's measurement of this same text. Absent until one arrives, and ignored once it
    /// no longer describes what the field holds — a caret placed from a stale map would sit at a
    /// position in a string nobody is editing any more.
    pub cursor_map: Option<&'a TextCursorMap>,
    pub caret_visible: bool,
    pub placeholder: &'a str,
    pub size: f32,
    pub colors: EditorColors,
}

/// Draws the field: the selection under the text, the text, and the caret over it — plus the
/// measurement request the next frame positions both from.
pub(crate) fn compose(scene: &mut OverlayScene, editor: Editor<'_>) {
    let Editor {
        viewport,
        query,
        cursor_map,
        caret_visible,
        placeholder,
        size,
        colors,
    } = editor;
    // What the field shows, which is not always what it holds: a password shows dots.
    let shown = query.display_text();
    let empty = query.text().is_empty();
    let cursor_map = cursor_map.filter(|map| map.valid_for(&shown, query.revision()));
    let caret_x = cursor_map
        .and_then(|map| map.caret_x(query.cursor()))
        .unwrap_or(0.0);
    // Scrolled just far enough to keep the caret in view, and no further: a field that recentred
    // on every keystroke would move the text the user is reading to keep the caret still.
    let scroll = (caret_x + CARET_WIDTH - viewport.clip_bounds.width).max(0.0);

    let text = OverlayText {
        content: if empty {
            placeholder.to_owned()
        } else {
            shown.clone()
        },
        baseline: (viewport.clip_bounds.x - scroll, viewport.baseline_y),
        style: TextStyle::new(
            FontStack::UI,
            size,
            if empty {
                colors.placeholder
            } else {
                colors.text
            },
        ),
        constraint: Some(TextConstraint {
            maximum_width: viewport.clip_bounds.width,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
        }),
    };
    if !empty {
        // Only what was typed is measured. Asking for a map of the placeholder would return
        // caret positions inside a string nobody is editing.
        scene.text_cursor_map = Some(TextCursorMapRequest {
            text: OverlayText {
                baseline: (viewport.clip_bounds.x, viewport.baseline_y),
                ..text.clone()
            },
            revision: query.revision(),
            selection: query.selection(),
        });
    }
    scene.editor_clip = Some(viewport.clip_bounds);
    scene.clipped_text.push(text);

    if let Some(selection) = query.selection()
        && let Some(intervals) = cursor_map.and_then(|map| map.selection_intervals(selection))
    {
        scene.underlays.extend(
            intervals
                .iter()
                .filter(|interval| interval.end > interval.start)
                .map(|interval| {
                    line_rect(
                        viewport,
                        viewport.clip_bounds.x - scroll + interval.start,
                        interval.end - interval.start,
                        SELECTION_RADIUS,
                        colors.selection,
                    )
                }),
        );
    }

    if caret_visible {
        scene.editor_overlays.push(line_rect(
            viewport,
            viewport.clip_bounds.x - scroll + caret_x,
            CARET_WIDTH,
            0.0,
            colors.caret,
        ));
    }
}

/// One rule the height of the field's own line: a caret, or one run of its selection.
fn line_rect(
    viewport: InputViewport,
    x: f32,
    width: f32,
    radius: f32,
    color: Color,
) -> RoundedRect {
    RoundedRect::new(
        Rect::new(
            x,
            viewport.line_bounds.y,
            width,
            viewport.line_bounds.height,
        ),
        CornerRadii::all(radius),
        color,
    )
}

/// How long two presses may be apart, and how far, and still count as one gesture.
const DOUBLE_CLICK_INTERVAL_MILLIS: u32 = 400;
const DOUBLE_CLICK_DISTANCE: i32 = 4;

/// One press, remembered so the next one can tell whether it continues the gesture.
#[derive(Debug, Clone, Copy)]
struct Click {
    time_millis: u32,
    x: i32,
    y: i32,
    count: u8,
}

/// What the pointer is doing to a field.
///
/// A field is not finished when it can be typed into. Placing the caret where you looked,
/// double-clicking a word, dragging across a phrase — those are how text is actually edited, and
/// a field without them is one the user has to fix with the arrow keys.
#[derive(Debug, Default)]
pub(crate) struct EditorPointer {
    previous: Option<Click>,
    dragging: bool,
}

impl EditorPointer {
    /// A press that landed in the field, at the offset the text under it starts at.
    ///
    /// One press places the caret, two take the word, three take the line. Only the first starts
    /// a drag: a double-click that then dragged would fight the selection it just made.
    pub(crate) fn pressed(
        &mut self,
        query: &mut TextInput,
        cursor_map: Option<&TextCursorMap>,
        at: usize,
        time_millis: u32,
        x: i32,
        y: i32,
    ) -> bool {
        let count = self.next_count(time_millis, x, y);
        self.previous = Some(Click {
            time_millis,
            x,
            y,
            count,
        });
        self.dragging = count == 1;
        match count {
            1 => query.place_caret(at),
            2 => query.select_word_at_with_cursor_map(at, cursor_map),
            _ => query.apply(EditAction::SelectAll),
        }
    }

    /// The pointer moved. Extends the selection only while a press is still down, and only when
    /// the pointer is still over text — off the end of the field it holds what it had.
    pub(crate) fn moved(&mut self, query: &mut TextInput, at: Option<usize>) -> bool {
        self.dragging && at.is_some_and(|at| query.move_to(at, true))
    }

    pub(crate) fn released(&mut self) {
        self.dragging = false;
    }

    /// Forgets the gesture entirely, for a field that is going away or losing the pointer.
    pub(crate) fn cancel(&mut self) -> bool {
        self.previous = None;
        std::mem::take(&mut self.dragging)
    }

    fn next_count(&self, time_millis: u32, x: i32, y: i32) -> u8 {
        let Some(previous) = self.previous else {
            return 1;
        };
        let nearby = time_millis.wrapping_sub(previous.time_millis) <= DOUBLE_CLICK_INTERVAL_MILLIS
            && x.saturating_sub(previous.x).unsigned_abs() <= DOUBLE_CLICK_DISTANCE as u32
            && y.saturating_sub(previous.y).unsigned_abs() <= DOUBLE_CLICK_DISTANCE as u32;
        if nearby && previous.count < 3 {
            previous.count + 1
        } else {
            1
        }
    }
}

/// Which offset in the text a pointer at this position lands on.
///
/// Nothing when the pointer is outside the field. Zero for an empty one, because a press in a
/// field with nothing in it still means "type here".
pub(crate) fn text_boundary(
    bounds: Rect,
    viewport: InputViewport,
    query: &TextInput,
    cursor_map: Option<&TextCursorMap>,
    pointer: (i32, i32),
) -> Option<usize> {
    if !bounds.contains(pointer.0 as f32, pointer.1 as f32) {
        return None;
    }
    if query.text().is_empty() {
        return Some(0);
    }
    let shown = query.display_text();
    let map = cursor_map.filter(|map| map.valid_for(&shown, query.revision()))?;
    // The same scroll the field is drawn at, so a press lands on the glyph under it rather than
    // on the one that would be there if the text had never moved.
    let scroll = (map.caret_x(query.cursor()).unwrap_or(0.0) + CARET_WIDTH
        - viewport.clip_bounds.width)
        .max(0.0);
    map.pointer_stop(pointer.0 as f32 - viewport.clip_bounds.x + scroll)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> TextInput {
        let mut input = TextInput::default();
        input.insert(text);
        input
    }

    #[test]
    fn one_press_places_the_caret_and_starts_a_drag() {
        let mut pointer = EditorPointer::default();
        let mut query = typed("hello world");

        assert!(pointer.pressed(&mut query, None, 4, 0, 10, 10));

        assert_eq!(query.cursor(), 4);
        assert!(query.selection().is_none());
        // Only the first press drags: the pointer is down and the next move extends from here.
        assert!(pointer.moved(&mut query, Some(8)));
        assert_eq!(query.selection(), Some(4..8));
    }

    #[test]
    fn three_presses_take_the_whole_line() {
        let mut pointer = EditorPointer::default();
        let mut query = typed("hello world");

        pointer.pressed(&mut query, None, 4, 0, 10, 10);
        pointer.pressed(&mut query, None, 4, 100, 10, 10);
        pointer.pressed(&mut query, None, 4, 200, 10, 10);

        assert_eq!(query.selection(), Some(0..query.text().len()));
        // And a multiple press does not drag: it would fight the selection it just made.
        assert!(!pointer.moved(&mut query, Some(2)));
    }

    #[test]
    fn a_press_far_from_the_last_one_starts_over() {
        let mut pointer = EditorPointer::default();
        let mut query = typed("hello world");

        pointer.pressed(&mut query, None, 0, 0, 10, 10);
        // Same instant, but a long way off — a second click somewhere else is a first click.
        pointer.pressed(&mut query, None, 6, 10, 400, 10);

        assert_eq!(query.cursor(), 6);
        assert!(query.selection().is_none());
    }

    #[test]
    fn a_press_long_after_the_last_one_starts_over() {
        let mut pointer = EditorPointer::default();
        let mut query = typed("hello world");

        pointer.pressed(&mut query, None, 0, 0, 10, 10);
        pointer.pressed(
            &mut query,
            None,
            6,
            DOUBLE_CLICK_INTERVAL_MILLIS + 1,
            10,
            10,
        );

        assert!(query.selection().is_none());
    }

    #[test]
    fn nothing_moves_once_the_press_is_up() {
        let mut pointer = EditorPointer::default();
        let mut query = typed("hello world");
        pointer.pressed(&mut query, None, 4, 0, 10, 10);

        pointer.released();

        // A pointer crossing the field with no button down is not selecting anything.
        assert!(!pointer.moved(&mut query, Some(9)));
        assert!(query.selection().is_none());
    }
}
