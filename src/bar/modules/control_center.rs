//! The door into the control centre.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};

/// The mark the shell is known by, which is what a button that opens the shell's own panel
/// should carry — every other mark on the row names the reading beside it, and this one names
/// where it goes.
const GLYPH_CONTROL_CENTER: &str = "󰜬";

/// The button that opens the control centre, floating beside the clock.
///
/// Accent-tinted because it is the one module that exists to be pressed rather than read: every
/// reading elsewhere wears ink, and the one control wears the color controls wear.
pub(crate) fn control_center() -> ModuleContent {
    ModuleContent::glyph(
        ModuleId::ControlCenter,
        GLYPH_CONTROL_CENTER,
        ModuleTint::Accent,
    )
}
