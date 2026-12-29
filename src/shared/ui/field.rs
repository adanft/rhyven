//! The shell's one field: every surface that takes typing draws this and nothing else.
//!
//! [`InputLayout`] beside it already owns where the glyphs go once a field's bounds and insets are
//! known. What lives here is everything that decides those two: how tall a field is, how it is
//! rounded, what size it is set in, what it keeps at either end, and which tone it is filled with.
//! Four surfaces used to answer those questions separately from the same numbers, and the control
//! center's answers had drifted far enough that its prompt was visibly a different control.
//!
//! Sourced from [`crate::theme`] rather than from literals, for the reason the launcher's own
//! theme module gives: the ladder is the shell's vocabulary, and a field that named its own
//! measurements would be a fifth copy wearing a shared name.

use super::input::{InputInsets, InputLayout, InputViewport};
use super::{Color, CornerRadii, LineMetrics, Rect, RoundedRect};
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

/// How tall a field is, wherever one appears.
///
/// Its own number rather than a rung of the spacing ladder: a field is a control sized to the line
/// inside it plus the air around it, and the surrounding steps put the text either against the
/// edge or adrift in the middle.
pub(crate) const HEIGHT: f32 = 42.0;
/// Large enough to capsule the field at that height, and at any other one it is ever given.
pub(crate) const RADIUS: f32 = METRICS.radius.full;
/// What a field's text is set in: the size a control label takes, which is what a field is.
pub(crate) const TEXT_SIZE: f32 = METRICS.typography.title;
/// The air a field keeps at each end, so a caret run to the end is not against the edge.
pub(crate) const PADDING: f32 = METRICS.space.xl;
/// A leading mark, drawn at the same size as the text beside it — it is a glyph in the field's own
/// font, not an image, so it should read as the same weight of mark the text does.
pub(crate) const ICON_SIZE: f32 = TEXT_SIZE;
/// The slot that mark is given, wider than the glyph so the text after it starts at one fixed
/// place rather than wherever this particular glyph happened to end.
pub(crate) const ICON_SLOT_WIDTH: f32 = 24.0;

/// What a field keeps at its leading edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldLead {
    /// A fixed slot for a mark saying what the field narrows. The text clears the slot rather than
    /// the glyph, so swapping the magnifier for a narrower one cannot drag the placeholder with it.
    Icon,
    /// Air alone, for a field whose question is already asked above it.
    Plain,
}

/// The tone a field is filled with in one state — and, now that a field is a fill and nothing
/// else, the only thing that can say which of several fields is listening.
///
/// The palette paints its surfaces deepest first, and a well reads as a well by being one rung
/// above whatever holds it. Every surface that takes typing in this shell is a panel — the modal's
/// sheet is a centered one — so that rung is `surface`, which is the role the palette names a search
/// field with. A field taking keys stands one rung further up, and a surface that never asks draws
/// at the panel's own rung, so a panel with a single field looks exactly as it always has.
///
/// Free of any particular field, because a surface resolving its whole palette up front has no
/// field in hand yet — and nothing about a field's bounds could change the answer.
pub(crate) const fn fill(focused: bool, palette: &Palette) -> Color {
    if focused {
        palette.surface_raised
    } else {
        palette.surface
    }
}

/// How wide the caret is drawn, in logical pixels.
pub(crate) const CARET_WIDTH: f32 = 1.5;

/// One glyph for each hidden character. Protected hosts supply only a count.
pub(crate) const MASK: &str = "\u{2022}";

/// One field, as every surface in this shell draws it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Field {
    pub bounds: Rect,
    lead: FieldLead,
    focused: bool,
}

impl Field {
    /// A field at rest. Callers place it; everything about how it looks is decided here.
    pub(crate) const fn new(bounds: Rect, lead: FieldLead) -> Self {
        Self {
            bounds,
            lead,
            focused: false,
        }
    }

    /// Marks this field as the one the next keystroke reaches.
    ///
    /// Only a surface with more than one field has to say: where a field is the only thing on its
    /// surface that takes keys, there is nothing it could be confused with, and the question does
    /// not arise.
    pub(crate) const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// The space reserved around the editable text.
    ///
    /// Horizontal only. A line is centered in the box the insets leave, so a vertical inset shrinks
    /// the box that centering is measured in and buys nothing.
    pub(crate) const fn insets(self) -> InputInsets {
        let leading = match self.lead {
            FieldLead::Icon => PADDING + ICON_SLOT_WIDTH,
            FieldLead::Plain => PADDING,
        };
        InputInsets::new(leading, 0.0, PADDING, 0.0)
    }

    pub(crate) const fn layout(self) -> InputLayout {
        InputLayout::new(self.bounds, self.insets())
    }

    /// The single source of editable geometry for both rendering and pointer mapping.
    pub(crate) fn viewport(self, metrics: LineMetrics) -> InputViewport {
        self.layout().viewport(metrics)
    }

    /// The tone this field is filled with.
    pub(crate) const fn fill(self, palette: &Palette) -> Color {
        fill(self.focused, palette)
    }

    /// A fill and nothing else. The field is a well sunk into what holds it, and a well is read
    /// from the tone inside it; an outline on top would be the same statement made twice, in a
    /// colour strong enough to make the field compete with whatever it is there to narrow.
    pub(crate) fn rounded_rect(self, palette: &Palette) -> RoundedRect {
        RoundedRect::new(self.bounds, CornerRadii::all(RADIUS), self.fill(palette))
    }

    /// The box a leading mark is drawn in, centered in the field at its leading inset. `None` where
    /// the field keeps no slot for one.
    pub(crate) fn icon_bounds(self) -> Option<Rect> {
        match self.lead {
            FieldLead::Icon => Some(Rect::new(
                self.bounds.x + PADDING,
                self.bounds.y + (self.bounds.height - ICON_SIZE) * 0.5,
                ICON_SIZE,
                ICON_SIZE,
            )),
            FieldLead::Plain => None,
        }
    }

    /// The clear and reveal buttons occupy the same square at the trailing end.
    pub(crate) fn action_bounds(self) -> Rect {
        let inset = (self.bounds.height - super::control::SIZE) * 0.5;
        Rect::new(
            self.bounds.x + self.bounds.width - inset - super::control::SIZE,
            self.bounds.y + inset,
            super::control::SIZE,
            super::control::SIZE,
        )
    }

    pub(crate) fn text_area(mut self, has_action: bool) -> Self {
        if has_action {
            self.bounds.width = (self.bounds.width - self.bounds.height).max(0.0);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: Palette = Theme::DEFAULT.palette;
    const BOUNDS: Rect = Rect::new(32.0, 302.0, 424.0, HEIGHT);

    #[test]
    fn a_leading_slot_indents_by_the_slot_rather_than_by_the_glyph() {
        let searchable = Field::new(BOUNDS, FieldLead::Icon);
        let plain = Field::new(BOUNDS, FieldLead::Plain);
        let icon = searchable.icon_bounds().expect("a slot for the magnifier");

        assert_eq!(searchable.insets(), InputInsets::new(40.0, 0.0, 16.0, 0.0));
        assert_eq!(plain.insets(), InputInsets::new(16.0, 0.0, 16.0, 0.0));
        assert_eq!(plain.icon_bounds(), None);
        assert!(plain.text_area(true).bounds.width < plain.bounds.width);
        // The text clears the slot, not the glyph, so the gap after the mark is whatever the glyph
        // left unused inside it.
        assert_eq!(
            searchable.layout().text_bounds().x - (icon.x + icon.width),
            ICON_SLOT_WIDTH - ICON_SIZE
        );
        assert_eq!(
            icon.y + icon.height * 0.5,
            BOUNDS.y + BOUNDS.height * 0.5,
            "the mark is centered in the field"
        );
        const { assert!(ICON_SLOT_WIDTH >= ICON_SIZE) };
    }

    #[test]
    fn a_field_is_a_fill_and_nothing_else() {
        let field = Field::new(BOUNDS, FieldLead::Icon);
        let shape = field.rounded_rect(&PALETTE);

        assert_eq!(shape.bounds, BOUNDS);
        assert_eq!(shape.radii, CornerRadii::all(RADIUS));
        // No outline in either state. Dropping it is what lets the focus mark be the fill.
        assert_eq!(shape.border, None);
        assert_eq!(field.focused(true).rounded_rect(&PALETTE).border, None);

        // A well is one rung above the panel that holds it, and the field taking keys is one rung
        // above that.
        assert_eq!(field.fill(&PALETTE), PALETTE.surface);
        assert_eq!(field.focused(true).fill(&PALETTE), PALETTE.surface_raised);
    }

    #[test]
    fn every_shipped_palette_can_tell_a_listening_field_from_a_waiting_one() {
        // The focus mark is a tone and nothing else now, so a palette whose two rungs coincided
        // would leave a form with two bands unable to say which of them takes the keys.
        for theme in crate::theme::Catalogue::built_in().themes() {
            let palette = theme.palette();
            assert_ne!(
                fill(false, &palette),
                fill(true, &palette),
                "{} cannot mark a focused field",
                theme.key()
            );
        }
    }

    #[test]
    fn the_line_centers_in_the_field_whatever_the_lead_reserves() {
        let metrics = LineMetrics {
            ascender: 16.0,
            descender: -4.0,
            line_height: 20.0,
        };

        for lead in [FieldLead::Icon, FieldLead::Plain] {
            let field = Field::new(BOUNDS, lead);
            let viewport = field.viewport(metrics);
            let line = viewport.line_bounds;
            let off_center = (line.y + line.height * 0.5) - (BOUNDS.y + BOUNDS.height * 0.5);

            // The whole field clips the text, so the box the caret rides is the field's own height.
            assert_eq!(viewport.clip_bounds.height, BOUNDS.height);
            // Within the half pixel rounding the baseline to a whole one may cost, and no more.
            assert!(off_center.abs() <= 0.5, "{lead:?} sits {off_center}px off");
        }
    }
}
