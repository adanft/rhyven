//! Proof that this process is the only lock on this session.
//!
//! Not the overlay's control socket, and deliberately so. That socket exists to make a second
//! press close the first overlay or hand the slot over, and a lock must do neither: a lock screen
//! another process can dismiss is not one, and handing the session over mid-lock would mean a
//! moment with nothing covering it. What a lock needs is only the question "is one already up?",
//! which an advisory file lock answers without a protocol.
//!
//! The kernel releases the lock when the holder ends, however it ends, so a lock screen that
//! crashed leaves nothing behind for the next one to clear — the file may stay, but the claim on
//! it does not. That is the property a pid file written by hand does not have.

use std::ffi::c_int;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// The name under the runtime directory. One per session, beside the sockets.
const GUARD_NAME: &str = "lock.guard";
const APPLICATION_DIRECTORY: &str = "wayface";

/// `flock(2)`'s exclusive, non-blocking request. Advisory, which is all this needs: nothing else
/// opens this file, and the question is about processes rather than about bytes.
const LOCK_EX: c_int = 2;
const LOCK_NB: c_int = 4;
/// `EWOULDBLOCK`, which on Linux is `EAGAIN`: somebody else holds the claim.
const EWOULDBLOCK: i32 = 11;

unsafe extern "C" {
    fn flock(fd: c_int, operation: c_int) -> c_int;
}

/// What asking for the guard told us.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Claim {
    /// This process holds it, or the guard could not be consulted at all. Lock either way.
    Held,
    /// Another lock screen is already up. This process has nothing to add.
    AlreadyLocked,
}

/// The guard file, held open for as long as the lock is up.
///
/// Nothing is read from it or written to it: what matters is that it is open and claimed, and
/// that closing it — including by ending, cleanly or not — releases the claim.
pub(super) struct Guard {
    _file: File,
}

impl Guard {
    /// Claims the guard for this session, saying whether this process should go on to lock.
    pub(super) fn claim() -> (Claim, Option<Self>) {
        match guard_path() {
            Some(path) => claim_at(&path),
            // A runtime directory this shell cannot use is not a reason to leave a session
            // unlocked, so the uncertainty is spent on the safe side.
            None => (Claim::Held, None),
        }
    }
}

/// Claims one named guard file. The path is handed in so a test can exercise the claim against a
/// directory of its own rather than against the session's — the same seam the stored preferences
/// are read through, and for the same reason: nothing here may depend on the environment a test
/// would have to change underneath every other test running beside it.
fn claim_at(path: &Path) -> (Claim, Option<Guard>) {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path);
    let Ok(file) = file else {
        return (Claim::Held, None);
    };
    // SAFETY: the descriptor belongs to `file`, which outlives this call, and the operation is
    // the pair of flags flock documents.
    if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
        return (Claim::Held, Some(Guard { _file: file }));
    }
    // A refusal to wait is another lock holding it. Any other refusal is this process's own
    // trouble with the file, and covering the screen is still the safer answer to that.
    match io::Error::last_os_error().raw_os_error() {
        Some(EWOULDBLOCK) => (Claim::AlreadyLocked, None),
        _ => (Claim::Held, None),
    }
}

fn guard_path() -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    if !runtime.is_absolute() {
        return None;
    }
    let application = runtime.join(APPLICATION_DIRECTORY);
    match std::fs::create_dir(&application) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    Some(application.join(GUARD_NAME))
}

#[cfg(test)]
mod tests {
    use super::{Claim, claim_at};

    /// Held for the length of every test in this module, so that no two of them are inside this
    /// process at once.
    ///
    /// A descriptor belongs to the process rather than to the thread that opened it, and one of
    /// these tests forks. A fork copies every descriptor open at that instant, so a stand-in
    /// checker started while another test held its own claim would inherit that claim too and go
    /// on holding it after the test let go — which is exactly the failure the forking test exists
    /// to describe, arriving in the wrong test. The child closes what it inherited, but it can
    /// only do so once it is already running, and the window between the two is enough: it showed
    /// up as one red run in twenty-five.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Takes the lock above, surviving a poisoning: a test that panicked while holding it has
    /// already failed, and turning its neighbours red as well would only hide which one it was.
    fn alone() -> std::sync::MutexGuard<'static, ()> {
        ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!("wayface-guard-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&directory);
        directory.join(name)
    }

    #[test]
    fn the_first_claim_is_held_and_the_next_process_is_told_to_stand_down() {
        let _alone = alone();
        let path = scratch("first.guard");
        let _ = std::fs::remove_file(&path);

        let (claim, guard) = claim_at(&path);
        assert_eq!(claim, Claim::Held);
        assert!(guard.is_some());

        // A second claim from a forked child is what a second `wayface lock` really is, and the
        // fork is what makes the answer meaningful: flock is held per open file description, so
        // a second open inside this same process would be granted its own and prove nothing.
        assert_eq!(claim_in_a_child(&path), Some(Claim::AlreadyLocked));

        drop(guard);
        // Released with the holder, so the session can be locked again afterwards.
        assert_eq!(claim_in_a_child(&path), Some(Claim::Held));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_unopenable_guard_still_lets_the_session_lock() {
        let _alone = alone();
        // A directory where a file belongs: opening it for writing fails, and the answer is
        // still to lock, because an unlocked session is the worse outcome.
        let path = scratch("directory.guard");
        let _ = std::fs::create_dir_all(&path);

        let (claim, guard) = claim_at(&path);

        assert_eq!(claim, Claim::Held);
        assert!(guard.is_none());
        let _ = std::fs::remove_dir(&path);
    }

    #[test]
    fn a_claim_taken_before_a_fork_outlives_this_process_and_one_taken_after_does_not() {
        let _alone = alone();
        // The ordering rule `run` is built on. flock is held per open file description, and a
        // fork copies the description rather than the claim, so a child forked while a claim is
        // open holds that claim for as long as it lives — including after the process that made
        // it has gone. A lock screen whose checker outlived it would then look, to the next
        // `wayface lock`, exactly like a session that is already covered.
        let path = scratch("ordering.guard");
        let _ = std::fs::remove_file(&path);

        // Claimed, then forked: the wrong order. The stand-in checker keeps that one descriptor.
        let claimed = open_and_claim(&path);
        let inheritor = stand_in_checker(claimed);
        close_fd(claimed);
        assert_eq!(
            claim_in_a_child(&path),
            Some(Claim::AlreadyLocked),
            "the child inherited the claim and holds it after its parent let go"
        );
        end_child(inheritor);

        // Forked, then claimed: the order `run` uses. The child carries no copy of it.
        let survivor = stand_in_checker(-1);
        let claimed = open_and_claim(&path);
        close_fd(claimed);
        assert_eq!(
            claim_in_a_child(&path),
            Some(Claim::Held),
            "a claim taken after the fork is released with its holder, child still alive"
        );
        end_child(survivor);
        let _ = std::fs::remove_file(&path);
    }

    /// Opens one guard file and claims it, answering the raw descriptor holding the claim.
    fn open_and_claim(path: &std::path::Path) -> i32 {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .expect("the scratch guard file opens");
        let fd = std::os::fd::IntoRawFd::into_raw_fd(file);
        // SAFETY: the descriptor is open and owned here until `close_fd`.
        assert_eq!(
            unsafe { super::flock(fd, super::LOCK_EX | super::LOCK_NB) },
            0
        );
        fd
    }

    /// Forks a child that stays alive holding `keep` and nothing else, standing in for a checker.
    ///
    /// Everything else is closed on the way in. A fork in a test harness inherits every other
    /// test's open files too, and a child holding those would answer questions no test asked.
    fn stand_in_checker(keep: i32) -> i32 {
        // SAFETY: the child closes descriptors, sleeps, and leaves through `_exit`, running no
        // destructor and touching no lock another thread of this harness could hold.
        let child = unsafe { fork() };
        if child == 0 {
            for fd in 3..1024 {
                if fd != keep {
                    // SAFETY: closing a descriptor that may not exist answers EBADF and is safe.
                    unsafe { close(fd) };
                }
            }
            // SAFETY: sleeping is all this child does until its parent ends it.
            unsafe {
                pause();
                _exit(0)
            };
        }
        child
    }

    fn close_fd(fd: i32) {
        // SAFETY: the descriptor was opened by `open_and_claim` and is closed once.
        unsafe { close(fd) };
    }

    /// Ends one and reaps it, so no test leaves a process behind.
    fn end_child(child: i32) {
        if child <= 0 {
            return;
        }
        let mut status = 0;
        // SAFETY: the pid is one this test forked and has not yet reaped.
        unsafe {
            kill(child, SIGKILL);
            waitpid(child, &mut status, 0);
        }
    }

    const SIGKILL: i32 = 9;

    unsafe extern "C" {
        fn fork() -> i32;
        fn _exit(status: i32) -> !;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        fn kill(pid: i32, signal: i32) -> i32;
        fn pause() -> i32;
        fn close(fd: i32) -> i32;
    }

    /// Runs one claim in a forked child and reports what it saw, or `None` if the fork failed.
    fn claim_in_a_child(path: &std::path::Path) -> Option<Claim> {
        // SAFETY: the child only claims a file and exits through `_exit`, running no destructor
        // and touching no lock this thread could hold.
        let child = unsafe { fork() };
        if child < 0 {
            return None;
        }
        if child == 0 {
            let (claim, _guard) = claim_at(path);
            // SAFETY: the child ends here without unwinding into the harness's frames.
            unsafe { _exit(i32::from(claim == Claim::AlreadyLocked)) };
        }
        let mut status = 0;
        // SAFETY: `status` is a live int for the duration of the call.
        if unsafe { waitpid(child, &mut status, 0) } < 0 {
            return None;
        }
        let exited = (status & 0x7f) == 0;
        let code = (status >> 8) & 0xff;
        exited.then_some(if code == 1 {
            Claim::AlreadyLocked
        } else {
            Claim::Held
        })
    }
}
