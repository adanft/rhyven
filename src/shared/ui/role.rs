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

use crate::shared::ui::{Border, Color};
use crate::theme::Palette;

/// What says the pointer is on this.
///
/// A hover is not a dimmer version of being chosen: a row that is both picked and hovered has to
/// say both, so this is its own hue rather than a shade of the selection. Panels, menu rows, the
/// launcher's tiles and a notification card's outline all mean this one thing by it.
pub(crate) const fn under_pointer(palette: &Palette) -> Color {
    palette.secondary
}

/// Mixed content keeps its own inks (status marks, descriptions, images).
/// Only the background moves up a rung.
pub(crate) const fn neutral_hover(palette: &Palette) -> Color {
    palette.surface_raised
}

/// An editing field is already raised for focus. Move partway toward the
/// next neutral tone: the full tone can be too dark for light-theme text.
pub(crate) const fn focused_field_hover(palette: &Palette) -> Color {
    let base = palette.surface_raised;
    let next = palette.surface_hover;
    Color::rgba(
        (2.0 * base.red + next.red) / 3.0,
        (2.0 * base.green + next.green) / 3.0,
        (2.0 * base.blue + next.blue) / 3.0,
        base.alpha,
    )
}

/// Shared by tiles, chips, tabs and switches. Hover is temporary; the caller
/// still owns the selection and whether the target accepts pointer input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChoiceColors {
    pub selected: Color,
    pub hover: Color,
    pub ink: Color,
}

impl ChoiceColors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            selected: palette.primary,
            hover: under_pointer(palette),
            ink: on_accent_fill(palette),
        }
    }

    pub(crate) const fn paint(
        self,
        selected: bool,
        hovered: bool,
        rest: Color,
        rest_ink: Color,
    ) -> (Color, Color) {
        match self.highlight(selected, hovered) {
            Some(fill) => (fill, self.ink),
            None => (rest, rest_ink),
        }
    }

    /// Tabs and segmented choices are transparent only when idle.
    pub(crate) const fn tab(self, active: bool, hovered: bool, ink: Color) -> (Color, Color) {
        self.paint(active, hovered, Color::TRANSPARENT, ink)
    }

    /// A primary focus ring would disappear on a selected choice. Draw it
    /// in the foreground of the fill when the choice already has an accent.
    pub(crate) const fn focus_color(self, active: bool, hovered: bool) -> Color {
        if active || hovered {
            self.ink
        } else {
            self.selected
        }
    }

    const fn highlight(self, selected: bool, hovered: bool) -> Option<Color> {
        if hovered {
            Some(self.hover)
        } else if selected {
            Some(self.selected)
        } else {
            None
        }
    }

    /// A fill would obscure the image or palette being previewed.
    pub(crate) fn preview_border(
        self,
        selected: bool,
        hovered: bool,
        applied: Option<Color>,
        width: f32,
    ) -> Option<Border> {
        let color = self.highlight(selected, hovered).or(applied)?;
        Some(Border { width, color })
    }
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

/// A stretch of words that points somewhere else.
///
/// The theme's own informational tone, which is a blue in every palette this shell ships. Named
/// for the situation rather than taken as a colour, so a theme whose blue is not its `info` says
/// so once here instead of every surface picking a blue of its own — and so a link is never a
/// hardcoded hue standing outside the palette it sits on.
pub(crate) const fn link(palette: &Palette) -> Color {
    palette.info
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;

    #[test]
    fn hover_keeps_labels_readable_and_does_not_look_like_selection() {
        for theme in ThemeId::ALL {
            let palette = &theme.palette();
            let colors = ChoiceColors::resolve(palette);
            let rest = panel_plate(palette);
            let paint = |selected, hovered| colors.paint(selected, hovered, rest, palette.text);
            assert_eq!(paint(false, false), (rest, palette.text));
            assert_eq!(paint(true, false), (palette.primary, palette.on_accent));
            assert_eq!(paint(false, true), paint(true, true));
            assert_eq!(colors.tab(true, false, palette.text), paint(true, false));
            assert_eq!(colors.tab(true, true, palette.text), paint(true, true));
            assert_eq!(colors.tab(false, true, palette.text), paint(false, true));
            let (fill, ink) = paint(true, true);
            assert_ne!(fill, rest);
            assert_ne!(fill, palette.primary);
            assert!(crate::theme::contrast(fill, ink) >= 4.5, "{theme:?}");
            let field = focused_field_hover(palette);
            assert_ne!(field, palette.surface_raised, "{theme:?}");
            assert!(
                crate::theme::contrast(field, palette.text) >= 4.5,
                "{theme:?}"
            );
            for ink in [palette.text, palette.text_muted] {
                assert!(
                    crate::theme::contrast(neutral_hover(palette), ink) >= 4.5,
                    "{theme:?}"
                );
            }
        }
    }

    /// A link has to be legible as a link.
    ///
    /// Same ink as the words around it and it is not a link at all — it just reads as text that
    /// happens to open something when pressed, which nobody discovers.
    #[test]
    fn a_link_is_never_the_same_ink_as_the_words_around_it() {
        for theme in ThemeId::ALL {
            let palette = &theme.palette();
            assert_ne!(
                link(palette),
                palette.text,
                "{}: a link the colour of the body is not a link",
                theme.label()
            );
            assert_ne!(
                link(palette),
                panel_plate(palette),
                "{}: a link the colour of the sheet is invisible",
                theme.label()
            );
        }
    }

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
