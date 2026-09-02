//! The seat manager's half of locking: who asks for it, and what must wait for it.
//!
//! Nothing here locks anything. `wayface lock` is a process of its own — it forks its password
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
const INHIBIT_WHO: &str = "wayface";
const INHIBIT_WHY: &str = "Locking the screen before sleep";
const INHIBIT_MODE: &str = "delay";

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
    fn is_empty(self) -> bool {
        self == Self::default()
    }
}

/// A connection to the seat manager, bound to this process's own session.
pub(crate) struct Logind {
    /// The object path of the session this process belongs to. Resolved once: a session's path
    /// does not change under it, and the process would be gone with the session if it did.
    session: String,
    /// Set by the signal callbacks. Read and cleared by [`Self::drain`] on the runtime thread,
    /// which is the only other thread that touches it — the subscription was created under the
    /// runtime's own context, so its callbacks run there too.
    signalled: Box<bool>,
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
            signalled: Box::new(false),
            sleeping: false,
            inhibitor: None,
        };
        // The boxed flag rather than a field: this pointer outlives the constructor, and the
        // struct it belongs to is returned by value. Moving a `Box` moves the pointer and not
        // what it points at, so the address handed to the subscription stays the address the
        // callbacks write to.
        let flag: *mut c_void = std::ptr::from_mut::<bool>(logind.signalled.as_mut()).cast();
        bus.watch_signal(
            SERVICE,
            &logind.session,
            SESSION_INTERFACE,
            LOCK_SIGNAL,
            flag,
        )?;
        bus.watch_signal(
            SERVICE,
            &logind.session,
            SESSION_INTERFACE,
            UNLOCK_SIGNAL,
            flag,
        )?;
        bus.watch_signal(
            SERVICE,
            MANAGER_PATH,
            MANAGER_INTERFACE,
            PREPARE_FOR_SLEEP_SIGNAL,
            flag,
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
    /// A signal only means "something moved"; which of the three moved is settled here. Lock and
    /// unlock cannot be told apart by the flag alone, so both are reported and the caller decides
    /// — which costs nothing, because acting on a lock that was really an unlock is locking a
    /// screen the user just asked about, and acting on an unlock is by design a no-op.
    pub(crate) fn drain(&mut self, bus: &SystemBus) -> LogindEvents {
        // Cleared through the box rather than by replacing it: the subscription holds the address
        // of what is inside, and a fresh box would leave the callbacks writing to freed memory.
        if !std::mem::replace(self.signalled.as_mut(), false) {
            return LogindEvents::default();
        }
        let sleeping = bus
            .bool(Property {
                service: SERVICE,
                path: MANAGER_PATH,
                interface: MANAGER_INTERFACE,
                name: PREPARING_FOR_SLEEP,
            })
            .unwrap_or(self.sleeping);
        let events = sleep_transition(self.sleeping, sleeping);
        self.sleeping = sleeping;
        // A flag set by something other than the sleep signal is a lock or unlock request: those
        // are the only other two subscriptions this holds. Reported as both, per the note above.
        if events.is_empty() {
            return LogindEvents {
                lock_asked: true,
                unlock_asked: true,
                ..LogindEvents::default()
            };
        }
        events
    }
}

/// Which way the machine crossed the sleep boundary, if it crossed at all.
///
/// Split out because it is the one decision here that has nothing to do with D-Bus: given what
/// `PreparingForSleep` said last time and what it says now, either the machine is on its way
/// down, on its way back, or in the same place it was.
fn sleep_transition(was_sleeping: bool, sleeping: bool) -> LogindEvents {
    match (was_sleeping, sleeping) {
        (false, true) => LogindEvents {
            preparing_for_sleep: true,
            ..LogindEvents::default()
        },
        (true, false) => LogindEvents {
            resumed: true,
            ..LogindEvents::default()
        },
        _ => LogindEvents::default(),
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
    fn a_sleep_reading_that_did_not_move_reports_nothing() {
        // The case that matters: a `Lock` signal sets the same flag the sleep signal does, and
        // the property read that follows it answers "awake" both times. Reporting a resume there
        // would take the inhibitor back on every lock request.
        assert!(sleep_transition(false, false).is_empty());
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
