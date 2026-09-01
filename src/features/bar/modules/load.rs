//! The machine's own load: the processor and the memory, and the one rule that tints both.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};

/// A processor die.
const GLYPH_PROCESSOR: &str = "\u{f04c5}";
/// A memory module.
const GLYPH_RAM: &str = "\u{f035b}";
/// Where a load stops reading as ordinary and starts being worth a glance.
///
/// The two readings get different thresholds because they mean different things. A CPU at 70% is
/// a machine doing its job; memory at 70% is closer to the point where the next allocation starts
/// hurting, so its thresholds sit higher and tighter.
const PROCESSOR_WARNING: u8 = 60;
const PROCESSOR_DANGER: u8 = 80;
const RAM_WARNING: u8 = 75;
const RAM_DANGER: u8 = 90;
/// Tints a reading against its own two thresholds.
///
/// Shared by the machine's own readings — the two loads and the temperature — so "warning" and
/// "danger" cannot come to mean different distances from a limit depending on which you are
/// looking at.
pub(super) fn load_tint(percentage: u8, warning: u8, danger: u8) -> ModuleTint {
    if percentage > danger {
        ModuleTint::Danger
    } else if percentage > warning {
        ModuleTint::Warning
    } else {
        ModuleTint::Normal
    }
}
/// CPU load as a whole percentage.
pub(crate) fn processor(percentage: u8) -> ModuleContent {
    ModuleContent::valued(
        ModuleId::Processor,
        GLYPH_PROCESSOR,
        format!("{percentage}%"),
        load_tint(percentage, PROCESSOR_WARNING, PROCESSOR_DANGER),
    )
}
/// Memory in use as a whole percentage.
pub(crate) fn ram(percentage: u8) -> ModuleContent {
    ModuleContent::valued(
        ModuleId::Ram,
        GLYPH_RAM,
        format!("{percentage}%"),
        load_tint(percentage, RAM_WARNING, RAM_DANGER),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_load_reads_as_ordinary_right_up_to_its_threshold() {
        // Boundaries are exclusive: the threshold itself is still the calmer state, so a reading
        // that sits exactly on 60 does not flicker between two colours as it wavers.
        assert_eq!(processor(0).tint, ModuleTint::Normal);
        assert_eq!(processor(60).tint, ModuleTint::Normal);
        assert_eq!(processor(61).tint, ModuleTint::Warning);
        assert_eq!(processor(80).tint, ModuleTint::Warning);
        assert_eq!(processor(81).tint, ModuleTint::Danger);
        assert_eq!(processor(100).tint, ModuleTint::Danger);
    }

    #[test]
    fn memory_tolerates_less_headroom_than_the_processor() {
        // A busy CPU is a machine working; memory this full is a machine about to struggle.
        assert_eq!(ram(70).tint, ModuleTint::Normal);
        assert_eq!(processor(70).tint, ModuleTint::Warning);
        assert_eq!(ram(76).tint, ModuleTint::Warning);
        assert_eq!(ram(91).tint, ModuleTint::Danger);
    }

    #[test]
    fn a_load_module_shows_its_reading_as_a_percentage() {
        assert_eq!(processor(7).value(), Some("7%"));
        assert_eq!(ram(100).value(), Some("100%"));
        // Distinct identities, so a press or a hover can never be attributed to the wrong one.
        assert_ne!(processor(7).id, ram(7).id);
    }
}
