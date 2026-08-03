use crate::shared::ui::Color;

pub(crate) const PANEL: Color = Color::srgb8(0x18, 0x18, 0x25);
pub(crate) const PANEL_RADIUS: f32 = 24.0;
pub(crate) const PREVIEW_RADIUS: f32 = 18.0;
pub(crate) const CARD_RADIUS: f32 = 12.0;
pub(crate) const BORDER: Color = crate::features::launcher::PANEL_BORDER;
pub(crate) const FIELD: Color = Color::srgb8(0x31, 0x32, 0x44);
pub(crate) const FIELD_BORDER: Color = Color::srgb8(0x58, 0x5b, 0x70);
pub(crate) const FIELD_BORDER_FOCUSED: Color = Color::srgb8(0xcb, 0xa6, 0xf7);
pub(crate) const CURSOR_SWITCH_THUMB_OFF: Color = Color::srgb8(0xba, 0xc2, 0xde);
pub(crate) const FIELD_RADIUS: f32 = 999.0;
pub(crate) const FIELD_BORDER_WIDTH: f32 = 2.0;
pub(crate) const TEXT: Color = Color::srgb8(0xcd, 0xd6, 0xf4);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_tokens_match_the_screenshot_design() {
        assert_eq!(PANEL, Color::srgb8(0x18, 0x18, 0x25));
        assert_eq!(BORDER, crate::features::launcher::PANEL_BORDER);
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
