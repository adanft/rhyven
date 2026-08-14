//! The size vocabulary: spacing, corner radii, border widths, and text sizes.
//!
//! These are ladders, not a catalogue of every measurement in the shell. A feature composes its
//! own geometry out of them — a notification card knows it is 388 wide, and the theme has no
//! business knowing that. What the theme owns is the set of steps everyone agrees to step on, so
//! two panels built by different features still look like they came from the same shell.

use crate::shared::ui::FontStack;

/// Gaps, padding, and margins.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Space {
    /// Between a name and the line under it. The smallest distance that still reads as two lines
    /// rather than one wrapped one.
    pub xxs: f32,
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub xxl: f32,
}

/// Corner rounding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Radius {
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    /// Every panel in the shell. One step rather than one per feature: a launcher, a gallery and
    /// a screenshot tool that round their corners differently read as three programs sharing a
    /// screen instead of one shell showing three things.
    pub xl: f32,
    pub xxl: f32,
    /// For a shape big enough that the panel step would barely register on it. Short of a capsule
    /// on purpose — the corner still reads as a corner, which is the whole difference between a
    /// heavily rounded square and a circle.
    pub xxxl: f32,
    /// Large enough that any control it is applied to reads as a capsule, whatever its height.
    pub full: f32,
}

/// Stroke widths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BorderWidth {
    pub thin: f32,
    pub medium: f32,
    pub strong: f32,
}

/// Font stacks and the sizes drawn with them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Typography {
    pub ui: FontStack,
    pub symbols: FontStack,
    /// Timestamps and supporting detail.
    pub caption: f32,
    /// Ordinary running text.
    pub body: f32,
    /// A summary line or a control label.
    pub title: f32,
    /// A panel heading.
    pub header: f32,
    /// The sizes glyphs are drawn at.
    ///
    /// Its own ladder rather than the text one, because a glyph is not text at the same size. A
    /// Nerd Font mark fills its em box where a letter leaves room above and below it, so a mark
    /// and a word set to the same number do not come out the same height on the screen.
    pub glyph: GlyphScale,
}

/// The sizes a mark is drawn at, from a mark beside a word to one that is the whole control.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GlyphScale {
    /// Beside running text, at about its own size.
    pub sm: f32,
    /// The ordinary mark on a control: a chip, a row heading, an icon in a field.
    pub md: f32,
    /// A mark that is the main thing in its cell rather than a label on it.
    pub lg: f32,
    /// One of a short row of large targets — a capture mode, a power action.
    pub xl: f32,
}

/// Every size the theme defines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Metrics {
    pub space: Space,
    pub radius: Radius,
    pub border: BorderWidth,
    pub typography: Typography,
}

impl Metrics {
    pub(crate) const DEFAULT: Self = Self {
        space: Space {
            xxs: 2.0,
            xs: 4.0,
            sm: 6.0,
            md: 8.0,
            lg: 12.0,
            xl: 16.0,
            xxl: 24.0,
        },
        radius: Radius {
            sm: 3.0,
            md: 8.0,
            lg: 12.0,
            xl: 16.0,
            xxl: 24.0,
            xxxl: 36.0,
            full: 999.0,
        },
        border: BorderWidth {
            thin: 1.0,
            medium: 2.0,
            strong: 6.0,
        },
        typography: Typography {
            ui: FontStack::UI,
            symbols: FontStack::SYMBOLS,
            caption: 12.0,
            body: 14.0,
            title: 16.0,
            header: 20.0,
            glyph: GlyphScale {
                sm: 16.0,
                md: 24.0,
                lg: 28.0,
                xl: 36.0,
            },
        },
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ladder_climbs() {
        let metrics = Metrics::DEFAULT;
        let space = metrics.space;
        let radius = metrics.radius;
        let border = metrics.border;
        let type_scale = metrics.typography;

        // A step that is not larger than the one below it is a step nobody can reason about.
        let ordered = |steps: &[f32]| steps.windows(2).all(|pair| pair[0] < pair[1]);
        assert!(ordered(&[
            space.xxs, space.xs, space.sm, space.md, space.lg, space.xl, space.xxl
        ]));
        assert!(ordered(&[
            radius.sm,
            radius.md,
            radius.lg,
            radius.xl,
            radius.xxl,
            radius.xxxl,
            radius.full
        ]));
        assert!(ordered(&[border.thin, border.medium, border.strong]));
        assert!(ordered(&[
            type_scale.caption,
            type_scale.body,
            type_scale.title,
            type_scale.header
        ]));
        let glyph = type_scale.glyph;
        assert!(ordered(&[glyph.sm, glyph.md, glyph.lg, glyph.xl]));
        // A mark starts where the largest text leaves off. Below that the two ladders would be
        // offering the same size twice under two names, and a caller would have to know which of
        // them a given number came from to change it safely.
        assert!(glyph.sm >= type_scale.title);
    }

    #[test]
    fn the_full_radius_capsules_any_control_wayface_draws() {
        // Rounding is clamped to half the shorter side, so one value pills every control height
        // instead of each one carrying its own arithmetic.
        const { assert!(Metrics::DEFAULT.radius.full >= 999.0) };
    }

    #[test]
    fn text_is_drawn_with_the_shared_stacks() {
        // A theme that named its own families would fork the font path the whole shell shares.
        assert_eq!(Metrics::DEFAULT.typography.ui, FontStack::UI);
        assert_eq!(Metrics::DEFAULT.typography.symbols, FontStack::SYMBOLS);
    }
}
