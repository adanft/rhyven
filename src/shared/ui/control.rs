//! The shell's one glyph control: a mark on a circle that answers a press.
//!
//! A toast is put away with one, the control center rescans with one, and the wireless question is
//! abandoned with one. Three surfaces used to answer separately what such a control measures, which
//! mark it wears and which tones it is drawn in — from the same palette slots, with a comment on
//! each copy saying it matched the others. The modal's copy had already drifted: its mark was set at
//! the size of the whole circle, twice what the card sets its own at.
//!
//! Sourced from [`crate::theme`] for the reason [`super::field`] gives: the ladder is the shell's
//! vocabulary, and a control that named its own tones would be a copy wearing a shared name.

use super::role;
use super::{Border, Color, CornerRadii, Rect, RoundedRect};
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

/// How wide and tall a glyph control is, wherever one appears.
///
/// Its own number rather than a rung of the spacing ladder, for the reason the notification card
/// records beside its own dimensions: a control's size is a component dimension, and putting it on a
/// spacing ladder would invent a relationship rather than record one.
pub(crate) const SIZE: f32 = 24.0;

/// The mark inside it, at the size supporting detail takes.
///
/// Markedly smaller than the circle it sits on, because it is a sign on a surface and not the
/// surface: a mark set at [`SIZE`] fills the circle edge to edge and reads as a glyph somebody drew
/// a ring around.
pub(crate) const GLYPH_SIZE: f32 = METRICS.typography.caption;
/// Held here rather than in a test, where it sat as an assertion between two constants that the
/// compiler folded away: it can only be true or unbuildable, and this is the file that decides it.
const _: () = assert!(GLYPH_SIZE < SIZE);

/// The mark that puts something away: a toast, and the question a modal is asking.
///
/// One place rather than one literal per surface. Two surfaces that close with the same act have to
/// close with the same mark, and nothing but a shared constant makes that survive a redraw.
pub(crate) const DISMISS_GLYPH: &str = "\u{f0156}";

/// Every tone a glyph control is drawn in, resolved from one palette.
///
/// Four roles rather than two pairs of loose colours, because the pairs are what the shell's rule is
/// about: a control under the pointer takes the hover fill *and* the hover ink, and one drawn at
/// rest takes the resting fill and the resting ink. Splitting them across a surface's own colour
/// struct is how a hovered answer ended up wearing the accent under a label that was never measured
/// against it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ControlColors {
    /// Behind the mark at rest: what says the shape answers a press before the pointer arrives.
    pub background: Color,
    /// What the mark reads in at rest.
    pub ink: Color,
    /// Behind the mark under the pointer.
    pub hover: Color,
    /// What the mark reads in under the pointer — the hover accent's own foreground, so the mark
    /// stays legible on the accent.
    pub hover_ink: Color,
}

impl ControlColors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        let choice = role::ChoiceColors::resolve(palette);
        Self {
            background: palette.surface_raised,
            ink: palette.text_muted,
            hover: choice.hover,
            hover_ink: choice.ink,
        }
    }

    /// An action can have its own resting colors, never its own hover pair.
    pub(crate) const fn paint(self, hovered: bool, fill: Color, ink: Color) -> (Color, Color) {
        if hovered {
            (self.hover, self.hover_ink)
        } else {
            (fill, ink)
        }
    }

    /// The tone a control is filled with in one state.
    pub(crate) const fn fill(self, hovered: bool) -> Color {
        self.paint(hovered, self.background, self.ink).0
    }

    /// What its mark reads in, in that same state. Asked beside [`Self::fill`] and never apart from
    /// it: the fill and the ink are one decision, and a caller that takes one without the other is
    /// the drift this pair exists to prevent.
    pub(crate) const fn mark(self, hovered: bool) -> Color {
        self.paint(hovered, self.background, self.ink).1
    }
}

/// The circle behind a mark — a circle whatever it measures, because the radius is half its width.
///
/// Drawn at rest as well as hovered: a mark with no surface under it does not say it can be pressed
/// until the pointer is already on it, and a surface that only appears on hover changes shape as it
/// arrives.
pub(crate) fn circle(bounds: Rect, fill: Color) -> RoundedRect {
    RoundedRect::new(bounds, CornerRadii::all(bounds.width * 0.5), fill)
}

/// Keep keyboard focus visible without spending the pointer's fill.
pub(crate) fn focused(mut shape: RoundedRect, focused: bool, ink: Color) -> RoundedRect {
    if focused {
        shape.border = Some(Border {
            width: 2.0,
            color: ink,
        });
    }
    shape
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: Palette = Theme::DEFAULT.palette;

    #[test]
    fn a_control_takes_its_fill_and_its_ink_from_the_same_state() {
        // The whole point of the pair. Every surface asks both questions with one boolean, so a
        // hovered control cannot end up with the accent behind a mark drawn for the resting fill.
        let colors = ControlColors::resolve(&PALETTE);

        assert_eq!(colors.fill(false), colors.background);
        assert_eq!(colors.mark(false), colors.ink);
        assert_eq!(colors.fill(true), colors.hover);
        assert_eq!(colors.mark(true), colors.hover_ink);
        assert_ne!(colors.fill(false), colors.fill(true));
        assert_ne!(colors.mark(false), colors.mark(true));
    }

    #[test]
    fn every_shipped_palette_lifts_a_control_off_what_holds_it() {
        // A control fill that coincided with the panel under it would be a press target nobody can
        // see, and a hover that coincided with the rest state would be feedback that says nothing.
        for theme in crate::theme::Catalogue::built_in().themes() {
            let palette = theme.palette();
            let colors = ControlColors::resolve(&palette);

            assert_ne!(colors.background, palette.background, "{}", theme.key());
            assert_ne!(colors.background, colors.hover, "{}", theme.key());
            assert_ne!(colors.ink, colors.hover_ink, "{}", theme.key());
        }
    }

    #[test]
    fn the_shape_is_a_circle_at_whatever_size_it_is_given() {
        let colors = ControlColors::resolve(&PALETTE);
        let bounds = Rect::new(10.0, 20.0, SIZE, SIZE);
        let shape = circle(bounds, colors.fill(false));

        assert_eq!(shape.bounds, bounds);
        assert_eq!(shape.radii, CornerRadii::all(SIZE * 0.5));
        assert_eq!(shape.border, None);
        assert_eq!(shape.fill, colors.background);
        // The mark is a sign on the circle, not the circle: it has to leave the ring around it
        // visible, or the surface that says "press me" is the thing the mark painted over.
        const { assert!(GLYPH_SIZE < SIZE) };
    }
}
