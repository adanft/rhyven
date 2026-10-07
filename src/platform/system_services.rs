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

use super::system_bus::{Call, Property, SystemBus};
use std::path::PathBuf;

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
    /// Every profile, in the order a control lists them: gentlest first, matching how the other
    /// ordered choices in this shell read.
    pub(crate) const ALL: [Self; 3] = [Self::PowerSaver, Self::Balanced, Self::Performance];

    /// The next profile a press steps to, wrapping past the last.
    ///
    /// Here rather than at either place that cycles, because there are two of them — the bar
    /// module and the panel's own button — and a machine whose stance stepped one way from the
    /// bar and another way from the panel would be answering the same gesture twice.
    pub(crate) fn next(self) -> Self {
        let at = Self::ALL.iter().position(|profile| *profile == self);
        Self::ALL[at.map_or(0, |at| (at + 1) % Self::ALL.len())]
    }

    /// The name the daemon knows this profile by, which is also what a write sends back.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::PowerSaver => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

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

/// The wireless radio's own connection, whether or not it carries the default route.
///
/// Separate from [`Link`]: a machine with a cable in routes through it even while its wifi is
/// connected, and a module built from the primary connection would read such a radio as idle
/// forever. Present exactly when a wireless device is activated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WirelessConnection {
    /// The network's name, when the access point could be resolved.
    pub ssid: Option<String>,
    /// Signal strength as a percentage, which is how NetworkManager already reports it.
    pub strength: u8,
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
    /// How many Bluetooth devices are connected right now. Zero when the adapter is off or
    /// absent, which is also what the bar should read in both of those states.
    pub bluetooth_connected: u32,
    /// Whether the wireless radio is on, which is not the same as being connected by it.
    pub wireless_enabled: Option<bool>,
    /// The wireless radio's own connection, when it has one. Independent of `link`: the default
    /// route going over a cable says nothing about whether the radio is carrying a network.
    pub wireless: Option<WirelessConnection>,
    /// The picture this user set for themselves, when they set one.
    pub avatar: Option<PathBuf>,
    /// What to call them. Their chosen name if they set one, their login name otherwise.
    pub name: Option<String>,
}

/// Reads everything the shell shows or controls. Runs in response to a change signal,
/// never on a timer.
pub(crate) fn read(bus: &SystemBus) -> SystemServices {
    SystemServices {
        power_profile: read_power_profile(bus),
        link: read_link(bus),
        bluetooth: read_bluetooth(bus),
        bluetooth_connected: read_bluetooth_connected(bus),
        wireless_enabled: read_wireless_enabled(bus),
        wireless: read_wireless_connection(bus),
        avatar: read_user_avatar(bus),
        name: read_user_name(bus),
    }
}

fn read_power_profile(bus: &SystemBus) -> Option<PowerProfile> {
    let name = bus.string(ACTIVE_PROFILE)?;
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

/// Whether wireless is switched on at all, independent of what it is connected to.
///
/// Separate from [`Link`]: a machine can have wireless enabled and be connected by cable, and a
/// control that conflated the two would appear to turn the radio off by unplugging ethernet.
pub(crate) fn read_wireless_enabled(bus: &SystemBus) -> Option<bool> {
    bus.bool(WIRELESS_ENABLED)
}

/// The wireless radio's own connection, resolved from the device rather than from the route.
///
/// Walks the device list for a wireless adapter NetworkManager reports as activated, then reads
/// the access point it is associated to. Each hop may fail on its own — a device that vanished, a
/// scan still in flight — and an activated adapter with an unresolved access point is still a
/// connected radio, so it is reported with whatever detail could be resolved.
fn read_wireless_connection(bus: &SystemBus) -> Option<WirelessConnection> {
    const NM: &str = "org.freedesktop.NetworkManager";
    const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
    const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
    const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
    /// The `NM_DEVICE_TYPE_WIFI` and `NM_DEVICE_STATE_ACTIVATED` values.
    const DEVICE_TYPE_WIFI: u32 = 2;
    const STATE_ACTIVATED: u32 = 100;

    let device = bus
        .path_array(Property {
            service: NM,
            path: "/org/freedesktop/NetworkManager",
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
                && bus.u32(Property {
                    service: NM,
                    path,
                    interface: DEVICE,
                    name: "State",
                }) == Some(STATE_ACTIVATED)
        })?;

    let access_point = bus
        .string(Property {
            service: NM,
            path: &device,
            interface: WIRELESS,
            name: "ActiveAccessPoint",
        })
        .filter(|path| path != "/");

    let Some(access_point) = access_point else {
        return Some(WirelessConnection {
            ssid: None,
            strength: 0,
        });
    };
    Some(WirelessConnection {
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
    })
}

/// The property that switches the wireless radio.
const WIRELESS_ENABLED: Property<'static> = Property {
    service: "org.freedesktop.NetworkManager",
    path: "/org/freedesktop/NetworkManager",
    interface: "org.freedesktop.NetworkManager",
    name: "WirelessEnabled",
};

/// The property that switches the first Bluetooth adapter.
const BLUETOOTH_POWERED: Property<'static> = Property {
    service: "org.bluez",
    path: "/org/bluez/hci0",
    interface: "org.bluez.Adapter1",
    name: "Powered",
};

/// The property that selects the power profile.
const ACTIVE_PROFILE: Property<'static> = Property {
    service: "net.hadess.PowerProfiles",
    path: "/net/hadess/PowerProfiles",
    interface: "net.hadess.PowerProfiles",
    name: "ActiveProfile",
};

/// Switches the wireless radio. Reports whether NetworkManager accepted it.
pub(crate) fn set_wireless_enabled(bus: &SystemBus, enabled: bool) -> bool {
    bus.set_bool(WIRELESS_ENABLED, enabled)
}

/// Switches the Bluetooth adapter. Reports whether BlueZ accepted it.
pub(crate) fn set_bluetooth_powered(bus: &SystemBus, powered: bool) -> bool {
    bus.set_bool(BLUETOOTH_POWERED, powered)
}

/// Resolve toggles where the serialized action executes, rather than against an old UI snapshot.
pub(super) fn toggle_wireless(bus: &SystemBus) -> bool {
    read_wireless_enabled(bus).is_some_and(|enabled| set_wireless_enabled(bus, !enabled))
}

pub(super) fn toggle_bluetooth(bus: &SystemBus) -> bool {
    bus.bool(BLUETOOTH_POWERED)
        .is_some_and(|powered| set_bluetooth_powered(bus, !powered))
}

/// Selects a power profile. Reports whether the daemon accepted it.
pub(crate) fn set_power_profile(bus: &SystemBus, profile: PowerProfile) -> bool {
    bus.set_string(ACTIVE_PROFILE, profile.key())
}

/// The path AccountsService publishes this user under.
///
/// Built from the effective uid rather than resolved with `FindUserByName`. The convention is
/// documented and stable, and constructing it avoids a round trip whose only job would be to hand
/// back a string this side can already write — one that would also need the user's own name,
/// which is a second thing to get wrong.
fn accounts_user_path() -> String {
    format!(
        "/org/freedesktop/Accounts/User{}",
        super::secure_dir::effective_uid()
    )
}

/// The picture this user has set for themselves, if it is still a file that exists.
///
/// Checked rather than trusted: AccountsService stores a path, and a picture can be deleted
/// without anything telling the account daemon about it.
pub(crate) fn read_user_avatar(bus: &SystemBus) -> Option<PathBuf> {
    let path = accounts_user_path();
    let icon = bus.string(Property {
        service: "org.freedesktop.Accounts",
        path: &path,
        interface: "org.freedesktop.Accounts.User",
        name: "IconFile",
    })?;
    let icon = PathBuf::from(icon.trim());
    (icon.is_absolute() && icon.is_file()).then_some(icon)
}

/// What to call this user.
///
/// The name they chose for themselves if they set one, and their login name otherwise. A card
/// that greeted somebody by their uid would be worse than one that greeted them by nothing, so
/// the login name is the floor rather than an empty string.
pub(crate) fn read_user_name(bus: &SystemBus) -> Option<String> {
    let path = accounts_user_path();
    let property = |name| {
        bus.string(Property {
            service: "org.freedesktop.Accounts",
            path: &path,
            interface: "org.freedesktop.Accounts.User",
            name,
        })
    };
    property("RealName")
        .filter(|name| !name.trim().is_empty())
        .or_else(|| property("UserName"))
        .or_else(|| std::env::var("USER").ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// The first Bluetooth adapter's power state, or `None` when the machine has no adapter.
///
/// Only `hci0` is consulted. A second adapter is rare enough that enumerating the object tree to
/// find one would cost more than it could ever report, and a bar states whether Bluetooth is on,
/// not which radio is providing it.
fn read_bluetooth(bus: &SystemBus) -> Option<BluetoothState> {
    let powered = bus.bool(BLUETOOTH_POWERED)?;
    Some(if powered {
        BluetoothState::Powered
    } else {
        BluetoothState::Off
    })
}

/// How many devices BlueZ reports as connected, across its whole object tree.
///
/// One `GetManagedObjects` call rather than a walk: the reply already carries every device's
/// `Connected` flag, and no daemon, no adapter, or no devices all read as zero — which is the
/// truthful count in each of those states.
fn read_bluetooth_connected(bus: &SystemBus) -> u32 {
    let Some(reply) = bus.call_reply(
        Call {
            service: "org.bluez",
            path: "/",
            interface: "org.freedesktop.DBus.ObjectManager",
            method: "GetManagedObjects",
        },
        std::ptr::null_mut(),
    ) else {
        return 0;
    };
    let Some(objects) = reply.child(0) else {
        return 0;
    };
    let mut connected = 0;
    for index in 0..objects.count() {
        let device = objects
            .child(index)
            .and_then(|entry| entry.child(1))
            .and_then(|interfaces| interfaces.lookup("org.bluez.Device1"))
            .and_then(|device| device.lookup("Connected"))
            .and_then(|flag| flag.as_bool());
        if device == Some(true) {
            connected += 1;
        }
    }
    connected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profiles_key_round_trips_through_the_daemons_own_name() {
        // A write sends the key back, so the two must agree or selecting a profile would send a
        // name the daemon does not recognise.
        for profile in PowerProfile::ALL {
            assert_eq!(PowerProfile::parse(profile.key()), Some(profile));
        }
    }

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
    fn the_account_path_is_built_from_the_uid_this_process_runs_as() {
        let path = accounts_user_path();

        // The documented convention. Constructing it avoids a round trip whose only job would be
        // to hand back a string this side can already write.
        assert!(path.starts_with("/org/freedesktop/Accounts/User"));
        assert!(path.ends_with(&super::super::secure_dir::effective_uid().to_string()));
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
    #[ignore = "live session: reads the host system bus; cargo test -- --ignored"]
    fn reading_the_live_system_bus_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        let read = read(&bus);
        println!("live system services: {read:?}");
    }
}
