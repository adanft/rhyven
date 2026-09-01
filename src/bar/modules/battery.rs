//! The battery: a ramp while discharging, and a stated charge state otherwise.
use super::super::model::{ModuleContent, ModuleId, ModuleTint};
use super::ramp_glyph;
use crate::platform::battery::{Battery, ChargeState};

/// A battery filling up in nine steps, from empty to full.
///
/// The level is stated exactly by the percentage beside it; the icon only has to convey roughly
/// how much is left, and nine steps is what the icon font ships.
const GLYPH_BATTERY_LEVELS: [&str; 9] = [
    "\u{f007a}",
    "\u{f007b}",
    "\u{f007c}",
    "\u{f007d}",
    "\u{f007e}",
    "\u{f007f}",
    "\u{f0080}",
    "\u{f0081}",
    "\u{f0082}",
];
/// A bolt: charging replaces the level entirely, because what matters while plugged in is that
/// it is going up.
const GLYPH_BATTERY_CHARGING: &str = "\u{f1616}";
/// The full battery's own mark, distinct from the last step of the ramp.
const GLYPH_BATTERY_FULL: &str = "\u{f10cc}";
/// The two marks a draining battery earns on its way down: worth a glance, then urgent.
const GLYPH_BATTERY_WARNING: &str = "\u{f0083}";
const GLYPH_BATTERY_CRITICAL: &str = "\u{f10cd}";
/// A battery with a question mark, for a charge nothing can read.
const GLYPH_BATTERY_UNKNOWN: &str = "\u{f0091}";
/// A plug: connected but deliberately held at its current charge, which a charge-limit threshold
/// does on purpose. Distinct from the bolt, since "rising" and "held" are different answers to
/// the only question a plugged-in battery raises.
const GLYPH_BATTERY_HELD: &str = "\u{f1e6}";

/// Where a remaining charge stops being comfortable and then becomes urgent.
const BATTERY_LOW: u8 = 30;
const BATTERY_CRITICAL: u8 = 15;
/// Remaining charge, and what the battery is doing about it.
///
/// Charging outranks a low reading. A battery at 5% that is plugged in and rising is not a
/// problem the user needs to act on, and colouring it red would be crying wolf. A charge nobody
/// can read states a bare `%`: printing a number would invent one.
pub(crate) fn battery(battery: Battery) -> ModuleContent {
    if battery.state == ChargeState::Unknown {
        return ModuleContent::valued(
            ModuleId::Battery,
            GLYPH_BATTERY_UNKNOWN,
            "%",
            ModuleTint::Muted,
        );
    }
    let (glyph, tint) = match battery.state {
        ChargeState::Charging => (GLYPH_BATTERY_CHARGING, ModuleTint::Engaged),
        ChargeState::Full => (GLYPH_BATTERY_FULL, ModuleTint::Engaged),
        ChargeState::NotCharging => (GLYPH_BATTERY_HELD, ModuleTint::Normal),
        ChargeState::Discharging | ChargeState::Unknown => discharging_presentation(&battery),
    };
    ModuleContent::valued(
        ModuleId::Battery,
        glyph,
        format!("{}%", battery.percentage),
        tint,
    )
}

/// What a draining battery wears: its own alarm marks in the low bands, the ramp above them.
/// Both low bands read as danger — a battery that will strand you soon and one that will strand
/// you now are the same instruction.
fn discharging_presentation(battery: &Battery) -> (&'static str, ModuleTint) {
    if battery.percentage <= BATTERY_CRITICAL {
        (GLYPH_BATTERY_CRITICAL, ModuleTint::Danger)
    } else if battery.percentage <= BATTERY_LOW {
        (GLYPH_BATTERY_WARNING, ModuleTint::Danger)
    } else {
        (
            ramp_glyph(&GLYPH_BATTERY_LEVELS, battery.percentage),
            ModuleTint::Normal,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charging_outranks_a_low_reading() {
        let dying = Battery {
            percentage: 5,
            state: ChargeState::Discharging,
        };
        let recovering = Battery {
            percentage: 5,
            state: ChargeState::Charging,
        };

        // Five percent and falling is a problem; five percent and rising is not, and colouring
        // the second red would be crying wolf.
        assert_eq!(battery(dying).tint, ModuleTint::Danger);
        assert_eq!(battery(recovering).tint, ModuleTint::Engaged);
        // Charging replaces the level glyph entirely: what matters is that it is going up.
        assert_eq!(battery(recovering).glyph, GLYPH_BATTERY_CHARGING);
    }

    #[test]
    fn a_discharging_battery_grows_more_alarming_as_it_empties() {
        let at = |percentage| {
            battery(Battery {
                percentage,
                state: ChargeState::Discharging,
            })
            .tint
        };

        assert_eq!(at(100), ModuleTint::Normal);
        assert_eq!(at(31), ModuleTint::Normal);
        // Both low bands read as danger — soon-stranded and now-stranded are one instruction —
        // but each band wears its own mark.
        assert_eq!(at(30), ModuleTint::Danger);
        assert_eq!(at(16), ModuleTint::Danger);
        assert_eq!(at(15), ModuleTint::Danger);
        assert_eq!(at(0), ModuleTint::Danger);
        let glyph_at = |percentage| {
            battery(Battery {
                percentage,
                state: ChargeState::Discharging,
            })
            .glyph
        };
        assert_eq!(glyph_at(30), GLYPH_BATTERY_WARNING);
        assert_eq!(glyph_at(15), GLYPH_BATTERY_CRITICAL);
    }

    #[test]
    fn held_and_rising_are_told_apart() {
        let at = |state| {
            battery(Battery {
                percentage: 80,
                state,
            })
            .glyph
        };

        // Both are plugged in, and they answer the only question that raises differently.
        assert_ne!(at(ChargeState::Charging), at(ChargeState::NotCharging));
        assert_eq!(at(ChargeState::Charging), GLYPH_BATTERY_CHARGING);
        assert_eq!(at(ChargeState::NotCharging), GLYPH_BATTERY_HELD);
        // Held is not alarming: it is a threshold the user configured on purpose.
        assert_eq!(
            battery(Battery {
                percentage: 80,
                state: ChargeState::NotCharging
            })
            .tint,
            ModuleTint::Normal
        );
    }

    #[test]
    fn an_unknown_charge_states_a_bare_percent_sign() {
        // The firmware has not answered. Printing a number would invent one; the module states
        // the unit alone, under its own question-mark glyph, quietly.
        let unknown = Battery {
            percentage: 10,
            state: ChargeState::Unknown,
        };

        assert_eq!(battery(unknown).glyph, GLYPH_BATTERY_UNKNOWN);
        assert_eq!(battery(unknown).value(), Some("%"));
        assert_eq!(battery(unknown).tint, ModuleTint::Muted);
    }
}
