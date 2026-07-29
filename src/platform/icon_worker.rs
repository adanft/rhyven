//! Bounded background icon lookup and decode work.
//!
//! The worker owns all GTK/GDK, file, librsvg, Cairo, and libpng use. The
//! Wayland event-loop thread owns scene state and GLES uploads. Jobs are capped
//! at 16 and results at 8; a full job queue leaves the glyph fallback in place
//! for a later nonblocking retry, while a full result queue drops the decoded
//! result and likewise leaves it eligible for retry.

use crate::platform::icon::{IconPixels, decode, resolve};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};

const JOB_CAPACITY: usize = 16;
const RESULT_CAPACITY: usize = 8;
const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;

unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}

/// Identifies one scale-specific icon request from a single visible source set.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IconIdentity {
    pub desktop_entry: String,
    pub icon_name: String,
    pub width: u32,
    pub height: u32,
    pub generation: u64,
}

pub struct DecodedIcon {
    pub identity: IconIdentity,
    pub path: Option<std::path::PathBuf>,
    pub pixels: Result<IconPixels, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Accepted,
    Full,
    Closed,
}

pub struct IconWorker {
    jobs: Option<SyncSender<IconIdentity>>,
    results: Receiver<DecodedIcon>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl IconWorker {
    pub fn new() -> Result<Self, String> {
        // SAFETY: eventfd has no pointer arguments and returns a newly owned descriptor.
        let wake = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if wake < 0 {
            return Err(format!(
                "unable to create icon worker eventfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `wake` is a non-negative descriptor newly returned above.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(wake) });
        let cancelled = Arc::new(AtomicBool::new(false));
        let (job_sender, job_receiver) = mpsc::sync_channel(JOB_CAPACITY);
        let (result_sender, result_receiver) = mpsc::sync_channel(RESULT_CAPACITY);
        let worker_wake = Arc::clone(&wake);
        let worker_cancelled = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("wayface-icon".into())
            .spawn(move || run_worker(job_receiver, result_sender, worker_wake, worker_cancelled))
            .map_err(|error| format!("unable to start icon worker: {error}"))?;
        Ok(Self {
            jobs: Some(job_sender),
            results: result_receiver,
            wake,
            cancelled,
            thread: Some(thread),
        })
    }

    pub fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    pub fn submit(&self, identity: IconIdentity) -> Admission {
        let Some(jobs) = &self.jobs else {
            return Admission::Closed;
        };
        admit(jobs, identity)
    }

    pub fn drain(&self) -> Vec<DecodedIcon> {
        consume_wake(self.wake.as_raw_fd());
        let mut results = Vec::new();
        loop {
            match self.results.try_recv() {
                Ok(result) => results.push(result),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return results,
            }
        }
    }

    /// Stops new work and joins only after the owner event loop has exited.
    pub fn shutdown(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for IconWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn admit(sender: &SyncSender<IconIdentity>, identity: IconIdentity) -> Admission {
    match sender.try_send(identity) {
        Ok(()) => Admission::Accepted,
        Err(TrySendError::Full(_)) => Admission::Full,
        Err(TrySendError::Disconnected(_)) => Admission::Closed,
    }
}

fn run_worker(
    jobs: Receiver<IconIdentity>,
    results: SyncSender<DecodedIcon>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
) {
    while let Ok(identity) = jobs.recv() {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let path = resolve(
            &identity.icon_name,
            i32::try_from(identity.width).unwrap_or(i32::MAX),
        );
        let (path, pixels) = match path {
            Ok(Some(path)) => {
                let pixels = decode(&path, identity.width, identity.height);
                (Some(path), pixels)
            }
            Ok(None) => (None, Err("icon lookup returned no local file".into())),
            Err(error) => (None, Err(format!("icon lookup failed: {error}"))),
        };
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        // A full result queue drops this owned result. The owner keeps its glyph fallback and
        // submits again on a later render if this current identity still has no pixels.
        if results
            .try_send(DecodedIcon {
                identity,
                path,
                pixels,
            })
            .is_ok()
        {
            signal_wake(wake.as_raw_fd());
        }
    }
}

fn signal_wake(fd: RawFd) {
    let value = 1_u64;
    // SAFETY: `value` is eight initialized bytes and `fd` remains open through worker shutdown.
    let _ = unsafe { write(fd, (&raw const value).cast(), std::mem::size_of::<u64>()) };
}

fn consume_wake(fd: RawFd) {
    loop {
        let mut value = 0_u64;
        // SAFETY: `value` is eight writable bytes and the eventfd is nonblocking.
        let read_count = unsafe { read(fd, (&raw mut value).cast(), std::mem::size_of::<u64>()) };
        if read_count != std::mem::size_of::<u64>() as isize {
            return;
        }
    }
}

pub fn result_is_current(
    identity: &IconIdentity,
    generation: u64,
    visible: &std::collections::HashSet<IconIdentity>,
) -> bool {
    identity.generation == generation && visible.contains(identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn identity(generation: u64) -> IconIdentity {
        IconIdentity {
            desktop_entry: "org.example.App.desktop".into(),
            icon_name: "example".into(),
            width: 48,
            height: 48,
            generation,
        }
    }

    #[test]
    fn identity_includes_dimensions_and_generation() {
        assert_ne!(identity(1), identity(2));
        let mut resized = identity(1);
        resized.width = 96;
        assert_ne!(identity(1), resized);
    }

    #[test]
    fn stale_results_are_rejected_after_visible_set_changes() {
        let current = identity(2);
        let visible = HashSet::from([current.clone()]);
        assert!(result_is_current(&current, 2, &visible));
        assert!(!result_is_current(&identity(1), 2, &visible));
    }

    #[test]
    fn full_admission_never_waits() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        assert_eq!(admit(&sender, identity(1)), Admission::Accepted);
        assert_eq!(admit(&sender, identity(1)), Admission::Full);
    }
}
