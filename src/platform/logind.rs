//! The seat manager's half of locking: who asks for it, and what must wait for it.
//!
//! Nothing here locks anything. `rhyven lock` is a process of its own — it forks its password
//! checker before it connects to Wayland, which a runtime that already has a display and a
//! thread can no longer do — so what this module provides is the two ends around that process:
//! the news that somebody asked for a lock, and the promise to the rest of the system that a
//! screen is covered before the machine sleeps.
//!
//! Three things arrive from logind and one goes back.
//!
//! * `Session.Lock` is what `loginctl lock-session` emits, which is what this shell's own power
//!   menu runs. Without somebody listening for it that button does nothing at all.
//! * `Session.Unlock` is the same request in reverse, and this shell deliberately does not honour
//!   it: a lock screen that another process can open by asking is not a lock screen. The signal
//!   is watched only so the locked hint can be corrected if something else in the session
//!   believes the screen was opened.
//! * `Manager.PrepareForSleep` says the machine is about to suspend, or has just come back.
//!   Before it, a **delay** inhibitor holds sleep off for as long as the descriptor logind handed
//!   back stays open — which is what buys the moment needed to get a lock screen up.
//! * `Session.SetLockedHint` is the one thing said back, so the rest of the session can ask
//!   whether the screen is covered rather than guess.
//!
//! Signals here follow the same discipline as every other bus client in this shell: a signal sets
//! a flag and a property read answers what actually changed. `PreparingForSleep` is a property on
//! the manager for exactly that reason, and reading it beats decoding the signal payload —
//! a suspend that began and ended while this loop was busy elsewhere reads as "awake", which is
//! the truth, rather than as two events to replay in order.

use std::ffi::c_void;
use std::os::fd::OwnedFd;

use super::system_bus::{Call, Property, SystemBus};

const SERVICE: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER_INTERFACE: &str = "org.freedesktop.login1.Manager";
const SESSION_INTERFACE: &str = "org.freedesktop.login1.Session";

const GET_SESSION: &str = "GetSession";
const GET_SESSION_BY_PID: &str = "GetSessionByPID";
const INHIBIT: &str = "Inhibit";
const SET_LOCKED_HINT: &str = "SetLockedHint";
const PREPARING_FOR_SLEEP: &str = "PreparingForSleep";

const LOCK_SIGNAL: &str = "Lock";
const UNLOCK_SIGNAL: &str = "Unlock";
const PREPARE_FOR_SLEEP_SIGNAL: &str = "PrepareForSleep";

/// What the inhibitor asks to be told about, who is asking, why, and how firmly.
///
/// `delay` rather than `block`: a delay inhibitor postpones sleep for a bounded window that
/// logind itself caps, and a block inhibitor would refuse it outright. A shell may ask the
/// machine to wait while it covers the screen; it may not refuse to let the machine sleep.
const INHIBIT_WHAT: &str = "sleep";
const INHIBIT_WHO: &str = "rhyven";
const INHIBIT_WHY: &str = "Locking the screen before sleep";
const INHIBIT_MODE: &str = "delay";

/// Power transitions delegated directly to `org.freedesktop.login1.Manager`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PowerAction {
    Suspend,
    Reboot,
    PowerOff,
}

impl PowerAction {
    pub(crate) const fn method(self) -> &'static str {
        match self {
            Self::Suspend => "Suspend",
            Self::Reboot => "Reboot",
            Self::PowerOff => "PowerOff",
        }
    }
}

/// Asks logind to lock this process's own session (`Session.Lock`).
#[cfg(not(test))]
pub(crate) fn lock_session(bus: &SystemBus) -> Result<(), String> {
    let session = session_path(bus).ok_or_else(|| "unable to resolve logind session".to_owned())?;
    bus.call_for_action(
        Call {
            service: SERVICE,
            path: &session,
            interface: SESSION_INTERFACE,
            method: "Lock",
        },
        std::ptr::null_mut(),
    )
}

/// Requests a non-interactive system power transition via `org.freedesktop.login1.Manager`.
#[cfg(not(test))]
pub(crate) fn trigger_power(bus: &SystemBus, action: PowerAction) -> Result<(), String> {
    bus.call_for_action(
        Call {
            service: SERVICE,
            path: MANAGER_PATH,
            interface: MANAGER_INTERFACE,
            method: action.method(),
        },
        SystemBus::bool_argument(false),
    )
}

/// Sets a kernel backlight/led brightness through `org.freedesktop.login1.Session.SetBrightness`,
/// avoiding any setuid helper, udev rule, or external `brightnessctl` binary on logind sessions.
#[cfg(not(test))]
pub(crate) fn set_brightness(bus: &SystemBus, subsystem: &str, name: &str, value: u32) -> bool {
    let Some(session) = session_path(bus) else {
        return false;
    };
    bus.call(
        Call {
            service: SERVICE,
            path: &session,
            interface: SESSION_INTERFACE,
            method: "SetBrightness",
        },
        SystemBus::two_strings_and_u32_argument(subsystem, name, value),
    )
}

/// What logind said, reduced to what a shell can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct LogindEvents {
    /// Somebody asked for the session to be locked.
    pub(crate) lock_asked: bool,
    /// Somebody asked for it to be opened. Reported, never obeyed — see the module note.
    pub(crate) unlock_asked: bool,
    /// The machine is on its way to sleep and is waiting on the delay inhibitors.
    pub(crate) preparing_for_sleep: bool,
    /// The machine came back from sleep.
    pub(crate) resumed: bool,
}

impl LogindEvents {
    #[cfg(test)]
    fn is_empty(self) -> bool {
        self == Self::default()
    }
}

/// A connection to the seat manager, bound to this process's own session.
pub(crate) struct Logind {
    /// The object path of the session this process belongs to. Resolved once: a session's path
    /// does not change under it, and the process would be gone with the session if it did.
    session: String,
    /// Set by the signal callbacks, one flag per subscription. Read and cleared by
    /// [`Self::drain`] on the runtime thread, which is the only other thread that touches them —
    /// the subscriptions were created under the runtime's own context, so their callbacks run
    /// there too.
    ///
    /// Three flags rather than one. They shared a flag once, on the reasoning that a lock and an
    /// unlock could be reported together and the caller would sort it out — and the caller
    /// sorted it out by locking, so `loginctl unlock-session` covered the screen. The sleep
    /// signal on the same flag was worse: a lock request arriving in the same look as a resume
    /// was lost under it, and a suspend that came and went between two looks read as a lock
    /// request instead of the resume it was.
    lock_signalled: Box<bool>,
    unlock_signalled: Box<bool>,
    sleep_signalled: Box<bool>,
    /// What the last read of `PreparingForSleep` said, so a flag that fires for an unrelated
    /// signal does not report a suspend that is not new.
    sleeping: bool,
    /// The descriptor whose being open is the inhibitor. Dropping it releases the hold.
    inhibitor: Option<OwnedFd>,
}

impl Logind {
    /// Resolves this process's session and subscribes to what it needs, or `None` when there is
    /// no logind to talk to.
    ///
    /// The caller must have pushed its own `GMainContext` as thread-default, exactly as for any
    /// other subscription on this bus: without it the signals arrive into a context nothing here
    /// iterates and the flag is never set.
    pub(crate) fn attach(bus: &mut SystemBus) -> Option<Self> {
        let session = session_path(bus)?;
        // All three subscriptions or none of them. Each is handed the address of a flag this
        // value owns, so one that outlived a constructor which gave up partway would write
        // through freed memory on the next signal — and the signals it watches for are the ones
        // that arrive whether or not anybody managed to subscribe to the rest.
        let mark = bus.subscription_mark();
        let attached = Self::subscribe(bus, session);
        if attached.is_none() {
            bus.unsubscribe_since(mark);
        }
        attached
    }

    /// The three subscriptions, which succeed together or leave the caller to undo them.
    fn subscribe(bus: &mut SystemBus, session: String) -> Option<Self> {
        let mut logind = Self {
            session,
            lock_signalled: Box::new(false),
            unlock_signalled: Box::new(false),
            sleep_signalled: Box::new(false),
            sleeping: false,
            inhibitor: None,
        };
        // Boxed flags rather than fields: these pointers outlive the constructor, and the struct
        // they belong to is returned by value. Moving a `Box` moves the pointer and not what it
        // points at, so the address handed to each subscription stays the address its callback
        // writes to.
        let lock_flag: *mut c_void =
            std::ptr::from_mut::<bool>(logind.lock_signalled.as_mut()).cast();
        let unlock_flag: *mut c_void =
            std::ptr::from_mut::<bool>(logind.unlock_signalled.as_mut()).cast();
        let sleep_flag: *mut c_void =
            std::ptr::from_mut::<bool>(logind.sleep_signalled.as_mut()).cast();
        bus.watch_signal(
            SERVICE,
            &logind.session,
            SESSION_INTERFACE,
            LOCK_SIGNAL,
            lock_flag,
        )?;
        bus.watch_signal(
            SERVICE,
            &logind.session,
            SESSION_INTERFACE,
            UNLOCK_SIGNAL,
            unlock_flag,
        )?;
        bus.watch_signal(
            SERVICE,
            MANAGER_PATH,
            MANAGER_INTERFACE,
            PREPARE_FOR_SLEEP_SIGNAL,
            sleep_flag,
        )?;
        Some(logind)
    }

    /// The session path this attached to, for a diagnostic that has to name it.
    pub(crate) fn session(&self) -> &str {
        &self.session
    }

    /// Asks logind to delay sleep until this shell lets go, reporting whether it agreed.
    ///
    /// Idempotent: a hold already in hand is left alone rather than doubled, because two
    /// descriptors would mean two things to close and one of them would eventually be forgotten.
    pub(crate) fn take_sleep_inhibitor(&mut self, bus: &SystemBus) -> bool {
        if self.inhibitor.is_some() {
            return true;
        }
        let call = Call {
            service: SERVICE,
            path: MANAGER_PATH,
            interface: MANAGER_INTERFACE,
            method: INHIBIT,
        };
        self.inhibitor = bus.call_reply_with_fd(
            call,
            SystemBus::four_string_argument(INHIBIT_WHAT, INHIBIT_WHO, INHIBIT_WHY, INHIBIT_MODE),
        );
        self.inhibitor.is_some()
    }

    /// Lets sleep proceed. Closing the descriptor is the whole mechanism; there is nothing to
    /// tell logind afterwards.
    pub(crate) fn release_sleep_inhibitor(&mut self) {
        self.inhibitor = None;
    }

    /// Tells the session whether its screen is covered.
    ///
    /// Advisory by design — this is a hint the rest of the session may read, not a lock. Whether
    /// logind accepted it is not reported back, because there is nothing a shell could usefully
    /// do about a refusal: the screen is covered either way.
    pub(crate) fn set_locked_hint(&self, bus: &SystemBus, locked: bool) {
        let call = Call {
            service: SERVICE,
            path: &self.session,
            interface: SESSION_INTERFACE,
            method: SET_LOCKED_HINT,
        };
        bus.call(call, SystemBus::bool_argument(locked));
    }

    /// Takes whatever logind said since the last look.
    ///
    /// A lock or unlock signal means exactly what it says and is reported as such. A sleep
    /// signal only means the sleep state moved; which way is settled by reading
    /// `PreparingForSleep` — the signal is the trigger and the property is the source of truth,
    /// the rule every bus client here follows.
    pub(crate) fn drain(&mut self, bus: &SystemBus) -> LogindEvents {
        // Cleared through the boxes rather than by replacing them: each subscription holds the
        // address of what is inside, and a fresh box would leave its callback writing to freed
        // memory.
        let mut events = LogindEvents {
            lock_asked: std::mem::replace(self.lock_signalled.as_mut(), false),
            unlock_asked: std::mem::replace(self.unlock_signalled.as_mut(), false),
            ..LogindEvents::default()
        };
        if !std::mem::replace(self.sleep_signalled.as_mut(), false) {
            return events;
        }
        // A read that fails is answered with the opposite of last time, not with last time: the
        // signal has just said the state moved, and "it did not" is the one reading that cannot
        // be right. Answering "unchanged" here on a machine going down reported a lock request
        // with no deadline, so nothing waited on the screen and nothing released the inhibitor —
        // logind gave up on it at its own limit, with the suspend already past the point the
        // hold existed for.
        let sleeping = bus
            .bool(Property {
                service: SERVICE,
                path: MANAGER_PATH,
                interface: MANAGER_INTERFACE,
                name: PREPARING_FOR_SLEEP,
            })
            .unwrap_or(!self.sleeping);
        let sleep = sleep_transition(self.sleeping, sleeping);
        self.sleeping = sleeping;
        events.preparing_for_sleep = sleep.preparing_for_sleep;
        events.resumed = sleep.resumed;
        events
    }
}

/// Which way the machine crossed the sleep boundary, given that the sleep signal fired.
///
/// Split out because it is the one decision here that has nothing to do with D-Bus: given what
/// `PreparingForSleep` said last time and what it says now, either the machine is on its way
/// down, on its way back, or — the case that used to be read as nothing — already back.
///
/// Only called once the signal has fired, which is what makes the third case decidable: a
/// signal with no visible transition, from a machine that was not sleeping and is not now, is a
/// suspend that came and went between two looks. The inhibitor it consumed is gone either way,
/// and reporting the resume is what gets it replaced.
fn sleep_transition(was_sleeping: bool, sleeping: bool) -> LogindEvents {
    match (was_sleeping, sleeping) {
        (false, true) => LogindEvents {
            preparing_for_sleep: true,
            ..LogindEvents::default()
        },
        (true, false) | (false, false) => LogindEvents {
            resumed: true,
            ..LogindEvents::default()
        },
        (true, true) => LogindEvents::default(),
    }
}

/// This process's session object, by its own id where the session named one and by its pid where
/// it did not.
///
/// `XDG_SESSION_ID` first because it is the session's own answer, set by logind itself when the
/// session was opened, and asking by it costs one call with a value that cannot be stale. The pid
/// lookup is the fallback for a process whose environment lost the variable somewhere between the
/// login and here — which is ordinary enough for anything started by a user manager.
///
/// Not `GetSession("auto")`: that spelling belongs to `loginctl`, which resolves it on the client
/// side before it calls, and passing it over the bus asks logind for a session literally named
/// `auto`. Not the `/session/self` alias either: it answers reads, but the signals this needs are
/// emitted on the session's real path, so a subscription against the alias would match nothing.
fn session_path(bus: &SystemBus) -> Option<String> {
    if let Some(id) = std::env::var("XDG_SESSION_ID")
        .ok()
        .filter(|id| is_session_id(id))
        && let Some(path) = bus
            .call_reply(
                Call {
                    service: SERVICE,
                    path: MANAGER_PATH,
                    interface: MANAGER_INTERFACE,
                    method: GET_SESSION,
                },
                SystemBus::string_argument(&id),
            )
            .and_then(|reply| reply.child(0))
            .and_then(|path| path.as_string())
    {
        return Some(path);
    }
    bus.call_reply(
        Call {
            service: SERVICE,
            path: MANAGER_PATH,
            interface: MANAGER_INTERFACE,
            method: GET_SESSION_BY_PID,
        },
        SystemBus::unsigned_argument(std::process::id()),
    )?
    .child(0)?
    .as_string()
}

/// Whether an environment value is shaped like a session id at all.
///
/// logind's own ids are short and alphanumeric. Checked rather than trusted because this value
/// comes from the environment, and a bus call built from an arbitrary string is a call this shell
/// would rather not make than make wrongly.
fn is_session_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.chars().all(|c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_on_its_way_down_and_one_coming_back_are_told_apart() {
        assert_eq!(
            sleep_transition(false, true),
            LogindEvents {
                preparing_for_sleep: true,
                ..LogindEvents::default()
            }
        );
        assert_eq!(
            sleep_transition(true, false),
            LogindEvents {
                resumed: true,
                ..LogindEvents::default()
            }
        );
    }

    #[test]
    fn a_sleep_signal_with_no_visible_transition_is_a_suspend_already_over() {
        // The sleep signal fired, and the property says "awake" on both sides of it. That is not
        // nothing: it is a suspend that began after the last read and ended before this one —
        // a short sleep, or a runtime that was frozen through the whole of it. The inhibitor it
        // consumed is gone, and the resume is what gets it replaced. Safe to report because the
        // lock signal has a flag of its own now; this function is only ever asked after the
        // sleep signal, so "awake both times" cannot be a lock request in disguise any more.
        assert_eq!(
            sleep_transition(false, false),
            LogindEvents {
                resumed: true,
                ..LogindEvents::default()
            }
        );
        // Still on its way down, and the property still says so: nothing new to report.
        assert!(sleep_transition(true, true).is_empty());
    }

    #[test]
    fn only_a_plausible_session_id_is_asked_about() {
        assert!(is_session_id("2"));
        assert!(is_session_id("c1"));
        assert!(!is_session_id(""));
        assert!(!is_session_id("../../etc"));
        assert!(!is_session_id("a b"));
        assert!(!is_session_id(&"x".repeat(33)));
    }

    #[test]
    fn power_actions_name_the_exact_logind_manager_methods() {
        assert_eq!(PowerAction::Suspend.method(), "Suspend");
        assert_eq!(PowerAction::Reboot.method(), "Reboot");
        assert_eq!(PowerAction::PowerOff.method(), "PowerOff");
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;

    /// Resolves this machine's real session, if it has one.
    ///
    /// Asserts nothing about the answer — a build running in a container or under a CI runner has
    /// no logind session and must not fail for it. What it proves is that the two lookups survive
    /// a real seat manager: that `GetSession` accepts what `XDG_SESSION_ID` holds, or that
    /// `GetSessionByPID` answers for this process, and that the reply is shaped the way the
    /// unwrapping here expects. No synthetic test can cover that, and getting it wrong is a lock
    /// button that silently does nothing.
    #[test]
    #[ignore = "live session: asks logind on the system bus; cargo test -- --ignored"]
    fn resolving_the_live_session_does_not_crash() {
        let Some(bus) = SystemBus::connect() else {
            return;
        };
        match session_path(&bus) {
            Some(path) => println!("logind session: {path}"),
            None => println!("logind session: none on this host"),
        }
    }
}
