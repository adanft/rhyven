//! The shell's one labelled pill: a word on a capsule that answers a press.
//!
//! A notification card's commands are pills, a device row's trailing word is a pill, and a modal's
//! answers are pills. Three surfaces used to answer separately what such a thing measures, and they
//! did not agree: the card sized each button to its own measured label, the modal sized each answer
//! to a per-character budget, and the device row gave every word one fixed 64px box — wide enough
//! for "Connect" and too narrow for "Disconnect", which was drawn clipped at the pill's own edge
//! with no padding left around it.
//!
//! What is shared is the rule, not the numbers: a pill is its label plus its padding, its radius is
//! half its height, and its label is laid out in the pill inset by half that padding. Height and
//! padding are [`Pill`]'s two fields precisely because the surfaces differ there — a card's row of
//! commands is tighter than a modal's pair of answers — and a difference held as a parameter is one
//! that cannot drift into a private copy.
//!
//! No colours here. The three surfaces genuinely disagree about tone — a card's buttons take
//! [`super::ControlColors`], a device word is accent or danger by what pressing it would do, and a
//! modal's accepting answer wears the primary — so a shared colour struct would be inventing a
//! relationship instead of recording one. Sizing is the relationship they actually share.

use super::{Color, CornerRadii, Rect, RoundedRect};
use crate::theme::{Metrics, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

/// How tall a pill stands where a row is built around it: a device entry's trailing word, a modal's
/// answers.
///
/// Its own number rather than a rung of the spacing ladder, for the reason [`super::control`]
/// records beside its own size: a pill's height is a component dimension, and putting it on a
/// spacing ladder would invent a relationship rather than record one.
pub(crate) const HEIGHT: f32 = 28.0;

/// How tall one is where several share a band inside a card.
///
/// Shorter than [`HEIGHT`], because a notification card wraps its commands onto two rows and
/// reserves the height for both: what a device row spends on one pill, a card spends on two.
pub(crate) const DENSE_HEIGHT: f32 = 24.0;

/// The air a pill keeps around its label: half of it on either side.
///
/// Also the narrowest a pill is ever drawn, because nothing else is added: a pill is its label plus
/// this. A short label therefore yields a short pill, and a label that measured nothing yields the
/// padding alone — still a pill that answers a press, never a zero-width nothing.
pub(crate) const PADDING: f32 = METRICS.space.xl;

/// Between two pills sitting side by side.
///
/// One distance, because it is one relationship: these are two neighbouring targets, and a gap that
/// borrowed a number meaning something else — a card's inset inside its row, say — reads as the same
/// spacing by coincidence and stops being so the moment either number moves.
pub(crate) const GAP: f32 = METRICS.space.sm;

/// What one character of a label is budgeted at where the surface has no font to measure with.
///
/// A budget rather than a measurement: a scene is composed before the renderer has shaped anything,
/// and a pill cannot wait a frame to know how wide it is. The bar's module readings are sized this
/// way for the same reason. It only ever spends a pixel or two of extra pill, and a surface that
/// does have a measurement passes it to [`Pill::around`] instead.
pub(crate) const CHAR_BUDGET: f32 = 7.5;

/// What a pill says while the act it offers is already out.
///
/// One place rather than one literal per surface, for the reason [`super::control`] keeps the
/// dismiss mark in one: a device row's trailing word and a modal's accepting answer both stand for
/// an attempt in flight, and two spellings of that are two different waits. The pill is measured
/// from this word besides, so a second spelling would also be a pill sized for a word nobody draws.
///
/// Here rather than on either surface because neither owns it. A word one of them reached across
/// for would tie a modal to a panel's drawing, or a panel to a modal's, for a string.
pub(crate) const WAITING: &str = "Please wait…";

/// What one surface's pills measure: the two numbers the shell's surfaces legitimately differ on.
///
/// Carried together rather than as two loose constants, because the pair is what the rule is about:
/// the width a pill is measured at and the box its label is laid out in both spend the same padding,
/// and a surface that took one without the other is how a label ended up ellipsized against a pill's
/// own edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pill {
    /// How tall it stands. Also what its radius is half of, so it is a capsule at any width.
    pub height: f32,
    /// The air around its label, half on either side.
    pub padding: f32,
}

impl Pill {
    pub(crate) const fn new(height: f32, padding: f32) -> Self {
        Self { height, padding }
    }

    /// The width a pill draws at around a label the caller has already measured.
    ///
    /// Nothing raises it: a pill is sized by what is written on it, so a one-word command is a small
    /// pill rather than a wide one with a word floating in the middle. A caller that has a bound to
    /// respect — a row a button may not reach past — clamps this itself, and the label then
    /// ellipsizes inside [`Self::label_box`] rather than against the pill's edge.
    pub(crate) const fn around(self, label_width: f32) -> f32 {
        label_width + self.padding
    }

    /// The same width for a surface that cannot measure, at [`CHAR_BUDGET`] a character.
    pub(crate) fn budgeted(self, label: &str) -> f32 {
        self.around(label.chars().count() as f32 * CHAR_BUDGET)
    }

    /// The box a pill's label is laid out in: the pill inset by half the padding on either side.
    ///
    /// The one place the padding is spent, so measurement and drawing cannot disagree about how much
    /// room a label actually has. [`Self::around`] adds exactly this much to what it was given,
    /// which is what makes a label that fits sit centered with its padding intact and one cut short
    /// ellipsize inside the padding rather than against the pill's edge.
    pub(crate) fn label_box(self, bounds: Rect) -> Rect {
        Rect::new(
            bounds.x + self.padding * 0.5,
            bounds.y,
            (bounds.width - self.padding).max(0.0),
            bounds.height,
        )
    }
}

/// The capsule behind a label — a capsule whatever it measures, because the radius is half its
/// height.
///
/// Taken from the bounds rather than from the [`Pill`] that sized them, so a caller drawing a pill
/// it was handed cannot round it to a height it is not.
pub(crate) fn capsule(bounds: Rect, fill: Color) -> RoundedRect {
    RoundedRect::new(bounds, CornerRadii::all(bounds.height * 0.5), fill)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PILL: Pill = Pill::new(HEIGHT, PADDING);

    #[test]
    fn a_pill_is_its_label_plus_its_padding_and_never_less() {
        // The whole rule. A measured label and a budgeted one are sized by the same arithmetic, so a
        // surface with a font and one without cannot end up with two different pills around the same
        // word.
        assert_eq!(PILL.around(40.0), 40.0 + PADDING);
        assert_eq!(PILL.around(0.0), PADDING);
        assert_eq!(PILL.budgeted(""), PADDING);
        assert_eq!(PILL.budgeted("Connect"), 7.0 * CHAR_BUDGET + PADDING);
        // A long word is wider than a short one rather than clipped into the same box — the fault
        // the control center's fixed 64px word slot had.
        assert!(PILL.budgeted("Disconnect") > PILL.budgeted("Connect"));
    }

    #[test]
    fn a_label_keeps_its_padding_whether_it_fits_or_is_cut_short() {
        let fits = PILL.label_box(Rect::new(10.0, 20.0, PILL.around(40.0), HEIGHT));
        assert_eq!(fits.x - 10.0, PADDING * 0.5);
        assert_eq!(fits.width, 40.0);

        // Clamped to a pill narrower than its own label, the box still gives up half the padding on
        // either side: an ellipsis lands inside the padding, never against the pill's edge.
        let cut = PILL.label_box(Rect::new(10.0, 20.0, 30.0, HEIGHT));
        assert_eq!(cut.x - 10.0, PADDING * 0.5);
        assert_eq!(cut.width, 30.0 - PADDING);
        // And a pill squeezed past its own padding reports no room rather than a negative width.
        let none = PILL.label_box(Rect::new(10.0, 20.0, 2.0, HEIGHT));
        assert_eq!(none.width, 0.0);
    }

    #[test]
    fn the_shape_is_a_capsule_at_whatever_height_it_is_given() {
        let bounds = Rect::new(10.0, 20.0, 90.0, HEIGHT);
        let shape = capsule(bounds, Color::rgba(1.0, 1.0, 1.0, 1.0));

        assert_eq!(shape.bounds, bounds);
        assert_eq!(shape.radii, CornerRadii::all(HEIGHT * 0.5));
        assert_eq!(shape.border, None);
        // A card's tighter pill rounds to its own height, not to the standing one's.
        let dense = Rect::new(0.0, 0.0, 40.0, DENSE_HEIGHT);
        assert_eq!(
            capsule(dense, Color::rgba(1.0, 1.0, 1.0, 1.0)).radii,
            CornerRadii::all(DENSE_HEIGHT * 0.5)
        );
        const { assert!(DENSE_HEIGHT < HEIGHT) };
    }
}
