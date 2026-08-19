//! The machine's own network adapters, as opposed to what is in range.
//!
//! `wifi` answers "what can I join"; this answers "what am I". They are different questions and a
//! user asks them at different moments — one when the connection is fine and they want a better
//! one, the other when it is not and they want to know which part is broken.
//!
//! Read from NetworkManager, which already knows the interface name, whether the radio or the
//! cable is there, and what address the link ended up with. Reading `/sys` instead would mean
//! reimplementing that correlation, and getting a different answer than the daemon the rest of
//! this panel talks to.

use super::system_bus::{Call, Property, SystemBus};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
const IP4_CONFIG: &str = "org.freedesktop.NetworkManager.IP4Config";

/// `NM_DEVICE_TYPE_ETHERNET` and `NM_DEVICE_TYPE_WIFI`.
const DEVICE_TYPE_ETHERNET: u32 = 1;
const DEVICE_TYPE_WIFI: u32 = 2;

/// The `NM_DEVICE_STATE` values this panel distinguishes. NetworkManager defines fourteen; the
/// ones between them are stages of the same three answers a person is actually asking for.
const STATE_UNMANAGED: u32 = 10;
const STATE_UNAVAILABLE: u32 = 20;
const STATE_DISCONNECTED: u32 = 30;
const STATE_ACTIVATED: u32 = 100;

/// Which kind of adapter this is. Only the two a person has an opinion about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Adapter {
    Wireless,
    Wired,
}

/// What an adapter is currently doing, reduced to what a card can say in one word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkState {
    /// No radio, no cable, or a device NetworkManager is not managing.
    Unavailable,
    /// Present and idle.
    Disconnected,
    /// On its way, which is every stage between the two above and below.
    Connecting,
    Connected,
}

impl LinkState {
    /// Reduces one of NetworkManager's fourteen states.
    ///
    /// The intermediate ones are deliberately collapsed: "preparing", "configuring", "needs
    /// authentication" and "checking connectivity" are stages of the same wait, and naming each
    /// would flicker four labels through a card in the second it takes to associate.
    fn from_wire(state: u32) -> Self {
        match state {
            0..=STATE_UNAVAILABLE => Self::Unavailable,
            STATE_DISCONNECTED => Self::Disconnected,
            STATE_ACTIVATED => Self::Connected,
            _ => Self::Connecting,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Unavailable => "Unavailable",
            Self::Disconnected => "Not connected",
            Self::Connecting => "Connecting",
            Self::Connected => "Connected",
        }
    }

    pub(crate) const fn is_connected(self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// One adapter this machine has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NetworkDevice {
    pub adapter: Adapter,
    /// The kernel's name for it — `wlo1`, `enp6s0`. Shown as-is: it is what every other tool on
    /// the machine calls it, and renaming it here would make the two stop agreeing.
    pub interface: String,
    /// The IPv4 address the link ended up with, without its prefix. Absent when there is none,
    /// which is ordinary for an adapter that is present but not connected.
    pub address: Option<String>,
    pub state: LinkState,
    /// Whether a cable is in. Always true for a wireless adapter, which has no cable to report.
    pub carrier: bool,
}

/// Every adapter a person has an opinion about, wired first.
///
/// Bridges, loopback, virtual interfaces and the peer-to-peer shadow device a wireless card
/// publishes are all skipped. They are real devices and NetworkManager is right to list them, but
/// a panel that showed `br-ac87ad8e33c4` beside the laptop's own wifi would be answering a
/// question about containers to somebody asking about their internet.
pub(crate) fn devices(bus: &SystemBus) -> Vec<NetworkDevice> {
    let mut devices: Vec<NetworkDevice> = bus
        .path_array(Property {
            service: NM,
            path: NM_ROOT,
            interface: NM,
            name: "Devices",
        })
        .into_iter()
        .filter_map(|path| read(bus, &path))
        .collect();
    // Wired first, then by interface name. A machine with a cable in is usually on it, and a
    // stable order matters more than which is on top: these rows never move under a press.
    devices.sort_by(|left, right| {
        left.adapter
            .cmp(&right.adapter)
            .then(left.interface.cmp(&right.interface))
    });
    devices
}

impl Ord for Adapter {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl PartialOrd for Adapter {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Adapter {
    const fn rank(self) -> u8 {
        match self {
            Self::Wired => 0,
            Self::Wireless => 1,
        }
    }

    /// The mark this adapter wears, following whether its link is up: a plugged port and an
    /// unplugged one are different pictures, exactly as the reference draws them.
    pub(crate) const fn glyph(self, connected: bool) -> &'static str {
        match (self, connected) {
            (Self::Wired, true) => "\u{f0201}",
            (Self::Wired, false) => "\u{f0202}",
            (Self::Wireless, true) => "\u{f0928}",
            (Self::Wireless, false) => "\u{f092f}",
        }
    }
}

fn read(bus: &SystemBus, path: &str) -> Option<NetworkDevice> {
    let adapter = match bus.u32(Property {
        service: NM,
        path,
        interface: DEVICE,
        name: "DeviceType",
    })? {
        DEVICE_TYPE_ETHERNET => Adapter::Wired,
        DEVICE_TYPE_WIFI => Adapter::Wireless,
        _ => return None,
    };
    let interface = bus.string(Property {
        service: NM,
        path,
        interface: DEVICE,
        name: "Interface",
    })?;
    let state = LinkState::from_wire(
        bus.u32(Property {
            service: NM,
            path,
            interface: DEVICE,
            name: "State",
        })
        .unwrap_or(STATE_UNMANAGED),
    );
    // A wireless card publishes a second device for peer-to-peer connections. It reports the
    // same radio under a name nobody recognises, so showing both would be showing one adapter
    // twice — and the shadow is the one that is always disconnected.
    if interface.starts_with("p2p-") {
        return None;
    }
    Some(NetworkDevice {
        address: address(bus, path),
        carrier: match adapter {
            Adapter::Wireless => true,
            Adapter::Wired => bus
                .bool(Property {
                    service: NM,
                    path,
                    interface: WIRED,
                    name: "Carrier",
                })
                .unwrap_or(false),
        },
        adapter,
        interface,
        state,
    })
}

/// The IPv4 address a device ended up with, bare.
///
/// NetworkManager reports it with its prefix in a separate field rather than in the string, so
/// there is nothing to strip — but the address only exists once the link is up, and a device that
/// is present and idle correctly has none.
fn address(bus: &SystemBus, path: &str) -> Option<String> {
    let config = bus
        .string(Property {
            service: NM,
            path,
            interface: DEVICE,
            name: "Ip4Config",
        })
        .filter(|path| path != "/")?;
    bus.first_dictionary_string(
        Property {
            service: NM,
            path: &config,
            interface: IP4_CONFIG,
            name: "AddressData",
        },
        "address",
    )
}

const SETTINGS: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS_INTERFACE: &str = "org.freedesktop.NetworkManager.Settings";
const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const ACTIVE_CONNECTION: &str = "org.freedesktop.NetworkManager.Connection.Active";
/// The `connection.type` a saved wired profile carries.
const WIRED_TYPE: &str = "802-3-ethernet";

/// One saved wired profile.
///
/// Wired only. A machine typically has one cable and several profiles for it — home, office, a
/// static address for a lab — and which one is applied is a choice with no other way to make it.
/// Wireless is not listed the same way because joining a network already is the choice, and the
/// list of networks in range is where a person makes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Profile {
    /// The name the user gave it, which is what they will recognise.
    pub name: String,
    /// The settings object, which is what activating one is addressed to.
    pub path: String,
    /// Whether this is the profile currently applied.
    pub active: bool,
}

/// Every saved wired profile, the active one first.
pub(crate) fn profiles(bus: &SystemBus) -> Vec<Profile> {
    let active: Vec<String> = bus
        .path_array(Property {
            service: NM,
            path: NM_ROOT,
            interface: NM,
            name: "ActiveConnections",
        })
        .into_iter()
        .filter_map(|path| {
            bus.string(Property {
                service: NM,
                path: &path,
                interface: ACTIVE_CONNECTION,
                name: "Connection",
            })
        })
        .collect();

    let mut profiles: Vec<Profile> = bus
        .path_array(Property {
            service: NM,
            path: SETTINGS,
            interface: SETTINGS_INTERFACE,
            name: "Connections",
        })
        .into_iter()
        .filter_map(|path| {
            let settings = |keys: &[&str]| {
                bus.call_dictionary_string(
                    Call {
                        service: NM,
                        path: &path,
                        interface: CONNECTION,
                        method: "GetSettings",
                    },
                    keys,
                )
            };
            if settings(&["connection", "type"])? != WIRED_TYPE {
                return None;
            }
            Some(Profile {
                name: settings(&["connection", "id"])?,
                active: active.contains(&path),
                path,
            })
        })
        .collect();
    // The applied one first, then alphabetically. Which profile is on is the thing being looked
    // for, and everything under it is an alternative rather than a continuation.
    profiles.sort_by(|left, right| {
        right
            .active
            .cmp(&left.active)
            .then(left.name.cmp(&right.name))
    });
    profiles
}

/// Applies a saved profile, or takes down whichever is applied.
///
/// Reports only that the request was accepted. Bringing a link up takes seconds and can fail on a
/// cable that is not in, so the answer the user cares about arrives through the same re-read that
/// redraws the panel.
pub(crate) fn set_profile_active(bus: &SystemBus, path: &str, active: bool) -> bool {
    if active {
        // A null device and a null specific object let NetworkManager choose, which for a wired
        // profile means the one interface it is bound to.
        return bus.call(
            Call {
                service: NM,
                path: NM_ROOT,
                interface: NM,
                method: "ActivateConnection",
            },
            SystemBus::three_path_argument(path, "/", "/"),
        );
    }
    let Some(connection) = active_connection_for(bus, path) else {
        return false;
    };
    bus.call(
        Call {
            service: NM,
            path: NM_ROOT,
            interface: NM,
            method: "DeactivateConnection",
        },
        SystemBus::path_argument(&connection),
    )
}

/// The live object for a saved profile, which is what deactivating is addressed to.
fn active_connection_for(bus: &SystemBus, path: &str) -> Option<String> {
    bus.path_array(Property {
        service: NM,
        path: NM_ROOT,
        interface: NM,
        name: "ActiveConnections",
    })
    .into_iter()
    .find(|active| {
        bus.string(Property {
            service: NM,
            path: active,
            interface: ACTIVE_CONNECTION,
            name: "Connection",
        })
        .as_deref()
            == Some(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_states_between_the_named_ones_all_read_as_waiting() {
        // "Preparing", "configuring", "needs authentication" and "checking connectivity" are
        // stages of one wait. Naming each would flicker four labels through a card in the second
        // it takes to associate.
        for state in [40, 50, 60, 70, 80, 90] {
            assert_eq!(LinkState::from_wire(state), LinkState::Connecting);
        }
    }

    #[test]
    fn a_device_nobody_manages_reads_as_unavailable() {
        // Same as no radio and no cable, because the answer to "why is this not working" is the
        // same: not this panel's to fix.
        assert_eq!(
            LinkState::from_wire(STATE_UNMANAGED),
            LinkState::Unavailable
        );
        assert_eq!(
            LinkState::from_wire(STATE_UNAVAILABLE),
            LinkState::Unavailable
        );
        assert_eq!(LinkState::from_wire(0), LinkState::Unavailable);
    }

    #[test]
    fn only_the_two_named_states_read_as_themselves() {
        assert_eq!(
            LinkState::from_wire(STATE_DISCONNECTED),
            LinkState::Disconnected
        );
        assert_eq!(LinkState::from_wire(STATE_ACTIVATED), LinkState::Connected);
        assert!(LinkState::from_wire(STATE_ACTIVATED).is_connected());
        assert!(!LinkState::from_wire(STATE_DISCONNECTED).is_connected());
    }

    #[test]
    fn a_state_network_manager_has_not_defined_yet_still_says_something() {
        // The enumeration has grown before. An unknown value reading as a wait is wrong for one
        // second; reading as nothing at all would blank the card.
        assert_eq!(LinkState::from_wire(u32::MAX), LinkState::Connecting);
    }

    #[test]
    fn wired_sorts_before_wireless() {
        // A machine with a cable in is usually on it.
        let mut adapters = [Adapter::Wireless, Adapter::Wired];
        adapters.sort();

        assert_eq!(adapters, [Adapter::Wired, Adapter::Wireless]);
    }

    #[test]
    fn each_adapter_has_its_own_glyph() {
        assert_ne!(Adapter::Wired.glyph(true), Adapter::Wireless.glyph(true));
        assert_ne!(Adapter::Wired.glyph(true), Adapter::Wired.glyph(false));
    }

    #[test]
    fn every_state_says_something_and_no_two_say_the_same() {
        // A card reads one of these and nothing else, so a blank or a duplicate is a card that
        // cannot tell the user which of two situations they are in.
        let mut labels = [
            LinkState::Unavailable,
            LinkState::Disconnected,
            LinkState::Connecting,
            LinkState::Connected,
        ]
        .map(LinkState::label);
        assert!(labels.iter().all(|label| !label.is_empty()));

        labels.sort_unstable();
        let distinct = labels.len();
        let mut deduped = labels.to_vec();
        deduped.dedup();

        assert_eq!(deduped.len(), distinct);
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;

    /// Reads whatever adapters this machine actually has.
    ///
    /// Asserts nothing: a container has no NetworkManager, and a desktop has no wireless card.
    /// What it proves is that the device walk, the state read and the nested address lookup match
    /// what the daemon publishes — the last of which is three levels deep and cannot be checked
    /// any other way.
    /// Lists the saved wired profiles this machine actually has.
    ///
    /// Asserts nothing — a machine may have none. What it proves is that the two-level dictionary
    /// walk through a method reply agrees with what NetworkManager stores, which is the one read
    /// on this client that is not a property.
    #[test]
    fn reading_the_live_profiles_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        for profile in profiles(&bus) {
            println!(
                "{} active={} {}",
                profile.name, profile.active, profile.path
            );
        }
    }

    #[test]
    fn reading_the_live_adapters_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        for device in devices(&bus) {
            println!(
                "{} {:?} {} carrier={} {}",
                device.interface,
                device.adapter,
                device.state.label(),
                device.carrier,
                device.address.unwrap_or_else(|| "-".into())
            );
        }
    }
}
