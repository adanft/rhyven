//! Per-module presentation policy: what each bar module's glyph is, how its reading is
//! formatted, and at what point that reading stops being ordinary.
//!
//! This is the one place a domain fact becomes something drawable. [`super::layout`] places
//! modules without knowing what any of them mean, and [`super::model`] holds only the value types
//! the two exchange — so a threshold or a glyph choice has exactly one home, here.
//!
//! Every function is pure and takes its reading as an argument. Nothing in this module reads a
//! clock, a socket, or a file.

use super::model::{IndicatorState, ModuleContent, ModuleId, ModuleReading, ModuleTint};
use crate::platform::audio::Endpoint;
use crate::platform::backlight::Brightness;
use crate::platform::battery::{Battery, ChargeState};
use crate::platform::network::{Throughput, format_rate};
use crate::platform::system_services::{BluetoothState, PowerProfile, WirelessConnection};
use crate::platform::tray::{ItemStatus, TrayItem};
use crate::shared::ui::volume;

/// A bell.
const GLYPH_NOTIFICATIONS: &str = "\u{f009a}";
/// The bell with a line through it: do-not-disturb wears its own mark, not just a tint.
const GLYPH_NOTIFICATIONS_DND: &str = "\u{f009b}";
/// A calendar page.
const GLYPH_DATE: &str = "\u{f0a33}";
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
/// A microphone, and the crossed-out microphone that means silence.
const GLYPH_MICROPHONE: &str = "\u{ed03}";
const GLYPH_MICROPHONE_MUTED: &str = "\u{f131}";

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
    // The shell's one ramp, shared with the control centre rather than restated here — the two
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
        return ModuleContent::glyph(
            ModuleId::Microphone,
            GLYPH_MICROPHONE_MUTED,
            ModuleTint::Muted,
        );
    }
    if endpoint.muted {
        return ModuleContent::valued(
            ModuleId::Microphone,
            GLYPH_MICROPHONE_MUTED,
            format!("{}%", endpoint.volume),
            ModuleTint::Muted,
        );
    }
    ModuleContent::valued(
        ModuleId::Microphone,
        GLYPH_MICROPHONE,
        format!("{}%", endpoint.volume),
        ModuleTint::Normal,
    )
}

/// Two arrows side by side, up then down: one mark per direction, in the order the readings that
/// follow are stated. A single two-headed arrow says the same thing in half the width, but it is
/// not the mark the rest of the desktop spells throughput with, and an icon that means the same
/// thing has to look the same everywhere or it stops being recognised.
const GLYPH_THROUGHPUT: &str = "\u{f176}\u{f175}";

/// Network throughput, transmitted then received.
///
/// Both directions in one module rather than two, because they are one fact: a link is either
/// busy or it is not, and splitting them would double a module's width to say the same thing.
/// Transmit comes first, matching how every other tool on the machine states a pair — and each
/// direction wears its own color, which is what tells the two apart without labelling them.
pub(crate) fn network_throughput(throughput: Throughput) -> ModuleContent {
    let mut content = ModuleContent::glyph(
        ModuleId::NetworkThroughput,
        GLYPH_THROUGHPUT,
        ModuleTint::Normal,
    );
    content.readings = vec![
        ModuleReading::new(format_rate(throughput.transmitted), ModuleTint::Danger),
        // Two readings running on, so what separates them is a space — the thing that separates
        // any two words. Written as one rather than measured as a number, because the font
        // already knows how wide its own space is, and the gap the mark keeps from the first
        // reading is a different distance for a different reason.
        ModuleReading::new(
            format!(" {}", format_rate(throughput.received)),
            ModuleTint::Accent,
        ),
    ];
    content
}

/// A leaf for power-saving, a scale for balanced, a speedometer for performance.
const GLYPH_POWER_SAVER: &str = "\u{f1906}";
const GLYPH_BALANCED: &str = "\u{f0680}";
const GLYPH_PERFORMANCE: &str = "\u{f1807}";

/// The wireless radio carrying traffic, idle but on, and switched off.
const GLYPH_WIFI_CONNECTED: &str = "\u{f0928}";
const GLYPH_WIFI_ENABLED: &str = "\u{f092f}";
const GLYPH_WIFI_OFF: &str = "\u{f092d}";

/// Bluetooth on, switched off, and carrying at least one connection.
const GLYPH_BLUETOOTH: &str = "\u{f00af}";
const GLYPH_BLUETOOTH_OFF: &str = "\u{f00b2}";
const GLYPH_BLUETOOTH_CONNECTED: &str = "\u{f00b1}";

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

/// The power profile the system is running under.
///
/// Every profile is tinted, the way the reference tints them: this module is a stance the whole
/// machine has taken, and each stance gets its own hue — performance runs hot, balanced is the
/// steady accent, and saving is the deliberately gentle one.
pub(crate) fn power_profile(profile: PowerProfile) -> ModuleContent {
    let (glyph, tint) = match profile {
        PowerProfile::PowerSaver => (GLYPH_POWER_SAVER, ModuleTint::Calm),
        PowerProfile::Balanced => (GLYPH_BALANCED, ModuleTint::Accent),
        PowerProfile::Performance => (GLYPH_PERFORMANCE, ModuleTint::Danger),
    };
    ModuleContent::glyph(ModuleId::PowerProfile, glyph, tint)
}

/// The wireless radio's own state, whether or not it carries the default route.
///
/// A wired link gets no module at all: a cable is not a stance anyone reads or toggles from a
/// bar. The radio is — so the module exists exactly when the machine has one, shows the signal
/// the radio is carrying while it is connected, and stays visible dimmed when someone switched
/// it off.
pub(crate) fn wifi(
    wireless: Option<&WirelessConnection>,
    wireless_enabled: Option<bool>,
) -> Option<ModuleContent> {
    let enabled = wireless_enabled?;
    if let Some(connection) = wireless {
        return Some(ModuleContent::valued(
            ModuleId::Wifi,
            GLYPH_WIFI_CONNECTED,
            format!("{}%", connection.strength),
            ModuleTint::Engaged,
        ));
    }
    Some(if enabled {
        ModuleContent::glyph(ModuleId::Wifi, GLYPH_WIFI_ENABLED, ModuleTint::Normal)
    } else {
        ModuleContent::glyph(ModuleId::Wifi, GLYPH_WIFI_OFF, ModuleTint::Muted)
    })
}

/// Whether the Bluetooth radio is on, and how many devices it is carrying.
///
/// Switched off is muted rather than absent: the adapter exists, and a user who turned it off
/// benefits from seeing that it is off rather than from the module disappearing. The count is
/// always stated — a zero beside a powered radio answers "is anything actually connected?"
/// without opening anything — and only a radio with connections wears the accent.
pub(crate) fn bluetooth(state: BluetoothState, connected: u32) -> ModuleContent {
    let (glyph, tint) = match state {
        BluetoothState::Off => (GLYPH_BLUETOOTH_OFF, ModuleTint::Muted),
        BluetoothState::Powered if connected > 0 => {
            (GLYPH_BLUETOOTH_CONNECTED, ModuleTint::Engaged)
        }
        BluetoothState::Powered => (GLYPH_BLUETOOTH, ModuleTint::Normal),
    };
    ModuleContent::valued(ModuleId::Bluetooth, glyph, connected.to_string(), tint)
}

/// A generic tray glyph, for an item whose own icon could not be resolved by name.
const GLYPH_TRAY_ITEM: &str = "\u{f0eb}";

/// One tray item: its icon and nothing else.
///
/// No text — an application is recognised by its icon, and a row of names would crowd out the
/// readings the bar exists to show. An item needing attention is tinted rather than badged: a
/// badge says "unread", which is a notification's word, and an application asking for attention
/// is making a different claim.
pub(crate) fn tray(handle: usize, item: &TrayItem) -> ModuleContent {
    let content = ModuleContent::glyph(
        ModuleId::Tray(handle),
        GLYPH_TRAY_ITEM,
        if item.status == ItemStatus::NeedsAttention {
            ModuleTint::Warning
        } else {
            ModuleTint::Normal
        },
    );
    // An item with an icon — named or published as pixels — draws that instead of the generic
    // glyph. The glyph is what is left when an application offers neither.
    if item.icon_name.is_some() || item.icon_pixels.is_some() {
        content.with_bitmap_slot()
    } else {
        content
    }
}

/// The screen's brightness in nine steps, from nearly dark to full sun.
const GLYPH_BACKLIGHT_LEVELS: [&str; 9] = [
    "\u{e3d5}", "\u{e3d3}", "\u{e3d1}", "\u{e3cf}", "\u{e3ce}", "\u{e3cd}", "\u{e3cb}", "\u{e3c8}",
    "\u{e3e3}",
];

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

/// Which of a nine-step ramp a percentage falls in, 0% landing on the first step.
fn ramp_glyph(levels: &[&'static str; 9], percentage: u8) -> &'static str {
    let index = (usize::from(percentage) * levels.len()).div_ceil(100);
    levels[index.saturating_sub(1).min(levels.len() - 1)]
}

/// Display brightness as a whole percentage, its glyph following the level.
pub(crate) fn backlight(brightness: Brightness) -> ModuleContent {
    ModuleContent::valued(
        ModuleId::Backlight,
        ramp_glyph(&GLYPH_BACKLIGHT_LEVELS, brightness.percentage),
        format!("{}%", brightness.percentage),
        ModuleTint::Normal,
    )
}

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
/// The badge answers "is there anything in the center" — held history, not unread — and it
/// stays under do-not-disturb, because silencing arrivals does not erase what already arrived.
/// Do-not-disturb dims the bell and crosses it out: a state the user chose reads as quiet, not
/// as an alarm.
pub(crate) fn notifications(state: IndicatorState) -> ModuleContent {
    let (glyph, tint, badge) = match state {
        IndicatorState::Empty => (GLYPH_NOTIFICATIONS, ModuleTint::Muted, false),
        IndicatorState::Holding => (GLYPH_NOTIFICATIONS, ModuleTint::Normal, true),
        IndicatorState::Silenced { holding } => {
            (GLYPH_NOTIFICATIONS_DND, ModuleTint::Muted, holding)
        }
    };
    ModuleContent::glyph(ModuleId::Notifications, glyph, tint).with_badge(badge)
}

/// The fixed right edge of the status row, in physical reading order.
///
/// The notification indicator stays last so the layout's rightmost-module retention guarantee
/// protects it rather than the date when the output is narrow.
pub(crate) fn right_edge(
    formatted_date: &str,
    indicator: Option<IndicatorState>,
) -> Vec<ModuleContent> {
    let mut modules = vec![date(formatted_date)];
    modules.extend(indicator.map(notifications));
    modules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unread_notifications_carry_a_badge() {
        assert!(!notifications(IndicatorState::Empty).badge);
        assert!(notifications(IndicatorState::Holding).badge);
        // Do-not-disturb is loud enough by color; a badge on top would say nothing new.
        assert!(!notifications(IndicatorState::Silenced { holding: false }).badge);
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
        assert_eq!(sound(live(0)).glyph, volume::OFF);
        assert_eq!(sound(live(33)).glyph, volume::OFF);
        assert_eq!(sound(live(34)).glyph, volume::LOW);
        assert_eq!(sound(live(66)).glyph, volume::LOW);
        assert_eq!(sound(live(67)).glyph, volume::UP);
        assert_eq!(sound(live(100)).glyph, volume::UP);
    }

    /// The bar sits a hand's width above the control centre and they draw the same level.
    #[test]
    fn the_bar_and_the_control_centre_wear_the_same_stance() {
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

    #[test]
    fn the_bar_and_the_control_centre_wear_the_same_speaker() {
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
    fn the_ramp_glyph_fills_across_the_whole_range_without_leaving_the_array() {
        // Every percentage must land on a glyph — the ends included, which is where an
        // off-by-one index would either underflow or run past the array.
        for percentage in 0..=100_u8 {
            assert!(GLYPH_BATTERY_LEVELS.contains(&ramp_glyph(&GLYPH_BATTERY_LEVELS, percentage)));
        }
        assert_eq!(
            ramp_glyph(&GLYPH_BATTERY_LEVELS, 0),
            GLYPH_BATTERY_LEVELS[0]
        );
        assert_eq!(
            ramp_glyph(&GLYPH_BATTERY_LEVELS, 100),
            GLYPH_BATTERY_LEVELS[GLYPH_BATTERY_LEVELS.len() - 1]
        );
        // The glyph advances as the charge does, on both ramps.
        assert_ne!(
            ramp_glyph(&GLYPH_BATTERY_LEVELS, 40),
            ramp_glyph(&GLYPH_BATTERY_LEVELS, 90)
        );
        assert_ne!(
            ramp_glyph(&GLYPH_BACKLIGHT_LEVELS, 10),
            ramp_glyph(&GLYPH_BACKLIGHT_LEVELS, 90)
        );
    }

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

    fn tray_item(id: &str, title: &str, status: ItemStatus) -> TrayItem {
        TrayItem {
            service: ":1.1".into(),
            path: "/StatusNotifierItem".into(),
            id: id.into(),
            title: title.into(),
            icon_name: None,
            icon_theme_path: None,
            icon_pixels: None,
            only_menu: false,
            has_menu: false,
            status,
        }
    }

    #[test]
    fn a_tray_item_is_its_icon_and_nothing_else() {
        // Even a machine-generated id stays out of the bar: the icon is the identity.
        let item = tray(
            0,
            &tray_item("discord_status_icon_1", "", ItemStatus::Active),
        );

        assert_eq!(item.value(), None);
    }

    #[test]
    fn an_item_asking_for_attention_is_tinted_rather_than_badged() {
        let calm = tray(0, &tray_item("app", "App", ItemStatus::Active));
        let urgent = tray(0, &tray_item("app", "App", ItemStatus::NeedsAttention));

        // A badge says "unread", which is a notification's word. An application asking for
        // attention is making a different claim.
        assert_eq!(calm.tint, ModuleTint::Normal);
        assert_eq!(urgent.tint, ModuleTint::Warning);
        assert!(!urgent.badge);
    }

    #[test]
    fn each_tray_handle_is_its_own_module() {
        let first = tray(0, &tray_item("a", "A", ItemStatus::Active));
        let second = tray(1, &tray_item("b", "B", ItemStatus::Active));

        assert_ne!(first.id, second.id);
    }

    #[test]
    fn the_wifi_module_reports_the_radio_not_the_route() {
        // No wireless hardware, no module — not even a dimmed one.
        assert!(wifi(None, None).is_none());
        // A radio that is on but carrying nothing still shows; one switched off shows dimmed.
        let idle = wifi(None, Some(true)).expect("an idle radio still shows");
        assert_eq!(idle.tint, ModuleTint::Normal);
        assert!(idle.value().is_none());
        let off = wifi(None, Some(false)).expect("a radio switched off still shows");
        assert_eq!(off.tint, ModuleTint::Muted);
        // A connected radio states the signal and wears the accent — even beside a cable, whose
        // default route says nothing about whether the radio is carrying a network.
        let connected = wifi(
            Some(&WirelessConnection {
                ssid: None,
                strength: 76,
            }),
            Some(true),
        )
        .expect("a connected radio shows");
        assert_eq!(connected.value(), Some("76%"));
        assert_eq!(connected.tint, ModuleTint::Engaged);
    }

    #[test]
    fn bluetooth_always_states_its_count_and_only_connections_wear_the_accent() {
        let off = bluetooth(BluetoothState::Off, 0);
        let idle = bluetooth(BluetoothState::Powered, 0);
        let busy = bluetooth(BluetoothState::Powered, 2);

        // Even a zero is an answer: "is anything actually connected?" without opening anything.
        assert_eq!(off.value(), Some("0"));
        assert_eq!(idle.value(), Some("0"));
        assert_eq!(busy.value(), Some("2"));
        assert_eq!(off.tint, ModuleTint::Muted);
        assert_eq!(idle.tint, ModuleTint::Normal);
        assert_eq!(busy.tint, ModuleTint::Engaged);
        assert_ne!(idle.glyph, busy.glyph);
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
        assert_eq!(processor(7).value(), Some("7%"));
        assert_eq!(ram(100).value(), Some("100%"));
        // Distinct identities, so a press or a hover can never be attributed to the wrong one.
        assert_ne!(processor(7).id, ram(7).id);
    }

    #[test]
    fn the_bell_answers_what_the_center_holds() {
        // Empty rests dim; holding wears ordinary ink and the badge.
        assert_eq!(notifications(IndicatorState::Empty).tint, ModuleTint::Muted);
        assert!(!notifications(IndicatorState::Empty).badge);
        assert_eq!(
            notifications(IndicatorState::Holding).tint,
            ModuleTint::Normal
        );
        assert!(notifications(IndicatorState::Holding).badge);
        // Silencing dims the bell and swaps its mark, but held history keeps its badge:
        // silencing arrivals does not erase what already arrived.
        let silenced_holding = notifications(IndicatorState::Silenced { holding: true });
        assert_eq!(silenced_holding.tint, ModuleTint::Muted);
        assert_eq!(silenced_holding.glyph, GLYPH_NOTIFICATIONS_DND);
        assert!(silenced_holding.badge);
        assert!(!notifications(IndicatorState::Silenced { holding: false }).badge);
    }
}
