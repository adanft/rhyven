use super::backlight::{self, Brightness};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle, Thread};
use std::time::Duration;
unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BacklightSnapshotDemand {
    pub(crate) generation: u64,
    pub(crate) worker_epoch: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BacklightSnapshotResult {
    pub(crate) demand: BacklightSnapshotDemand,
    pub(crate) brightness: Option<Brightness>,
}
pub(crate) struct BacklightWorkerRetry {
    deadline: Option<Duration>,
    delay: Duration,
}
impl Default for BacklightWorkerRetry {
    fn default() -> Self {
        Self {
            deadline: None,
            delay: Duration::from_secs(1),
        }
    }
}
impl BacklightWorkerRetry {
    pub(crate) fn failed(&mut self, now: Duration) {
        if self.deadline.is_none() {
            self.deadline = Some(now.saturating_add(self.delay));
            self.delay = self.delay.saturating_mul(2).min(Duration::from_secs(30));
        }
    }
    pub(crate) fn remaining(&self, now: Duration) -> Option<Duration> {
        self.deadline.map(|deadline| deadline.saturating_sub(now))
    }
    pub(crate) fn cancel(&mut self) {
        self.deadline = None;
    }
}
type Reader = Box<dyn Fn(BacklightSnapshotDemand) -> Option<Brightness> + Send>;
pub(crate) struct BacklightSnapshotWorker {
    demand: Arc<Mutex<Option<BacklightSnapshotDemand>>>,
    result: Arc<Mutex<Option<BacklightSnapshotResult>>>,
    wake: Arc<OwnedFd>,
    stopped: Arc<AtomicBool>,
    parker: Thread,
    thread: Option<JoinHandle<()>>,
}
impl BacklightSnapshotWorker {
    pub(crate) fn new() -> Result<Self, String> {
        Self::with_reader(Box::new(|_| backlight::read()))
    }
    #[cfg(test)]
    pub(crate) fn with_test_reader(reader: Reader) -> Result<Self, String> {
        Self::with_reader(reader)
    }
    fn with_reader(reader: Reader) -> Result<Self, String> {
        // SAFETY: eventfd has no pointer arguments and returns a newly owned descriptor.
        let fd = unsafe { eventfd(0, 0o2000000 | 0o4000) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("backlight worker eventfd unavailable: {error}"));
        }
        // SAFETY: fd was just created and is exclusively owned here.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let demand = Arc::new(Mutex::new(None));
        let result = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("wayface-backlight".into())
            .spawn({
                let demand = Arc::clone(&demand);
                let result = Arc::clone(&result);
                let wake = Arc::clone(&wake);
                let stopped = Arc::clone(&stopped);
                move || run(demand, result, wake, stopped, reader)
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
    pub(crate) fn submit(&self, demand: BacklightSnapshotDemand) -> bool {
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
    pub(crate) fn drain(&self) -> Option<BacklightSnapshotResult> {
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
        let brightness = reader(next);
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut result) = result.lock() {
            *result = Some(BacklightSnapshotResult {
                demand: next,
                brightness,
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
    fn slow_read_coalesces_demand_and_publishes_only_the_latest_snapshot() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        let worker = BacklightSnapshotWorker::with_reader(Box::new(move |demand| {
            entered_tx.send(demand.generation).expect("test receiver");
            if demand.generation != 2 {
                release_rx.recv().expect("release read");
            }
            None
        }))
        .expect("worker");
        let demand = |generation| BacklightSnapshotDemand {
            generation,
            worker_epoch: 7,
        };
        assert!(worker.submit(demand(1)));
        assert_eq!(entered_rx.recv().expect("first read"), 1);
        assert!(worker.submit(demand(2)));
        assert!(worker.submit(demand(3)));
        release_tx.send(()).expect("release read");
        assert_eq!(entered_rx.recv().expect("coalesced read"), 3);
        consume(worker.fd());
        release_tx.send(()).expect("release latest read");
        let mut fd = PollFd {
            fd: worker.fd(),
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: fd points to one live PollFd for this bounded wait.
        assert!(unsafe { poll(&mut fd, 1, 1_000) } > 0);
        assert_eq!(worker.drain().map(|result| result.demand), Some(demand(3)));
        assert!(worker.drain().is_none());
    }
    #[test]
    fn retry_delay_caps_at_thirty_seconds() {
        let (mut retry, mut now) = (BacklightWorkerRetry::default(), Duration::ZERO);
        for delay in [1, 2, 4, 8, 16, 30, 30].map(Duration::from_secs) {
            retry.failed(now);
            assert_eq!(retry.remaining(now), Some(delay));
            now += delay;
            retry.cancel();
        }
    }
}
