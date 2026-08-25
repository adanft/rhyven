use crate::platform::dbusmenu;
use crate::platform::system_bus::SystemBus;
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NavigationRequest {
    pub generation: u64,
    pub parent: i32,
    pub trail: Vec<i32>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NavigationResult {
    pub generation: u64,
    pub trail: Vec<i32>,
    pub entries: Result<Vec<dbusmenu::MenuEntry>, String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActivationRequest {
    pub id: i32,
    pub timestamp: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    Accepted,
    Full,
    Disconnected,
}

const ACTIVATION_CAPACITY: usize = 4;
struct Queues {
    navigation: Option<NavigationRequest>,
    activations: VecDeque<ActivationRequest>,
    stopping: bool,
}

pub(crate) struct NavigationWorker {
    state: Arc<(Mutex<Queues>, Condvar)>,
    results: Arc<Mutex<Option<NavigationResult>>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl NavigationWorker {
    pub(crate) fn new(service: String, menu: String) -> Result<Self, String> {
        let fd = unsafe { eventfd(0, 0x80000 | 0x800) };
        if fd < 0 {
            return Err(format!(
                "unable to create tray navigation eventfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let state = Arc::new((
            Mutex::new(Queues {
                navigation: None,
                activations: VecDeque::with_capacity(ACTIVATION_CAPACITY),
                stopping: false,
            }),
            Condvar::new(),
        ));
        let results = Arc::new(Mutex::new(None));
        let cancelled = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("wayface-tray-menu".into())
            .spawn({
                let state = Arc::clone(&state);
                let results = Arc::clone(&results);
                let wake = Arc::clone(&wake);
                let cancelled = Arc::clone(&cancelled);
                move || run(state, results, wake, cancelled, service, menu)
            })
            .map_err(|e| format!("unable to start tray navigation worker: {e}"))?;
        Ok(Self {
            state,
            results,
            wake,
            cancelled,
            thread: Some(thread),
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
    pub(crate) fn submit(&self, request: NavigationRequest) -> Admission {
        let (lock, notify) = &*self.state;
        let Ok(mut q) = lock.try_lock() else {
            // A contended admission is retryable; wake the event source for another flush.
            signal(self.fd());
            return Admission::Full;
        };
        if q.stopping {
            return Admission::Disconnected;
        }
        q.navigation = Some(request);
        notify.notify_one();
        Admission::Accepted
    }
    pub(crate) fn activate(&self, request: ActivationRequest) -> Admission {
        let (lock, notify) = &*self.state;
        let Ok(mut q) = lock.try_lock() else {
            // A contended admission is retryable; wake the event source for another flush.
            signal(self.fd());
            return Admission::Full;
        };
        if q.stopping {
            return Admission::Disconnected;
        }
        if q.activations.len() >= ACTIVATION_CAPACITY {
            return Admission::Full;
        }
        q.activations.push_back(request);
        notify.notify_one();
        Admission::Accepted
    }
    pub(crate) fn drain(&self) -> Vec<NavigationResult> {
        consume(self.fd());
        self.results
            .try_lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .into_iter()
            .collect()
    }
    pub(crate) fn shutdown(&mut self) {
        if let Ok(mut q) = self.state.0.lock() {
            q.stopping = true;
            q.navigation = None;
            self.state.1.notify_one();
        }
        self.cancelled.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for NavigationWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run(
    state: Arc<(Mutex<Queues>, Condvar)>,
    results: Arc<Mutex<Option<NavigationResult>>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    service: String,
    menu: String,
) {
    let bus = SystemBus::connect_session();
    loop {
        let work = {
            let (lock, wait) = &*state;
            let mut q = lock.lock().unwrap();
            loop {
                if let Some(a) = q.activations.pop_front() {
                    break Some(Work::Activation(a));
                }
                if let Some(n) = q.navigation.take() {
                    break Some(Work::Navigation(n));
                }
                if q.stopping {
                    break None;
                }
                q = wait.wait(q).unwrap();
            }
        };
        let Some(work) = work else { break };
        match work {
            Work::Activation(a) => {
                if let Some(bus) = bus.as_ref() {
                    dbusmenu::click(bus, &service, &menu, a.id, a.timestamp);
                }
                signal(wake.as_raw_fd());
            }
            Work::Navigation(r) => {
                let entries = bus
                    .as_ref()
                    .map(|b| dbusmenu::entries(b, &service, &menu, r.parent))
                    .ok_or_else(|| "session bus unavailable".to_owned());
                if !cancelled.load(Ordering::Acquire)
                    && let Ok(mut slot) = results.lock()
                {
                    *slot = Some(NavigationResult {
                        generation: r.generation,
                        trail: r.trail,
                        entries,
                    });
                    signal(wake.as_raw_fd());
                }
            }
        }
    }
}
enum Work {
    Navigation(NavigationRequest),
    Activation(ActivationRequest),
}
fn signal(fd: RawFd) {
    let value = 1u64;
    let _ = unsafe { write(fd, (&value as *const u64).cast(), 8) };
}
fn consume(fd: RawFd) {
    let mut value = 0u64;
    while unsafe { read(fd, (&mut value as *mut u64).cast(), 8) } == 8 {}
}
unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buf: *const u8, count: usize) -> isize;
}
