//! What the control centre shows and what a press on it means.
//!
//! The panel is a set of quick controls, not a settings application. Every row here answers a
//! question the user asks often — how loud, how bright, is the radio on — and each maps to one
//! daemon call. Device lists, pairing, and joining a network are deliberately absent: they need
//! flows with their own failure modes, and a quick control that could half-fail would be worse
//! than not offering it.

use crate::bluetooth::pairing::{PairingPrompt, PairingRequest};
use crate::platform::audio::{AudioState, Device, Direction, Stream};
use crate::platform::backlight::Brightness;
use crate::platform::bluetooth::{AdapterInfo, Device as BluetoothDevice};
#[cfg(test)]
use crate::platform::network_devices::LinkState;
use crate::platform::network_devices::{Adapter, NetworkDevice, Profile};
use crate::platform::system_services::{BluetoothState, Link, PowerProfile, SystemServices};
use crate::platform::wifi::Network;

/// A control the panel can offer, in the order they are laid out.
///
/// Sliders come before switches because a level is what people reach for most, and the power
/// profile sits last because it is the one choice that is not a simple on/off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlId {
    OutputVolume,
    InputVolume,
    Brightness,
    /// The list of devices one direction can be switched between.
    OutputDevice,
    InputDevice,
    /// One application's own playback level, keyed by the stream it addresses.
    Stream(u32),
    Wireless,
    /// The networks in range, when the radio is on.
    WifiNetworks,
    Bluetooth,
    /// Whether the adapter is scanning, which is what makes an unpaired device appear at all.
    BluetoothScan,
    /// The devices the adapter knows about, when it is on.
    BluetoothDevices,
    PowerProfile,
    /// A pairing question, which is not a control at all — see `ControlKind::Prompt`.
    Pairing,
    /// A network asking for its password. The same row shape, a different question.
    Secret,
    /// A network asking for an account, which is a name and a secret rather than one field.
    Enterprise,
    /// One adapter, reported rather than controlled. Carries no interface name because nothing
    /// addresses one of these: an info row has nothing to press, and the panel already
    /// distinguishes rows by position.
    Adapter,
    /// The wired link, as a card. Separate from [`Self::Adapter`], which reports any adapter as a
    /// line of diagnostics — this one is the tile beside Wi-Fi that says whether the cable is
    /// doing anything.
    Ethernet,
    BluetoothAdapter,
    /// The saved wired profiles, offered as a list like any other set of alternatives.
    WiredProfiles,
}

/// What a control looks like, without saying what it controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControlKind {
    /// A level from 0 to 100, with a mute state that is not the same as zero.
    Slider { value: u8, muted: bool },
    Switch {
        on: bool,
        /// What the card says under its name. Supplied rather than derived from `on`, because
        /// "on" is the least interesting true thing a radio can say about itself: the network it
        /// joined and the reason it cannot join one are both more use than the word "Enabled".
        state: String,
    },
    /// A short list of mutually exclusive options, one of them current.
    Choice {
        options: Vec<&'static str>,
        selected: usize,
    },
    /// A list of devices, one of them the current default.
    ///
    /// Separate from `Choice` because the labels are long — a device is called "AD107 High
    /// Definition Audio Controller Digital Stereo (HDMI)" — and will not fit in the chips a
    /// choice draws. They stack instead.
    Devices { options: Vec<DeviceOption> },
    /// A list that has nothing in it yet, as a card saying so.
    ///
    /// A row rather than an absence: a section the user just opened, showing nothing at all,
    /// reads as a panel that failed rather than as a radio that found nothing. Carries no
    /// control, because there is nothing here to press.
    Empty { detail: String },
    /// Something the panel reports and does not control.
    ///
    /// A switch that could not be switched would be a lie, and a row with no control at all is
    /// what an adapter's name, address and state actually are: the answer to "which part of this
    /// is broken", which is a question the machine answers and the user does not get to change.
    Info {
        /// The line under the label — an address, a count. Absent when there is nothing to add.
        detail: Option<String>,
        /// The trailing word: connected, not connected, unavailable.
        state: &'static str,
        /// Whether the thing is actually working, which is the one bit of colour this row carries.
        healthy: bool,
    },
    /// A question something outside asked, waiting on an answer.
    ///
    /// Nothing here is being adjusted, so calling it a control is a stretch. It is a row anyway
    /// because that is where the user is already looking — they pressed the device two rows down
    /// a second ago — and because a code you have to compare against a phone screen is the last
    /// thing that should be in a separate window one alt-tab away from being lost.
    Prompt {
        /// The code to compare, or what the user has typed so far. Which one it is depends on the
        /// question, and neither is present for a plain yes-or-no.
        detail: Option<String>,
        /// A second field, for the one question that needs two: an account is a name and a
        /// secret, and sending one without the other authenticates nobody.
        secondary: Option<String>,
        /// What accepting is called here. Confirming a code you can already see and sending a
        /// passkey you just typed are not the same act, and one label for both misnames one.
        accept: &'static str,
    },
}

/// One selectable device, flattened to what the panel draws and sends back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceOption {
    pub name: String,
    pub description: String,
    pub is_default: bool,
    /// Whether this entry offers to be removed.
    ///
    /// Only a remembered Bluetooth device does. A sound card is not something a shell gets to
    /// delete, and a network in range is not something it can make go away.
    pub removable: bool,
}

impl From<BluetoothDevice> for DeviceOption {
    /// A device becomes a row like any other. Its state rides in the label rather than a column,
    /// because "connected" and "paired" are things a user reads rather than compares.
    fn from(device: BluetoothDevice) -> Self {
        let state = if device.connected {
            "  connected"
        } else if device.paired {
            "  paired"
        } else {
            ""
        };
        Self {
            description: format!("{}{state}", device.name),
            // Only what the adapter remembers. An unpaired device in range has no pairing to
            // remove, and a control offering to remove one would be offering nothing.
            removable: device.paired,
            name: device.path,
            is_default: device.connected,
        }
    }
}

impl From<Network> for DeviceOption {
    /// A network becomes a row like any other selectable thing. The strength rides in the label
    /// rather than in a field of its own, because a list of names is already what the user is
    /// reading and a second column would only compete with it.
    fn from(network: Network) -> Self {
        let lock = if network.secured { " \u{f023}" } else { "" };
        Self {
            description: format!("{}{lock}  {}%", network.ssid, network.strength),
            name: network.ssid,
            is_default: network.active,
            removable: false,
        }
    }
}

impl From<Device> for DeviceOption {
    fn from(device: Device) -> Self {
        Self {
            name: device.name,
            description: device.description,
            is_default: device.is_default,
            removable: false,
        }
    }
}

/// One row of the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Control {
    pub id: ControlId,
    /// The list this row heads, when it heads one. Set by [`sectioned`] rather than by the
    /// builder: a row does not know whether the thing below it was worth hiding.
    pub section: Option<Section>,
    pub glyph: &'static str,
    /// Owned, because a stream's label is the application's own name rather than a literal this
    /// crate knows. Leaking one per rebuild to keep a `&'static str` would grow the process for
    /// as long as the panel is open.
    pub label: String,
    pub kind: ControlKind,
}

impl Control {
    /// Whether this control shares its line with a neighbour.
    ///
    /// The quick controls at the top of the panel are half its width and flow two to a line: a
    /// level and a switch are each one short fact, and giving each a full row would make a panel
    /// that is mostly empty on the right and twice as tall as it needs to be. Everything else —
    /// a device list, a prompt, an adapter's details — is a paragraph rather than a fact, and
    /// takes the width.
    pub fn is_compact(&self) -> bool {
        matches!(
            self.id,
            ControlId::OutputVolume
                | ControlId::InputVolume
                | ControlId::Brightness
                | ControlId::Wireless
                | ControlId::Bluetooth
                | ControlId::Ethernet
        )
    }
}

/// Walks the controls, pairing the compact ones two to a line.
///
/// Yields `(index, column, of)` — where a control sits and how many share its line — so the
/// layout, the hit test and the scene all derive a position from one pass instead of three that
/// could disagree about which line something is on.
pub(crate) fn lines(controls: &[Control]) -> Vec<(usize, usize, usize)> {
    let mut placed = Vec::with_capacity(controls.len());
    let mut index = 0;
    while index < controls.len() {
        if !controls[index].is_compact() {
            placed.push((index, 0, 1));
            index += 1;
            continue;
        }
        // A compact control keeps half the width whether or not it found a partner. The last one
        // of an odd run sits alone on the left rather than stretching, so the column it is in
        // stays the column its neighbours were in.
        let paired = controls
            .get(index + 1)
            .is_some_and(|next| next.is_compact() && next.section == controls[index].section);
        placed.push((index, 0, 2));
        if paired {
            placed.push((index + 1, 1, 2));
            index += 2;
        } else {
            index += 1;
        }
    }
    placed
}

/// What a press resolved to. The runtime turns these into daemon calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControlIntent {
    SetVolume {
        direction: Direction,
        percent: u8,
    },
    ToggleMute {
        direction: Direction,
    },
    SetWireless(bool),
    SetBluetooth(bool),
    SetPowerProfile(PowerProfile),
    /// Carries the device's internal name, which is what the sound server addresses it by. The
    /// description is only ever for the user.
    SetDefaultDevice {
        direction: Direction,
        name: String,
    },
    SetStreamVolume {
        id: u32,
        percent: u8,
    },
    JoinNetwork {
        ssid: String,
    },
    /// Pair, connect, or disconnect — whichever this device is not yet.
    UseBluetoothDevice {
        path: String,
    },
    ToggleStreamMute {
        id: u32,
    },
    /// The answer to the open pairing question. Carries only the decision: what an acceptance
    /// means on the wire depends on the question, which the runtime still holds.
    AnswerPairing {
        accept: bool,
    },
    /// The answer to a network's request for its password. Carries only the decision, for the same
    /// reason — and so a password never travels through a value anything else can hold.
    AnswerSecret {
        accept: bool,
    },
    /// The answer to a network that wants an account. Same rule: only the decision travels.
    AnswerEnterprise {
        accept: bool,
    },
    SetBluetoothScanning(bool),
    SetBrightness {
        percent: u8,
    },
    /// Remove a device's pairing and its keys. The only way back onto it is to pair again, which
    /// is the point: a device that kept reconnecting after being removed has not been removed.
    ForgetBluetoothDevice {
        path: String,
    },
    /// Apply a saved wired profile, or take down the one that is applied.
    UseWiredProfile {
        path: String,
        active: bool,
    },
}

/// The speaker at each level, the crossed-out speaker, and the marks for a device and a
/// per-application stream — the same vocabulary the bar and the reference speak.
const GLYPH_VOLUME_LOW: &str = "\u{f026}";
const GLYPH_VOLUME_MEDIUM: &str = "\u{f027}";
const GLYPH_VOLUME_HIGH: &str = "\u{f028}";
const GLYPH_VOLUME_MUTED: &str = "\u{eee8}";
const GLYPH_OUTPUT_DEVICE: &str = "\u{f04c3}";
const GLYPH_STREAM: &str = "\u{f0386}";
const GLYPH_INPUT: &str = "\u{ed03}";
const GLYPH_INPUT_MUTED: &str = "\u{f131}";
const GLYPH_BRIGHTNESS: &str = "\u{f0335}";
/// The wireless radio carrying traffic, idle but on, and switched off.
const GLYPH_WIFI_CONNECTED: &str = "\u{f0928}";
const GLYPH_WIFI_ENABLED: &str = "\u{f092f}";
const GLYPH_WIFI_OFF: &str = "\u{f092d}";
/// Bluetooth on, off, and carrying a connection — plus the adapter's own mark.
const GLYPH_BLUETOOTH: &str = "\u{f00af}";
const GLYPH_BLUETOOTH_OFF: &str = "\u{f00b2}";
const GLYPH_BLUETOOTH_CONNECTED: &str = "\u{f00b1}";
const GLYPH_BLUETOOTH_ADAPTER: &str = "\u{f00b3}";
/// A leaf, a scale, a speedometer: one mark per power profile.
const GLYPH_PROFILE_SAVER: &str = "\u{f1906}";
const GLYPH_PROFILE_BALANCED: &str = "\u{f0680}";
const GLYPH_PROFILE_PERFORMANCE: &str = "\u{f1807}";
/// The rescan arrow, and the spinner it becomes while a scan runs.
const GLYPH_SCAN_IDLE: &str = "\u{f0453}";
const GLYPH_SCAN_BUSY: &str = "\u{f110}";

/// Which speaker mark a level wears, muted collapsing them all.
const fn volume_glyph(volume: u8, muted: bool) -> &'static str {
    if muted {
        GLYPH_VOLUME_MUTED
    } else if volume < 34 {
        GLYPH_VOLUME_LOW
    } else if volume < 67 {
        GLYPH_VOLUME_MEDIUM
    } else {
        GLYPH_VOLUME_HIGH
    }
}

/// Which wireless mark the radio wears: carrying traffic, merely on, or off.
fn wifi_glyph(enabled: bool, link: Option<&Link>) -> &'static str {
    if !enabled {
        GLYPH_WIFI_OFF
    } else if matches!(link, Some(Link::Wireless { .. })) {
        GLYPH_WIFI_CONNECTED
    } else {
        GLYPH_WIFI_ENABLED
    }
}

/// One collapsible group: a row that heads it, and the list it hides.
///
/// Four, because four lists can each be long enough to bury everything under them — every network
/// in range, every device the adapter remembers, every sound card the machine has. The wired
/// profiles are left showing: that row only exists at all when a machine has more than one
/// profile, which is rare, and it is two entries when it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Output,
    Input,
    Wifi,
    Bluetooth,
}

/// Which row heads which rows.
///
/// A section hides a list, and Bluetooth's also hides the scan switch that fills it — a control
/// for finding devices belongs with the devices, not above a fold where it reads as a second
/// power switch.
const SECTIONS: [(ControlId, &[ControlId], Section); 4] = [
    (
        ControlId::OutputVolume,
        &[ControlId::OutputDevice],
        Section::Output,
    ),
    (
        ControlId::InputVolume,
        &[ControlId::InputDevice],
        Section::Input,
    ),
    (
        ControlId::Wireless,
        &[ControlId::WifiNetworks],
        Section::Wifi,
    ),
    (
        ControlId::Bluetooth,
        &[ControlId::BluetoothScan, ControlId::BluetoothDevices],
        Section::Bluetooth,
    ),
];

/// Folds each list into the row above it, leaving only the open one showing.
///
/// A pure pass over rows that are already built, rather than a condition threaded through the
/// builder: whether a list is worth hiding is a question about the panel being too long, and the
/// builder's job is only to say what the machine can do.
///
/// A header whose list is absent gets no control at all. A chevron that opened nothing would be
/// telling the user there is more when the radio is off and there is not.
pub(crate) fn sectioned(mut rows: Vec<Control>, open: Option<Section>) -> Vec<Control> {
    for (header, hidden, section) in SECTIONS {
        if !rows.iter().any(|row| hidden.contains(&row.id)) {
            continue;
        }
        if let Some(row) = rows.iter_mut().find(|row| row.id == header) {
            row.section = Some(section);
        }
        if open != Some(section) {
            rows.retain(|row| !hidden.contains(&row.id));
        }
    }
    rows
}

/// The saved wired profiles, as one list row.
///
/// Absent when there is one profile or none: a list of alternatives with no alternative in it is
/// a row that only restates what the adapter above it already said.
pub(crate) fn wired_profiles_control(profiles: &[Profile]) -> Option<Control> {
    if profiles.len() < 2 {
        return None;
    }
    Some(Control {
        id: ControlId::WiredProfiles,
        section: None,
        glyph: Adapter::Wired.glyph(true),
        label: "Wired profile".to_owned(),
        kind: ControlKind::Devices {
            options: profiles
                .iter()
                .map(|profile| DeviceOption {
                    description: profile.name.clone(),
                    name: profile.path.clone(),
                    is_default: profile.active,
                    removable: false,
                })
                .collect(),
        },
    })
}

/// One network adapter, reported.
///
/// The interface name is shown as the kernel spells it. It is what `ip`, `nmcli` and every log on
/// the machine call it, and a friendlier label here would make this panel the only place that
/// disagrees — which is the opposite of useful when somebody is trying to work out what is wrong.
/// The wired link as a card, beside the Wi-Fi one.
///
/// Read-only. qsrice's card can also switch the link off, but that means deactivating a
/// connection, and a control that might drop somebody's only route is not one to add on a guess
/// about which profile it meant. The card reports; the profiles row below it decides.
pub(crate) fn ethernet_control(device: &NetworkDevice) -> Control {
    Control {
        id: ControlId::Ethernet,
        section: None,
        glyph: Adapter::Wired.glyph(device.state.is_connected()),
        label: "Ethernet".to_owned(),
        kind: ControlKind::Info {
            detail: None,
            state: wired_state(device),
            healthy: device.state.is_connected(),
        },
    }
}

/// What the Ethernet card says under its name.
///
/// A cable that is out is its own answer, and the one the person can do something about — it
/// reads differently from a cable that is in and idle, which is the machine's problem rather
/// than theirs.
fn wired_state(device: &NetworkDevice) -> &'static str {
    if !device.carrier && !device.state.is_connected() {
        "Cable unplugged"
    } else {
        device.state.label()
    }
}

pub(crate) fn adapter_control(device: &NetworkDevice) -> Control {
    // A wired adapter with no cable is a distinct situation from one that has a cable and is not
    // connected, and it is the one the user can do something about.
    let state = if device.adapter == Adapter::Wired {
        wired_state(device)
    } else {
        device.state.label()
    };
    Control {
        id: ControlId::Adapter,
        section: None,
        glyph: device.adapter.glyph(device.state.is_connected()),
        label: device.interface.clone(),
        kind: ControlKind::Info {
            detail: device.address.clone(),
            state,
            healthy: device.state.is_connected(),
        },
    }
}

/// The Bluetooth adapter, reported.
pub(crate) fn bluetooth_adapter_control(adapter: &AdapterInfo, connected: usize) -> Control {
    let detail = match connected {
        0 => None,
        1 => Some("1 device connected".to_owned()),
        many => Some(format!("{many} devices connected")),
    };
    Control {
        id: ControlId::BluetoothAdapter,
        section: None,
        glyph: GLYPH_BLUETOOTH_ADAPTER,
        label: adapter.name.clone(),
        kind: ControlKind::Info {
            detail,
            // Discoverable is worth saying out loud: it is the state where anything nearby can
            // see this machine, and it is meant to last a minute rather than a session.
            state: if !adapter.powered {
                "Off"
            } else if adapter.discoverable {
                "Discoverable"
            } else {
                "On"
            },
            healthy: adapter.powered,
        },
    }
}

/// The row that asks for an account, for a network that authenticates each person separately.
///
/// Both fields arrive already rendered — masked or not, caret included. Which of them is a secret
/// and where the caret sits are facts about the field being edited, and this only places them.
pub(crate) fn enterprise_control(ssid: &str, identity: &str, password: &str) -> Control {
    Control {
        id: ControlId::Enterprise,
        section: None,
        glyph: GLYPH_WIFI_CONNECTED,
        label: format!("Account for {ssid}"),
        kind: ControlKind::Prompt {
            detail: Some(identity.to_owned()),
            secondary: Some(password.to_owned()),
            accept: "Join",
        },
    }
}

/// Turns a network's request for its password into the row that asks for it.
///
/// The typed text is shown as bullets rather than as itself. A password read off a screen in a
/// café is one that was not really typed in private, and there is nothing here worth confirming
/// by eye — unlike a pairing code, which exists precisely to be compared.
pub(crate) fn secret_control(name: &str, typed: &str) -> Control {
    Control {
        id: ControlId::Secret,
        section: None,
        glyph: GLYPH_WIFI_CONNECTED,
        label: format!("Password for {name}"),
        kind: ControlKind::Prompt {
            detail: Some(typed.to_owned()),
            secondary: None,
            accept: "Join",
        },
    }
}

/// Turns an open pairing question into the row that asks it.
///
/// Pure, and separate from `controls`: the rest of the panel is a reading of the machine, while
/// this is a conversation that happens to be in progress. Composing them is the runtime's job,
/// which is the only place that knows both.
pub(crate) fn pairing_control(request: &PairingRequest, typed: &str) -> Control {
    let (label, detail, accept) = match &request.prompt {
        PairingPrompt::Confirm { passkey } => (
            "Does this code match the other device?".to_owned(),
            Some(format!("{passkey:06}")),
            "Confirm",
        ),
        PairingPrompt::DisplayPasskey { passkey, entered } => (
            "Type this code on the other device".to_owned(),
            // The digits already accepted are dimmed by being dropped: what is left is what the
            // user still has to type, which is the only part they can act on.
            Some(format!("{passkey:06}")[usize::from(*entered).min(6)..].to_owned()),
            "Done",
        ),
        PairingPrompt::DisplayPin { pin } => (
            "Type this PIN on the other device".to_owned(),
            Some(pin.clone()),
            "Done",
        ),
        PairingPrompt::RequestPasskey => (
            "Type the code shown on the other device".to_owned(),
            Some(typed.to_owned()),
            "Send",
        ),
        PairingPrompt::RequestPin => (
            "Type the other device's PIN".to_owned(),
            Some(typed.to_owned()),
            "Send",
        ),
        PairingPrompt::Authorize => ("Pair with this device?".to_owned(), None, "Pair"),
        PairingPrompt::AuthorizeService { .. } => (
            "Let this device use another service?".to_owned(),
            None,
            "Allow",
        ),
    };
    Control {
        id: ControlId::Pairing,
        section: None,
        glyph: GLYPH_BLUETOOTH,
        label,
        kind: ControlKind::Prompt {
            detail,
            secondary: None,
            accept,
        },
    }
}

/// Builds the rows for the current state.
///
/// A control whose hardware or daemon is absent contributes no row at all — the same rule the
/// status bar already follows. A panel that offered a brightness slider on a desktop would be
/// offering something that cannot work.
/// Everything the panel knows about sound: the two endpoints' levels, the devices each can be
/// switched between, and what every application is playing at.
///
/// Grouped because they are one subject, and because passing them flat made this an
/// eight-argument call where four of the arguments were the same thing seen four ways.
#[derive(Debug, Clone, Default)]
pub(crate) struct AudioInputs {
    pub state: AudioState,
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub streams: Vec<Stream>,
}

/// Everything the panel knows about Bluetooth: what the adapter can see, and whether it is
/// looking. Grouped for the same reason [`AudioInputs`] is — they are one subject, and passing
/// them flat is how an argument list becomes a place where two booleans get swapped.
#[derive(Debug, Clone, Default)]
pub(crate) struct BluetoothInputs {
    pub devices: Vec<BluetoothDevice>,
    pub discovering: bool,
}

/// What the Wi-Fi card says under its name.
///
/// The network it joined when it joined one, because that is the fact somebody opening this panel
/// is usually checking. "Enabled" is true of a radio that has associated with nothing at all, and
/// says the same thing whether the machine is online or not.
fn wireless_state(enabled: bool, link: Option<&Link>) -> String {
    if !enabled {
        return "Disabled".to_owned();
    }
    match link {
        Some(Link::Wireless {
            ssid: Some(ssid), ..
        }) => ssid.clone(),
        // Associated with something unnamed, which a hidden network is. Still connected, still
        // worth saying so — the name is the only part that is missing.
        Some(Link::Wireless { ssid: None, .. }) => "Connected".to_owned(),
        _ => "Not connected".to_owned(),
    }
}

pub(crate) fn controls(
    audio: AudioInputs,
    brightness: Option<Brightness>,
    services: &SystemServices,
    networks: Vec<Network>,
    bluetooth: BluetoothInputs,
) -> Vec<Control> {
    let BluetoothInputs {
        devices: bluetooth_devices,
        discovering,
    } = bluetooth;
    let AudioInputs {
        state: audio,
        outputs,
        inputs,
        streams,
    } = audio;
    let mut controls = Vec::new();

    if audio.sink.available {
        controls.push(Control {
            id: ControlId::OutputVolume,
            section: None,
            glyph: volume_glyph(audio.sink.volume, audio.sink.muted),
            label: "Volume".to_owned(),
            kind: ControlKind::Slider {
                value: audio.sink.volume,
                muted: audio.sink.muted,
            },
        });
    }
    // The device list sits directly under the level it belongs to, so switching output and
    // setting its volume are one place rather than two. Only offered when there is a choice to
    // make: a machine with one sound card gains nothing from a list of one.
    if outputs.len() > 1 {
        controls.push(Control {
            id: ControlId::OutputDevice,
            section: None,
            glyph: GLYPH_OUTPUT_DEVICE,
            label: "Output".to_owned(),
            kind: ControlKind::Devices {
                options: outputs.into_iter().map(DeviceOption::from).collect(),
            },
        });
    }
    // Per-application levels sit under the output they mix into. Every stream gets a row, even
    // two from one program: they are separate sounds, and moving both because they share a name
    // is exactly the thing a mixer exists to avoid.
    for stream in streams {
        controls.push(Control {
            id: ControlId::Stream(stream.id),
            section: None,
            glyph: GLYPH_STREAM,
            label: stream.name,
            kind: ControlKind::Slider {
                value: stream.volume,
                muted: stream.muted,
            },
        });
    }
    if audio.source.available {
        controls.push(Control {
            id: ControlId::InputVolume,
            section: None,
            glyph: if audio.source.muted {
                GLYPH_INPUT_MUTED
            } else {
                GLYPH_INPUT
            },
            label: "Microphone".to_owned(),
            kind: ControlKind::Slider {
                value: audio.source.volume,
                muted: audio.source.muted,
            },
        });
    }
    if inputs.len() > 1 {
        controls.push(Control {
            id: ControlId::InputDevice,
            section: None,
            glyph: GLYPH_INPUT,
            label: "Input".to_owned(),
            kind: ControlKind::Devices {
                options: inputs.into_iter().map(DeviceOption::from).collect(),
            },
        });
    }
    if let Some(brightness) = brightness {
        controls.push(Control {
            id: ControlId::Brightness,
            section: None,
            glyph: GLYPH_BRIGHTNESS,
            label: "Brightness".to_owned(),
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
            section: None,
            glyph: wifi_glyph(enabled, services.link.as_ref()),
            label: "Wi-Fi".to_owned(),
            kind: ControlKind::Switch {
                on: enabled,
                state: wireless_state(enabled, services.link.as_ref()),
            },
        });
    }
    // The list sits under the switch that turns the radio on, and only appears when it is: a
    // list of networks beside a radio that is off would be showing what cannot be joined. With
    // the radio on it is always there, even empty — a user who just turned it on is owed the
    // difference between nothing in range and a panel that stopped working.
    if services.wireless_enabled == Some(true) {
        controls.push(Control {
            id: ControlId::WifiNetworks,
            section: None,
            glyph: GLYPH_WIFI_ENABLED,
            label: if networks.is_empty() {
                "No networks found".to_owned()
            } else {
                "Networks".to_owned()
            },
            kind: if networks.is_empty() {
                ControlKind::Empty {
                    detail: "Nothing in range answered the last scan".to_owned(),
                }
            } else {
                ControlKind::Devices {
                    options: networks.into_iter().map(DeviceOption::from).collect(),
                }
            },
        });
    }
    if let Some(bluetooth) = services.bluetooth {
        controls.push(Control {
            id: ControlId::Bluetooth,
            section: None,
            glyph: if bluetooth == BluetoothState::Powered {
                GLYPH_BLUETOOTH
            } else {
                GLYPH_BLUETOOTH_OFF
            },
            label: "Bluetooth".to_owned(),
            kind: ControlKind::Switch {
                on: bluetooth == BluetoothState::Powered,
                state: if bluetooth == BluetoothState::Powered {
                    "Enabled".to_owned()
                } else {
                    "Disabled".to_owned()
                },
            },
        });
    }
    // Under the switch that powers the radio, and only while it is on. Scanning is what makes a
    // device that has never been paired appear at all, and it is off by default because it keeps
    // the radio busy — so it is a control rather than something this shell decides on its own.
    if services.bluetooth == Some(BluetoothState::Powered) {
        controls.push(Control {
            id: ControlId::BluetoothScan,
            section: None,
            glyph: if discovering {
                GLYPH_SCAN_BUSY
            } else {
                GLYPH_SCAN_IDLE
            },
            label: "Scan for devices".to_owned(),
            kind: ControlKind::Switch {
                on: discovering,
                state: if discovering {
                    "Scanning".to_owned()
                } else {
                    "Idle".to_owned()
                },
            },
        });
    }
    // A device list beside a radio that is off would be offering what cannot be reached. With
    // the radio on the row is always there, because an open section with nothing under it reads
    // as a panel that failed rather than as an adapter that has not found anything.
    if services.bluetooth == Some(BluetoothState::Powered) {
        controls.push(Control {
            id: ControlId::BluetoothDevices,
            section: None,
            glyph: GLYPH_BLUETOOTH_CONNECTED,
            label: if bluetooth_devices.is_empty() {
                "No devices found".to_owned()
            } else {
                "Devices".to_owned()
            },
            kind: if bluetooth_devices.is_empty() {
                ControlKind::Empty {
                    detail: if discovering {
                        "Looking for devices nearby".to_owned()
                    } else {
                        "Turn on scanning to find devices nearby".to_owned()
                    },
                }
            } else {
                ControlKind::Devices {
                    options: bluetooth_devices
                        .into_iter()
                        .map(DeviceOption::from)
                        .collect(),
                }
            },
        });
    }
    if let Some(profile) = services.power_profile {
        controls.push(Control {
            id: ControlId::PowerProfile,
            section: None,
            glyph: match profile {
                PowerProfile::PowerSaver => GLYPH_PROFILE_SAVER,
                PowerProfile::Balanced => GLYPH_PROFILE_BALANCED,
                PowerProfile::Performance => GLYPH_PROFILE_PERFORMANCE,
            },
            label: "Power".to_owned(),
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
            // Addressed by stream id, never by name: two windows of one program share a name,
            // and moving both is exactly what a mixer exists to avoid.
            (ControlId::Stream(id), ControlKind::Slider { .. }) => {
                Some(ControlIntent::SetStreamVolume { id, percent })
            }
            (ControlId::Brightness, ControlKind::Slider { .. }) => {
                Some(ControlIntent::SetBrightness { percent })
            }
            _ => None,
        }
    }

    /// What pressing an entry's remove control means.
    ///
    /// Separate from `press_intent` rather than another option index: removing is not a variant
    /// of using, and folding them together would make the difference between connecting to a
    /// device and forgetting it a matter of which number arrived.
    pub(crate) fn remove_intent(&self, option: usize) -> Option<ControlIntent> {
        let (ControlId::BluetoothDevices, ControlKind::Devices { options }) = (self.id, &self.kind)
        else {
            return None;
        };
        let device = options.get(option)?;
        device
            .removable
            .then(|| ControlIntent::ForgetBluetoothDevice {
                path: device.name.clone(),
            })
    }

    /// What pressing this control's glyph or switch means.
    pub(crate) fn press_intent(&self, option: Option<usize>) -> Option<ControlIntent> {
        match (self.id, &self.kind) {
            // Checked before everything else, and by button rather than by row: a pairing answer
            // is the one press here that cannot be taken back.
            (ControlId::Pairing, ControlKind::Prompt { .. }) => {
                Some(ControlIntent::AnswerPairing {
                    accept: option? == 0,
                })
            }
            (ControlId::Secret, ControlKind::Prompt { .. }) => Some(ControlIntent::AnswerSecret {
                accept: option? == 0,
            }),
            (ControlId::Enterprise, ControlKind::Prompt { .. }) => {
                Some(ControlIntent::AnswerEnterprise {
                    accept: option? == 0,
                })
            }
            (ControlId::OutputVolume, _) => Some(ControlIntent::ToggleMute {
                direction: Direction::Output,
            }),
            (ControlId::InputVolume, _) => Some(ControlIntent::ToggleMute {
                direction: Direction::Input,
            }),
            (ControlId::Stream(id), _) => Some(ControlIntent::ToggleStreamMute { id }),
            (ControlId::Wireless, ControlKind::Switch { on, .. }) => {
                Some(ControlIntent::SetWireless(!on))
            }
            (ControlId::Bluetooth, ControlKind::Switch { on, .. }) => {
                Some(ControlIntent::SetBluetooth(!on))
            }
            (ControlId::BluetoothScan, ControlKind::Switch { on, .. }) => {
                Some(ControlIntent::SetBluetoothScanning(!on))
            }
            (ControlId::PowerProfile, ControlKind::Choice { .. }) => PowerProfile::ALL
                .get(option?)
                .copied()
                .map(ControlIntent::SetPowerProfile),
            (ControlId::BluetoothDevices, ControlKind::Devices { options }) => {
                let device = options.get(option?)?;
                // One press does whatever this device needs next — pair it, connect it, or drop
                // it. A row that meant three different things depending on a mode nobody could
                // see would be worse than one that means "use this".
                Some(ControlIntent::UseBluetoothDevice {
                    path: device.name.clone(),
                })
            }
            (ControlId::WiredProfiles, ControlKind::Devices { options }) => {
                let profile = options.get(option?)?;
                // Pressing the applied one takes it down, which is the only way to get a machine
                // off a profile without picking another.
                Some(ControlIntent::UseWiredProfile {
                    path: profile.name.clone(),
                    active: profile.is_default,
                })
            }
            (ControlId::WifiNetworks, ControlKind::Devices { options }) => {
                let network = options.get(option?)?;
                // Joining what is already connected asks NetworkManager to re-associate with the
                // network it is on, which drops the link to rebuild the same one.
                (!network.is_default).then(|| ControlIntent::JoinNetwork {
                    ssid: network.name.clone(),
                })
            }
            (
                ControlId::OutputDevice | ControlId::InputDevice,
                ControlKind::Devices { options },
            ) => {
                let device = options.get(option?)?;
                // Selecting the device that is already default would be a write with no effect,
                // and the read-back that follows would redraw for nothing.
                (!device.is_default).then(|| ControlIntent::SetDefaultDevice {
                    direction: if self.id == ControlId::OutputDevice {
                        Direction::Output
                    } else {
                        Direction::Input
                    },
                    name: device.name.clone(),
                })
            }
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
            AudioInputs {
                state: audio(Endpoint::default(), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        assert!(empty.is_empty());
    }

    #[test]
    fn each_present_capability_contributes_exactly_one_row() {
        let services = SystemServices {
            power_profile: Some(PowerProfile::Balanced),
            link: None,
            bluetooth: Some(BluetoothState::Powered),
            bluetooth_connected: 0,
            wireless_enabled: Some(true),
            avatar: None,
            name: None,
        };

        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), live(80, true)),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            Some(Brightness { percentage: 55 }),
            &services,
            Vec::new(),
            BluetoothInputs::default(),
        );

        let ids: Vec<_> = rows.iter().map(|control| control.id).collect();
        assert_eq!(
            ids,
            vec![
                ControlId::OutputVolume,
                ControlId::InputVolume,
                ControlId::Brightness,
                ControlId::Wireless,
                // A radio that is on always says what it found, even when that is nothing: the
                // user who just turned it on is owed the difference between an empty room and a
                // panel that stopped working.
                ControlId::WifiNetworks,
                ControlId::Bluetooth,
                // A powered radio always offers to scan, whether or not it has found anything.
                ControlId::BluetoothScan,
                ControlId::BluetoothDevices,
                ControlId::PowerProfile,
            ]
        );
    }

    #[test]
    fn a_slider_reports_mute_separately_from_zero() {
        let rows = controls(
            AudioInputs {
                state: audio(live(60, true), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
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
            bluetooth_connected: 0,
            ..SystemServices::default()
        };
        let rows = controls(
            AudioInputs {
                state: audio(Endpoint::default(), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &services,
            Vec::new(),
            BluetoothInputs::default(),
        );

        // Addressed by identity rather than by position: an empty-state card sits between the
        // two switches when nothing is in range, and a test that counted rows would call that a
        // regression instead of the row it is.
        let press = |id: ControlId| {
            rows.iter()
                .find(|row| row.id == id)
                .expect("the capability contributes a row")
                .press_intent(None)
        };
        assert_eq!(
            press(ControlId::Wireless),
            Some(ControlIntent::SetWireless(false))
        );
        assert_eq!(
            press(ControlId::Bluetooth),
            Some(ControlIntent::SetBluetooth(true))
        );
        // The card that says nothing was found answers nothing.
        assert_eq!(press(ControlId::WifiNetworks), None);
    }

    #[test]
    fn the_brightness_slider_sets_the_brightness() {
        let rows = controls(
            AudioInputs {
                state: audio(Endpoint::default(), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            Some(Brightness { percentage: 55 }),
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        // It used to report only, on the reasoning that writing needed a privileged helper this
        // shell does not ship. `brightnessctl` is that helper, and spawning it is the same thing
        // this shell already does for audio and for the wallpaper.
        assert_eq!(
            rows[0].slide_intent(80),
            Some(ControlIntent::SetBrightness { percent: 80 })
        );
    }

    fn device(name: &str, description: &str, is_default: bool) -> Device {
        Device {
            name: name.into(),
            description: description.into(),
            is_default,
        }
    }

    #[test]
    fn one_device_is_no_choice_and_gets_no_list() {
        // A machine with a single sound card gains nothing from a list of one.
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: vec![device("only", "Only Card", true)],
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        assert!(
            !rows
                .iter()
                .any(|row| matches!(row.kind, ControlKind::Devices { .. }))
        );
    }

    #[test]
    fn a_device_list_sits_under_the_level_it_belongs_to() {
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: vec![
                    device("a", "Speakers", true),
                    device("b", "Headphones", false),
                ],
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        // Switching output and setting its volume are one place rather than two.
        let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
        assert_eq!(ids, vec![ControlId::OutputVolume, ControlId::OutputDevice]);
    }

    #[test]
    fn selecting_a_device_sends_its_internal_name_not_its_label() {
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: vec![
                    device("alsa_output.builtin", "Speakers", true),
                    device("alsa_output.usb", "Headphones", false),
                ],
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        // The sound server addresses a device by its internal name; the description is only ever
        // for the user.
        assert_eq!(
            rows[1].press_intent(Some(1)),
            Some(ControlIntent::SetDefaultDevice {
                direction: Direction::Output,
                name: "alsa_output.usb".into()
            })
        );
    }

    #[test]
    fn selecting_the_device_already_in_use_asks_for_nothing() {
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: vec![
                    device("a", "Speakers", true),
                    device("b", "Headphones", false),
                ],
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        // A write with no effect would still cost the read-back and the redraw that follow it.
        assert_eq!(rows[1].press_intent(Some(0)), None);
    }

    #[test]
    fn an_input_list_names_the_input_direction() {
        let rows = controls(
            AudioInputs {
                state: audio(Endpoint::default(), live(80, false)),
                outputs: Vec::new(),
                inputs: vec![
                    device("a", "Built-in Mic", true),
                    device("b", "USB Mic", false),
                ],
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        assert_eq!(
            rows[1].press_intent(Some(1)),
            Some(ControlIntent::SetDefaultDevice {
                direction: Direction::Input,
                name: "b".into()
            })
        );
    }

    #[test]
    fn a_volume_slide_names_its_own_direction() {
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), live(80, false)),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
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
            AudioInputs {
                state: audio(Endpoint::default(), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &services,
            Vec::new(),
            BluetoothInputs::default(),
        );

        assert_eq!(
            rows[0].press_intent(Some(2)),
            Some(ControlIntent::SetPowerProfile(PowerProfile::Performance))
        );
        // An option that does not exist resolves to nothing rather than the nearest one.
        assert_eq!(rows[0].press_intent(Some(9)), None);
    }

    fn stream(id: u32, name: &str, volume: u8, muted: bool) -> Stream {
        Stream {
            id,
            name: name.into(),
            volume,
            muted,
        }
    }

    #[test]
    fn every_playing_application_gets_its_own_row() {
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: vec![stream(1, "Firefox", 56, false), stream(2, "mpv", 100, true)],
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].label, "Firefox");
        assert_eq!(rows[2].label, "mpv");
        assert_eq!(
            rows[2].kind,
            ControlKind::Slider {
                value: 100,
                muted: true
            }
        );
    }

    #[test]
    fn two_streams_of_one_application_move_independently() {
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: // Firefox opens one per tab playing audio.
            vec![
                stream(10, "Firefox", 56, false),
                stream(11, "Firefox", 100, false),
            ],
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        // Addressed by stream id, never by name — moving both because they share one is exactly
        // what a mixer exists to avoid.
        assert_eq!(
            rows[1].slide_intent(30),
            Some(ControlIntent::SetStreamVolume {
                id: 10,
                percent: 30
            })
        );
        assert_eq!(
            rows[2].slide_intent(30),
            Some(ControlIntent::SetStreamVolume {
                id: 11,
                percent: 30
            })
        );
        assert_ne!(rows[1].id, rows[2].id);
    }

    #[test]
    fn a_streams_glyph_mutes_only_that_stream() {
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: vec![stream(7, "mpv", 80, false)],
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        assert_eq!(
            rows[1].press_intent(None),
            Some(ControlIntent::ToggleStreamMute { id: 7 })
        );
    }

    #[test]
    fn a_silent_session_adds_no_rows() {
        let rows = controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        );

        // Nothing playing means nothing to mix, not an empty section announcing itself.
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, ControlId::OutputVolume);
    }

    fn wifi(ssid: &str, strength: u8, secured: bool, active: bool) -> Network {
        Network {
            enterprise: false,
            ssid: ssid.into(),
            strength,
            secured,
            active,
        }
    }

    #[test]
    fn networks_are_only_offered_while_the_radio_is_on() {
        let off = SystemServices {
            wireless_enabled: Some(false),
            ..SystemServices::default()
        };

        let rows = controls(
            AudioInputs {
                state: audio(Endpoint::default(), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &off,
            vec![wifi("Home", 80, true, false)],
            BluetoothInputs::default(),
        );

        // A list beside a radio that is off would be showing what cannot be joined.
        assert!(!rows.iter().any(|row| row.id == ControlId::WifiNetworks));
    }

    #[test]
    fn a_network_row_carries_its_strength_and_whether_it_needs_a_key() {
        let on = SystemServices {
            wireless_enabled: Some(true),
            ..SystemServices::default()
        };

        let rows = controls(
            AudioInputs {
                state: audio(Endpoint::default(), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &on,
            vec![wifi("Home", 80, true, true), wifi("Cafe", 40, false, false)],
            BluetoothInputs::default(),
        );

        let row = rows
            .iter()
            .find(|row| row.id == ControlId::WifiNetworks)
            .expect("a network list");
        let ControlKind::Devices { options } = &row.kind else {
            unreachable!()
        };
        assert!(options[0].description.contains("Home"));
        assert!(options[0].description.contains("80%"));
        assert!(options[0].is_default);
        // The open network carries no lock.
        assert!(!options[1].description.contains('\u{f023}'));
    }

    #[test]
    fn joining_sends_the_name_and_never_the_label() {
        let on = SystemServices {
            wireless_enabled: Some(true),
            ..SystemServices::default()
        };
        let rows = controls(
            AudioInputs {
                state: audio(Endpoint::default(), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &on,
            vec![wifi("Home", 80, true, true), wifi("Cafe", 40, false, false)],
            BluetoothInputs::default(),
        );
        let row = rows
            .iter()
            .find(|row| row.id == ControlId::WifiNetworks)
            .expect("a network list");

        assert_eq!(
            row.press_intent(Some(1)),
            Some(ControlIntent::JoinNetwork {
                ssid: "Cafe".to_owned()
            })
        );
        // Re-joining what is already connected would drop the link to rebuild the same one.
        assert_eq!(row.press_intent(Some(0)), None);
    }

    #[test]
    fn the_network_being_asked_about_is_named() {
        // "Password required" alone would not say which of the networks in range is asking.
        let row = secret_control("Cafe Wifi", "");

        assert!(row.label.contains("Cafe Wifi"));
    }

    fn wired(carrier: bool, state: LinkState, address: Option<&str>) -> NetworkDevice {
        NetworkDevice {
            adapter: Adapter::Wired,
            interface: "enp6s0".into(),
            address: address.map(str::to_owned),
            state,
            carrier,
        }
    }

    #[test]
    fn an_adapter_is_named_the_way_the_rest_of_the_machine_names_it() {
        // `ip`, `nmcli` and every log call it this. A friendlier label here would make the panel
        // the only place that disagrees, which is the opposite of useful while debugging.
        let row = adapter_control(&wired(true, LinkState::Connected, Some("192.168.1.12")));

        assert_eq!(row.label, "enp6s0");
    }

    #[test]
    fn an_unplugged_cable_says_so_rather_than_saying_not_connected() {
        // Two different situations, and only one of them is something the user can fix by
        // standing up.
        let row = adapter_control(&wired(false, LinkState::Disconnected, None));

        let ControlKind::Info { state, .. } = row.kind else {
            panic!("an adapter must draw as an info row");
        };
        assert_eq!(state, "Cable unplugged");
    }

    #[test]
    fn the_ethernet_card_reads_as_a_card_and_shares_the_adapters_sentence() {
        let unplugged = ethernet_control(&wired(false, LinkState::Disconnected, None));
        let up = ethernet_control(&wired(true, LinkState::Connected, Some("192.168.0.10")));

        // Named for what it is rather than for what the kernel calls it: a tile beside "Wi-Fi"
        // saying `enp6s0` would be answering a different question from the one next to it.
        assert_eq!(unplugged.label, "Ethernet");
        assert!(unplugged.is_compact());

        let ControlKind::Info { state, healthy, .. } = unplugged.kind else {
            panic!("the card reports rather than switches");
        };
        assert_eq!(state, "Cable unplugged");
        assert!(!healthy);

        let ControlKind::Info { state, healthy, .. } = up.kind else {
            panic!("the card reports rather than switches");
        };
        assert_eq!(state, LinkState::Connected.label());
        assert!(healthy);

        // The card and the diagnostics row below it say the same thing about the same cable.
        // Two sentences for one fact is one of them waiting to go stale.
        let ControlKind::Info {
            state: row_state, ..
        } = adapter_control(&wired(false, LinkState::Disconnected, None)).kind
        else {
            panic!("an adapter draws as an info row");
        };
        assert_eq!(row_state, "Cable unplugged");
    }

    #[test]
    fn a_wireless_adapter_never_reports_a_cable() {
        // It has none, so a cable in the sentence would be describing hardware that does not
        // exist on that adapter at all.
        let row = adapter_control(&NetworkDevice {
            adapter: Adapter::Wireless,
            interface: "wlo1".into(),
            address: None,
            state: LinkState::Disconnected,
            carrier: true,
        });

        let ControlKind::Info { state, .. } = row.kind else {
            panic!("an adapter must draw as an info row");
        };
        assert_eq!(state, "Not connected");
    }

    #[test]
    fn a_connected_adapter_shows_the_address_it_answers_on() {
        let row = adapter_control(&wired(true, LinkState::Connected, Some("192.168.1.12")));

        let ControlKind::Info {
            detail, healthy, ..
        } = row.kind
        else {
            panic!("an adapter must draw as an info row");
        };
        assert_eq!(detail.as_deref(), Some("192.168.1.12"));
        assert!(healthy);
    }

    #[test]
    fn an_adapter_with_no_address_says_nothing_rather_than_saying_none() {
        // Ordinary for a present, idle adapter. A placeholder would read as a fault.
        let row = adapter_control(&wired(true, LinkState::Disconnected, None));

        let ControlKind::Info { detail, .. } = row.kind else {
            panic!("an adapter must draw as an info row");
        };
        assert!(detail.is_none());
    }

    fn radio(powered: bool, discoverable: bool) -> AdapterInfo {
        AdapterInfo {
            name: "diobyos".into(),
            powered,
            discoverable,
            discovering: false,
        }
    }

    #[test]
    fn a_discoverable_adapter_says_so() {
        // It is the state where anything nearby can see this machine, and it is meant to last a
        // minute rather than a session.
        let row = bluetooth_adapter_control(&radio(true, true), 0);

        let ControlKind::Info { state, .. } = row.kind else {
            panic!("the adapter must draw as an info row");
        };
        assert_eq!(state, "Discoverable");
    }

    #[test]
    fn an_adapter_that_is_off_is_not_healthy_however_it_is_configured() {
        // Discoverable is stored on the adapter and survives being powered down, so it must not
        // outrank being off.
        let row = bluetooth_adapter_control(&radio(false, true), 0);

        let ControlKind::Info { state, healthy, .. } = row.kind else {
            panic!("the adapter must draw as an info row");
        };
        assert_eq!(state, "Off");
        assert!(!healthy);
    }

    #[test]
    fn the_connected_count_reads_as_a_sentence_rather_than_a_number() {
        assert!(matches!(
            bluetooth_adapter_control(&radio(true, false), 0).kind,
            ControlKind::Info { detail: None, .. }
        ));
        for (connected, expected) in [(1, "1 device connected"), (3, "3 devices connected")] {
            let ControlKind::Info { detail, .. } =
                bluetooth_adapter_control(&radio(true, false), connected).kind
            else {
                panic!("the adapter must draw as an info row");
            };
            assert_eq!(detail.as_deref(), Some(expected));
        }
    }

    #[test]
    fn an_info_row_has_nothing_to_press() {
        // It reports. A press that did something would be a control the user did not ask for.
        let row = adapter_control(&wired(true, LinkState::Connected, Some("10.0.0.2")));

        assert!(row.press_intent(None).is_none());
        assert!(row.press_intent(Some(0)).is_none());
        assert!(row.slide_intent(50).is_none());
    }

    fn profile(name: &str, active: bool) -> Profile {
        Profile {
            name: name.into(),
            path: format!("/settings/{name}"),
            active,
        }
    }

    #[test]
    fn one_profile_is_not_a_choice_and_gets_no_row() {
        // A list of alternatives with no alternative in it only restates what the adapter row
        // above it already said.
        assert!(wired_profiles_control(&[]).is_none());
        assert!(wired_profiles_control(&[profile("Home", true)]).is_none());
    }

    #[test]
    fn several_profiles_become_one_selectable_list() {
        let row = wired_profiles_control(&[profile("Home", true), profile("Office", false)])
            .expect("two profiles are a choice");

        let ControlKind::Devices { options } = &row.kind else {
            panic!("profiles must draw as a device list");
        };
        assert_eq!(options.len(), 2);
        assert!(options[0].is_default);
        assert!(!options[1].is_default);
    }

    #[test]
    fn pressing_the_applied_profile_takes_it_down() {
        // The only way to get a machine off a profile without picking another one.
        let row = wired_profiles_control(&[profile("Home", true), profile("Office", false)])
            .expect("two profiles are a choice");

        assert_eq!(
            row.press_intent(Some(0)),
            Some(ControlIntent::UseWiredProfile {
                path: "/settings/Home".into(),
                active: true,
            })
        );
        assert_eq!(
            row.press_intent(Some(1)),
            Some(ControlIntent::UseWiredProfile {
                path: "/settings/Office".into(),
                active: false,
            })
        );
    }

    #[test]
    fn a_profile_is_addressed_by_its_object_and_never_by_its_name() {
        // Two profiles can share a name; the object path is what NetworkManager acts on.
        let row = wired_profiles_control(&[profile("Home", true), profile("Home", false)])
            .expect("two profiles are a choice");

        let Some(ControlIntent::UseWiredProfile { path, .. }) = row.press_intent(Some(1)) else {
            panic!("pressing a profile must address one");
        };
        assert!(path.starts_with('/'));
    }

    fn row(id: ControlId) -> Control {
        Control {
            id,
            section: None,
            glyph: "",
            label: "row".into(),
            kind: ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            },
        }
    }

    #[test]
    fn a_closed_section_hides_its_list_and_marks_the_row_above_it() {
        let rows = sectioned(
            vec![row(ControlId::Wireless), row(ControlId::WifiNetworks)],
            None,
        );

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].section, Some(Section::Wifi));
    }

    #[test]
    fn an_open_section_shows_its_list() {
        let rows = sectioned(
            vec![row(ControlId::Wireless), row(ControlId::WifiNetworks)],
            Some(Section::Wifi),
        );

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].id, ControlId::WifiNetworks);
    }

    #[test]
    fn a_row_whose_list_is_absent_gets_no_control_to_open_it() {
        // The radio is off, so there is nothing to show. A chevron would be telling the user
        // there is more when there is not.
        let rows = sectioned(vec![row(ControlId::Wireless)], None);

        assert_eq!(rows.len(), 1);
        assert!(rows[0].section.is_none());
    }

    #[test]
    fn opening_one_section_leaves_every_other_one_closed() {
        // Two long lists open at once is the panel this exists to prevent.
        let rows = sectioned(
            vec![
                row(ControlId::Wireless),
                row(ControlId::WifiNetworks),
                row(ControlId::Bluetooth),
                row(ControlId::BluetoothDevices),
            ],
            Some(Section::Wifi),
        );

        let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
        assert_eq!(
            ids,
            vec![
                ControlId::Wireless,
                ControlId::WifiNetworks,
                ControlId::Bluetooth
            ]
        );
        // Both rows still say they head something, so both keep their control.
        assert_eq!(rows[0].section, Some(Section::Wifi));
        assert_eq!(rows[2].section, Some(Section::Bluetooth));
    }

    #[test]
    fn nothing_outside_a_section_is_touched() {
        // The panel is mostly rows that hide nothing, and this pass must leave them alone.
        let rows = sectioned(
            vec![row(ControlId::Brightness), row(ControlId::PowerProfile)],
            Some(Section::Wifi),
        );

        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.section.is_none()));
    }

    fn devices(entries: &[(&str, bool, bool)]) -> Control {
        Control {
            id: ControlId::BluetoothDevices,
            section: None,
            glyph: "",
            label: "Devices".into(),
            kind: ControlKind::Devices {
                options: entries
                    .iter()
                    .map(|(name, paired, connected)| {
                        DeviceOption::from(BluetoothDevice {
                            path: format!("/org/bluez/hci0/dev_{name}"),
                            name: (*name).to_owned(),
                            paired: *paired,
                            connected: *connected,
                        })
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn only_a_remembered_device_offers_to_be_forgotten() {
        // An unpaired device in range has no pairing to remove, so a control offering to remove
        // one would be offering nothing.
        let row = devices(&[("known", true, false), ("stranger", false, false)]);

        assert!(row.remove_intent(0).is_some());
        assert!(row.remove_intent(1).is_none());
    }

    #[test]
    fn forgetting_a_device_is_never_the_same_as_using_it() {
        // Two controls on one entry, and one of them deletes a pairing. Folding them together
        // would make the difference a matter of which number arrived.
        let row = devices(&[("known", true, true)]);

        assert_eq!(
            row.remove_intent(0),
            Some(ControlIntent::ForgetBluetoothDevice {
                path: "/org/bluez/hci0/dev_known".into()
            })
        );
        assert_eq!(
            row.press_intent(Some(0)),
            Some(ControlIntent::UseBluetoothDevice {
                path: "/org/bluez/hci0/dev_known".into()
            })
        );
    }

    #[test]
    fn nothing_but_a_bluetooth_device_can_be_removed() {
        // A sound card is not something a shell gets to delete, and a network in range is not
        // something it can make go away.
        let network = Control {
            id: ControlId::WifiNetworks,
            section: None,
            glyph: "",
            label: "Networks".into(),
            kind: ControlKind::Devices {
                options: vec![DeviceOption::from(Network {
                    enterprise: false,
                    ssid: "Home".into(),
                    strength: 70,
                    secured: true,
                    active: false,
                })],
            },
        };

        assert!(network.remove_intent(0).is_none());
    }

    #[test]
    fn an_entry_that_is_not_there_removes_nothing() {
        // A list can shorten between the frame that drew it and the press that lands on it.
        let row = devices(&[("known", true, false)]);

        assert!(row.remove_intent(9).is_none());
    }

    #[test]
    fn the_wifi_card_says_which_network_it_joined() {
        use crate::platform::system_services::Link;

        // The network is the fact somebody opening this panel is usually checking. "Enabled" is
        // true of a radio that has associated with nothing at all.
        assert_eq!(
            wireless_state(
                true,
                Some(&Link::Wireless {
                    ssid: Some("cocina".to_owned()),
                    strength: 72,
                })
            ),
            "cocina"
        );
        // A hidden network is still joined; only its name is missing.
        assert_eq!(
            wireless_state(
                true,
                Some(&Link::Wireless {
                    ssid: None,
                    strength: 40,
                })
            ),
            "Connected"
        );
        // On, but associated with nothing — which is not the same as off, and reads differently.
        assert_eq!(wireless_state(true, None), "Not connected");
        // Carried by the cable: the radio is on and has joined nothing.
        assert_eq!(wireless_state(true, Some(&Link::Wired)), "Not connected");
        assert_eq!(wireless_state(false, None), "Disabled");
    }

    #[test]
    fn scanning_is_a_control_rather_than_something_the_shell_decides() {
        // It keeps the radio busy and costs power, so it is off until asked.
        let services = SystemServices {
            bluetooth: Some(BluetoothState::Powered),
            bluetooth_connected: 0,
            ..SystemServices::default()
        };
        let rows = controls(
            AudioInputs::default(),
            None,
            &services,
            Vec::new(),
            BluetoothInputs::default(),
        );

        let scan = rows
            .iter()
            .find(|row| row.id == ControlId::BluetoothScan)
            .expect("a powered radio offers to scan");
        // Scanning says what it is doing, not whether it is permitted: "Idle" and "Scanning"
        // are the two things a radio search can be, and neither of them is "Disabled".
        assert_eq!(
            scan.kind,
            ControlKind::Switch {
                on: false,
                state: "Idle".into()
            }
        );
        assert_eq!(
            scan.press_intent(None),
            Some(ControlIntent::SetBluetoothScanning(true))
        );
    }

    #[test]
    fn a_radio_that_is_off_does_not_offer_to_scan() {
        // There is nothing to scan with.
        let services = SystemServices {
            bluetooth: Some(BluetoothState::Off),
            bluetooth_connected: 0,
            ..SystemServices::default()
        };
        let rows = controls(
            AudioInputs::default(),
            None,
            &services,
            Vec::new(),
            BluetoothInputs::default(),
        );

        assert!(!rows.iter().any(|row| row.id == ControlId::BluetoothScan));
    }

    #[test]
    fn the_scan_switch_is_hidden_with_the_devices_it_fills() {
        // A control for finding devices belongs with the devices, not above a fold where it
        // reads as a second power switch.
        let rows = sectioned(
            vec![
                row(ControlId::Bluetooth),
                row(ControlId::BluetoothScan),
                row(ControlId::BluetoothDevices),
            ],
            None,
        );

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].section, Some(Section::Bluetooth));
    }

    #[test]
    fn an_account_asks_for_two_things() {
        // A name authenticates nobody without a secret, and a secret has nothing to
        // authenticate without a name.
        let row = enterprise_control("Campus", "student", "\u{2022}\u{2022}\u{2022}");

        let ControlKind::Prompt {
            detail, secondary, ..
        } = &row.kind
        else {
            panic!("an account request must draw as a prompt");
        };
        assert_eq!(detail.as_deref(), Some("student"));
        assert_eq!(secondary.as_deref(), Some("\u{2022}\u{2022}\u{2022}"));
    }

    #[test]
    fn an_account_row_places_its_fields_and_does_not_rewrite_them() {
        // Whether a field is masked and where its caret sits are facts about the field being
        // edited. Deciding either here would decide it for a field this cannot see.
        let row = enterprise_control("Campus", "typed\u{2502}", "secret");

        let ControlKind::Prompt { detail, .. } = &row.kind else {
            panic!("an account request must draw as a prompt");
        };
        assert_eq!(detail.as_deref(), Some("typed\u{2502}"));
        assert!(row.label.contains("Campus"));
    }

    #[test]
    fn pressing_an_account_prompt_answers_only_it() {
        let row = enterprise_control("Campus", "student", "hunter2");

        assert_eq!(
            row.press_intent(Some(0)),
            Some(ControlIntent::AnswerEnterprise { accept: true })
        );
        assert_eq!(
            row.press_intent(Some(1)),
            Some(ControlIntent::AnswerEnterprise { accept: false })
        );
    }
}
