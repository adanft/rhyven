use crate::platform::dbusmenu;
use crate::platform::system_bus::SystemBus;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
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
pub(crate) enum Admission {
    Accepted,
    Full,
    Disconnected,
}

pub(crate) struct NavigationWorker {
    requests: Option<SyncSender<NavigationRequest>>,
    results: Arc<Mutex<Option<NavigationResult>>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl NavigationWorker {
    pub(crate) fn new(service: String, menu: String) -> Result<Self, String> {
        let fd = libc_eventfd();
        if fd < 0 {
            return Err(format!(
                "unable to create tray navigation eventfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<NavigationRequest>(1);
        let results = Arc::new(Mutex::new(None));
        let thread = thread::Builder::new()
            .name("wayface-tray-menu".into())
            .spawn({
                let results = Arc::clone(&results);
                let wake = Arc::clone(&wake);
                let cancelled = Arc::clone(&cancelled);
                move || {
                    let bus = SystemBus::connect_session();
                    while let Ok(request) = rx.recv() {
                        if cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        let entries: Result<Vec<dbusmenu::MenuEntry>, String> = bus
                            .as_ref()
                            .map(|bus| dbusmenu::entries(bus, &service, &menu, request.parent))
                            .ok_or_else(|| "session bus unavailable".to_owned());
                        if cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        publish(
                            &results,
                            NavigationResult {
                                generation: request.generation,
                                trail: request.trail,
                                entries,
                            },
                            wake.as_raw_fd(),
                        );
                    }
                }
            })
            .map_err(|e| format!("unable to start tray navigation worker: {e}"))?;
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
    pub(crate) fn submit(&self, request: NavigationRequest) -> Admission {
        match self.requests.as_ref().map(|tx| tx.try_send(request)) {
            Some(Ok(())) => Admission::Accepted,
            Some(Err(TrySendError::Full(_))) => Admission::Full,
            Some(Err(TrySendError::Disconnected(_))) | None => Admission::Disconnected,
        }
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
        self.requests = None;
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
fn publish(slot: &Arc<Mutex<Option<NavigationResult>>>, result: NavigationResult, fd: RawFd) {
    if let Ok(mut current) = slot.lock() {
        *current = Some(result);
        drop(current);
        signal(fd);
    }
}
fn libc_eventfd() -> RawFd {
    unsafe extern "C" {
        fn eventfd(initval: u32, flags: i32) -> i32;
    }
    unsafe { eventfd(0, 0x80000 | 0x800) }
}
fn signal(fd: RawFd) {
    let value = 1u64;
    unsafe {
        write(fd, (&value as *const u64).cast(), 8);
    }
}
fn consume(fd: RawFd) {
    let mut value = 0u64;
    while unsafe { read(fd, (&mut value as *mut u64).cast(), 8) } == 8 {}
}
unsafe extern "C" {
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buf: *const u8, count: usize) -> isize;
}
