//! Bounded off-thread audio snapshots for the resident runtime.
use super::audio::{self, AudioState};
use super::process::Helpers;
use super::wake::WakeChannel;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle, Thread};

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
type Reader = Box<dyn Fn(AudioSnapshotDemand, &Helpers) -> AudioState + Send>;

pub(crate) struct AudioSnapshotWorker {
    demand: Arc<Mutex<Option<AudioSnapshotDemand>>>,
    result: Arc<Mutex<Option<AudioSnapshotResult>>>,
    wake: Arc<WakeChannel>,
    stopped: Arc<AtomicBool>,
    parker: Thread,
    thread: Option<JoinHandle<()>>,
}
impl AudioSnapshotWorker {
    pub(crate) fn new() -> Result<Self, String> {
        Self::with_helper_reader(Box::new(|demand: AudioSnapshotDemand, helpers| {
            match demand.request {
                AudioRequest::Sample => {}
                AudioRequest::Volume { direction, percent } => {
                    // Read here rather than carried in the demand: the endpoint a write is aimed
                    // at is whatever the server says it is now, and the caller's copy of it is one
                    // reading old by the time this runs.
                    let state = audio::query(helpers);
                    let endpoint = match direction {
                        audio::Direction::Output => state.sink,
                        audio::Direction::Input => state.source,
                    };
                    if endpoint.muted {
                        // Turning the wheel means "I want to hear the difference".
                        audio::toggle_mute(helpers, direction);
                    }
                    audio::set_volume(helpers, endpoint, direction, percent);
                }
                AudioRequest::Mute { direction } => {
                    audio::toggle_mute(helpers, direction);
                }
            }
            audio::query(helpers)
        }))
    }
    #[cfg(test)]
    pub(crate) fn with_reader(
        reader: Box<dyn Fn(AudioSnapshotDemand) -> AudioState + Send>,
    ) -> Result<Self, String> {
        Self::with_helper_reader(Box::new(move |demand, _| reader(demand)))
    }
    fn with_helper_reader(reader: Reader) -> Result<Self, String> {
        let wake = Arc::new(WakeChannel::new().map_err(|error| format!("audio worker {error}"))?);
        let demand = Arc::new(Mutex::new(None));
        let result = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("rhyven-audio".into())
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
                self.wake.signal();
                false
            }
            Err(TryLockError::Poisoned(_)) => false,
        }
    }
    pub(crate) fn drain(&self) -> Option<AudioSnapshotResult> {
        self.wake.drain();
        match self.result.try_lock() {
            Ok(mut result) => result.take(),
            Err(TryLockError::WouldBlock) => {
                self.wake.signal();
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
    wake: Arc<WakeChannel>,
    stopped: Arc<AtomicBool>,
    reader: Reader,
) {
    let helpers = Helpers::new(Arc::clone(&stopped));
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
        let state = reader(next, &helpers);
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut result) = result.lock() {
            *result = Some(AudioSnapshotResult {
                demand: next,
                state,
            });
            drop(result);
            wake.signal();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::timer::{POLLIN, PollFd, poll};
    use crate::platform::wake::probe::is_woken;
    use std::time::Duration;

    /// Offers a demand until the worker takes it, which is the contract rather than a workaround.
    ///
    /// `submit` is nonblocking: it answers `false` whenever the worker thread happens to be
    /// holding the mailbox, and that thread takes the lock every time round its loop — including
    /// the pass it makes on startup, before anything has parked it. A test that demanded success
    /// from a single try was asserting it had won that race.
    fn accepted(worker: &AudioSnapshotWorker, demand: AudioSnapshotDemand) {
        assert!(
            (0..10_000).any(|_| {
                std::thread::yield_now();
                worker.submit(demand)
            }),
            "the worker never took the demand"
        );
    }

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
        accepted(&worker, demand(1));
        entered_rx.recv().expect("query started");
        assert_eq!(seen_rx.recv().expect("first query"), 1);
        accepted(&worker, demand(2));
        accepted(&worker, demand(3));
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
        // Taking the reading must also settle the wake, or the loop spins on a readiness
        // nothing cleared.
        assert!(!is_woken(worker.fd()));
        worker.shutdown();
        worker.shutdown();
        assert!(!worker.submit(demand(4)));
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
        accepted(
            &worker,
            AudioSnapshotDemand {
                generation: 1,
                connection_epoch: 1,
                intent: 0,
                request: AudioRequest::Sample,
            },
        );
        entered_rx.recv().expect("query started");
        let started = std::time::Instant::now();
        worker.shutdown();
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn shutdown_cancels_helper_work_and_discards_queued_demands() {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
        let completed = Arc::new(AtomicBool::new(false));
        let reader_completed = Arc::clone(&completed);
        let mut worker = AudioSnapshotWorker::with_helper_reader(Box::new(move |_, helpers| {
            entered_tx.send(()).unwrap();
            let mut command = std::process::Command::new("sleep");
            command.arg("60");
            assert!(
                helpers
                    .output_until(
                        command,
                        std::time::Instant::now() + Duration::from_secs(60),
                        16
                    )
                    .unwrap()
                    .is_none()
            );
            reader_completed.store(true, Ordering::Release);
            AudioState::default()
        }))
        .unwrap();
        let demand = AudioSnapshotDemand {
            generation: 1,
            connection_epoch: 1,
            intent: 0,
            request: AudioRequest::Sample,
        };
        accepted(&worker, demand);
        entered_rx.recv().unwrap();
        accepted(
            &worker,
            AudioSnapshotDemand {
                generation: 2,
                ..demand
            },
        );
        let start = std::time::Instant::now();
        worker.shutdown();
        assert!(
            completed.load(Ordering::Acquire),
            "worker panicked instead of completing cancellation"
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(worker.drain().is_none());
        assert!(!worker.submit(demand));
    }
}
