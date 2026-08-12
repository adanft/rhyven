//! What the control centre shows and what a press on it means.
//!
//! The panel is a set of quick controls, not a settings application. Every row here answers a
//! question the user asks often — how loud, how bright, is the radio on — and each maps to one
//! daemon call. Device lists, pairing, and joining a network are deliberately absent: they need
//! flows with their own failure modes, and a quick control that could half-fail would be worse
//! than not offering it.

use crate::platform::audio::{AudioState, Direction};
use crate::platform::backlight::Brightness;
use crate::platform::system_services::{BluetoothState, PowerProfile, SystemServices};

/// A control the panel can offer, in the order they are laid out.
///
/// Sliders come before switches because a level is what people reach for most, and the power
/// profile sits last because it is the one choice that is not a simple on/off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlId {
    OutputVolume,
    InputVolume,
    Brightness,
    Wireless,
    Bluetooth,
    PowerProfile,
}

/// What a control looks like, without saying what it controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControlKind {
    /// A level from 0 to 100, with a mute state that is not the same as zero.
    Slider {
        value: u8,
        muted: bool,
    },
    Switch {
        on: bool,
    },
    /// A short list of mutually exclusive options, one of them current.
    Choice {
        options: Vec<&'static str>,
        selected: usize,
    },
}

/// One row of the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Control {
    pub id: ControlId,
    pub glyph: &'static str,
    pub label: &'static str,
    pub kind: ControlKind,
}

/// What a press resolved to. The runtime turns these into daemon calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlIntent {
    SetVolume { direction: Direction, percent: u8 },
    ToggleMute { direction: Direction },
    SetWireless(bool),
    SetBluetooth(bool),
    SetPowerProfile(PowerProfile),
}

const GLYPH_OUTPUT: &str = "\u{f028}";
const GLYPH_INPUT: &str = "\u{f130}";
const GLYPH_BRIGHTNESS: &str = "\u{f185}";
const GLYPH_WIRELESS: &str = "\u{f1eb}";
const GLYPH_BLUETOOTH: &str = "\u{f293}";
const GLYPH_PROFILE: &str = "\u{f0e4}";

/// Builds the rows for the current state.
///
/// A control whose hardware or daemon is absent contributes no row at all — the same rule the
/// status bar already follows. A panel that offered a brightness slider on a desktop would be
/// offering something that cannot work.
pub(crate) fn controls(
    audio: AudioState,
    brightness: Option<Brightness>,
    services: &SystemServices,
) -> Vec<Control> {
    let mut controls = Vec::new();

    if audio.sink.available {
        controls.push(Control {
            id: ControlId::OutputVolume,
            glyph: GLYPH_OUTPUT,
            label: "Volume",
            kind: ControlKind::Slider {
                value: audio.sink.volume,
                muted: audio.sink.muted,
            },
        });
    }
    if audio.source.available {
        controls.push(Control {
            id: ControlId::InputVolume,
            glyph: GLYPH_INPUT,
            label: "Microphone",
            kind: ControlKind::Slider {
                value: audio.source.volume,
                muted: audio.source.muted,
            },
        });
    }
    if let Some(brightness) = brightness {
        controls.push(Control {
            id: ControlId::Brightness,
            glyph: GLYPH_BRIGHTNESS,
            label: "Brightness",
            kind: ControlKind::Slider {
                value: brightness.percentage,
                // A backlight has no mute; the field exists for the sliders that do.
                muted: false,
            },
        });
    }
    if let Some(enabled) = services.wireless_enabled {
        controls.push(Control {
            id: ControlId::Wireless,
            glyph: GLYPH_WIRELESS,
            label: "Wi-Fi",
            kind: ControlKind::Switch { on: enabled },
        });
    }
    if let Some(bluetooth) = services.bluetooth {
        controls.push(Control {
            id: ControlId::Bluetooth,
            glyph: GLYPH_BLUETOOTH,
            label: "Bluetooth",
            kind: ControlKind::Switch {
                on: bluetooth == BluetoothState::Powered,
            },
        });
    }
    if let Some(profile) = services.power_profile {
        controls.push(Control {
            id: ControlId::PowerProfile,
            glyph: GLYPH_PROFILE,
            label: "Power",
            kind: ControlKind::Choice {
                options: PowerProfile::ALL.iter().map(|p| p.label()).collect(),
                selected: PowerProfile::ALL
                    .iter()
                    .position(|candidate| *candidate == profile)
                    .unwrap_or(0),
            },
        });
    }
    controls
}

impl Control {
    /// What dragging or clicking this control's track to `percent` means.
    pub(crate) fn slide_intent(&self, percent: u8) -> Option<ControlIntent> {
        match (self.id, &self.kind) {
            (ControlId::OutputVolume, ControlKind::Slider { .. }) => {
                Some(ControlIntent::SetVolume {
                    direction: Direction::Output,
                    percent,
                })
            }
            (ControlId::InputVolume, ControlKind::Slider { .. }) => {
                Some(ControlIntent::SetVolume {
                    direction: Direction::Input,
                    percent,
                })
            }
            // Brightness is shown but not written: setting it needs a privileged helper this
            // shell deliberately does not ship, and a slider that silently did nothing would be
            // worse than one that only reports.
            _ => None,
        }
    }

    /// What pressing this control's glyph or switch means.
    pub(crate) fn press_intent(&self, option: Option<usize>) -> Option<ControlIntent> {
        match (self.id, &self.kind) {
            (ControlId::OutputVolume, _) => Some(ControlIntent::ToggleMute {
                direction: Direction::Output,
            }),
            (ControlId::InputVolume, _) => Some(ControlIntent::ToggleMute {
                direction: Direction::Input,
            }),
            (ControlId::Wireless, ControlKind::Switch { on }) => {
                Some(ControlIntent::SetWireless(!on))
            }
            (ControlId::Bluetooth, ControlKind::Switch { on }) => {
                Some(ControlIntent::SetBluetooth(!on))
            }
            (ControlId::PowerProfile, ControlKind::Choice { .. }) => PowerProfile::ALL
                .get(option?)
                .copied()
                .map(ControlIntent::SetPowerProfile),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::audio::Endpoint;

    fn live(volume: u8, muted: bool) -> Endpoint {
        Endpoint {
            volume,
            muted,
            available: true,
        }
    }

    fn audio(sink: Endpoint, source: Endpoint) -> AudioState {
        AudioState { sink, source }
    }

    #[test]
    fn absent_hardware_offers_no_control_at_all() {
        // A desktop has no backlight and may have no Bluetooth. Offering a slider that cannot
        // work is worse than offering nothing.
        let empty = controls(
            audio(Endpoint::default(), Endpoint::default()),
            None,
            &SystemServices::default(),
        );

        assert!(empty.is_empty());
    }

    #[test]
    fn each_present_capability_contributes_exactly_one_row() {
        let services = SystemServices {
            power_profile: Some(PowerProfile::Balanced),
            link: None,
            bluetooth: Some(BluetoothState::Powered),
            wireless_enabled: Some(true),
        };

        let rows = controls(
            audio(live(40, false), live(80, true)),
            Some(Brightness { percentage: 55 }),
            &services,
        );

        let ids: Vec<_> = rows.iter().map(|control| control.id).collect();
        assert_eq!(
            ids,
            vec![
                ControlId::OutputVolume,
                ControlId::InputVolume,
                ControlId::Brightness,
                ControlId::Wireless,
                ControlId::Bluetooth,
                ControlId::PowerProfile,
            ]
        );
    }

    #[test]
    fn a_slider_reports_mute_separately_from_zero() {
        let rows = controls(
            audio(live(60, true), Endpoint::default()),
            None,
            &SystemServices::default(),
        );

        // Muted at sixty percent is a different fact from turned down to nothing, and a control
        // that collapsed them would lose the level the user gets back on unmute.
        assert_eq!(
            rows[0].kind,
            ControlKind::Slider {
                value: 60,
                muted: true
            }
        );
    }

    #[test]
    fn a_switch_press_asks_for_the_opposite_of_what_it_shows() {
        let services = SystemServices {
            wireless_enabled: Some(true),
            bluetooth: Some(BluetoothState::Off),
            ..SystemServices::default()
        };
        let rows = controls(
            audio(Endpoint::default(), Endpoint::default()),
            None,
            &services,
        );

        assert_eq!(
            rows[0].press_intent(None),
            Some(ControlIntent::SetWireless(false))
        );
        assert_eq!(
            rows[1].press_intent(None),
            Some(ControlIntent::SetBluetooth(true))
        );
    }

    #[test]
    fn brightness_reports_without_pretending_to_write() {
        let rows = controls(
            audio(Endpoint::default(), Endpoint::default()),
            Some(Brightness { percentage: 55 }),
            &SystemServices::default(),
        );

        // Setting a backlight needs a privileged helper this shell does not ship. A slider that
        // moved and changed nothing would be a worse answer than one that only reports.
        assert!(rows[0].slide_intent(80).is_none());
    }

    #[test]
    fn a_volume_slide_names_its_own_direction() {
        let rows = controls(
            audio(live(40, false), live(80, false)),
            None,
            &SystemServices::default(),
        );

        assert_eq!(
            rows[0].slide_intent(75),
            Some(ControlIntent::SetVolume {
                direction: Direction::Output,
                percent: 75
            })
        );
        assert_eq!(
            rows[1].slide_intent(10),
            Some(ControlIntent::SetVolume {
                direction: Direction::Input,
                percent: 10
            })
        );
    }

    #[test]
    fn choosing_a_profile_names_the_option_pressed_not_the_current_one() {
        let services = SystemServices {
            power_profile: Some(PowerProfile::Balanced),
            ..SystemServices::default()
        };
        let rows = controls(
            audio(Endpoint::default(), Endpoint::default()),
            None,
            &services,
        );

        assert_eq!(
            rows[0].press_intent(Some(2)),
            Some(ControlIntent::SetPowerProfile(PowerProfile::Performance))
        );
        // An option that does not exist resolves to nothing rather than the nearest one.
        assert_eq!(rows[0].press_intent(Some(9)), None);
    }
}
