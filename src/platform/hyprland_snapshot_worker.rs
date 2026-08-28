//! Bounded off-thread Hyprland snapshot requests.

use super::hyprland_ipc::{self, SocketPaths};
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle, Thread};
use std::time::Duration;

const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;

unsafe extern "C" {
    fn eventfd(init: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotKind {
    Monitors,
    Full,
    Urgent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DispatchDemand {
    pub(crate) id: i32,
    pub(crate) connection_epoch: u64,
    pub(crate) paths: SocketPaths,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnapshotDemand {
    pub(crate) kind: SnapshotKind,
    pub(crate) epoch: u64,
    pub(crate) connection_epoch: u64,
    pub(crate) paths: SocketPaths,
    /// Client addresses from `urgent>>ADDRESS` events still waiting to be resolved to a
    /// workspace. Non-empty is what makes a demand fetch `j/clients` at all, and the addresses
    /// ride the demand — not runtime state — so a snapshot answers only for the events that
    /// asked for it.
    pub(crate) urgent_addresses: Vec<String>,
}

impl SnapshotDemand {
    pub(crate) fn monitors(epoch: u64) -> Self {
        Self {
            kind: SnapshotKind::Monitors,
            epoch,
            connection_epoch: 0,
            paths: SocketPaths {
                request: "".into(),
                event: "".into(),
            },
            urgent_addresses: Vec::new(),
        }
    }
    pub(crate) fn urgent(epoch: u64, address: String) -> Self {
        Self {
            kind: SnapshotKind::Urgent,
            epoch,
            connection_epoch: 0,
            paths: SocketPaths {
                request: "".into(),
                event: "".into(),
            },
            urgent_addresses: vec![address],
        }
    }
    pub(crate) fn full(epoch: u64) -> Self {
        Self {
            kind: SnapshotKind::Full,
            epoch,
            connection_epoch: 0,
            paths: SocketPaths {
                request: "".into(),
                event: "".into(),
            },
            urgent_addresses: Vec::new(),
        }
    }

    pub(crate) fn merge(&mut self, newer: Self) {
        if newer.kind == SnapshotKind::Full {
            self.kind = SnapshotKind::Full;
        }
        // A union, not a replacement: every urgent event coalesced into one snapshot must still
        // resolve, however many landed before the worker got to it.
        for address in newer.urgent_addresses {
            if !self.urgent_addresses.contains(&address) {
                self.urgent_addresses.push(address);
            }
        }
        self.epoch = self.epoch.max(newer.epoch);
        self.connection_epoch = self.connection_epoch.max(newer.connection_epoch);
        if newer.epoch >= self.epoch {
            self.paths = newer.paths;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HyprlandSnapshot {
    pub(crate) workspaces: Option<String>,
    pub(crate) monitors: Option<String>,
    pub(crate) clients: Option<String>,
    /// The addresses the demand carried, echoed back so the drain resolves this snapshot's
    /// `clients` against exactly the events that requested it — never against addresses that
    /// arrived after, or from a different connection epoch.
    pub(crate) urgent_addresses: Vec<String>,
    pub(crate) epoch: u64,
    pub(crate) connection_epoch: u64,
    /// What this snapshot was asked for, echoed back so a failed one can be re-asked as exactly
    /// itself rather than as a guess that reads more than it needs to.
    pub(crate) kind: SnapshotKind,
    pub(crate) failed: bool,
}

/// How long recovery waits after the worker first fails to start.
const RETRY_INITIAL: Duration = Duration::from_secs(1);

/// The ceiling that wait grows to, so a machine that cannot spare a thread or a descriptor
/// costs one attempt every half minute rather than a steady stream of failing ones.
const RETRY_MAX: Duration = Duration::from_secs(30);

/// Bounded backoff for the two ways this worker stops producing readings: a start that failed,
/// and a reading the compositor did not answer.
///
/// Creating the worker needs an eventfd and a thread, and both can fail for reasons that pass:
/// a descriptor ceiling reached while something else was opening files, a spawn refused under
/// memory pressure. A request can fail the same way, transiently. Either one, left alone,
/// strands the workspaces: the event stream stays connected, so nothing else re-asks.
pub(crate) struct HyprlandRetry {
    deadline: Option<Duration>,
    delay: Duration,
}

impl Default for HyprlandRetry {
    fn default() -> Self {
        Self {
            deadline: None,
            delay: RETRY_INITIAL,
        }
    }
}

impl HyprlandRetry {
    /// Arms the next attempt. The first failure after a healthy period sets the deadline; further
    /// failures while one is already armed leave it alone, so the wait cannot be reset to zero by
    /// a burst of attempts.
    pub(crate) fn failed(&mut self, now: Duration) {
        if self.deadline.is_none() {
            self.deadline = Some(now.saturating_add(self.delay));
            self.delay = self.delay.saturating_mul(2).min(RETRY_MAX);
        }
    }

    pub(crate) fn is_due(&self, now: Duration) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    /// How long until the next attempt, for the poll timeout to sleep no further than.
    pub(crate) fn remaining(&self, now: Duration) -> Option<Duration> {
        self.deadline.map(|deadline| deadline.saturating_sub(now))
    }

    pub(crate) fn cancel(&mut self) {
        self.deadline = None;
    }

    /// Forgets the accumulated delay as well as the deadline, so a worker that started and later
    /// fails again begins its next recovery from one second rather than from the old ceiling.
    pub(crate) fn healthy(&mut self) {
        *self = Self::default();
    }
}

struct RequestState {
    queued: Option<SnapshotDemand>,
    dispatch: Option<DispatchDemand>,
}
type Requester = Box<dyn Fn(&SocketPaths, &str) -> Option<String> + Send + 'static>;

pub(crate) struct HyprlandSnapshotWorker {
    state: Arc<Mutex<RequestState>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    parker: Thread,
    result: Arc<Mutex<VecDeque<HyprlandSnapshot>>>,
    thread: Option<JoinHandle<()>>,
}

impl HyprlandSnapshotWorker {
    pub(crate) fn new() -> Result<Self, String> {
        Self::with_requester(Box::new(|paths, command| {
            hyprland_ipc::request(paths, command)
        }))
    }

    #[cfg(test)]
    pub(crate) fn with_test_requester(requester: Requester) -> Result<Self, String> {
        Self::with_requester(requester)
    }

    fn with_requester(requester: Requester) -> Result<Self, String> {
        // SAFETY: eventfd takes no pointers and returns a newly owned descriptor.
        let fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // SAFETY: fd is a valid, uniquely owned descriptor returned by eventfd above.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let state = Arc::new(Mutex::new(RequestState {
            queued: None,
            dispatch: None,
        }));
        let cancelled = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(VecDeque::with_capacity(2)));
        let (parker_sender, parker_receiver) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("wayface-hyprland".into())
            .spawn({
                let state = Arc::clone(&state);
                let wake = Arc::clone(&wake);
                let cancelled = Arc::clone(&cancelled);
                let result = Arc::clone(&result);
                move || {
                    parker_sender
                        .send(thread::current().clone())
                        .expect("snapshot worker startup receiver must be available");
                    run(state, wake, cancelled, result, requester)
                }
            })
            .map_err(|error| error.to_string())?;
        let parker = parker_receiver
            .recv()
            .map_err(|_| "snapshot worker failed during startup".to_owned())?;
        Ok(Self {
            state,
            wake,
            cancelled,
            parker,
            result,
            thread: Some(thread),
        })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    pub(crate) fn submit(&self, demand: SnapshotDemand) -> bool {
        let Ok(mut state) = self.state.try_lock() else {
            // Admission must stay nonblocking, but a failed try_lock still needs to wake the
            // owner of the queued demand so it can retry after contention clears.
            signal(self.wake.as_raw_fd());
            return false;
        };
        match state.queued.as_mut() {
            Some(existing) => existing.merge(demand),
            None => state.queued = Some(demand),
        }
        drop(state);
        self.parker.unpark();
        true
    }

    /// Queues the latest workspace dispatch without sharing snapshot capacity.
    pub(crate) fn submit_dispatch(&self, demand: DispatchDemand) -> bool {
        let Ok(mut state) = self.state.try_lock() else {
            signal(self.wake.as_raw_fd());
            return false;
        };
        state.dispatch = Some(demand);
        drop(state);
        self.parker.unpark();
        true
    }

    pub(crate) fn drain(&self) -> Vec<HyprlandSnapshot> {
        consume(self.fd());
        self.result
            .try_lock()
            .map(|mut result| result.drain(..).collect())
            .unwrap_or_default()
    }

    pub(crate) fn shutdown(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.parker.unpark();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for HyprlandSnapshotWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run(
    state: Arc<Mutex<RequestState>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    result: Arc<Mutex<VecDeque<HyprlandSnapshot>>>,
    request: Requester,
) {
    // Alternate when both slots are ready so continuous clicks cannot starve snapshots.
    let mut prefer_dispatch = true;
    loop {
        let (dispatch, demand) = state.lock().ok().map_or((None, None), |mut state| {
            let both_ready = state.dispatch.is_some() && state.queued.is_some();
            if both_ready && prefer_dispatch {
                prefer_dispatch = false;
                (state.dispatch.take(), None)
            } else if both_ready {
                prefer_dispatch = true;
                (None, state.queued.take())
            } else if state.dispatch.is_some() {
                (state.dispatch.take(), None)
            } else {
                (None, state.queued.take())
            }
        });
        if let Some(dispatch) = dispatch {
            let command = format!("dispatch hl.dsp.focus({{ workspace = {} }})", dispatch.id);
            if request(&dispatch.paths, &command).is_none() {
                eprintln!(
                    "wayface: compositor rejected workspace dispatch {}",
                    dispatch.id
                );
            }
            continue;
        }
        let Some(demand) = demand else {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            thread::park();
            continue;
        };
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let monitors = (demand.kind != SnapshotKind::Urgent)
            .then(|| request(&demand.paths, "j/monitors"))
            .flatten();
        let workspaces = if demand.kind == SnapshotKind::Full {
            request(&demand.paths, "j/workspaces")
        } else {
            None
        };
        let clients = (!demand.urgent_addresses.is_empty())
            .then(|| request(&demand.paths, "j/clients"))
            .flatten();
        let snapshot = HyprlandSnapshot {
            workspaces,
            monitors,
            clients,
            urgent_addresses: demand.urgent_addresses,
            epoch: demand.epoch,
            connection_epoch: demand.connection_epoch,
            kind: demand.kind,
            failed: false,
        };
        let failed = (demand.kind != SnapshotKind::Urgent && snapshot.monitors.is_none())
            || (demand.kind == SnapshotKind::Full && snapshot.workspaces.is_none())
            || (!snapshot.urgent_addresses.is_empty() && snapshot.clients.is_none());
        publish(&result, HyprlandSnapshot { failed, ..snapshot });
        signal(wake.as_raw_fd());
    }
}

fn publish(slot: &Arc<Mutex<VecDeque<HyprlandSnapshot>>>, incoming: HyprlandSnapshot) {
    let Ok(mut slot) = slot.lock() else { return };
    if incoming.failed {
        if slot.iter().any(|old| !old.failed) {
            return;
        }
        if slot.len() == 2 {
            slot.pop_front();
        }
        slot.push_back(incoming);
        return;
    }
    if slot.len() == 4 {
        let evict = if incoming.clients.is_some() {
            slot.iter()
                .position(|old| old.workspaces.is_none())
                .unwrap_or(0)
        } else {
            0
        };
        slot.remove(evict);
    }
    slot.push_back(incoming);
}

fn signal(fd: RawFd) {
    let value = 1u64; // SAFETY: value is a valid 8-byte input and fd is this worker's eventfd.
    let _ = unsafe { write(fd, (&value as *const u64).cast(), 8) };
}
fn consume(fd: RawFd) {
    let mut value = 0u64;
    loop {
        // SAFETY: value is valid writable storage for the eventfd counter.
        if unsafe { read(fd, (&mut value as *mut u64).cast(), 8) } != 8 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_retry_backs_off_to_a_ceiling_and_starts_over_once_healthy() {
        let mut retry = HyprlandRetry::default();
        assert!(!retry.is_due(Duration::ZERO));
        assert_eq!(retry.remaining(Duration::ZERO), None);

        // Failing again while an attempt is already armed must not push the deadline out, or a
        // burst of attempts would starve the retry it is waiting for.
        retry.failed(Duration::ZERO);
        retry.failed(Duration::from_millis(500));
        assert_eq!(
            retry.remaining(Duration::ZERO),
            Some(Duration::from_secs(1))
        );
        assert!(!retry.is_due(Duration::from_millis(999)));
        assert!(retry.is_due(Duration::from_secs(1)));

        let mut now = Duration::ZERO;
        for delay in [2, 4, 8, 16, 30, 30].map(Duration::from_secs) {
            retry.cancel();
            retry.failed(now);
            assert_eq!(retry.remaining(now), Some(delay));
            now += delay;
        }

        // A worker that started clears both the deadline and the accumulated delay, so a later
        // failure recovers in a second rather than inheriting the ceiling.
        retry.healthy();
        assert_eq!(retry.remaining(now), None);
        retry.failed(now);
        assert_eq!(retry.remaining(now), Some(Duration::from_secs(1)));
    }
    #[test]
    fn demand_merge_preserves_full() {
        let mut demand = SnapshotDemand::monitors(1);
        demand.merge(SnapshotDemand::full(2));
        demand.merge(SnapshotDemand::monitors(3));
        assert_eq!(demand.kind, SnapshotKind::Full);
        assert_eq!(demand.epoch, 3);
    }

    #[test]
    fn demand_merge_unions_urgent_addresses() {
        // Two urgent events landing before the worker wakes coalesce into one demand, and both
        // must still resolve. A repeated address stays a single entry, and a structural merge
        // in between drops none of them.
        let mut demand = SnapshotDemand::urgent(1, "aaa".into());
        demand.merge(SnapshotDemand::full(2));
        demand.merge(SnapshotDemand::urgent(3, "bbb".into()));
        demand.merge(SnapshotDemand::urgent(4, "aaa".into()));
        assert_eq!(demand.kind, SnapshotKind::Full);
        assert_eq!(
            demand.urgent_addresses,
            vec!["aaa".to_owned(), "bbb".to_owned()]
        );
    }
    #[test]
    fn submit_wakes_worker_and_shutdown_joins() {
        let (commands, invoked) = mpsc::sync_channel(2);
        let mut worker =
            HyprlandSnapshotWorker::with_requester(Box::new(move |_paths, command| {
                commands.send(command.to_owned()).unwrap();
                Some(
                    if command == "j/monitors" {
                        "monitors"
                    } else {
                        "workspaces"
                    }
                    .into(),
                )
            }))
            .unwrap();

        while !worker.submit(SnapshotDemand::monitors(1)) {
            std::thread::yield_now();
        }
        assert_eq!(
            invoked
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            "j/monitors"
        );
        let mut result = None;
        for _ in 0..10_000 {
            if let Some(snapshot) = worker.drain().into_iter().next() {
                result = Some(snapshot);
                break;
            }
            std::thread::yield_now();
        }
        let result = result.expect("worker result should be delivered");
        assert_eq!(result.monitors.as_deref(), Some("monitors"));
        assert!(result.workspaces.is_none());
        worker.shutdown();
    }

    #[test]
    fn result_queue_preserves_snapshot_generations() {
        let slot = Arc::new(Mutex::new(VecDeque::new()));
        publish(
            &slot,
            HyprlandSnapshot {
                workspaces: Some("w".into()),
                monitors: Some("m1".into()),
                clients: None,
                urgent_addresses: Vec::new(),
                epoch: 1,
                kind: SnapshotKind::Full,
                connection_epoch: 1,
                failed: false,
            },
        );
        publish(
            &slot,
            HyprlandSnapshot {
                workspaces: None,
                monitors: Some("m2".into()),
                clients: None,
                urgent_addresses: Vec::new(),
                epoch: 2,
                kind: SnapshotKind::Monitors,
                connection_epoch: 1,
                failed: false,
            },
        );
        let result = slot.lock().unwrap().pop_front().unwrap();
        assert_eq!(result.workspaces.as_deref(), Some("w"));
        assert_eq!(result.monitors.as_deref(), Some("m1"));
        let result = slot.lock().unwrap().pop_front().unwrap();
        assert!(result.workspaces.is_none());
        assert_eq!(result.monitors.as_deref(), Some("m2"));
    }

    #[test]
    fn saturated_queue_keeps_full_topology_and_distinct_newer_results() {
        let slot = Arc::new(Mutex::new(VecDeque::new()));
        let snapshot = |epoch: u64,
                        workspaces: Option<&str>,
                        monitors: Option<&str>,
                        clients: Option<&str>| HyprlandSnapshot {
            workspaces: workspaces.map(str::to_owned),
            monitors: monitors.map(str::to_owned),
            clients: clients.map(str::to_owned),
            urgent_addresses: Vec::new(),
            epoch,
            kind: SnapshotKind::Full,
            connection_epoch: 2,
            failed: false,
        };
        publish(&slot, snapshot(1, Some("full"), Some("m1"), None));
        publish(&slot, snapshot(2, None, Some("m2"), None));
        publish(&slot, snapshot(3, None, Some("m3"), None));
        publish(&slot, snapshot(4, None, Some("m4"), None));
        publish(&slot, snapshot(5, None, None, Some("clients")));
        let results: Vec<_> = slot.lock().unwrap().iter().cloned().collect();

        assert!(
            results
                .iter()
                .any(|result| result.workspaces.as_deref() == Some("full"))
        );
        assert!(!results.iter().any(|result| result.epoch == 2));
        assert!(
            results.iter().any(|result| result.epoch == 3)
                && results.iter().any(|result| result.epoch == 4)
        );

        assert_eq!(
            results.last().and_then(|result| result.clients.as_deref()),
            Some("clients")
        );
    }

    #[test]
    fn dispatch_and_snapshot_both_run_with_dispatch_first_fairness() {
        let (commands, invoked) = mpsc::sync_channel(4);
        let worker = HyprlandSnapshotWorker::with_requester(Box::new(move |_, command| {
            commands.send(command.to_owned()).unwrap();
            Some("ok".into())
        }))
        .unwrap();
        let paths = SocketPaths {
            request: "request".into(),
            event: "event".into(),
        };
        {
            let mut state = worker.state.lock().unwrap();
            state.queued = Some(SnapshotDemand::full(1));
            state.dispatch = Some(DispatchDemand {
                id: 7,
                connection_epoch: 3,
                paths,
            });
        }
        worker.parker.unpark();
        assert_eq!(
            invoked
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            "dispatch hl.dsp.focus({ workspace = 7 })"
        );
        assert_eq!(
            invoked
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            "j/monitors"
        );
        assert_eq!(
            invoked
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            "j/workspaces"
        );
        let mut result = None;
        for _ in 0..10_000 {
            if let Some(snapshot) = worker.drain().into_iter().next() {
                result = Some(snapshot);
                break;
            }
            std::thread::yield_now();
        }
        assert!(result.is_some(), "snapshot result should be published");
    }

    #[test]
    fn dispatch_is_coalesced_and_does_not_publish_snapshot_results() {
        let (commands, invoked) = mpsc::sync_channel(3);
        // The worker is held inside a request while the two demands that must coalesce are
        // submitted, so the collapse is what the slot does rather than what the scheduler
        // happened to allow. Left to a race, a worker that woke between the two submits would
        // dispatch both — correctly, since the slot only ever holds the latest — and the test
        // would fail on machines that are simply quick enough, which is what it used to do.
        let (release, held) = mpsc::channel::<()>();
        let (entered, waiting) = mpsc::sync_channel::<()>(1);
        let worker = HyprlandSnapshotWorker::with_requester(Box::new(move |_, command| {
            // Only the first request waits: once the sender is dropped every later `recv` fails
            // straight away, so the worker is never held up again.
            let _ = entered.try_send(());
            held.recv().ok();
            commands.send(command.to_owned()).unwrap();
            Some("ok".into())
        }))
        .unwrap();
        let paths = SocketPaths {
            request: "request".into(),
            event: "event".into(),
        };
        // Admission is nonblocking and answers `false` on contention, which is a "try again",
        // not a failure — and the worker holds the state briefly each time round its loop.
        let submit = |id: i32| {
            for _ in 0..10_000 {
                if worker.submit_dispatch(DispatchDemand {
                    id,
                    connection_epoch: 4,
                    paths: paths.clone(),
                }) {
                    return;
                }
                std::thread::yield_now();
            }
            panic!("the worker never admitted dispatch {id}");
        };
        // One dispatch to occupy the worker…
        submit(9);
        waiting
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("the worker should reach the request it is held at");
        // …and the pair that has nowhere to go but the one slot while it is held there.
        submit(1);
        submit(2);
        release.send(()).unwrap();
        drop(release);

        assert_eq!(
            invoked
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            "dispatch hl.dsp.focus({ workspace = 9 })"
        );
        // The second demand overwrote the first in the slot, so only it is ever asked for.
        assert_eq!(
            invoked
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            "dispatch hl.dsp.focus({ workspace = 2 })"
        );
        assert!(
            invoked
                .recv_timeout(std::time::Duration::from_millis(50))
                .is_err(),
            "the coalesced demand should be the last thing dispatched"
        );
        assert!(worker.drain().is_empty());
    }

    #[test]
    fn busy_submit_signals_and_retry_runs_request_once() {
        let worker = HyprlandSnapshotWorker::with_requester(Box::new(|_, command| {
            assert_eq!(command, "j/clients");
            Some("clients".into())
        }))
        .unwrap();
        let guard = worker.state.lock().unwrap();
        assert!(!worker.submit(SnapshotDemand::urgent(7, "5c3287b0a690".into())));
        drop(guard);
        assert!(worker.submit(SnapshotDemand::urgent(7, "5c3287b0a690".into())));
        for _ in 0..10_000 {
            if let Some(result) = worker.drain().into_iter().next() {
                assert_eq!(result.clients.as_deref(), Some("clients"));
                assert_eq!(result.epoch, 7);
                return;
            }
            std::thread::yield_now();
        }
        panic!("retried urgent request was not delivered");
    }
}
