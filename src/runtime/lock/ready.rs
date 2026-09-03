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
use std::os::unix::fs::FileTypeExt;

/// The far end of somebody's wait.
pub(super) struct Ready {
    /// Taken once. After the newline the descriptor is closed, both because there is nothing more
    /// to say and because the reader's end-of-file is the second half of the signal.
    pipe: Option<OwnedFd>,
}

impl Ready {
    /// Adopts the descriptor the resident placed in this process, if that is what is there.
    ///
    /// Two things stand between this and an arbitrary number: the parser accepts only
    /// [`crate::platform::process::READY_FD`], and this refuses anything at that number that is
    /// not a pipe. Neither check alone is enough — the number is right in both the real case and
    /// the mistaken one — but together they mean the descriptor adopted here is the shape the
    /// resident creates and nothing this process opened for itself, none of which are pipes at
    /// this point: the checker's own pipes are made first and land above it, and the display,
    /// the guard and the workers do not exist yet.
    ///
    /// `None` when the number is not a pipe. The lock goes on to cover the screen either way;
    /// what is lost is only the ability to tell a waiting suspend that it did, which the waiter
    /// already handles by way of its own deadline.
    ///
    /// # Safety
    ///
    /// `fd` must not be owned elsewhere in this process. Nothing here can check that, which is
    /// why the call site is the one place that hands over a number.
    pub(super) unsafe fn adopt(fd: RawFd) -> Option<Self> {
        // SAFETY: the caller guarantees the descriptor is unowned elsewhere; from here on it is
        // owned by `pipe`, or dropped with it when the shape is wrong.
        let pipe = unsafe { OwnedFd::from_raw_fd(fd) };
        let file = std::fs::File::from(pipe);
        let is_pipe = file
            .metadata()
            .is_ok_and(|metadata| metadata.file_type().is_fifo());
        is_pipe.then(|| Self {
            pipe: Some(OwnedFd::from(file)),
        })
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

#[cfg(test)]
mod tests {
    use super::Ready;
    use std::os::fd::IntoRawFd;

    #[test]
    fn a_descriptor_that_is_not_a_pipe_is_not_adopted() {
        // The second half of what keeps this from taking a descriptor it was not given. The
        // number can be right for the wrong reason — the parser only knows it is the number the
        // service uses — and everything else this process holds at that point is a file, a
        // socket or a directory rather than a pipe.
        let file = std::fs::File::open("/dev/null").expect("/dev/null opens");
        let fd = file.into_raw_fd();

        // SAFETY: `fd` was just taken out of an owned File and nothing else holds it; `adopt`
        // takes ownership either way, so it is closed once whichever answer comes back.
        let adopted = unsafe { Ready::adopt(fd) };

        assert!(adopted.is_none(), "a character device is not a pipe");
    }

    #[test]
    fn the_pipe_the_service_opens_is_adopted_and_says_its_word_once() {
        let (read, write) = std::io::pipe().expect("a pipe is created");
        let fd = write.into_raw_fd();

        // SAFETY: as above — the write end was just released from its owner.
        let mut ready = unsafe { Ready::adopt(fd) }.expect("a pipe is adopted");
        ready.announce();
        // Twice, because a lifecycle event can in principle arrive twice and the second must
        // cost nothing rather than write into a descriptor already given up.
        ready.announce();

        let mut said = Vec::new();
        // Read to end rather than one byte: it also proves the write end was closed, which is
        // the half of the signal a failed lock relies on.
        let mut reader = read;
        std::io::Read::read_to_end(&mut reader, &mut said)
            .expect("the reader sees the word and then end-of-file");
        assert_eq!(said, b"\n");
        assert!(ready.pipe.is_none());
    }
}
