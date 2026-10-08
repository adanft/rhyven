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
    use std::ffi::{c_long, c_uint, c_ulong};
    use std::os::fd::{AsRawFd, RawFd};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::time::{Duration, Instant};

    /// How long a scenario's process may run before it is presumed stuck, then killed and reaped.
    ///
    /// A scenario forks a few children and finishes in milliseconds. What can take longer is a
    /// process that inherited, at the fork, a lock some other thread of the harness was holding:
    /// it would wait on it for ever, and without a bound so would this whole test binary.
    const SCENARIO_DEADLINE: Duration = Duration::from_secs(20);
    /// How often the harness looks again whether a scenario's process has ended.
    const SCENARIO_POLL: Duration = Duration::from_millis(5);
    /// The exit code of a scenario that reported a check this test does not list.
    const UNLISTED: i32 = 254;
    /// The exit code of a scenario that panicked rather than reported.
    const PANICKED: i32 = 255;

    /// Runs `scenario` in a forked process of its own, and panics naming the check it reports did
    /// not hold, or saying that it panicked or never finished.
    ///
    /// Every claim these tests hold is held in there, never in the harness. A descriptor belongs
    /// to the process rather than to the thread that opened it, and the harness runs every other
    /// test of this binary on threads beside this one — several of which fork children that
    /// pause, wait on a pipe, or have not reached `exec` yet. Each such fork copies every
    /// descriptor open at that instant, a claim's included, and the child goes on holding that
    /// claim after the test that made it let go: a release that read as `HeldByAnother`, about
    /// one full run in ten. Serializing this module's own tests could not reach the forks other
    /// modules make. A process forked from here has one thread, so nothing forks it behind the
    /// scenario's back, and it closes every descriptor above standard error but `keep` on the way
    /// in, so it holds nothing another test is waiting to see closed.
    ///
    /// The scenario answers which of `checks` failed, by the very string it lists, so the order
    /// of `checks` only decides the exit code that carries it. It reports rather than asserts,
    /// and a panic is caught at the scenario's edge and turned into an exit code of its own,
    /// because one left to unwind would run on into the frames of the harness this process is a
    /// copy of — which could end the process as if the test had passed.
    fn alone_in_a_process(
        keep: RawFd,
        checks: &[&'static str],
        scenario: impl FnOnce() -> Result<(), &'static str>,
    ) {
        alone_in_a_process_until(keep, checks, SCENARIO_DEADLINE, scenario);
    }

    /// `alone_in_a_process` with the deadline handed in, so a test can prove the deadline holds.
    fn alone_in_a_process_until(
        keep: RawFd,
        checks: &[&'static str],
        deadline: Duration,
        scenario: impl FnOnce() -> Result<(), &'static str>,
    ) {
        // Codes 1 to 253 name a check; the two above them name what is not a check.
        assert!(checks.len() < 254, "a scenario lists at most 253 checks");
        let scenario = AssertUnwindSafe(scenario);
        // SAFETY: the child calls only `close_range`, `getrlimit` and `close` before the scenario,
        // and leaves through `_exit` whatever the scenario does, so no destructor of the harness
        // runs in it and nothing unwinds into the harness's frames. It is a copy of a
        // multi-threaded process with only this thread in it, so a lock another thread held at
        // the fork stays held in it for good. glibc's allocator is reset for the child across
        // `fork`, and the scenarios touch no other process-wide lock on their ordinary path —
        // but a panic does: the default hook takes the hook lock and the standard error lock, and
        // the scenarios' own `std::fs` calls are not audited against every lock std keeps. A
        // child stuck on one of those is what `deadline` is for: it is killed, reaped and reported
        // rather than left to hang the binary.
        let child = unsafe { fork() };
        assert!(child >= 0, "the scenario's process forks");
        if child == 0 {
            close_all_but(keep);
            let code = match catch_unwind(scenario) {
                Ok(Ok(())) => 0,
                Ok(Err(failed)) => checks
                    .iter()
                    .position(|check| *check == failed)
                    .and_then(|index| i32::try_from(index + 1).ok())
                    .unwrap_or(UNLISTED),
                Err(_) => PANICKED,
            };
            // SAFETY: the child ends here, whatever the scenario did, without returning.
            unsafe { _exit(code) };
        }
        match ending(child, Instant::now() + deadline) {
            Ending::Exited(0) => {}
            Ending::Exited(PANICKED) => panic!("the scenario panicked"),
            Ending::Exited(UNLISTED) => panic!("the scenario failed a check it does not list"),
            Ending::Exited(code) => match usize::try_from(code - 1)
                .ok()
                .and_then(|index| checks.get(index))
            {
                Some(check) => panic!("expected {check}"),
                None => panic!("the scenario exited with {code}"),
            },
            Ending::Abnormal => panic!("the scenario's process did not exit normally"),
            Ending::Stuck => panic!("the scenario's process was still running after {deadline:?}"),
        }
    }

    /// How a scenario's process ended.
    #[derive(Debug, PartialEq, Eq)]
    enum Ending {
        /// It called `_exit` with this code.
        Exited(i32),
        /// It was ended by a signal, or could not be waited on.
        Abnormal,
        /// It was still running at the deadline, and has been killed and reaped.
        Stuck,
    }

    /// Reaps `child`, killing it first if it is still running at `deadline`.
    fn ending(child: i32, deadline: Instant) -> Ending {
        loop {
            let mut status = 0;
            // SAFETY: `child` is a pid this process forked and has not yet reaped, and `status`
            // is a live int for the duration of the call.
            let waited = unsafe { waitpid(child, &mut status, WNOHANG) };
            if waited == child {
                return exited(status).map_or(Ending::Abnormal, Ending::Exited);
            }
            if waited < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Ending::Abnormal;
            }
            if Instant::now() >= deadline {
                // Its stand-in checkers die with it: each asked for SIGKILL when its parent ends.
                end_child(child);
                return Ending::Stuck;
            }
            std::thread::sleep(SCENARIO_POLL);
        }
    }

    /// Closes every descriptor above standard error except `keep`; `-1` keeps none.
    ///
    /// `close_range(2)` closes them all where the kernel has it, Linux 5.9 and later. Before
    /// that, each descriptor below the soft `RLIMIT_NOFILE` is closed by hand: no descriptor can
    /// be opened at or above that limit, so only one opened before the limit was lowered could
    /// survive, and nothing in this binary lowers it. Both paths are raw system calls, safe in a
    /// child forked from a multi-threaded process.
    fn close_all_but(keep: RawFd) {
        const FIRST: c_uint = 3;
        let ranges = match c_uint::try_from(keep) {
            Ok(keep) if keep >= FIRST => [(FIRST, keep - 1), (keep + 1, c_uint::MAX)],
            _ => [(FIRST, c_uint::MAX), (1, 0)],
        };
        for (first, last) in ranges {
            if first <= last {
                close_between(first, last);
            }
        }
    }

    /// Closes every descriptor from `first` to `last`, both included.
    fn close_between(first: c_uint, last: c_uint) {
        const NO_FLAGS: c_uint = 0;
        // SAFETY: close_range takes two descriptor bounds and a flag word, here no flags; it
        // only closes descriptors, and one that is not open is skipped.
        if unsafe { syscall(SYS_CLOSE_RANGE, first, last, NO_FLAGS) } == 0 {
            return;
        }
        let mut limit = Rlimit { soft: 0, hard: 0 };
        // SAFETY: `limit` is a live `struct rlimit` for the duration of the call.
        if unsafe { getrlimit(RLIMIT_NOFILE, &mut limit) } != 0 {
            limit.soft = 1024;
        }
        let end = c_uint::try_from(limit.soft).unwrap_or(c_uint::MAX);
        for fd in first..end.min(last.saturating_add(1)) {
            if let Ok(fd) = i32::try_from(fd) {
                // SAFETY: closing a descriptor that may not exist answers EBADF and is safe.
                unsafe { close(fd) };
            }
        }
    }

    /// One expectation inside a scenario: `Err(failed)` when it does not hold.
    fn check(holds: bool, failed: &'static str) -> Result<(), &'static str> {
        if holds { Ok(()) } else { Err(failed) }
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
        const HELD: &str = "the first claim to be held";
        const STOOD_DOWN: &str = "a second process to be told to stand down";
        const RELEASED: &str = "the claim to be released with its holder";
        let directory = scratch_dir();
        let dirfd = directory.as_raw_fd();
        let _ = std::fs::remove_file(scratch("first.guard"));

        alone_in_a_process(dirfd, &[HELD, STOOD_DOWN, RELEASED], || {
            let (claim, guard) = claim_in(dirfd, "first.guard");
            check(claim == Claim::Held && guard.is_some(), HELD)?;
            // A second claim from a forked child is what a second `rhyven lock` really is, and
            // the fork is what makes the answer meaningful: flock is held per open file
            // description, so a second open inside this same process would be granted its own
            // and prove nothing.
            check(
                claim_in_a_child(dirfd, "first.guard") == Some(Claim::HeldByAnother),
                STOOD_DOWN,
            )?;
            drop(guard);
            // Released with the holder, so the session can be locked again afterwards.
            check(
                claim_in_a_child(dirfd, "first.guard") == Some(Claim::Held),
                RELEASED,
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
        const CLAIMED_BEFORE: &str =
            "the scratch guard file to be opened and claimed before a fork";
        const INHERITED: &str = "a child forked after the claim to hold it after its parent let go";
        const CLAIMED_AFTER: &str = "the scratch guard file to be opened and claimed after a fork";
        const RELEASED: &str =
            "a claim taken after the fork to be released with its holder, child still alive";
        let directory = scratch_dir();
        let dirfd = directory.as_raw_fd();
        let path = scratch("ordering.guard");
        let _ = std::fs::remove_file(&path);

        let checks = [CLAIMED_BEFORE, INHERITED, CLAIMED_AFTER, RELEASED];
        alone_in_a_process(dirfd, &checks, || {
            // Claimed, then forked: the wrong order. The stand-in checker keeps that descriptor.
            let claimed = open_and_claim(&path).ok_or(CLAIMED_BEFORE)?;
            let inheritor = stand_in_checker(claimed);
            close_fd(claimed);
            let inherited = claim_in_a_child(dirfd, "ordering.guard");
            end_child(inheritor);
            check(inherited == Some(Claim::HeldByAnother), INHERITED)?;

            // Forked, then claimed: the order `run` uses. The child carries no copy of it.
            let survivor = stand_in_checker(-1);
            let claimed = open_and_claim(&path);
            if let Some(claimed) = claimed {
                close_fd(claimed);
            }
            let released = claim_in_a_child(dirfd, "ordering.guard");
            end_child(survivor);
            check(claimed.is_some(), CLAIMED_AFTER)?;
            check(released == Some(Claim::Held), RELEASED)
        });
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    #[should_panic(expected = "expected the second check")]
    fn a_failed_check_is_named_by_its_own_message_rather_than_its_place() {
        const FIRST: &str = "the first check";
        const SECOND: &str = "the second check";
        alone_in_a_process(-1, &[FIRST, SECOND], || {
            check(true, FIRST)?;
            check(false, SECOND)
        });
    }

    #[test]
    #[should_panic(expected = "the scenario panicked")]
    fn a_scenario_that_panics_fails_the_test_rather_than_passing_it() {
        // `resume_unwind` rather than `panic!`: it unwinds without running the panic hook, whose
        // locks a forked copy can inherit held (see `alone_in_a_process_until`). What is under
        // test is where the unwinding ends, not the hook.
        alone_in_a_process(-1, &[], || {
            std::panic::resume_unwind(Box::new("a scenario's own assertion"))
        });
    }

    #[test]
    #[should_panic(expected = "still running after")]
    fn a_scenario_that_never_finishes_is_killed_and_reported() {
        alone_in_a_process_until(-1, &[], Duration::from_millis(50), || {
            // SAFETY: the process sleeps until the deadline kills it.
            unsafe { pause() };
            Ok(())
        });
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
    /// It asks to be killed when the scenario's process ends, so a scenario that panicked or ran
    /// past its deadline before `end_child` leaves no sleeper behind.
    fn stand_in_checker(keep: i32) -> i32 {
        // SAFETY: getpid takes no arguments and answers this process's own pid.
        let parent = unsafe { getpid() };
        // SAFETY: the scenario's process this runs in has one thread. The child only makes raw
        // system calls and leaves through `_exit`, running no destructor.
        let child = unsafe { fork() };
        if child == 0 {
            close_all_but(keep);
            // SAFETY: prctl takes the option and the signal to receive when the parent ends;
            // getppid then catches a parent that ended before the request was in place.
            unsafe {
                prctl(PR_SET_PDEATHSIG, SIGKILL);
                if getppid() == parent {
                    pause();
                }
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
    const WNOHANG: i32 = 1;
    const PR_SET_PDEATHSIG: i32 = 1;
    const RLIMIT_NOFILE: i32 = 7;
    /// `close_range(2)`'s number, the same on every architecture since the tables were unified.
    const SYS_CLOSE_RANGE: c_long = 436;

    /// `struct rlimit`: two `rlim_t`, which is `unsigned long` on Linux.
    #[repr(C)]
    struct Rlimit {
        soft: c_ulong,
        hard: c_ulong,
    }

    unsafe extern "C" {
        fn fork() -> i32;
        fn _exit(status: i32) -> !;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        fn kill(pid: i32, signal: i32) -> i32;
        fn pause() -> i32;
        fn close(fd: i32) -> i32;
        fn getpid() -> i32;
        fn getppid() -> i32;
        fn prctl(option: i32, argument: i32) -> i32;
        fn getrlimit(resource: i32, limit: *mut Rlimit) -> i32;
        fn syscall(number: c_long, ...) -> c_long;
    }

    /// Runs one claim in a forked child and reports what it saw, or `None` if the fork failed.
    fn claim_in_a_child(dirfd: i32, name: &str) -> Option<Claim> {
        // SAFETY: the scenario's process this runs in has one thread. The child only claims a
        // file and exits through `_exit`, running no destructor.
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
        exited(status)
    }

    /// The code in a `waitpid` status, or `None` when a signal ended the process.
    fn exited(status: i32) -> Option<i32> {
        ((status & 0x7f) == 0).then_some((status >> 8) & 0xff)
    }
}
