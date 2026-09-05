//! The two endpoints: what the machine sounds like, and what it hears.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};
use crate::platform::audio::Endpoint;
use crate::shared::ui::glyph::{MICROPHONE, MICROPHONE_MUTED};
use crate::shared::ui::volume;

/// Output volume.
///
/// Muted keeps its level, dimmed: mute is a lid, not a loss, and showing the level under it is
/// what tells you what unmuting will sound like. Only an endpoint that does not exist shows a
/// bare glyph — there is no level to state.
pub(crate) fn sound(endpoint: Endpoint) -> ModuleContent {
    if !endpoint.available {
        return ModuleContent::glyph(ModuleId::Sound, volume::MUTED, ModuleTint::Muted);
    }
    if endpoint.muted {
        return ModuleContent::valued(
            ModuleId::Sound,
            volume::MUTED,
            format!("{}%", endpoint.volume),
            ModuleTint::Muted,
        );
    }
    // The shell's one ramp, shared with the control center rather than restated here — the two
    // stated it separately and had already drifted a third of the range apart.
    let glyph = volume::ramp(endpoint.volume);
    ModuleContent::valued(
        ModuleId::Sound,
        glyph,
        format!("{}%", endpoint.volume),
        ModuleTint::Normal,
    )
}
/// Input volume, stated exactly as the output is — muted dims, unavailable hides the level.
pub(crate) fn microphone(endpoint: Endpoint) -> ModuleContent {
    if !endpoint.available {
        return ModuleContent::glyph(ModuleId::Microphone, MICROPHONE_MUTED, ModuleTint::Muted);
    }
    if endpoint.muted {
        return ModuleContent::valued(
            ModuleId::Microphone,
            MICROPHONE_MUTED,
            format!("{}%", endpoint.volume),
            ModuleTint::Muted,
        );
    }
    ModuleContent::valued(
        ModuleId::Microphone,
        MICROPHONE,
        format!("{}%", endpoint.volume),
        ModuleTint::Normal,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A working endpoint at the given volume.
    fn live(volume: u8) -> Endpoint {
        Endpoint {
            volume,
            muted: false,
            available: true,
        }
    }

    #[test]
    fn the_speaker_gains_a_wave_at_each_third() {
        assert_eq!(sound(live(0)).glyph, volume::OFF);
        assert_eq!(sound(live(33)).glyph, volume::OFF);
        assert_eq!(sound(live(34)).glyph, volume::LOW);
        assert_eq!(sound(live(66)).glyph, volume::LOW);
        assert_eq!(sound(live(67)).glyph, volume::UP);
        assert_eq!(sound(live(100)).glyph, volume::UP);
    }

    #[test]
    fn the_bar_and_the_control_center_wear_the_same_speaker() {
        use crate::features::controlcenter::model::volume_glyph;
        // From one upward: at nothing the two part on purpose, the panel calling it silence and
        // the bar keeping the ramp because it writes the number beside it.
        for volume in 1..=100u8 {
            assert_eq!(
                sound(live(volume)).glyph,
                volume_glyph(volume, false),
                "the two disagree at {volume}%"
            );
        }
    }

    #[test]
    fn mute_dims_the_level_and_only_absence_hides_it() {
        let muted = Endpoint {
            volume: 80,
            muted: true,
            available: true,
        };

        // Mute is a lid, not a loss: the level stays visible, dimmed, so unmuting is never a
        // surprise. Only an endpoint that does not exist has no level to state.
        assert_eq!(sound(muted).glyph, volume::MUTED);
        assert_eq!(sound(muted).tint, ModuleTint::Muted);
        assert_eq!(sound(muted).value(), Some("80%"));
        assert_eq!(sound(Endpoint::default()).glyph, volume::MUTED);
        assert!(sound(Endpoint::default()).value().is_none());
        assert_eq!(sound(live(80)).value(), Some("80%"));
    }

    #[test]
    fn the_microphone_states_its_level_like_the_output_does() {
        assert_eq!(microphone(live(90)).value(), Some("90%"));
        assert_eq!(microphone(live(90)).glyph, MICROPHONE);
        assert_eq!(microphone(live(10)).glyph, MICROPHONE);

        let muted = Endpoint {
            volume: 90,
            muted: true,
            available: true,
        };
        assert_eq!(microphone(muted).glyph, MICROPHONE_MUTED);
        assert_eq!(microphone(Endpoint::default()).glyph, MICROPHONE_MUTED);
    }
}
