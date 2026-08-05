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
// The one shade with no role of its own: it sits between `border` and `border_strong`. Left
// literal rather than bent onto a role, so migrating it stays a visible decision.
pub(crate) const FIELD_BORDER: Color = Color::srgb8(0x58, 0x5b, 0x70);
pub(crate) const FIELD_BORDER_FOCUSED: Color = PALETTE.primary;
pub(crate) const CURSOR_SWITCH_THUMB_OFF: Color = PALETTE.text_muted;
pub(crate) const FIELD_RADIUS: f32 = METRICS.radius.full;
pub(crate) const FIELD_BORDER_WIDTH: f32 = METRICS.border.medium;
pub(crate) const TEXT: Color = PALETTE.text;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_tokens_match_the_screenshot_design() {
        assert_eq!(PANEL, Color::srgb8(0x18, 0x18, 0x25));
        assert_eq!(BORDER, PALETTE.border);
        assert_eq!(FIELD, Color::srgb8(0x31, 0x32, 0x44));
        assert_eq!(FIELD_BORDER, Color::srgb8(0x58, 0x5b, 0x70));
        assert_eq!(FIELD_BORDER_FOCUSED, Color::srgb8(0xcb, 0xa6, 0xf7));
        assert_eq!(CURSOR_SWITCH_THUMB_OFF, Color::srgb8(0xba, 0xc2, 0xde));
        assert_eq!(TEXT, Color::srgb8(0xcd, 0xd6, 0xf4));
        assert_eq!(PANEL_RADIUS, 24.0);
        assert_eq!(PREVIEW_RADIUS, 18.0);
        assert_eq!(CARD_RADIUS, 12.0);
        assert_eq!(FIELD_RADIUS, 999.0);
        assert_eq!(FIELD_BORDER_WIDTH, 2.0);
    }
}
