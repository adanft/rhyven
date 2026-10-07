//! Linux timerfd and poll adapters for the single-threaded application loop.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::Duration;

use super::descriptor::{CLOEXEC, NONBLOCK};

/// `CLOCK_MONOTONIC`: time since boot, not counting what the machine spent suspended.
///
/// The right clock for anything measuring how long a person has been doing something. A key held
/// down while the lid closes has not been held down all night.
const CLOCK_MONOTONIC: i32 = 1;
/// `CLOCK_BOOTTIME`: the same count, plus the time spent suspended.
///
/// The right clock for a deadline that belongs to the wall rather than to the machine. A timer
/// armed for the turn of the minute and then suspended for seven hours is due the instant the
/// machine comes back, and only this clock knows that.
const CLOCK_BOOTTIME: i32 = 7;
pub const POLLIN: i16 = 0x0001;
pub const POLLOUT: i16 = 0x0004;
pub const POLLERR: i16 = 0x0008;
pub const POLLHUP: i16 = 0x0010;
pub const POLLNVAL: i16 = 0x0020;

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[repr(C)]
struct Itimerspec {
    it_interval: Timespec,
    it_value: Timespec,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PollFd {
    pub fd: RawFd,
    pub events: i16,
    pub revents: i16,
}

#[link(name = "c")]
unsafe extern "C" {
    fn clock_gettime(clockid: i32, time: *mut Timespec) -> i32;
    fn timerfd_create(clockid: i32, flags: i32) -> i32;
    fn timerfd_settime(
        fd: i32,
        flags: i32,
        new_value: *const Itimerspec,
        old_value: *mut Itimerspec,
    ) -> i32;
    fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
    pub fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
}

/// Monotonic elapsed time including suspend, independent of wall-clock adjustments and logind.
pub(crate) fn boot_elapsed() -> Option<Duration> {
    let mut time = MaybeUninit::<Timespec>::uninit();
    // SAFETY: time is writable storage for the clock's timespec; read only on success.
    if unsafe { clock_gettime(CLOCK_BOOTTIME, time.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: clock_gettime initialized the entire timespec on success.
    let time = unsafe { time.assume_init() };
    let seconds = u64::try_from(time.tv_sec).ok()?;
    let nanos = u32::try_from(time.tv_nsec)
        .ok()
        .filter(|&n| n < 1_000_000_000)?;
    Some(Duration::new(seconds, nanos))
}

/// A one-shot wakeup source. The caller owns the scheduling policy.
pub struct TimerFd {
    fd: OwnedFd,
}

impl TimerFd {
    /// A timer that stops while the machine is suspended, which is what most waiting wants.
    pub fn new() -> Result<Self, String> {
        Self::on(CLOCK_MONOTONIC)
    }

    /// A timer that keeps counting while the machine is suspended.
    ///
    /// For a deadline set against the wall rather than against this process's own idea of
    /// elapsed time: armed for the turn of the minute and then suspended past it, this one is
    /// already due when the machine comes back, where [`Self::new`] would still be waiting out
    /// the interval it never got to spend.
    pub fn across_suspend() -> Result<Self, String> {
        Self::on(CLOCK_BOOTTIME)
    }

    fn on(clock: i32) -> Result<Self, String> {
        // SAFETY: timerfd_create has no pointer arguments and returns an owned descriptor.
        let fd = unsafe { timerfd_create(clock, CLOEXEC | NONBLOCK) };
        if fd < 0 {
            return Err(format!(
                "unable to create timerfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: A non-negative descriptor returned by timerfd_create is newly owned here.
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
        })
    }

    pub fn arm_after(&self, duration: Duration) -> Result<(), String> {
        let seconds = i64::try_from(duration.as_secs())
            .map_err(|_| "timer deadline exceeds Linux timespec range")?;
        let nanoseconds = i64::from(duration.subsec_nanos());
        let value = Timespec {
            tv_sec: seconds,
            tv_nsec: nanoseconds,
        };
        let spec = Itimerspec {
            it_interval: Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: value,
        };
        // SAFETY: `spec` is initialized and valid for the duration of this call.
        if unsafe { timerfd_settime(self.fd.as_raw_fd(), 0, &spec, std::ptr::null_mut()) } < 0 {
            return Err(format!(
                "unable to arm timerfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    pub fn disarm(&self) -> Result<(), String> {
        let spec = Itimerspec {
            it_interval: Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
        };
        // SAFETY: `spec` is initialized and a zero value disarms a timerfd.
        if unsafe { timerfd_settime(self.fd.as_raw_fd(), 0, &spec, std::ptr::null_mut()) } < 0 {
            return Err(format!(
                "unable to disarm timerfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    pub fn consume(&self) -> Result<u64, String> {
        let mut expirations = MaybeUninit::<u64>::uninit();
        // SAFETY: `expirations` has exactly the required eight writable bytes.
        let result = unsafe {
            read(
                self.fd.as_raw_fd(),
                expirations.as_mut_ptr().cast(),
                std::mem::size_of::<u64>(),
            )
        };
        if result != std::mem::size_of::<u64>() as isize {
            return Err(format!(
                "unable to read timerfd expiration: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: A successful full read initialized the u64 value.
        Ok(unsafe { expirations.assume_init() })
    }

    pub fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn boot_clock_is_available_and_nondecreasing() {
        let first = super::boot_elapsed().expect("Linux CLOCK_BOOTTIME");
        let second = super::boot_elapsed().expect("Linux CLOCK_BOOTTIME");
        assert!(second >= first);
    }
}
