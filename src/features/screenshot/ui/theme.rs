//! The screenshot panel's geometry, named against the shared theme.

use crate::shared::ui::Color;
use crate::theme::{Metrics, Palette, Theme};

const PALETTE: Palette = Theme::DEFAULT.palette;
const METRICS: Metrics = Theme::DEFAULT.metrics;

pub(crate) const PANEL: Color = PALETTE.background;
pub(crate) const PANEL_RADIUS: f32 = METRICS.radius.xxl;
pub(crate) const PREVIEW_RADIUS: f32 = METRICS.radius.xl;
pub(crate) const CARD_RADIUS: f32 = METRICS.radius.lg;
// Reaching into the launcher for a border was a feature depending on another feature's taste.
pub(crate) const BORDER: Color = PALETTE.border;
pub(crate) const FIELD: Color = PALETTE.surface;
pub(crate) const FIELD_BORDER: Color = PALETTE.border_strong;
pub(crate) const FIELD_BORDER_FOCUSED: Color = PALETTE.primary;
pub(crate) const CURSOR_SWITCH_THUMB_OFF: Color = PALETTE.text_muted;
pub(crate) const FIELD_RADIUS: f32 = METRICS.radius.full;
pub(crate) const FIELD_BORDER_WIDTH: f32 = METRICS.border.medium;
pub(crate) const TEXT: Color = PALETTE.text;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_color_names_a_role_rather_than_a_shade() {
        // Asserting hexes here would pin the panel to one palette and defeat theming; what must
        // hold is that each token points at the role that describes its job.
        assert_eq!(PANEL, PALETTE.background);
        assert_eq!(BORDER, PALETTE.border);
        assert_eq!(FIELD, PALETTE.surface);
        assert_eq!(FIELD_BORDER, PALETTE.border_strong);
        assert_eq!(FIELD_BORDER_FOCUSED, PALETTE.primary);
        assert_eq!(CURSOR_SWITCH_THUMB_OFF, PALETTE.text_muted);
        assert_eq!(TEXT, PALETTE.text);
        // A focused field has to be tellable from an idle one.
        assert_ne!(FIELD_BORDER, FIELD_BORDER_FOCUSED);
    }

    #[test]
    fn the_panel_geometry_matches_the_screenshot_design() {
        assert_eq!(PANEL_RADIUS, METRICS.radius.xxl);
        assert_eq!(PREVIEW_RADIUS, METRICS.radius.xl);
        assert_eq!(CARD_RADIUS, METRICS.radius.lg);
        assert_eq!(FIELD_RADIUS, METRICS.radius.full);
        assert_eq!(FIELD_BORDER_WIDTH, METRICS.border.medium);
        assert_eq!(PANEL_RADIUS, 24.0);
        assert_eq!(PREVIEW_RADIUS, 18.0);
        assert_eq!(CARD_RADIUS, 12.0);
    }
}
