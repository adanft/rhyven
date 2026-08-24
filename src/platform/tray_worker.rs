//! Bounded off-thread StatusNotifier snapshot reads.

use super::system_bus::SystemBus;
use super::tray::{self, TrayItem};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};

const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;

unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TraySnapshotRequest {
    pub generation: u64,
    pub local_entries: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TraySnapshotResult {
    pub generation: u64,
    pub items: Result<Vec<TrayItem>, String>,
}

pub(crate) struct TrayWorker {
    requests: Option<SyncSender<TraySnapshotRequest>>,
    results: Option<Receiver<TraySnapshotResult>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

type SnapshotReader = Box<dyn Fn(&TraySnapshotRequest) -> Result<Vec<TrayItem>, String> + Send>;

impl TrayWorker {
    pub(crate) fn new() -> Result<Self, String> {
        // SAFETY: eventfd has no pointer arguments and returns a newly owned descriptor.
        let fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if fd < 0 {
            return Err(format!(
                "unable to create tray worker eventfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: fd is newly returned and exclusively owned here.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(1);
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let thread_wake = Arc::clone(&wake);
        let thread_cancelled = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("wayface-tray".into())
            .spawn(move || {
                run(rx, result_tx, thread_wake, thread_cancelled, None);
            })
            .map_err(|error| format!("unable to start tray worker: {error}"))?;
        Ok(Self {
            requests: Some(tx),
            results: Some(result_rx),
            wake,
            cancelled,
            thread: Some(thread),
        })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    pub(crate) fn submit(&self, request: TraySnapshotRequest) -> bool {
        match self.requests.as_ref().map(|tx| tx.try_send(request)) {
            Some(Ok(())) => true,
            Some(Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_))) | None => false,
        }
    }

    pub(crate) fn drain(&self) -> Vec<TraySnapshotResult> {
        consume(self.fd());
        let Some(results) = &self.results else {
            return Vec::new();
        };
        let mut output = Vec::new();
        loop {
            match results.try_recv() {
                Ok(value) => output.push(value),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return output,
            }
        }
    }

    /// Shutdown is only performed by Drop/teardown. Joining may wait for the bounded current
    /// D-Bus call; poll and callback processing never joins or waits for the worker.
    pub(crate) fn shutdown(&mut self) {
        self.requests = None;
        self.cancelled.store(true, Ordering::Release);
        self.results = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for TrayWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run(
    requests: Receiver<TraySnapshotRequest>,
    results: SyncSender<TraySnapshotResult>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    reader: Option<SnapshotReader>,
) {
    let bus = if reader.is_some() {
        None
    } else {
        SystemBus::connect_session()
    };
    while let Ok(request) = requests.recv() {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let items = if let Some(reader) = reader.as_ref() {
            reader(&request)
        } else {
            match bus.as_ref() {
                Some(bus) => Ok(match request.local_entries {
                    Some(entries) => tray::read_entries(bus, &entries),
                    None => tray::read(bus),
                }),
                None => Err("session bus unavailable".into()),
            }
        };
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        if results
            .try_send(TraySnapshotResult {
                generation: request.generation,
                items,
            })
            .is_ok()
        {
            signal(wake.as_raw_fd());
        }
    }
}

fn signal(fd: RawFd) {
    let value = 1u64;
    let _ = unsafe { write(fd, (&value as *const u64).cast(), 8) };
}
fn consume(fd: RawFd) {
    let mut value = 0u64;
    while unsafe { read(fd, (&mut value as *mut u64).cast(), 8) } == 8 {}
}

#[cfg(test)]
mod tests {
    use super::*;
    fn worker_with(reader: SnapshotReader) -> TrayWorker {
        let fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(1);
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let thread_wake = Arc::clone(&wake);
        let thread_cancelled = Arc::clone(&cancelled);
        let thread =
            thread::spawn(move || run(rx, result_tx, thread_wake, thread_cancelled, Some(reader)));
        TrayWorker {
            requests: Some(tx),
            results: Some(result_rx),
            wake,
            cancelled,
            thread: Some(thread),
        }
    }

    #[test]
    fn blocked_reader_keeps_submit_nonblocking_and_completes_after_release() {
        let entered = Arc::new(std::sync::Barrier::new(2));
        let release = Arc::new(std::sync::Barrier::new(2));
        let reader_entered = Arc::clone(&entered);
        let reader_release = Arc::clone(&release);
        let first = Arc::new(AtomicBool::new(true));
        let reader_first = Arc::clone(&first);
        let worker = worker_with(Box::new(move |_| {
            if reader_first.swap(false, Ordering::AcqRel) {
                reader_entered.wait();
                reader_release.wait();
            }
            Ok(Vec::new())
        }));
        assert!(worker.submit(TraySnapshotRequest {
            generation: 1,
            local_entries: None
        }));
        entered.wait();
        assert!(worker.submit(TraySnapshotRequest {
            generation: 2,
            local_entries: None
        }));
        assert!(!worker.submit(TraySnapshotRequest {
            generation: 3,
            local_entries: None
        }));
        release.wait();
        let result = worker.results.as_ref().unwrap().recv().unwrap();
        assert_eq!(result.generation, 1);
        assert!(result.items.is_ok());
    }

    #[test]
    fn reader_error_is_bounded_and_feature_local() {
        let worker = worker_with(Box::new(|_| Err("fake failure".into())));
        assert!(worker.submit(TraySnapshotRequest {
            generation: 3,
            local_entries: None
        }));
        let result = worker.results.as_ref().unwrap().recv().unwrap();
        assert_eq!(result.items, Err("fake failure".into()));
        assert!(worker.submit(TraySnapshotRequest {
            generation: 4,
            local_entries: None
        }));
    }

    #[test]
    fn blocked_receive_tears_down_by_joining_worker() {
        let worker = worker_with(Box::new(|_| Ok(Vec::new())));
        drop(worker);
    }

    #[test]
    fn request_is_owned_and_generation_is_preserved() {
        let request = TraySnapshotRequest {
            generation: 7,
            local_entries: Some(vec!["org.example/item".into()]),
        };
        assert_eq!(request.generation, 7);
        assert_eq!(
            request.local_entries.as_deref(),
            Some(["org.example/item".to_string()].as_slice())
        );
    }
}
