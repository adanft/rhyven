//! Bounded Wayland and timerfd pumping for overlay sessions.

use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, PollFd, TimerFd, poll};
use crate::platform::wayland::{
    wl_display, wl_display_cancel_read, wl_display_dispatch_pending, wl_display_flush,
    wl_display_get_fd, wl_display_prepare_read, wl_display_read_events,
};
use std::time::Duration;

pub(crate) const MAX_EXTRA_SOURCES: usize = 11;

#[derive(Debug, Clone, Copy)]
pub(crate) struct PumpSource {
    pub(crate) fd: i32,
    pub(crate) events: i16,
}

#[derive(Debug)]
pub(crate) struct PumpReady {
    pub(crate) timer: bool,
    pub(crate) sources: Vec<i16>,
}

/// Owns the session timer and the Wayland prepare-read/poll/read transaction.
pub(crate) struct SessionPump {
    timer: TimerFd,
}

impl SessionPump {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            timer: TimerFd::new()?,
        })
    }

    /// A pump whose timer counts the time the machine spends suspended.
    ///
    /// For a session that outlives a suspend and has a deadline belonging to the wall — the lock
    /// screen's clock. An overlay is dismissed long before anybody closes a lid, so it keeps the
    /// plain one.
    pub(crate) fn across_suspend() -> Result<Self, String> {
        Ok(Self {
            timer: TimerFd::across_suspend()?,
        })
    }

    pub(crate) fn arm_after(&self, delay: Duration) -> Result<(), String> {
        self.timer.arm_after(delay.max(Duration::from_nanos(1)))
    }

    pub(crate) fn disarm(&self) {
        let _ = self.timer.disarm();
    }

    /// Dispatches pending events, prepares a read, flushes, then blocks on Wayland, timer, and bounded extras.
    pub(crate) unsafe fn wait(
        &self,
        display: *mut wl_display,
        sources: &[PumpSource],
    ) -> Result<PumpReady, String> {
        if sources.len() > MAX_EXTRA_SOURCES {
            return Err("too many session poll sources".into());
        }
        loop {
            // SAFETY: `display` is the live display owned by the caller for this session.
            if unsafe { wl_display_dispatch_pending(display) } < 0 {
                return Err(
                    "lost the connection to the Wayland compositor while dispatching events".into(),
                );
            }
            // SAFETY: dispatch_pending drained all queued events before preparing this read.
            if unsafe { wl_display_prepare_read(display) } == 0 {
                break;
            }
        }
        // SAFETY: prepare_read succeeded above and must be cancelled on every path that skips read_events.
        let blocked = unsafe { wl_display_flush(display) } < 0;
        if blocked && std::io::Error::last_os_error().raw_os_error() != Some(11) {
            // SAFETY: prepare_read succeeded above.
            unsafe { wl_display_cancel_read(display) };
            return Err(
                "lost the connection to the Wayland compositor while flushing requests".into(),
            );
        }
        let mut fds = Vec::with_capacity(sources.len() + 2);
        // SAFETY: the display remains live for the poll transaction.
        fds.push(PollFd {
            fd: unsafe { wl_display_get_fd(display) },
            events: POLLIN | if blocked { POLLOUT } else { 0 },
            revents: 0,
        });
        fds.push(PollFd {
            fd: self.timer.fd(),
            events: POLLIN,
            revents: 0,
        });
        fds.extend(sources.iter().map(|source| PollFd {
            fd: source.fd,
            events: source.events,
            revents: 0,
        }));
        // SAFETY: fds is a valid mutable pollfd array for this blocking call.
        let result = unsafe { poll(fds.as_mut_ptr(), fds.len(), -1) };
        if result < 0 {
            return poll_failed(std::io::Error::last_os_error(), sources.len(), || {
                // SAFETY: prepare_read succeeded above; this path never reads events.
                unsafe { wl_display_cancel_read(display) };
            });
        }
        if fds[0].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
            // SAFETY: prepare_read succeeded above.
            unsafe { wl_display_cancel_read(display) };
            return Err("lost the connection to the Wayland compositor".into());
        }
        if fds[0].revents & POLLIN != 0 {
            // SAFETY: poll reported readable Wayland data for the prepared display.
            if unsafe { wl_display_read_events(display) } < 0
                // SAFETY: read_events completed and pending events may now be dispatched.
                || unsafe { wl_display_dispatch_pending(display) } < 0
            {
                return Err(
                    "lost the connection to the Wayland compositor while reading events".into(),
                );
            }
        } else {
            // SAFETY: no Wayland data was read after prepare_read.
            unsafe { wl_display_cancel_read(display) };
        }
        if fds[1].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
            return Err("session timer became unavailable".into());
        }
        let timer = fds[1].revents & POLLIN != 0;
        if timer {
            self.timer.consume()?;
        }
        Ok(PumpReady {
            timer,
            sources: fds[2..].iter().map(|fd| fd.revents).collect(),
        })
    }
}

/// Capture the poll error before cancellation, which may itself change errno.
fn poll_failed(
    error: std::io::Error,
    source_count: usize,
    cancel_read: impl FnOnce(),
) -> Result<PumpReady, String> {
    cancel_read();
    if error.kind() == std::io::ErrorKind::Interrupted {
        return Ok(PumpReady {
            timer: false,
            // Every successful turn retains the caller's source ordering, even with no readiness.
            sources: vec![0; source_count],
        });
    }
    Err("unable to poll Wayland and session file descriptors".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_poll_cancels_read_and_preserves_booked_sources() {
        for count in [0, 2, MAX_EXTRA_SOURCES] {
            let mut cancellations = 0;
            let ready = poll_failed(
                std::io::Error::from(std::io::ErrorKind::Interrupted),
                count,
                || {
                    cancellations += 1;
                },
            )
            .expect("interruption is an idle turn");
            assert_eq!(cancellations, 1);
            assert!(!ready.timer);
            assert_eq!(ready.sources.len(), count);
            for index in 0..count {
                assert_eq!(ready.sources[index], 0);
            }
        }
    }

    #[test]
    fn failed_poll_cancels_read_before_returning_error() {
        let mut cancellations = 0;
        let result = poll_failed(std::io::Error::from(std::io::ErrorKind::Other), 2, || {
            cancellations += 1;
        });
        assert!(result.is_err());
        assert_eq!(cancellations, 1);
    }

    #[test]
    fn extra_source_budget_includes_runtime_control() {
        assert_eq!(MAX_EXTRA_SOURCES, 11);
    }
}
