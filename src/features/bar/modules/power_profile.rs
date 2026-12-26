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

    #[test]
    fn each_power_profile_wears_its_own_glyph_and_tint() {
        assert_eq!(
            (
                power_profile(PowerProfile::PowerSaver).glyph,
                power_profile(PowerProfile::PowerSaver).tint
            ),
            (POWER_SAVER, ModuleTint::Calm)
        );
        assert_eq!(
            (
                power_profile(PowerProfile::Balanced).glyph,
                power_profile(PowerProfile::Balanced).tint
            ),
            (BALANCED, ModuleTint::Accent)
        );
        assert_eq!(
            (
                power_profile(PowerProfile::Performance).glyph,
                power_profile(PowerProfile::Performance).tint
            ),
            (PERFORMANCE, ModuleTint::Danger)
        );
    }
}
