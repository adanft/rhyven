//! The one byte that says the screen is actually covered.
//!
//! A lock started because the machine is about to sleep has somebody waiting on it: the resident
//! service is holding a delay inhibitor, and the machine sleeps the moment it lets go. Letting go
//! when the child was *spawned* would be letting go before anything was drawn — the desktop would
//! be the last thing on screen as the display went down, and the first thing on it coming back.
//!
//! So the waiter is told, rather than assumed. The descriptor is a pipe the resident opened and
//! placed in this process; one newline on it means the compositor has confirmed the session is
//! locked, which under `ext-session-lock-v1` is a promise that a locked frame has been presented
//! on every output. Closing it says the same thing in the failure direction: a lock that died
//! before it could speak still ends the wait, because the read end sees end-of-file.

use std::io::Write;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

/// The far end of somebody's wait.
pub(super) struct Ready {
    /// Taken once. After the newline the descriptor is closed, both because there is nothing more
    /// to say and because the reader's end-of-file is the second half of the signal.
    pipe: Option<OwnedFd>,
}

impl Ready {
    /// Adopts a descriptor handed in on the command line.
    ///
    /// # Safety
    ///
    /// `fd` must be an open descriptor this process owns and nothing else in it will close. It
    /// comes from `--ready-fd`, which is internal: the service that opens the pipe is the same
    /// one that spells the flag, and no person composes it.
    pub(super) unsafe fn adopt(fd: RawFd) -> Self {
        // SAFETY: the caller guarantees the descriptor is open and unowned elsewhere.
        Self {
            pipe: Some(unsafe { OwnedFd::from_raw_fd(fd) }),
        }
    }

    /// Says the screen is covered, once. Later calls do nothing, which is what makes it safe to
    /// call from a lifecycle event that could in principle arrive twice.
    pub(super) fn announce(&mut self) {
        let Some(pipe) = self.pipe.take() else {
            return;
        };
        let mut pipe = std::fs::File::from(pipe);
        // A failure is not worth reporting and not worth retrying. The reader is waiting on a
        // deadline as well as on this pipe, so the worst a lost byte costs is that the machine
        // waits out the rest of that deadline before sleeping — and a lock screen must not spend
        // its startup on the errors of whoever asked for it.
        let _ = pipe.write_all(b"\n");
        // Dropped here rather than at the end of the lock: the reader's end-of-file is what tells
        // it nothing more is coming, and holding the descriptor for the life of the lock would
        // withhold that from a lock that failed after this point.
    }
}
