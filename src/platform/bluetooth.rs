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
        name,
    })
}

/// One device the adapter knows about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device {
    /// The BlueZ object path, which is what every action is addressed to.
    pub path: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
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
pub(crate) fn devices() -> Vec<Device> {
    let all = list("");
    let paired = list("Paired");
    let connected = list("Connected");

    let mut devices: Vec<Device> = all
        .into_iter()
        .map(|(path, name)| Device {
            paired: paired.iter().any(|(known, _)| *known == path),
            connected: connected.iter().any(|(known, _)| *known == path),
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
                connected: false,
            },
            Device {
                path: "/a".into(),
                name: "Alpha".into(),
                paired: true,
                connected: false,
            },
            Device {
                path: "/b".into(),
                name: "Bravo".into(),
                paired: true,
                connected: true,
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
