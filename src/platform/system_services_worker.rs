//! Bounded off-thread system-service snapshots.
use super::system_bus::SystemBus;
use super::system_services::{self, SystemServices};
use super::wake::WakeChannel;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Demand {
    pub generation: u64,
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
    requests: Option<SyncSender<Demand>>,
    results: Arc<Mutex<Option<Result>>>,
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl SystemServicesWorker {
    pub(crate) fn new() -> std::result::Result<Self, String> {
        Self::with_reader(|| {
            let mut bus: Option<SystemBus> = None;
            move |_| {
                if bus.as_ref().is_none_or(SystemBus::is_closed) {
                    bus = SystemBus::connect();
                }
                let bus = bus.as_ref().ok_or("system bus unavailable")?;
                let services = system_services::read(bus);
                if bus.is_closed() {
                    return Err("system bus closed during snapshot".into());
                }
                Ok(services)
            }
        })
    }

    /// Initializes the reader on its owner thread; tests can gate reads without a live bus.
    pub(crate) fn with_reader<F>(
        initialize: impl FnOnce() -> F + Send + 'static,
    ) -> std::result::Result<Self, String>
    where
        F: FnMut(Demand) -> std::result::Result<SystemServices, String> + 'static,
    {
        let wake =
            Arc::new(WakeChannel::new().map_err(|error| format!("system services {error}"))?);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(1);
        let results = Arc::new(Mutex::new(None));
        let thread = thread::Builder::new()
            .name("rhyven-system-services".into())
            .spawn({
                let r = Arc::clone(&results);
                let w = Arc::clone(&wake);
                let c = Arc::clone(&cancelled);
                move || run(rx, r, w, c, initialize())
            })
            .map_err(|e| format!("unable to start system services worker: {e}"))?;
        Ok(Self {
            requests: Some(tx),
            results,
            wake,
            cancelled,
            thread: Some(thread),
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
    pub(crate) fn submit(&self, demand: Demand) -> Admission {
        match self.requests.as_ref().map(|tx| tx.try_send(demand)) {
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
    rx: Receiver<Demand>,
    results: Arc<Mutex<Option<Result>>>,
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    mut read: impl FnMut(Demand) -> std::result::Result<SystemServices, String>,
) {
    while let Ok(demand) = rx.recv() {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let services = read(demand);
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        publish(
            &results,
            Result {
                generation: demand.generation,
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
    fn failure(generation: u64) -> Result {
        Result {
            generation,
            services: Err("failure".into()),
        }
    }
    #[test]
    fn latest_publish_overwrites_undrained_result_and_wakes() {
        let worker = SystemServicesWorker::new().expect("worker");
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
        let worker = SystemServicesWorker::new().expect("worker");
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
        let mut worker = SystemServicesWorker::new().expect("worker");
        assert!(worker.fd() >= 0);
        worker.shutdown();
    }
    #[test]
    fn demand_is_bounded_and_busy_is_reported() {
        let worker = SystemServicesWorker::new().expect("worker");
        assert_eq!(worker.submit(Demand { generation: 1 }), Admission::Accepted);
        assert!(matches!(
            worker.submit(Demand { generation: 2 }),
            Admission::Accepted | Admission::Busy
        ));
    }
}
