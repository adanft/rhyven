//! One single-line text field, drawn the same way wherever it appears.
//!
//! Four panels offer one: the launcher, the theme and wallpaper pickers, and the control
//! center's two prompts. Each had drawn its own, and a field that is a separate drawing on
//! every panel is a field that behaves differently on every panel — which is how one of them
//! ended up marking its caret with a character wedged into the text and showing no selection at
//! all, while the others measured the glyphs and drew both.
//!
//! What differs between them is a colour, a size and a placeholder. Those are arguments.

use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::scene::OverlayText;
use crate::runtime::overlay::scene::{OverlayScene, TextCursorMapRequest};
use crate::shared::ui::{
    Color, CornerRadii, EditAction, FontStack, InputViewport, Rect, RoundedRect, TextAlignment,
    TextConstraint, TextCursorMap, TextInput, TextOverflow, TextStyle,
};

pub(crate) use crate::shared::ui::field::CARET_WIDTH;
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
    /// The ink of the glyphs inside the selection. The highlight is the accent, so the text on
    /// it takes the accent's own foreground rather than the field's — the same pairing every
    /// selected card and chip already wears.
    pub selected_text: Color,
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
    let cursor_map = query.measured(cursor_map);
    // Asked for in the coordinates of the string that was measured, which is the one drawn: a
    // masked field's marks are three bytes where the character behind them may be one.
    let caret_x = cursor_map
        .and_then(|map| map.caret_x(query.display_cursor()))
        .unwrap_or(0.0);
    let selection = query.display_selection();
    // Scrolled just far enough to keep the caret in view, and no further: a field that recentered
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
        tints: Vec::new(),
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
            selection: selection.clone(),
        });
    }
    scene.editor_clip = Some(viewport.clip_bounds);

    if let Some(selection) = selection
        && let Some(intervals) = cursor_map.and_then(|map| map.selection_intervals(selection))
    {
        for interval in intervals
            .iter()
            .filter(|interval| interval.end > interval.start)
        {
            let highlight = line_rect(
                viewport,
                viewport.clip_bounds.x - scroll + interval.start,
                interval.end - interval.start,
                SELECTION_RADIUS,
                colors.selection,
            );
            // Clamped to the field, so a run the scroll pushed past the edge cannot paint
            // selected glyphs outside it.
            let clip = clamped(highlight.bounds, viewport.clip_bounds);
            scene.underlays.push(highlight);
            scene.scissored_text.push((
                clip,
                OverlayText {
                    style: TextStyle::new(FontStack::UI, size, colors.selected_text),
                    ..text.clone()
                },
            ));
        }
    }
    scene.clipped_text.push(text);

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

/// The part of `inner` that lies within `outer`.
fn clamped(inner: Rect, outer: Rect) -> Rect {
    let x = inner.x.max(outer.x);
    let y = inner.y.max(outer.y);
    let right = (inner.x + inner.width).min(outer.x + outer.width);
    let bottom = (inner.y + inner.height).min(outer.y + outer.height);
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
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
    let map = query.measured(cursor_map)?;
    // The same scroll the field is drawn at, so a press lands on the glyph under it rather than
    // on the one that would be there if the text had never moved.
    let scroll = (map.caret_x(query.display_cursor()).unwrap_or(0.0) + CARET_WIDTH
        - viewport.clip_bounds.width)
        .max(0.0);
    // The stop the map answers with is a position in the string it measured, and the caller
    // places a caret in the text: a masked field's two coordinate spaces are not the same one.
    map.pointer_stop(pointer.0 as f32 - viewport.clip_bounds.x + scroll)
        .and_then(|at| query.plain_offset(at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::ui::CursorStop;

    fn typed(text: &str) -> TextInput {
        let mut input = TextInput::default();
        input.insert(text);
        input
    }

    fn key(action: KeyAction) -> KeyInput {
        KeyInput::Action(action)
    }

    /// How far apart the test measurement puts two neighbouring stops.
    const STEP: f32 = 10.0;

    /// The measurement a renderer would hand back for `text`: one stop per character, a fixed
    /// distance apart, so a caret's position reads back as the number of marks in front of it.
    fn measured(text: &str, revision: u64) -> TextCursorMap {
        let stops = text
            .char_indices()
            .map(|(byte, _)| byte)
            .chain(std::iter::once(text.len()))
            .enumerate()
            .map(|(index, byte)| CursorStop {
                byte,
                strong_x: index as f32 * STEP,
                visual_left: byte,
                visual_right: byte,
            })
            .collect();
        TextCursorMap::from_shaped(revision, text.len(), stops, Vec::new(), None, Vec::new())
    }

    fn field_viewport() -> InputViewport {
        InputViewport {
            clip_bounds: Rect::new(100.0, 50.0, 400.0, 30.0),
            line_bounds: Rect::new(100.0, 54.0, 400.0, 18.0),
            baseline_y: 68.0,
        }
    }

    /// Where the field drew its caret, measured from the field's own leading edge.
    fn caret_offset(query: &TextInput) -> f32 {
        let shown = query.display_text();
        let map = measured(&shown, query.revision());
        let viewport = field_viewport();
        let mut scene = OverlayScene::default();
        compose(
            &mut scene,
            Editor {
                viewport,
                query,
                cursor_map: Some(&map),
                caret_visible: true,
                placeholder: "Password",
                size: 13.0,
                colors: EditorColors {
                    text: Color::TRANSPARENT,
                    placeholder: Color::TRANSPARENT,
                    selection: Color::TRANSPARENT,
                    selected_text: Color::TRANSPARENT,
                    caret: Color::TRANSPARENT,
                },
            },
        );
        scene
            .editor_overlays
            .last()
            .expect("a visible field draws its caret")
            .bounds
            .x
            - viewport.clip_bounds.x
    }

    /// The one line of text a field drew, whichever string it was showing.
    fn drawn_line(query: &TextInput) -> OverlayText {
        let map = measured(&query.display_text(), query.revision());
        let mut scene = OverlayScene::default();
        compose(
            &mut scene,
            Editor {
                viewport: field_viewport(),
                query,
                cursor_map: Some(&map),
                caret_visible: true,
                placeholder: "Password",
                size: 13.0,
                colors: EditorColors {
                    text: Color::TRANSPARENT,
                    placeholder: Color::TRANSPARENT,
                    selection: Color::TRANSPARENT,
                    selected_text: Color::TRANSPARENT,
                    caret: Color::TRANSPARENT,
                },
            },
        );
        scene
            .clipped_text
            .into_iter()
            .next()
            .expect("a field draws its line")
    }

    #[test]
    fn the_marks_a_masked_field_draws_sit_on_the_field_s_own_baseline() {
        // A mask is one more string set on the field's line, not a decoration placed against it:
        // masking is a change of what is shown and of nothing else, so a field cannot drift
        // vertically the moment the eye is pressed. The mark's own ink is centered on that line by
        // the face — which is why this field is masked with a bullet and not with an asterisk,
        // whose ink is a superscript one sitting up at the cap height.
        let mut query = typed("hunter2");
        let clear = drawn_line(&query);
        query.set_password(true);
        let masked = drawn_line(&query);

        assert_eq!(masked.baseline, clear.baseline);
        assert_eq!(masked.baseline.1, field_viewport().baseline_y);
        assert_ne!(masked.content, clear.content);
    }

    #[test]
    fn a_masked_field_puts_the_caret_after_the_marks_it_drew() {
        let mut query = typed("abc");
        query.set_password(true);

        // Three characters are three marks, and the caret belongs after the third of them. The
        // field is measured over what it draws, so the text's own byte offset names a position
        // in a string nobody is looking at — one mark in, for three ASCII characters.
        assert_eq!(caret_offset(&query), STEP * 3.0);
    }

    #[test]
    fn a_masked_field_counts_marks_rather_than_the_bytes_it_hides() {
        // Two bytes a character, so the text's offsets are neither the marks' nor a fixed
        // fraction of them: an ASCII secret is the only one where the mismatch stays hidden.
        let mut query = typed("\u{e1}\u{e9}\u{ed}");
        query.set_password(true);

        assert_eq!(caret_offset(&query), STEP * 3.0);
    }

    #[test]
    fn a_press_on_a_mask_lands_on_the_character_behind_it() {
        // The other direction of the same fact: the map answers with a position in the marks it
        // measured, and the caret it places belongs in the text those marks stand in for.
        let mut query = typed("\u{e1}\u{e9}\u{ed}");
        query.set_password(true);
        let map = measured(&query.display_text(), query.revision());
        let viewport = field_viewport();
        let bounds = Rect::new(90.0, 45.0, 420.0, 40.0);

        let at = text_boundary(
            bounds,
            viewport,
            &query,
            Some(&map),
            ((viewport.clip_bounds.x + STEP * 2.0) as i32, 60),
        );

        assert_eq!(at, Some("\u{e1}\u{e9}".len()));
    }

    #[test]
    fn an_arrow_that_cannot_move_the_caret_is_handed_back() {
        // Walking off the end of the text is how a panel's own list is reached. One rule, so a
        // grid behind a field is reachable the same way from every panel that has one.
        let mut query = typed("ab");
        query.apply(EditAction::Home { extend: false });

        let outcome = edit(
            &mut query,
            None,
            &key(KeyAction::Left {
                extend: false,
                by_word: false,
            }),
            EditPolicy::FULL,
        );

        assert_eq!(outcome, EditOutcome::Passed);
    }

    #[test]
    fn a_modified_arrow_keeps_the_key_even_when_the_caret_cannot_move() {
        // Shift+Left means "extend the selection" and Ctrl+Left means "back a word". At the
        // start of the text there is nothing to extend and no word to reach, and moving a list
        // because of it answers a question nobody asked.
        for modifier in [(true, false), (false, true)] {
            let mut query = typed("ab");
            query.apply(EditAction::Home { extend: false });

            let outcome = edit(
                &mut query,
                None,
                &key(KeyAction::Left {
                    extend: modifier.0,
                    by_word: modifier.1,
                }),
                EditPolicy::FULL,
            );

            assert_eq!(outcome, EditOutcome::Took, "{modifier:?}");
        }
    }

    #[test]
    fn a_field_whose_text_may_not_leave_refuses_rather_than_passing_it_on() {
        // Handed back, the panel behind could answer for it — and a panel that copied out a
        // password because the field declined to would be worse than one that never asked.
        let mut query = typed("hunter2");
        query.apply(EditAction::SelectAll);
        let guarded = EditPolicy {
            text_may_leave: false,
        };

        assert_eq!(
            edit(&mut query, None, &key(KeyAction::Copy), guarded),
            EditOutcome::Took
        );
        assert_eq!(
            edit(&mut query, None, &key(KeyAction::Cut), guarded),
            EditOutcome::Took
        );
        // Filling it is the other direction, and stays allowed everywhere.
        assert_eq!(
            edit(&mut query, None, &key(KeyAction::Paste), guarded),
            EditOutcome::Paste
        );
    }

    #[test]
    fn the_ends_always_belong_to_the_field() {
        // Every panel wires this same field, so there is no policy for a panel to claim Home
        // and End for its grid: the ends of the text are where they go, in every panel alike.
        let mut query = typed("ab");
        query.apply(EditAction::Home { extend: false });

        assert_eq!(
            edit(
                &mut query,
                None,
                &key(KeyAction::End { extend: false }),
                EditPolicy::FULL
            ),
            EditOutcome::Edited
        );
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

/// Whether an arrow that could not move the caret is the panel's to act on.
fn handed_back(outcome: EditOutcome, modified: bool) -> EditOutcome {
    match outcome {
        EditOutcome::Edited => EditOutcome::Edited,
        _ if modified => EditOutcome::Took,
        _ => EditOutcome::Passed,
    }
}

/// What a key did to a field, and what is left over for whatever is behind it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EditOutcome {
    /// The field changed.
    Edited,
    /// The field took the key, and nothing changed by it. Nobody else should act on it either:
    /// pressing left at the start of a word is still a caret key, not a spare one.
    Took,
    /// The field had no use for it. The panel behind may act on it.
    Passed,
    /// The field wants its selection on the clipboard. Only a caller with one can answer.
    Copy { text: String, cut: bool },
    /// The field wants whatever is on the clipboard.
    Paste,
}

/// The two things a field is allowed to differ about, both of them because of what is behind it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EditPolicy {
    /// Whether this field's text may leave it — copy and cut.
    ///
    /// A passkey somebody is comparing and a password about to be sent may not. Pasting in is
    /// the other direction and stays allowed everywhere: what is guarded is the secret getting
    /// out, not the field being filled.
    pub text_may_leave: bool,
}

impl EditPolicy {
    /// A field that owns everything typed at it.
    pub(crate) const FULL: Self = Self {
        text_may_leave: true,
    };
}

/// Applies one key to a field, the same way in every panel that has one.
///
/// Arrow keys report `Passed` when the caret could not move, so a panel with a grid behind its
/// field can carry on to it — walking off the end of the text is how you reach the list, and it
/// is one rule rather than four slightly different ones.
pub(crate) fn edit(
    query: &mut TextInput,
    cursor_map: Option<&TextCursorMap>,
    input: &KeyInput,
    policy: EditPolicy,
) -> EditOutcome {
    let action = match input {
        KeyInput::Text(text) | KeyInput::ComposedText(text) => {
            return if query.insert(text) {
                EditOutcome::Edited
            } else {
                EditOutcome::Took
            };
        }
        KeyInput::Action(action) => *action,
    };
    let applied = |query: &mut TextInput, action| {
        if query.apply_with_cursor_map(action, cursor_map) {
            EditOutcome::Edited
        } else {
            EditOutcome::Took
        }
    };
    match action {
        KeyAction::Backspace { by_word } => applied(query, EditAction::Backspace { by_word }),
        KeyAction::Delete { by_word } => applied(query, EditAction::Delete { by_word }),
        // Given back when the caret had nowhere to go, so a panel with a list behind its field
        // can move that instead: walking off the end of the text is how the list is reached.
        //
        // A modified arrow never gives itself back. Shift+Left means "extend the selection" and
        // Ctrl+Left means "back a word"; at the start of the text there is simply nothing to
        // extend and no word to reach, and moving a list because of it answers a question the
        // user did not ask.
        KeyAction::Left { extend, by_word } => {
            let moved = applied(query, EditAction::MoveLeft { extend, by_word });
            handed_back(moved, extend || by_word)
        }
        KeyAction::Right { extend, by_word } => {
            let moved = applied(query, EditAction::MoveRight { extend, by_word });
            handed_back(moved, extend || by_word)
        }
        KeyAction::Home { extend } => applied(query, EditAction::Home { extend }),
        KeyAction::End { extend } => applied(query, EditAction::End { extend }),
        KeyAction::SelectAll => applied(query, EditAction::SelectAll),
        KeyAction::Undo => applied(query, EditAction::Undo),
        KeyAction::Redo => applied(query, EditAction::Redo),
        KeyAction::Copy | KeyAction::Cut if policy.text_may_leave && query.can_copy() => {
            let cut = matches!(action, KeyAction::Cut);
            query
                .selected_text()
                .map(str::to_owned)
                .map_or(EditOutcome::Took, |text| EditOutcome::Copy { text, cut })
        }
        // Refused rather than passed on: a field that will not let its text out must not let the
        // panel behind it answer for it either.
        KeyAction::Copy | KeyAction::Cut => EditOutcome::Took,
        KeyAction::Paste => EditOutcome::Paste,
        _ => EditOutcome::Passed,
    }
}
