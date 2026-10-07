//! The session lock: `rhyven lock`.
//!
//! One process per lock, living for as long as the screen is covered. It is not an overlay, and
//! the difference is not a detail of implementation: an overlay exists to be dismissed, and a
//! lock exists to refuse to be. So this is a sibling of `runtime::overlay` rather than a feature
//! inside it, sharing only what any Wayland session needs.
//!
//! The order in [`run`] is the whole security design and is written to be unmissable: the checker
//! is forked before this process has a display, a GPU context or a thread, because a fork after
//! any of those inherits half of them. Everything else follows from that one line being first.

mod clock;
mod guard;
mod keys;
mod ready;
mod session;
mod surfaces;

use crate::features::lockscreen::model::Lockscreen;
use crate::platform::glib_context::GlibContext;
use crate::platform::pam::{Authenticator, ServiceName};
use crate::platform::system_bus::SystemBus;
use crate::platform::{log, preferences, system_services};
use guard::{Claim, Guard};
use ready::Ready;
use session::{Ending, LockSession};
use std::path::PathBuf;

/// Covers the session and stays until it is opened again.
///
/// The steps are in this order for reasons that are not interchangeable:
///
/// 1. The checker is forked. Nothing has been connected to, nothing has been opened, no thread
///    has been started and no GPU context exists, which is the only state a fork of this process
///    is sound in.
/// 2. The guard is claimed. After the fork, because a descriptor opened before it is inherited
///    by the checker, and an inherited copy holds the claim open for as long as the checker
///    lives — which would leave a session that lost its lock screen looking locked to the next
///    `rhyven lock` while nothing covered it.
/// 3. Only then is the compositor connected to and the session locked.
/// 4. Who this is is read over the bus once the screen is already covered, never before.
///
/// A checker that could not be forked ends this before step three: a lock screen that can never
/// accept a password is a screen with no way out, and refusing to cover anything is the only
/// honest answer to that.
pub(crate) fn run(ready_fd: Option<i32>) -> Result<(), String> {
    // FIRST, before anything else in this function and before this process opens or connects to
    // anything at all. The checker is a fork of this process, and a fork carries across one
    // thread and every open descriptor: a display connection, a GPU context or a worker thread
    // would arrive in the child as a half of itself, and an open file would arrive whole,
    // holding whatever that file was holding. `Authenticator` says the same in its own words;
    // this is the call site the rule is about.
    let service = ServiceName::detect();
    let Some(authenticator) = Authenticator::spawn(service) else {
        return Err("unable to start the password checker; the session was not locked".into());
    };
    if service.fell_back() {
        log::line(
            log::Level::State,
            "lock",
            "/etc/pam.d/rhyven is not installed; authenticating against the login stack instead",
        );
    }

    // Claimed after the fork so that the claim ends when this process does, rather than living
    // on inside the checker. Held for the rest of `run` through `_guard`.
    //
    // The answer is not obeyed, and that is the point. The file lives where any process running
    // as this user can open it, so treating "somebody holds it" as a reason not to cover the
    // screen would let any such process keep the screen from ever being covered — including on
    // the way into a suspend, where the resident releases its inhibitor the moment this process
    // exits. The compositor is asked instead: it answers a second lock with `finished`, which
    // costs one connection and a quiet exit, and it cannot be squatted.
    let (claim, _guard) = Guard::claim();
    if claim == Claim::HeldByAnother {
        log::line(
            log::Level::State,
            "lock",
            "another process holds the lock guard; asking the compositor anyway",
        );
    }

    // The name is the one the system can answer without asking anybody: the account's own
    // record, read here, costs a lookup rather than a round trip. The portrait and any better
    // name arrive later, from `identity`, once the screen is already covered.
    let Some(model) = Lockscreen::new(session::fallback_user_name(), None, wallpaper()) else {
        return Err("unable to lock a page for the password; the session was not locked".into());
    };
    if !model.password().is_locked() {
        // The page still exists and is still wiped by hand; what it lost is the promise that the
        // kernel will not write it to swap. Worth saying once, and not worth refusing to lock
        // over: the usual cause is a memory-lock limit this shell does not get to raise.
        log::line(
            log::Level::State,
            "lock",
            "the password page could not be locked into memory; it may reach swap",
        );
    }
    // SAFETY: nothing in this process owns this descriptor. The parser accepts only the one
    // number the resident places, and the checker's own pipes were made before this point and
    // landed above it — so the only descriptor this process holds at that number is the one it
    // was given. `adopt` refuses anything there that is not a pipe.
    let ready = ready_fd.and_then(|fd| unsafe { Ready::adopt(fd) });
    // Handed in rather than called here: this is the reading that talks to another service, and
    // the session is the only thing that knows when the screen is covered enough to afford it.
    let session = LockSession::new(
        model,
        authenticator,
        preferences::current_theme(),
        identity,
        ready,
        claim == Claim::HeldByAnother,
    );
    match session.run()? {
        Ending::Unlocked => Ok(()),
        // The guard said another process held it and the compositor agreed. Nothing was covered
        // and nothing was disturbed: this is what a second `rhyven lock` is supposed to do. A
        // refusal nobody predicted is not this — it lands in `Failed` and is reported, because a
        // screen that was never covered must never be reported as an ordinary end.
        Ending::Declined => Ok(()),
        // The session is open, so this exits as an opened session does and the resident clears
        // the hint. The line is what keeps that honest: nobody typed a password, and a lock the
        // compositor ends is worth knowing about.
        Ending::Revoked => {
            crate::platform::log::line(
                crate::platform::log::Level::State,
                "session.lock",
                "the compositor ended this lock; the session is open",
            );
            Ok(())
        }
        Ending::Failed => Err("the session lock ended without being unlocked".into()),
    }
}

/// Who the lock screen greets, and the picture beside the name.
pub(super) struct Identity {
    pub(super) name: Option<String>,
    pub(super) avatar: Option<PathBuf>,
}

/// Reads the account's name and portrait once, after the screen is already covered.
///
/// One reading rather than a subscription: neither changes while a screen is locked, and holding
/// a bus connection open for the whole lock would be a connection to keep alive, poll and recover
/// for a fact that was already true.
///
/// It runs late on purpose. This is a synchronous round trip to another service, and a service
/// that is slow to activate, or hung, would hold the desktop in full view for exactly as long as
/// it took to answer — the one interval a lock screen exists to close.
pub(super) fn identity() -> Identity {
    let context = GlibContext::new();
    let bus = context
        .as_ref()
        .and_then(|context| context.with_thread_default(SystemBus::connect));
    let (name, avatar) = match bus {
        Some(bus) => (
            system_services::read_user_name(&bus),
            system_services::read_user_avatar(&bus),
        ),
        None => (None, None),
    };
    Identity {
        name,
        avatar: session::existing(avatar),
    }
}

/// The picture this shell last applied, if it is still there to be drawn.
///
/// Admitted by the store on its way out, under the rule the wallpaper's own reader is held to.
/// Not checked a second time here: this runs before the screen is covered, and a second walk of
/// the same path would only be more time with the desktop in view.
fn wallpaper() -> Option<PathBuf> {
    preferences::wallpaper()
}
