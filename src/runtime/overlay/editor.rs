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
    Color, CornerRadii, FontStack, InputViewport, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextCursorMap, TextInput, TextOverflow, TextStyle,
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
