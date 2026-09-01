//! The day, formatted by whoever owns the clock.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};

/// A calendar page.
const GLYPH_DATE: &str = "\u{f0a33}";
/// The calendar date, already formatted by the caller's clock.
///
/// Takes the rendered string rather than a timestamp: this module owns how a date *looks* in the
/// bar, and [`crate::platform::local_time`] owns what the date *is*. Neither needs the other's
/// job, and keeping the split means no timezone logic reaches presentation code.
pub(crate) fn date(formatted: &str) -> ModuleContent {
    ModuleContent::valued(ModuleId::Date, GLYPH_DATE, formatted, ModuleTint::Normal)
}
