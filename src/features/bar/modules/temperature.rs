//! How hot the processor is running, said in whole degrees.

use super::super::model::{ModuleContent, ModuleId};
use super::load::load_tint;

/// A thermometer at half, which is where one showing a healthy machine should sit.
const GLYPH_TEMPERATURE: &str = "\u{f2c9}";

/// Where heat stops reading as ordinary and starts being worth a glance.
///
/// Higher and tighter than the processor's load thresholds, because the two mean different
/// things: a CPU at 80% load is a machine doing its job, but a die at 80 degrees is a machine
/// approaching the point where it starts protecting itself. Past 90 the throttling that follows
/// is itself the danger — the machine slows down to survive.
const TEMPERATURE_WARNING: u8 = 75;
const TEMPERATURE_DANGER: u8 = 90;

/// The processor's temperature as whole degrees Celsius.
pub(crate) fn temperature(celsius: u8) -> ModuleContent {
    ModuleContent::valued(
        ModuleId::Temperature,
        GLYPH_TEMPERATURE,
        format!("{celsius}\u{b0}C"),
        load_tint(celsius, TEMPERATURE_WARNING, TEMPERATURE_DANGER),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::bar::model::ModuleTint;

    #[test]
    fn the_reading_is_whole_degrees_celsius() {
        assert_eq!(temperature(48).value(), Some("48°C"));
        assert_eq!(temperature(48).glyph, GLYPH_TEMPERATURE);
    }

    /// Boundaries are exclusive like every load's: the threshold itself is still the calmer
    /// state, so a die hovering exactly on one does not flicker between two colours.
    #[test]
    fn heat_reads_as_ordinary_right_up_to_its_threshold() {
        assert_eq!(temperature(48).tint, ModuleTint::Normal);
        assert_eq!(temperature(75).tint, ModuleTint::Normal);
        assert_eq!(temperature(76).tint, ModuleTint::Warning);
        assert_eq!(temperature(90).tint, ModuleTint::Warning);
        assert_eq!(temperature(91).tint, ModuleTint::Danger);
    }
}
