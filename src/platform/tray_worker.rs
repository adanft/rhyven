//! Bounded off-thread StatusNotifier snapshot reads.

use super::system_bus::SystemBus;
use super::tray::{self, TrayItem};
use super::wake::WakeChannel;
use std::os::fd::RawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};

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
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

type SnapshotReader = Box<dyn Fn(&TraySnapshotRequest) -> Result<Vec<TrayItem>, String> + Send>;

impl TrayWorker {
    pub(crate) fn new() -> Result<Self, String> {
        let wake = Arc::new(WakeChannel::new().map_err(|error| format!("tray worker {error}"))?);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(1);
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let thread_wake = Arc::clone(&wake);
        let thread_cancelled = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("rhyven-tray".into())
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
        self.wake.drain();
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
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    reader: Option<SnapshotReader>,
) {
    let mut bus: Option<SystemBus> = None;
    while let Ok(request) = requests.recv() {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let items = if let Some(reader) = reader.as_ref() {
            reader(&request)
        } else {
            read_connected_snapshot(
                &mut bus,
                SystemBus::connect_session_private,
                SystemBus::is_closed,
                |bus| match request.local_entries.as_deref() {
                    Some(entries) => tray::read_entries(bus, entries),
                    None => tray::read(bus),
                },
            )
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
            wake.signal();
        }
    }
}

/// One attempt per demand; signals and the resident's slow reconciliation schedule the next one.
/// Connection creation, reads and release all stay on the snapshot worker thread.
fn read_connected_snapshot<B>(
    bus: &mut Option<B>,
    connect: impl FnOnce() -> Option<B>,
    is_closed: impl Fn(&B) -> bool,
    read: impl FnOnce(&B) -> Vec<TrayItem>,
) -> Result<Vec<TrayItem>, String> {
    if bus.as_ref().is_some_and(&is_closed) {
        *bus = None;
    }
    if bus.is_none() {
        *bus = connect();
    }
    let connection = bus.as_ref().ok_or("session bus unavailable")?;
    // A newly acquired connection can already be closed. Do not retry within this demand.
    let items = if is_closed(connection) {
        Vec::new()
    } else {
        read(connection)
    };
    // Property absence remains ordinary, but losing the transport must not publish an empty
    // or partially read tray as authoritative. The next demand gets a fresh private connection.
    if is_closed(connection) {
        *bus = None;
        Err("session bus closed during tray snapshot".into())
    } else {
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::wake::probe::{is_woken, woken_within};
    use std::time::Duration;

    #[test]
    fn a_closed_connection_is_replaced_before_reading() {
        let mut bus = Some(true);
        let items = read_connected_snapshot(
            &mut bus,
            || Some(false),
            |closed| *closed,
            |closed| {
                assert!(!closed, "a closed transport must never be read");
                Vec::new()
            },
        );
        assert_eq!(items, Ok(Vec::new()));
        assert_eq!(bus, Some(false));
    }

    #[test]
    fn closure_during_a_read_is_not_an_empty_snapshot_and_retries_on_next_demand() {
        use std::cell::Cell;
        let mut bus = Some(Cell::new(false));
        let items = read_connected_snapshot(
            &mut bus,
            || panic!("healthy connection must be reused"),
            Cell::get,
            |closed| {
                closed.set(true);
                Vec::new()
            },
        );
        assert_eq!(items, Err("session bus closed during tray snapshot".into()));
        assert!(bus.is_none());
        assert_eq!(
            read_connected_snapshot(
                &mut bus,
                || Some(Cell::new(false)),
                Cell::get,
                |_| Vec::new()
            ),
            Ok(Vec::new())
        );
    }

    #[test]
    fn unavailable_connections_retry_only_once_per_demand() {
        use std::cell::Cell;
        let attempts = Cell::new(0);
        let mut bus = Some(true);
        for expected in 1..=2 {
            assert!(
                read_connected_snapshot(
                    &mut bus,
                    || {
                        attempts.set(attempts.get() + 1);
                        None
                    },
                    |closed| *closed,
                    |_| panic!("failed connections cannot be read"),
                )
                .is_err()
            );
            assert!(bus.is_none());
            assert_eq!(attempts.get(), expected);
        }
        assert_eq!(
            read_connected_snapshot(&mut bus, || Some(false), |closed| *closed, |_| Vec::new()),
            Ok(Vec::new())
        );
    }

    #[test]
    fn healthy_empty_snapshots_reuse_the_connection() {
        let mut bus = None;
        assert_eq!(
            read_connected_snapshot(&mut bus, || Some(false), |closed| *closed, |_| Vec::new()),
            Ok(Vec::new())
        );
        assert_eq!(
            read_connected_snapshot(
                &mut bus,
                || panic!("no reconnect while healthy"),
                |closed| *closed,
                |_| Vec::new(),
            ),
            Ok(Vec::new())
        );
    }

    #[test]
    fn a_connection_that_closes_during_setup_is_released_without_read_or_retry() {
        use std::rc::Rc;
        let retained = Rc::new(());
        let mut bus = None;
        assert!(
            read_connected_snapshot(
                &mut bus,
                || Some(Rc::clone(&retained)),
                |_| true,
                |_| panic!("closed setup must not read"),
            )
            .is_err()
        );
        assert!(bus.is_none());
        assert_eq!(Rc::strong_count(&retained), 1);
    }

    fn worker_with(reader: SnapshotReader) -> TrayWorker {
        let wake = Arc::new(WakeChannel::new().expect("wake channel"));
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

    /// The half of the contract a returned snapshot cannot show.
    ///
    /// `drain` clears the wake and collects the results in one call, so a test that checks only
    /// what came back passes just as well when the descriptor the loop watches is never touched.
    /// A loop that is never woken shows a tray frozen at whatever it last drew; one that is never
    /// settled spins on a wake nothing cleared.
    #[test]
    fn a_published_snapshot_wakes_the_loop_and_draining_settles_it() {
        let worker = worker_with(Box::new(|_| Ok(Vec::new())));
        assert!(!is_woken(worker.fd()), "nothing has been published yet");
        assert!(worker.submit(TraySnapshotRequest {
            generation: 7,
            local_entries: None,
        }));
        assert!(
            woken_within(worker.fd(), Duration::from_secs(2)),
            "a published snapshot must wake the loop that polls for it"
        );
        assert_eq!(worker.drain()[0].generation, 7);
        assert!(
            !is_woken(worker.fd()),
            "a drained wake must stop waking the loop"
        );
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
