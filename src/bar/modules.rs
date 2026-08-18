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
use crate::platform::backlight::Brightness;
use crate::platform::battery::{Battery, ChargeState};
use crate::platform::network::{Throughput, format_rate};
use crate::platform::system_services::{BluetoothState, Link, PowerProfile};
use crate::platform::tray::{ItemStatus, TrayItem};

/// A bell. The notification indicator has kept this glyph since the bar first existed.
const GLYPH_NOTIFICATIONS: &str = "\u{f0f3}";
/// A calendar page.
const GLYPH_DATE: &str = "\u{f073}";
/// A window frame.
const GLYPH_WINDOW: &str = "\u{f2d0}";
/// How much of a title the bar shows before cutting it.
///
/// A window titles itself with whatever it likes — a full file path, a whole search query — and
/// one that ran the width of the screen would push every reading off the bar. Cut here rather than
/// by measuring: the bar's own budget already ellipsizes, and a title cut mid-word at a fixed
/// character count reads the same on every display.
const MAX_TITLE: usize = 48;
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

/// Two arrows, up and down: bytes moving in both directions at once.
const GLYPH_THROUGHPUT: &str = "\u{f0ec}";

/// Network throughput, transmitted then received.
///
/// Both directions in one module rather than two, because they are one fact: a link is either
/// busy or it is not, and splitting them would double a module's width to say the same thing.
/// Transmit comes first, matching how every other tool on the machine states a pair.
pub(crate) fn network_throughput(throughput: Throughput) -> ModuleContent {
    ModuleContent::valued(
        ModuleId::NetworkThroughput,
        GLYPH_THROUGHPUT,
        format!(
            "{} {}",
            format_rate(throughput.transmitted),
            format_rate(throughput.received)
        ),
        ModuleTint::Normal,
    )
}

/// A leaf for power-saving, a gauge for balanced, a rocket for performance.
const GLYPH_POWER_SAVER: &str = "\u{f06c}";
const GLYPH_BALANCED: &str = "\u{f0e4}";
const GLYPH_PERFORMANCE: &str = "\u{f135}";

/// Wireless bars at four strengths, then an ethernet port, then a globe for anything else.
const GLYPH_WIFI_LEVELS: [&str; 4] = ["\u{f092f}", "\u{f091f}", "\u{f0922}", "\u{f0928}"];
const GLYPH_WIRED: &str = "\u{f0200}";
const GLYPH_LINK_OTHER: &str = "\u{f0ac}";

/// Bluetooth, and Bluetooth switched off.
const GLYPH_BLUETOOTH: &str = "\u{f293}";
const GLYPH_BLUETOOTH_OFF: &str = "\u{f294}";

/// The power profile the system is running under.
///
/// Only power-saving is tinted, and only as a warning: it is the profile that makes the machine
/// deliberately slower, which is worth knowing when something feels sluggish. Balanced and
/// performance are both ordinary states nobody needs alerting to.
pub(crate) fn power_profile(profile: PowerProfile) -> ModuleContent {
    let (glyph, tint) = match profile {
        PowerProfile::PowerSaver => (GLYPH_POWER_SAVER, ModuleTint::Warning),
        PowerProfile::Balanced => (GLYPH_BALANCED, ModuleTint::Normal),
        PowerProfile::Performance => (GLYPH_PERFORMANCE, ModuleTint::Normal),
    };
    ModuleContent::glyph(ModuleId::PowerProfile, glyph, tint)
}

/// Which of the four wireless glyphs a signal strength falls in.
fn wifi_glyph(strength: u8) -> &'static str {
    let index = (usize::from(strength) * GLYPH_WIFI_LEVELS.len()).div_ceil(100);
    GLYPH_WIFI_LEVELS[index.saturating_sub(1).min(GLYPH_WIFI_LEVELS.len() - 1)]
}

/// What is carrying this machine's traffic.
///
/// A wireless link shows its network's name; a wired one shows nothing beside its glyph, because
/// "Wired connection 1" is a label NetworkManager generated and not a fact about the machine.
pub(crate) fn network_link(link: &Link) -> ModuleContent {
    match link {
        Link::Wireless { ssid, strength } => {
            let glyph = wifi_glyph(*strength);
            ssid.as_ref().map_or_else(
                // Associated but with no name yet: the bars still say how good the link is.
                || ModuleContent::glyph(ModuleId::NetworkLink, glyph, ModuleTint::Normal),
                |ssid| {
                    ModuleContent::valued(ModuleId::NetworkLink, glyph, ssid, ModuleTint::Normal)
                },
            )
        }
        Link::Wired => ModuleContent::glyph(ModuleId::NetworkLink, GLYPH_WIRED, ModuleTint::Normal),
        Link::Other => {
            ModuleContent::glyph(ModuleId::NetworkLink, GLYPH_LINK_OTHER, ModuleTint::Normal)
        }
    }
}

/// Whether the Bluetooth radio is on.
///
/// Switched off is muted rather than absent: the adapter exists, and a user who turned it off
/// benefits from seeing that it is off rather than from the module disappearing.
pub(crate) fn bluetooth(state: BluetoothState) -> ModuleContent {
    match state {
        BluetoothState::Powered => {
            ModuleContent::glyph(ModuleId::Bluetooth, GLYPH_BLUETOOTH, ModuleTint::Accent)
        }
        BluetoothState::Off => {
            ModuleContent::glyph(ModuleId::Bluetooth, GLYPH_BLUETOOTH_OFF, ModuleTint::Muted)
        }
    }
}

/// A generic tray glyph, for an item whose own icon could not be resolved by name.
const GLYPH_TRAY_ITEM: &str = "\u{f0eb}";

/// One tray item.
///
/// The label is the item's own title or id, truncated by the module row like any other reading.
/// An item needing attention is tinted rather than badged: a badge says "unread", which is a
/// notification's word, and an application asking for attention is making a different claim.
pub(crate) fn tray(handle: usize, item: &TrayItem) -> ModuleContent {
    let content = ModuleContent::valued(
        ModuleId::Tray(handle),
        GLYPH_TRAY_ITEM,
        tray_label(item),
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

/// How much of an item's name the bar shows.
///
/// Tray names are frequently machine-generated — `discord_status_icon_1` — and a bar has no room
/// for one. The first word is what a human recognises, so anything past a separator is dropped
/// before the row's own ellipsis would cut it mid-token.
fn tray_label(item: &TrayItem) -> String {
    let label = item.label();
    let head = label
        .split(['_', '-', '.', ' '])
        .next()
        .unwrap_or(label)
        .trim();
    let head = if head.is_empty() { label } else { head };
    head.chars().take(TRAY_LABEL_CHARS).collect()
}

/// A tray label is a hint, not the name. Past this it stops helping and starts crowding the
/// modules that carry readings.
const TRAY_LABEL_CHARS: usize = 8;

/// A sun, for display brightness.
const GLYPH_BACKLIGHT: &str = "\u{f185}";

/// A battery filling up in five steps, from empty to full.
///
/// Five rather than a continuous bar because a glyph is a glyph: the level is stated exactly by
/// the percentage beside it, and the icon only has to convey roughly how much is left.
const GLYPH_BATTERY_LEVELS: [&str; 5] =
    ["\u{f244}", "\u{f243}", "\u{f242}", "\u{f241}", "\u{f240}"];
/// A bolt: charging replaces the level entirely, because what matters while plugged in is that
/// it is going up.
const GLYPH_BATTERY_CHARGING: &str = "\u{f0e7}";
/// A plug: connected but deliberately held at its current charge, which a charge-limit threshold
/// does on purpose. Distinct from the bolt, since "rising" and "held" are different answers to
/// the only question a plugged-in battery raises.
const GLYPH_BATTERY_HELD: &str = "\u{f1e6}";

/// Where a remaining charge stops being comfortable and then becomes urgent.
const BATTERY_LOW: u8 = 30;
const BATTERY_CRITICAL: u8 = 15;

/// Display brightness as a whole percentage.
pub(crate) fn backlight(brightness: Brightness) -> ModuleContent {
    ModuleContent::valued(
        ModuleId::Backlight,
        GLYPH_BACKLIGHT,
        format!("{}%", brightness.percentage),
        ModuleTint::Normal,
    )
}

/// Which of the five level glyphs a remaining charge falls in.
fn battery_glyph(percentage: u8) -> &'static str {
    // Each glyph covers an equal share of the range, and 0% still lands on the first rather than
    // underflowing out of the array.
    let index = (usize::from(percentage) * GLYPH_BATTERY_LEVELS.len()).div_ceil(100);
    GLYPH_BATTERY_LEVELS[index.saturating_sub(1).min(GLYPH_BATTERY_LEVELS.len() - 1)]
}

/// Remaining charge, and what the battery is doing about it.
///
/// Charging outranks a low reading. A battery at 5% that is plugged in and rising is not a
/// problem the user needs to act on, and colouring it red would be crying wolf.
pub(crate) fn battery(battery: Battery) -> ModuleContent {
    let (glyph, tint) = match battery.state {
        ChargeState::Charging => (GLYPH_BATTERY_CHARGING, ModuleTint::Accent),
        ChargeState::Full => (
            GLYPH_BATTERY_LEVELS[GLYPH_BATTERY_LEVELS.len() - 1],
            ModuleTint::Accent,
        ),
        ChargeState::NotCharging => (GLYPH_BATTERY_HELD, ModuleTint::Normal),
        ChargeState::Discharging | ChargeState::Unknown => (
            battery_glyph(battery.percentage),
            discharge_tint(battery.percentage),
        ),
    };
    ModuleContent::valued(
        ModuleId::Battery,
        glyph,
        format!("{}%", battery.percentage),
        tint,
    )
}

/// How alarming a remaining charge is while nothing is replenishing it.
fn discharge_tint(percentage: u8) -> ModuleTint {
    if percentage <= BATTERY_CRITICAL {
        ModuleTint::Danger
    } else if percentage <= BATTERY_LOW {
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

/// The focused window's own title.
///
/// Absent when nothing is focused. An empty workspace has no window to name, and a module reading
/// "Desktop" or an empty box would be inventing a window that is not there.
pub(crate) fn window_title(title: &str) -> Option<ModuleContent> {
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    let shortened: String = title.chars().take(MAX_TITLE).collect();
    let shown = if shortened.chars().count() < title.chars().count() {
        format!("{shortened}\u{2026}")
    } else {
        shortened
    };
    Some(ModuleContent::valued(
        ModuleId::WindowTitle,
        GLYPH_WINDOW,
        &shown,
        ModuleTint::Muted,
    ))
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
    fn the_battery_glyph_fills_across_the_whole_range_without_leaving_the_array() {
        // Every percentage must land on a glyph — the ends included, which is where an
        // off-by-one index would either underflow or run past the array.
        for percentage in 0..=100_u8 {
            assert!(GLYPH_BATTERY_LEVELS.contains(&battery_glyph(percentage)));
        }
        assert_eq!(battery_glyph(0), GLYPH_BATTERY_LEVELS[0]);
        assert_eq!(battery_glyph(100), GLYPH_BATTERY_LEVELS[4]);
        // The glyph advances as the charge does.
        assert_ne!(battery_glyph(10), battery_glyph(90));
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
        assert_eq!(battery(recovering).tint, ModuleTint::Accent);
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
        assert_eq!(at(30), ModuleTint::Warning);
        assert_eq!(at(16), ModuleTint::Warning);
        assert_eq!(at(15), ModuleTint::Danger);
        assert_eq!(at(0), ModuleTint::Danger);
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
    fn an_unknown_state_is_read_as_conservatively_as_a_discharging_one() {
        // The firmware has not answered yet. Treating that as charging would hide a real fall.
        let unknown = Battery {
            percentage: 10,
            state: ChargeState::Unknown,
        };

        assert_eq!(battery(unknown).tint, ModuleTint::Danger);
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
            status,
        }
    }

    #[test]
    fn a_tray_label_keeps_the_part_a_human_recognises() {
        // Real names from a live session: one machine-generated, one already human.
        assert_eq!(
            tray(
                0,
                &tray_item("discord_status_icon_1", "", ItemStatus::Active)
            )
            .value
            .as_deref(),
            Some("discord")
        );
        assert_eq!(
            tray(1, &tray_item("steam", "Steam", ItemStatus::Active))
                .value
                .as_deref(),
            Some("Steam")
        );
    }

    #[test]
    fn a_tray_label_never_crowds_out_the_readings_beside_it() {
        let long = tray(
            0,
            &tray_item("averyverylongsingleword", "", ItemStatus::Active),
        );

        assert_eq!(long.value.as_deref().map(str::len), Some(TRAY_LABEL_CHARS));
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

    #[test]
    fn nothing_focused_names_no_window() {
        // An empty workspace has no window to name, and a module reading "Desktop" or an empty
        // box would be inventing one.
        assert!(window_title("").is_none());
        assert!(window_title("   ").is_none());
    }

    #[test]
    fn a_window_is_named_by_what_it_calls_itself() {
        let module = window_title("TextFX").expect("a focused window is named");

        assert_eq!(module.id, ModuleId::WindowTitle);
        assert_eq!(module.value.as_deref(), Some("TextFX"));
    }

    #[test]
    fn a_title_long_enough_to_take_the_bar_is_cut_and_says_so() {
        // A window titles itself with whatever it likes — a full path, a whole search query —
        // and one that ran the width of the screen would push every reading off the bar.
        let long = "x".repeat(MAX_TITLE + 20);

        let module = window_title(&long).expect("a focused window is named");

        let shown = module.value.expect("a title is a value");
        assert_eq!(shown.chars().count(), MAX_TITLE + 1);
        assert!(shown.ends_with('\u{2026}'));
    }

    #[test]
    fn a_title_that_already_fits_is_left_alone() {
        // An ellipsis on a title that was never cut would say it continues when it does not.
        let exact = "y".repeat(MAX_TITLE);

        let shown = window_title(&exact)
            .expect("a focused window is named")
            .value
            .expect("a title is a value");

        assert_eq!(shown, exact);
    }

    #[test]
    fn a_title_is_cut_by_characters_and_never_mid_character() {
        // Counted in characters rather than bytes: a title in Japanese would otherwise be cut
        // inside one, and the slice would panic rather than shorten.
        let wide = "日".repeat(MAX_TITLE + 5);

        let shown = window_title(&wide)
            .expect("a focused window is named")
            .value
            .expect("a title is a value");

        assert_eq!(shown.chars().count(), MAX_TITLE + 1);
    }

    #[test]
    fn a_window_title_is_drawn_quietly() {
        // It is the longest thing on the bar and the least urgent. Drawn in full ink it would
        // read as the most important.
        assert_eq!(
            window_title("TextFX")
                .expect("a focused window is named")
                .tint,
            ModuleTint::Muted
        );
    }
}
