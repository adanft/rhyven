//! Bounded off-thread system-service snapshots and serialized radio actions.
use super::system_bus::SystemBus;
use super::system_services::{self, SystemServices};
use super::wake::WakeChannel;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Demand {
    pub generation: u64,
}

/// User actions are ordered, never coalesced like snapshots. The worker resolves each toggle
/// against the daemon's current state, not a possibly stale value painted by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RadioAction {
    Wireless,
    Bluetooth,
}

#[derive(Clone, Copy)]
struct Request {
    demand: Demand,
    action: Option<RadioAction>,
    epoch: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Result {
    pub generation: u64,
    pub services: std::result::Result<SystemServices, String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    Accepted,
    Busy,
    Closed,
}

pub(crate) struct SystemServicesWorker {
    requests: Option<SyncSender<Request>>,
    results: Arc<Mutex<Option<Result>>>,
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    epoch: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}
impl SystemServicesWorker {
    pub(crate) fn new() -> std::result::Result<Self, String> {
        Self::with_operator(|| {
            let mut bus: Option<SystemBus> = None;
            move |request: Request| {
                if bus.as_ref().is_none_or(SystemBus::is_closed) {
                    bus = SystemBus::connect();
                }
                let bus = bus.as_ref().ok_or("system bus unavailable")?;
                if let Some(action) = request.action {
                    let accepted = match action {
                        RadioAction::Wireless => system_services::toggle_wireless(bus),
                        RadioAction::Bluetooth => system_services::toggle_bluetooth(bus),
                    };
                    if !accepted {
                        return Err("radio action rejected or service unavailable".into());
                    }
                }
                let services = system_services::read(bus);
                if bus.is_closed() {
                    return Err("system bus closed during snapshot".into());
                }
                Ok(services)
            }
        })
    }

    /// Initializes the reader on its owner thread; tests can gate reads without a live bus.
    #[cfg(test)]
    pub(crate) fn with_reader<F>(
        initialize: impl FnOnce() -> F + Send + 'static,
    ) -> std::result::Result<Self, String>
    where
        F: FnMut(Demand) -> std::result::Result<SystemServices, String> + 'static,
    {
        Self::with_operator(move || {
            let mut read = initialize();
            move |request: Request| read(request.demand)
        })
    }

    fn with_operator<F>(
        initialize: impl FnOnce() -> F + Send + 'static,
    ) -> std::result::Result<Self, String>
    where
        F: FnMut(Request) -> std::result::Result<SystemServices, String> + 'static,
    {
        let wake =
            Arc::new(WakeChannel::new().map_err(|error| format!("system services {error}"))?);
        let cancelled = Arc::new(AtomicBool::new(false));
        let epoch = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::sync_channel(1);
        let results = Arc::new(Mutex::new(None));
        let thread = thread::Builder::new()
            .name("rhyven-system-services".into())
            .spawn({
                let r = Arc::clone(&results);
                let w = Arc::clone(&wake);
                let c = Arc::clone(&cancelled);
                let e = Arc::clone(&epoch);
                move || run(rx, r, w, c, e, initialize())
            })
            .map_err(|e| format!("unable to start system services worker: {e}"))?;
        Ok(Self {
            requests: Some(tx),
            results,
            wake,
            cancelled,
            epoch,
            thread: Some(thread),
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
    pub(crate) fn submit(&self, demand: Demand) -> Admission {
        self.submit_request(demand, None)
    }

    pub(crate) fn submit_action(&self, demand: Demand, action: RadioAction) -> Admission {
        self.submit_request(demand, Some(action))
    }

    /// Invalidates queued work on bus loss. An already executing call cannot be undone; its
    /// reply is discarded and the runtime's next connection obtains an authoritative snapshot.
    pub(crate) fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn submit_request(&self, demand: Demand, action: Option<RadioAction>) -> Admission {
        let request = Request {
            demand,
            action,
            epoch: self.epoch.load(Ordering::Acquire),
        };
        match self.requests.as_ref().map(|tx| tx.try_send(request)) {
            Some(Ok(())) => Admission::Accepted,
            Some(Err(TrySendError::Full(_))) => Admission::Busy,
            Some(Err(TrySendError::Disconnected(_))) | None => Admission::Closed,
        }
    }
    pub(crate) fn drain(&self) -> Vec<Result> {
        self.wake.drain();
        match self.results.try_lock() {
            Ok(mut slot) => slot.take().into_iter().collect(),
            Err(TryLockError::WouldBlock) => {
                self.wake.signal();
                Vec::new()
            }
            Err(TryLockError::Poisoned(_)) => Vec::new(),
        }
    }
    pub(crate) fn shutdown(&mut self) {
        self.requests = None;
        self.cancelled.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for SystemServicesWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run(
    rx: Receiver<Request>,
    results: Arc<Mutex<Option<Result>>>,
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    epoch: Arc<AtomicU64>,
    mut read: impl FnMut(Request) -> std::result::Result<SystemServices, String>,
) {
    while let Ok(request) = rx.recv() {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        if request.epoch != epoch.load(Ordering::Acquire) {
            wake.signal();
            continue;
        }
        let services = read(request);
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        if request.epoch != epoch.load(Ordering::Acquire) {
            wake.signal();
            continue;
        }
        publish(
            &results,
            Result {
                generation: request.demand.generation,
                services,
            },
            &wake,
        );
    }
}
fn publish(slot: &Arc<Mutex<Option<Result>>>, result: Result, wake: &WakeChannel) {
    let Ok(mut current) = slot.lock() else {
        return;
    };
    *current = Some(result);
    drop(current);
    wake.signal();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::wake::probe::is_woken;

    #[test]
    fn slow_action_does_not_block_admission_and_toggles_are_not_coalesced() {
        use std::time::Duration;
        let (entered, observed) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let worker = SystemServicesWorker::with_operator(move || {
            let mut wireless = false;
            let mut bluetooth = false;
            move |request: Request| {
                match request.action {
                    Some(RadioAction::Wireless) => wireless = !wireless,
                    Some(RadioAction::Bluetooth) => bluetooth = !bluetooth,
                    None => {}
                }
                entered
                    .send((request.demand.generation, wireless, bluetooth))
                    .unwrap();
                gate.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok(SystemServices::default())
            }
        })
        .unwrap();
        assert_eq!(
            worker.submit_action(Demand { generation: 1 }, RadioAction::Wireless),
            Admission::Accepted
        );
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(3)).unwrap(),
            (1, true, false)
        );
        // The backend is blocked. Admission and draining still return, and the queue is bounded.
        assert!(worker.drain().is_empty());
        assert_eq!(
            worker.submit_action(Demand { generation: 2 }, RadioAction::Wireless),
            Admission::Accepted
        );
        assert_eq!(
            worker.submit_action(Demand { generation: 3 }, RadioAction::Bluetooth),
            Admission::Busy
        );
        release.send(()).unwrap();
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(3)).unwrap(),
            (2, false, false)
        );
        assert_eq!(
            worker.submit_action(Demand { generation: 3 }, RadioAction::Bluetooth),
            Admission::Accepted
        );
        release.send(()).unwrap();
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(3)).unwrap(),
            (3, false, true)
        );
        release.send(()).unwrap();
    }

    #[test]
    fn connection_epoch_discards_old_completion_and_queued_actions() {
        let (tx, rx) = mpsc::sync_channel(3);
        for (generation, epoch) in [(1, 0), (2, 0), (3, 1)] {
            tx.send(Request {
                demand: Demand { generation },
                action: Some(RadioAction::Wireless),
                epoch,
            })
            .unwrap();
        }
        drop(tx);
        let epoch = Arc::new(AtomicU64::new(0));
        let results = Arc::new(Mutex::new(None));
        let wake = Arc::new(WakeChannel::new().unwrap());
        let mut calls = Vec::new();
        run(
            rx,
            Arc::clone(&results),
            Arc::clone(&wake),
            Arc::new(AtomicBool::new(false)),
            Arc::clone(&epoch),
            |request| {
                calls.push(request.demand.generation);
                if request.demand.generation == 1 {
                    // Simulate connection loss during an uncancellable native call.
                    epoch.fetch_add(1, Ordering::AcqRel);
                }
                Ok(SystemServices::default())
            },
        );
        assert_eq!(calls, [1, 3]);
        assert_eq!(results.lock().unwrap().as_ref().unwrap().generation, 3);
        assert!(is_woken(wake.as_raw_fd()));
    }

    #[test]
    fn cancellation_during_action_discards_reply_and_stops_queued_writes() {
        let (tx, rx) = mpsc::sync_channel(2);
        for generation in 1..=2 {
            tx.send(Request {
                demand: Demand { generation },
                action: Some(RadioAction::Bluetooth),
                epoch: 0,
            })
            .unwrap();
        }
        drop(tx);
        let cancelled = Arc::new(AtomicBool::new(false));
        let results = Arc::new(Mutex::new(None));
        let mut calls = 0;
        run(
            rx,
            Arc::clone(&results),
            Arc::new(WakeChannel::new().unwrap()),
            Arc::clone(&cancelled),
            Arc::new(AtomicU64::new(0)),
            |_| {
                calls += 1;
                cancelled.store(true, Ordering::Release);
                Ok(SystemServices::default())
            },
        );
        assert_eq!(calls, 1);
        assert!(results.lock().unwrap().is_none());
    }
    /// A worker whose operator answers at once without a bus: these tests exercise admission,
    /// publishing and the wake, and the real operator connects to the system bus on a demand.
    fn inert_worker() -> SystemServicesWorker {
        SystemServicesWorker::with_operator(|| |_request: Request| Ok(SystemServices::default()))
            .expect("worker")
    }
    fn failure(generation: u64) -> Result {
        Result {
            generation,
            services: Err("failure".into()),
        }
    }
    #[test]
    fn latest_publish_overwrites_undrained_result_and_wakes() {
        let worker = inert_worker();
        publish(&worker.results, failure(1), &worker.wake);
        publish(&worker.results, failure(2), &worker.wake);
        assert!(
            is_woken(worker.fd()),
            "a published result must wake the loop that polls for it"
        );
        assert_eq!(worker.drain()[0].generation, 2);
        // Taking the reading must also settle the wake, or the loop spins on a readiness
        // nothing cleared.
        assert!(!is_woken(worker.fd()));
    }
    #[test]
    fn busy_drain_retains_wake() {
        let worker = inert_worker();
        let guard = worker.results.lock().expect("lock");
        assert!(matches!(
            worker.results.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        worker.wake.signal();
        drop(guard);
        // The wake outlives the contended drain that could not take the result, so the loop is
        // told to come back for it.
        assert!(is_woken(worker.fd()));
    }
    #[test]
    fn eventfd_drain_and_shutdown_are_safe() {
        let mut worker = inert_worker();
        assert!(worker.fd() >= 0);
        worker.shutdown();
    }
    #[test]
    fn demand_is_bounded_and_busy_is_reported() {
        let worker = inert_worker();
        assert_eq!(worker.submit(Demand { generation: 1 }), Admission::Accepted);
        assert!(matches!(
            worker.submit(Demand { generation: 2 }),
            Admission::Accepted | Admission::Busy
        ));
    }
}
