use super::backlight::{self, Brightness};
use super::system_bus::SystemBus;
use super::wake::WakeChannel;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle, Thread};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BacklightRequest {
    Sample,
    Target(u8),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BacklightSnapshotDemand {
    pub(crate) generation: u64,
    pub(crate) worker_epoch: u64,
    pub(crate) intent: u64,
    pub(crate) request: BacklightRequest,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BacklightSnapshotResult {
    pub(crate) demand: BacklightSnapshotDemand,
    pub(crate) brightness: Option<Brightness>,
}
type Executor =
    Box<dyn Fn(BacklightSnapshotDemand, &mut Option<SystemBus>) -> Option<Brightness> + Send>;
pub(crate) struct BacklightSnapshotWorker {
    demand: Arc<Mutex<Option<BacklightSnapshotDemand>>>,
    result: Arc<Mutex<Option<BacklightSnapshotResult>>>,
    wake: Arc<WakeChannel>,
    stopped: Arc<AtomicBool>,
    parker: Thread,
    thread: Option<JoinHandle<()>>,
}
/// What became of a demand offered to the worker.
///
/// The shell's word for this, shared with [`super::system_services_worker`] and
/// [`crate::features::controlcenter::worker`]: a demand is taken, folded into one already queued,
/// refused for this instant, or refused for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    Accepted,
    /// A reading request dropped because a brightness change is already queued.
    ///
    /// Not a refusal to come back to. Setting the brightness reads it afterwards, so the answer
    /// this sample wanted is already on its way — asking again only asks twice for one reading.
    Coalesced,
    /// The worker held its own mailbox at that instant. Worth offering again next cycle.
    Busy,
    /// Stopped, or its mailbox poisoned. Nothing will be taken again.
    Closed,
}

impl BacklightSnapshotWorker {
    pub(crate) fn new() -> Result<Self, String> {
        Self::with_executor(Box::new(|demand, bus| {
            if let BacklightRequest::Target(target) = demand.request {
                #[cfg(not(test))]
                if bus.as_ref().is_none_or(SystemBus::is_closed) {
                    *bus = SystemBus::connect();
                }
                backlight::set(bus.as_ref(), target);
            }
            backlight::read()
        }))
    }
    #[cfg(test)]
    pub(crate) fn with_test_executor(
        executor: Box<dyn Fn(BacklightSnapshotDemand) -> Option<Brightness> + Send>,
    ) -> Result<Self, String> {
        Self::with_executor(Box::new(move |demand, _| executor(demand)))
    }
    fn with_executor(executor: Executor) -> Result<Self, String> {
        let wake =
            Arc::new(WakeChannel::new().map_err(|error| format!("backlight worker {error}"))?);
        let demand = Arc::new(Mutex::new(None));
        let result = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("rhyven-backlight".into())
            .spawn({
                let demand = Arc::clone(&demand);
                let result = Arc::clone(&result);
                let wake = Arc::clone(&wake);
                let stopped = Arc::clone(&stopped);
                move || run(demand, result, wake, stopped, executor)
            })
            .map_err(|error| format!("unable to start backlight worker: {error}"))?;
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
    /// Offers a demand to the worker, and says what became of it.
    ///
    /// Three different answers used to be one `false`, and the one caller there is treated all of
    /// them as "come back next cycle". Two of them are not that: a coalesced sample is already
    /// answered, and a closed worker will never answer anything.
    pub(crate) fn submit(&self, demand: BacklightSnapshotDemand) -> Admission {
        if self.stopped.load(Ordering::Acquire) {
            return Admission::Closed;
        }
        match self.demand.try_lock() {
            Ok(mut latest) => {
                if demand.request == BacklightRequest::Sample
                    && latest
                        .as_ref()
                        .is_some_and(|queued| matches!(queued.request, BacklightRequest::Target(_)))
                {
                    return Admission::Coalesced;
                }
                *latest = Some(demand);
                self.parker.unpark();
                Admission::Accepted
            }
            Err(TryLockError::WouldBlock) => {
                self.wake.signal();
                Admission::Busy
            }
            Err(TryLockError::Poisoned(_)) => Admission::Closed,
        }
    }
    pub(crate) fn drain(&self) -> Option<BacklightSnapshotResult> {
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
}
impl Drop for BacklightSnapshotWorker {
    fn drop(&mut self) {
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
fn run(
    demand: Arc<Mutex<Option<BacklightSnapshotDemand>>>,
    result: Arc<Mutex<Option<BacklightSnapshotResult>>>,
    wake: Arc<WakeChannel>,
    stopped: Arc<AtomicBool>,
    executor: Executor,
) {
    let mut bus: Option<SystemBus> = None;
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
        let brightness = executor(next, &mut bus);
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut result) = result.lock() {
            *result = Some(BacklightSnapshotResult {
                demand: next,
                brightness,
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
    /// Offers a demand until the worker takes it, which is the contract rather than a workaround.
    ///
    /// `submit` answers `Busy` whenever the worker thread happens to be holding the mailbox, and
    /// it takes that lock every time round its loop — including the pass it makes on startup.
    /// A test that demanded acceptance from a single try was asserting it had won that race; this
    /// one failed about once in twenty under load.
    fn accepted(worker: &BacklightSnapshotWorker, demand: BacklightSnapshotDemand) {
        for _ in 0..10_000 {
            match worker.submit(demand) {
                Admission::Accepted => return,
                Admission::Busy => std::thread::yield_now(),
                other => panic!("generation {}: {other:?}", demand.generation),
            }
        }
        panic!("generation {} was never taken", demand.generation);
    }

    #[test]
    fn latest_target_supersedes_samples_and_earlier_targets() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        let worker = BacklightSnapshotWorker::with_executor(Box::new(move |demand, _| {
            entered_tx.send(demand).expect("test receiver");
            release_rx.recv().expect("release work");
            done_tx.send(demand).expect("test receiver");
            None
        }))
        .expect("worker");
        let demand = |generation, request| BacklightSnapshotDemand {
            generation,
            worker_epoch: 7,
            intent: generation,
            request,
        };
        accepted(&worker, demand(1, BacklightRequest::Target(41)));
        assert_eq!(entered_rx.recv().expect("first target").generation, 1);
        accepted(&worker, demand(2, BacklightRequest::Sample));
        accepted(&worker, demand(3, BacklightRequest::Target(43)));
        // Refused on its merits, not for the instant: the queued target reads the brightness after
        // setting it, so this sample's answer is already coming. `Busy` here would mean the
        // opposite — offer it again — which is what one bit could not tell apart.
        assert_eq!(
            worker.submit(demand(4, BacklightRequest::Sample)),
            Admission::Coalesced
        );
        release_tx.send(()).expect("release first target");
        assert_eq!(
            done_rx.recv().expect("completed first target").generation,
            1
        );
        assert_eq!(
            entered_rx.recv().expect("latest target").request,
            BacklightRequest::Target(43)
        );
        accepted(&worker, demand(4, BacklightRequest::Sample));
        release_tx.send(()).expect("release latest target");
        assert_eq!(
            done_rx.recv().expect("completed latest target").generation,
            3
        );
        assert_eq!(
            entered_rx.recv().expect("deferred sample").request,
            BacklightRequest::Sample
        );
        // The worker publishes a result after its executor returns, so `done` arriving says
        // nothing about the mailbox yet. Taking the next demand is what follows publication, so
        // here the latest target's reading is in place, has replaced the first target's, and has
        // signalled the wake — which must be taken now, or the wait below would be answered by
        // this reading rather than by the sample's.
        assert_eq!(
            worker.drain().map(|result| result.demand),
            Some(demand(3, BacklightRequest::Target(43)))
        );
        release_tx.send(()).expect("release deferred sample");
        assert_eq!(
            done_rx.recv().expect("completed sample").request,
            BacklightRequest::Sample
        );
        let mut fd = PollFd {
            fd: worker.fd(),
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: fd points to one live PollFd for this bounded wait. The bound is generous
        // because it only matters when the worker never publishes; a published reading answers
        // it at once.
        assert!(unsafe { poll(&mut fd, 1, 5_000) } > 0);
        assert_eq!(
            worker.drain().map(|result| result.demand),
            Some(demand(4, BacklightRequest::Sample))
        );
        assert!(worker.drain().is_none());
        // Taking the reading must also settle the wake, or the loop spins on a readiness
        // nothing cleared.
        assert!(!is_woken(worker.fd()));
    }
}
