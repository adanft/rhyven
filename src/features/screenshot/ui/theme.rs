//! The screenshot panel's geometry, named against the shared theme.

use crate::shared::ui::Color;
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

// Sizes do not vary by theme, so they stay constants: choosing a palette changes what the panel
// looks like, never how big it is.
pub(crate) const PANEL_RADIUS: f32 = METRICS.radius.xl;
/// The shot itself, sitting inside the panel. It rounds on the step the panel's other contents
/// use rather than on the panel's own — a picture on a surface is not a second surface.
pub(crate) const PREVIEW_RADIUS: f32 = METRICS.radius.lg;
pub(crate) const CARD_RADIUS: f32 = METRICS.radius.lg;
pub(crate) const FIELD_RADIUS: f32 = METRICS.radius.full;
pub(crate) const FIELD_BORDER_WIDTH: f32 = METRICS.border.medium;

/// Every colour this panel draws, resolved from one palette.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Colors {
    pub panel: Color,
    // Reaching into the launcher for a border was a feature depending on another feature's taste.
    pub border: Color,
    pub field: Color,
    pub field_border: Color,
    pub field_border_focused: Color,
    pub cursor_switch_thumb_off: Color,
    pub text: Color,
    /// Dims everything outside the crop selection.
    pub crop_scrim: Color,
    /// The glyph on a capture-target card.
    pub target_icon: Color,
}

impl Colors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: palette.background,
            border: palette.border,
            field: palette.surface,
            field_border: palette.border_strong,
            field_border_focused: palette.primary,
            cursor_switch_thumb_off: palette.text_muted,
            text: palette.text,
            crop_scrim: palette.scrim,
            target_icon: palette.info,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_color_names_a_role_rather_than_a_shade() {
        // Asserting hexes here would pin the panel to one palette and defeat theming; what must
        // hold is that each token points at the role that describes its job.
        let palette = Theme::DEFAULT.palette;
        let colors = Colors::resolve(&palette);

        assert_eq!(colors.panel, palette.background);
        assert_eq!(colors.border, palette.border);
        assert_eq!(colors.field, palette.surface);
        assert_eq!(colors.field_border, palette.border_strong);
        assert_eq!(colors.field_border_focused, palette.primary);
        assert_eq!(colors.cursor_switch_thumb_off, palette.text_muted);
        assert_eq!(colors.text, palette.text);
        // A focused field has to be tellable from an idle one.
        assert_ne!(colors.field_border, colors.field_border_focused);
    }

    #[test]
    fn the_panel_geometry_matches_the_screenshot_design() {
        // The panel rounds on the shared panel step, not on one of its own: this tool is a
        // surface like the launcher and the gallery, and the three agreeing is the point.
        assert_eq!(PANEL_RADIUS, METRICS.radius.xl);
        assert_eq!(PREVIEW_RADIUS, METRICS.radius.lg);
        assert_eq!(CARD_RADIUS, METRICS.radius.lg);
        assert_eq!(FIELD_RADIUS, METRICS.radius.full);
        assert_eq!(FIELD_BORDER_WIDTH, METRICS.border.medium);
        assert_eq!(PANEL_RADIUS, 16.0);
        assert_eq!(PREVIEW_RADIUS, 12.0);
        assert_eq!(CARD_RADIUS, 12.0);
    }
}
