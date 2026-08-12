//! Named colors, addressed by the job they do rather than the shade they are.
//!
//! Every color in Wayface goes through a role. A widget asks for `text` or `danger`, never for a
//! specific hex, so swapping the palette recolors the whole shell without touching a single
//! feature. That indirection is also what makes a user-supplied theme possible later: a
//! configuration file names roles, and roles are a closed set this module owns.

use crate::shared::ui::Color;

/// One resolved color per role.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Palette {
    pub background: Color,
    pub surface: Color,
    pub surface_raised: Color,
    pub surface_hover: Color,
    pub scrim: Color,
    pub border: Color,
    pub border_strong: Color,
    pub text: Color,
    pub text_muted: Color,
    pub text_subtle: Color,
    pub on_accent: Color,
    pub primary: Color,
    pub secondary: Color,
    pub info: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
}

impl Palette {
    /// The dark default, and the palette every existing Wayface surface was drawn against.
    ///
    /// Matches qsrice's own `catppuccin` theme role-for-role rather than only sharing its hues:
    /// `background` is the panel/bar backdrop (qsrice's `Background.qml` draws its bar with
    /// `colors.background`), `surface` is the darker well controls and rows sit in on top of
    /// that (qsrice's row components all use `colors.surface`), and `surface_raised` is the
    /// lighter, more elevated tone qsrice calls `surfaceActive` — used here for anything meant
    /// to visibly pop off the panel, like a notification card.
    pub(crate) const CATPPUCCIN_MOCHA: Self = Self {
        background: Color::srgb8(0x1e, 0x1e, 0x2e),
        surface: Color::srgb8(0x18, 0x18, 0x25),
        surface_raised: Color::srgb8(0x31, 0x32, 0x44),
        surface_hover: Color::srgb8(0x45, 0x47, 0x5a),
        scrim: Color::rgba(0.0, 0.0, 0.0, 0.45),
        border: Color::srgb8(0x45, 0x47, 0x5a),
        border_strong: Color::srgb8(0x7f, 0x84, 0x9c),
        text: Color::srgb8(0xcd, 0xd6, 0xf4),
        text_muted: Color::srgb8(0xba, 0xc2, 0xde),
        text_subtle: Color::srgb8(0x7f, 0x84, 0x9c),
        on_accent: Color::srgb8(0x11, 0x11, 0x1b),
        primary: Color::srgb8(0xcb, 0xa6, 0xf7),
        secondary: Color::srgb8(0x94, 0xe2, 0xd5),
        info: Color::srgb8(0x89, 0xb4, 0xfa),
        success: Color::srgb8(0xa6, 0xe3, 0xa1),
        warning: Color::srgb8(0xf9, 0xe2, 0xaf),
        danger: Color::srgb8(0xf3, 0x8b, 0xa8),
    };

    /// The light counterpart.
    ///
    /// It began as a test fixture, kept because it was the only thing that could prove a role is
    /// semantic: a palette that has only ever been dark hides roles that are really "a dark
    /// shade" wearing a role's name. Now that theme selection exists it is a real choice, and the
    /// years of it being asserted against are why inverting the shell does not break a single
    /// surface.
    pub(crate) const CATPPUCCIN_LATTE: Self = Self {
        background: Color::srgb8(0xef, 0xf1, 0xf5),
        surface: Color::srgb8(0xcc, 0xd0, 0xda),
        surface_raised: Color::srgb8(0xe6, 0xe9, 0xef),
        surface_hover: Color::srgb8(0xbc, 0xc0, 0xcc),
        scrim: Color::rgba(0.0, 0.0, 0.0, 0.35),
        border: Color::srgb8(0xbc, 0xc0, 0xcc),
        border_strong: Color::srgb8(0x8c, 0x8f, 0xa1),
        text: Color::srgb8(0x4c, 0x4f, 0x69),
        text_muted: Color::srgb8(0x5c, 0x5f, 0x77),
        text_subtle: Color::srgb8(0x8c, 0x8f, 0xa1),
        on_accent: Color::srgb8(0xef, 0xf1, 0xf5),
        primary: Color::srgb8(0x88, 0x39, 0xef),
        secondary: Color::srgb8(0x17, 0x92, 0x99),
        info: Color::srgb8(0x1e, 0x66, 0xf5),
        success: Color::srgb8(0x40, 0xa0, 0x2b),
        warning: Color::srgb8(0xdf, 0x8e, 0x1d),
        danger: Color::srgb8(0xd2, 0x0f, 0x39),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_light_palette_actually_inverts_rather_than_renaming_dark_shades() {
        let dark = Palette::CATPPUCCIN_MOCHA;
        let light = Palette::CATPPUCCIN_LATTE;
        let luminance =
            |color: Color| color.red * 0.2126 + color.green * 0.7152 + color.blue * 0.0722;

        // A role that means "background" must be light in a light theme and dark in a dark one.
        assert!(luminance(light.background) > luminance(dark.background));
        assert!(luminance(light.text) < luminance(dark.text));
        // Text has to stay readable on its own background in both directions.
        assert!((luminance(light.text) - luminance(light.background)).abs() > 0.4);
        assert!((luminance(dark.text) - luminance(dark.background)).abs() > 0.4);
        assert!((luminance(dark.on_accent) - luminance(dark.primary)).abs() > 0.2);
    }
}
