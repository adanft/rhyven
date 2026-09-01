//! The display's brightness, on the shared nine-step ramp.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};
use super::ramp_glyph;
use crate::platform::backlight::Brightness;

/// The screen's brightness in nine steps, from nearly dark to full sun.
const GLYPH_BACKLIGHT_LEVELS: [&str; 9] = [
    "\u{e3d5}", "\u{e3d3}", "\u{e3d1}", "\u{e3cf}", "\u{e3ce}", "\u{e3cd}", "\u{e3cb}", "\u{e3c8}",
    "\u{e3e3}",
];
/// Display brightness as a whole percentage, its glyph following the level.
pub(crate) fn backlight(brightness: Brightness) -> ModuleContent {
    ModuleContent::valued(
        ModuleId::Backlight,
        ramp_glyph(&GLYPH_BACKLIGHT_LEVELS, brightness.percentage),
        format!("{}%", brightness.percentage),
        ModuleTint::Normal,
    )
}
