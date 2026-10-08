//! Bounded off-thread audio intents and authoritative snapshots for the resident runtime.
use super::audio::{self, AudioState};
use super::process::Helpers;
use super::wake::WakeChannel;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    Set {
        output: EndpointChange,
        input: EndpointChange,
    },
}

/// Independent absolute fields: a later mute does not erase an earlier volume change, nor
/// does an input write erase an output write. Empty fields leave the server's value alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct EndpointChange {
    pub(crate) volume: Option<u8>,
    pub(crate) muted: Option<bool>,
}

impl EndpointChange {
    fn followed_by(self, next: Self) -> Self {
        Self {
            volume: next.volume.or(self.volume),
            muted: next.muted.or(self.muted),
        }
    }
}

impl AudioRequest {
    pub(crate) fn volume(direction: audio::Direction, percent: u8) -> Self {
        // Turning the wheel explicitly unmutes; a subsequent mute can override only that field.
        Self::endpoint(
            direction,
            EndpointChange {
                volume: Some(percent.min(100)),
                muted: Some(false),
            },
        )
    }

    pub(crate) fn mute(direction: audio::Direction, muted: bool) -> Self {
        Self::endpoint(
            direction,
            EndpointChange {
                volume: None,
                muted: Some(muted),
            },
        )
    }

    fn endpoint(direction: audio::Direction, change: EndpointChange) -> Self {
        match direction {
            audio::Direction::Output => Self::Set {
                output: change,
                input: EndpointChange::default(),
            },
            audio::Direction::Input => Self::Set {
                output: EndpointChange::default(),
                input: change,
            },
        }
    }

    fn followed_by(self, next: Self) -> Self {
        match (self, next) {
            (Self::Sample, next) => next,
            (previous, Self::Sample) => previous,
            (
                Self::Set { output, input },
                Self::Set {
                    output: next_output,
                    input: next_input,
                },
            ) => Self::Set {
                output: output.followed_by(next_output),
                input: input.followed_by(next_input),
            },
        }
    }
}

impl AudioSnapshotDemand {
    /// Used at both admission boundaries, so mutex contention cannot lose intent in the caller
    /// before it ever reaches the worker. No work is carried over a connection epoch boundary.
    pub(crate) fn after_pending(mut self, previous: Option<Self>) -> Self {
        if let Some(previous) =
            previous.filter(|previous| previous.connection_epoch == self.connection_epoch)
        {
            if matches!(self.request, AudioRequest::Sample)
                && !matches!(previous.request, AudioRequest::Sample)
            {
                self.intent = previous.intent;
            }
            self.request = previous.request.followed_by(self.request);
        }
        self
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AudioSnapshotResult {
    pub(crate) demand: AudioSnapshotDemand,
    pub(crate) state: AudioState,
}
type Reader = Box<dyn Fn(AudioSnapshotDemand, &Helpers, &AtomicU64) -> AudioState + Send>;

pub(crate) struct AudioSnapshotWorker {
    demand: Arc<Mutex<Option<AudioSnapshotDemand>>>,
    result: Arc<Mutex<Option<AudioSnapshotResult>>>,
    wake: Arc<WakeChannel>,
    stopped: Arc<AtomicBool>,
    connection_epoch: Arc<AtomicU64>,
    parker: Thread,
    thread: Option<JoinHandle<()>>,
}
impl AudioSnapshotWorker {
    pub(crate) fn new() -> Result<Self, String> {
        Self::with_helper_reader(Box::new(|demand: AudioSnapshotDemand, helpers, epoch| {
            let current = || {
                demand.connection_epoch == epoch.load(Ordering::Acquire) && !helpers.is_cancelled()
            };
            if let AudioRequest::Set { output, input } = demand.request {
                for (direction, change) in [
                    (audio::Direction::Output, output),
                    (audio::Direction::Input, input),
                ] {
                    if current() && change != EndpointChange::default() {
                        audio::set_endpoint(
                            helpers,
                            direction,
                            change.volume,
                            change.muted,
                            current,
                        );
                    }
                }
            }
            if current() {
                audio::query(helpers)
            } else {
                AudioState::default()
            }
        }))
    }
    #[cfg(test)]
    pub(crate) fn with_reader(
        reader: Box<dyn Fn(AudioSnapshotDemand) -> AudioState + Send>,
    ) -> Result<Self, String> {
        Self::with_helper_reader(Box::new(move |demand, _, _| reader(demand)))
    }
    fn with_helper_reader(reader: Reader) -> Result<Self, String> {
        Self::with_backend(reader, Box::new(audio::reset_session))
    }

    fn with_backend(reader: Reader, reset_session: Box<dyn Fn() + Send>) -> Result<Self, String> {
        let wake = Arc::new(WakeChannel::new().map_err(|error| format!("audio worker {error}"))?);
        let demand = Arc::new(Mutex::new(None));
        let result = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let connection_epoch = Arc::new(AtomicU64::new(0));
        let thread = thread::Builder::new()
            .name("rhyven-audio".into())
            .spawn({
                let demand = Arc::clone(&demand);
                let result = Arc::clone(&result);
                let wake = Arc::clone(&wake);
                let stopped = Arc::clone(&stopped);
                let epoch = Arc::clone(&connection_epoch);
                move || run(demand, result, wake, stopped, epoch, reader, reset_session)
            })
            .map_err(|error| format!("unable to start audio worker: {error}"))?;
        let parker = thread.thread().clone();
        Ok(Self {
            demand,
            result,
            wake,
            stopped,
            connection_epoch,
            parker,
            thread: Some(thread),
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
    pub(crate) fn submit(&self, demand: AudioSnapshotDemand) -> bool {
        if self.stopped.load(Ordering::Acquire)
            || demand.connection_epoch != self.connection_epoch.load(Ordering::Acquire)
        {
            return false;
        }
        match self.demand.try_lock() {
            Ok(mut latest) => {
                *latest = Some(demand.after_pending(*latest));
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
    /// Nonblocking invalidation: queued old work is discarded by the owner thread, without
    /// joining or recreating that thread. Already issued native operations cannot be undone.
    /// A fresh worker starts at epoch zero; its owner sets the active epoch before admission.
    pub(crate) fn set_connection_epoch(&self, epoch: u64) {
        self.connection_epoch.store(epoch, Ordering::Release);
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
    epoch: Arc<AtomicU64>,
    reader: Reader,
    reset_session: Box<dyn Fn() + Send>,
) {
    let helpers = Helpers::new(Arc::clone(&stopped));
    let mut active_epoch = None;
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
        if next.connection_epoch != epoch.load(Ordering::Acquire) {
            wake.signal();
            continue;
        }
        if active_epoch != Some(next.connection_epoch) {
            reset_session();
            active_epoch = Some(next.connection_epoch);
        }
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if next.connection_epoch != epoch.load(Ordering::Acquire) {
            wake.signal();
            continue;
        }
        let state = reader(next, &helpers, &epoch);
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if next.connection_epoch != epoch.load(Ordering::Acquire) {
            wake.signal();
            continue;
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

    fn demand(generation: u64, request: AudioRequest) -> AudioSnapshotDemand {
        AudioSnapshotDemand {
            generation,
            connection_epoch: 1,
            intent: generation,
            request,
        }
    }

    /// Hold one read in flight so every subsequent submission is deterministically pending.
    fn blocked_backend() -> (AudioSnapshotWorker, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let state = Mutex::new(AudioState::default());
        let worker = AudioSnapshotWorker::with_reader(Box::new(move |demand| {
            if demand.generation == 1 {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            }
            let mut state = state.lock().unwrap();
            apply_request(&mut state, demand.request);
            *state
        }))
        .unwrap();
        worker.set_connection_epoch(1);
        accepted(&worker, demand(1, AudioRequest::Sample));
        entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        (worker, release_tx)
    }

    #[test]
    fn pending_mute_twice_and_volume_burst_preserve_final_intent() {
        let (worker, release) = blocked_backend();
        accepted(
            &worker,
            demand(2, AudioRequest::mute(audio::Direction::Input, true)),
        );
        accepted(
            &worker,
            demand(3, AudioRequest::mute(audio::Direction::Input, false)),
        );
        for generation in 4..=13 {
            accepted(
                &worker,
                demand(
                    generation,
                    AudioRequest::volume(audio::Direction::Output, generation as u8),
                ),
            );
        }
        accepted(
            &worker,
            demand(14, AudioRequest::mute(audio::Direction::Output, true)),
        );
        // Even a newer snapshot request must not erase the queued writes.
        accepted(&worker, demand(15, AudioRequest::Sample));
        release.send(()).unwrap();
        let result = result_for(&worker, 15);
        assert!(!result.state.source.muted);
        assert_eq!(result.state.sink.volume, 13);
        assert!(result.state.sink.muted);
        assert_eq!(result.demand.intent, 14);
    }

    #[test]
    fn epoch_change_drops_queued_writes_and_old_completion_before_fresh_read() {
        let (worker, release) = blocked_backend();
        let old = demand(2, AudioRequest::volume(audio::Direction::Output, 70));
        accepted(&worker, old);
        worker.set_connection_epoch(2);
        assert!(!worker.submit(old));
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        // Wait for the old queued write to be taken (and rejected), rather than replacing it
        // with the fresh sample and accidentally testing only mailbox replacement.
        while worker.demand.lock().unwrap().is_some() {
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(worker.drain().is_none());
        accepted(
            &worker,
            AudioSnapshotDemand {
                connection_epoch: 2,
                ..demand(3, AudioRequest::Sample)
            },
        );
        let result = result_for(&worker, 3);
        assert_eq!(
            result.state.sink.volume, 0,
            "old write must never reach backend"
        );
    }

    #[test]
    fn contended_admission_is_rejected_without_replacing_accepted_work() {
        let (worker, release) = blocked_backend();
        let old = demand(2, AudioRequest::mute(audio::Direction::Output, true));
        accepted(&worker, old);
        let guard = worker.demand.lock().unwrap();
        assert!(!worker.submit(demand(3, AudioRequest::mute(audio::Direction::Input, true))));
        assert_eq!(*guard, Some(old));
        assert!(
            is_woken(worker.fd()),
            "caller must get a chance to retry admission"
        );
        drop(guard);
        release.send(()).unwrap();
        assert!(result_for(&worker, 2).state.sink.muted);
    }

    #[test]
    fn coalescing_matches_sequential_absolute_updates_for_all_short_interleavings() {
        let actions = [
            AudioRequest::Sample,
            AudioRequest::volume(audio::Direction::Output, 71),
            AudioRequest::volume(audio::Direction::Input, 29),
            AudioRequest::mute(audio::Direction::Output, true),
            AudioRequest::mute(audio::Direction::Output, false),
            AudioRequest::mute(audio::Direction::Input, true),
            AudioRequest::mute(audio::Direction::Input, false),
        ];
        for a in actions {
            for b in actions {
                for c in actions {
                    for d in actions {
                        let sequence = [a, b, c, d];
                        let mut expected = AudioState::default();
                        let mut combined = AudioRequest::Sample;
                        for action in sequence {
                            apply_request(&mut expected, action);
                            combined = combined.followed_by(action);
                        }
                        let mut actual = AudioState::default();
                        apply_request(&mut actual, combined);
                        assert_eq!(actual, expected, "{sequence:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn reconnect_resets_cached_backend_once_on_its_owner_thread() {
        let cache = Arc::new(Mutex::new((0_u8, false)));
        let read_cache = Arc::clone(&cache);
        let reset_cache = Arc::clone(&cache);
        let (reset_tx, reset_rx) = std::sync::mpsc::channel();
        let (read_tx, read_rx) = std::sync::mpsc::channel();
        let worker = AudioSnapshotWorker::with_backend(
            Box::new(move |demand, _, _| {
                read_tx.send(thread::current().id()).unwrap();
                let mut cache = read_cache.lock().unwrap();
                if demand.generation == 2 {
                    cache.1 = false;
                } // Native core disconnected.
                AudioState {
                    sink: audio::Endpoint {
                        volume: cache.0,
                        available: cache.1,
                        muted: false,
                    },
                    ..AudioState::default()
                }
            }),
            Box::new(move || {
                reset_tx.send(thread::current().id()).unwrap();
                let mut cache = reset_cache.lock().unwrap();
                cache.0 += 1;
                cache.1 = true;
            }),
        )
        .unwrap();
        worker.set_connection_epoch(1);
        accepted(&worker, demand(1, AudioRequest::Sample));
        assert!(result_for(&worker, 1).state.sink.available);
        let owner = read_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_ne!(owner, thread::current().id());
        assert_eq!(
            reset_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            owner
        );
        accepted(&worker, demand(2, AudioRequest::Sample));
        assert!(!result_for(&worker, 2).state.sink.available);
        assert!(
            reset_rx.try_recv().is_err(),
            "no reset for an ordinary snapshot"
        );
        worker.set_connection_epoch(2);
        accepted(
            &worker,
            AudioSnapshotDemand {
                connection_epoch: 2,
                ..demand(3, AudioRequest::Sample)
            },
        );
        let state = result_for(&worker, 3).state;
        assert!(state.sink.available);
        assert_eq!(
            state.sink.volume, 2,
            "fresh epoch must rebuild cached backend"
        );
        assert_eq!(
            reset_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            owner
        );
        assert!(read_rx.try_iter().all(|reader| reader == owner));
    }

    #[test]
    fn reconnect_demand_never_inherits_a_previous_epoch_write() {
        let old = demand(1, AudioRequest::volume(audio::Direction::Output, 70));
        let new = AudioSnapshotDemand {
            connection_epoch: 2,
            ..demand(2, AudioRequest::Sample)
        };
        assert_eq!(new.after_pending(Some(old)), new);
    }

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
    fn pending_input_and_output_writes_both_reach_the_backend() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let state = Arc::new(Mutex::new(AudioState::default()));
        let simulated = Arc::clone(&state);
        let worker = AudioSnapshotWorker::with_reader(Box::new(move |demand| {
            if demand.generation == 1 {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            }
            let mut state = simulated.lock().unwrap();
            apply_request(&mut state, demand.request);
            *state
        }))
        .unwrap();
        worker.set_connection_epoch(1);
        let demand = |generation, request| AudioSnapshotDemand {
            generation,
            connection_epoch: 1,
            intent: generation,
            request,
        };
        accepted(&worker, demand(1, AudioRequest::Sample));
        entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        accepted(
            &worker,
            demand(2, AudioRequest::volume(audio::Direction::Output, 70)),
        );
        accepted(
            &worker,
            demand(3, AudioRequest::volume(audio::Direction::Input, 30)),
        );
        release_tx.send(()).unwrap();
        let result = result_for(&worker, 3);
        assert_eq!(result.state.sink.volume, 70);
        assert_eq!(result.state.source.volume, 30);
    }

    fn apply_request(state: &mut AudioState, request: AudioRequest) {
        if let AudioRequest::Set { output, input } = request {
            for (endpoint, change) in [(&mut state.sink, output), (&mut state.source, input)] {
                if let Some(volume) = change.volume {
                    endpoint.volume = volume;
                }
                if let Some(muted) = change.muted {
                    endpoint.muted = muted;
                }
            }
        }
    }

    fn result_for(worker: &AudioSnapshotWorker, generation: u64) -> AudioSnapshotResult {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(result) = worker.drain()
                && result.demand.generation == generation
            {
                return result;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing generation {generation}"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn slow_query_keeps_admission_immediate_and_coalesces_to_latest() {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let mut worker = AudioSnapshotWorker::with_reader(Box::new({
            move |demand| {
                seen_tx.send(demand.generation).expect("test receiver");
                entered_tx.send(()).expect("test receiver");
                release_rx.recv().expect("release query");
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
        worker.set_connection_epoch(4);
        accepted(&worker, demand(1));
        entered_rx.recv().expect("query started");
        assert_eq!(seen_rx.recv().expect("first query"), 1);
        accepted(&worker, demand(2));
        accepted(&worker, demand(3));
        assert!(seen_rx.try_recv().is_err());
        release_tx.send(()).expect("release query");
        assert_eq!(seen_rx.recv().expect("coalesced query"), 3);
        entered_rx.recv().expect("coalesced query started");
        // The worker publishes the first reading before it takes the next demand, so here that
        // reading is in place and has signalled the wake. It must be taken while the coalesced
        // query is still held: otherwise a drain answered by this wake can clear it, lose the
        // race to the coalesced reading's publication, take that reading, and leave its signal
        // behind — a readiness the next turn of the loop settles, but not the one asserted here.
        assert_eq!(worker.drain().map(|result| result.demand), Some(demand(1)));
        release_tx.send(()).expect("release coalesced query");

        let mut fd = PollFd {
            fd: worker.fd(),
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: fd points to one live PollFd for this bounded wait. The bound is generous
        // because it only matters when the worker never publishes; a published reading answers
        // it at once.
        assert!(unsafe { poll(&mut fd, 1, 5_000) } > 0);
        assert_eq!(worker.drain().map(|result| result.demand), Some(demand(3)));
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
        worker.set_connection_epoch(1);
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
        let mut worker = AudioSnapshotWorker::with_helper_reader(Box::new(move |_, helpers, _| {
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
        worker.set_connection_epoch(1);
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
