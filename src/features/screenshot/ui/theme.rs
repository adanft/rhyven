//! The screenshot panel's colours, named against the shared palette.

use crate::shared::ui::Color;
use crate::shared::ui::role;
use crate::theme::Palette;

// Sizes live in `layout`, beside the geometry that uses them: this module owns only what changes
// when a palette changes.

/// Every colour this panel draws, resolved from one palette.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Colors {
    pub panel: Color,
    /// A tile or an option under the pointer. Its own hue rather than a dimmer accent, so hovering
    /// the thing already chosen still says something.
    pub hover: Color,
    /// A tile or an option that is chosen.
    pub accent: Color,
    /// Anything drawn on top of either of those two fills.
    pub on_accent: Color,
    /// The track of the cursor switch while it is off — a groove, not a control.
    pub track_off: Color,
    pub text: Color,
    /// The keyboard-focus ring around the control selected by Tab.
    pub focus: Color,
    /// The glyph on a capture-target card at rest, and the mark heading a settings row. Quieter
    /// than the words beside them: a mark is a label for a control, not the control.
    pub icon: Color,
}

impl Colors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: role::panel_plate(palette),
            hover: role::under_pointer(palette),
            accent: palette.primary,
            on_accent: role::on_accent_fill(palette),
            track_off: palette.surface_hover,
            text: palette.text,
            focus: palette.info,
            icon: palette.info,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    #[test]
    fn every_color_names_a_role_rather_than_a_shade() {
        // Asserting hexes here would pin the panel to one palette and defeat theming; what must
        // hold is that each token points at the role that describes its job.
        let palette = Theme::DEFAULT.palette;
        let colors = Colors::resolve(&palette);

        assert_eq!(colors.panel, palette.background);
        assert_eq!(colors.hover, palette.secondary);
        assert_eq!(colors.accent, palette.primary);
        assert_eq!(colors.on_accent, palette.on_accent);
        assert_eq!(colors.track_off, palette.surface_hover);
        assert_eq!(colors.text, palette.text);
        assert_eq!(colors.focus, palette.info);
        assert_eq!(colors.icon, palette.info);
    }

    #[test]
    fn default_keyboard_focus_is_catppuccin_blue() {
        let colors = Colors::resolve(&Theme::DEFAULT.palette);

        assert_eq!(colors.focus, Color::srgb8(0x89, 0xb4, 0xfa));
    }

    #[test]
    fn the_three_states_a_control_can_be_in_are_all_tellable_apart() {
        let colors = Colors::resolve(&Theme::DEFAULT.palette);

        // Chosen, hovered, and at rest each have to read differently, or the panel can show a
        // state it cannot be understood to be in.
        assert_ne!(colors.accent, colors.hover);
        assert_ne!(colors.accent, colors.panel);
        assert_ne!(colors.hover, colors.panel);
        // And whatever is drawn on the first two has to survive being on them.
        assert_ne!(colors.on_accent, colors.accent);
        assert_ne!(colors.on_accent, colors.hover);
        // An off track is a groove, never mistakable for a switch that is on.
        assert_ne!(colors.track_off, colors.accent);
    }
}
