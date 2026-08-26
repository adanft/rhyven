//! Named colors, addressed by the job they do rather than the shade they are.
//!
//! Every color in Wayface goes through a role. A widget asks for `text` or `danger`, never for a
//! specific hex, so swapping the palette recolors the whole shell without touching a single
//! feature. That indirection is also what makes a user-supplied theme possible later: a
//! configuration file names roles, and roles are a closed set this module owns.

use crate::shared::ui::Color;

/// How much of a dark theme's own floor its scrim keeps: enough to hush everything behind a
/// full-screen panel without hiding where you are.
///
/// One depth for the whole shell. Six surfaces dim the screen, and six alphas would be six
/// different dims for the same job.
const SCRIM_ALPHA: f32 = 0.5;

/// What a light theme dims with instead of its own floor.
///
/// A light palette's floor is near-white, and half of that laid over the screen would lighten what
/// the scrim exists to push back — leaving a light dialog with nothing behind it to stand against.
/// Shallower than a dark theme's on purpose: dimming a pale desktop as hard as a dark one turns it
/// grey rather than recessed.
const LIGHT_SCRIM: Color = Color::rgba(0.0, 0.0, 0.0, 0.35);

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
    /// The wash a theme whose floor is `background` dims the screen behind a full-screen panel
    /// with.
    ///
    /// The shell's one derivation of that role, and the only place either alpha is spent. A dark
    /// theme dims with its own floor, so the wash over the screen is made of the same tone as the
    /// panel standing on it; a light theme keeps a dark wash for the reason [`LIGHT_SCRIM`] gives.
    ///
    /// Not `const`, because darkness is measured rather than declared. The palettes below name
    /// their floor once and derive their scrim from that name instead of from a second copy of the
    /// hex, and a test holds every one of them to this function.
    pub(crate) fn scrim_over(background: Color) -> Color {
        if super::relative_luminance(background) < 0.5 {
            background.multiplied_alpha(SCRIM_ALPHA)
        } else {
            LIGHT_SCRIM
        }
    }

    const CATPPUCCIN_MOCHA_FLOOR: Color = Color::srgb8(0x11, 0x11, 0x1b);

    /// The dark default, and the palette every existing Wayface surface was drawn against.
    ///
    /// Matches qsrice's own `catppuccin` theme role-for-role rather than only sharing its hues.
    ///
    /// The three surface rungs are painted deepest first, and the order matters more than the
    /// shades do. `background` is the floor every panel and every bar island sits on — qsrice
    /// calls it `shadow`, and it is the darkest tone in the palette, not the lightest. `surface`
    /// is the rung above it, where a well cut into a panel sits: a search field, a row, a card.
    /// `surface_raised` is above that again, for what should read as lifted off the panel.
    ///
    /// A well is therefore *lighter* than the panel holding it, which is the opposite of what
    /// "background above, surface below" suggests. Getting these two the wrong way round is
    /// invisible in isolation — both are dark — and obvious the moment a panel is put on a
    /// wallpaper next to one that has them right.
    pub(crate) const CATPPUCCIN_MOCHA: Self = Self {
        background: Self::CATPPUCCIN_MOCHA_FLOOR,
        surface: Color::srgb8(0x1e, 0x1e, 0x2e),
        surface_raised: Color::srgb8(0x31, 0x32, 0x44),
        surface_hover: Color::srgb8(0x45, 0x47, 0x5a),
        scrim: Self::CATPPUCCIN_MOCHA_FLOOR.multiplied_alpha(SCRIM_ALPHA),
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
        warning: Color::srgb8(0xfa, 0xb3, 0x87),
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
        background: Color::srgb8(0xdc, 0xe0, 0xe8),
        surface: Color::srgb8(0xe6, 0xe9, 0xef),
        surface_raised: Color::srgb8(0xef, 0xf1, 0xf5),
        surface_hover: Color::srgb8(0xbc, 0xc0, 0xcc),
        scrim: LIGHT_SCRIM,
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
        warning: Color::srgb8(0xfe, 0x64, 0x0b),
        danger: Color::srgb8(0xd2, 0x0f, 0x39),
    };
    // The palettes below are imported from the reference rice's own role table rather than
    // hand-tuned. Its vocabulary is smaller than this one, so three roles are derived:
    // `surface` is the backdrop at four fifths brightness — the darker well controls sit in;
    // `border_strong` and `text_subtle` are the midpoint between the outline and the muted text,
    // which is exactly what the two hand-tuned palettes already use. Two have no source at all:
    // `warning` takes the secondary accent, and `success` takes the hover accent, because that
    // vocabulary names neither a caution nor a success colour.

    const ROSE_PINE_FLOOR: Color = Color::srgb8(0x19, 0x17, 0x24);

    /// Rose Pine, imported from the reference rice's own role table.
    pub(crate) const ROSE_PINE: Self = Self {
        background: Self::ROSE_PINE_FLOOR,
        surface: Color::srgb8(0x1f, 0x1d, 0x2e),
        surface_raised: Color::srgb8(0x26, 0x23, 0x3a),
        surface_hover: Color::srgb8(0x40, 0x3d, 0x52),
        scrim: Self::ROSE_PINE_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x40, 0x3d, 0x52),
        border_strong: Color::srgb8(0x68, 0x64, 0x7e),
        text: Color::srgb8(0xe0, 0xde, 0xf4),
        text_muted: Color::srgb8(0x90, 0x8c, 0xaa),
        text_subtle: Color::srgb8(0x68, 0x64, 0x7e),
        on_accent: Color::srgb8(0x19, 0x17, 0x24),
        primary: Color::srgb8(0xc4, 0xa7, 0xe7),
        secondary: Color::srgb8(0xeb, 0xbc, 0xba),
        info: Color::srgb8(0x9c, 0xcf, 0xd8),
        success: Color::srgb8(0xeb, 0xbc, 0xba),
        warning: Color::srgb8(0xf6, 0xc1, 0x77),
        danger: Color::srgb8(0xeb, 0x6f, 0x92),
    };

    const AYU_DARK_FLOOR: Color = Color::srgb8(0x00, 0x00, 0x00);

    /// Ayu Dark, imported from the reference rice's own role table.
    pub(crate) const AYU_DARK: Self = Self {
        background: Self::AYU_DARK_FLOOR,
        surface: Color::srgb8(0x0d, 0x10, 0x17),
        surface_raised: Color::srgb8(0x16, 0x1a, 0x24),
        surface_hover: Color::srgb8(0x1b, 0x1f, 0x29),
        scrim: Self::AYU_DARK_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x1b, 0x1f, 0x29),
        border_strong: Color::srgb8(0x5a, 0x66, 0x74),
        text: Color::srgb8(0xbf, 0xbd, 0xb6),
        text_muted: Color::srgb8(0x99, 0xad, 0xbf),
        text_subtle: Color::srgb8(0x5a, 0x66, 0x74),
        on_accent: Color::srgb8(0x0d, 0x10, 0x17),
        primary: Color::srgb8(0xe6, 0xb4, 0x50),
        secondary: Color::srgb8(0xaa, 0xd9, 0x4c),
        info: Color::srgb8(0x59, 0xc2, 0xff),
        success: Color::srgb8(0xaa, 0xd9, 0x4c),
        warning: Color::srgb8(0xff, 0x8f, 0x40),
        danger: Color::srgb8(0xd9, 0x57, 0x57),
    };

    const AURA_FLOOR: Color = Color::srgb8(0x0f, 0x0f, 0x0f);

    /// Aura, imported from the reference rice's own role table.
    pub(crate) const AURA: Self = Self {
        background: Self::AURA_FLOOR,
        surface: Color::srgb8(0x15, 0x14, 0x1b),
        surface_raised: Color::srgb8(0x2e, 0x2b, 0x38),
        surface_hover: Color::srgb8(0x3d, 0x37, 0x5e),
        scrim: Self::AURA_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x3d, 0x37, 0x5e),
        border_strong: Color::srgb8(0x7d, 0x7a, 0x8d),
        text: Color::srgb8(0xed, 0xec, 0xee),
        text_muted: Color::srgb8(0xbd, 0xbd, 0xbd),
        text_subtle: Color::srgb8(0x7d, 0x7a, 0x8d),
        on_accent: Color::srgb8(0x15, 0x14, 0x1b),
        primary: Color::srgb8(0xa2, 0x77, 0xff),
        secondary: Color::srgb8(0x61, 0xff, 0xca),
        info: Color::srgb8(0x82, 0xe2, 0xff),
        success: Color::srgb8(0x61, 0xff, 0xca),
        warning: Color::srgb8(0xff, 0xca, 0x85),
        danger: Color::srgb8(0xff, 0x67, 0x67),
    };

    const HACK_THE_BOX_FLOOR: Color = Color::srgb8(0x0b, 0x16, 0x23);

    /// Hack The Box, imported from the reference rice's own role table.
    pub(crate) const HACK_THE_BOX: Self = Self {
        background: Self::HACK_THE_BOX_FLOOR,
        surface: Color::srgb8(0x14, 0x1d, 0x2b),
        surface_raised: Color::srgb8(0x1a, 0x23, 0x32),
        surface_hover: Color::srgb8(0x26, 0x31, 0x43),
        scrim: Self::HACK_THE_BOX_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x26, 0x31, 0x43),
        border_strong: Color::srgb8(0x56, 0x65, 0x7c),
        text: Color::srgb8(0xa4, 0xb1, 0xcd),
        text_muted: Color::srgb8(0x87, 0x99, 0xb5),
        text_subtle: Color::srgb8(0x56, 0x65, 0x7c),
        on_accent: Color::srgb8(0x10, 0x19, 0x27),
        primary: Color::srgb8(0x9f, 0xef, 0x00),
        secondary: Color::srgb8(0x5c, 0xec, 0xc6),
        info: Color::srgb8(0x5c, 0xb2, 0xff),
        success: Color::srgb8(0x5c, 0xec, 0xc6),
        warning: Color::srgb8(0xff, 0xcc, 0x5c),
        danger: Color::srgb8(0xff, 0x3e, 0x3e),
    };

    const AURORA_X_FLOOR: Color = Color::srgb8(0x01, 0x03, 0x0b);

    /// Aurora X, imported from the reference rice's own role table.
    pub(crate) const AURORA_X: Self = Self {
        background: Self::AURORA_X_FLOOR,
        surface: Color::srgb8(0x07, 0x09, 0x0f),
        surface_raised: Color::srgb8(0x15, 0x18, 0x2b),
        surface_hover: Color::srgb8(0x26, 0x2e, 0x47),
        scrim: Self::AURORA_X_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x26, 0x2e, 0x47),
        border_strong: Color::srgb8(0x67, 0x76, 0xa3),
        text: Color::srgb8(0xc7, 0xd5, 0xff),
        text_muted: Color::srgb8(0xa8, 0xbe, 0xff),
        text_subtle: Color::srgb8(0x67, 0x76, 0xa3),
        on_accent: Color::srgb8(0x07, 0x09, 0x0f),
        primary: Color::srgb8(0x86, 0xa5, 0xff),
        secondary: Color::srgb8(0xc7, 0x78, 0xdb),
        info: Color::srgb8(0x89, 0xdd, 0xff),
        success: Color::srgb8(0xc7, 0x78, 0xdb),
        warning: Color::srgb8(0xe6, 0xdb, 0x7f),
        danger: Color::srgb8(0xff, 0x53, 0x70),
    };

    const PALENIGHT_FLOOR: Color = Color::srgb8(0x23, 0x26, 0x35);

    /// Palenight, imported from the reference rice's own role table.
    pub(crate) const PALENIGHT: Self = Self {
        background: Self::PALENIGHT_FLOOR,
        surface: Color::srgb8(0x29, 0x2d, 0x3e),
        surface_raised: Color::srgb8(0x31, 0x36, 0x4a),
        surface_hover: Color::srgb8(0x4c, 0x53, 0x74),
        scrim: Self::PALENIGHT_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x4c, 0x53, 0x74),
        border_strong: Color::srgb8(0x7b, 0x7e, 0x97),
        text: Color::srgb8(0xbf, 0xc7, 0xd5),
        text_muted: Color::srgb8(0xaa, 0xaa, 0xbb),
        text_subtle: Color::srgb8(0x7b, 0x7e, 0x97),
        on_accent: Color::srgb8(0x29, 0x2d, 0x3e),
        primary: Color::srgb8(0xc7, 0x92, 0xea),
        secondary: Color::srgb8(0xc3, 0xe8, 0x8d),
        info: Color::srgb8(0x89, 0xdd, 0xff),
        success: Color::srgb8(0xc3, 0xe8, 0x8d),
        warning: Color::srgb8(0xff, 0xcb, 0x6b),
        danger: Color::srgb8(0xff, 0x55, 0x72),
    };

    const ONE_DARK_FLOOR: Color = Color::srgb8(0x21, 0x25, 0x2b);

    /// One Dark, imported from the reference rice's own role table.
    pub(crate) const ONE_DARK: Self = Self {
        background: Self::ONE_DARK_FLOOR,
        surface: Color::srgb8(0x28, 0x2c, 0x34),
        surface_raised: Color::srgb8(0x2c, 0x31, 0x3a),
        surface_hover: Color::srgb8(0x3a, 0x3f, 0x4b),
        scrim: Self::ONE_DARK_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x3a, 0x3f, 0x4b),
        border_strong: Color::srgb8(0x6b, 0x72, 0x7f),
        text: Color::srgb8(0xab, 0xb2, 0xbf),
        text_muted: Color::srgb8(0x9d, 0xa5, 0xb4),
        text_subtle: Color::srgb8(0x6b, 0x72, 0x7f),
        on_accent: Color::srgb8(0x21, 0x25, 0x2b),
        primary: Color::srgb8(0x61, 0xaf, 0xef),
        secondary: Color::srgb8(0x98, 0xc3, 0x79),
        info: Color::srgb8(0x56, 0xb6, 0xc2),
        success: Color::srgb8(0x98, 0xc3, 0x79),
        warning: Color::srgb8(0xd1, 0x9a, 0x66),
        danger: Color::srgb8(0xe0, 0x6c, 0x75),
    };

    const KANAGAWA_WAVE_FLOOR: Color = Color::srgb8(0x16, 0x16, 0x1d);

    /// Kanagawa Wave, imported from the reference rice's own role table.
    pub(crate) const KANAGAWA_WAVE: Self = Self {
        background: Self::KANAGAWA_WAVE_FLOOR,
        surface: Color::srgb8(0x1f, 0x1f, 0x28),
        surface_raised: Color::srgb8(0x2a, 0x2a, 0x37),
        surface_hover: Color::srgb8(0x54, 0x54, 0x6d),
        scrim: Self::KANAGAWA_WAVE_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x54, 0x54, 0x6d),
        border_strong: Color::srgb8(0x8e, 0x8a, 0x80),
        text: Color::srgb8(0xdc, 0xd7, 0xba),
        text_muted: Color::srgb8(0xc8, 0xc0, 0x93),
        text_subtle: Color::srgb8(0x8e, 0x8a, 0x80),
        on_accent: Color::srgb8(0x16, 0x16, 0x1d),
        primary: Color::srgb8(0x7e, 0x9c, 0xd8),
        secondary: Color::srgb8(0x98, 0xbb, 0x6c),
        info: Color::srgb8(0x7a, 0xa8, 0x9f),
        success: Color::srgb8(0x98, 0xbb, 0x6c),
        warning: Color::srgb8(0xe6, 0xc3, 0x84),
        danger: Color::srgb8(0xff, 0x5d, 0x62),
    };

    const KANAGAWA_DRAGON_FLOOR: Color = Color::srgb8(0x0d, 0x0c, 0x0c);

    /// Kanagawa Dragon, imported from the reference rice's own role table.
    pub(crate) const KANAGAWA_DRAGON: Self = Self {
        background: Self::KANAGAWA_DRAGON_FLOOR,
        surface: Color::srgb8(0x18, 0x16, 0x16),
        surface_raised: Color::srgb8(0x28, 0x27, 0x27),
        surface_hover: Color::srgb8(0x62, 0x5e, 0x5a),
        scrim: Self::KANAGAWA_DRAGON_FLOOR.multiplied_alpha(SCRIM_ALPHA),
        border: Color::srgb8(0x62, 0x5e, 0x5a),
        border_strong: Color::srgb8(0x84, 0x82, 0x7b),
        text: Color::srgb8(0xc5, 0xc9, 0xc5),
        text_muted: Color::srgb8(0xa6, 0xa6, 0x9c),
        text_subtle: Color::srgb8(0x84, 0x82, 0x7b),
        on_accent: Color::srgb8(0x0d, 0x0c, 0x0c),
        primary: Color::srgb8(0x8b, 0xa4, 0xb0),
        secondary: Color::srgb8(0x87, 0xa9, 0x87),
        info: Color::srgb8(0x8e, 0xa4, 0xa2),
        success: Color::srgb8(0x87, 0xa9, 0x87),
        warning: Color::srgb8(0xc4, 0xb2, 0x8a),
        danger: Color::srgb8(0xc4, 0x74, 0x6e),
    };

    /// Atom One Light, imported from the reference rice's own role table.
    pub(crate) const ATOM_ONE_LIGHT: Self = Self {
        background: Color::srgb8(0xdb, 0xdb, 0xdc),
        surface: Color::srgb8(0xea, 0xea, 0xeb),
        surface_raised: Color::srgb8(0xfa, 0xfa, 0xfa),
        surface_hover: Color::srgb8(0x9d, 0x9d, 0x9f),
        scrim: LIGHT_SCRIM,
        border: Color::srgb8(0x9d, 0x9d, 0x9f),
        border_strong: Color::srgb8(0x83, 0x84, 0x8b),
        text: Color::srgb8(0x38, 0x3a, 0x42),
        // Darkened twice over from the imported `#696c77`. Once because that value sat at 4.35:1
        // against this palette's old backdrop, and again when the backdrop moved down a rung to
        // the floor the panels actually sit on — a light theme's floor is its darkest tone, so
        // muted text lost contrast rather than gaining it.
        text_muted: Color::srgb8(0x5a, 0x5d, 0x66),
        text_subtle: Color::srgb8(0x83, 0x84, 0x8b),
        on_accent: Color::srgb8(0xfa, 0xfa, 0xfa),
        // Deepened from the imported blue, which is bright enough that the near-white this
        // theme writes on it lands at 3.88:1 — under what a button label needs.
        primary: Color::srgb8(0x3a, 0x6d, 0xdc),
        secondary: Color::srgb8(0x50, 0xa1, 0x4f),
        info: Color::srgb8(0x01, 0x84, 0xbc),
        success: Color::srgb8(0x50, 0xa1, 0x4f),
        warning: Color::srgb8(0x98, 0x68, 0x01),
        danger: Color::srgb8(0xe4, 0x56, 0x49),
    };

    /// Kanagawa Lotus, imported from the reference rice's own role table.
    pub(crate) const KANAGAWA_LOTUS: Self = Self {
        background: Color::srgb8(0xd5, 0xce, 0xa3),
        surface: Color::srgb8(0xe5, 0xdd, 0xb0),
        surface_raised: Color::srgb8(0xf2, 0xec, 0xbc),
        surface_hover: Color::srgb8(0xa0, 0x9c, 0xac),
        scrim: LIGHT_SCRIM,
        border: Color::srgb8(0xa0, 0x9c, 0xac),
        border_strong: Color::srgb8(0x88, 0x85, 0x86),
        text: Color::srgb8(0x54, 0x54, 0x64),
        // The lightest tone that still clears 4.5:1 here, at 4.56. Darkened once from the
        // imported value and again when the backdrop dropped to the floor panels sit on. This
        // palette has no room left: its own `text` only reaches 4.66, so a muted tone any softer
        // stops being readable rather than merely being quieter.
        text_muted: Color::srgb8(0x59, 0x57, 0x4c),
        text_subtle: Color::srgb8(0x88, 0x85, 0x86),
        on_accent: Color::srgb8(0xf2, 0xec, 0xbc),
        primary: Color::srgb8(0x4d, 0x69, 0x9b),
        secondary: Color::srgb8(0x62, 0x4c, 0x83),
        info: Color::srgb8(0x59, 0x7b, 0x75),
        success: Color::srgb8(0x62, 0x4c, 0x83),
        warning: Color::srgb8(0xcc, 0x6d, 0x00),
        danger: Color::srgb8(0xc8, 0x40, 0x53),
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

    #[test]
    fn every_dark_palette_dims_with_its_own_floor_and_every_light_one_with_a_dark_wash() {
        for theme in crate::theme::Catalogue::built_in().themes() {
            let palette = theme.palette();
            let key = theme.key();

            // The relationship, never the hex. A palette added later is held to the same rule
            // without anyone having to remember to write its scrim down a second time.
            assert_eq!(
                palette.scrim,
                Palette::scrim_over(palette.background),
                "{key}"
            );
            // A scrim hushes the screen. Opaque it would be a curtain, and transparent it would
            // not be there at all.
            assert!(
                palette.scrim.alpha > 0.0 && palette.scrim.alpha < 1.0,
                "{key}"
            );

            if theme.is_dark() {
                // The same tone the panel in front of it is made of, at half strength.
                assert_eq!(palette.scrim.with_alpha(1.0), palette.background, "{key}");
                assert_eq!(palette.scrim.alpha, SCRIM_ALPHA, "{key}");
            } else {
                // Its own floor is near-white, and half of that laid over the screen would
                // lighten what the scrim is there to push back.
                assert_eq!(palette.scrim, LIGHT_SCRIM, "{key}");
                assert!(
                    crate::theme::relative_luminance(palette.scrim.with_alpha(1.0))
                        < crate::theme::relative_luminance(palette.background),
                    "{key}"
                );
            }
        }
    }
}
