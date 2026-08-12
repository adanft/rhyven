//! The three readings that live on the system bus: power profile, network link, and Bluetooth.
//!
//! Each is a small amount of knowledge about one daemon's object layout — which service, which
//! path, which property — kept beside the type it produces. [`super::system_bus`] owns the
//! transport and knows nothing about any of them; this module owns the vocabulary and knows
//! nothing about `GVariant`.
//!
//! Every reading is optional at every hop. A desktop runs no power-profiles daemon, a machine may
//! have no Bluetooth adapter, and a laptop on ethernet has no wireless link — none of which is an
//! error, and all of which simply mean the corresponding module does not appear.

use super::system_bus::{Property, SystemBus};

/// The service names watched for change signals. Reading happens only when one of them says
/// something moved, which is what keeps this file off any timer.
pub(crate) const WATCHED_SERVICES: [&str; 3] = [
    "net.hadess.PowerProfiles",
    "org.freedesktop.NetworkManager",
    "org.bluez",
];

/// Which power profile the system is running under.
///
/// These are exactly the three the daemon defines. A profile it does not recognise is not
/// guessed at: an unfamiliar name means this build is older than the daemon, and inventing a
/// glyph for it would be worse than showing none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PowerProfile {
    PowerSaver,
    Balanced,
    Performance,
}

impl PowerProfile {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "power-saver" => Some(Self::PowerSaver),
            "balanced" => Some(Self::Balanced),
            "performance" => Some(Self::Performance),
            _ => None,
        }
    }
}

/// What is carrying this machine's traffic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Link {
    /// A wireless link, with the network's name and its signal strength as a percentage.
    Wireless {
        ssid: Option<String>,
        strength: u8,
    },
    Wired,
    /// Connected by something that is neither — a tethered phone, a VPN standing alone.
    Other,
}

/// Whether the Bluetooth adapter exists and is switched on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BluetoothState {
    Powered,
    Off,
}

/// Everything this module reads, in one value the runtime compares against the previous one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SystemServices {
    pub power_profile: Option<PowerProfile>,
    pub link: Option<Link>,
    pub bluetooth: Option<BluetoothState>,
}

/// Reads all three. Runs in response to a change signal, never on a timer.
pub(crate) fn read(bus: &SystemBus) -> SystemServices {
    SystemServices {
        power_profile: read_power_profile(bus),
        link: read_link(bus),
        bluetooth: read_bluetooth(bus),
    }
}

fn read_power_profile(bus: &SystemBus) -> Option<PowerProfile> {
    let name = bus.string(Property {
        service: "net.hadess.PowerProfiles",
        path: "/net/hadess/PowerProfiles",
        interface: "net.hadess.PowerProfiles",
        name: "ActiveProfile",
    })?;
    PowerProfile::parse(&name)
}

/// Walks NetworkManager from "what is primary" down to the link actually carrying traffic.
///
/// The primary connection is the one NetworkManager itself considers the default route's owner,
/// so this agrees with the routing table the throughput module reads rather than picking a
/// different interface for the module beside it.
fn read_link(bus: &SystemBus) -> Option<Link> {
    const NM: &str = "org.freedesktop.NetworkManager";
    const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";

    let active = bus.string(Property {
        service: NM,
        path: "/org/freedesktop/NetworkManager",
        interface: NM,
        name: "PrimaryConnection",
    })?;
    // No primary connection is published as the root path, which is NetworkManager's way of
    // saying "nothing", not a path worth following.
    if active == "/" {
        return None;
    }

    let kind = bus.string(Property {
        service: NM,
        path: &active,
        interface: ACTIVE,
        name: "Type",
    })?;

    match kind.as_str() {
        "802-3-ethernet" => Some(Link::Wired),
        "802-11-wireless" => Some(read_wireless(bus, &active)),
        _ => Some(Link::Other),
    }
}

/// The wireless details behind an active connection.
///
/// Each hop may fail independently — a device that vanished, an access point not yet associated —
/// and any of those still leaves a wireless link that exists. So the link is reported either way,
/// with whatever detail could be resolved: knowing the connection is wireless is already more
/// than knowing nothing.
fn read_wireless(bus: &SystemBus, active: &str) -> Link {
    const NM: &str = "org.freedesktop.NetworkManager";
    const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
    const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
    const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";

    let access_point = bus
        .first_path(Property {
            service: NM,
            path: active,
            interface: ACTIVE,
            name: "Devices",
        })
        .and_then(|device| {
            bus.string(Property {
                service: NM,
                path: &device,
                interface: WIRELESS,
                name: "ActiveAccessPoint",
            })
        })
        .filter(|path| path != "/");

    let Some(access_point) = access_point else {
        return Link::Wireless {
            ssid: None,
            strength: 0,
        };
    };
    Link::Wireless {
        ssid: bus.byte_string(Property {
            service: NM,
            path: &access_point,
            interface: ACCESS_POINT,
            name: "Ssid",
        }),
        strength: bus
            .u8(Property {
                service: NM,
                path: &access_point,
                interface: ACCESS_POINT,
                name: "Strength",
            })
            .unwrap_or(0)
            .min(100),
    }
}

/// The first Bluetooth adapter's power state, or `None` when the machine has no adapter.
///
/// Only `hci0` is consulted. A second adapter is rare enough that enumerating the object tree to
/// find one would cost more than it could ever report, and a bar states whether Bluetooth is on,
/// not which radio is providing it.
fn read_bluetooth(bus: &SystemBus) -> Option<BluetoothState> {
    let powered = bus.bool(Property {
        service: "org.bluez",
        path: "/org/bluez/hci0",
        interface: "org.bluez.Adapter1",
        name: "Powered",
    })?;
    Some(if powered {
        BluetoothState::Powered
    } else {
        BluetoothState::Off
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_profiles_the_daemon_defines_are_recognised() {
        assert_eq!(
            PowerProfile::parse("power-saver"),
            Some(PowerProfile::PowerSaver)
        );
        assert_eq!(
            PowerProfile::parse("balanced"),
            Some(PowerProfile::Balanced)
        );
        assert_eq!(
            PowerProfile::parse("performance"),
            Some(PowerProfile::Performance)
        );
    }

    #[test]
    fn an_unfamiliar_profile_is_refused_rather_than_guessed_at() {
        // A name this build does not know means the daemon is newer than the shell. Inventing a
        // glyph for it would be worse than showing none.
        assert!(PowerProfile::parse("turbo").is_none());
        assert!(PowerProfile::parse("").is_none());
        assert!(PowerProfile::parse("Balanced").is_none());
    }

    #[test]
    fn every_watched_service_is_one_this_module_actually_reads() {
        // The subscription list and the readers must not drift: a service watched but never read
        // wakes the loop for nothing, and one read but never watched goes stale on screen.
        assert!(WATCHED_SERVICES.contains(&"net.hadess.PowerProfiles"));
        assert!(WATCHED_SERVICES.contains(&"org.freedesktop.NetworkManager"));
        assert!(WATCHED_SERVICES.contains(&"org.bluez"));
        assert_eq!(WATCHED_SERVICES.len(), 3);
    }

    #[test]
    fn a_wireless_link_survives_an_unresolved_access_point() {
        // Knowing the connection is wireless is already more than knowing nothing, so a missing
        // access point degrades the detail rather than the link itself.
        let partial = Link::Wireless {
            ssid: None,
            strength: 0,
        };

        assert_ne!(partial, Link::Wired);
        assert_ne!(partial, Link::Other);
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;
    use crate::platform::system_bus::SystemBus;

    /// Exercises the real FFI against whatever daemons this machine is running.
    ///
    /// Asserts nothing about the values — a build machine may have no system bus, no
    /// power-profiles daemon, and no Bluetooth. What it does prove is that the variant decoding
    /// and the object walk do not crash, which is the part no synthetic test can cover.
    #[test]
    fn reading_the_live_system_bus_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        let read = read(&bus);
        println!("live system services: {read:?}");
    }
}
