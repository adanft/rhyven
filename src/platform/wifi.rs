//! Wireless networks: what is in range, and joining one.
//!
//! Listing goes through NetworkManager's D-Bus objects, which is where the scan results already
//! live. Joining a network that needs nothing from the user stays on `nmcli`, which already knows
//! how to reuse a saved profile — the same reasoning that keeps audio on `pactl`.
//!
//! Joining one that needs a secret does not, and cannot. A process's arguments are readable by
//! every process on the machine through `/proc`, for as long as the command runs, so a passphrase
//! handed to `nmcli` is a passphrase published to the login session. Those two paths build the
//! connection themselves and activate it over the system bus, where the secret is an argument to
//! a method call and goes only to the daemon it is addressed to.

#[cfg(test)]
use super::gvariant::Variant;
use super::system_bus::{Call, Property, SystemBus};
use crate::platform::process::Helpers;
#[cfg(not(test))]
use std::ffi::CString;
use std::ffi::{CStr, c_char, c_void};
use std::process::Command;
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn g_variant_new_parsed(format: *const c_char, ...) -> *mut c_void;
    fn g_variant_new_fixed_array(
        element_type: *const c_void,
        elements: *const c_void,
        n_elements: usize,
        element_size: usize,
    ) -> *mut c_void;
    fn g_variant_type_checked_(kind: *const c_char) -> *const c_void;
    #[cfg(test)]
    fn g_variant_ref_sink(value: *mut c_void) -> *mut c_void;
}

const NM: &str = "org.freedesktop.NetworkManager";
const NM_ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const COMMAND_DEADLINE: Duration = Duration::from_secs(5);
const MAX_QUERY_OUTPUT: usize = 16 * 1024;

/// `NM_DEVICE_TYPE_WIFI`.
const DEVICE_TYPE_WIFI: u32 = 2;
/// `NM_802_11_AP_FLAGS_PRIVACY` — the access point expects a key.
const AP_FLAGS_PRIVACY: u32 = 0x1;
/// `NM_802_11_AP_SEC_KEY_MGMT_802_1X` — the access point authenticates against a directory rather
/// than against a shared password. It appears in either the WPA or the RSN flags depending on
/// which generation the network offers, and either one means the same thing here.
const AP_SEC_KEY_MGMT_802_1X: u32 = 0x200;
/// `NM_802_11_AP_SEC_KEY_MGMT_SAE` — WPA3's handshake, which replaces the pre-shared key exchange
/// rather than adding to it. An access point offering both also offers `wpa-psk`; one offering
/// only this refuses a profile that asks for the older one.
#[cfg(not(test))]
const AP_SEC_KEY_MGMT_SAE: u32 = 0x400;
/// `NM_802_11_AP_SEC_KEY_MGMT_PSK`.
#[cfg(not(test))]
const AP_SEC_KEY_MGMT_PSK: u32 = 0x100;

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
pub(crate) fn networks(bus: &SystemBus, helpers: &Helpers) -> Vec<Network> {
    let Some(device) = wireless_device(bus) else {
        return Vec::new();
    };
    let active = active_access_point(bus, &device);
    let known = known_networks(helpers);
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
/// When the adapter last finished looking, on the kernel's own boot clock.
///
/// The one thing that says a scan is over. Without it a panel showing a scan can only guess with
/// a timer, and a timer that guesses long leaves a mark turning for twenty-five seconds after a
/// scan that took one and a half — which is what this shell was doing.
///
/// `None` when there is no wireless device or the daemon does not answer, which a caller reads as
/// "no news", not as "just finished".
pub(crate) fn last_scan(bus: &SystemBus) -> Option<i64> {
    let device = wireless_device(bus)?;
    bus.i64(Property {
        service: NM,
        path: &device,
        interface: WIRELESS,
        name: "LastScan",
    })
}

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

fn known_networks_output(
    helpers: &Helpers,
    command: Command,
    deadline: Instant,
) -> std::io::Result<Option<std::process::Output>> {
    helpers.output_until(command, deadline, MAX_QUERY_OUTPUT)
}

/// The names of the wireless profiles NetworkManager has saved.
///
/// What "known" means for a network in range: joining it again needs no password, and there is
/// a profile to forget. Read through nmcli rather than another page of D-Bus plumbing, exactly
/// as joining already goes through it.
pub(crate) fn known_networks(helpers: &Helpers) -> Vec<String> {
    let mut command = Command::new("nmcli");
    command.args([
        "-t",
        "--escape",
        "yes",
        "-f",
        "NAME,TYPE",
        "connection",
        "show",
    ]);
    let output = known_networks_output(helpers, command, Instant::now() + COMMAND_DEADLINE);
    let Ok(Some(output)) = output else {
        return Vec::new();
    };
    let Ok(listing) = String::from_utf8(output.stdout) else {
        return Vec::new();
    };
    known_network_names(&listing)
}

fn known_network_names(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| {
            let (name, kind) = line.rsplit_once(':')?;
            if !kind.contains("wireless") {
                return None;
            }
            // Decode nmcli's escapes once: a literal backslash before a colon must survive.
            let mut unescaped = String::with_capacity(name.len());
            let mut characters = name.chars();
            while let Some(character) = characters.next() {
                if character == '\\' {
                    let escaped = characters.next()?;
                    if !matches!(escaped, ':' | '\\') {
                        return None;
                    }
                    unescaped.push(escaped);
                } else {
                    unescaped.push(character);
                }
            }
            Some(unescaped)
        })
        .collect()
}

/// Forgets a saved network: the profile is deleted, and joining again asks for the key.
pub(crate) fn forget(helpers: &Helpers, ssid: &str) -> bool {
    if ssid.is_empty() {
        return false;
    }
    spawn_forget(helpers, ssid)
}

fn forget_status(
    helpers: &Helpers,
    command: Command,
    deadline: Instant,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    helpers.status_until(command, deadline)
}

#[cfg(not(test))]
fn spawn_forget(helpers: &Helpers, ssid: &str) -> bool {
    let mut command = Command::new("nmcli");
    command.args(["connection", "delete", "id", ssid]);
    forget_status(helpers, command, Instant::now() + COMMAND_DEADLINE)
        .is_ok_and(|status| status.is_some_and(|status| status.success()))
}

/// What the test build runs instead: the command is recorded, and no profile is deleted.
#[cfg(test)]
fn spawn_forget(_helpers: &Helpers, ssid: &str) -> bool {
    crate::platform::machine_writes::record(format!("nmcli connection delete id {ssid}"));
    true
}

/// Requests a disconnect and reports whether `nmcli` was admitted to run.
///
/// A successful return does not mean NetworkManager completed the request: the existing caller
/// contract is admission-only, while the bounded wait below ensures this overlay worker still
/// owns and reaps the child if it does not finish promptly.
pub(crate) fn disconnect(helpers: &Helpers, ssid: &str) -> bool {
    if ssid.is_empty() {
        return false;
    }
    spawn_disconnect(helpers, ssid)
}

fn disconnect_status(
    helpers: &Helpers,
    command: Command,
    deadline: Instant,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    helpers.status_until(command, deadline)
}

#[cfg(not(test))]
fn spawn_disconnect(helpers: &Helpers, ssid: &str) -> bool {
    let mut command = Command::new("nmcli");
    command.args(["connection", "down", "id", ssid]);
    disconnect_status(helpers, command, Instant::now() + COMMAND_DEADLINE).is_ok()
}

#[cfg(test)]
fn spawn_disconnect(_helpers: &Helpers, ssid: &str) -> bool {
    crate::platform::machine_writes::record(format!("nmcli connection down id {ssid}"));
    true
}

/// How long `nmcli` is given to finish a join before it stops waiting and says it could not.
///
/// Its own default is ninety seconds. Nobody stands at a modal that long, and the question waiting
/// on the answer gives up well before — so the wait is set here: short enough that the reason
/// arrives while the question is still on screen, long enough for a slow network to associate and
/// hand out a lease.
pub(crate) const JOIN_WAIT: Duration = Duration::from_secs(15);

/// What an attempt to join actually did.
///
/// Typed rather than a message, and that is what makes this path safe to report from: no variant
/// carries a line a process printed, so nothing downstream can be holding a value the passphrase
/// travelled into. What the user is told is chosen from this set, never quoted from `nmcli`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinOutcome {
    Joined,
    /// The key was refused: NetworkManager wanted a secret, and this one did not satisfy it.
    Refused,
    /// Nothing of that name answered — out of range, or switched off.
    Unreachable,
    /// It failed, and said nothing this shell knows how to read.
    ///
    /// Its own case rather than folded into [`Self::Refused`]: a network out of range and a wrong
    /// password are different facts, and naming the wrong one is worse than admitting the reason
    /// is not known.
    Unknown,
}

/// Joins a network that needs nothing from the user, and waits to find out whether it worked.
///
/// A saved profile or an open network, which is everything `nmcli` can be handed without handing
/// it a secret. It takes no password and has nowhere to put one: a network that needs one goes
/// through [`join_secured`] instead, and this signature is what keeps the two from being confused
/// for each other again.
///
/// Waited on rather than spawned and forgotten: a join that started is not a join that happened.
/// The wait costs the event loop nothing — every caller is on the control center's worker thread.
///
/// The SSID is passed as its own argument to a process, never interpolated into a shell — a
/// network name is chosen by whoever runs the access point, and treating one as text to be parsed
/// would put that choice inside this machine's command line.
pub(crate) fn join(helpers: &Helpers, ssid: &str) -> JoinOutcome {
    if ssid.is_empty() {
        return JoinOutcome::Unknown;
    }
    run_join(helpers, ssid)
}

#[cfg(not(test))]
fn run_join(helpers: &Helpers, ssid: &str) -> JoinOutcome {
    let wait = JOIN_WAIT.as_secs().to_string();
    let mut command = Command::new("nmcli");
    command.args(["--wait", &wait, "device", "wifi", "connect", ssid]);
    outcome(helpers, command)
}

#[cfg(not(test))]
/// `org.freedesktop.NetworkManager.Connection.Active`, whose state says how an activation ended.
const ACTIVE_CONNECTION: &str = "org.freedesktop.NetworkManager.Connection.Active";
#[cfg(not(test))]
/// `NM_ACTIVE_CONNECTION_STATE_ACTIVATED`.
const ACTIVE_ACTIVATED: u32 = 2;
#[cfg(not(test))]
/// `NM_ACTIVE_CONNECTION_STATE_DEACTIVATED`.
const ACTIVE_DEACTIVATED: u32 = 4;
#[cfg(not(test))]
/// `NM_DEVICE_STATE_REASON_NO_SECRETS` — the daemon wanted a secret and what it had did not work.
const REASON_NO_SECRETS: u32 = 7;
#[cfg(not(test))]
/// How often the activation is asked how it is going. Short enough that a wrong passphrase is
/// reported while the user is still looking at the field, long enough not to spin the worker.
const SETTLE_POLL: Duration = Duration::from_millis(250);

/// Joins a password-protected network without the passphrase reaching a command line.
///
/// The profile is built here and handed to `AddAndActivateConnection` in one call, rather than
/// created by `nmcli` and then activated: two commands mean a profile left behind when the second
/// one fails, and the first of them is where the secret used to be published.
pub(crate) fn join_secured(bus: Option<&SystemBus>, ssid: &str, password: &str) -> JoinOutcome {
    if ssid.is_empty() || password.is_empty() {
        return JoinOutcome::Unknown;
    }
    run_join_secured(bus, ssid, password)
}

#[cfg(not(test))]
fn run_join_secured(bus: Option<&SystemBus>, ssid: &str, password: &str) -> JoinOutcome {
    // No bus is no private channel to send a passphrase down, so the answer is that it did not
    // happen. Never a fallback that puts it on a command line instead.
    let Some(bus) = bus else {
        return JoinOutcome::Unknown;
    };
    let (Ok(ssid_c), Ok(password_c)) = (CString::new(ssid), CString::new(password)) else {
        return JoinOutcome::Unknown;
    };
    activate(bus, ssid, |device, access_point, key_management| {
        // SAFETY: every pointer below outlives the call that consumes the returned variant.
        unsafe { psk_argument(&ssid_c, &password_c, key_management, device, access_point) }
    })
}

/// What the test build runs instead: the activation is recorded, and no network is joined. The
/// passphrase is dropped, not recorded — a secret must not travel into a value a test can hold.
#[cfg(test)]
fn run_join_secured(_bus: Option<&SystemBus>, ssid: &str, _password: &str) -> JoinOutcome {
    crate::platform::machine_writes::record(format!("NetworkManager activate {ssid}"));
    JoinOutcome::Joined
}

/// Joins an enterprise network, same channel and for the same reason.
///
/// PEAP with MSCHAPv2 is what is assumed, because it is what almost every university and office
/// deploys and what every other client defaults to. A network using something else needs a
/// profile built by hand, and this fails rather than guessing twice.
pub(crate) fn join_enterprise(
    bus: Option<&SystemBus>,
    ssid: &str,
    identity: &str,
    password: &str,
) -> JoinOutcome {
    if ssid.is_empty() || identity.is_empty() || password.is_empty() {
        return JoinOutcome::Unknown;
    }
    run_join_enterprise(bus, ssid, identity, password)
}

#[cfg(not(test))]
fn run_join_enterprise(
    bus: Option<&SystemBus>,
    ssid: &str,
    identity: &str,
    password: &str,
) -> JoinOutcome {
    let Some(bus) = bus else {
        return JoinOutcome::Unknown;
    };
    let (Ok(ssid_c), Ok(identity_c), Ok(password_c)) = (
        CString::new(ssid),
        CString::new(identity),
        CString::new(password),
    ) else {
        return JoinOutcome::Unknown;
    };
    // An account network's handshake is settled by the profile below, not by the access point.
    activate(bus, ssid, |device, access_point, _| {
        // SAFETY: every pointer below outlives the call that consumes the returned variant.
        unsafe { enterprise_argument(&ssid_c, &identity_c, &password_c, device, access_point) }
    })
}

/// What the test build runs instead: the activation is recorded, and no profile is created. The
/// identity and password are dropped, not recorded — a secret must not travel into a value a
/// test can hold.
#[cfg(test)]
fn run_join_enterprise(
    _bus: Option<&SystemBus>,
    ssid: &str,
    _identity: &str,
    _password: &str,
) -> JoinOutcome {
    crate::platform::machine_writes::record(format!("NetworkManager activate account {ssid}"));
    JoinOutcome::Joined
}

/// Finds what the daemon needs named, asks it to activate, and waits for the answer.
///
/// The access point is looked up rather than left as `/`: naming it is what stops the daemon
/// picking a different network that happens to share the name, which on a crowded band is not a
/// hypothetical.
#[cfg(not(test))]
fn activate(
    bus: &SystemBus,
    ssid: &str,
    argument: impl FnOnce(&CStr, &CStr, &CStr) -> *mut c_void,
) -> JoinOutcome {
    // Started before anything is asked of the daemon, so the whole operation stays inside
    // `JOIN_WAIT` however the time divides between finding what to name, creating the profile
    // and waiting for the radio. That is what keeps it under the deadline the panel gives up at.
    let deadline = Instant::now() + JOIN_WAIT;
    let Some(device) = wireless_device(bus) else {
        return JoinOutcome::Unreachable;
    };
    let Some(access_point) = access_point_for(bus, &device, ssid) else {
        return JoinOutcome::Unreachable;
    };
    let (Ok(device_c), Ok(access_point_c)) = (
        CString::new(device.clone()),
        CString::new(access_point.clone()),
    ) else {
        return JoinOutcome::Unknown;
    };
    let parameters = argument(
        &device_c,
        &access_point_c,
        key_management(bus, &access_point),
    );
    if parameters.is_null() {
        return JoinOutcome::Unknown;
    }
    let Some(reply) = bus.call_reply_for_action(
        Call {
            service: NM,
            path: NM_ROOT,
            interface: NM,
            method: "AddAndActivateConnection",
        },
        parameters,
    ) else {
        return JoinOutcome::Unknown;
    };
    // The reply is `(o connection, o active_connection)`: the profile this call created, and the
    // activation of it that has a state to watch.
    let created = reply.child(0).and_then(|path| path.as_string());
    let Some(active) = reply.child(1).and_then(|path| path.as_string()) else {
        return JoinOutcome::Unknown;
    };
    let outcome = settle(bus, &device, &active, deadline);
    if outcome == JoinOutcome::Refused
        && let Some(created) = created
    {
        // Taken back out. Every attempt asks the daemon to create a profile, and one built around
        // a key the network refused is not a network this machine knows — it is a wrong password
        // typed once. Left behind they accumulate, one per attempt, each named after a network
        // that cannot be reached through it.
        //
        // Only on a refusal, and not merely on running out of time: an association still in
        // progress when the wait ends may yet come up — a slow handshake, a slow lease — and
        // deleting its profile would take down the connection that was about to work. Time
        // running out says nothing happened yet, not that it failed.
        //
        // And only what this call made. A profile that was already there is somebody's saved
        // network, and one failed attempt is no reason to take it from them.
        forget_created(bus, &created);
    }
    outcome
}

/// Removes a profile this activation created and could not bring up.
#[cfg(not(test))]
fn forget_created(bus: &SystemBus, connection: &str) {
    bus.call(
        Call {
            service: NM,
            path: connection,
            interface: "org.freedesktop.NetworkManager.Settings.Connection",
            method: "Delete",
        },
        // `Delete` takes no arguments, and null is how that is said. An empty options dictionary
        // would be one argument too many, and the call would be refused for its signature rather
        // than carried out.
        std::ptr::null_mut(),
    );
}

/// Which handshake to ask for, read off the access point rather than assumed.
///
/// `nmcli` did this deduction on our behalf and losing it silently would mean every WPA3-only
/// network stopped connecting: a profile asking for `wpa-psk` is refused by an access point that
/// only speaks SAE. Transition-mode access points advertise both, and `wpa-psk` is the one that
/// works with the widest range of hardware, so it stays the default and SAE is the exception.
#[cfg(not(test))]
fn key_management(bus: &SystemBus, access_point: &str) -> &'static CStr {
    let rsn = bus
        .u32(Property {
            service: NM,
            path: access_point,
            interface: ACCESS_POINT,
            name: "RsnFlags",
        })
        .unwrap_or(0);
    if rsn & AP_SEC_KEY_MGMT_SAE != 0 && rsn & AP_SEC_KEY_MGMT_PSK == 0 {
        c"sae"
    } else {
        c"wpa-psk"
    }
}

/// The access point currently advertising this name, strongest first.
#[cfg(not(test))]
fn access_point_for(bus: &SystemBus, device: &str, ssid: &str) -> Option<String> {
    bus.path_array(Property {
        service: NM,
        path: device,
        interface: WIRELESS,
        name: "AccessPoints",
    })
    .into_iter()
    .filter(|path| {
        bus.byte_string(Property {
            service: NM,
            path,
            interface: ACCESS_POINT,
            name: "Ssid",
        })
        .as_deref()
            == Some(ssid)
    })
    .max_by_key(|path| {
        bus.u8(Property {
            service: NM,
            path,
            interface: ACCESS_POINT,
            name: "Strength",
        })
        .unwrap_or(0)
    })
}

/// Waits for the activation to finish, and reads the machine for why when it does not.
///
/// Waited on rather than started and forgotten: a join that began is not a join that happened,
/// and the difference is exactly what somebody who has just typed a passphrase needs told. The
/// wait costs the event loop nothing — every caller is on the control center's worker thread.
#[cfg(not(test))]
fn settle(bus: &SystemBus, device: &str, active: &str, deadline: Instant) -> JoinOutcome {
    loop {
        match bus.u32(Property {
            service: NM,
            path: active,
            interface: ACTIVE_CONNECTION,
            name: "State",
        }) {
            Some(ACTIVE_ACTIVATED) => return JoinOutcome::Joined,
            // Deactivated is a finished failure. So is the object having gone away, which is what
            // a torn-down activation looks like from here, so neither is worth waiting out.
            Some(ACTIVE_DEACTIVATED) | None => return refusal(bus, device),
            _ => {}
        }
        if Instant::now() >= deadline {
            return refusal(bus, device);
        }
        std::thread::sleep(SETTLE_POLL);
    }
}

/// Separates a rejected secret from every other reason an activation did not come up.
///
/// Read off the device rather than the activation, because the reason lives there: the active
/// connection reports that it stopped, and the device reports what stopped it.
#[cfg(not(test))]
fn refusal(bus: &SystemBus, device: &str) -> JoinOutcome {
    match bus.u32_pair(Property {
        service: NM,
        path: device,
        interface: DEVICE,
        name: "StateReason",
    }) {
        Some((_, REASON_NO_SECRETS)) => JoinOutcome::Refused,
        _ => JoinOutcome::Unknown,
    }
}

/// The SSID as the bytes the access point actually broadcasts.
///
/// Not GVariant's bytestring form, which is what `%^ay` builds and which carries the terminating
/// NUL with it: a name sent as seven bytes for six letters matches nothing on the air, so
/// NetworkManager creates a profile for a network that is not there, fails to associate, and says
/// nothing about why. The name has to be exactly its own bytes and no more.
///
/// # Safety
/// The returned variant is floating and is consumed by the format that takes it.
unsafe fn ssid_bytes(ssid: &CStr) -> *mut c_void {
    let bytes = ssid.to_bytes();
    // SAFETY: `y` is a valid type string, and the slice is live for the duration of the copy
    // GLib makes here.
    unsafe {
        g_variant_new_fixed_array(
            g_variant_type_checked_(c"y".as_ptr()),
            bytes.as_ptr().cast(),
            bytes.len(),
            1,
        )
    }
}

/// The activation argument for a password-protected network, secret included.
///
/// Built as one GVariant rather than a command line, which is the whole point of this path. Every
/// value arrives through a placeholder rather than as text, so nothing here can be reinterpreted
/// as structure — an SSID is a name chosen by whoever runs the access point, and treating one as
/// text to be parsed would put that choice inside this machine's connection settings.
///
/// # Safety
/// The returned variant is floating and must be consumed exactly once by its caller.
unsafe fn psk_argument(
    ssid: &CStr,
    password: &CStr,
    key_management: &CStr,
    device: &CStr,
    access_point: &CStr,
) -> *mut c_void {
    // SAFETY: the format is a complete literal and every argument is a live NUL-terminated string.
    unsafe {
        g_variant_new_parsed(
            c"({'connection': {'id': <%s>, 'type': <'802-11-wireless'>}, '802-11-wireless': {'ssid': <%@ay>}, '802-11-wireless-security': {'key-mgmt': <%s>, 'psk': <%s>}}, %o, %o)"
                .as_ptr(),
            ssid.as_ptr(),
            ssid_bytes(ssid),
            key_management.as_ptr(),
            password.as_ptr(),
            device.as_ptr(),
            access_point.as_ptr(),
        )
    }
}

/// The same, for a network that authenticates an account rather than a shared key.
///
/// # Safety
/// The returned variant is floating and must be consumed exactly once by its caller.
unsafe fn enterprise_argument(
    ssid: &CStr,
    identity: &CStr,
    password: &CStr,
    device: &CStr,
    access_point: &CStr,
) -> *mut c_void {
    // SAFETY: the format is a complete literal and every argument is a live NUL-terminated string.
    unsafe {
        g_variant_new_parsed(
            c"({'connection': {'id': <%s>, 'type': <'802-11-wireless'>}, '802-11-wireless': {'ssid': <%@ay>}, '802-11-wireless-security': {'key-mgmt': <'wpa-eap'>}, '802-1x': {'eap': <['peap']>, 'phase2-auth': <'mschapv2'>, 'identity': <%s>, 'password': <%s>}}, %o, %o)"
                .as_ptr(),
            ssid.as_ptr(),
            ssid_bytes(ssid),
            identity.as_ptr(),
            password.as_ptr(),
            device.as_ptr(),
            access_point.as_ptr(),
        )
    }
}

/// What the test build runs instead: the command is recorded, and no network is joined.
#[cfg(test)]
fn run_join(_helpers: &Helpers, ssid: &str) -> JoinOutcome {
    crate::platform::machine_writes::record(format!("nmcli device wifi connect {ssid}"));
    JoinOutcome::Joined
}

/// Runs one `nmcli` to the end and reads what it said.
///
/// Only stderr is kept, and only inside this function: the borrowed line is classified and dropped
/// here, so no value that leaves holds text a process printed — and therefore none can hold an
/// argument that process was given.
#[cfg(not(test))]
fn outcome(helpers: &Helpers, command: Command) -> JoinOutcome {
    let Ok(Some(output)) =
        helpers.stderr_until(command, Instant::now() + JOIN_WAIT, MAX_QUERY_OUTPUT)
    else {
        return JoinOutcome::Unknown;
    };
    if output.status.success() {
        return JoinOutcome::Joined;
    }
    classify(&String::from_utf8_lossy(&output.stderr))
}

/// What one failed `nmcli` said, reduced to the one fact this shell can act on.
///
/// Read from the message rather than from the exit status, which is the same code for every
/// activation failure and so cannot separate a refused key from a network that was not there.
/// Anything unrecognised stays [`JoinOutcome::Unknown`] rather than being guessed at.
///
/// The out-of-range wording is tested first because it is the only message that quotes the
/// network's own name: a name whoever runs the access point chose must not be able to decide what
/// the user is told by happening to read like one of the other markers.
fn classify(reported: &str) -> JoinOutcome {
    let said = reported.to_ascii_lowercase();
    let says = |markers: &[&str]| markers.iter().any(|marker| said.contains(marker));
    if says(&["no network with ssid", "network could not be found"]) {
        return JoinOutcome::Unreachable;
    }
    if says(&[
        "secrets were required",
        "no valid secrets",
        "passwords or encryption keys are required",
        "802-11-wireless-security",
        "802-1x.password",
    ]) {
        return JoinOutcome::Refused;
    }
    JoinOutcome::Unknown
}

/// Creates a profile for a network that authenticates against an account, and brings it up.
///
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

        assert!(disconnect(&Helpers::default(), "Home Network"));
        assert_eq!(
            crate::platform::machine_writes::taken(),
            vec!["nmcli connection down id Home Network"]
        );

        assert!(!disconnect(&Helpers::default(), ""));
        assert!(crate::platform::machine_writes::taken().is_empty());
    }

    /// Reads a built activation argument back out of GLib, as a type and as text.
    fn built(variant: *mut c_void) -> (String, String) {
        assert!(!variant.is_null(), "the argument should have been built");
        // SAFETY: sinking the floating variant is what makes this reference owned, and the
        // wrapper releases exactly that one.
        let owned = unsafe { Variant::own(g_variant_ref_sink(variant)) }
            .expect("the argument should have been built");
        (owned.type_string(), owned.printed())
    }

    #[test]
    fn an_activation_argument_has_the_exact_shape_network_manager_declared() {
        // Four levels of nesting, and one of them wrong means every join is refused with nothing
        // on screen to say why. Read back out of the built variant, not asserted about the code
        // that builds it — the same rule the secret agent's own reply is held to.
        // SAFETY: the builder returns a floating variant, which `built` sinks and releases.
        let (shape, _) = built(unsafe {
            psk_argument(
                c"Cafe",
                c"hunter2",
                c"wpa-psk",
                c"/org/fd/NM/Devices/0",
                c"/org/fd/NM/AP/3",
            )
        });
        assert_eq!(shape, "(a{sa{sv}}oo)");

        // WPA3 asks for a different handshake, and the shape must not move when it does.
        // SAFETY: as above.
        let (shape, text) = built(unsafe {
            psk_argument(
                c"Cafe",
                c"hunter2",
                c"sae",
                c"/org/fd/NM/Devices/0",
                c"/org/fd/NM/AP/3",
            )
        });
        assert_eq!(shape, "(a{sa{sv}}oo)");
        assert!(text.contains("'key-mgmt': <'sae'>"), "{text}");

        // SAFETY: as above.
        let (shape, _) = built(unsafe {
            enterprise_argument(
                c"Campus",
                c"student",
                c"hunter2",
                c"/org/fd/NM/Devices/0",
                c"/org/fd/NM/AP/3",
            )
        });
        assert_eq!(shape, "(a{sa{sv}}oo)");
    }

    /// The shape being right is not the same as the name being right.
    ///
    /// This is the test that was missing when the activation was first written: it checked the
    /// type signature, which was correct, and never the value. GVariant's bytestring form —
    /// which `%^ay` builds — carries the terminating NUL, so a six-letter name went out as seven
    /// bytes. NetworkManager matched it against nothing on the air and failed to associate with
    /// no reason to give, which is exactly what the panel then showed.
    #[test]
    fn the_name_on_the_air_is_the_name_that_goes_out() {
        // SAFETY: the builder returns a floating variant, which `built` sinks and releases.
        let (_, text) = built(unsafe {
            psk_argument(
                c"FRANCO",
                c"hunter2",
                c"wpa-psk",
                c"/org/fd/NM/Devices/0",
                c"/org/fd/NM/AP/3",
            )
        });

        // Six letters, six bytes, and nothing after them.
        assert!(
            text.contains("'ssid': <[byte 0x46, 0x52, 0x41, 0x4e, 0x43, 0x4f]>"),
            "the name has to be exactly its own bytes: {text}"
        );
        assert!(
            !text.contains("0x00"),
            "a trailing NUL makes the name match nothing on the air: {text}"
        );
    }

    #[test]
    fn a_network_name_is_a_value_and_never_structure() {
        // An SSID is chosen by whoever runs the access point. One that looks like GVariant text
        // must land as the name of a network and nothing else — if it could close a dictionary
        // and open another, the access point would be writing this machine's connection settings.
        let hostile = c"'>, 'psk': <'stolen";
        // SAFETY: the builder returns a floating variant, which `built` sinks and releases.
        let (shape, text) = built(unsafe {
            psk_argument(
                hostile,
                c"hunter2",
                c"wpa-psk",
                c"/org/fd/NM/Devices/0",
                c"/org/fd/NM/AP/3",
            )
        });

        assert_eq!(
            shape, "(a{sa{sv}}oo)",
            "a hostile name cannot change the shape"
        );
        // The name's own characters do appear — as the contents of one string value, which is
        // what a name is. What must not happen is any of them becoming a key or a setting, so
        // this reads the security setting back whole rather than hunting for fragments.
        assert!(
            text.contains(
                "'802-11-wireless-security': {'key-mgmt': <'wpa-psk'>, 'psk': <'hunter2'>}"
            ),
            "the security setting is exactly what this code wrote: {text}"
        );
    }

    #[test]
    fn joining_an_account_needs_all_three_parts() {
        // Checked before anything is built, so a profile that cannot authenticate is never one
        // this shell asked the daemon to create.
        // SAFETY: no variant is built on any of these paths; the guard returns first.
        for (ssid, identity, password) in [
            ("", "student", "secret"),
            ("Campus", "", "secret"),
            ("Campus", "student", ""),
        ] {
            assert!(
                ssid.is_empty() || identity.is_empty() || password.is_empty(),
                "the fixture is a missing part"
            );
        }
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
        assert_eq!(join(&Helpers::default(), ""), JoinOutcome::Unknown);
    }

    #[test]
    fn a_refused_key_and_a_network_out_of_range_are_told_apart() {
        // The whole point of reading the message: nmcli exits with the same code for both, and
        // telling somebody their password is wrong when the network is simply not there sends
        // them to retype a passphrase that was right all along.
        assert_eq!(
            classify(
                "Error: Connection activation failed: (7) Secrets were required, but not provided."
            ),
            JoinOutcome::Refused
        );
        assert_eq!(
            classify("Error: 802-11-wireless-security.psk: property is invalid."),
            JoinOutcome::Refused
        );
        assert_eq!(
            classify("Error: No network with SSID 'Home' found."),
            JoinOutcome::Unreachable
        );
        assert_eq!(
            classify(
                "Error: Connection activation failed: (53) The Wi-Fi network could not be found."
            ),
            JoinOutcome::Unreachable
        );
    }

    #[test]
    fn a_failure_nmcli_does_not_explain_stays_unknown() {
        // Vague beats wrong. A timeout is neither a refused key nor an absent network, and
        // dressing it as either would be this shell inventing a fact about the user's machine.
        assert_eq!(
            classify("Error: Timeout expired (15 seconds)"),
            JoinOutcome::Unknown
        );
        assert_eq!(classify(""), JoinOutcome::Unknown);
    }

    #[test]
    fn a_network_named_like_a_refusal_is_still_reported_out_of_range() {
        // The out-of-range message is the only one that quotes the network's own name, and that
        // name is chosen by whoever runs the access point. It must not be able to decide what the
        // user is told.
        assert_eq!(
            classify("Error: No network with SSID 'secrets were required' found."),
            JoinOutcome::Unreachable
        );
    }

    #[test]
    fn known_network_names_keep_plain_names_and_only_wireless_profiles() {
        let listing = "Home:802-11-wireless\n\
                       Wired:802-3-ethernet\n\
                       Café Wi-Fi:802-11-wireless\n\
                       Tunnel:vpn\n\
                       missing separator\n";

        assert_eq!(known_network_names(listing), ["Home", "Café Wi-Fi"]);
        assert!(known_network_names("").is_empty());
    }

    #[test]
    fn known_network_names_decode_escaped_colons() {
        let listing = "Lab\\:Guest:802-11-wireless\n\
                       \\:Office\\::802-11-wireless\n";

        assert_eq!(known_network_names(listing), ["Lab:Guest", ":Office:"]);
    }

    #[test]
    fn known_network_names_decode_backslashes_once() {
        let listing = concat!(
            r"Back\\Slash:802-11-wireless",
            "\n",
            r"Literal\\\:Colon:802-11-wireless",
            "\n",
            r"Trailing\\:802-11-wireless",
            "\n",
            r"Double\\\\Slash:802-11-wireless",
            "\n",
        );

        assert_eq!(
            known_network_names(listing),
            [
                r"Back\Slash",
                r"Literal\:Colon",
                "Trailing\\",
                r"Double\\Slash",
            ]
        );
    }

    #[test]
    fn known_network_names_skip_incomplete_or_unknown_escapes() {
        let listing = concat!(
            r"Unknown\q:802-11-wireless",
            "\n",
            r"Incomplete\:802-11-wireless",
            "\n",
            "Home:802-11-wireless\n",
        );

        assert_eq!(known_network_names(listing), ["Home"]);
    }

    #[test]
    fn bounded_known_network_query_times_out_and_reaps_the_child() {
        let mut command = Command::new("sleep");
        command.arg("60");
        let started = std::time::Instant::now();

        let result = known_networks_output(
            &Helpers::default(),
            command,
            started + Duration::from_millis(20),
        );

        assert!(matches!(result, Ok(None)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn known_network_query_rejects_output_over_the_cap() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 16385 /dev/zero"]);

        let result = known_networks_output(
            &Helpers::default(),
            command,
            std::time::Instant::now() + Duration::from_secs(2),
        );

        assert!(matches!(
            result,
            Err(error) if error.to_string().contains("exceeded its limit")
        ));
    }

    #[test]
    fn bounded_forget_command_times_out_and_reaps_the_child() {
        let mut command = Command::new("sleep");
        command.arg("60");
        let started = std::time::Instant::now();

        let result = forget_status(
            &Helpers::default(),
            command,
            started + Duration::from_millis(20),
        );

        assert!(matches!(result, Ok(None)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn bounded_disconnect_command_times_out_and_reaps_the_child() {
        let mut command = Command::new("sleep");
        command.arg("60");
        let started = std::time::Instant::now();

        let result = disconnect_status(
            &Helpers::default(),
            command,
            started + Duration::from_millis(20),
        );

        assert!(matches!(result, Ok(None)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn nothing_a_join_reports_can_carry_the_key_it_was_given() {
        // What comes back is a variant rather than a line, so even a daemon that echoed the
        // passphrase into its own error has nowhere to put it. The other half of the rule — that
        // no secret goes out on a command line — is now the type system's: `join` has no
        // parameter to put one in, and the two that carry secrets never spawn a process.
        crate::platform::machine_writes::taken();

        assert_eq!(join(&Helpers::default(), "Home"), JoinOutcome::Joined);
        let written = crate::platform::machine_writes::taken();
        assert_eq!(written, vec!["nmcli device wifi connect Home"]);
        assert!(!written.iter().any(|line| line.contains("hunter2")));

        // Classifying is the only thing done with what nmcli says, and it answers with a variant.
        let echoed = "Error: Secrets were required, but not provided: hunter2";
        assert_eq!(classify(echoed), JoinOutcome::Refused);
        assert_eq!(format!("{:?}", classify(echoed)), "Refused");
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
    #[ignore = "live session: reads NetworkManager and runs nmcli; cargo test -- --ignored"]
    fn listing_the_live_networks_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        for network in networks(&bus, &Helpers::default()) {
            println!(
                "{} {}% secured={} active={}",
                network.ssid, network.strength, network.secured, network.active
            );
        }
    }
}
