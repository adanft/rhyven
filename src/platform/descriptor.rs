//! How a descriptor this shell opens is created, and how one it was handed is made non-blocking.
//!
//! `eventfd`, `timerfd_create`, `inotify_init1` and `socket` each document the two creation flags
//! under their own prefix — `EFD_`, `TFD_`, `IN_`, `SOCK_` — and every module using them had
//! written the octal out again. They are not four facts. Linux defines all four pairs as the same
//! `open(2)` flags, so what the four prefixes name is one kernel behaviour wearing four labels.
//!
//! Written by hand, in octal, in three different Rust integer types, nothing would have caught a
//! digit. Here they are one pair, held by a test against the values the man pages give in decimal
//! — which is the form a typo in the octal cannot survive.
//!
//! A descriptor that arrives from somewhere else cannot be given those flags at birth, so it is
//! read, added to, and written back. Four call sites wrote that dance out: audio's subscription,
//! both ends of the clipboard's transfer, and the pipe to `wl-copy`. Each spelled `F_GETFL`,
//! `F_SETFL` and `O_NONBLOCK` for itself and each argued its own two `SAFETY` comments for the
//! same two calls. What differed between them was only what a failure is called, which is the
//! caller's to say and not this module's.

use std::ffi::c_int;
use std::os::fd::RawFd;

/// `O_CLOEXEC`, spelled `EFD_CLOEXEC`, `TFD_CLOEXEC`, `IN_CLOEXEC` and `SOCK_CLOEXEC` by the four
/// calls that take it.
///
/// The descriptor does not survive an `exec`, so a process this shell spawns cannot inherit one it
/// has no business holding.
pub(super) const CLOEXEC: c_int = 0o2000000;

/// `O_NONBLOCK`, spelled `EFD_NONBLOCK`, `TFD_NONBLOCK`, `IN_NONBLOCK` and `SOCK_NONBLOCK` by the
/// same four.
///
/// Reading an empty descriptor returns rather than parking the loop on an answer that is not
/// coming.
pub(super) const NONBLOCK: c_int = 0o4000;

/// The `open(2)` flags this shell asks for, in the width the call takes.
///
/// `secure_dir` had declared these as `u64` for `openat2`'s `open_how`, `screenshot` as `i32` for
/// plain `open`, and `preferences` had declared two of them a second time rather than importing
/// the ones already there. Three widths and one set of numbers: the width belongs to whichever ABI
/// is being called, and the numbers belong here.
pub(super) const RDONLY: c_int = 0;
pub(super) const WRONLY: c_int = 1;
pub(super) const RDWR: c_int = 2;
pub(super) const CREAT: c_int = 0o100;
pub(super) const EXCL: c_int = 0o200;
pub(super) const APPEND: c_int = 0o2000;
pub(super) const NOFOLLOW: c_int = 0o400000;
pub(super) const DIRECTORY: c_int = 0o200000;

/// `F_GETFL` and `F_SETFL` from `fcntl(2)`: the descriptor's *status* flags, the ones a caller
/// changes about how reads and writes behave.
const GET_FLAGS: c_int = 3;
const SET_FLAGS: c_int = 4;
/// `F_SETFD`, which is a different set: the flags belonging to the descriptor rather than to the
/// open file, of which `FD_CLOEXEC` is the only one there has ever been.
const SET_DESCRIPTOR_FLAGS: c_int = 2;

unsafe extern "C" {
    fn fcntl(fd: RawFd, command: c_int, ...) -> c_int;
}

/// Adds [`NONBLOCK`] to a descriptor's status flags, and says whether it took.
///
/// Added, not assigned. `F_SETFL` ignores the access mode and the creation flags, so what a bare
/// assignment would actually lose is the rest of what it *can* change — `O_APPEND`, `O_ASYNC`,
/// `O_DIRECT`, `O_NOATIME`. None of this shell's four callers sets any of those today, which is
/// exactly why the loss would go unnoticed if one ever did.
///
/// A `false` says only that the kernel refused; each caller already has its own word for what that
/// means to it, which is why nothing is named here.
pub(super) fn set_nonblocking(fd: RawFd) -> bool {
    // SAFETY: `fd` is the caller's and outlives this call. `F_GETFL` takes no third argument and
    // `F_SETFL` takes an int, which is what each is given.
    unsafe {
        let flags = fcntl(fd, GET_FLAGS);
        flags >= 0 && fcntl(fd, SET_FLAGS, flags | NONBLOCK) >= 0
    }
}

/// Clears close-on-exec, so this descriptor is one of the few that survives an `exec`.
///
/// The counterpart to every other flag here, and the only one a child is meant to keep. `dup2`
/// normally does this as a side effect — a duplicate does not inherit the flag — but `dup2` of a
/// descriptor onto its own number is documented to do nothing at all, so the one case where the
/// number is already right is also the one case where the flag would survive and the child would
/// find the descriptor closed.
///
/// Async-signal-safe, which it has to be: its caller runs between a fork and an exec.
pub(super) fn clear_close_on_exec(fd: RawFd) -> bool {
    // SAFETY: `fd` is the caller's and outlives this call. `F_SETFD` takes an int, which is what
    // it is given; zero is the absence of every descriptor flag.
    unsafe { fcntl(fd, SET_DESCRIPTOR_FLAGS, 0) >= 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    /// Held against the decimal the man pages give, because octal is the form a typo survives.
    ///
    /// A wrong digit in `0o2000000` is still a plausible-looking constant and would leave every
    /// descriptor this shell opens inheritable across an exec, or every read blocking the loop —
    /// neither of which fails loudly, and both of which are the kind of thing found much later.
    #[test]
    fn the_flags_are_the_ones_the_kernel_documents() {
        assert_eq!(CLOEXEC, 524_288, "O_CLOEXEC");
        assert_eq!(NONBLOCK, 2_048, "O_NONBLOCK");
        assert_eq!(CREAT, 64, "O_CREAT");
        assert_eq!(EXCL, 128, "O_EXCL");
        assert_eq!(APPEND, 1_024, "O_APPEND");
        assert_eq!(DIRECTORY, 65_536, "O_DIRECTORY");
        assert_eq!(NOFOLLOW, 131_072, "O_NOFOLLOW");
    }

    /// The access modes are the three the kernel numbers, and they are not bits.
    ///
    /// `O_RDONLY` is zero, so `flags & RDONLY` is always false: the access mode is read out of the
    /// low two bits with a mask, never tested with an `and`. Anything that treated it as a bit
    /// would be quietly wrong for every read-only open this shell does.
    #[test]
    fn the_access_modes_are_a_number_and_not_a_bitfield() {
        assert_eq!([RDONLY, WRONLY, RDWR], [0, 1, 2]);
        for flag in [CREAT, EXCL, APPEND, NOFOLLOW, DIRECTORY, CLOEXEC, NONBLOCK] {
            assert_eq!(flag.count_ones(), 1, "{flag} is not a single bit");
            assert_eq!(flag & RDWR, 0, "{flag} overlaps the access mode");
        }
    }

    /// Every flag is its own bit, so combining them loses nothing.
    #[test]
    fn no_two_flags_share_a_bit() {
        let flags = [CREAT, EXCL, APPEND, NOFOLLOW, DIRECTORY, CLOEXEC, NONBLOCK];
        let mut seen = 0;
        for flag in flags {
            assert_eq!(seen & flag, 0, "{flag} repeats a bit already taken");
            seen |= flag;
        }
        assert_eq!(
            seen.count_ones(),
            flags.len() as u32,
            "as many bits as there are flags"
        );
    }

    /// The whole point, stated as the behaviour rather than as the flag: a read that has nothing
    /// to read comes back instead of parking the thread.
    ///
    /// Read on a thread and waited for with a bound, because the failure this guards against is a
    /// read that never returns. Run inline it would wedge the whole suite instead of reporting
    /// anything, and a run that never finishes tells nobody which test was wrong.
    #[test]
    fn a_read_with_nothing_to_read_returns_rather_than_parking() {
        let (mut ours, held_open) = UnixStream::pair().expect("a socket pair");
        ours.set_nonblocking(false).expect("blocking to begin with");

        assert!(set_nonblocking(ours.as_raw_fd()));

        let (finished, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut byte = [0_u8; 1];
            let _ = finished.send(ours.read(&mut byte).map_err(|error| error.kind()));
        });

        let outcome = answer
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the read parked: the descriptor was left blocking");
        drop(held_open);
        assert_eq!(
            outcome,
            Err(ErrorKind::WouldBlock),
            "a read with nothing to read must refuse rather than wait"
        );
    }

    /// The flags already on the descriptor survive.
    ///
    /// It has to be a descriptor with something to lose. A socket pair cannot show this: `F_SETFL`
    /// ignores the access mode, so on one of those a bare assignment reads back identically to an
    /// addition and the test passes either way. A file opened for appending has `O_APPEND`, which
    /// is a flag `F_SETFL` does change and therefore one an assignment does drop.
    #[test]
    fn it_adds_the_flag_rather_than_replacing_what_was_there() {
        let path = std::env::temp_dir().join(format!(
            "wayface-descriptor-{}-{:?}.tmp",
            std::process::id(),
            std::thread::current().id()
        ));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .expect("a file to append to");
        let fd = file.as_raw_fd();

        // SAFETY: `file` owns `fd` for this scope and `F_GETFL` takes no third argument.
        let before = unsafe { fcntl(fd, GET_FLAGS) };
        assert!(before >= 0, "the descriptor is readable");
        assert_ne!(before & APPEND, 0, "opened for appending");
        assert_eq!(before & NONBLOCK, 0, "and blocking");

        assert!(set_nonblocking(fd));

        // SAFETY: as above.
        let after = unsafe { fcntl(fd, GET_FLAGS) };
        drop(file);
        let _ = std::fs::remove_file(&path);

        assert_ne!(
            after & APPEND,
            0,
            "appending survived: an assignment would have dropped it"
        );
        assert_ne!(after & NONBLOCK, 0, "and the flag asked for was added");
    }

    /// Setting it twice is not an error, which is what lets a caller ask without checking first.
    #[test]
    fn asking_twice_is_not_a_failure() {
        let (stream, _held_open) = UnixStream::pair().expect("a socket pair");
        assert!(set_nonblocking(stream.as_raw_fd()));
        assert!(set_nonblocking(stream.as_raw_fd()));
    }

    /// A descriptor the kernel refuses is reported, not assumed.
    ///
    /// None of the four hand-written copies had a test for this branch, and it is the one that
    /// decides whether a caller reports a broken transfer or carries on with a descriptor that
    /// will block its loop.
    ///
    /// It reaches the answer through the second call, not the first: `F_SETFL` refuses a bad
    /// descriptor as surely as `F_GETFL` does. The `flags >= 0` check ahead of it is there so a
    /// refused read is never handed on as an argument, and nothing here can make `F_GETFL` fail on
    /// a descriptor `F_SETFL` would then accept — so that guard is stated and not proved.
    #[test]
    fn a_descriptor_the_kernel_refuses_comes_back_false() {
        assert!(!set_nonblocking(-1), "there is no descriptor -1");
    }
}
