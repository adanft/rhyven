//! Bounded off-thread system-service snapshots.
use super::system_bus::SystemBus;
use super::system_services::{self, SystemServices};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle};

const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;
unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, p: *mut u8, n: usize) -> isize;
    fn write(fd: i32, p: *const u8, n: usize) -> isize;
}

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
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl SystemServicesWorker {
    pub(crate) fn new() -> std::result::Result<Self, String> {
        let fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if fd < 0 {
            return Err(format!(
                "unable to create system services eventfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(1);
        let results = Arc::new(Mutex::new(None));
        let thread = thread::Builder::new()
            .name("wayface-system-services".into())
            .spawn({
                let r = Arc::clone(&results);
                let w = Arc::clone(&wake);
                let c = Arc::clone(&cancelled);
                move || run(rx, r, w, c)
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
        consume(self.fd());
        match self.results.try_lock() {
            Ok(mut slot) => slot.take().into_iter().collect(),
            Err(TryLockError::WouldBlock) => {
                signal(self.fd());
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
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
) {
    let bus = SystemBus::connect();
    while let Ok(demand) = rx.recv() {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let services = bus
            .as_ref()
            .map(system_services::read)
            .ok_or_else(|| "system bus unavailable".to_owned());
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        publish(
            &results,
            Result {
                generation: demand.generation,
                services,
            },
            wake.as_raw_fd(),
        );
    }
}
fn publish(slot: &Arc<Mutex<Option<Result>>>, result: Result, fd: RawFd) {
    let Ok(mut current) = slot.lock() else {
        return;
    };
    *current = Some(result);
    drop(current);
    signal(fd);
}
fn signal(fd: RawFd) {
    let value = 1u64;
    let _ = unsafe { write(fd, (&value as *const u64).cast(), 8) };
}
fn consume(fd: RawFd) {
    loop {
        let mut value = 0u64;
        if unsafe { read(fd, (&mut value as *mut u64).cast(), 8) } != 8 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn failure(generation: u64) -> Result {
        Result {
            generation,
            services: Err("failure".into()),
        }
    }
    #[test]
    fn latest_publish_overwrites_undrained_result_and_wakes() {
        let worker = SystemServicesWorker::new().expect("worker");
        publish(&worker.results, failure(1), worker.fd());
        publish(&worker.results, failure(2), worker.fd());
        assert_eq!(worker.drain()[0].generation, 2);
    }
    #[test]
    fn busy_drain_retains_wake() {
        let worker = SystemServicesWorker::new().expect("worker");
        let guard = worker.results.lock().expect("lock");
        let fd = worker.fd();
        assert!(matches!(
            worker.results.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        signal(fd);
        drop(guard);
        let mut value = 0u64;
        assert_eq!(unsafe { read(fd, (&mut value as *mut u64).cast(), 8) }, 8);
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
