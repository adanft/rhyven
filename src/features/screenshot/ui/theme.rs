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
    pub choice: role::ChoiceColors,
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
            choice: role::ChoiceColors::resolve(palette),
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
        assert_eq!(colors.choice.hover, palette.secondary);
        assert_eq!(colors.choice.selected, palette.primary);
        assert_eq!(colors.choice.ink, palette.on_accent);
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
        assert_ne!(colors.choice.selected, colors.choice.hover);
        assert_ne!(colors.choice.selected, colors.panel);
        assert_ne!(colors.choice.hover, colors.panel);
        // And whatever is drawn on the first two has to survive being on them.
        assert_ne!(colors.choice.ink, colors.choice.selected);
        assert_ne!(colors.choice.ink, colors.choice.hover);
        // An off track is a groove, never mistakable for a switch that is on.
        assert_ne!(colors.track_off, colors.choice.selected);
    }
}
