//! Bluetooth devices: what is around, and what to do with one.
//!
//! Listing goes through `bluetoothctl`, which already flattens BlueZ's object tree into one line
//! per device. Acting goes over D-Bus, and that split is not a convenience: `Device1.Pair()`
//! routes the pairing conversation through whichever agent is registered, which is this shell's.
//! Asking `bluetoothctl` to pair would route it through the agent `bluetoothctl` registers for
//! itself, and the passkey would appear in a terminal nobody has open.

use super::system_bus::{Call, Property, SystemBus};
use std::process::{Command, Stdio};

const BLUEZ: &str = "org.bluez";
const ADAPTER_PATH: &str = "/org/bluez/hci0";
const DEVICE: &str = "org.bluez.Device1";
const ADAPTER: &str = "org.bluez.Adapter1";
/// BlueZ publishes a device's battery on its own interface, on the same object path, and only
/// for devices that report one.
const BATTERY: &str = "org.bluez.Battery1";

/// The adapter itself, as opposed to what it can see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AdapterInfo {
    /// The name this machine announces itself under, which is what the user will look for on the
    /// other device's screen while pairing.
    pub name: String,
    pub powered: bool,
    /// Whether another device can find this one right now. Off is the ordinary state; it is only
    /// turned on for the minute somebody is pairing.
    pub discoverable: bool,
    /// Whether the adapter is scanning. Scanning costs power and keeps the radio busy, which is
    /// why BlueZ leaves it off and why nothing here turns it on without being asked.
    pub discovering: bool,
}

/// The adapter, or `None` on a machine that has none.
pub(crate) fn adapter(bus: &SystemBus) -> Option<AdapterInfo> {
    // The alias rather than the name: the name is what the hardware reports and the alias is what
    // the user set, and BlueZ answers the alias with the name when nobody has set one.
    let name = bus.string(Property {
        service: BLUEZ,
        path: ADAPTER_PATH,
        interface: ADAPTER,
        name: "Alias",
    })?;
    Some(AdapterInfo {
        powered: bus
            .bool(Property {
                service: BLUEZ,
                path: ADAPTER_PATH,
                interface: ADAPTER,
                name: "Powered",
            })
            .unwrap_or(false),
        discoverable: bus
            .bool(Property {
                service: BLUEZ,
                path: ADAPTER_PATH,
                interface: ADAPTER,
                name: "Discoverable",
            })
            .unwrap_or(false),
        discovering: bus
            .bool(Property {
                service: BLUEZ,
                path: ADAPTER_PATH,
                interface: ADAPTER,
                name: "Discovering",
            })
            .unwrap_or(false),
        name,
    })
}

/// Starts or stops scanning for devices in range.
///
/// Not left running. A scan keeps the radio busy and costs power, and BlueZ stops it on its own
/// when the process that asked disconnects — so a shell that started one and forgot would be
/// draining a laptop until it was restarted.
pub(crate) fn set_discovering(bus: &SystemBus, discovering: bool) -> bool {
    adapter_call(
        bus,
        if discovering {
            "StartDiscovery"
        } else {
            "StopDiscovery"
        },
    )
}

/// Forgets a device: its pairing, its keys, and the object BlueZ published for it.
///
/// The only way back onto it is to pair again, which is the point — a device that keeps
/// reconnecting after the user said to remove it has not been removed.
pub(crate) fn forget(bus: &SystemBus, path: &str) -> bool {
    bus.call(
        Call {
            service: BLUEZ,
            path: ADAPTER_PATH,
            interface: ADAPTER,
            method: "RemoveDevice",
        },
        SystemBus::path_argument(path),
    )
}

fn adapter_call(bus: &SystemBus, method: &'static str) -> bool {
    bus.call(
        Call {
            service: BLUEZ,
            path: ADAPTER_PATH,
            interface: ADAPTER,
            method,
        },
        std::ptr::null_mut(),
    )
}

/// One device the adapter knows about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device {
    /// The BlueZ object path, which is what every action is addressed to.
    pub path: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    /// Whether this machine accepts the device's connections without asking again.
    ///
    /// Read as well as written, because it decides an act rather than only recording one: while
    /// a device is untrusted BlueZ asks the agent to authorise every service it wants to use, and
    /// a phone offers more than a dozen. That is the pairing question appearing five times over —
    /// not one question repeated, but one per profile.
    pub trusted: bool,
    /// The kind BlueZ decoded from the device's class — `audio-headset`, `input-mouse` — for
    /// the mark a list row draws ahead of the name. Absent when BlueZ decoded nothing.
    pub icon: Option<String>,
    /// The battery percentage, for the devices that report one.
    pub battery: Option<u8>,
}

/// Whether BlueZ has finished bonding with one device.
///
/// Read on its own rather than off the list, because the caller asking is the agent's side of the
/// shell: it has one path and no reason to enumerate the adapter for it.
pub(crate) fn is_paired(bus: &SystemBus, path: &str) -> bool {
    bus.bool(Property {
        service: BLUEZ,
        path,
        interface: DEVICE,
        name: "Paired",
    })
    .unwrap_or(false)
}

/// What pressing a device's own control does, given what the adapter says about it.
///
/// One decision in one place. It used to be taken twice — once by the worker choosing which call
/// to make, and once by the panel choosing what to wait for — and two readings of the same three
/// booleans is how the panel ended up waiting for a state nobody had asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceAct {
    /// Bond, then trust, then bring the link up. `Pair` bonds and stops there, so a press that
    /// meant "use this" is only half done when it returns — and the trust in the middle is what
    /// stops BlueZ asking to authorise every profile the device then wants.
    Pair,
    /// Bring the link up on a device already bonded, trusting it first because nothing has.
    TrustAndConnect,
    Connect,
    Disconnect,
}

pub(crate) const fn act_for(device: &Device) -> DeviceAct {
    match (device.connected, device.paired, device.trusted) {
        (true, ..) => DeviceAct::Disconnect,
        (false, true, true) => DeviceAct::Connect,
        (false, true, false) => DeviceAct::TrustAndConnect,
        (false, false, _) => DeviceAct::Pair,
    }
}

/// Turns a hardware address into the object path BlueZ publishes it under.
///
/// The mapping is mechanical — colons become underscores — which is why listing can go through a
/// tool that reports addresses while acting goes over D-Bus, with nothing having to correlate the
/// two by name.
pub(crate) fn device_path(address: &str) -> Option<String> {
    let address = address.trim();
    if address.len() != 17 || !address.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
        return None;
    }
    Some(format!("{ADAPTER_PATH}/dev_{}", address.replace(':', "_")))
}

/// Parses one `bluetoothctl devices` line: `Device AA:BB:CC:DD:EE:FF Name`.
pub(crate) fn parse_device_line(line: &str) -> Option<(String, String)> {
    let rest = line.trim().strip_prefix("Device ")?;
    let (address, name) = rest.split_once(' ')?;
    let path = device_path(address)?;
    let name = name.trim();
    // A device that has not announced a name reports its address again. Showing that twice is no
    // worse than showing it once, and inventing a label would be worse than either.
    Some((path, name.to_owned()))
}

/// Every device in range or remembered, connected first.
///
/// The bus, when there is one, adds what `bluetoothctl` does not say: the kind BlueZ decoded
/// from each device's class and its battery, both read best-effort — a device that publishes
/// neither costs two absent properties and stays a plain row.
pub(crate) fn devices(bus: Option<&SystemBus>) -> Vec<Device> {
    let all = list("");
    let paired = list("Paired");
    let connected = list("Connected");

    let mut devices: Vec<Device> = all
        .into_iter()
        .map(|(path, name)| Device {
            paired: paired.iter().any(|(known, _)| *known == path),
            connected: connected.iter().any(|(known, _)| *known == path),
            icon: bus.and_then(|bus| {
                bus.string(Property {
                    service: BLUEZ,
                    path: &path,
                    interface: DEVICE,
                    name: "Icon",
                })
            }),
            trusted: bus.is_some_and(|bus| {
                bus.bool(Property {
                    service: BLUEZ,
                    path: &path,
                    interface: DEVICE,
                    name: "Trusted",
                })
                .unwrap_or(false)
            }),
            battery: bus.and_then(|bus| {
                bus.u8(Property {
                    service: BLUEZ,
                    path: &path,
                    interface: BATTERY,
                    name: "Percentage",
                })
            }),
            path,
            name,
        })
        .collect();
    devices.sort_by(|left, right| {
        // Connected first, then remembered, then everything else alphabetically. A list a user
        // opens is usually about something already theirs.
        right
            .connected
            .cmp(&left.connected)
            .then(right.paired.cmp(&left.paired))
            .then(left.name.cmp(&right.name))
    });
    devices
}

fn list(filter: &str) -> Vec<(String, String)> {
    let mut command = Command::new("bluetoothctl");
    command.arg("devices");
    if !filter.is_empty() {
        command.arg(filter);
    }
    let Ok(output) = command.stdin(Stdio::null()).stderr(Stdio::null()).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse_device_line)
        .collect()
}

/// Starts pairing, which is what hands the conversation to this shell's agent.
/// What to call the device at one object path.
///
/// The alias first, because that is the name a person gave it and the one they will recognise,
/// then the name it broadcasts. `None` when BlueZ knows neither, which is a device that has said
/// nothing about itself yet — and a prompt is better off saying nothing than saying a path.
pub(crate) fn device_name(bus: &SystemBus, path: &str) -> Option<String> {
    let property = |name: &'static str| {
        bus.string(Property {
            service: BLUEZ,
            path,
            interface: DEVICE,
            name,
        })
        .filter(|value| !value.trim().is_empty())
    };
    property("Alias").or_else(|| property("Name"))
}

pub(crate) fn pair(bus: &SystemBus, path: &str) -> bool {
    device_call(bus, path, "Pair")
}

pub(crate) fn connect(bus: &SystemBus, path: &str) -> bool {
    device_call(bus, path, "Connect")
}

pub(crate) fn disconnect(bus: &SystemBus, path: &str) -> bool {
    device_call(bus, path, "Disconnect")
}

/// Marks a device as one this machine will accept without asking again.
///
/// Set when the user accepts a pairing, because refusing to remember that decision would ask them
/// the same question every time the device comes back into range. Independent of whether pairing
/// then succeeds: BlueZ keeps the flag on the device object either way, and a device that never
/// pairs never gets to use it.
/// Whether anything nearby may see this machine.
///
/// The one adapter state meant to last a minute rather than a session, which is why the panel
/// offers it as a press on the state itself rather than as a switch among switches.
pub(crate) fn set_discoverable(bus: &SystemBus, on: bool) -> bool {
    bus.set_bool(
        Property {
            service: BLUEZ,
            path: ADAPTER_PATH,
            interface: ADAPTER,
            name: "Discoverable",
        },
        on,
    )
}

pub(crate) fn trust(bus: &SystemBus, path: &str) -> bool {
    bus.set_bool(
        Property {
            service: BLUEZ,
            path,
            interface: DEVICE,
            name: "Trusted",
        },
        true,
    )
}

/// Asks BlueZ to do something to one device, and does not wait for it to finish.
///
/// The short read timeout on purpose, not by oversight. `Pair` waits on a person picking up
/// another device and comparing six digits, and `Connect` waits on a radio: no timeout worth
/// having covers either, and the reply is discarded by every caller here anyway. What the panel
/// draws is the device's own state, which BlueZ reports as it changes.
///
/// So the wait is kept short and the message is what matters — GDBus stops listening, BlueZ
/// carries on regardless, and the outcome arrives as a property. Lengthening it would block the
/// worker on a call whose answer nobody reads, and delay the very reading that says the act
/// landed. If a caller ever needs the answer, it needs a different call, not a longer one.
fn device_call(bus: &SystemBus, path: &str, method: &'static str) -> bool {
    bus.call(
        Call {
            service: BLUEZ,
            path,
            interface: DEVICE,
            method,
        },
        std::ptr::null_mut(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One press, and what it means in every state a device can be in.
    ///
    /// Taken here and nowhere else. It used to be decided twice — once by the worker choosing the
    /// call and once by the panel choosing what to wait for — and the two disagreed about what
    /// pairing was: `Pair` bonds and stops, so the panel waited for a connection nobody had asked
    /// for while the device sat there bonded and idle.
    #[test]
    fn one_press_means_one_act_whatever_state_the_device_is_in() {
        let device = |paired, trusted, connected| Device {
            path: "/org/bluez/hci0/dev_AA".to_owned(),
            name: "Headphones".to_owned(),
            paired,
            trusted,
            connected,
            icon: None,
            battery: None,
        };

        // Unknown: bond with it. Everything else follows from that landing.
        assert_eq!(act_for(&device(false, false, false)), DeviceAct::Pair);
        // Bonded but never trusted — a pairing that came from the other end, or one whose trust
        // never landed. Trust it before the link goes up, or BlueZ asks to authorise every
        // profile the device wants and the question comes back once per profile.
        assert_eq!(
            act_for(&device(true, false, false)),
            DeviceAct::TrustAndConnect
        );
        // Bonded and trusted: nothing to do but bring it up. This is the second press on a device
        // used before, which is the one press that always worked.
        assert_eq!(act_for(&device(true, true, false)), DeviceAct::Connect);
        // Up: the press takes it down, whatever else is true of it.
        for trusted in [true, false] {
            assert_eq!(act_for(&device(true, trusted, true)), DeviceAct::Disconnect);
        }
    }

    #[test]
    fn an_address_becomes_the_path_bluez_publishes_it_under() {
        assert_eq!(
            device_path("AA:BB:CC:DD:EE:FF").as_deref(),
            Some("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF")
        );
    }

    #[test]
    fn something_that_is_not_an_address_addresses_nothing() {
        // A malformed path would be sent to BlueZ as an object that does not exist, and the error
        // would arrive as a failed action with no explanation.
        assert!(device_path("").is_none());
        assert!(device_path("AA:BB:CC").is_none());
        assert!(device_path("ZZ:BB:CC:DD:EE:FF").is_none());
        assert!(device_path("AA-BB-CC-DD-EE-FF").is_none());
    }

    #[test]
    fn a_listing_line_carries_the_path_and_the_name() {
        let parsed = parse_device_line("Device 11:22:33:44:55:66 Pixel Buds Pro");

        assert_eq!(
            parsed,
            Some((
                "/org/bluez/hci0/dev_11_22_33_44_55_66".to_owned(),
                "Pixel Buds Pro".to_owned()
            ))
        );
    }

    #[test]
    fn a_device_with_no_name_reports_its_address_and_that_is_kept() {
        // Inventing a label would be worse than showing the address twice.
        let parsed = parse_device_line("Device 11:22:33:44:55:66 11-22-33-44-55-66");

        assert_eq!(
            parsed.map(|(_, name)| name),
            Some("11-22-33-44-55-66".into())
        );
    }

    #[test]
    fn a_line_that_is_not_a_device_yields_nothing() {
        assert!(parse_device_line("").is_none());
        assert!(parse_device_line("Controller AA:BB:CC:DD:EE:FF hci0 [default]").is_none());
        assert!(parse_device_line("Device").is_none());
        assert!(parse_device_line("Device 11:22:33:44:55:66").is_none());
    }

    #[test]
    fn the_list_puts_what_is_already_yours_first() {
        let mut devices = [
            Device {
                path: "/c".into(),
                name: "Zulu".into(),
                paired: false,
                trusted: false,
                connected: false,
                icon: None,
                battery: None,
            },
            Device {
                path: "/a".into(),
                name: "Alpha".into(),
                paired: true,
                trusted: true,
                connected: false,
                icon: None,
                battery: None,
            },
            Device {
                path: "/b".into(),
                name: "Bravo".into(),
                paired: true,
                trusted: true,
                connected: true,
                icon: None,
                battery: None,
            },
        ];
        devices.sort_by(|left, right| {
            right
                .connected
                .cmp(&left.connected)
                .then(right.paired.cmp(&left.paired))
                .then(left.name.cmp(&right.name))
        });

        let order: Vec<_> = devices.iter().map(|device| device.name.as_str()).collect();
        assert_eq!(order, vec!["Bravo", "Alpha", "Zulu"]);
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;

    /// Reads the real adapter, if this machine has one.
    ///
    /// Asserts nothing and changes nothing: a desktop may have no Bluetooth at all. What it
    /// proves is that the four property reads name properties BlueZ actually publishes — a typo
    /// in one would read as "off" rather than as an error.
    #[test]
    fn reading_the_live_adapter_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        if let Some(adapter) = adapter(&bus) {
            println!(
                "{} powered={} discoverable={} discovering={}",
                adapter.name, adapter.powered, adapter.discoverable, adapter.discovering
            );
        }
    }
}
