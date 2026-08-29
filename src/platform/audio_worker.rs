//! Bounded off-thread audio snapshots for the resident runtime.
use super::audio::{self, AudioState};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle, Thread};
use std::time::Duration;

const RETRY_INITIAL: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;
unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AudioSnapshotDemand {
    pub(crate) generation: u64,
    pub(crate) connection_epoch: u64,
    /// Which act the user has asked for, counted. A reading taken before the latest one is a
    /// reading of a machine the user has already moved on from, and adopting it puts a level back
    /// where it was a moment ago — which is a bar that argues with the wheel turning it.
    pub(crate) intent: u64,
    pub(crate) request: AudioRequest,
}

/// What a turn of the worker is for.
///
/// A write and the reading that follows it are one errand rather than two, for the reason the
/// backlight's are: they belong to the same act, the reading is only meaningful after the write,
/// and asking twice means a round trip whose answer is already stale when it arrives.
///
/// It is an errand at all because doing it here costs the loop nothing. Setting a level through
/// the sound server takes five and a half milliseconds on this machine, measured, and a wheel
/// gives ten notches faster than a person can think — fifty-five milliseconds of a bar that
/// cannot redraw, which is three frames it owes the screen and does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AudioRequest {
    #[default]
    Sample,
    Volume {
        direction: audio::Direction,
        percent: u8,
    },
    Mute {
        direction: audio::Direction,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AudioSnapshotResult {
    pub(crate) demand: AudioSnapshotDemand,
    pub(crate) state: AudioState,
}
type Reader = Box<dyn Fn(AudioSnapshotDemand) -> AudioState + Send>;

pub(crate) struct AudioWorkerRetry {
    deadline: Option<Duration>,
    delay: Duration,
}

impl Default for AudioWorkerRetry {
    fn default() -> Self {
        Self {
            deadline: None,
            delay: RETRY_INITIAL,
        }
    }
}

impl AudioWorkerRetry {
    pub(crate) fn failed(&mut self, now: Duration) {
        if self.deadline.is_none() {
            self.deadline = Some(now.saturating_add(self.delay));
            self.delay = self.delay.saturating_mul(2).min(RETRY_MAX);
        }
    }

    pub(crate) fn is_due(&self, now: Duration) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    pub(crate) fn remaining(&self, now: Duration) -> Option<Duration> {
        self.deadline.map(|deadline| deadline.saturating_sub(now))
    }

    pub(crate) fn healthy(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn cancel(&mut self) {
        self.deadline = None;
    }
}

pub(crate) struct AudioSnapshotWorker {
    demand: Arc<Mutex<Option<AudioSnapshotDemand>>>,
    result: Arc<Mutex<Option<AudioSnapshotResult>>>,
    wake: Arc<OwnedFd>,
    stopped: Arc<AtomicBool>,
    parker: Thread,
    thread: Option<JoinHandle<()>>,
}
impl AudioSnapshotWorker {
    pub(crate) fn new() -> Result<Self, String> {
        Self::with_reader(Box::new(|demand: AudioSnapshotDemand| {
            match demand.request {
                AudioRequest::Sample => {}
                AudioRequest::Volume { direction, percent } => {
                    // Read here rather than carried in the demand: the endpoint a write is aimed
                    // at is whatever the server says it is now, and the caller's copy of it is one
                    // reading old by the time this runs.
                    let state = audio::query();
                    let endpoint = match direction {
                        audio::Direction::Output => state.sink,
                        audio::Direction::Input => state.source,
                    };
                    if endpoint.muted {
                        // Turning the wheel means "I want to hear the difference".
                        audio::toggle_mute(direction);
                    }
                    audio::set_volume(endpoint, direction, percent);
                }
                AudioRequest::Mute { direction } => {
                    audio::toggle_mute(direction);
                }
            }
            audio::query()
        }))
    }
    pub(crate) fn with_reader(reader: Reader) -> Result<Self, String> {
        // SAFETY: eventfd has no pointer arguments and returns a newly owned descriptor.
        let fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("unable to create audio worker eventfd: {error}"));
        }
        // SAFETY: fd was just created and is exclusively owned here.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let demand = Arc::new(Mutex::new(None));
        let result = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("wayface-audio".into())
            .spawn({
                let demand = Arc::clone(&demand);
                let result = Arc::clone(&result);
                let wake = Arc::clone(&wake);
                let stopped = Arc::clone(&stopped);
                move || run(demand, result, wake, stopped, reader)
            })
            .map_err(|error| format!("unable to start audio worker: {error}"))?;
        let parker = thread.thread().clone();
        Ok(Self {
            demand,
            result,
            wake,
            stopped,
            parker,
            thread: Some(thread),
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
    pub(crate) fn submit(&self, demand: AudioSnapshotDemand) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        match self.demand.try_lock() {
            Ok(mut latest) => {
                *latest = Some(demand);
                self.parker.unpark();
                true
            }
            Err(TryLockError::WouldBlock) => {
                signal(self.fd());
                false
            }
            Err(TryLockError::Poisoned(_)) => false,
        }
    }
    pub(crate) fn drain(&self) -> Option<AudioSnapshotResult> {
        consume(self.fd());
        match self.result.try_lock() {
            Ok(mut result) => result.take(),
            Err(TryLockError::WouldBlock) => {
                signal(self.fd());
                None
            }
            Err(TryLockError::Poisoned(_)) => None,
        }
    }
    pub(crate) fn shutdown(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(mut latest) = self.demand.lock() {
            *latest = None;
        }
        self.parker.unpark();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for AudioSnapshotWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn run(
    demand: Arc<Mutex<Option<AudioSnapshotDemand>>>,
    result: Arc<Mutex<Option<AudioSnapshotResult>>>,
    wake: Arc<OwnedFd>,
    stopped: Arc<AtomicBool>,
    reader: Reader,
) {
    loop {
        let next = demand.lock().ok().and_then(|mut latest| latest.take());
        let Some(next) = next else {
            if stopped.load(Ordering::Acquire) {
                return;
            }
            thread::park();
            continue;
        };
        if stopped.load(Ordering::Acquire) {
            return;
        }
        let state = reader(next);
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut result) = result.lock() {
            *result = Some(AudioSnapshotResult {
                demand: next,
                state,
            });
            drop(result);
            signal(wake.as_raw_fd());
        }
    }
}
fn signal(fd: RawFd) {
    let value = 1u64;
    // SAFETY: value is valid for eight bytes and fd is this worker's nonblocking eventfd.
    let _ = unsafe { write(fd, (&value as *const u64).cast(), 8) };
}
fn consume(fd: RawFd) {
    let mut value = 0u64;
    // SAFETY: value is valid writable storage and fd is this worker's eventfd.
    while unsafe { read(fd, (&mut value as *mut u64).cast(), 8) } == 8 {}
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::timer::{POLLIN, PollFd, poll};

    #[test]
    fn slow_query_keeps_admission_immediate_and_coalesces_to_latest() {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let mut worker = AudioSnapshotWorker::with_reader(Box::new({
            move |demand| {
                seen_tx.send(demand.generation).expect("test receiver");
                if demand.generation == 1 {
                    entered_tx.send(()).expect("test receiver");
                    release_rx.recv().expect("release query");
                }
                AudioState::default()
            }
        }))
        .expect("worker");
        let demand = |generation| AudioSnapshotDemand {
            generation,
            connection_epoch: 4,
            intent: 0,
            request: AudioRequest::Sample,
        };
        assert!(worker.submit(demand(1)));
        entered_rx.recv().expect("query started");
        assert_eq!(seen_rx.recv().expect("first query"), 1);
        assert!(worker.submit(demand(2)));
        assert!(worker.submit(demand(3)));
        assert!(seen_rx.try_recv().is_err());
        release_tx.send(()).expect("release query");
        assert_eq!(seen_rx.recv().expect("coalesced query"), 3);

        let fd = worker.fd();
        let mut fd = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        loop {
            // SAFETY: fd points to one live PollFd for this bounded wait.
            assert!(unsafe { poll(&mut fd, 1, 1_000) } > 0);
            let result = worker.drain();
            if result.is_some_and(|result| result.demand == demand(3)) {
                break;
            }
        }
        worker.shutdown();
        worker.shutdown();
        assert!(!worker.submit(demand(4)));
    }

    #[test]
    fn retry_has_one_deadline_caps_and_resets_only_when_healthy() {
        let mut retry = AudioWorkerRetry::default();
        let mut now = Duration::ZERO;
        for seconds in [1, 2, 4, 8, 16, 30, 30, 30] {
            retry.failed(now);
            let delay = Duration::from_secs(seconds);
            assert_eq!(retry.remaining(now), Some(delay));
            now += delay;
            retry.cancel();
        }
        retry.healthy();
        retry.failed(now);
        assert_eq!(retry.remaining(now), Some(RETRY_INITIAL));
    }

    #[test]
    fn timed_process_query_bounds_worker_shutdown() {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
        let mut worker = AudioSnapshotWorker::with_reader(Box::new(move |_| {
            entered_tx.send(()).expect("test receiver");
            let mut command = std::process::Command::new("sleep");
            command.arg("60");
            let _ = crate::platform::process::output_until(
                command,
                std::time::Instant::now() + Duration::from_millis(20),
                16,
            );
            AudioState::default()
        }))
        .expect("worker");
        assert!(worker.submit(AudioSnapshotDemand {
            generation: 1,
            connection_epoch: 1,
            intent: 0,
            request: AudioRequest::Sample,
        }));
        entered_rx.recv().expect("query started");
        let started = std::time::Instant::now();
        worker.shutdown();
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
