//! Bluetooth devices: what is around, and what to do with one.
//!
//! All of it over D-Bus, listing included.
//!
//! Acting had to be: `Device1.Pair()` routes the pairing conversation through whichever agent is
//! registered, which is this shell's. Asking `bluetoothctl` to pair would route it through the
//! agent `bluetoothctl` registers for itself, and the passkey would appear in a terminal nobody
//! has open.
//!
//! Listing did not have to be, and was anyway. Three `bluetoothctl` processes a turn — one per
//! filter — each flattening BlueZ's object tree into lines of text for this module to parse the
//! booleans back out of, plus a property read per device for everything the tool does not print.
//! `GetManagedObjects` is one call carrying every device and every property it has, which is
//! fewer calls than the tool cost and no processes at all. It matters more than it used to: the
//! panel reads twice a second while a press is still out.

use super::system_bus::{Call, Property, SystemBus, Variant};

const BLUEZ: &str = "org.bluez";
const DEVICE: &str = "org.bluez.Device1";
const ADAPTER: &str = "org.bluez.Adapter1";
/// BlueZ publishes a device's battery on its own interface, on the same object path, and only
/// for devices that report one.
const BATTERY: &str = "org.bluez.Battery1";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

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

/// Fetches BlueZ's whole managed object tree in one D-Bus round-trip.
pub(crate) fn managed_objects(bus: &SystemBus) -> Option<Variant> {
    bus.call_reply(
        Call {
            service: BLUEZ,
            path: "/",
            interface: OBJECT_MANAGER,
            method: "GetManagedObjects",
        },
        std::ptr::null_mut(),
    )
}

/// The object path of the first available BlueZ adapter (lexicographically, so `hci0` wins when
/// present while `hci1` still works when `hci0` is absent), or `None` when the machine has none.
pub(crate) fn adapter_path(bus: &SystemBus) -> Option<String> {
    let reply = managed_objects(bus)?;
    decode_adapter_path(&reply)
}

fn decode_adapter_path(reply: &Variant) -> Option<String> {
    let objects = reply.child(0)?;
    (0..objects.count())
        .filter_map(|index| {
            let entry = objects.child(index)?;
            let path = entry.child(0)?.as_string()?;
            entry.child(1)?.lookup(ADAPTER)?;
            Some(path)
        })
        .min()
}

/// Picks the adapter owning `device_path` by path prefix when present, otherwise the first adapter.
fn decode_adapter_for_device(reply: &Variant, device_path: &str) -> Option<String> {
    let objects = reply.child(0)?;
    let mut fallback: Option<String> = None;
    for index in 0..objects.count() {
        let Some(entry) = objects.child(index) else {
            continue;
        };
        let Some(path) = entry.child(0).and_then(|value| value.as_string()) else {
            continue;
        };
        if entry
            .child(1)
            .and_then(|interfaces| interfaces.lookup(ADAPTER))
            .is_none()
        {
            continue;
        }
        if device_path
            .strip_prefix(path.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
        {
            return Some(path);
        }
        if fallback.as_ref().is_none_or(|current| path < *current) {
            fallback = Some(path);
        }
    }
    fallback
}

/// Decodes the first BlueZ adapter from a `GetManagedObjects` reply.
pub(crate) fn decode_adapter(reply: &Variant) -> Option<AdapterInfo> {
    let objects = reply.child(0)?;
    let (_, info) = (0..objects.count())
        .filter_map(|index| {
            let entry = objects.child(index)?;
            let path = entry.child(0)?.as_string()?;
            let adapter = entry.child(1)?.lookup(ADAPTER)?;
            // The alias rather than the name: the name is what the hardware reports and the alias
            // is what the user set, and BlueZ answers the alias with the name when nobody has set
            // one. Fall back to Name if Alias is absent.
            let name = adapter
                .lookup("Alias")
                .and_then(|value| value.as_string())
                .or_else(|| adapter.lookup("Name").and_then(|value| value.as_string()))?;
            let flag = |key: &str| {
                adapter
                    .lookup(key)
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
            };
            Some((
                path,
                AdapterInfo {
                    name,
                    powered: flag("Powered"),
                    discoverable: flag("Discoverable"),
                    discovering: flag("Discovering"),
                },
            ))
        })
        .min_by(|(left, _), (right, _)| left.cmp(right))?;
    Some(info)
}

/// The adapter, or `None` on a machine that has none.
pub(crate) fn adapter(bus: &SystemBus) -> Option<AdapterInfo> {
    let reply = managed_objects(bus)?;
    decode_adapter(&reply)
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
    let Some(adapter) =
        managed_objects(bus).and_then(|reply| decode_adapter_for_device(&reply, path))
    else {
        return false;
    };
    bus.call(
        Call {
            service: BLUEZ,
            path: &adapter,
            interface: ADAPTER,
            method: "RemoveDevice",
        },
        SystemBus::path_argument(path),
    )
}

fn adapter_call(bus: &SystemBus, method: &'static str) -> bool {
    let Some(adapter) = adapter_path(bus) else {
        return false;
    };
    bus.call(
        Call {
            service: BLUEZ,
            path: &adapter,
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

/// Every device in range or remembered, connected first.
///
/// The bus, when there is one, adds what `bluetoothctl` does not say: the kind BlueZ decoded
/// from each device's class and its battery, both read best-effort — a device that publishes
/// neither costs two absent properties and stays a plain row.
pub(crate) fn devices(bus: Option<&SystemBus>) -> Vec<Device> {
    let Some(bus) = bus else {
        return Vec::new();
    };
    let reply = managed_objects(bus);
    let mut devices = reply.as_ref().map(decode_devices).unwrap_or_default();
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

/// Every device in one reply, decoded from the tree BlueZ publishes them as.
///
/// Pure, so the shape can be exercised against the exact bytes BlueZ sends without an adapter to
/// send them — which is the whole reason this stopped going through a command-line tool. Reading
/// the list used to be three `bluetoothctl` processes per turn, one per filter, each parsing a
/// line of text back into the booleans it had just been given; and the panel reads twice a second
/// while a press is out. This is one call that already carries every property, and it is the same
/// tree the adapter announces changes to.
fn decode_devices(reply: &Variant) -> Vec<Device> {
    let Some(objects) = reply.child(0) else {
        return Vec::new();
    };
    (0..objects.count())
        .filter_map(|index| {
            let entry = objects.child(index)?;
            let path = entry.child(0)?.as_string()?;
            let device = entry.child(1)?.lookup(DEVICE)?;
            // The alias first, because that is the name a person gave it and the one they will
            // recognise, then the name it broadcasts. A device that has said neither is one BlueZ
            // knows nothing about yet, and a row named after an object path is not a row.
            let name = device
                .lookup("Alias")
                .and_then(|value| value.as_string())
                .or_else(|| device.lookup("Name").and_then(|value| value.as_string()))?;
            let flag = |key: &str| {
                device
                    .lookup(key)
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
            };
            Some(Device {
                paired: flag("Paired"),
                trusted: flag("Trusted"),
                connected: flag("Connected"),
                icon: device.lookup("Icon").and_then(|value| value.as_string()),
                // Its own interface on the same object, published only by the devices that
                // report one — which is why its absence is a device without a battery rather
                // than a device that failed to be read.
                battery: entry
                    .child(1)
                    .and_then(|interfaces| interfaces.lookup(BATTERY))
                    .and_then(|battery| battery.lookup("Percentage"))
                    .and_then(|value| value.as_u8()),
                path,
                name,
            })
        })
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
    let Some(adapter) = adapter_path(bus) else {
        return false;
    };
    bus.set_bool(
        Property {
            service: BLUEZ,
            path: &adapter,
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

    /// The tree BlueZ actually publishes, decoded into the rows a panel draws.
    ///
    /// The exact wire shape, written out rather than fetched: `GetManagedObjects` answers with
    /// every object it manages, most of which are not devices at all — the adapter itself, the
    /// agent manager, a device's battery on its own interface beside it. Reading it is picking
    /// the devices out of that, and this is the one place that knows how.
    #[test]
    fn every_device_in_one_reply_becomes_a_row() {
        let reply = Variant::parsed(
            r#"(@a{oa{sa{sv}}} {
                '/org/bluez/hci0': {
                    'org.bluez.Adapter1': {'Powered': <true>}
                },
                '/org/bluez/hci0/dev_04_CD_E0_0C_10_34': {
                    'org.bluez.Device1': {
                        'Alias': <'LD-S001'>,
                        'Name': <'LD S001'>,
                        'Paired': <true>,
                        'Trusted': <true>,
                        'Connected': <false>,
                        'Icon': <'audio-headset'>
                    },
                    'org.bluez.Battery1': {'Percentage': <byte 72>}
                },
                '/org/bluez/hci0/dev_11_22_33_44_55_66': {
                    'org.bluez.Device1': {'Name': <'Nearby thing'>}
                }
            },)"#,
        )
        .expect("the reply parses");

        let devices = decode_devices(&reply);

        // The adapter is not a device, and neither is anything else without that interface.
        assert_eq!(devices.len(), 2);

        let known = &devices[0];
        assert_eq!(known.path, "/org/bluez/hci0/dev_04_CD_E0_0C_10_34");
        // The alias wins: it is the name a person gave it, and the one they will recognise.
        assert_eq!(known.name, "LD-S001");
        assert!(known.paired && known.trusted && !known.connected);
        assert_eq!(known.icon.as_deref(), Some("audio-headset"));
        // Read off the interface beside the device's own, which is where BlueZ puts it.
        assert_eq!(known.battery, Some(72));

        // Everything a device does not say is false or absent rather than a device dropped.
        let bare = &devices[1];
        assert_eq!(bare.name, "Nearby thing");
        assert!(!bare.paired && !bare.trusted && !bare.connected);
        assert_eq!(bare.icon, None);
        assert_eq!(bare.battery, None);
    }

    /// A device BlueZ knows no name for is not a row, because a row named after an object path is
    /// not a row: nobody can check one against the thing in their hand.
    #[test]
    fn a_device_that_has_not_said_what_it_is_called_is_not_listed() {
        let reply = Variant::parsed(
            r#"(@a{oa{sa{sv}}} {
                '/org/bluez/hci0/dev_11_22_33_44_55_66': {
                    'org.bluez.Device1': {'Paired': <false>}
                }
            },)"#,
        )
        .expect("the reply parses");

        assert!(decode_devices(&reply).is_empty());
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

    #[test]
    fn adapter_discovery_supports_non_hci0_and_prefers_lowest_path_deterministically() {
        let hci1_only = Variant::parsed(
            r#"(@a{oa{sa{sv}}} {
                '/org/bluez/hci1': {
                    'org.bluez.Adapter1': {
                        'Alias': <'USB Dongle'>,
                        'Powered': <true>,
                        'Discoverable': <false>,
                        'Discovering': <true>
                    }
                }
            },)"#,
        )
        .expect("hci1 reply parses");

        assert_eq!(
            decode_adapter_path(&hci1_only).as_deref(),
            Some("/org/bluez/hci1")
        );
        assert_eq!(
            decode_adapter(&hci1_only),
            Some(AdapterInfo {
                name: "USB Dongle".to_owned(),
                powered: true,
                discoverable: false,
                discovering: true,
            })
        );

        let dual = Variant::parsed(
            r#"(@a{oa{sa{sv}}} {
                '/org/bluez/hci1': {
                    'org.bluez.Adapter1': {'Alias': <'Dongle'>, 'Powered': <true>}
                },
                '/org/bluez/hci0': {
                    'org.bluez.Adapter1': {'Alias': <'Built-in'>, 'Powered': <false>}
                }
            },)"#,
        )
        .expect("dual adapter reply parses");

        assert_eq!(
            decode_adapter_path(&dual).as_deref(),
            Some("/org/bluez/hci0")
        );
        assert_eq!(
            decode_adapter_for_device(&dual, "/org/bluez/hci1/dev_AA_BB_CC").as_deref(),
            Some("/org/bluez/hci1")
        );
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
    #[ignore = "live session: reads BlueZ on the system bus; cargo test -- --ignored"]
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
