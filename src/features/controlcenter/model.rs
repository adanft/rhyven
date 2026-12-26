//! What the control center shows and what a press on it means.
//!
//! The panel is a set of quick controls, not a settings application. Every row here answers a
//! question the user asks often — how loud, how bright, is the radio on — and each maps to one
//! daemon call. Device lists, pairing, and joining a network are deliberately absent: they need
//! flows with their own failure modes, and a quick control that could half-fail would be worse
//! than not offering it.

use crate::platform::apps::AppEntry;
use crate::platform::audio::{AudioState, Device, Direction, Stream};
use crate::platform::backlight::Brightness;
use crate::platform::bluetooth::{AdapterInfo, Device as BluetoothDevice};
#[cfg(test)]
use crate::platform::network_devices::LinkState;
use crate::platform::network_devices::{Adapter, NetworkDevice, Profile};
#[cfg(test)]
use crate::platform::system_services::PowerProfile;
use crate::platform::system_services::{BluetoothState, SystemServices, WirelessConnection};
use crate::platform::wifi::Network;
use crate::shared::ui::glyph::{
    BLUETOOTH, BLUETOOTH_CONNECTED, BLUETOOTH_OFF, MICROPHONE, MICROPHONE_MUTED, WIFI_CONNECTED,
    WIFI_IDLE, WIFI_OFF,
};
use crate::shared::ui::volume;

/// A control the panel can offer, in the order they are laid out.
///
/// Sliders come before switches because a level is what people reach for most, and the power
/// profile sits last because it is the one choice that is not a simple on/off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlId {
    /// A muted line naming the stretch of detail under it, as the reference heads its expanded
    /// sections. It carries its text so two headings are two different rows.
    Heading(&'static str),
    OutputVolume,
    InputVolume,
    Brightness,
    /// The device sound is going to right now, as a card. It names what is in use and heads the
    /// list of what it could be switched to — the level above is a different question, and a
    /// panel that made one control answer both had nowhere to say which device it meant.
    Output,
    Input,
    /// The master output level again, inside the output section — the reference shows the same
    /// level in both places, and a section about sound that hid its own volume would send the
    /// hand back up to the top.
    OutputLevel,
    /// The empty card where the playback streams would be.
    Streams,
    /// The list of devices one direction can be switched between.
    OutputDevice,
    InputDevice,
    /// One application's own playback level, keyed by the stream it addresses.
    Stream(u32),
    Wireless,
    /// The networks in range, when the radio is on.
    WifiNetworks,
    /// Refreshes the available network list; disabled while a bounded scan is active.
    WifiScan,
    Bluetooth,
    /// Whether the adapter is scanning, which is what makes an unpaired device appear at all.
    BluetoothScan,
    /// The devices the adapter knows about, when it is on.
    BluetoothDevices,
    /// A network asking for its password. The same row shape, a different question.
    Secret,
    /// A network asking for an account, which is a name and a secret rather than one field.
    Enterprise,
    /// One adapter, reported rather than controlled. Retained for legacy accordion unit tests.
    #[cfg(test)]
    Adapter(Adapter),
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
    /// A muted line of text and nothing else: no card, no control, no press.
    Heading,
    /// A level from 0 to 100, with a mute state that is not the same as zero.
    Slider {
        value: u8,
        muted: bool,
        /// The program this level belongs to, when it belongs to a program rather than to a
        /// device.
        ///
        /// Present only on the per-application rows. A device level is a mark and a track — the
        /// name of the thing is the section it sits in — where an application's level has to say
        /// which application, because there may be five of them and two may be the same browser.
        app: Option<AppStream>,
    },
    Switch {
        on: bool,
        /// What the card says under its name. Supplied rather than derived from `on`, because
        /// "on" is the least interesting true thing a radio can say about itself: the network it
        /// joined and the reason it cannot join one are both more use than the word "Enabled".
        state: String,
    },
    /// Looking for what is out there, drawn on the heading of the list it fills rather than as a
    /// card of its own — the same shape for either radio, because it is the same errand.
    ///
    /// A press always means something, in both radios, in either state — what it means is what
    /// differs. A Bluetooth scan runs until it is turned off, so pressing it again turns it off.
    /// A Wi-Fi scan is a burst NetworkManager ends on its own and offers no way to stop, so
    /// pressing it again asks for another; the daemon rate-limits that itself, which is the one
    /// place that rule belongs.
    Scan { busy: bool },
    /// A list of devices, one of them the current default.
    ///
    /// The labels are long — a device is called "AD107 High Definition Audio Controller Digital
    /// Stereo (HDMI)" — so they stack rather than sitting side by side.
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
        /// The trailing word: connected, not connected, unavailable — or, on a card that names
        /// a device, the level it is running at. Owned because a level is a number the row has
        /// to spell out, and a word borrowed from a table could only ever say it to the nearest
        /// ten percent.
        state: String,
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
        /// Whether accepting would send anything at all. False while a field the answer needs is
        /// still empty, which is the same condition the answer itself already refuses on.
        ///
        /// Carried on the row rather than left to the caller, for the reason `WifiScan` carries
        /// `busy`: what refuses a press has to be drawn refusing it, and only the row knows.
        ready: bool,
        /// Whether an answer to the last press is still out.
        ///
        /// Kept beside `ready` rather than folded into it, though it is one of the things that
        /// clears it: an empty field and an attempt in flight both refuse the press, and only the
        /// second of them is working. A surface that could only ask whether the press is refused
        /// would have to say the same thing about both.
        busy: bool,
        /// Whether the secret band offers to unmask itself, and whether it is unmasked right now.
        /// Absent on a question that offers no such control — a code exists to be read, and an
        /// account's name was never masked.
        reveal: Option<bool>,
    },
}

/// What a per-application level knows about the program it belongs to.
///
/// Both parts are optional and neither changes the row's shape: the icon slot and the name line
/// are reserved whether or not either is filled. A row that shrank when a program named nothing
/// would leave the mixer's rows at two different heights for a reason nobody can see.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AppStream {
    /// What the program is playing, written beside its name — a track, a tab, a call.
    ///
    /// Dropped when it only repeats the program's own name: "mpv · mpv" is a line spent saying
    /// nothing, and the name then takes the whole width instead.
    pub subtitle: Option<String>,
    /// The picture at the row's leading edge, when the desktop database could name one.
    pub icon: Option<AppIcon>,
}

/// The picture a per-application level draws, named the way the icon cache asks for one.
///
/// Two names rather than one because that is what a bitmap slot is keyed by: the entry it came
/// from, and the icon that entry nominates. The entry is empty when the icon was taken from the
/// sound server's own property instead of from a desktop file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppIcon {
    pub desktop_entry: String,
    pub icon_name: String,
}

/// Names the icon each per-application level draws, from the installed desktop entries.
///
/// A second pass over rows that [`controls`] has already built, rather than an argument to it.
/// The rows are what the sound server said; the icon is what the desktop database says, and only
/// the runtime has read that — `controls` is pure and every one of its tests would otherwise have
/// to scan the filesystem to build a slider.
pub(crate) fn attach_stream_icons(controls: &mut [Control], streams: &[Stream], apps: &[AppEntry]) {
    for control in controls {
        let ControlId::Stream(id) = control.id else {
            continue;
        };
        let ControlKind::Slider { app: Some(app), .. } = &mut control.kind else {
            continue;
        };
        let Some(stream) = streams.iter().find(|stream| stream.id == id) else {
            continue;
        };
        app.icon = stream_icon(stream, apps);
    }
}

/// The picture one stream should wear, best guess first.
///
/// A stream names itself up to four ways and not one of them is dependable alone: `application.id`
/// is absent more often than not, `application.process.binary` is `electron` for half a desktop,
/// and `application.icon_name` is Chromium's for the other half. So the desktop database is asked
/// first — an entry that matches is the one thing here that knows what the program's icon is
/// actually called — and the stream's own nomination is kept only as the last answer.
fn stream_icon(stream: &Stream, apps: &[AppEntry]) -> Option<AppIcon> {
    let matched = apps
        .iter()
        .find(|app| {
            stream
                .app_id
                .as_deref()
                .is_some_and(|id| entry_key(&app.id) == key(id))
        })
        .or_else(|| {
            apps.iter().find(|app| {
                stream
                    .binary
                    .as_deref()
                    .is_some_and(|binary| entry_key(&app.id) == key(binary))
            })
        })
        .or_else(|| {
            apps.iter()
                .find(|app| key(&app.name) == key(&stream.name) && !stream.name.is_empty())
        });
    if let Some(icon) = matched.and_then(|app| app.icon.as_ref()) {
        return Some(AppIcon {
            desktop_entry: matched.map_or_else(String::new, |app| app.id.clone()),
            icon_name: icon.clone(),
        });
    }
    // Nothing in the database answered, so what is left are the names the stream carried. A
    // nomination that names the program comes first, then the executable, and a nomination that
    // only names a category comes last — behind the executable it was hiding, and still ahead of
    // drawing nothing.
    stream
        .icon_name
        .clone()
        .filter(|name| !is_category_icon(name))
        .or_else(|| stream.binary.clone())
        .or_else(|| stream.icon_name.clone())
        .map(|icon_name| AppIcon {
            desktop_entry: String::new(),
            icon_name,
        })
}

/// Whether a nominated icon names a shelf rather than what is on it.
///
/// The icon naming specification reserves `applications-` for categories — the picture a menu
/// heading wears, not one of the entries under it — and keeps two more names for "a program,
/// unspecified". A toolkit that nominates one of these has said what kind of thing is playing and
/// not what is playing: SDL offers `applications-games` for every game ever built on it, which is
/// the one answer that is equally true of all of them and useful about none.
///
/// So it loses to the executable, which is the name the kernel supplied rather than one the
/// program chose. It does not lose to nothing: a shelf is still a picture, and the slot is there
/// either way.
///
/// The ordering is by what a name means and not by whether a theme happens to define it, because
/// this function reads no filesystem and the tests above would have to scan one if it did. A
/// program whose executable no theme has an icon for therefore falls to the row's own lettered
/// mark rather than to the shelf — which is the trade: an exact picture for the programs a theme
/// knows, against a lettered mark for the ones it does not.
fn is_category_icon(name: &str) -> bool {
    name.starts_with("applications-")
        || matches!(
            name,
            "application-x-executable" | "application-default-icon"
        )
}

/// One name reduced to what two spellings of the same program have in common.
fn key(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).to_lowercase()
}

/// A desktop entry's id without the suffix every one of them carries.
fn entry_key(id: &str) -> String {
    key(id.strip_suffix(".desktop").unwrap_or(id))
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
    /// The line under the name — "78%", "Paired · Disconnected", "Active". Absent when the
    /// name is the whole story, and the row centers it.
    pub meta: Option<String>,
    /// Which trailing word the row offers, spelled as the reference spells it.
    pub action: RowAction,
    /// The mark drawn ahead of the name: a network's signal arc, a device's own kind, the
    /// speaker of an audio endpoint. Absent for a row whose name needs no picture.
    pub glyph: Option<&'static str>,
    /// Whether the row wears the lock — a secured network. The lock says it so the meta line
    /// does not have to: its absence is what "open" looks like.
    pub locked: bool,
}

/// The pair of words a row's trailing action speaks, one per thing a row can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowAction {
    /// "Use" / "Active": picking the device sound goes to or comes from.
    Pick,
    /// "Enable" / "Disable": switching a profile.
    Switch,
    /// "Connect" / "Disconnect" — or "Pair", for a device the adapter does not know yet.
    Link { pair: bool },
    /// An interaction is in flight for this row.
    Busy,
}

/// The mark a device's kind draws ahead of its name — BlueZ's own decoding of the device
/// class, translated to this shell's symbols, with the plain Bluetooth mark for everything
/// BlueZ could not place.
fn bluetooth_kind_glyph(icon: Option<&str>) -> &'static str {
    match icon {
        Some("audio-headset") => "\u{f02ce}",
        Some("audio-headphones") => "\u{f02cb}",
        Some("input-mouse") => "\u{f037d}",
        Some("input-keyboard") => "\u{f030c}",
        Some("phone") => "\u{f011c}",
        Some("computer") => "\u{f0322}",
        Some("video-display") => "\u{f0379}",
        Some("input-gaming") => "\u{f0296}",
        Some("watch") => "\u{f0597}",
        Some("audio-card" | "audio-speaker" | "multimedia-player") => "\u{f04c3}",
        _ => BLUETOOTH,
    }
}

impl From<BluetoothDevice> for DeviceOption {
    /// A device becomes a row led by its own kind, with its state as the line under its name in
    /// the reference's own words — and its battery ahead of them, for the devices that report
    /// one, because a headset about to die is the fact its row most needs to say.
    fn from(device: BluetoothDevice) -> Self {
        let state = if device.connected {
            "Connected"
        } else if device.paired {
            "Paired · Disconnected"
        } else {
            "Available"
        };
        let meta = match device.battery {
            Some(percent) => format!("{percent}% · {state}"),
            None => state.to_owned(),
        };
        Self {
            description: device.name,
            meta: Some(meta),
            // Only what the adapter remembers. An unpaired device in range has no pairing to
            // remove, and a control offering to remove one would be offering nothing.
            removable: device.paired,
            action: RowAction::Link {
                pair: !device.paired && !device.connected,
            },
            glyph: Some(bluetooth_kind_glyph(device.icon.as_deref())),
            name: device.path,
            is_default: device.connected,
            locked: false,
        }
    }
}

impl From<Network> for DeviceOption {
    /// A network becomes a row led by its own signal arc, exactly as the reference draws it:
    /// the arc says how strong, the lock says secured, and the line under the name keeps only
    /// the number. An open network needs no word — the lock's absence already says it.
    fn from(network: Network) -> Self {
        Self {
            description: network.ssid.clone(),
            meta: Some(format!("{}%", network.strength)),
            // Exactly the reference's rule: only a saved network that is not in use offers to
            // be forgotten — dropping the one carrying traffic is a different button.
            removable: network.known && !network.active,
            name: network.ssid,
            is_default: network.active,
            action: RowAction::Link { pair: false },
            glyph: Some(wifi_signal_glyph(network.strength)),
            locked: network.secured,
        }
    }
}

impl From<Device> for DeviceOption {
    fn from(device: Device) -> Self {
        Self {
            name: device.name,
            description: device.description,
            meta: None,
            is_default: device.is_default,
            removable: false,
            action: RowAction::Pick,
            glyph: None,
            locked: false,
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
                | ControlId::Brightness
                | ControlId::Wireless
                | ControlId::Bluetooth
                | ControlId::Ethernet
                | ControlId::Output
                | ControlId::Input
        )
    }

    /// Whether this control can reach the machine at all.
    ///
    /// Drawn is not the same as answerable. The brightness slider is drawn on every machine, dimmed
    /// where there is no backlight, so the level line keeps its two-to-a-row shape — and `muted` is
    /// what dims it, since a backlight has no mute of its own. A control that cannot act must not
    /// answer a press or a drag and must not take the pointer, the rule the busy rescan control and
    /// the empty answer button already follow.
    pub(crate) fn can_act(&self) -> bool {
        !matches!(
            (self.id, &self.kind),
            (
                ControlId::Brightness,
                ControlKind::Slider { muted: true, .. }
            )
        )
    }

    /// Whether this is one of the bare levels rather than a card.
    ///
    /// The two never share a line. A track beside a card is two different things pretending to
    /// be a pair, and on a machine with no backlight the level would reach across and take
    /// whichever card happened to follow it.
    pub(crate) fn is_level(&self) -> bool {
        self.is_compact() && matches!(self.kind, ControlKind::Slider { .. })
    }
}

/// Walks the controls, pairing the compact ones two to a line.
///
/// Yields `(index, column, of)` — where a control sits and how many share its line — so the
/// layout, the hit test and the scene all derive a position from one pass instead of three that
/// could disagree about which line something is on.
/// Zero-allocation iterator yielding `(control_index, column, columns_in_line)` for `controls`.
pub(crate) struct LineIter<'a> {
    controls: &'a [Control],
    index: usize,
    pending_second: Option<usize>,
}

impl Iterator for LineIter<'_> {
    type Item = (usize, usize, usize);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(second) = self.pending_second.take() {
            return Some((second, 1, 2));
        }
        let index = self.index;
        let control = self.controls.get(index)?;
        if !control.is_compact() {
            self.index += 1;
            return Some((index, 0, 1));
        }
        // Paired by shape alone. It used to also demand the same `section`, which meant "both
        // outside a section" back when only a level ever headed one; now every card heads its
        // own, and that test could never be true of two of them again.
        let paired = self
            .controls
            .get(index + 1)
            .is_some_and(|next| next.is_compact() && next.is_level() == control.is_level());
        if paired {
            self.pending_second = Some(index + 1);
            self.index += 2;
        } else {
            // The odd one out keeps its half and leaves the other empty. It used to stretch, on
            // the belief that the reference spans its last tile — it does not: every card there
            // is half the panel wide whether or not anything sits beside it. And a card that
            // widens for want of a neighbour is a card that changes size for a reason that has
            // nothing to do with it: plug in a cable, a wired card appears, and the last card on
            // the panel silently becomes a different shape.
            self.index += 1;
        }
        Some((index, 0, 2))
    }
}

pub(crate) fn lines(controls: &[Control]) -> LineIter<'_> {
    LineIter {
        controls,
        index: 0,
        pending_second: None,
    }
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
    DisconnectNetwork {
        ssid: String,
    },
    /// Pair, connect, or disconnect — whichever this device is not yet.
    UseBluetoothDevice {
        path: String,
    },
    /// Bring this device's link up, whatever the adapter says about it right now.
    ///
    /// Named rather than read, because the one moment this is sent is the moment the adapter
    /// cannot be trusted to say: BlueZ raises a link to do the bonding and drops it again, so a
    /// reading taken inside that second says "connected" about a device that is about to be
    /// idle — and asking what to do from that reading answers "disconnect it".
    ConnectBluetoothDevice {
        path: String,
    },
    ToggleStreamMute {
        id: u32,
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

    /// Flips whether the open password question shows what has been typed into it. Nothing
    /// leaves the process: the mask is a fact about this panel's own field.
    RevealSecret,

    SetBluetoothScanning(bool),
    RescanWifi,
    /// Brings the wired link up or takes it down, through its saved profile.
    SetEthernet(bool),
    /// Whether anything nearby may see this machine — the state on the adapter card doubles as
    /// its own switch, as the reference has it.
    SetBluetoothDiscoverable(bool),
    /// Deletes a saved network's profile, so joining it again asks for the key.
    ForgetNetwork {
        ssid: String,
    },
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
const GLYPH_OUTPUT_DEVICE: &str = "\u{f04c3}";
const GLYPH_STREAM: &str = "\u{f0386}";
const GLYPH_BRIGHTNESS: &str = "\u{f0335}";
/// The signal in five steps, plus the radio switched off and the radio on with nothing joined.
///
/// Five, because the reference draws a network's strength as a filling arc rather than as a
/// number alone — the same five bands its bar and its list rows use.
const GLYPH_WIFI_STRENGTH: [&str; 5] = [
    "\u{f092f}",
    "\u{f091f}",
    "\u{f0922}",
    "\u{f0925}",
    "\u{f0928}",
];
/// The mark the lists of networks wear, which is about the networks rather than about the radio.
const GLYPH_WIFI_ALERT: &str = "\u{f092b}";
const GLYPH_BLUETOOTH_ADAPTER: &str = "\u{f00b3}";
/// The rescan arrow, and the spinner it becomes while a scan runs. Either radio's, because
/// looking around is the same errand whichever one is asked to do it.
pub(crate) const GLYPH_SCAN_IDLE: &str = "\u{f0453}";
pub(crate) const GLYPH_SCAN_BUSY: &str = "\u{f110}";

/// Which speaker mark a level wears.
///
/// Muted and silent collapse to the crossed-out speaker: a level nothing comes out at is not a
/// level. Everything above that is the shell's shared ramp — this panel used to run its own, two
/// speakers wide and stepping at forty, so a level the bar drew with one wave arrived here with
/// none or with two depending on which side of that it fell.
pub(crate) const fn volume_glyph(volume: u8, muted: bool) -> &'static str {
    if muted || volume == 0 {
        volume::MUTED
    } else {
        volume::ramp(volume)
    }
}

/// Which of the five signal bands a strength falls in — the reference's own thresholds.
const fn wifi_band(strength: u8) -> usize {
    if strength >= 80 {
        4
    } else if strength >= 60 {
        3
    } else if strength >= 35 {
        2
    } else if strength >= 15 {
        1
    } else {
        0
    }
}

/// The arc a signal strength draws, one glyph per band.
const fn wifi_signal_glyph(strength: u8) -> &'static str {
    GLYPH_WIFI_STRENGTH[wifi_band(strength)]
}

/// Which wireless mark the radio wears: the joined network's own signal, the empty arc of a
/// radio on with nothing joined, or off.
///
/// Read from the radio's own connection rather than from the primary one. A machine with a cable
/// in routes through the cable however good its wireless is, so a card built from the default
/// route reads a perfectly connected radio as idle for as long as the cable stays plugged in.
fn wifi_glyph(enabled: bool, wireless: Option<&WirelessConnection>) -> &'static str {
    match (enabled, wireless) {
        (false, _) => WIFI_OFF,
        (true, Some(connection)) => wifi_signal_glyph(connection.strength),
        (true, None) => WIFI_IDLE,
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
    Ethernet,
    Bluetooth,
}

/// Top-level navigation tabs in the unified Control Center's left icon rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Tab {
    #[default]
    Home,
    Ethernet,
    Wifi,
    Bluetooth,
    Microphone,
    Sound,
    Notifications,
}

impl Tab {
    pub(crate) const ALL: [Self; 7] = [
        Self::Home,
        Self::Ethernet,
        Self::Wifi,
        Self::Bluetooth,
        Self::Microphone,
        Self::Sound,
        Self::Notifications,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Ethernet => "Ethernet",
            Self::Wifi => "Wi-Fi",
            Self::Bluetooth => "Bluetooth",
            Self::Microphone => "Microphone",
            Self::Sound => "Sound",
            Self::Notifications => "Notifications",
        }
    }

    pub(crate) const fn glyph(self) -> &'static str {
        match self {
            Self::Home => "\u{f02dc}",
            Self::Ethernet => "\u{f0200}",
            Self::Wifi => WIFI_CONNECTED,
            Self::Bluetooth => BLUETOOTH,
            Self::Microphone => MICROPHONE,
            Self::Sound => volume::UP,
            Self::Notifications => "\u{f009a}",
        }
    }

    pub(crate) const fn section(self) -> Option<Section> {
        match self {
            Self::Ethernet => Some(Section::Ethernet),
            Self::Wifi => Some(Section::Wifi),
            Self::Bluetooth => Some(Section::Bluetooth),
            Self::Microphone => Some(Section::Input),
            Self::Sound => Some(Section::Output),
            Self::Home | Self::Notifications => None,
        }
    }

    pub(crate) const fn from_section(section: Section) -> Self {
        match section {
            Section::Ethernet => Self::Ethernet,
            Section::Wifi => Self::Wifi,
            Section::Bluetooth => Self::Bluetooth,
            Section::Input => Self::Microphone,
            Section::Output => Self::Sound,
        }
    }

    pub(crate) const fn token(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Ethernet => "ethernet",
            Self::Wifi => "wifi",
            Self::Bluetooth => "bluetooth",
            Self::Microphone => "microphone",
            Self::Sound => "sound",
            Self::Notifications => "notifications",
        }
    }

    pub(crate) fn from_token(token: &str) -> Option<Self> {
        match token {
            "home" | "brightness" => Some(Self::Home),
            "ethernet" => Some(Self::Ethernet),
            "wifi" => Some(Self::Wifi),
            "bluetooth" => Some(Self::Bluetooth),
            "microphone" => Some(Self::Microphone),
            "sound" => Some(Self::Sound),
            "notifications" => Some(Self::Notifications),
            _ => None,
        }
    }

    pub(crate) const fn empty_copy(self) -> (&'static str, &'static str) {
        match self {
            Self::Ethernet => (
                "Ethernet unavailable",
                "No wired network adapter was detected.",
            ),
            Self::Wifi => (
                "Wi-Fi unavailable",
                "No wireless network adapter was detected.",
            ),
            Self::Bluetooth => (
                "Bluetooth unavailable",
                "No Bluetooth adapter was detected.",
            ),
            Self::Microphone => (
                "Microphone unavailable",
                "No audio input device was detected.",
            ),
            Self::Sound => ("Sound unavailable", "No audio output device was detected."),
            Self::Notifications => (
                "Notifications unavailable",
                "The notification service is not running.",
            ),
            Self::Home => ("Nothing to control here", ""),
        }
    }
}

/// Right-side accessory shown inside a dedicated detail tab's pinned header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HeaderAccessory {
    /// Primary on/off switch for a radio or wired link.
    Toggle { on: bool, enabled: bool },
    /// Live level or mute readout (e.g. `"65%"` or `"Muted"`).
    Reading { text: String, active: bool },
    /// No interactive control when hardware is unavailable.
    None,
}

/// Pinned header metadata for a detail tab (`Ethernet`, `Wi-Fi`, `Bluetooth`, `Microphone`, `Sound`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TabHeader {
    pub title: &'static str,
    pub subtitle: Option<String>,
    pub accessory: HeaderAccessory,
}

impl TabHeader {
    pub(crate) const fn has_enabled_toggle(&self) -> bool {
        matches!(
            self.accessory,
            HeaderAccessory::Toggle { enabled: true, .. }
        )
    }
}

/// Builds the pinned header for a detail tab, or `None` for `Home` and `Notifications`
/// which render their own specialized headers.
pub(crate) fn tab_header(tab: Tab, readings: &Readings<'_>) -> Option<TabHeader> {
    match tab {
        Tab::Home | Tab::Notifications => None,
        Tab::Wifi => {
            let adapter = readings
                .adapters
                .iter()
                .find(|device| device.adapter == Adapter::Wireless);
            let (subtitle, accessory) = match readings.services.wireless_enabled {
                None => (Some("Unavailable".to_owned()), HeaderAccessory::None),
                Some(false) => {
                    let sub = match adapter {
                        Some(dev) => format!("{} · Off", dev.interface),
                        None => "Off".to_owned(),
                    };
                    (
                        Some(sub),
                        HeaderAccessory::Toggle {
                            on: false,
                            enabled: true,
                        },
                    )
                }
                Some(true) => {
                    let sub = match adapter {
                        Some(dev) if dev.state.is_connected() => {
                            if let Some(ip) = &dev.address {
                                format!("{} · {ip}", dev.interface)
                            } else {
                                format!(
                                    "{} · {}",
                                    dev.interface,
                                    wireless_state(true, readings.services.wireless.as_ref())
                                )
                            }
                        }
                        Some(dev) => format!("{} · {}", dev.interface, dev.state.label()),
                        None => wireless_state(true, readings.services.wireless.as_ref()),
                    };
                    (
                        Some(sub),
                        HeaderAccessory::Toggle {
                            on: true,
                            enabled: true,
                        },
                    )
                }
            };
            Some(TabHeader {
                title: tab.label(),
                subtitle,
                accessory,
            })
        }
        Tab::Bluetooth => {
            let prefix = readings
                .bluetooth_adapter
                .map(|adapter| adapter.name.as_str())
                .filter(|name| !name.is_empty());
            let (subtitle, accessory) = match readings.services.bluetooth {
                None => (Some("Unavailable".to_owned()), HeaderAccessory::None),
                Some(state) => {
                    let on = state == BluetoothState::Powered;
                    let status = match state {
                        BluetoothState::Powered if readings.services.bluetooth_connected > 0 => {
                            format!("{} connected", readings.services.bluetooth_connected)
                        }
                        BluetoothState::Powered => "Enabled".to_owned(),
                        _ => "Off".to_owned(),
                    };
                    let sub = match prefix {
                        Some(name) => format!("{name} · {status}"),
                        None => status,
                    };
                    (Some(sub), HeaderAccessory::Toggle { on, enabled: true })
                }
            };
            Some(TabHeader {
                title: tab.label(),
                subtitle,
                accessory,
            })
        }
        Tab::Ethernet => {
            let wired = readings
                .adapters
                .iter()
                .find(|device| device.adapter == Adapter::Wired);
            let (subtitle, accessory) = match wired {
                None => (Some("Unavailable".to_owned()), HeaderAccessory::None),
                Some(dev) => {
                    let connected = dev.state.is_connected();
                    let status = if connected {
                        dev.address.as_deref().unwrap_or("Connected")
                    } else if dev.carrier {
                        "Not connected"
                    } else {
                        "Cable unplugged"
                    };
                    (
                        Some(format!("{} · {status}", dev.interface)),
                        HeaderAccessory::Toggle {
                            on: connected,
                            enabled: dev.carrier || connected,
                        },
                    )
                }
            };
            Some(TabHeader {
                title: tab.label(),
                subtitle,
                accessory,
            })
        }
        Tab::Sound => {
            if !readings.audio.sink.available {
                return Some(TabHeader {
                    title: tab.label(),
                    subtitle: Some("Unavailable".to_owned()),
                    accessory: HeaderAccessory::None,
                });
            }
            let vol = match readings.held_slider {
                Some((ControlId::OutputLevel | ControlId::OutputVolume, value)) => value,
                _ => readings.audio.sink.volume,
            };
            let muted = readings.audio.sink.muted;
            let subtitle = readings
                .outputs
                .iter()
                .find(|device| device.is_default)
                .map(|device| device.description.clone());
            Some(TabHeader {
                title: tab.label(),
                subtitle,
                accessory: HeaderAccessory::Reading {
                    text: level_state(vol, muted),
                    active: !muted && vol > 0,
                },
            })
        }
        Tab::Microphone => {
            if !readings.audio.source.available {
                return Some(TabHeader {
                    title: tab.label(),
                    subtitle: Some("Unavailable".to_owned()),
                    accessory: HeaderAccessory::None,
                });
            }
            let vol = match readings.held_slider {
                Some((ControlId::InputVolume, value)) => value,
                _ => readings.audio.source.volume,
            };
            let muted = readings.audio.source.muted;
            let subtitle = readings
                .inputs
                .iter()
                .find(|device| device.is_default)
                .map(|device| device.description.clone());
            Some(TabHeader {
                title: tab.label(),
                subtitle,
                accessory: HeaderAccessory::Reading {
                    text: level_state(vol, muted),
                    active: !muted && vol > 0,
                },
            })
        }
    }
}

/// Resolves pressing the right-aligned header toggle on a detail tab.
pub(crate) fn header_toggle_intent(tab: Tab, header: &TabHeader) -> Option<ControlIntent> {
    let HeaderAccessory::Toggle { on, enabled: true } = header.accessory else {
        return None;
    };
    match tab {
        Tab::Wifi => Some(ControlIntent::SetWireless(!on)),
        Tab::Bluetooth => Some(ControlIntent::SetBluetooth(!on)),
        Tab::Ethernet => Some(ControlIntent::SetEthernet(!on)),
        _ => None,
    }
}

/// Which row heads which rows.
///
/// A section hides a list, and Bluetooth's also hides the scan switch that fills it — a control
/// for finding devices belongs with the devices, not above a fold where it reads as a second
/// power switch.
/// One entry of [`SECTIONS`]: the card that heads a section, what it hides, and which it is.
type SectionRule = (ControlId, fn(ControlId) -> bool, Section);

const SECTIONS: [SectionRule; 5] = [
    (ControlId::Output, is_output_detail, Section::Output),
    (ControlId::Input, is_input_detail, Section::Input),
    (ControlId::Wireless, is_wifi_detail, Section::Wifi),
    (ControlId::Ethernet, is_ethernet_detail, Section::Ethernet),
    (
        ControlId::Bluetooth,
        is_bluetooth_detail,
        Section::Bluetooth,
    ),
];

/// What the output card hides: the devices sound could go to instead, and every application
/// mixing into it. A stream is matched by shape rather than by name, because its identifier
/// carries the number the sound server gave it.
fn is_output_detail(id: ControlId) -> bool {
    matches!(
        id,
        ControlId::OutputLevel
            | ControlId::OutputDevice
            | ControlId::Stream(_)
            | ControlId::Streams
            | ControlId::Heading("Output volume" | "Output devices" | "Application Volumes")
    )
}

/// What the microphone card hides: its own level, and the sources it could listen to instead.
///
/// The level is down here rather than beside the master one at the top. There is one thing a
/// person reaches for without looking, and it is not the microphone.
fn is_input_detail(id: ControlId) -> bool {
    matches!(
        id,
        ControlId::InputVolume
            | ControlId::InputDevice
            | ControlId::Heading("Input volume" | "Input devices")
    )
}

/// What the Wi-Fi card hides: what is in range, and what the radio itself reports.
fn is_wifi_detail(id: ControlId) -> bool {
    if matches!(
        id,
        // Two network groups and the adapter's own report. None of these strings is one the
        // Bluetooth arm below claims — that one owns the bare "Connected" and "Available" — and
        // both arms match on the literal label.
        ControlId::Heading("Wi-Fi info" | "Known networks" | "Available networks")
    ) {
        return true;
    }
    #[cfg(test)]
    if matches!(id, ControlId::Adapter(Adapter::Wireless)) {
        return true;
    }
    matches!(
        id,
        ControlId::WifiNetworks
            | ControlId::WifiScan
            // An open question stands over the network list it was asked from, so it scrolls and
            // clips with that list. Counted here rather than folded away by `sectioned`, which
            // never sees these rows: they are inserted after it, and only while the section is
            // open — a question asked with the list folded goes to the top of the panel instead.
            | ControlId::Secret
            | ControlId::Enterprise
    )
}

/// What the Ethernet card hides: the saved profiles, and what the cable itself reports.
fn is_ethernet_detail(id: ControlId) -> bool {
    #[cfg(test)]
    if matches!(id, ControlId::Adapter(Adapter::Wired)) {
        return true;
    }
    matches!(
        id,
        ControlId::WiredProfiles | ControlId::Heading("Ethernet info" | "Connection profiles")
    )
}

fn is_bluetooth_detail(id: ControlId) -> bool {
    matches!(
        id,
        ControlId::BluetoothScan
            | ControlId::BluetoothDevices
            | ControlId::BluetoothAdapter
            | ControlId::Heading("Bluetooth info" | "Known devices" | "Available devices")
    )
}

/// Folds each list into the row above it, leaving only the open one showing.
///
/// A pure pass over rows that are already built, rather than a condition threaded through the
/// builder: whether a list is worth hiding is a question about the panel being too long, and the
/// builder's job is only to say what the machine can do.
///
/// A header whose list is absent gets no control at all. A chevron that opened nothing would be
/// telling the user there is more when the radio is off and there is not.
pub(crate) fn is_section_detail(id: ControlId, section: Section) -> bool {
    SECTIONS
        .iter()
        .find(|(_, _, candidate)| *candidate == section)
        .is_some_and(|(_, hidden, _)| hidden(id))
}

/// Whether a card's badge is lit: the thing it stands for is on, or up, or in use.
pub(crate) fn card_is_lit(control: &Control) -> bool {
    match control.kind {
        ControlKind::Switch { on, .. } => on,
        ControlKind::Info { healthy, .. } => healthy,
        _ => false,
    }
}

#[cfg(test)]
pub(crate) fn sectioned(mut rows: Vec<Control>, open: Option<Section>) -> Vec<Control> {
    for (header, hidden, section) in SECTIONS {
        if !rows.iter().any(|row| hidden(row.id)) {
            continue;
        }
        if let Some(row) = rows.iter_mut().find(|row| row.id == header) {
            row.section = Some(section);
        }
        if open != Some(section) {
            rows.retain(|row| !hidden(row.id));
        }
    }
    rows
}

/// The saved wired profiles, as one list row.
///
/// Every profile is listed, one included — the reference lists whatever the device has, and a
/// single profile still carries the one control this section owns: turning it off and on.
pub(crate) fn wired_profiles_control(profiles: &[Profile]) -> Option<Control> {
    if profiles.is_empty() {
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
                    meta: Some(
                        if profile.active {
                            "Active"
                        } else {
                            "Available"
                        }
                        .to_owned(),
                    ),
                    name: profile.path.clone(),
                    is_default: profile.active,
                    removable: false,
                    action: RowAction::Switch,
                    glyph: None,
                    locked: false,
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
/// Its badge toggles the link through the saved profile, exactly as the reference's card does:
/// connected takes the active profile down, disconnected brings the first one up.
pub(crate) fn ethernet_control(device: &NetworkDevice) -> Control {
    Control {
        id: ControlId::Ethernet,
        section: None,
        glyph: Adapter::Wired.glyph(device.state.is_connected()),
        // The interface's own name while it carries the connection, as the reference titles
        // it — connected, the card is about that link; idle, it is about the port.
        label: if device.state.is_connected() {
            device.interface.clone()
        } else {
            "Wired connection".to_owned()
        },
        kind: ControlKind::Info {
            detail: device.address.clone(),
            state: wired_card_state(device).to_owned(),
            healthy: device.state.is_connected(),
        },
    }
}

/// What the Ethernet card says under its name — the reference's own three words for it.
///
/// A cable that is out is its own answer, and the one the person can do something about — it
/// reads differently from a cable that is in and idle, which is the machine's problem rather
/// than theirs.
fn wired_card_state(device: &NetworkDevice) -> &'static str {
    if device.state.is_connected() {
        "Connected"
    } else if device.carrier {
        "Not connected"
    } else {
        "Cable unplugged"
    }
}

/// The trailing word on the wired adapter's own report, which the reference spells differently
/// from the card above it: the card judges the connection, this line reports the port.
#[cfg(test)]
fn wired_info_state(device: &NetworkDevice) -> &'static str {
    if device.state.is_connected() {
        "Connected"
    } else if device.carrier {
        "Cable in"
    } else {
        "No cable"
    }
}

/// One muted line naming the stretch of detail under it.
pub(crate) fn heading_control(label: &'static str) -> Control {
    Control {
        id: ControlId::Heading(label),
        section: None,
        glyph: "",
        label: label.to_owned(),
        kind: ControlKind::Heading,
    }
}

#[cfg(test)]
pub(crate) fn adapter_control(device: &NetworkDevice) -> Control {
    // A wired adapter with no cable is a distinct situation from one that has a cable and is not
    // connected, and it is the one the user can do something about.
    let state = if device.adapter == Adapter::Wired {
        wired_info_state(device)
    } else {
        device.state.label()
    };
    Control {
        id: ControlId::Adapter(device.adapter),
        section: None,
        // One glyph in every state — the reference's port and antenna marks — because the tone
        // and the trailing word already say twice over whether the link is up.
        glyph: match device.adapter {
            Adapter::Wired => "\u{f0200}",
            Adapter::Wireless => "\u{f0a69}",
        },
        label: device.interface.clone(),
        kind: ControlKind::Info {
            detail: device.address.clone(),
            state: state.to_owned(),
            healthy: device.state.is_connected(),
        },
    }
}

/// The Bluetooth adapter, reported.
#[cfg(test)]
pub(crate) fn bluetooth_adapter_control(adapter: &AdapterInfo) -> Control {
    Control {
        id: ControlId::BluetoothAdapter,
        section: None,
        glyph: GLYPH_BLUETOOTH_ADAPTER,
        label: adapter.name.clone(),
        kind: ControlKind::Info {
            // Nothing. The line under the name used to spell out what the word beside it already
            // says: the state reads "Visible" or "Hidden", and "Discoverable by nearby devices"
            // is that same fact written long, on a row whose one job is to name the adapter.
            detail: None,
            // The reference's words: a powered adapter reports whether anything nearby can
            // see it, which is the one state here that is meant to last a minute, not a session.
            state: if !adapter.powered {
                "Off".to_owned()
            } else if adapter.discoverable {
                "Visible".to_owned()
            } else {
                "Hidden".to_owned()
            },
            healthy: adapter.powered,
        },
    }
}

/// The row that asks for an account, for a network that authenticates each person separately.
///
/// Both fields arrive already rendered — masked or not, caret included. Which of them is a secret
/// and where the caret sits are facts about the field being edited, and this only places them.
pub(crate) fn enterprise_control(
    ssid: &str,
    identity: &str,
    password: &str,
    busy: bool,
) -> Control {
    Control {
        id: ControlId::Enterprise,
        section: None,
        glyph: WIFI_CONNECTED,
        label: format!("Account for {ssid}"),
        kind: ControlKind::Prompt {
            detail: Some(identity.to_owned()),
            secondary: Some(password.to_owned()),
            accept: "Connect",
            // Both fields, because both are required: a name with no secret authenticates
            // nobody, which is what `answer_enterprise` already refuses to send. And not while an
            // attempt is still out: a second profile activation would race the first.
            ready: !identity.is_empty() && !password.is_empty() && !busy,
            busy,
            // No reveal control here. The band that would carry it is the second of two, and
            // one eye over a pair of fields cannot say which of them it belongs to.
            reveal: None,
        },
    }
}

/// Turns a network's request for its password into the row that asks for it.
///
/// The typed text is shown as bullets rather than as itself, until the user asks otherwise. A
/// password read off a screen in a café is one that was not really typed in private — but a
/// passphrase typed blind and refused is one the user cannot tell from a network that said no,
/// so the mask is theirs to lift for as long as this question is open.
///
/// `busy` is an attempt already in flight. Accepting is refused while one is, and drawn refusing
/// it — the same rule an empty field follows — because a second `nmcli` for the same network would
/// race the first and neither answer would mean anything.
pub(crate) fn secret_control(name: &str, typed: &str, revealed: bool, busy: bool) -> Control {
    Control {
        id: ControlId::Secret,
        section: None,
        glyph: WIFI_CONNECTED,
        label: format!("Enter password for {name}"),
        kind: ControlKind::Prompt {
            detail: Some(typed.to_owned()),
            secondary: None,
            accept: "Connect",
            // The one field this question has, which is the one `answer_secret` refuses to send
            // empty — and never while the answer to the last press is still out.
            ready: !typed.is_empty() && !busy,
            busy,
            reveal: Some(revealed),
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
#[cfg(test)]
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
#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(crate) struct BluetoothInputs {
    pub devices: Vec<BluetoothDevice>,
}

/// What the Wi-Fi card calls itself, which is always the same thing.
///
/// The card names the radio, not what it happens to be joined to. A title that became the SSID
/// left the card renaming itself every time the network changed, so the one row a person looks
/// for was never in the same place twice — and the network's name is already the line below.
const WIRELESS_LABEL: &str = "Wi-Fi";

/// What the Wi-Fi card says under its name, in the reference's own words.
///
/// The network and how well it is heard, because both are what somebody opening this panel came
/// to check. A joined network whose name could not be resolved is still joined — only the name is
/// missing — so it says so and keeps the signal.
fn wireless_state(enabled: bool, wireless: Option<&WirelessConnection>) -> String {
    let Some(connection) = wireless.filter(|_| enabled) else {
        return if enabled { "Not connected" } else { "Disabled" }.to_owned();
    };
    match &connection.ssid {
        Some(ssid) => format!("{ssid} · {}%", connection.strength),
        None => format!("Connected · {}%", connection.strength),
    }
}

fn wifi_network_groups(mut networks: Vec<Network>) -> (Vec<Network>, Vec<Network>) {
    // Sorted by signal band rather than raw percent, then by name — a row that reshuffled every
    // time a reading moved one point would slide out from under the pointer.
    networks.sort_by(|left, right| {
        wifi_band(right.strength)
            .cmp(&wifi_band(left.strength))
            .then_with(|| left.ssid.cmp(&right.ssid))
    });
    let (active, rest): (Vec<_>, Vec<_>) = networks.into_iter().partition(|network| network.active);
    let (saved, available): (Vec<_>, Vec<_>) = rest.into_iter().partition(|network| network.known);
    let mut known = active;
    known.extend(saved);
    (known, available)
}

fn wifi_network_list(networks: Vec<Network>, label: &str) -> Control {
    Control {
        id: ControlId::WifiNetworks,
        section: None,
        glyph: GLYPH_WIFI_ALERT,
        label: label.to_owned(),
        kind: ControlKind::Devices {
            options: networks.into_iter().map(DeviceOption::from).collect(),
        },
    }
}

fn bluetooth_device_groups(
    devices: Vec<BluetoothDevice>,
) -> (Vec<BluetoothDevice>, Vec<BluetoothDevice>) {
    let (connected, rest): (Vec<_>, Vec<_>) =
        devices.into_iter().partition(|device| device.connected);
    let (paired, available): (Vec<_>, Vec<_>) = rest.into_iter().partition(|device| device.paired);
    let mut known = connected;
    known.extend(paired);
    (known, available)
}

fn bluetooth_device_list(devices: Vec<BluetoothDevice>, label: &str) -> Control {
    Control {
        id: ControlId::BluetoothDevices,
        section: None,
        glyph: BLUETOOTH_CONNECTED,
        label: label.to_owned(),
        kind: ControlKind::Devices {
            options: devices.into_iter().map(DeviceOption::from).collect(),
        },
    }
}

fn stream_control(stream: Stream) -> Control {
    let subtitle = stream
        .media
        .as_deref()
        .map(str::trim)
        .filter(|media| !media.is_empty() && !media.eq_ignore_ascii_case(&stream.name))
        .map(str::to_owned);
    Control {
        id: ControlId::Stream(stream.id),
        section: None,
        glyph: GLYPH_STREAM,
        label: stream.name,
        kind: ControlKind::Slider {
            value: stream.volume,
            muted: stream.muted,
            app: Some(AppStream {
                subtitle,
                icon: None,
            }),
        },
    }
}

fn apply_held_slider(rows: &mut [Control], held: Option<(ControlId, u8)>) {
    if let Some((held, percent)) = held
        && let Some(row) = rows.iter_mut().find(|row| row.id == held)
        && let ControlKind::Slider { value, .. } = &mut row.kind
    {
        *value = percent;
    }
}

#[cfg(test)]
pub(crate) fn controls(
    audio: AudioInputs,
    brightness: Option<Brightness>,
    services: &SystemServices,
    networks: Vec<Network>,
    bluetooth: BluetoothInputs,
) -> Vec<Control> {
    let BluetoothInputs {
        devices: bluetooth_devices,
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
                app: None,
            },
        });
    }
    // Always present, exactly as the reference draws it: the volume and brightness levels are a
    // pair sharing one line, and a machine without a backlight shows the slider dimmed at zero
    // rather than handing the whole line to the volume. `muted` doubles as the dimming here —
    // a backlight has no mute of its own, and the dimmed glyph is what "unavailable" looks like.
    controls.push(Control {
        id: ControlId::Brightness,
        section: None,
        glyph: GLYPH_BRIGHTNESS,
        label: "Brightness".to_owned(),
        kind: ControlKind::Slider {
            value: brightness
                .as_ref()
                .map_or(0, |brightness| brightness.percentage),
            muted: brightness.is_none(),
            app: None,
        },
    });
    if let Some(enabled) = services.wireless_enabled {
        controls.push(Control {
            id: ControlId::Wireless,
            section: None,
            glyph: wifi_glyph(enabled, services.wireless.as_ref()),
            label: WIRELESS_LABEL.to_owned(),
            kind: ControlKind::Switch {
                on: enabled,
                state: wireless_state(enabled, services.wireless.as_ref()),
            },
        });
    }
    // What sound is going to and coming from, each naming the device in use with its level
    // under it. The card is the way into the list of alternatives; the master level at the top
    // is the thing reached for without looking.
    if audio.sink.available {
        controls.push(Control {
            id: ControlId::Output,
            section: None,
            glyph: volume_glyph(audio.sink.volume, audio.sink.muted),
            // The direction, not the device: the reference titles these cards "Output" and
            // "Input", and the device in use is what the expanded list is for.
            label: "Output".to_owned(),
            kind: ControlKind::Info {
                detail: None,
                state: level_state(audio.sink.volume, audio.sink.muted),
                healthy: !audio.sink.muted && audio.sink.volume > 0,
            },
        });
    }
    if audio.source.available {
        controls.push(Control {
            id: ControlId::Input,
            section: None,
            glyph: if audio.source.muted {
                MICROPHONE_MUTED
            } else {
                MICROPHONE
            },
            label: "Input".to_owned(),
            kind: ControlKind::Info {
                detail: None,
                state: level_state(audio.source.volume, audio.source.muted),
                healthy: !audio.source.muted && audio.source.volume > 0,
            },
        });
    }
    if let Some(bluetooth) = services.bluetooth {
        controls.push(Control {
            id: ControlId::Bluetooth,
            section: None,
            glyph: if bluetooth == BluetoothState::Powered {
                BLUETOOTH
            } else {
                BLUETOOTH_OFF
            },
            label: "Bluetooth".to_owned(),
            kind: ControlKind::Switch {
                on: bluetooth == BluetoothState::Powered,
                // The reference's words exactly: "Off" for an unpowered adapter, and a powered
                // one reports its connections before it reports merely being on.
                state: match bluetooth {
                    BluetoothState::Powered if services.bluetooth_connected > 0 => {
                        format!("{} connected", services.bluetooth_connected)
                    }
                    BluetoothState::Powered => "Enabled".to_owned(),
                    _ => "Off".to_owned(),
                },
            },
        });
    }
    // Everything below here is a section's own contents. It sits under the whole fixed panel
    // rather than under the card that opens it, because only one section is ever open: a detail
    // area in one place is a panel that keeps its shape whichever card was pressed.
    //
    // The list sits under the switch that turns the radio on, and only appears when it is: a
    // list of networks beside a radio that is off would be showing what cannot be joined. With
    // the radio on it is always there, even empty — a user who just turned it on is owed the
    // difference between nothing in range and a panel that stopped working.
    if services.wireless_enabled == Some(true) {
        let (known, available) = wifi_network_groups(networks);
        if !known.is_empty() {
            controls.push(heading_control("Known networks"));
            controls.push(wifi_network_list(known, "Known networks"));
        }
        controls.push(wifi_network_list(available, "Available networks"));
    }
    if services.bluetooth == Some(BluetoothState::Powered) {
        let (known, available) = bluetooth_device_groups(bluetooth_devices);
        if !known.is_empty() {
            controls.push(heading_control("Known devices"));
            controls.push(bluetooth_device_list(known, "Known devices"));
        }
        controls.push(bluetooth_device_list(available, "Available devices"));
    }
    // Always, whatever the count, because this is a card's whole contents rather than a row in
    // a list of rows. A card that opened onto nothing is a control that does nothing, and a list
    // of one still answers the question the card asks — what is this going to. An empty one says
    // the sound server named no devices, which is a different thing from a panel that broke.
    if audio.sink.available {
        // The section restates the master level under its own heading, exactly as the
        // reference's mixer does: a section about sound that hid its volume would send the
        // hand back up to the top of the panel.
        controls.push(heading_control("Output volume"));
        controls.push(Control {
            id: ControlId::OutputLevel,
            section: None,
            glyph: volume_glyph(audio.sink.volume, audio.sink.muted),
            label: "Output volume".to_owned(),
            kind: ControlKind::Slider {
                value: audio.sink.volume,
                muted: audio.sink.muted,
                app: None,
            },
        });
        controls.push(heading_control("Output devices"));
        controls.push(device_list(
            ControlId::OutputDevice,
            GLYPH_OUTPUT_DEVICE,
            "Output devices",
            "No output device selected",
            "Connect an output device to select it here",
            outputs,
        ));
        controls.push(heading_control("Application Volumes"));
    }
    // Per-application levels sit under the output they mix into. Every stream gets a row, even
    // two from one program: they are separate sounds, and moving both because they share a name
    // is exactly the thing a mixer exists to avoid.
    if audio.sink.available && streams.is_empty() {
        controls.push(Control {
            id: ControlId::Streams,
            section: None,
            glyph: GLYPH_STREAM,
            label: "No application audio".to_owned(),
            kind: ControlKind::Empty {
                detail: "No application playback streams are currently available.".to_owned(),
            },
        });
    }
    controls.extend(streams.into_iter().map(stream_control));
    if audio.source.available {
        controls.push(heading_control("Input volume"));
        controls.push(Control {
            id: ControlId::InputVolume,
            section: None,
            glyph: if audio.source.muted {
                MICROPHONE_MUTED
            } else {
                MICROPHONE
            },
            label: "Input volume".to_owned(),
            kind: ControlKind::Slider {
                value: audio.source.volume,
                muted: audio.source.muted,
                app: None,
            },
        });
    }
    if audio.source.available {
        controls.push(heading_control("Input devices"));
        controls.push(device_list(
            ControlId::InputDevice,
            MICROPHONE,
            "Input devices",
            "No input device selected",
            "The active microphone is already selected",
            inputs,
        ));
    }
    controls
}

/// One list of devices, or the reason there is none.
///
/// The empty case is a row rather than an absence, the same way an empty list of networks is:
/// a card that opened onto nothing would look like a panel that stopped working, and the one
/// thing the user is owed there is the difference.
fn device_list(
    id: ControlId,
    glyph: &'static str,
    label: &str,
    empty_label: &str,
    empty_detail: &str,
    devices: Vec<Device>,
) -> Control {
    Control {
        id,
        section: None,
        glyph,
        label: if devices.is_empty() {
            empty_label.to_owned()
        } else {
            label.to_owned()
        },
        kind: if devices.is_empty() {
            ControlKind::Empty {
                detail: empty_detail.to_owned(),
            }
        } else {
            ControlKind::Devices {
                options: devices
                    .into_iter()
                    .map(|device| {
                        let mut option = audio_device_option(id, device);
                        // Every audio entry wears the list's own mark, so the scene has one
                        // rule for a row's leading picture instead of a special case per list.
                        option.glyph = Some(glyph);
                        option
                    })
                    .collect(),
            }
        },
    }
}

fn audio_device_option(id: ControlId, device: Device) -> DeviceOption {
    let active_label = match id {
        ControlId::OutputDevice => "Active output",
        ControlId::InputDevice => "Active input",
        _ => return DeviceOption::from(device),
    };
    let is_default = device.is_default;
    let mut option = DeviceOption::from(device);
    option.meta = Some(
        if is_default {
            active_label
        } else {
            "Available"
        }
        .to_owned(),
    );
    option
}

/// What a card says under the device's name.
///
/// Muted is its own answer rather than a number, because a muted output at eighty percent is not
/// a loud one — the number would be reporting a level nothing is coming out at.
fn level_state(percent: u8, muted: bool) -> String {
    if muted {
        return "Muted".to_owned();
    }
    format!("{percent}%")
}

impl Control {
    /// What dragging or clicking this control's track to `percent` means.
    pub(crate) fn slide_intent(&self, percent: u8) -> Option<ControlIntent> {
        // Refused here as well as in the hit test, where the drag is resolved: a slider with no
        // hardware behind it would otherwise answer with a write that cannot land.
        if !self.can_act() {
            return None;
        }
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
            (ControlId::OutputLevel, ControlKind::Slider { .. }) => {
                Some(ControlIntent::SetVolume {
                    direction: Direction::Output,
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
        let ControlKind::Devices { options } = &self.kind else {
            return None;
        };
        let device = options.get(option)?;
        if !device.removable {
            return None;
        }
        match self.id {
            ControlId::BluetoothDevices => Some(ControlIntent::ForgetBluetoothDevice {
                path: device.name.clone(),
            }),
            ControlId::WifiNetworks => Some(ControlIntent::ForgetNetwork {
                ssid: device.name.clone(),
            }),
            _ => None,
        }
    }

    /// What pressing this control's glyph or switch means.
    pub(crate) fn press_intent(&self, option: Option<usize>) -> Option<ControlIntent> {
        match (self.id, &self.kind) {
            (ControlId::Secret, ControlKind::Prompt { ready, reveal, .. }) => match option {
                // No option means the row's own mark rather than one of its buttons: the eye,
                // which is the only thing here a press can reach that is not an answer.
                None => reveal.is_some().then_some(ControlIntent::RevealSecret),
                // An empty field sends nothing, so the button that would send it answers
                // nothing — the rule the busy rescan control already follows. A control that
                // refuses a press must refuse it here, where the press is resolved, or the
                // panel is offering something it will not honour.
                Some(0) if !ready => None,
                Some(option) => Some(ControlIntent::AnswerSecret {
                    accept: option == 0,
                }),
            },
            (ControlId::Enterprise, ControlKind::Prompt { ready, .. }) => match option {
                None => None,
                Some(0) if !ready => None,
                Some(option) => Some(ControlIntent::AnswerEnterprise {
                    accept: option == 0,
                }),
            },
            (ControlId::OutputVolume | ControlId::OutputLevel | ControlId::Output, _) => {
                Some(ControlIntent::ToggleMute {
                    direction: Direction::Output,
                })
            }
            (ControlId::InputVolume | ControlId::Input, _) => Some(ControlIntent::ToggleMute {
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
            // Whatever it is doing: there is no stopping a Wi-Fi scan, so a second press asks
            // for another one rather than answering nothing at all.
            (ControlId::WifiScan, ControlKind::Scan { .. }) => Some(ControlIntent::RescanWifi),
            (ControlId::BluetoothScan, ControlKind::Scan { busy, .. }) => {
                Some(ControlIntent::SetBluetoothScanning(!busy))
            }
            // The Ethernet badge is the link's own toggle, exactly the reference's onToggled:
            // connected offers to take it down, disconnected to bring it up.
            (ControlId::Ethernet, ControlKind::Info { healthy, .. }) => {
                Some(ControlIntent::SetEthernet(!healthy))
            }
            // The adapter card's press flips whether this machine can be seen. The current
            // state travels in the words the card already shows, because that is the one place
            // the panel keeps it.
            (ControlId::BluetoothAdapter, ControlKind::Info { state, .. }) => {
                Some(ControlIntent::SetBluetoothDiscoverable(state != "Visible"))
            }
            (ControlId::BluetoothAdapter, ControlKind::Switch { on, .. }) => {
                Some(ControlIntent::SetBluetoothDiscoverable(!on))
            }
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
                match network.action {
                    RowAction::Busy => None,
                    RowAction::Link { .. } if network.is_default => {
                        Some(ControlIntent::DisconnectNetwork {
                            ssid: network.name.clone(),
                        })
                    }
                    RowAction::Link { .. } => Some(ControlIntent::JoinNetwork {
                        ssid: network.name.clone(),
                    }),
                    _ => None,
                }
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

    /// The row with this identity, because an index is a fact about the order rather than about
    /// which control a test means.
    fn row_with(rows: &[Control], id: ControlId) -> &Control {
        rows.iter()
            .find(|row| row.id == id)
            .unwrap_or_else(|| panic!("no {id:?} row in {:?}", ids_of(rows)))
    }

    fn ids_of(rows: &[Control]) -> Vec<ControlId> {
        rows.iter().map(|row| row.id).collect()
    }

    fn stream(id: u32, name: &str, volume: u8, muted: bool) -> Stream {
        Stream {
            id,
            name: name.into(),
            volume,
            muted,
            ..Stream::default()
        }
    }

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
    fn tabs_cover_all_seven_sections_in_sidebar_order_and_round_trip_tokens() {
        assert_eq!(
            Tab::ALL,
            [
                Tab::Home,
                Tab::Ethernet,
                Tab::Wifi,
                Tab::Bluetooth,
                Tab::Microphone,
                Tab::Sound,
                Tab::Notifications,
            ]
        );
        for tab in Tab::ALL {
            assert_eq!(Tab::from_token(tab.token()), Some(tab));
            assert_eq!(tab.glyph().chars().count(), 1, "{tab:?}");
        }
        assert_eq!(Tab::from_token("brightness"), Some(Tab::Home));
        assert_eq!(Tab::from_token("unknown"), None);
    }

    #[test]
    fn absent_hardware_offers_no_control_at_all() {
        // A desktop has no backlight and may have no Bluetooth. Offering a control that cannot
        // work is worse than offering nothing — except the brightness slider, which the
        // reference always draws, dimmed, so the level line keeps its two-to-a-row shape.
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

        assert_eq!(
            empty.iter().map(|row| row.id).collect::<Vec<_>>(),
            [ControlId::Brightness]
        );
        assert!(matches!(
            empty[0].kind,
            ControlKind::Slider {
                value: 0,
                muted: true,
                ..
            }
        ));
    }

    #[test]
    fn each_present_capability_contributes_exactly_one_row() {
        let services = SystemServices {
            power_profile: Some(PowerProfile::Balanced),
            link: None,
            bluetooth: Some(BluetoothState::Powered),
            bluetooth_connected: 0,
            wireless_enabled: Some(true),
            wireless: None,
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
                // The fixed panel: the master level, then a card per thing that has a section.
                ControlId::OutputVolume,
                ControlId::Brightness,
                ControlId::Wireless,
                ControlId::Output,
                ControlId::Input,
                ControlId::Bluetooth,
                // Then the detail area, which is every section's contents in one place.
                //
                // A radio that is on always says what it found, even when that is nothing: the
                // user who just turned it on is owed the difference between an empty room and a
                // panel that stopped working.
                ControlId::WifiNetworks,
                // A powered radio always heads its available list and offers to scan, whether
                // or not it has found anything, and the found devices ride under their headings.
                // One row and not two: a radio that knows nothing at all used to add a card
                // saying so, under a heading that is the scan control and says it already.
                ControlId::BluetoothDevices,
                ControlId::Heading("Output volume"),
                ControlId::OutputLevel,
                ControlId::Heading("Output devices"),
                ControlId::OutputDevice,
                ControlId::Heading("Application Volumes"),
                ControlId::Streams,
                ControlId::Heading("Input volume"),
                ControlId::InputVolume,
                ControlId::Heading("Input devices"),
                ControlId::InputDevice,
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
                muted: true,
                app: None,
            }
        );
    }

    #[test]
    fn the_output_card_uses_the_same_volume_glyph_as_the_status_level() {
        for (volume, muted) in [(20, false), (50, false), (80, false), (60, true)] {
            let rows = controls(
                AudioInputs {
                    state: audio(live(volume, muted), Endpoint::default()),
                    outputs: vec![device("sink", "Speakers", true)],
                    inputs: Vec::new(),
                    streams: Vec::new(),
                },
                None,
                &SystemServices::default(),
                Vec::new(),
                BluetoothInputs::default(),
            );

            let card = row_with(&rows, ControlId::Output);
            assert_eq!(card.glyph, volume_glyph(volume, muted));
            assert_eq!(card.glyph, row_with(&rows, ControlId::OutputLevel).glyph);
            assert_eq!(
                row_with(&rows, ControlId::OutputDevice).glyph,
                GLYPH_OUTPUT_DEVICE
            );
        }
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
    fn one_device_still_opens_its_card() {
        // A list of one still answers the question the card asks — what is this going to — and
        // the card is a control that has to do something when it is pressed. Withheld, it was a
        // chevron that did nothing on exactly the machines with a single sound card.
        let rows = sectioned(
            controls(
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
            ),
            Some(Section::Output),
        );

        assert_eq!(
            row_with(&rows, ControlId::Output).section,
            Some(Section::Output)
        );
        assert!(
            rows.iter().any(|row| row.id == ControlId::OutputDevice),
            "{:?}",
            ids_of(&rows)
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

        // The master level is the panel's own control; the card names the device in use, and the
        // list of alternatives is what that card opens.
        let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
        assert_eq!(
            ids,
            vec![
                ControlId::OutputVolume,
                ControlId::Brightness,
                ControlId::Output,
                ControlId::Heading("Output volume"),
                ControlId::OutputLevel,
                ControlId::Heading("Output devices"),
                ControlId::OutputDevice,
                ControlId::Heading("Application Volumes"),
                ControlId::Streams
            ]
        );
        // The list is the card's, not the level's.
        let folded = sectioned(rows, None);
        assert!(!folded.iter().any(|row| row.id == ControlId::OutputDevice));
        assert_eq!(
            folded
                .iter()
                .find(|row| row.id == ControlId::Output)
                .and_then(|row| row.section),
            Some(Section::Output)
        );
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
            row_with(&rows, ControlId::OutputDevice).press_intent(Some(1)),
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
            row_with(&rows, ControlId::InputDevice).press_intent(Some(1)),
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
            row_with(&rows, ControlId::OutputVolume).slide_intent(75),
            Some(ControlIntent::SetVolume {
                direction: Direction::Output,
                percent: 75
            })
        );
        assert_eq!(
            row_with(&rows, ControlId::InputVolume).slide_intent(10),
            Some(ControlIntent::SetVolume {
                direction: Direction::Input,
                percent: 10
            })
        );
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

        assert_eq!(row_with(&rows, ControlId::Stream(1)).label, "Firefox");
        assert_eq!(row_with(&rows, ControlId::Stream(2)).label, "mpv");
        assert_eq!(
            row_with(&rows, ControlId::Stream(2)).kind,
            ControlKind::Slider {
                value: 100,
                muted: true,
                app: Some(AppStream::default()),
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
            row_with(&rows, ControlId::Stream(10)).slide_intent(30),
            Some(ControlIntent::SetStreamVolume {
                id: 10,
                percent: 30
            })
        );
        assert_eq!(
            row_with(&rows, ControlId::Stream(11)).slide_intent(30),
            Some(ControlIntent::SetStreamVolume {
                id: 11,
                percent: 30
            })
        );
        assert_ne!(rows[1].id, rows[2].id);
    }

    fn entry(id: &str, name: &str, icon: Option<&str>) -> AppEntry {
        AppEntry {
            id: id.into(),
            name: name.into(),
            generic_name: String::new(),
            exec: None,
            terminal: false,
            dbus_activatable: false,
            icon: icon.map(str::to_owned),
            working_dir: None,
            desktop_path: std::path::PathBuf::new(),
            keywords: String::new(),
            comment: String::new(),
        }
    }

    fn app_of(rows: &[Control], id: ControlId) -> &AppStream {
        match &row_with(rows, id).kind {
            ControlKind::Slider { app: Some(app), .. } => app,
            _ => panic!("{id:?} is not an application level"),
        }
    }

    fn mixer(streams: Vec<Stream>) -> Vec<Control> {
        controls(
            AudioInputs {
                state: audio(live(40, false), Endpoint::default()),
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams,
            },
            None,
            &SystemServices::default(),
            Vec::new(),
            BluetoothInputs::default(),
        )
    }

    #[test]
    fn an_application_level_says_what_it_is_playing_under_its_own_name() {
        let rows = mixer(vec![Stream {
            media: Some("Big Buck Bunny".into()),
            ..stream(7, "mpv", 80, false)
        }]);

        assert_eq!(row_with(&rows, ControlId::Stream(7)).label, "mpv");
        assert_eq!(
            app_of(&rows, ControlId::Stream(7)).subtitle.as_deref(),
            Some("Big Buck Bunny")
        );
    }

    #[test]
    fn an_application_that_names_nothing_new_gets_no_second_label() {
        // Two ways of saying nothing: the property is missing, or it only repeats the program's
        // own name. "mpv · mpv" is a line spent saying nothing, so the name takes the width.
        let silent = mixer(vec![stream(7, "mpv", 80, false)]);
        let repeated = mixer(vec![Stream {
            media: Some("mpv".into()),
            ..stream(8, "mpv", 80, false)
        }]);

        assert_eq!(app_of(&silent, ControlId::Stream(7)).subtitle, None);
        assert_eq!(app_of(&repeated, ControlId::Stream(8)).subtitle, None);
    }

    #[test]
    fn an_application_takes_its_picture_from_the_entry_that_owns_it() {
        // The desktop database is asked first, by the reverse-DNS id and then by the binary,
        // because those are the names that identify a program rather than describe it.
        let apps = [
            entry(
                "org.mpv.Media-Player.desktop",
                "mpv Media Player",
                Some("mpv"),
            ),
            entry("firefox.desktop", "Firefox", Some("firefox-nightly")),
        ];
        let streams = vec![
            Stream {
                app_id: Some("org.mpv.Media-Player".into()),
                ..stream(7, "mpv", 80, false)
            },
            Stream {
                binary: Some("/usr/lib/firefox/firefox".into()),
                icon_name: Some("chromium".into()),
                ..stream(8, "Firefox", 40, false)
            },
        ];
        let mut rows = mixer(streams.clone());

        attach_stream_icons(&mut rows, &streams, &apps);

        let mpv = app_of(&rows, ControlId::Stream(7)).icon.as_ref();
        assert_eq!(mpv.map(|icon| icon.icon_name.as_str()), Some("mpv"));
        assert_eq!(
            mpv.map(|icon| icon.desktop_entry.as_str()),
            Some("org.mpv.Media-Player.desktop")
        );
        // The entry wins over the stream's own nomination, which is the browser's embedded
        // Chromium rather than the browser.
        let firefox = app_of(&rows, ControlId::Stream(8)).icon.as_ref();
        assert_eq!(
            firefox.map(|icon| icon.icon_name.as_str()),
            Some("firefox-nightly")
        );
    }

    #[test]
    fn an_application_the_database_does_not_know_still_gets_a_name_to_try() {
        // Nothing matched, so the stream's own nomination is used — a themed icon name like any
        // other. An approximate picture beats an empty slot, and the slot is there either way.
        let streams = vec![Stream {
            icon_name: Some("audacious".into()),
            ..stream(7, "Audacious", 80, false)
        }];
        let mut rows = mixer(streams.clone());

        attach_stream_icons(&mut rows, &streams, &[]);

        let icon = app_of(&rows, ControlId::Stream(7))
            .icon
            .as_ref()
            .expect("a nominated name is still a name");
        assert_eq!(icon.icon_name, "audacious");
        assert_eq!(icon.desktop_entry, "");
    }

    #[test]
    fn a_category_the_toolkit_nominated_loses_to_the_program_behind_it() {
        // What a natively-connected game looks like. SDL names itself rather than the game, and
        // nominates the whole shelf the game sits on — so the one name here that identifies a
        // program rather than describing a kind of program is the executable.
        let streams = vec![Stream {
            binary: Some("dota2".into()),
            icon_name: Some("applications-games".into()),
            ..stream(7, "SDL Application", 80, false)
        }];
        let mut rows = mixer(streams.clone());

        attach_stream_icons(&mut rows, &streams, &[]);

        let icon = app_of(&rows, ControlId::Stream(7))
            .icon
            .as_ref()
            .expect("an executable is a name to try");
        assert_eq!(icon.icon_name, "dota2");
    }

    #[test]
    fn a_category_is_still_drawn_when_it_is_the_only_thing_offered() {
        // Demoted, not discarded. A program that named a shelf and nothing else has still said
        // more than a row with an empty slot says, so the shelf is drawn.
        let streams = vec![Stream {
            icon_name: Some("applications-games".into()),
            ..stream(7, "SDL Application", 80, false)
        }];
        let mut rows = mixer(streams.clone());

        attach_stream_icons(&mut rows, &streams, &[]);

        let icon = app_of(&rows, ControlId::Stream(7))
            .icon
            .as_ref()
            .expect("a shelf beats an empty slot");
        assert_eq!(icon.icon_name, "applications-games");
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
            row_with(&rows, ControlId::Stream(7)).press_intent(None),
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

        // Nothing playing means no stream rows. The card still opens onto the list of devices
        // sound could go to, because that is the question the card asks.
        assert_eq!(
            ids_of(&rows),
            vec![
                ControlId::OutputVolume,
                ControlId::Brightness,
                ControlId::Output,
                ControlId::Heading("Output volume"),
                ControlId::OutputLevel,
                ControlId::Heading("Output devices"),
                ControlId::OutputDevice,
                ControlId::Heading("Application Volumes"),
                ControlId::Streams
            ]
        );
    }

    fn wifi(ssid: &str, strength: u8, secured: bool, active: bool) -> Network {
        Network {
            enterprise: false,
            ssid: ssid.into(),
            known: false,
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
    fn a_signal_fills_the_arc_at_the_references_own_thresholds() {
        // The five bands exactly: >=80, >=60, >=35, >=15, and the empty outline under that.
        for (strength, band) in [
            (100, 4),
            (80, 4),
            (79, 3),
            (60, 3),
            (59, 2),
            (35, 2),
            (34, 1),
            (15, 1),
            (14, 0),
            (0, 0),
        ] {
            assert_eq!(wifi_band(strength), band, "strength {strength}");
        }
        // Off outranks every signal, and a radio on with nothing joined wears the alert.
        assert_eq!(wifi_glyph(false, None), WIFI_OFF);
        // On and joined to nothing is the ordinary state of a radio, not a fault to warn about.
        assert_eq!(wifi_glyph(true, None), WIFI_IDLE);
        assert_eq!(
            wifi_glyph(
                true,
                Some(&WirelessConnection {
                    ssid: Some("Home".into()),
                    strength: 90,
                })
            ),
            GLYPH_WIFI_STRENGTH[4]
        );
        // Off outranks a live connection: a radio reported off cannot be carrying one.
        assert_eq!(
            wifi_glyph(
                false,
                Some(&WirelessConnection {
                    ssid: Some("Home".into()),
                    strength: 90,
                })
            ),
            WIFI_OFF
        );
    }

    #[test]
    fn the_speaker_walks_the_shells_own_ramp_and_mute_covers_silence() {
        // Muted or silent collapse to the crossed-out speaker. Everything above that is the ramp
        // the bar walks, because the bar is a hand's width above this panel and the two used to
        // draw one level two different ways: this ran two speakers stepping at forty where that
        // runs three in thirds, so a level at fifty wore one wave up there and two down here.
        assert_eq!(volume_glyph(80, true), volume::MUTED);
        assert_eq!(volume_glyph(0, false), volume::MUTED);
        assert_eq!(volume_glyph(1, false), volume::OFF);
        assert_eq!(volume_glyph(33, false), volume::OFF);
        assert_eq!(volume_glyph(34, false), volume::LOW);
        assert_eq!(volume_glyph(66, false), volume::LOW);
        assert_eq!(volume_glyph(67, false), volume::UP);
        assert_eq!(volume_glyph(100, false), volume::UP);
        // The level a level nobody moved sits at, which is the one this used to get wrong.
        assert_eq!(volume_glyph(50, false), volume::ramp(50));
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

        // The joined network stands first in its own bare list; everything unknown rides in
        // the available bucket the scan heads.
        let lists: Vec<_> = rows
            .iter()
            .filter(|row| row.id == ControlId::WifiNetworks)
            .collect();
        assert_eq!(lists.len(), 2);
        let ControlKind::Devices { options } = &lists[0].kind else {
            unreachable!()
        };
        // The arc says how strong and the lock says secured, exactly as the reference draws
        // its rows: the meta line keeps only the number, and an open network's lock is simply
        // absent.
        assert_eq!(options[0].description, "Home");
        assert_eq!(options[0].meta.as_deref(), Some("80%"));
        assert_eq!(options[0].glyph, Some(wifi_signal_glyph(80)));
        assert!(options[0].locked);
        assert!(options[0].is_default);
        let ControlKind::Devices { options } = &lists[1].kind else {
            unreachable!()
        };
        assert_eq!(options[0].meta.as_deref(), Some("40%"));
        assert_eq!(options[0].glyph, Some(wifi_signal_glyph(40)));
        assert!(!options[0].locked);
        assert_eq!(options[0].action, RowAction::Link { pair: false });
    }

    #[test]
    fn networks_bucket_and_sort_the_way_the_reference_does() {
        let on = SystemServices {
            wireless_enabled: Some(true),
            ..SystemServices::default()
        };
        let mut saved = wifi("Depot", 20, true, false);
        saved.known = true;
        let rows = controls(
            AudioInputs::default(),
            None,
            &on,
            vec![
                // Deliberately out of order: same band pairs sort by name, higher bands first.
                wifi("Weak", 10, false, false),
                wifi("Bravo", 62, false, false),
                wifi("Alpha", 61, false, false),
                saved,
                wifi("Home", 80, true, true),
            ],
            BluetoothInputs::default(),
        );

        // The ones this machine knows under their one heading, then the ones merely in range.
        let ids: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.id == ControlId::WifiNetworks || row.id == ControlId::Heading("Known networks")
            })
            .map(|row| row.label.clone())
            .collect();
        assert_eq!(
            ids,
            vec!["Known networks", "Known networks", "Available networks"]
        );
        let available = rows
            .iter()
            .rfind(|row| row.id == ControlId::WifiNetworks)
            .expect("an available list");
        let ControlKind::Devices { options } = &available.kind else {
            unreachable!()
        };
        // Band before raw percent, name inside a band: a row must not slide out from under the
        // pointer because a reading moved one point.
        let names: Vec<_> = options
            .iter()
            .map(|option| option.description.as_str())
            .collect();
        assert_eq!(names, vec!["Alpha", "Bravo", "Weak"]);
    }

    #[test]
    fn the_joined_network_heads_the_ones_this_machine_knows() {
        let on = SystemServices {
            wireless_enabled: Some(true),
            ..SystemServices::default()
        };
        let mut saved = wifi("Depot", 20, true, false);
        saved.known = true;
        let rows = controls(
            AudioInputs::default(),
            None,
            &on,
            vec![
                wifi("Home", 80, true, true),
                saved,
                wifi("Cafe", 40, false, false),
            ],
            BluetoothInputs::default(),
        );

        // One heading over the known group, and the in-range list after it. The joined network is
        // a known one, so it is inside that group rather than standing over it.
        let stretch: Vec<_> = rows
            .iter()
            .filter(|row| matches!(row.id, ControlId::WifiNetworks | ControlId::Heading(_)))
            .map(|row| row.id)
            .collect();
        assert_eq!(
            stretch,
            vec![
                ControlId::Heading("Known networks"),
                ControlId::WifiNetworks,
                ControlId::WifiNetworks,
            ]
        );
        let known = rows
            .iter()
            .position(|row| row.id == ControlId::Heading("Known networks"))
            .expect("the known group's heading");
        let ControlKind::Devices { options } = &rows[known + 1].kind else {
            unreachable!()
        };
        // At the top of the group, and still the only row offering to leave: the word and the
        // press both come from `is_default`, which merging the buckets does not touch.
        assert_eq!(options[0].description, "Home");
        assert!(options[0].is_default);
        assert_eq!(options[1].description, "Depot");
        assert!(!options[1].is_default);
        assert_eq!(
            rows[known + 1].press_intent(Some(0)),
            Some(ControlIntent::DisconnectNetwork {
                ssid: "Home".to_owned()
            })
        );
    }

    #[test]
    fn nothing_known_draws_no_heading_over_it() {
        let on = SystemServices {
            wireless_enabled: Some(true),
            ..SystemServices::default()
        };
        let rows = controls(
            AudioInputs::default(),
            None,
            &on,
            vec![wifi("Cafe", 40, false, false)],
            BluetoothInputs::default(),
        );

        // A heading over nothing says a group is missing rather than that there is none.
        assert!(
            !rows
                .iter()
                .any(|row| row.id == ControlId::Heading("Known networks"))
        );
        assert!(rows.iter().any(|row| row.id == ControlId::WifiNetworks));
    }

    #[test]
    fn the_wifi_and_bluetooth_sections_claim_only_their_own_headings() {
        // Both sections group what the machine already knows against what it merely found, and
        // `is_section_detail` tells them apart by the literal label alone. A string either owns
        // would have each section folding the other's rows, and the open-section filter, the
        // scroll extents and the hit test all key off exactly this answer.
        for label in ["Wi-Fi info", "Known networks", "Available networks"] {
            let id = ControlId::Heading(label);
            assert!(is_section_detail(id, Section::Wifi), "{label} left Wi-Fi");
            assert!(
                !is_section_detail(id, Section::Bluetooth),
                "{label} is claimed by Bluetooth too"
            );
        }
        for label in ["Bluetooth info", "Known devices", "Available devices"] {
            let id = ControlId::Heading(label);
            assert!(
                is_section_detail(id, Section::Bluetooth),
                "{label} left Bluetooth"
            );
            assert!(
                !is_section_detail(id, Section::Wifi),
                "{label} is claimed by Wi-Fi too"
            );
        }
    }

    #[test]
    fn active_wifi_row_requests_disconnect() {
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
        let lists: Vec<_> = rows
            .iter()
            .filter(|row| row.id == ControlId::WifiNetworks)
            .collect();

        // Each bucket is its own list now, and each answers for its own rows.
        assert_eq!(
            lists[1].press_intent(Some(0)),
            Some(ControlIntent::JoinNetwork {
                ssid: "Cafe".to_owned()
            })
        );
        // The connected row follows the reference's Disconnect action rather than pretending its
        // primary button is inert.
        assert_eq!(
            lists[0].press_intent(Some(0)),
            Some(ControlIntent::DisconnectNetwork {
                ssid: "Home".to_owned()
            })
        );
    }

    #[test]
    fn the_network_being_asked_about_is_named() {
        // "Password required" alone would not say which of the networks in range is asking.
        let row = secret_control("Cafe Wifi", "", false, false);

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
        // standing up. The report spells them the reference's way: the port's own words.
        let row = adapter_control(&wired(false, LinkState::Disconnected, None));
        let ControlKind::Info { state, .. } = row.kind else {
            panic!("an adapter must draw as an info row");
        };
        assert_eq!(state, "No cable");

        let idle = adapter_control(&wired(true, LinkState::Disconnected, None));
        let ControlKind::Info { state, .. } = idle.kind else {
            panic!("an adapter must draw as an info row");
        };
        assert_eq!(state, "Cable in");
    }

    #[test]
    fn the_ethernet_card_reads_as_a_card_and_shares_the_adapters_sentence() {
        let unplugged = ethernet_control(&wired(false, LinkState::Disconnected, None));
        let up = ethernet_control(&wired(true, LinkState::Connected, Some("192.168.0.10")));

        // Idle, the card is about the port; connected, it is about the link, and takes the
        // interface's own name exactly as the reference titles it.
        assert_eq!(unplugged.label, "Wired connection");
        assert_eq!(up.label, "enp6s0");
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

        // The card judges the connection and the report below it describes the port — two
        // different sentences on purpose, each the reference's own for its place.
        let ControlKind::Info {
            state: row_state, ..
        } = adapter_control(&wired(false, LinkState::Disconnected, None)).kind
        else {
            panic!("an adapter draws as an info row");
        };
        assert_eq!(row_state, "No cable");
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
    fn only_a_saved_idle_network_offers_to_be_forgotten() {
        // The reference's rule exactly: known and not connected. Dropping the network carrying
        // traffic is a different button, and an unknown one has no profile to delete.
        let saved = DeviceOption::from(Network {
            known: true,
            ..wifi("Cafe", 40, true, false)
        });
        assert!(saved.removable);

        let carrying = DeviceOption::from(Network {
            known: true,
            ..wifi("Home", 80, true, true)
        });
        assert!(!carrying.removable);
        assert!(!DeviceOption::from(wifi("Stranger", 20, true, false)).removable);

        let row = Control {
            id: ControlId::WifiNetworks,
            section: None,
            glyph: "",
            label: "Networks".into(),
            kind: ControlKind::Devices {
                options: vec![saved],
            },
        };
        assert_eq!(
            row.remove_intent(0),
            Some(ControlIntent::ForgetNetwork {
                ssid: "Cafe".into()
            })
        );
    }

    #[test]
    fn the_ethernet_badge_toggles_the_link_it_reports() {
        // The reference's onToggled exactly: connected offers to take the link down, and
        // disconnected to bring it up.
        let up = ethernet_control(&wired(true, LinkState::Connected, None));
        assert_eq!(
            up.press_intent(None),
            Some(ControlIntent::SetEthernet(false))
        );
        let down = ethernet_control(&wired(true, LinkState::Disconnected, None));
        assert_eq!(
            down.press_intent(None),
            Some(ControlIntent::SetEthernet(true))
        );
    }

    #[test]
    fn pressing_the_adapter_card_flips_whether_this_machine_is_visible() {
        // The state doubles as its own switch, as the reference has it: Visible offers Hidden,
        // and anything else offers Visible.
        let visible = bluetooth_adapter_control(&radio(true, true));
        assert_eq!(
            visible.press_intent(None),
            Some(ControlIntent::SetBluetoothDiscoverable(false))
        );
        let hidden = bluetooth_adapter_control(&radio(true, false));
        assert_eq!(
            hidden.press_intent(None),
            Some(ControlIntent::SetBluetoothDiscoverable(true))
        );
    }

    #[test]
    fn a_discoverable_adapter_says_so() {
        // It is the state where anything nearby can see this machine, and it is meant to last a
        // minute rather than a session.
        let row = bluetooth_adapter_control(&radio(true, true));

        let ControlKind::Info { state, .. } = row.kind else {
            panic!("the adapter must draw as an info row");
        };
        // The reference's word for it.
        assert_eq!(state, "Visible");
    }

    #[test]
    fn an_adapter_that_is_off_is_not_healthy_however_it_is_configured() {
        // Discoverable is stored on the adapter and survives being powered down, so it must not
        // outrank being off.
        let row = bluetooth_adapter_control(&radio(false, true));

        let ControlKind::Info { state, healthy, .. } = row.kind else {
            panic!("the adapter must draw as an info row");
        };
        assert_eq!(state, "Off");
        assert!(!healthy);
    }

    /// A radio that has found nothing shows nothing, which is what having found nothing is.
    #[test]
    fn a_radio_that_knows_no_devices_puts_no_card_under_its_heading() {
        let services = SystemServices {
            bluetooth: Some(BluetoothState::Powered),
            ..SystemServices::default()
        };
        let rows = controls(
            AudioInputs::default(),
            None,
            &services,
            Vec::new(),
            BluetoothInputs::default(),
        );

        assert!(
            rows.iter().any(|row| row.id == ControlId::BluetoothDevices),
            "the available list still stands, because the scan is what fills it"
        );
        assert!(
            !rows
                .iter()
                .any(|row| matches!(row.kind, ControlKind::Empty { .. })),
            "and nothing stands under it saying that it is empty"
        );
    }

    #[test]
    fn the_adapter_row_names_the_adapter_and_says_the_rest_in_one_word() {
        // It used to spell out "Discoverable by nearby devices" under the name, which is the
        // word beside it written long: the state already reads Visible or Hidden, and a line
        // that repeats the line next to it is a line the row spent on nothing.
        for (discoverable, word) in [(true, "Visible"), (false, "Hidden")] {
            let ControlKind::Info { detail, state, .. } =
                bluetooth_adapter_control(&radio(true, discoverable)).kind
            else {
                panic!("the adapter must draw as an info row");
            };
            assert_eq!(detail, None);
            assert_eq!(state, word);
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
            interface: Some("enp6s0".into()),
            active,
        }
    }

    #[test]
    fn one_profile_is_still_a_row_and_none_is_none() {
        // The reference lists whatever the device has: a single profile still carries the one
        // control this section owns — turning it off and on.
        assert!(wired_profiles_control(&[]).is_none());
        let row = wired_profiles_control(&[profile("Home", true)]).expect("one profile lists");
        let ControlKind::Devices { options } = &row.kind else {
            panic!("profiles must draw as a device list");
        };
        assert_eq!(
            options[0].action,
            RowAction::Switch,
            "a profile row switches, never merely picks"
        );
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
    fn the_panel_reads_as_the_reference_does() {
        // The whole shape in one assertion: a master level on its own line, then the cards two
        // to a line, then the detail area. A level and a card never share a line — a track
        // beside a card is two different things pretending to be a pair.
        let rows = sectioned(
            controls(
                AudioInputs {
                    state: audio(live(40, false), live(80, false)),
                    outputs: vec![device("a", "Speakers", true)],
                    inputs: vec![device("m", "Microphone", true)],
                    streams: Vec::new(),
                },
                Some(Brightness { percentage: 50 }),
                &SystemServices {
                    wireless_enabled: Some(false),
                    bluetooth: Some(BluetoothState::Off),
                    ..SystemServices::default()
                },
                Vec::new(),
                BluetoothInputs::default(),
            ),
            None,
        );

        let packed: Vec<_> = lines(&rows)
            .map(|(at, column, of)| (rows[at].id, column, of))
            .collect();
        assert_eq!(
            packed,
            vec![
                // The two master levels, paired with each other and nothing else.
                (ControlId::OutputVolume, 0, 2),
                (ControlId::Brightness, 1, 2),
                // Then a card per thing that has a section, two to a line.
                (ControlId::Wireless, 0, 2),
                (ControlId::Output, 1, 2),
                (ControlId::Input, 0, 2),
                (ControlId::Bluetooth, 1, 2),
            ]
        );
    }

    #[test]
    fn nothing_outside_a_section_is_touched() {
        // The panel is mostly rows that hide nothing, and this pass must leave them alone.
        let rows = sectioned(
            vec![row(ControlId::Brightness), row(ControlId::OutputVolume)],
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
                            trusted: *paired,
                            connected: *connected,
                            icon: None,
                            battery: None,
                        })
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn a_device_row_leads_with_its_kind_and_says_its_battery_first() {
        let option = DeviceOption::from(BluetoothDevice {
            path: "/org/bluez/hci0/dev_AA".into(),
            name: "Buds".into(),
            paired: true,
            trusted: true,
            connected: true,
            icon: Some("audio-headset".into()),
            battery: Some(87),
        });

        // The kind leads the row and the battery leads the meta line — a headset about to die
        // is the fact its row most needs to say.
        assert_eq!(
            option.glyph,
            Some(bluetooth_kind_glyph(Some("audio-headset")))
        );
        assert_ne!(option.glyph, Some(BLUETOOTH));
        assert_eq!(option.meta.as_deref(), Some("87% · Connected"));

        // A device that reports neither stays a plain Bluetooth row.
        let plain = DeviceOption::from(BluetoothDevice {
            path: "/org/bluez/hci0/dev_BB".into(),
            name: "Stranger".into(),
            paired: false,
            trusted: false,
            connected: false,
            icon: None,
            battery: None,
        });
        assert_eq!(plain.glyph, Some(BLUETOOTH));
        assert_eq!(plain.meta.as_deref(), Some("Available"));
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
                    known: false,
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
    fn the_wifi_card_names_the_radio_and_says_what_it_joined() {
        // The card is always called Wi-Fi. A title that became the network's name moved the one
        // row a person looks for every time the network changed.
        assert_eq!(WIRELESS_LABEL, "Wi-Fi");

        // The network and how well it is heard, which is what somebody opens this panel for.
        assert_eq!(
            wireless_state(
                true,
                Some(&WirelessConnection {
                    ssid: Some("cocina".to_owned()),
                    strength: 72,
                })
            ),
            "cocina · 72%"
        );
        // A network whose name could not be resolved is still joined. Only the name is missing,
        // so the signal stays.
        assert_eq!(
            wireless_state(
                true,
                Some(&WirelessConnection {
                    ssid: None,
                    strength: 40,
                })
            ),
            "Connected · 40%"
        );
        // On, and joined to nothing.
        assert_eq!(wireless_state(true, None), "Not connected");
        // Off is about the radio, so a connection reported alongside it cannot outrank it.
        assert_eq!(wireless_state(false, None), "Disabled");
        assert_eq!(
            wireless_state(
                false,
                Some(&WirelessConnection {
                    ssid: Some("cocina".to_owned()),
                    strength: 72,
                })
            ),
            "Disabled"
        );
    }

    /// The card reads the radio, never the route the machine happens to be using.
    #[test]
    fn a_cable_carrying_the_traffic_does_not_make_the_radio_look_idle() {
        use crate::platform::system_services::Link;

        let services = SystemServices {
            // Everything leaves by the cable…
            link: Some(Link::Wired),
            wireless_enabled: Some(true),
            // …while the radio is joined to a network all the same.
            wireless: Some(WirelessConnection {
                ssid: Some("cocina".to_owned()),
                strength: 72,
            }),
            ..SystemServices::default()
        };
        let controls = controls(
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
        let card = controls
            .iter()
            .find(|control| control.id == ControlId::Wireless)
            .expect("a radio that reports its state has a card");

        assert_eq!(card.label, "Wi-Fi");
        assert_eq!(card.glyph, GLYPH_WIFI_STRENGTH[3]);
        let ControlKind::Switch { on, state } = &card.kind else {
            panic!("the Wi-Fi card is a switch");
        };
        assert!(on);
        assert_eq!(state, "cocina · 72%");
    }

    #[test]
    fn scanning_is_a_control_rather_than_something_the_shell_decides() {
        let services = SystemServices {
            bluetooth: Some(BluetoothState::Powered),
            ..SystemServices::default()
        };
        let rows = controls(
            AudioInputs::default(),
            None,
            &services,
            Vec::new(),
            BluetoothInputs::default(),
        );

        // The list of what is in range stands even with nothing in it, because it is what the
        // scan fills — and the scan itself heads that list, drawn by the runtime on the heading
        // exactly as the Wi-Fi one is. The model's part is offering the list to head.
        assert!(
            rows.iter().any(|row| row.id == ControlId::BluetoothDevices),
            "a powered radio offers the list a scan fills"
        );
        // A press on that scan asks to start looking, and a press while it looks asks to stop:
        // this one runs until it is turned off, unlike Wi-Fi's bounded burst.
        let scan = Control {
            id: ControlId::BluetoothScan,
            section: None,
            glyph: GLYPH_SCAN_IDLE,
            label: "Available devices".to_owned(),
            kind: ControlKind::Scan { busy: false },
        };
        assert_eq!(
            scan.press_intent(None),
            Some(ControlIntent::SetBluetoothScanning(true))
        );
        let busy = Control {
            kind: ControlKind::Scan { busy: true },
            ..scan
        };
        assert_eq!(
            busy.press_intent(None),
            Some(ControlIntent::SetBluetoothScanning(false))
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
        let row = enterprise_control("Campus", "student", "\u{2022}\u{2022}\u{2022}", false);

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
        let row = enterprise_control("Campus", "typed\u{2502}", "secret", false);

        let ControlKind::Prompt { detail, .. } = &row.kind else {
            panic!("an account request must draw as a prompt");
        };
        assert_eq!(detail.as_deref(), Some("typed\u{2502}"));
        assert!(row.label.contains("Campus"));
    }

    #[test]
    fn pressing_an_account_prompt_answers_only_it() {
        let row = enterprise_control("Campus", "student", "hunter2", false);

        assert_eq!(
            row.press_intent(Some(0)),
            Some(ControlIntent::AnswerEnterprise { accept: true })
        );
        assert_eq!(
            row.press_intent(Some(1)),
            Some(ControlIntent::AnswerEnterprise { accept: false })
        );
    }

    #[test]
    fn a_wifi_scan_asks_again_rather_than_answering_nothing() {
        let idle = Control {
            id: ControlId::WifiScan,
            section: None,
            glyph: "\u{f0453}",
            label: "Available networks".into(),
            kind: ControlKind::Scan { busy: false },
        };
        assert_eq!(idle.press_intent(None), Some(ControlIntent::RescanWifi));
        let busy = Control {
            glyph: "\u{f110}",
            kind: ControlKind::Scan { busy: true },
            ..idle
        };
        // Running asks for another rather than answering nothing. There is no stopping a Wi-Fi
        // scan — the daemon offers only RequestScan — and it rate-limits a second one itself,
        // which is the one place that rule belongs.
        assert_eq!(busy.press_intent(None), Some(ControlIntent::RescanWifi));
    }

    /// The panel opens with every section closed, and none of the lists a section hides is read
    /// until one is opened. What the closed rows say has to come from somewhere else, or opening
    /// the panel would show rows that know nothing about the machine.
    #[test]
    fn the_closed_rows_say_what_the_machine_is_doing_without_any_of_the_lists() {
        let services = SystemServices {
            wireless_enabled: Some(true),
            wireless: Some(WirelessConnection {
                ssid: Some("Home".into()),
                strength: 72,
            }),
            bluetooth: Some(BluetoothState::Powered),
            bluetooth_connected: 2,
            ..SystemServices::default()
        };

        // Every list empty, exactly as a freshly opened panel holds them.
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

        let said = |id: ControlId| match &rows
            .iter()
            .find(|row| row.id == id)
            .unwrap_or_else(|| panic!("{id:?} is drawn"))
            .kind
        {
            ControlKind::Switch { state, .. } => state.clone(),
            other => panic!("{id:?} is a switch, not {other:?}"),
        };

        let wireless = said(ControlId::Wireless);
        assert!(
            wireless.contains("Home") && wireless.contains("72"),
            "the network in use comes from the service reading, not from the scan: {wireless:?}"
        );
        let bluetooth = said(ControlId::Bluetooth);
        assert!(
            bluetooth.contains('2'),
            "how many devices are connected comes from the service reading too: {bluetooth:?}"
        );
    }

    #[test]
    fn wifi_has_no_false_empty_state_before_scan_answers() {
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
            Vec::new(),
            BluetoothInputs::default(),
        );
        let wifi = rows
            .iter()
            .find(|row| row.id == ControlId::WifiNetworks)
            .expect("wifi list");
        assert!(matches!(wifi.kind, ControlKind::Devices { ref options } if options.is_empty()));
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
            Vec::new(),
            BluetoothInputs::default(),
        );
        assert!(!rows.iter().any(|row| row.id == ControlId::WifiNetworks));
    }
}

/// One scan control, for a radio that is looking or could be asked to.
///
/// Two radios offer this and both draw it the same way: the mark says whether it is looking, and
/// pressing it means the opposite of whatever that says. Written out twice it was two places for
/// one glyph pair to disagree.
pub(crate) fn scan_control(id: ControlId, label: &str, busy: bool) -> Control {
    Control {
        id,
        section: None,
        glyph: if busy {
            GLYPH_SCAN_BUSY
        } else {
            GLYPH_SCAN_IDLE
        },
        label: label.to_owned(),
        kind: ControlKind::Scan { busy },
    }
}

/// Everything the panel's rows are built from, as one value.
///
/// Seventeen readings passed as seventeen arguments would be seventeen chances to pass them in the
/// wrong order, and they are one fact anyway: what the machine said and what the person is in the
/// middle of doing about it. Borrowed rather than owned, because assembling a row list must not
/// cost a copy of every device on the machine.
///
/// What the shell holds and this does not: no worker, no clock, no scan window. A held slider
/// arrives as the value it is holding, and an attempt in flight as the name it is against — the
/// two facts the rows need, not the machinery behind them.
pub(crate) struct Readings<'a> {
    pub(crate) audio: AudioState,
    pub(crate) outputs: &'a [Device],
    pub(crate) inputs: &'a [Device],
    pub(crate) streams: &'a [Stream],
    /// What the desktop database calls each program, which only the shell has read.
    pub(crate) apps: &'a [AppEntry],
    pub(crate) networks: &'a [Network],
    pub(crate) bluetooth_devices: &'a [BluetoothDevice],
    pub(crate) adapters: &'a [NetworkDevice],
    pub(crate) bluetooth_adapter: Option<&'a AdapterInfo>,
    pub(crate) wired_profiles: &'a [Profile],
    pub(crate) brightness: Option<Brightness>,
    pub(crate) services: &'a SystemServices,
    /// Whether a wireless sweep this panel asked for is still out.
    pub(crate) wifi_scanning: bool,
    /// The object path of a device being joined, so its row can say it is busy.
    pub(crate) joining_device: Option<&'a str>,
    /// The name of a network being joined, for the same reason.
    pub(crate) joining_network: Option<&'a str>,
    /// A slider the person has under their hand, and the value they are holding it at.
    pub(crate) held_slider: Option<(ControlId, u8)>,
}

/// Legacy single-list accordion assembler retained only for unit tests that cover historical
/// section-folding invariants. Production builds assemble each tab directly via [`rows_for_tab`].
#[cfg(test)]
pub(crate) fn rows(readings: &Readings<'_>, open_section: Option<Section>) -> Vec<Control> {
    let mut rows = controls(
        AudioInputs {
            state: readings.audio,
            outputs: readings.outputs.to_vec(),
            inputs: readings.inputs.to_vec(),
            streams: readings.streams.to_vec(),
        },
        readings.brightness,
        readings.services,
        readings.networks.to_vec(),
        BluetoothInputs {
            devices: readings.bluetooth_devices.to_vec(),
        },
    );
    attach_stream_icons(&mut rows, readings.streams, readings.apps);
    if let Some(wired) = readings
        .adapters
        .iter()
        .find(|device| device.adapter == Adapter::Wired)
    {
        let before_wireless = rows
            .iter()
            .position(|row| row.id == ControlId::Wireless)
            .unwrap_or(rows.len());
        rows.insert(before_wireless, ethernet_control(wired));
    }
    for device in readings.adapters {
        match device.adapter {
            Adapter::Wired => {
                rows.push(heading_control("Ethernet info"));
                rows.push(adapter_control(device));
            }
            Adapter::Wireless => {
                let at = rows
                    .iter()
                    .position(|row| {
                        row.id == ControlId::WifiNetworks
                            || row.id == ControlId::Heading("Known networks")
                    })
                    .unwrap_or(rows.len());
                let radio_on = at < rows.len();
                rows.insert(at, heading_control("Wi-Fi info"));
                rows.insert(at + 1, adapter_control(device));
                if radio_on {
                    let available = rows
                        .iter()
                        .rposition(|row| row.id == ControlId::WifiNetworks)
                        .unwrap_or(rows.len());
                    rows.insert(
                        available,
                        scan_control(
                            ControlId::WifiScan,
                            "Available networks",
                            readings.wifi_scanning,
                        ),
                    );
                }
            }
        }
    }
    if let Some(profiles) = wired_profiles_control(readings.wired_profiles) {
        rows.push(heading_control("Connection profiles"));
        rows.push(profiles);
    }
    if let Some(adapter) = readings.bluetooth_adapter {
        let at = rows
            .iter()
            .position(|row| {
                matches!(
                    row.id,
                    ControlId::Heading("Known devices" | "Available devices")
                ) || row.id == ControlId::BluetoothDevices
            })
            .unwrap_or(rows.len());
        rows.insert(at, heading_control("Bluetooth info"));
        rows.insert(at + 1, bluetooth_adapter_control(adapter));
        if let Some(available) = rows
            .iter()
            .rposition(|row| row.id == ControlId::BluetoothDevices)
        {
            rows.insert(
                available,
                scan_control(
                    ControlId::BluetoothScan,
                    "Available devices",
                    adapter.discovering,
                ),
            );
        }
    }
    let mut rows = sectioned(rows, open_section);
    mark_busy(
        &mut rows,
        ControlId::BluetoothDevices,
        readings.joining_device,
    );
    mark_busy(&mut rows, ControlId::WifiNetworks, readings.joining_network);
    apply_held_slider(&mut rows, readings.held_slider);
    rows
}

fn empty_tab_state(glyph: &'static str, label: &'static str) -> Vec<Control> {
    vec![Control {
        id: ControlId::Heading(label),
        section: None,
        glyph,
        label: label.to_owned(),
        kind: ControlKind::Empty {
            detail: String::new(),
        },
    }]
}

fn home_rows(readings: &Readings<'_>) -> Vec<Control> {
    let mut rows = Vec::with_capacity(7);
    if readings.audio.sink.available {
        rows.push(Control {
            id: ControlId::OutputVolume,
            section: None,
            glyph: volume_glyph(readings.audio.sink.volume, readings.audio.sink.muted),
            label: "Volume".to_owned(),
            kind: ControlKind::Slider {
                value: readings.audio.sink.volume,
                muted: readings.audio.sink.muted,
                app: None,
            },
        });
    }
    rows.push(Control {
        id: ControlId::Brightness,
        section: None,
        glyph: GLYPH_BRIGHTNESS,
        label: "Brightness".to_owned(),
        kind: ControlKind::Slider {
            value: readings
                .brightness
                .as_ref()
                .map_or(0, |brightness| brightness.percentage),
            muted: readings.brightness.is_none(),
            app: None,
        },
    });
    if let Some(enabled) = readings.services.wireless_enabled {
        let has_detail = enabled
            || readings
                .adapters
                .iter()
                .any(|device| device.adapter == Adapter::Wireless);
        rows.push(Control {
            id: ControlId::Wireless,
            section: has_detail.then_some(Section::Wifi),
            glyph: wifi_glyph(enabled, readings.services.wireless.as_ref()),
            label: WIRELESS_LABEL.to_owned(),
            kind: ControlKind::Switch {
                on: enabled,
                state: wireless_state(enabled, readings.services.wireless.as_ref()),
            },
        });
    }
    if readings.audio.sink.available {
        rows.push(Control {
            id: ControlId::Output,
            section: Some(Section::Output),
            glyph: volume_glyph(readings.audio.sink.volume, readings.audio.sink.muted),
            label: "Output".to_owned(),
            kind: ControlKind::Info {
                detail: None,
                state: level_state(readings.audio.sink.volume, readings.audio.sink.muted),
                healthy: !readings.audio.sink.muted && readings.audio.sink.volume > 0,
            },
        });
    }
    if readings.audio.source.available {
        rows.push(Control {
            id: ControlId::Input,
            section: Some(Section::Input),
            glyph: if readings.audio.source.muted {
                MICROPHONE_MUTED
            } else {
                MICROPHONE
            },
            label: "Input".to_owned(),
            kind: ControlKind::Info {
                detail: None,
                state: level_state(readings.audio.source.volume, readings.audio.source.muted),
                healthy: !readings.audio.source.muted && readings.audio.source.volume > 0,
            },
        });
    }
    if let Some(bluetooth) = readings.services.bluetooth {
        let has_detail =
            bluetooth == BluetoothState::Powered || readings.bluetooth_adapter.is_some();
        rows.push(Control {
            id: ControlId::Bluetooth,
            section: has_detail.then_some(Section::Bluetooth),
            glyph: if bluetooth == BluetoothState::Powered {
                BLUETOOTH
            } else {
                BLUETOOTH_OFF
            },
            label: "Bluetooth".to_owned(),
            kind: ControlKind::Switch {
                on: bluetooth == BluetoothState::Powered,
                state: match bluetooth {
                    BluetoothState::Powered if readings.services.bluetooth_connected > 0 => {
                        format!("{} connected", readings.services.bluetooth_connected)
                    }
                    BluetoothState::Powered => "Enabled".to_owned(),
                    _ => "Off".to_owned(),
                },
            },
        });
    }
    if let Some(wired) = readings
        .adapters
        .iter()
        .find(|device| device.adapter == Adapter::Wired)
    {
        let mut card = ethernet_control(wired);
        card.section = Some(Section::Ethernet);
        let before_wireless = rows
            .iter()
            .position(|row| row.id == ControlId::Wireless)
            .unwrap_or(rows.len());
        rows.insert(before_wireless, card);
    }
    apply_held_slider(&mut rows, readings.held_slider);
    rows
}

fn wifi_rows(readings: &Readings<'_>) -> Vec<Control> {
    if readings.services.wireless_enabled.is_none() {
        let (label, _) = Tab::Wifi.empty_copy();
        return empty_tab_state(WIFI_OFF, label);
    }
    if readings.services.wireless_enabled == Some(false) {
        return empty_tab_state(WIFI_OFF, "Wi-Fi is off");
    }
    let (known, available) = wifi_network_groups(readings.networks.to_vec());
    let mut rows = Vec::with_capacity(4);
    if !known.is_empty() {
        rows.push(heading_control("Known networks"));
        rows.push(wifi_network_list(known, "Known networks"));
    }
    if readings
        .adapters
        .iter()
        .any(|device| device.adapter == Adapter::Wireless)
    {
        rows.push(scan_control(
            ControlId::WifiScan,
            "Available networks",
            readings.wifi_scanning,
        ));
    }
    rows.push(wifi_network_list(available, "Available networks"));
    mark_busy(&mut rows, ControlId::WifiNetworks, readings.joining_network);
    rows
}

fn bluetooth_rows(readings: &Readings<'_>) -> Vec<Control> {
    if readings.services.bluetooth.is_none() {
        let (label, _) = Tab::Bluetooth.empty_copy();
        return empty_tab_state(BLUETOOTH_OFF, label);
    }
    if readings.services.bluetooth != Some(BluetoothState::Powered) {
        return empty_tab_state(BLUETOOTH_OFF, "Bluetooth is off");
    }
    let mut rows = Vec::with_capacity(5);
    if let Some(adapter) = readings.bluetooth_adapter {
        rows.push(Control {
            id: ControlId::BluetoothAdapter,
            section: None,
            glyph: GLYPH_BLUETOOTH_ADAPTER,
            label: "Discoverable".to_owned(),
            kind: ControlKind::Switch {
                on: adapter.discoverable,
                state: if adapter.discoverable {
                    "Visible to nearby devices".to_owned()
                } else {
                    "Hidden from nearby devices".to_owned()
                },
            },
        });
    }
    let (known, available) = bluetooth_device_groups(readings.bluetooth_devices.to_vec());
    if !known.is_empty() {
        rows.push(heading_control("Known devices"));
        rows.push(bluetooth_device_list(known, "Known devices"));
    }
    if let Some(adapter) = readings.bluetooth_adapter {
        rows.push(scan_control(
            ControlId::BluetoothScan,
            "Available devices",
            adapter.discovering,
        ));
    }
    rows.push(bluetooth_device_list(available, "Available devices"));
    mark_busy(
        &mut rows,
        ControlId::BluetoothDevices,
        readings.joining_device,
    );
    rows
}

fn ethernet_rows(readings: &Readings<'_>) -> Vec<Control> {
    let Some(wired) = readings
        .adapters
        .iter()
        .find(|device| device.adapter == Adapter::Wired)
    else {
        let (label, _) = Tab::Ethernet.empty_copy();
        return empty_tab_state(Tab::Ethernet.glyph(), label);
    };
    if let Some(profiles) = wired_profiles_control(readings.wired_profiles) {
        return vec![heading_control("Connection profiles"), profiles];
    }
    if wired.state.is_connected() {
        empty_tab_state(Tab::Ethernet.glyph(), "Connected")
    } else if wired.carrier {
        empty_tab_state(Tab::Ethernet.glyph(), "Ethernet is off")
    } else {
        empty_tab_state(Tab::Ethernet.glyph(), "No cable connected")
    }
}

fn sound_rows(readings: &Readings<'_>) -> Vec<Control> {
    if !readings.audio.sink.available {
        let (label, _) = Tab::Sound.empty_copy();
        return empty_tab_state(volume_glyph(0, true), label);
    }
    let mut rows = Vec::with_capacity(4 + readings.streams.len());
    rows.push(Control {
        id: ControlId::OutputLevel,
        section: None,
        glyph: volume_glyph(readings.audio.sink.volume, readings.audio.sink.muted),
        label: "Output volume".to_owned(),
        kind: ControlKind::Slider {
            value: readings.audio.sink.volume,
            muted: readings.audio.sink.muted,
            app: None,
        },
    });
    rows.push(heading_control("Output devices"));
    rows.push(device_list(
        ControlId::OutputDevice,
        GLYPH_OUTPUT_DEVICE,
        "Output devices",
        "No output device selected",
        "Connect an output device to select it here",
        readings.outputs.to_vec(),
    ));
    rows.push(heading_control("Application Volumes"));
    if readings.streams.is_empty() {
        rows.push(Control {
            id: ControlId::Streams,
            section: None,
            glyph: GLYPH_STREAM,
            label: "No application audio".to_owned(),
            kind: ControlKind::Empty {
                detail: "No application playback streams are currently available.".to_owned(),
            },
        });
    } else {
        rows.extend(readings.streams.iter().cloned().map(stream_control));
        attach_stream_icons(&mut rows, readings.streams, readings.apps);
    }
    apply_held_slider(&mut rows, readings.held_slider);
    rows
}

fn microphone_rows(readings: &Readings<'_>) -> Vec<Control> {
    if !readings.audio.source.available {
        let (label, _) = Tab::Microphone.empty_copy();
        return empty_tab_state(MICROPHONE_MUTED, label);
    }
    let mut rows = vec![
        Control {
            id: ControlId::InputVolume,
            section: None,
            glyph: if readings.audio.source.muted {
                MICROPHONE_MUTED
            } else {
                MICROPHONE
            },
            label: "Input volume".to_owned(),
            kind: ControlKind::Slider {
                value: readings.audio.source.volume,
                muted: readings.audio.source.muted,
                app: None,
            },
        },
        heading_control("Input devices"),
        device_list(
            ControlId::InputDevice,
            MICROPHONE,
            "Input devices",
            "No input device selected",
            "The active microphone is already selected",
            readings.inputs.to_vec(),
        ),
    ];
    apply_held_slider(&mut rows, readings.held_slider);
    rows
}

/// Builds the rows belonging to one tab of the unified Control Center directly, without
/// constructing or filtering unrelated sections.
///
/// `Home` renders the overview sliders and cards; each detail tab renders only its own controls
/// under its pinned [`TabHeader`]; `Notifications` renders through its dedicated view.
pub(crate) fn rows_for_tab(tab: Tab, readings: &Readings<'_>) -> Vec<Control> {
    match tab {
        Tab::Home => home_rows(readings),
        Tab::Notifications => Vec::new(),
        Tab::Wifi => wifi_rows(readings),
        Tab::Bluetooth => bluetooth_rows(readings),
        Tab::Ethernet => ethernet_rows(readings),
        Tab::Sound => sound_rows(readings),
        Tab::Microphone => microphone_rows(readings),
    }
}

/// Marks the option an attempt is against as busy, wherever it sits.
///
/// Matched on the row's own `name`, which for a device is its object path: the human name is the
/// line under it, and two headsets can share one.
fn mark_busy(rows: &mut [Control], list: ControlId, name: Option<&str>) {
    let Some(name) = name else {
        return;
    };
    for row in rows.iter_mut().filter(|row| row.id == list) {
        if let ControlKind::Devices { options } = &mut row.kind
            && let Some(option) = options.iter_mut().find(|option| option.name == name)
        {
            option.action = RowAction::Busy;
        }
    }
}

#[cfg(test)]
mod row_tests {
    use super::*;
    use crate::platform::network_devices::LinkState;

    fn wireless(on: bool) -> NetworkDevice {
        NetworkDevice {
            adapter: Adapter::Wireless,
            interface: "wlan0".into(),
            address: None,
            state: if on {
                LinkState::Connected
            } else {
                LinkState::Disconnected
            },
            carrier: on,
        }
    }

    fn readings<'a>(
        adapters: &'a [NetworkDevice],
        networks: &'a [Network],
        services: &'a SystemServices,
    ) -> Readings<'a> {
        Readings {
            audio: AudioState::default(),
            outputs: &[],
            inputs: &[],
            streams: &[],
            apps: &[],
            networks,
            bluetooth_devices: &[],
            adapters,
            bluetooth_adapter: None,
            wired_profiles: &[],
            brightness: None,
            services,
            wifi_scanning: false,
            joining_device: None,
            joining_network: None,
            held_slider: None,
        }
    }

    fn wireless_services() -> SystemServices {
        SystemServices {
            wireless_enabled: Some(true),
            ..SystemServices::default()
        }
    }

    /// The adapter's own report opens the wireless stretch, above whatever heads its lists.
    ///
    /// Pushed to the back it could only hang under the lists it explains, and matched against the
    /// list alone it would slide in under a heading and leave that heading over the report.
    #[test]
    fn an_adapter_report_opens_its_stretch_rather_than_trailing_it() {
        let adapters = [wireless(true)];
        let services = wireless_services();
        // Folded, a section's details are hidden; the arrangement is what an open one shows.
        let open = readings(&adapters, &[], &services);
        let built = rows(&open, Some(Section::Wifi));

        let info = built
            .iter()
            .position(|row| row.id == ControlId::Heading("Wi-Fi info"))
            .expect("the wireless stretch is headed by its report");
        let lists = built
            .iter()
            .position(|row| row.id == ControlId::WifiNetworks);
        if let Some(lists) = lists {
            assert!(
                info < lists,
                "the report stands above the lists it explains"
            );
        }
    }

    /// The scan is offered only while the radio is on.
    ///
    /// "Available networks" over a section that already says the radio is off would argue with it.
    #[test]
    fn a_radio_that_is_off_is_not_offered_a_scan() {
        // Off means the radio is switched off, not merely unassociated: a wireless card that
        // is on and joined to nothing still has something to scan for.
        let adapters = [wireless(false)];
        let dark = SystemServices {
            wireless_enabled: Some(false),
            ..SystemServices::default()
        };
        // Asked of an open section: folded, every detail is hidden and the absence proves nothing.
        let open = readings(&adapters, &[], &dark);
        assert!(
            !rows(&open, Some(Section::Wifi))
                .iter()
                .any(|row| row.id == ControlId::WifiScan),
            "a radio that is off has nothing to scan for"
        );

        // And one that is on is offered it, so the assertion above is refusing rather than
        // failing to look.
        let lit_services = wireless_services();
        let lit = readings(&adapters, &[], &lit_services);
        assert!(
            rows(&lit, Some(Section::Wifi))
                .iter()
                .any(|row| row.id == ControlId::WifiScan)
        );
    }

    /// A slider under a hand outranks the last reading.
    ///
    /// This is what keeps the poll from overwriting a drag in progress with a level from before it
    /// started: a stale answer cannot reach the screen because it is not what is drawn.
    #[test]
    fn a_slider_being_held_outranks_what_the_machine_last_said() {
        let services = SystemServices::default();
        let mut base = readings(&[], &[], &services);
        base.brightness = Some(Brightness { percentage: 20 });

        let unheld = rows(&base, None);
        let shown = |built: &[Control]| {
            built.iter().find_map(|row| match row.kind {
                ControlKind::Slider { value, .. } if row.id == ControlId::Brightness => Some(value),
                _ => None,
            })
        };
        assert_eq!(shown(&unheld), Some(20), "the reading, with nothing held");

        base.held_slider = Some((ControlId::Brightness, 75));
        assert_eq!(
            shown(&rows(&base, None)),
            Some(75),
            "and the held value once there is one"
        );
        assert_eq!(
            shown(&rows_for_tab(Tab::Home, &base)),
            Some(75),
            "direct Home builder honors the held slider too"
        );
    }

    /// The same readings build the same rows, which is the whole reason this is a function.
    #[test]
    fn the_same_readings_build_the_same_rows() {
        let adapters = [wireless(true)];
        let services = wireless_services();
        let first = rows(&readings(&adapters, &[], &services), None);
        let again = rows(&readings(&adapters, &[], &services), None);
        assert_eq!(
            first.iter().map(|row| row.id).collect::<Vec<_>>(),
            again.iter().map(|row| row.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn direct_tab_builders_match_expected_controls_and_held_sliders() {
        let adapters = [
            wireless(true),
            NetworkDevice {
                adapter: Adapter::Wired,
                interface: "enp3s0".into(),
                address: Some("10.0.0.2".into()),
                state: LinkState::Connected,
                carrier: true,
            },
        ];
        let networks = [Network {
            ssid: "Studio".into(),
            strength: 80,
            secured: true,
            known: true,
            active: false,
            enterprise: false,
        }];
        let outputs = [Device {
            name: "sink.0".into(),
            description: "Speakers".into(),
            is_default: true,
        }];
        let inputs = [Device {
            name: "src.0".into(),
            description: "Desk Mic".into(),
            is_default: true,
        }];
        let streams = [Stream {
            id: 7,
            name: "mpv".into(),
            volume: 45,
            muted: false,
            ..Stream::default()
        }];
        let bt_adapter = AdapterInfo {
            name: "hci0".into(),
            powered: true,
            discovering: false,
            discoverable: true,
        };
        let services = SystemServices {
            wireless_enabled: Some(true),
            bluetooth: Some(BluetoothState::Powered),
            bluetooth_connected: 0,
            ..SystemServices::default()
        };
        let mut r = readings(&adapters, &networks, &services);
        r.audio = AudioState {
            sink: crate::platform::audio::Endpoint {
                available: true,
                volume: 50,
                muted: false,
            },
            source: crate::platform::audio::Endpoint {
                available: true,
                volume: 70,
                muted: false,
            },
        };
        r.outputs = &outputs;
        r.inputs = &inputs;
        r.streams = &streams;
        r.bluetooth_adapter = Some(&bt_adapter);
        r.joining_network = Some("Studio");
        r.held_slider = Some((ControlId::OutputLevel, 88));

        let home_ids: Vec<_> = rows_for_tab(Tab::Home, &r)
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(
            home_ids,
            vec![
                ControlId::OutputVolume,
                ControlId::Brightness,
                ControlId::Ethernet,
                ControlId::Wireless,
                ControlId::Output,
                ControlId::Input,
                ControlId::Bluetooth,
            ]
        );
        let wifi = rows_for_tab(Tab::Wifi, &r);
        assert_eq!(
            wifi.iter().map(|c| c.id).collect::<Vec<_>>(),
            vec![
                ControlId::Heading("Known networks"),
                ControlId::WifiNetworks,
                ControlId::WifiScan,
                ControlId::WifiNetworks,
            ]
        );
        if let ControlKind::Devices { options } = &wifi[1].kind {
            assert_eq!(options[0].action, RowAction::Busy);
        } else {
            panic!("expected known network list");
        }
        let bt = rows_for_tab(Tab::Bluetooth, &r);
        assert_eq!(
            bt.iter().map(|c| c.id).collect::<Vec<_>>(),
            vec![
                ControlId::BluetoothAdapter,
                ControlId::BluetoothScan,
                ControlId::BluetoothDevices,
            ]
        );
        let sound = rows_for_tab(Tab::Sound, &r);
        assert_eq!(
            sound.iter().map(|c| c.id).collect::<Vec<_>>(),
            vec![
                ControlId::OutputLevel,
                ControlId::Heading("Output devices"),
                ControlId::OutputDevice,
                ControlId::Heading("Application Volumes"),
                ControlId::Stream(7),
            ]
        );
        assert!(matches!(
            sound[0].kind,
            ControlKind::Slider { value: 88, .. }
        ));
        let mic = rows_for_tab(Tab::Microphone, &r);
        assert_eq!(
            mic.iter().map(|c| c.id).collect::<Vec<_>>(),
            vec![
                ControlId::InputVolume,
                ControlId::Heading("Input devices"),
                ControlId::InputDevice,
            ]
        );
        assert!(rows_for_tab(Tab::Notifications, &r).is_empty());
    }

    /// Both radios draw the scan the same way, which is why there is one builder for it.
    #[test]
    fn a_scan_control_says_what_the_radio_is_doing() {
        let idle = scan_control(ControlId::WifiScan, "Available networks", false);
        let busy = scan_control(ControlId::BluetoothScan, "Available devices", true);
        assert_eq!(idle.glyph, GLYPH_SCAN_IDLE);
        assert_eq!(busy.glyph, GLYPH_SCAN_BUSY);
        assert!(matches!(idle.kind, ControlKind::Scan { busy: false }));
        assert!(matches!(busy.kind, ControlKind::Scan { busy: true }));
    }
}
