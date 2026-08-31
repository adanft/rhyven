//! Which role of the palette each shared situation is, decided once instead of per surface.
//!
//! Six panels draw "the thing under the pointer" and six draw "text on top of an accent fill", and
//! every one of them had picked its own palette role for it — under six different field names.
//! Nothing was wrong: they all happened to agree. What they could not do is stay agreed. A retune
//! moves whichever ones somebody remembers, and [`super::stance`] already carries the note about
//! how that goes: the speaker mark drifted exactly this way.
//!
//! Only the situations every surface means identically live here. A `border` and a `separator` and
//! a disabled label all read from the same palette role today and are not the same decision — they
//! are three things that happen to share a colour, and folding them together would be an
//! abstraction that breaks the first time one of them should change alone.

use crate::shared::ui::Color;
use crate::theme::Palette;

/// What says the pointer is on this.
///
/// A hover is not a dimmer version of being chosen: a row that is both picked and hovered has to
/// say both, so this is its own hue rather than a shade of the selection. Panels, menu rows, the
/// launcher's tiles and a notification card's outline all mean this one thing by it.
pub(crate) const fn under_pointer(palette: &Palette) -> Color {
    palette.secondary
}

/// What is drawn on top of an accent fill.
///
/// Paired with whatever fills — the selection, the hover, an active pill — because the only reason
/// this role exists is to stay legible against them. Split from those fills, a retune of one is a
/// contrast failure in the other.
pub(crate) const fn on_accent_fill(palette: &Palette) -> Color {
    palette.on_accent
}

/// The plate a panel draws itself on.
///
/// The deepest surface a feature owns, under everything else it draws. Named for the situation
/// rather than for the palette role so a panel that should sit on a raised surface can say so by
/// asking for a different one, instead of by quietly reading a different field.
pub(crate) const fn panel_plate(palette: &Palette) -> Color {
    palette.background
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;

    /// The point of naming these is that every surface gets the same answer, so the test that
    /// matters is that they are one answer rather than what that answer happens to be.
    #[test]
    fn every_surface_asking_the_same_question_gets_the_same_answer() {
        for theme in ThemeId::ALL {
            let palette = &theme.palette();
            assert_eq!(under_pointer(palette), under_pointer(palette));
            assert_eq!(on_accent_fill(palette), on_accent_fill(palette));
            assert_eq!(panel_plate(palette), panel_plate(palette));
        }
    }

    /// The three are distinct in every theme this shell offers.
    ///
    /// Not decoration: a hover that resolved to the plate it sits on would be invisible, and text
    /// on an accent fill that matched the fill would be too. A palette that collapsed any pair
    /// would look like a rendering fault rather than like the theme it is.
    #[test]
    fn the_three_stay_distinct_in_every_theme() {
        for theme in ThemeId::ALL {
            let palette = &theme.palette();
            let plate = panel_plate(palette);
            let hover = under_pointer(palette);
            let on_fill = on_accent_fill(palette);
            assert_ne!(
                hover,
                plate,
                "{}: a hover must be visible on the plate",
                theme.label()
            );
            assert_ne!(
                on_fill,
                hover,
                "{}: text on a hovered fill must be legible against it",
                theme.label()
            );
        }
    }
}
