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
const APPLICATION_DIRECTORY: &str = "rhyven";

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
    use std::os::fd::{AsRawFd, RawFd};

    /// Runs `scenario` in a forked process of its own, and panics naming the first of `checks`
    /// that it reports did not hold.
    ///
    /// Every claim these tests hold is held in there, never in the harness. A descriptor belongs
    /// to the process rather than to the thread that opened it, and the harness runs every other
    /// test of this binary on threads beside this one — several of which fork children that
    /// pause, wait on a pipe, or have not reached `exec` yet. Each such fork copies every
    /// descriptor open at that instant, a claim's included, and the child goes on holding that
    /// claim after the test that made it let go: a release that read as `HeldByAnother`, about
    /// one full run in ten. Serializing this module's own tests could not reach the forks other
    /// modules make. A process forked from here has one thread, so nothing forks it behind the
    /// scenario's back, and it closes every descriptor but `keep` on the way in, so it holds
    /// nothing another test is waiting to see closed.
    ///
    /// The scenario answers the index of the check that failed. It reports rather than asserts
    /// because a panic in a forked copy of the harness would unwind into the harness's frames.
    fn alone_in_a_process(
        keep: RawFd,
        checks: &[&str],
        scenario: impl FnOnce() -> Result<(), usize>,
    ) {
        // SAFETY: the child closes descriptors, runs the scenario — which claims files, forks and
        // reaps children of its own — and leaves through `_exit`, running no destructor of the
        // harness and taking no lock another thread of it could have held at the fork.
        let child = unsafe { fork() };
        assert!(child >= 0, "the scenario's process forks");
        if child == 0 {
            for fd in 3..1024 {
                if fd != keep {
                    // SAFETY: closing a descriptor that may not exist answers EBADF and is safe.
                    unsafe { close(fd) };
                }
            }
            let code = match scenario() {
                Ok(()) => 0,
                // An exit status carries eight bits; 255 still names no check.
                Err(index) => u8::try_from(index.saturating_add(1)).map_or(255, i32::from),
            };
            // SAFETY: the child ends here without unwinding into the harness's frames.
            unsafe { _exit(code) };
        }
        match exit_code(child) {
            Some(0) => {}
            Some(code) => match usize::try_from(code - 1)
                .ok()
                .and_then(|index| checks.get(index))
            {
                Some(check) => panic!("expected {check}"),
                None => panic!("the scenario exited with {code}"),
            },
            None => panic!("the scenario's process did not exit normally"),
        }
    }

    /// One expectation inside a scenario: `Err(index)` when it does not hold.
    fn check(holds: bool, index: usize) -> Result<(), usize> {
        if holds { Ok(()) } else { Err(index) }
    }

    /// The scratch directory these tests claim inside, as the descriptor `claim_in` wants.
    fn scratch_dir() -> std::fs::File {
        let directory = std::env::temp_dir().join(format!("rhyven-guard-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&directory);
        std::fs::File::open(&directory).expect("the scratch directory opens")
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("rhyven-guard-{}", std::process::id()))
            .join(name)
    }

    #[test]
    fn the_first_claim_is_held_and_the_next_process_is_told_to_stand_down() {
        let directory = scratch_dir();
        let dirfd = directory.as_raw_fd();
        let _ = std::fs::remove_file(scratch("first.guard"));

        let checks = [
            "the first claim to be held",
            "a second process to be told to stand down",
            "the claim to be released with its holder",
        ];
        alone_in_a_process(dirfd, &checks, || {
            let (claim, guard) = claim_in(dirfd, "first.guard");
            check(claim == Claim::Held && guard.is_some(), 0)?;
            // A second claim from a forked child is what a second `rhyven lock` really is, and
            // the fork is what makes the answer meaningful: flock is held per open file
            // description, so a second open inside this same process would be granted its own
            // and prove nothing.
            check(
                claim_in_a_child(dirfd, "first.guard") == Some(Claim::HeldByAnother),
                1,
            )?;
            drop(guard);
            // Released with the holder, so the session can be locked again afterwards.
            check(
                claim_in_a_child(dirfd, "first.guard") == Some(Claim::Held),
                2,
            )
        });
        let _ = std::fs::remove_file(scratch("first.guard"));
    }

    #[test]
    fn an_unopenable_guard_still_lets_the_session_lock() {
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
        // The ordering rule `run` is built on. flock is held per open file description, and a
        // fork copies the description rather than the claim, so a child forked while a claim is
        // open holds that claim for as long as it lives — including after the process that made
        // it has gone. A lock screen whose checker outlived it would then look, to the next
        // `rhyven lock`, exactly like a session that is already covered.
        let directory = scratch_dir();
        let dirfd = directory.as_raw_fd();
        let path = scratch("ordering.guard");
        let _ = std::fs::remove_file(&path);

        let checks = [
            "the scratch guard file to be opened and claimed",
            "a child forked after the claim to hold it after its parent let go",
            "a claim taken after the fork to be released with its holder, child still alive",
        ];
        alone_in_a_process(dirfd, &checks, || {
            // Claimed, then forked: the wrong order. The stand-in checker keeps that descriptor.
            let claimed = open_and_claim(&path).ok_or(0_usize)?;
            let inheritor = stand_in_checker(claimed);
            close_fd(claimed);
            let inherited = claim_in_a_child(dirfd, "ordering.guard");
            end_child(inheritor);
            check(inherited == Some(Claim::HeldByAnother), 1)?;

            // Forked, then claimed: the order `run` uses. The child carries no copy of it.
            let survivor = stand_in_checker(-1);
            let claimed = open_and_claim(&path);
            if let Some(claimed) = claimed {
                close_fd(claimed);
            }
            let released = claim_in_a_child(dirfd, "ordering.guard");
            end_child(survivor);
            check(claimed.is_some(), 0)?;
            check(released == Some(Claim::Held), 2)
        });
        let _ = std::fs::remove_file(&path);
    }

    /// Opens one guard file and claims it, answering the raw descriptor holding the claim.
    ///
    /// By path rather than through `claim_in`, because what this stands in for is a *checker*
    /// inheriting a descriptor — the claim's route into the file is not what the test is about.
    /// Answers `None` rather than panicking, since it runs inside a scenario's own process.
    fn open_and_claim(path: &std::path::Path) -> Option<i32> {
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
            .ok()?;
        let fd = std::os::fd::IntoRawFd::into_raw_fd(file);
        // SAFETY: the descriptor is open and owned here until `close_fd`.
        if unsafe { super::flock(fd, super::LOCK_EX | super::LOCK_NB) } == 0 {
            Some(fd)
        } else {
            close_fd(fd);
            None
        }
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
        exit_code(child).map(|code| {
            if code == 1 {
                Claim::HeldByAnother
            } else {
                Claim::Held
            }
        })
    }

    /// Reaps one child and answers the code it exited with, or `None` if it did not exit.
    fn exit_code(child: i32) -> Option<i32> {
        let mut status = 0;
        // SAFETY: `status` is a live int for the duration of the call.
        if unsafe { waitpid(child, &mut status, 0) } < 0 {
            return None;
        }
        let exited = (status & 0x7f) == 0;
        exited.then_some((status >> 8) & 0xff)
    }
}
