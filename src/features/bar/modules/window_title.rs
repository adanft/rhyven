//! The focused window's title, said beside a mark of its own.

use super::super::model::{ModuleContent, ModuleId, ModuleTint};
use crate::shared::ui::FontWeight;

/// A window, as the row's own mark for "whatever holds focus".
const GLYPH_WINDOW: &str = "\u{f0c24}";

/// The longest title the row will carry, in characters.
///
/// A bound on somebody else's prose, not the width of the module. How far the words actually
/// reach is the room its lane has left, and the row squeezes the title to exactly that — this is
/// only what keeps a browser that titles a window with two thousand characters from being
/// measured, cached, and handed whole to the one lane that squeezes nothing. Cut with an
/// ellipsis rather than refused, because the head of a title is where applications put the part
/// that changes.
const TITLE_LIMIT: usize = 120;

/// The focused window's title, or nothing while focus rests on no window.
///
/// Nothing rather than an empty plate: a bare mark beside no words would say "there is a window
/// with no name", and what is true is that there is no window.
pub(crate) fn window_title(title: &str) -> Option<ModuleContent> {
    // One line of ordinary characters, whatever the application wrote. Control characters have
    // no width and no business in a row — a newline in a title is somebody's bug or somebody's
    // joke, and either way it draws as a space.
    let cleaned: String = title
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    let mut shown: String = cleaned.chars().take(TITLE_LIMIT).collect();
    if cleaned.chars().count() > TITLE_LIMIT {
        shown.push('\u{2026}');
    }
    let mut module = ModuleContent::valued(
        ModuleId::WindowTitle,
        GLYPH_WINDOW,
        shown,
        ModuleTint::Normal,
    );
    // The mark wears the theme's informational tone and sits a size up with the flanks; the
    // title stays in ordinary ink at prose weight. The split is the module's whole statement:
    // a tinted mark says "this names a window", and words dressed like a reading would say the
    // title measures something.
    module.tint = ModuleTint::Accent;
    module.readings[0].weight = FontWeight::Medium;
    Some(module)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Focus on nothing draws nothing, and a title that is all noise is nothing too.
    #[test]
    fn no_window_and_no_words_both_draw_nothing() {
        assert_eq!(window_title(""), None);
        assert_eq!(window_title("   "), None);
        assert_eq!(window_title("\n\t"), None);
    }

    /// The title rides beside the mark, one line, cut at the limit.
    #[test]
    fn the_title_is_one_clean_line_cut_at_the_limit() {
        let module = window_title("Docs, and more - Firefox").expect("a window has a name");
        assert_eq!(module.id, ModuleId::WindowTitle);
        assert_eq!(module.glyph, GLYPH_WINDOW);
        assert_eq!(module.value().unwrap(), "Docs, and more - Firefox");

        let sneaky = window_title("line\none").expect("still a title");
        assert_eq!(sneaky.value().unwrap(), "line one");

        let long = "x".repeat(TITLE_LIMIT * 2);
        let cut = window_title(&long).expect("a long title is cut, not refused");
        assert_eq!(cut.value().unwrap().chars().count(), TITLE_LIMIT + 1);
        assert!(cut.value().unwrap().ends_with('\u{2026}'));

        // At the limit exactly, nothing is cut and no ellipsis pretends something was.
        let exact = "y".repeat(TITLE_LIMIT);
        assert_eq!(window_title(&exact).unwrap().value().unwrap(), exact);
    }

    /// The mark is the informational tone; the words are ordinary ink at prose weight.
    ///
    /// The pair is the point: tint them alike and the title reads as one more reading about the
    /// machine, when it is the only thing on the row that measures nothing.
    #[test]
    fn the_mark_wears_info_and_the_words_stay_prose() {
        let module = window_title("Firefox").expect("a named window");
        assert_eq!(module.tint, ModuleTint::Accent, "the mark carries the tone");
        assert_eq!(
            module.readings[0].tint,
            ModuleTint::Normal,
            "the words stay ordinary ink"
        );
        assert_eq!(
            module.readings[0].weight,
            FontWeight::Medium,
            "and prose weight, not a reading's"
        );
    }
}
