//! A cheap first answer to "is a lock screen already up?".
//!
//! Not the overlay's control socket, and deliberately so. That socket exists to make a second
//! press close the first overlay or hand the slot over, and a lock must do neither: a lock screen
//! another process can dismiss is not one, and handing the session over mid-lock would mean a
//! moment with nothing covering it. What a lock needs is only the question, which an advisory
//! file lock answers without a protocol.
//!
//! The kernel releases the lock when the holder ends, however it ends, so a lock screen that
//! crashed leaves nothing behind for the next one to clear — the file may stay, but the claim on
//! it does not. That is the property a pid file written by hand does not have.
//!
//! What this is *not* is authority. The file lives under the session's runtime directory, so any
//! process running as this user can open it and hold a claim on it for ever — and if that were
//! enough to stop a lock, then any such process could keep the screen from ever being covered,
//! including on the way into a suspend. Killing a live lock is safe, because the compositor keeps
//! the session covered when the client disappears; letting a squatted file *prevent* one is the
//! opposite, and it is the only direction that fails open.
//!
//! So the authority is the compositor, which actually knows. `ext-session-lock-v1` says a second
//! lock object is answered with `finished` — the protocol's own words are "there is already
//! another ext_session_lock_v1 object held by a client" — and that answer costs this process one
//! connection and a clean exit. This file only decides whether to expect it.

use crate::platform::secure_dir::{
    DirectoryAccess, open_or_create_directory, open_or_create_private_file, open_root,
};
use std::ffi::c_int;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, RawFd};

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
///
/// Neither answer stops this process from going on to cover the screen. The difference is what
/// it expects the compositor to say next, which is worth a line in the log and nothing more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Claim {
    /// This process holds it, or the guard could not be consulted at all.
    Held,
    /// Somebody else holds it. Probably another lock screen; possibly a process squatting on the
    /// file. The compositor is asked either way and its answer is the one that counts.
    HeldByAnother,
}

/// The guard file, held open for as long as the lock is up.
///
/// Nothing is read from it or written to it: what matters is that it is open and claimed, and
/// that closing it — including by ending, cleanly or not — releases the claim.
pub(super) struct Guard {
    _file: File,
}

impl Guard {
    /// Asks the guard, and holds it when it was free.
    ///
    /// The runtime directory is opened the way every other private thing in this shell is: as a
    /// descriptor validated for owner and mode, with the application's own subdirectory created
    /// `0700` beneath it. The file is then opened relative to that descriptor and checked on the
    /// descriptor rather than on its name, so a file planted at that name by somebody else is
    /// refused rather than claimed. None of that stops a process running as this user from
    /// opening the legitimate file and holding it — nothing can — which is why the answer is
    /// advice rather than a decision.
    pub(super) fn claim() -> (Claim, Option<Self>) {
        // A runtime directory this shell cannot use is not a reason to leave a session unlocked,
        // so every uncertainty here is spent on the side of asking the compositor anyway.
        let Ok(root) = open_root("XDG_RUNTIME_DIR", DirectoryAccess::Private) else {
            return (Claim::Held, None);
        };
        let Ok(directory) = open_or_create_directory(
            root.as_raw_fd(),
            APPLICATION_DIRECTORY,
            DirectoryAccess::Private,
        ) else {
            return (Claim::Held, None);
        };
        claim_in(directory.as_raw_fd(), GUARD_NAME)
    }
}

/// Claims one named guard file inside an already-trusted directory.
///
/// The directory is handed in so a test can exercise the claim against one of its own rather than
/// against the session's — the same seam the stored preferences are read through, and for the
/// same reason: nothing here may depend on an environment variable a test would have to change
/// underneath every other test running beside it.
fn claim_in(dirfd: RawFd, name: &str) -> (Claim, Option<Guard>) {
    let Ok(fd) = open_or_create_private_file(dirfd, name) else {
        return (Claim::Held, None);
    };
    let file = File::from(fd);
    // SAFETY: the descriptor belongs to `file`, which outlives this call, and the operation is
    // the pair of flags flock documents.
    if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
        return (Claim::Held, Some(Guard { _file: file }));
    }
    // A refusal to wait is somebody holding it. Any other refusal is this process's own trouble
    // with the file, and asking the compositor is still the better answer to that.
    match io::Error::last_os_error().raw_os_error() {
        Some(EWOULDBLOCK) => (Claim::HeldByAnother, None),
        _ => (Claim::Held, None),
    }
}

#[cfg(test)]
mod tests {
    use super::{Claim, claim_in};
    use std::os::fd::AsRawFd;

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

    /// The scratch directory these tests claim inside, as the descriptor `claim_in` wants.
    fn scratch_dir() -> std::fs::File {
        let directory = std::env::temp_dir().join(format!("wayface-guard-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&directory);
        std::fs::File::open(&directory).expect("the scratch directory opens")
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("wayface-guard-{}", std::process::id()))
            .join(name)
    }

    #[test]
    fn the_first_claim_is_held_and_the_next_process_is_told_to_stand_down() {
        let _alone = alone();
        let directory = scratch_dir();
        let _ = std::fs::remove_file(scratch("first.guard"));

        let (claim, guard) = claim_in(directory.as_raw_fd(), "first.guard");
        assert_eq!(claim, Claim::Held);
        assert!(guard.is_some());

        // A second claim from a forked child is what a second `wayface lock` really is, and the
        // fork is what makes the answer meaningful: flock is held per open file description, so
        // a second open inside this same process would be granted its own and prove nothing.
        assert_eq!(
            claim_in_a_child(directory.as_raw_fd(), "first.guard"),
            Some(Claim::HeldByAnother)
        );

        drop(guard);
        // Released with the holder, so the session can be locked again afterwards.
        assert_eq!(
            claim_in_a_child(directory.as_raw_fd(), "first.guard"),
            Some(Claim::Held)
        );
        let _ = std::fs::remove_file(scratch("first.guard"));
    }

    #[test]
    fn an_unopenable_guard_still_lets_the_session_lock() {
        let _alone = alone();
        // A directory where a file belongs: opening it for writing fails, and the answer is
        // still to lock, because an unlocked session is the worse outcome.
        let directory = scratch_dir();
        let _ = std::fs::create_dir_all(scratch("directory.guard"));

        let (claim, guard) = claim_in(directory.as_raw_fd(), "directory.guard");

        assert_eq!(claim, Claim::Held);
        assert!(guard.is_none());
        let _ = std::fs::remove_dir(scratch("directory.guard"));
    }

    #[test]
    fn a_guard_file_somebody_else_owns_is_refused_rather_than_claimed() {
        let _alone = alone();
        // The check that stops a *planted* file being adopted. Ownership cannot be faked in a
        // test running as one user, so the mode is what is exercised: a file left group- or
        // world-accessible is not one this shell wrote, and claiming it would mean trusting a
        // name rather than a descriptor.
        use std::os::unix::fs::PermissionsExt;
        let directory = scratch_dir();
        let path = scratch("planted.guard");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, b"").expect("the planted file is written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666))
            .expect("the planted file is made world-writable");

        let (claim, guard) = claim_in(directory.as_raw_fd(), "planted.guard");

        // Refused, and the answer is still to go on and ask the compositor.
        assert_eq!(claim, Claim::Held);
        assert!(guard.is_none(), "a planted file must not be claimed");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_claim_taken_before_a_fork_outlives_this_process_and_one_taken_after_does_not() {
        let _alone = alone();
        // The ordering rule `run` is built on. flock is held per open file description, and a
        // fork copies the description rather than the claim, so a child forked while a claim is
        // open holds that claim for as long as it lives — including after the process that made
        // it has gone. A lock screen whose checker outlived it would then look, to the next
        // `wayface lock`, exactly like a session that is already covered.
        let directory = scratch_dir();
        let path = scratch("ordering.guard");
        let _ = std::fs::remove_file(&path);

        // Claimed, then forked: the wrong order. The stand-in checker keeps that one descriptor.
        let claimed = open_and_claim(&path);
        let inheritor = stand_in_checker(claimed);
        close_fd(claimed);
        assert_eq!(
            claim_in_a_child(directory.as_raw_fd(), "ordering.guard"),
            Some(Claim::HeldByAnother),
            "the child inherited the claim and holds it after its parent let go"
        );
        end_child(inheritor);

        // Forked, then claimed: the order `run` uses. The child carries no copy of it.
        let survivor = stand_in_checker(-1);
        let claimed = open_and_claim(&path);
        close_fd(claimed);
        assert_eq!(
            claim_in_a_child(directory.as_raw_fd(), "ordering.guard"),
            Some(Claim::Held),
            "a claim taken after the fork is released with its holder, child still alive"
        );
        end_child(survivor);
        let _ = std::fs::remove_file(&path);
    }

    /// Opens one guard file and claims it, answering the raw descriptor holding the claim.
    ///
    /// By path rather than through `claim_in`, because what this stands in for is a *checker*
    /// inheriting a descriptor — the claim's route into the file is not what the test is about.
    fn open_and_claim(path: &std::path::Path) -> i32 {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            // The mode the shell's own guard is created with. Anything looser is refused by
            // `claim_in`, so a helper that used the umask's default would be testing the
            // refusal rather than the inheritance this test is about.
            .mode(0o600)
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
    fn claim_in_a_child(dirfd: i32, name: &str) -> Option<Claim> {
        // SAFETY: the child only claims a file and exits through `_exit`, running no destructor
        // and touching no lock this thread could hold.
        let child = unsafe { fork() };
        if child < 0 {
            return None;
        }
        if child == 0 {
            let (claim, _guard) = claim_in(dirfd, name);
            // SAFETY: the child ends here without unwinding into the harness's frames.
            unsafe { _exit(i32::from(claim == Claim::HeldByAnother)) };
        }
        let mut status = 0;
        // SAFETY: `status` is a live int for the duration of the call.
        if unsafe { waitpid(child, &mut status, 0) } < 0 {
            return None;
        }
        let exited = (status & 0x7f) == 0;
        let code = (status >> 8) & 0xff;
        exited.then_some(if code == 1 {
            Claim::HeldByAnother
        } else {
            Claim::Held
        })
    }
}
