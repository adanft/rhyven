//! The wake channel a worker thread uses to interrupt the loop that polls it.
//!
//! Every background worker in this shell needs the same three things: a descriptor the event loop
//! can poll, a way for a thread on the other side to make it readable, and a way for the loop to
//! clear it without ever blocking. Each worker had been spelling that out for itself — the two
//! eventfd flags written in four different notations across eleven files, the eight-byte write,
//! and the drain, which four files did with `while read == 8`, two with a `loop`/`break`, two with
//! a `loop`/`return`, and one with a single read.
//!
//! All nine were correct and no two were identical, which is the shape a decision takes just
//! before it drifts: nothing there would have noticed a twelfth copy getting a flag wrong.
//!
//! What a consumer needs to know now is that a wake can be signalled, drained, and polled. That it
//! is an eventfd, that its counter is eight bytes wide, and that one read empties it however many
//! signals went in are facts that stop at this module.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// `EFD_CLOEXEC`. The descriptor does not survive an `exec`, so a process this shell spawns cannot
/// inherit a wake it has no business holding.
const EFD_CLOEXEC: i32 = 0o2000000;
/// `EFD_NONBLOCK`. Draining an empty channel returns rather than parking the loop on a read that
/// nothing is going to answer.
const EFD_NONBLOCK: i32 = 0o4000;
/// The width of an eventfd counter. Not a choice: the kernel refuses a read or write of any other
/// size, which is why every failure below can be treated as "nothing was pending".
const COUNTER_BYTES: usize = 8;

unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}

/// A counter a worker raises and the loop polling it clears.
///
/// Owning the descriptor is what makes the unsafe blocks here provable rather than merely
/// asserted. Each one is handed a descriptor this type created with the flags above and closes on
/// drop, so no caller can present one that blocks, that is already closed, or that was never an
/// eventfd at all. That argument had to be made nine times before, against nine descriptors this
/// module could not see; three of those nine did not write it down.
///
/// Shared by `Arc` between the loop and its worker: signalling takes `&self` because raising the
/// counter is atomic in the kernel, so neither side needs a lock to reach it.
#[derive(Debug)]
pub(crate) struct WakeChannel {
    fd: OwnedFd,
}

impl WakeChannel {
    /// Opens a channel with nothing pending on it.
    ///
    /// The failure carries the kernel's own reason, because the two that reach here — the process
    /// or the machine at its descriptor ceiling — are the ones an operator can act on, and a
    /// worker that reports only that it did not start says nothing about which.
    pub(crate) fn new() -> Result<Self, String> {
        // SAFETY: eventfd takes no pointers and returns either a newly owned descriptor or -1.
        let raw = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if raw < 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("wake channel unavailable: {error}"));
        }
        // SAFETY: raw is a fresh descriptor the call above transferred to this process, and it is
        // handed to OwnedFd exactly once, which is what makes this the only owner that closes it.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(Self { fd })
    }

    /// The descriptor to poll. Readable exactly while a signal is outstanding.
    ///
    /// Borrowed rather than owned: a caller may poll it but must not close it, and the borrow is
    /// what keeps this channel alive for as long as the answer is worth anything.
    pub(crate) fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Makes the channel readable, waking whatever is polling it.
    ///
    /// Callable from any thread and from a signal-safe context, and never blocks. Signals
    /// accumulate rather than queue: two before a single drain wake the loop once, which is what
    /// the callers want, since a loop turn already reads whatever the latest state is.
    ///
    /// A failed write means the counter is saturated at `u64::MAX - 1`, which needs 2^64 signals
    /// with no drain in between. The loop would have to be gone for that, and a wake for a loop
    /// that is gone is not worth reporting.
    pub(crate) fn signal(&self) {
        let counter = 1u64;
        // SAFETY: `counter` is eight initialized bytes, and the descriptor is this channel's own
        // nonblocking eventfd, which is open for as long as `&self` is.
        let _ = unsafe {
            write(
                self.fd.as_raw_fd(),
                (&raw const counter).cast(),
                COUNTER_BYTES,
            )
        };
    }

    /// Clears every outstanding signal, leaving the channel unreadable until the next one.
    ///
    /// One read, not a loop. Without `EFD_SEMAPHORE` the kernel returns the accumulated count and
    /// zeroes it in that single read, so a second one can only ever report the empty channel the
    /// first one left behind. Eight of the nine implementations this replaced looped anyway; they
    /// were paying for a read that had nothing left to find.
    pub(crate) fn drain(&self) {
        let mut counter = 0u64;
        // SAFETY: `counter` is eight writable bytes, and the descriptor is this channel's own
        // nonblocking eventfd, so an empty channel returns an error rather than parking here.
        let _ = unsafe {
            read(
                self.fd.as_raw_fd(),
                (&raw mut counter).cast(),
                COUNTER_BYTES,
            )
        };
    }
}

/// Asking, from a test, the one question a worker's wake exists to answer.
///
/// A worker's own result is not that answer. Every `drain` here clears the wake and takes the
/// result in one call, so a test that checks only the result passes just as well when the wake is
/// never cleared — which is how eleven workers came to share a wake nothing proved. Reading the
/// descriptor the way the loop reads it is what makes the other half observable.
#[cfg(test)]
pub(crate) mod probe {
    use crate::platform::timer::{POLLIN, PollFd, poll};
    use std::os::fd::RawFd;
    use std::time::{Duration, Instant};

    /// Whether the loop would be woken by this descriptor right now.
    pub(crate) fn is_woken(fd: RawFd) -> bool {
        let mut poll_fd = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: one live PollFd and a zero timeout, so this reports the state as it stands and
        // returns rather than waiting for one to arrive.
        let ready = unsafe { poll(&mut poll_fd, 1, 0) };
        ready > 0 && poll_fd.revents & POLLIN != 0
    }

    /// The same question, allowing `within` for a worker thread to get around to answering it.
    ///
    /// For the signal half, where the wake is raised by another thread and asking too early would
    /// report a race rather than a defect.
    pub(crate) fn woken_within(fd: RawFd, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if is_woken(fd) {
                return true;
            }
            std::thread::yield_now();
        }
        is_woken(fd)
    }
}

#[cfg(test)]
mod tests {
    use super::probe::is_woken;
    use super::*;
    use std::time::Duration;

    fn readable(channel: &WakeChannel) -> bool {
        is_woken(channel.as_raw_fd())
    }

    #[test]
    fn a_fresh_channel_has_nothing_pending() {
        let channel = WakeChannel::new().expect("wake channel");
        assert!(!readable(&channel));
    }

    /// The waiting form must not invent a wake that never came, or every test built on it would
    /// pass against a worker that signals nothing.
    #[test]
    fn waiting_for_a_wake_that_never_comes_reports_it_did_not() {
        let channel = WakeChannel::new().expect("wake channel");
        assert!(!probe::woken_within(
            channel.as_raw_fd(),
            Duration::from_millis(20)
        ));
        channel.signal();
        assert!(probe::woken_within(
            channel.as_raw_fd(),
            Duration::from_millis(20)
        ));
    }

    #[test]
    fn a_signal_wakes_the_loop_and_a_drain_puts_it_back_to_sleep() {
        let channel = WakeChannel::new().expect("wake channel");
        channel.signal();
        assert!(readable(&channel), "a signalled channel must wake the poll");
        channel.drain();
        assert!(!readable(&channel), "a drained channel must stop waking it");
    }

    /// The reason `drain` is one read rather than the loop eight of its predecessors used.
    #[test]
    fn one_drain_clears_however_many_signals_accumulated() {
        let channel = WakeChannel::new().expect("wake channel");
        for _ in 0..5 {
            channel.signal();
        }
        channel.drain();
        assert!(
            !readable(&channel),
            "five signals must not survive a single drain"
        );
    }

    /// Draining a channel nothing has signalled must return, not park the caller. A blocking
    /// descriptor would hang the event loop here rather than fail a test, so the assertion that
    /// matters is that this test terminates at all.
    #[test]
    fn draining_an_empty_channel_returns_instead_of_blocking() {
        let channel = WakeChannel::new().expect("wake channel");
        channel.drain();
        channel.drain();
        assert!(!readable(&channel));
    }

    /// Both halves are shared by `Arc`, so the type has to be usable from the thread that signals
    /// as well as the loop that drains.
    #[test]
    fn a_worker_thread_can_wake_the_loop_holding_the_other_end() {
        let channel = std::sync::Arc::new(WakeChannel::new().expect("wake channel"));
        let worker = std::sync::Arc::clone(&channel);
        std::thread::spawn(move || worker.signal())
            .join()
            .expect("worker thread");
        assert!(readable(&channel), "a signal from another thread must land");
    }
}
