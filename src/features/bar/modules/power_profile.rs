//! The stance the whole machine is running under.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};
use crate::platform::system_services::PowerProfile;
use crate::shared::ui::glyph::{BALANCED, PERFORMANCE, POWER_SAVER};

/// The power profile the system is running under.
///
/// Every profile is tinted, the way the reference tints them: this module is a stance the whole
/// machine has taken, and each stance gets its own hue — performance runs hot, balanced is the
/// steady accent, and saving is the deliberately gentle one.
pub(crate) fn power_profile(profile: PowerProfile) -> ModuleContent {
    let (glyph, tint) = match profile {
        PowerProfile::PowerSaver => (POWER_SAVER, ModuleTint::Calm),
        PowerProfile::Balanced => (BALANCED, ModuleTint::Accent),
        PowerProfile::Performance => (PERFORMANCE, ModuleTint::Danger),
    };
    ModuleContent::glyph(ModuleId::PowerProfile, glyph, tint)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bar sits a hand's width above the control center and they draw the same level.
    #[test]
    fn the_bar_and_the_control_center_wear_the_same_stance() {
        use crate::features::controlcenter::model::power_profile_glyph;
        // Two features name these marks, because tying an overlay's drawing to the resident
        // service's would be worse than keeping them in step here — which is exactly the
        // arrangement the speaker below already has.
        for profile in PowerProfile::ALL {
            assert_eq!(
                power_profile(profile).glyph,
                power_profile_glyph(profile),
                "the two disagree about {profile:?}"
            );
        }
    }
}
