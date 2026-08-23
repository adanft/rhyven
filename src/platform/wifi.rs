//! Wireless networks: what is in range, and joining one.
//!
//! Listing goes through NetworkManager's D-Bus objects, which is where the scan results already
//! live. Joining goes through `nmcli`, and that split is deliberate: activating a connection over
//! D-Bus means building a nested settings dictionary by hand, while `nmcli` already knows how to
//! reuse a saved network, prompt the daemon for a secret, and create a profile when there is
//! none. That is a lot of behaviour to reimplement badly, and it is the same reasoning that keeps
//! audio on `pactl` and the wallpaper on its own tool.

use super::system_bus::{Call, Property, SystemBus};
use std::process::{Command, Stdio};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";

/// `NM_DEVICE_TYPE_WIFI`.
const DEVICE_TYPE_WIFI: u32 = 2;
/// `NM_802_11_AP_FLAGS_PRIVACY` — the access point expects a key.
const AP_FLAGS_PRIVACY: u32 = 0x1;
/// `NM_802_11_AP_SEC_KEY_MGMT_802_1X` — the access point authenticates against a directory rather
/// than against a shared password. It appears in either the WPA or the RSN flags depending on
/// which generation the network offers, and either one means the same thing here.
const AP_SEC_KEY_MGMT_802_1X: u32 = 0x200;

/// One network in range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Network {
    pub ssid: String,
    /// Signal strength as a percentage, which is how NetworkManager already reports it.
    pub strength: u8,
    pub secured: bool,
    /// Whether joining it means an account rather than a password.
    ///
    /// A university or an office network authenticates each person separately, which needs a
    /// name alongside the secret — and a profile that says so, since the two are not
    /// interchangeable and a shell that sent a password where an account was wanted would fail
    /// with nothing on screen to say why.
    pub enterprise: bool,
    /// Whether this is the network currently carrying traffic.
    pub active: bool,
    /// Whether NetworkManager has a saved profile for it: joining asks no password, and there
    /// is something to forget.
    pub known: bool,
}

/// Every network in range, strongest first and without duplicates.
///
/// One physical network usually answers from several access points — a mesh, a repeater, two
/// bands. They share an SSID and joining any of them joins the same network, so the strongest is
/// kept and the rest dropped: a list that showed the same name four times would be asking the
/// user to choose between things that are not choices.
pub(crate) fn networks(bus: &SystemBus) -> Vec<Network> {
    let Some(device) = wireless_device(bus) else {
        return Vec::new();
    };
    let active = active_access_point(bus, &device);
    let known = known_networks();
    let mut networks: Vec<Network> = Vec::new();

    for path in bus.path_array(Property {
        service: NM,
        path: &device,
        interface: WIRELESS,
        name: "AccessPoints",
    }) {
        let Some(ssid) = bus.byte_string(Property {
            service: NM,
            path: &path,
            interface: ACCESS_POINT,
            name: "Ssid",
        }) else {
            // A hidden network answers with an empty SSID. There is nothing to label it with and
            // nothing a press on it could join, so it is not offered.
            continue;
        };
        let candidate = Network {
            strength: bus
                .u8(Property {
                    service: NM,
                    path: &path,
                    interface: ACCESS_POINT,
                    name: "Strength",
                })
                .unwrap_or(0)
                .min(100),
            secured: bus
                .u32(Property {
                    service: NM,
                    path: &path,
                    interface: ACCESS_POINT,
                    name: "Flags",
                })
                .is_some_and(|flags| flags & AP_FLAGS_PRIVACY != 0),
            enterprise: ["WpaFlags", "RsnFlags"].iter().any(|name| {
                bus.u32(Property {
                    service: NM,
                    path: &path,
                    interface: ACCESS_POINT,
                    name,
                })
                .is_some_and(|flags| flags & AP_SEC_KEY_MGMT_802_1X != 0)
            }),
            active: active.as_deref() == Some(path.as_str()),
            known: known.contains(&ssid),
            ssid,
        };
        merge(&mut networks, candidate);
    }

    networks.sort_by(|left, right| {
        // The one in use first, then by strength. A user opening this list is either checking
        // what they are on or looking for something better, and both put the current one at the
        // top of what matters.
        right
            .active
            .cmp(&left.active)
            .then(right.strength.cmp(&left.strength))
    });
    networks
}

/// Keeps the strongest sighting of each SSID.
fn merge(networks: &mut Vec<Network>, candidate: Network) {
    match networks
        .iter_mut()
        .find(|existing| existing.ssid == candidate.ssid)
    {
        Some(existing) => {
            // Active outranks strength: whichever access point is actually carrying traffic is
            // the one the user is on, however loud its neighbour is.
            if candidate.active || (!existing.active && candidate.strength > existing.strength) {
                *existing = candidate;
            }
        }
        None => networks.push(candidate),
    }
}

/// Asks the adapter to look again for what is in range.
///
/// Reports only whether the request was accepted. A scan takes seconds, and what comes back is
/// an access-point list that the panel is already re-reading on its own clock — so there is
/// nothing here to wait for and nothing to hand back.
///
/// NetworkManager refuses one that arrives too soon after the last, which is the rate limit
/// this shell wants and does not have to keep for itself: a refusal costs an unchanged list,
/// which is what the user would have seen anyway.
pub(crate) fn request_scan(bus: &SystemBus) -> bool {
    let Some(device) = wireless_device(bus) else {
        return false;
    };
    bus.call(
        Call {
            service: NM,
            path: &device,
            interface: WIRELESS,
            method: "RequestScan",
        },
        SystemBus::no_options_argument(),
    )
}

fn wireless_device(bus: &SystemBus) -> Option<String> {
    bus.path_array(Property {
        service: NM,
        path: NM_ROOT,
        interface: NM,
        name: "Devices",
    })
    .into_iter()
    .find(|path| {
        bus.u32(Property {
            service: NM,
            path,
            interface: DEVICE,
            name: "DeviceType",
        }) == Some(DEVICE_TYPE_WIFI)
    })
}

fn active_access_point(bus: &SystemBus, device: &str) -> Option<String> {
    bus.string(Property {
        service: NM,
        path: device,
        interface: WIRELESS,
        name: "ActiveAccessPoint",
    })
    .filter(|path| path != "/")
}

/// Asks NetworkManager to join a network, with a password when one is supplied.
///
/// Reports only whether the request was accepted, not whether the network came up: association
/// takes seconds and can fail on a wrong key, so the answer the user actually cares about arrives
/// through the same property changes that already redraw the panel.
///
/// The SSID and password are passed as separate arguments to a process, never interpolated into a
/// shell — a network name is chosen by whoever runs the access point, and treating one as text to
/// be parsed would put that choice inside this machine's command line.
/// The names of the wireless profiles NetworkManager has saved.
///
/// What "known" means for a network in range: joining it again needs no password, and there is
/// a profile to forget. Read through nmcli rather than another page of D-Bus plumbing, exactly
/// as joining already goes through it.
pub(crate) fn known_networks() -> Vec<String> {
    let output = Command::new("nmcli")
        .args(["-t", "-f", "NAME,TYPE", "connection", "show"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    let Ok(listing) = String::from_utf8(output.stdout) else {
        return Vec::new();
    };
    listing
        .lines()
        .filter_map(|line| {
            let (name, kind) = line.rsplit_once(':')?;
            kind.contains("wireless").then(|| name.to_owned())
        })
        .collect()
}

/// Forgets a saved network: the profile is deleted, and joining again asks for the key.
pub(crate) fn forget(ssid: &str) -> bool {
    if ssid.is_empty() {
        return false;
    }
    spawn_forget(ssid)
}

#[cfg(not(test))]
fn spawn_forget(ssid: &str) -> bool {
    Command::new("nmcli")
        .args(["connection", "delete", "id", ssid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// What the test build runs instead: the command is recorded, and no profile is deleted.
#[cfg(test)]
fn spawn_forget(ssid: &str) -> bool {
    crate::platform::machine_writes::record(format!("nmcli connection delete id {ssid}"));
    true
}

pub(crate) fn disconnect(ssid: &str) -> bool {
    if ssid.is_empty() {
        return false;
    }
    spawn_disconnect(ssid)
}

#[cfg(not(test))]
fn spawn_disconnect(ssid: &str) -> bool {
    Command::new("nmcli")
        .args(["connection", "down", "id", ssid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(test)]
fn spawn_disconnect(ssid: &str) -> bool {
    crate::platform::machine_writes::record(format!("nmcli connection down id {ssid}"));
    true
}

pub(crate) fn join(ssid: &str, password: Option<&str>) -> bool {
    if ssid.is_empty() {
        return false;
    }
    spawn_join(ssid, password)
}

#[cfg(not(test))]
fn spawn_join(ssid: &str, password: Option<&str>) -> bool {
    let mut command = Command::new("nmcli");
    command.args(["device", "wifi", "connect", ssid]);
    if let Some(password) = password.filter(|password| !password.is_empty()) {
        command.args(["password", password]);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// What the test build runs instead: the command is recorded, and no network is joined. The
/// password is dropped, not recorded — a secret must not travel into a value a test can hold.
#[cfg(test)]
fn spawn_join(ssid: &str, _password: Option<&str>) -> bool {
    crate::platform::machine_writes::record(format!("nmcli device wifi connect {ssid}"));
    true
}

/// Creates a profile for a network that authenticates against an account, and brings it up.
///
/// Two commands rather than one: `nmcli device wifi connect` can carry a password and nothing
/// else, and an enterprise network needs a method and an identity stored on the profile before
/// anything can authenticate. PEAP with MSCHAPv2 is what is assumed, because it is what almost
/// every university and office deploys and what every other client defaults to — a network using
/// something else needs a profile built by hand, and this refuses rather than guessing twice.
///
/// Every value is passed as its own argument to a process, never interpolated into a shell.
pub(crate) fn join_enterprise(ssid: &str, identity: &str, password: &str) -> bool {
    if ssid.is_empty() || identity.is_empty() || password.is_empty() {
        return false;
    }
    spawn_join_enterprise(ssid, identity, password)
}

#[cfg(not(test))]
fn spawn_join_enterprise(ssid: &str, identity: &str, password: &str) -> bool {
    let added = Command::new("nmcli")
        .args([
            "connection",
            "add",
            "type",
            "wifi",
            "con-name",
            ssid,
            "ssid",
            ssid,
            "wifi-sec.key-mgmt",
            "wpa-eap",
            "802-1x.eap",
            "peap",
            "802-1x.phase2-auth",
            "mschapv2",
            "802-1x.identity",
            identity,
            "802-1x.password",
            password,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !added {
        return false;
    }
    Command::new("nmcli")
        .args(["connection", "up", ssid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// What the test build runs instead: the command is recorded, and no profile is created. The
/// identity and password are dropped, not recorded — a secret must not travel into a value a
/// test can hold.
#[cfg(test)]
fn spawn_join_enterprise(ssid: &str, _identity: &str, _password: &str) -> bool {
    crate::platform::machine_writes::record(format!("nmcli connection add+up {ssid}"));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(ssid: &str, strength: u8, active: bool) -> Network {
        Network {
            enterprise: false,
            ssid: ssid.into(),
            known: false,
            strength,
            secured: true,
            active,
        }
    }

    #[test]
    fn one_network_answering_from_several_points_is_listed_once() {
        let mut networks = Vec::new();
        // A mesh: same name, three radios, different strengths.
        merge(&mut networks, network("Home", 40, false));
        merge(&mut networks, network("Home", 82, false));
        merge(&mut networks, network("Home", 61, false));

        assert_eq!(networks.len(), 1);
        assert_eq!(networks[0].strength, 82);
    }

    #[test]
    fn the_point_actually_carrying_traffic_wins_over_a_louder_one() {
        let mut networks = Vec::new();
        merge(&mut networks, network("Home", 90, false));
        merge(&mut networks, network("Home", 30, true));

        // Whichever radio is associated is the one the user is on, however loud its neighbour is.
        assert_eq!(networks.len(), 1);
        assert!(networks[0].active);
        assert_eq!(networks[0].strength, 30);
    }

    #[test]
    fn distinct_networks_stay_distinct() {
        let mut networks = Vec::new();
        merge(&mut networks, network("Home", 80, false));
        merge(&mut networks, network("Cafe", 40, false));

        assert_eq!(networks.len(), 2);
    }

    #[test]
    fn disconnecting_uses_the_saved_connection_name() {
        crate::platform::machine_writes::taken();

        assert!(disconnect("Home Network"));
        assert_eq!(
            crate::platform::machine_writes::taken(),
            vec!["nmcli connection down id Home Network"]
        );

        assert!(!disconnect(""));
        assert!(crate::platform::machine_writes::taken().is_empty());
    }

    #[test]
    fn joining_an_account_needs_all_three_parts() {
        // A profile created with any of them missing is one that cannot authenticate, and it
        // outlives the moment it was made.
        assert!(!join_enterprise("", "student", "secret"));
        assert!(!join_enterprise("Campus", "", "secret"));
        assert!(!join_enterprise("Campus", "student", ""));
    }

    #[test]
    fn an_account_network_is_marked_by_its_key_management_and_not_by_its_privacy_bit() {
        // Privacy only says a key is wanted. Which kind is a different flag, and treating them
        // as one would send a password where an account was asked for.
        let enterprise = |flags: u32| flags & AP_SEC_KEY_MGMT_802_1X != 0;

        assert!(enterprise(0x200));
        assert!(enterprise(0x201));
        assert!(!enterprise(AP_FLAGS_PRIVACY));
        assert!(!enterprise(0x100));
    }

    #[test]
    fn joining_needs_a_name_to_join() {
        // An empty SSID is what a hidden network reports, and there is nothing to ask for.
        assert!(!join("", None));
    }

    #[test]
    fn the_privacy_flag_is_what_marks_a_network_secured() {
        // Bit zero of the access point's own flags, and nothing inferred from the name.
        let secured = |flags: u32| flags & AP_FLAGS_PRIVACY != 0;

        assert!(secured(0x1));
        assert!(secured(0x401));
        assert!(!secured(0x0));
        assert!(!secured(0x400));
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;
    use crate::platform::system_bus::SystemBus;

    /// Lists whatever is in range right now.
    ///
    /// Asserts nothing — a machine may have no wireless card, or its radio may be off, and both
    /// are ordinary. What it proves is that the device walk and the per-access-point reads match
    /// what NetworkManager actually publishes.
    #[test]
    fn listing_the_live_networks_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        for network in networks(&bus) {
            println!(
                "{} {}% secured={} active={}",
                network.ssid, network.strength, network.secured, network.active
            );
        }
    }
}
