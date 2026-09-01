//! The time, a module like the rest.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};

/// A clock face, drawn beside the time.
const GLYPH_CLOCK: &str = "\u{f1442}";
/// The time.
pub(crate) fn clock(formatted: &str) -> ModuleContent {
    ModuleContent::valued(ModuleId::Clock, GLYPH_CLOCK, formatted, ModuleTint::Normal)
}
