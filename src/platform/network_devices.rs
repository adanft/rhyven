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
            // Only the stages on the way up. What lies above `activated` is the way back down —
            // deactivating, and failed — and a device that failed is not one still trying: it
            // stops there. Reading those as waiting left "Connecting" on the card for as long as
            // the device sat in them, which after a refused password is until something else
            // moves it.
            state if state < STATE_ACTIVATED => Self::Connecting,
            _ => Self::Disconnected,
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
    /// The port this profile is pinned to, when it is pinned to one at all.
    ///
    /// NetworkManager stores it as `connection.interface-name`, and a profile carrying one can
    /// only ever be applied to a device by that exact name — asked to apply it on a machine with
    /// no such device, the daemon finds nothing compatible and refuses. An absent key and the
    /// empty string it also spells absence as both arrive here as `None`, which means the
    /// opposite: bound to no particular port, so any compatible one will carry it.
    pub interface: Option<String>,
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
                // Absent for a profile bound to no particular port, and NetworkManager writes
                // that absence two ways — no key at all, or the key set to nothing. Both are the
                // same fact and both have to read as `None`, or an empty name would be matched
                // against every device and answer for none of them.
                interface: settings(&["connection", "interface-name"])
                    .filter(|interface| !interface.is_empty()),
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

/// Which saved profile the wired toggle is addressed to, or nothing when none can carry it.
///
/// Pure on purpose. This is the whole of the decision that toggle makes, and it used to live
/// behind a bus the test build replaces with `None` — so the entire choice was dead code under
/// `cargo test`, and the enable side drifted into picking a profile no device on this machine
/// could accept without anything noticing.
///
/// Off is identification: the profile that is applied is the one there is to take down. On is
/// meant to be the inverse of that, and is resolved in this order:
///
/// 1. the exact profile the last "off" took down, so a link switched off and on again comes back
///    as itself rather than as whatever happens to sort first;
/// 2. failing that — a panel just opened, or a profile since deleted — the first profile some
///    wired device this machine actually has could carry.
///
/// Nothing is chosen when nothing qualifies, and that is deliberate. A profile pinned to a port
/// that is not here is refused by the daemon, which from the panel looks exactly like a press
/// that did nothing: the toggle springs back and every retry picks the same dead profile again.
/// Choosing none at least fails once and says why.
pub(crate) fn wired_toggle_target<'a>(
    profiles: &'a [Profile],
    devices: &[NetworkDevice],
    remembered: Option<&str>,
    up: bool,
) -> Option<&'a Profile> {
    if !up {
        return profiles.iter().find(|profile| profile.active);
    }
    remembered
        .and_then(|path| profiles.iter().find(|profile| profile.path == path))
        .filter(|profile| carriable(profile, devices))
        .or_else(|| profiles.iter().find(|profile| carriable(profile, devices)))
}

/// Whether some wired device this machine actually has could accept this profile.
///
/// A profile pinned to a name no present device answers to has no compatible device to be applied
/// to, so activating it fails before anything happens. A profile pinned to nothing is bound to no
/// particular port and stays a candidate — being unpinned is not being broken.
fn carriable(profile: &Profile, devices: &[NetworkDevice]) -> bool {
    let Some(interface) = profile.interface.as_deref() else {
        return true;
    };
    devices
        .iter()
        .any(|device| device.adapter == Adapter::Wired && device.interface == interface)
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

    /// What is above `activated` is not on its way up.
    #[test]
    fn a_device_that_stopped_is_not_a_device_still_trying() {
        // Deactivating is on its way down, and failed has arrived: neither is a wait that ends on
        // its own. Reading them as waiting is what left "Connecting" under a radio that had
        // already given up on a refused password, with nothing coming to correct it.
        for state in [110, 120] {
            assert_eq!(
                LinkState::from_wire(state),
                LinkState::Disconnected,
                "state {state} is not a device still connecting"
            );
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
        // The enumeration has grown before, and whatever it grows by has to leave a label on the
        // card rather than blanking it.
        //
        // A value above `activated` reads as not connected rather than as a wait. That used to be
        // the other way round, on the reasoning that an unknown value reading as a wait is only
        // wrong for a second — true of the stages on the way up, and not true of the two that are
        // already defined above it: deactivating is on its way down and failed has arrived. The
        // structure of the enumeration is what decides it, not the novelty of the number.
        assert_eq!(LinkState::from_wire(u32::MAX), LinkState::Disconnected);
        assert_eq!(LinkState::from_wire(u32::MAX).label(), "Not connected");
        // Below it, an unknown stage is still a wait, which is what that reasoning was for.
        assert_eq!(LinkState::from_wire(95), LinkState::Connecting);
    }

    fn saved(name: &str, interface: Option<&str>, active: bool) -> Profile {
        Profile {
            name: name.to_owned(),
            path: format!("/org/freedesktop/NetworkManager/Settings/{name}"),
            interface: interface.map(str::to_owned),
            active,
        }
    }

    fn present(interface: &str) -> NetworkDevice {
        NetworkDevice {
            adapter: Adapter::Wired,
            interface: interface.to_owned(),
            address: None,
            state: LinkState::Disconnected,
            carrier: true,
        }
    }

    #[test]
    fn turning_ethernet_back_on_skips_a_profile_pinned_to_a_port_this_machine_does_not_have() {
        // The bug, exactly as it was found. Two saved profiles, neither applied because the link
        // is down, and the list arrives alphabetically: "Ethernet manual" sorts above "Wired
        // connection 1" and is pinned to `enp5s0`, a port that does not exist here. Taking the
        // first was silently correct only while the link was up and the applied one sorted first;
        // with nothing applied it picked a profile NetworkManager has no device for, refused the
        // activation, and left the toggle to spring back forever.
        let profiles = [
            saved("Ethernet manual", Some("enp5s0"), false),
            saved("Wired connection 1", Some("enp6s0"), false),
        ];
        let devices = [present("enp6s0")];

        let chosen = wired_toggle_target(&profiles, &devices, None, true).expect("a profile");

        assert_eq!(chosen.name, "Wired connection 1");
    }

    #[test]
    fn turning_ethernet_off_targets_the_profile_that_is_applied() {
        // Off has never had to guess: exactly one profile is up, and it is the one to take down.
        let profiles = [
            saved("Ethernet manual", Some("enp5s0"), false),
            saved("Wired connection 1", Some("enp6s0"), true),
        ];
        let devices = [present("enp6s0")];

        let chosen = wired_toggle_target(&profiles, &devices, None, false).expect("a profile");

        assert_eq!(chosen.name, "Wired connection 1");
        // And with nothing applied there is nothing to take down, rather than something to guess.
        let idle = [saved("Wired connection 1", Some("enp6s0"), false)];
        assert!(wired_toggle_target(&idle, &devices, None, false).is_none());
    }

    #[test]
    fn a_link_switched_off_and_on_again_comes_back_as_the_same_profile() {
        // The property the toggle is supposed to have: on is the inverse of off. Two profiles the
        // same port can carry, so the interface filter cannot be what decides it — only the
        // memory of what was taken down can.
        let devices = [present("enp6s0")];
        let up = [
            saved("Home", Some("enp6s0"), false),
            saved("Office", Some("enp6s0"), true),
        ];

        let taken_down = wired_toggle_target(&up, &devices, None, false).expect("a profile");
        let remembered = taken_down.path.clone();

        let down = [
            saved("Home", Some("enp6s0"), false),
            saved("Office", Some("enp6s0"), false),
        ];
        let back =
            wired_toggle_target(&down, &devices, Some(&remembered), true).expect("a profile");

        assert_eq!(back.path, remembered);
        assert_eq!(back.name, "Office");
        // Without the memory the alphabet decides instead, which is a different profile — so the
        // assertion above is about the memory and not about the ordering.
        let guessed = wired_toggle_target(&down, &devices, None, true).expect("a profile");
        assert_eq!(guessed.name, "Home");
    }

    #[test]
    fn a_remembered_profile_that_is_gone_falls_back_to_the_list() {
        // A profile deleted while the link was down. The memory names nothing that still exists,
        // so the choice is made again from what does rather than refused.
        let devices = [present("enp6s0")];
        let profiles = [saved("Wired connection 1", Some("enp6s0"), false)];

        let chosen = wired_toggle_target(&profiles, &devices, Some("/gone"), true).expect("one");

        assert_eq!(chosen.name, "Wired connection 1");
    }

    #[test]
    fn a_profile_pinned_to_nothing_stays_a_candidate() {
        // No `connection.interface-name` means bound to no particular port, not broken. Filtering
        // it out would leave a machine whose only saved profile is unpinned unable to come back
        // up at all.
        let profiles = [saved("Wired connection 1", None, false)];
        let devices = [present("enp6s0")];

        assert!(wired_toggle_target(&profiles, &devices, None, true).is_some());
        // The same for a machine reporting no wired device at the moment: nothing is being
        // claimed about a profile that names no port.
        assert!(wired_toggle_target(&profiles, &[], None, true).is_some());
    }

    #[test]
    fn a_profile_pinned_to_a_port_that_is_not_here_is_never_chosen_even_alone() {
        // Better to choose nothing than to choose a profile the daemon will refuse. Nothing is a
        // failure the panel can report once; the refusal is a press that looks like it worked.
        let orphans = [
            saved("Ethernet manual", Some("enp5s0"), false),
            saved("Ethernet manual 2", Some("enp5s0"), false),
        ];

        assert!(wired_toggle_target(&orphans, &[present("enp6s0")], None, true).is_none());
        // Including when the memory names it: a port can be unplugged between off and on.
        let remembered = orphans[0].path.clone();
        assert!(
            wired_toggle_target(&orphans, &[present("enp6s0")], Some(&remembered), true).is_none()
        );
    }

    #[test]
    fn a_wired_profile_is_not_carried_by_a_wireless_device_of_the_same_name() {
        // Matching on the name alone would let a wired profile pinned to a radio's interface look
        // carriable. Nothing here can carry it, and saying so is the point of the check.
        let profiles = [saved("Wired connection 1", Some("wlo1"), false)];
        let radio = [NetworkDevice {
            adapter: Adapter::Wireless,
            interface: "wlo1".to_owned(),
            address: None,
            state: LinkState::Disconnected,
            carrier: true,
        }];

        assert!(wired_toggle_target(&profiles, &radio, None, true).is_none());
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
    #[ignore = "live session: reads NetworkManager on the system bus; cargo test -- --ignored"]
    fn reading_the_live_profiles_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        for profile in profiles(&bus) {
            println!(
                "{} active={} interface={} {}",
                profile.name,
                profile.active,
                profile.interface.as_deref().unwrap_or("-"),
                profile.path
            );
        }
    }

    #[test]
    #[ignore = "live session: reads NetworkManager on the system bus; cargo test -- --ignored"]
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
