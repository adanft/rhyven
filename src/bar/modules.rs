//! Per-module presentation policy: what each bar module's glyph is, how its reading is
//! formatted, and at what point that reading stops being ordinary.
//!
//! This is the one place a domain fact becomes something drawable. [`super::layout`] places
//! modules without knowing what any of them mean, and [`super::model`] holds only the value types
//! the two exchange — so a threshold or a glyph choice has exactly one home, here.
//!
//! Every function is pure and takes its reading as an argument. Nothing in this module reads a
//! clock, a socket, or a file.

use super::model::{IndicatorState, ModuleContent, ModuleId, ModuleTint};
use crate::platform::audio::Endpoint;

/// A bell. The notification indicator has kept this glyph since the bar first existed.
const GLYPH_NOTIFICATIONS: &str = "\u{f0f3}";
/// A calendar page.
const GLYPH_DATE: &str = "\u{f073}";
/// A processor die.
const GLYPH_PROCESSOR: &str = "\u{f2db}";
/// A memory module.
const GLYPH_RAM: &str = "\u{f538}";

/// Where a load stops reading as ordinary and starts being worth a glance.
///
/// The two readings get different thresholds because they mean different things. A CPU at 70% is
/// a machine doing its job; memory at 70% is closer to the point where the next allocation starts
/// hurting, so its thresholds sit higher and tighter.
const PROCESSOR_WARNING: u8 = 60;
const PROCESSOR_DANGER: u8 = 80;
const RAM_WARNING: u8 = 75;
const RAM_DANGER: u8 = 90;

/// Tints a percentage against its own two thresholds.
///
/// Shared by both load modules so "warning" and "danger" cannot come to mean different distances
/// from a limit depending on which reading you are looking at.
fn load_tint(percentage: u8, warning: u8, danger: u8) -> ModuleTint {
    if percentage > danger {
        ModuleTint::Danger
    } else if percentage > warning {
        ModuleTint::Warning
    } else {
        ModuleTint::Normal
    }
}

/// A speaker at each of the three levels, and the crossed-out speaker that means silence.
const GLYPH_VOLUME_LOW: &str = "\u{f026}";
const GLYPH_VOLUME_MEDIUM: &str = "\u{f027}";
const GLYPH_VOLUME_HIGH: &str = "\u{f028}";
const GLYPH_VOLUME_MUTED: &str = "\u{f6a9}";
/// A microphone, and the crossed-out microphone that means silence.
const GLYPH_MICROPHONE: &str = "\u{f130}";
const GLYPH_MICROPHONE_MUTED: &str = "\u{f131}";

/// Where the speaker glyph gains another wave. Thirds, so each of the three glyphs covers an
/// equal share of the range and none of them is the one you almost always see.
const VOLUME_MEDIUM: u8 = 34;
const VOLUME_HIGH: u8 = 67;

/// Output volume.
///
/// Muted and unavailable collapse into one presentation deliberately: both mean "no sound is
/// coming out of here", and the crossed-out glyph says that better than a `0%` a user would read
/// as a working device turned down.
pub(crate) fn sound(endpoint: Endpoint) -> ModuleContent {
    if !endpoint.available || endpoint.muted {
        return ModuleContent::glyph(ModuleId::Sound, GLYPH_VOLUME_MUTED, ModuleTint::Muted);
    }
    let glyph = if endpoint.volume < VOLUME_MEDIUM {
        GLYPH_VOLUME_LOW
    } else if endpoint.volume < VOLUME_HIGH {
        GLYPH_VOLUME_MEDIUM
    } else {
        GLYPH_VOLUME_HIGH
    };
    ModuleContent::valued(
        ModuleId::Sound,
        glyph,
        format!("{}%", endpoint.volume),
        ModuleTint::Normal,
    )
}

/// Input volume.
///
/// The microphone shows no level when it is live: what matters about an input is whether it is
/// listening, and a percentage beside it invites reading a sensitivity nobody set deliberately.
/// Muted is the state worth seeing, and it gets its own glyph.
pub(crate) fn microphone(endpoint: Endpoint) -> ModuleContent {
    if !endpoint.available || endpoint.muted {
        return ModuleContent::glyph(
            ModuleId::Microphone,
            GLYPH_MICROPHONE_MUTED,
            ModuleTint::Muted,
        );
    }
    ModuleContent::glyph(ModuleId::Microphone, GLYPH_MICROPHONE, ModuleTint::Normal)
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

/// The calendar date, already formatted by the caller's clock.
///
/// Takes the rendered string rather than a timestamp: this module owns how a date *looks* in the
/// bar, and [`crate::platform::local_time`] owns what the date *is*. Neither needs the other's
/// job, and keeping the split means no timezone logic reaches presentation code.
pub(crate) fn date(formatted: &str) -> ModuleContent {
    ModuleContent::valued(ModuleId::Date, GLYPH_DATE, formatted, ModuleTint::Normal)
}

/// The notification indicator.
///
/// Do-not-disturb reads as danger rather than muted: it is a state the user chose and needs to
/// see, not an absence. Only unread carries the badge — do-not-disturb is already distinct by
/// color, and idle has nothing to announce.
pub(crate) fn notifications(state: IndicatorState) -> ModuleContent {
    let tint = match state {
        IndicatorState::Idle => ModuleTint::Muted,
        IndicatorState::Unread => ModuleTint::Accent,
        IndicatorState::DoNotDisturb => ModuleTint::Danger,
    };
    ModuleContent::glyph(ModuleId::Notifications, GLYPH_NOTIFICATIONS, tint)
        .with_badge(state == IndicatorState::Unread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unread_notifications_carry_a_badge() {
        assert!(!notifications(IndicatorState::Idle).badge);
        assert!(notifications(IndicatorState::Unread).badge);
        // Do-not-disturb is loud enough by color; a badge on top would say nothing new.
        assert!(!notifications(IndicatorState::DoNotDisturb).badge);
    }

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
        assert_eq!(sound(live(0)).glyph, GLYPH_VOLUME_LOW);
        assert_eq!(sound(live(33)).glyph, GLYPH_VOLUME_LOW);
        assert_eq!(sound(live(34)).glyph, GLYPH_VOLUME_MEDIUM);
        assert_eq!(sound(live(66)).glyph, GLYPH_VOLUME_MEDIUM);
        assert_eq!(sound(live(67)).glyph, GLYPH_VOLUME_HIGH);
        assert_eq!(sound(live(100)).glyph, GLYPH_VOLUME_HIGH);
    }

    #[test]
    fn silence_and_absence_read_the_same_because_they_mean_the_same() {
        let muted = Endpoint {
            volume: 80,
            muted: true,
            available: true,
        };

        // Both say "no sound comes out of here", which the crossed-out glyph states better than
        // a percentage would.
        assert_eq!(sound(muted).glyph, GLYPH_VOLUME_MUTED);
        assert_eq!(sound(Endpoint::default()).glyph, GLYPH_VOLUME_MUTED);
        assert_eq!(sound(muted).tint, ModuleTint::Muted);
        // A muted device shows no reading, so nobody reads a level that is not being heard.
        assert!(sound(muted).value.is_none());
        assert_eq!(sound(live(80)).value.as_deref(), Some("80%"));
    }

    #[test]
    fn the_microphone_reports_whether_it_listens_never_how_loudly() {
        // An input's level is a sensitivity nobody set deliberately; what matters is live or not.
        assert!(microphone(live(90)).value.is_none());
        assert_eq!(microphone(live(90)).glyph, GLYPH_MICROPHONE);
        assert_eq!(microphone(live(10)).glyph, GLYPH_MICROPHONE);

        let muted = Endpoint {
            volume: 90,
            muted: true,
            available: true,
        };
        assert_eq!(microphone(muted).glyph, GLYPH_MICROPHONE_MUTED);
        assert_eq!(
            microphone(Endpoint::default()).glyph,
            GLYPH_MICROPHONE_MUTED
        );
    }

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
        assert_eq!(processor(7).value.as_deref(), Some("7%"));
        assert_eq!(ram(100).value.as_deref(), Some("100%"));
        // Distinct identities, so a press or a hover can never be attributed to the wrong one.
        assert_ne!(processor(7).id, ram(7).id);
    }

    #[test]
    fn the_indicator_tints_by_state() {
        assert_eq!(notifications(IndicatorState::Idle).tint, ModuleTint::Muted);
        assert_eq!(
            notifications(IndicatorState::Unread).tint,
            ModuleTint::Accent
        );
        assert_eq!(
            notifications(IndicatorState::DoNotDisturb).tint,
            ModuleTint::Danger
        );
    }
}
