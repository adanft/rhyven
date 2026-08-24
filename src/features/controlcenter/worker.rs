use super::runtime::ControlCenterSnapshot;
use crate::platform::system_bus::SystemBus;
use crate::platform::{audio, backlight, bluetooth, network_devices, system_services, wifi};
use std::os::fd::RawFd;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buf: *const u8, count: usize) -> isize;
    fn close(fd: i32) -> i32;
}
const EFD_CLOEXEC: i32 = 0x80000;
const EFD_NONBLOCK: i32 = 0x800;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RefreshAdmission {
    Accepted,
    Coalesced,
    Busy,
}

#[derive(Default)]
struct Mailbox {
    demand: bool,
    result: Option<(u64, ControlCenterSnapshot)>,
    stopping: bool,
}

pub(crate) struct RefreshWorker {
    wake: RawFd,
    state: Arc<(Mutex<Mailbox>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

fn admit(mailbox: &mut Mailbox) -> RefreshAdmission {
    if mailbox.stopping {
        return RefreshAdmission::Busy;
    }
    if mailbox.demand {
        return RefreshAdmission::Coalesced;
    }
    mailbox.demand = true;
    RefreshAdmission::Accepted
}

fn publish<T>(slot: &mut Option<(u64, T)>, generation: u64, value: T) {
    if slot
        .as_ref()
        .is_none_or(|(current, _)| generation > *current)
    {
        *slot = Some((generation, value));
    }
}

impl RefreshWorker {
    pub(crate) fn new() -> Option<Self> {
        let wake = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if wake < 0 {
            return None;
        }
        let state = Arc::new((Mutex::new(Mailbox::default()), Condvar::new()));
        let worker_state = Arc::clone(&state);
        let thread = thread::Builder::new()
            .name("control-center-refresh".into())
            .spawn(move || {
                let (lock, signal) = &*worker_state;
                let mut generation: u64 = 0;
                loop {
                    let mut mailbox = lock.lock().expect("control center worker mailbox");
                    while !mailbox.demand && !mailbox.stopping {
                        mailbox = signal.wait(mailbox).expect("control center worker wait");
                    }
                    if mailbox.stopping {
                        break;
                    }
                    mailbox.demand = false;
                    drop(mailbox);
                    let snapshot = read_snapshot();
                    generation = generation.wrapping_add(1);
                    let mut mailbox = lock.lock().expect("control center worker mailbox");
                    publish(&mut mailbox.result, generation, snapshot);
                    drop(mailbox);
                    let value = 1u64.to_ne_bytes();
                    let _ = unsafe { write(wake, value.as_ptr(), value.len()) };
                }
            })
            .ok()?;
        Some(Self {
            wake,
            state,
            thread: Some(thread),
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.wake
    }
    pub(crate) fn submit(&self) -> RefreshAdmission {
        let (lock, signal) = &*self.state;
        let Ok(mut mailbox) = lock.try_lock() else {
            self.signal_event();
            return RefreshAdmission::Busy;
        };
        let admission = admit(&mut mailbox);
        if admission == RefreshAdmission::Accepted {
            signal.notify_one();
        }
        admission
    }
    pub(crate) fn drain_event(&self) {
        let mut bytes = [0u8; 8];
        while unsafe { read(self.wake, bytes.as_mut_ptr(), bytes.len()) } > 0 {}
    }
    pub(crate) fn take(&self) -> Option<(u64, ControlCenterSnapshot)> {
        let Ok(mut mailbox) = self.state.0.try_lock() else {
            self.signal_event();
            return None;
        };
        mailbox.result.take()
    }
    fn signal_event(&self) {
        let value = 1u64.to_ne_bytes();
        let _ = unsafe { write(self.wake, value.as_ptr(), value.len()) };
    }
}

impl Drop for RefreshWorker {
    fn drop(&mut self) {
        let (lock, signal) = &*self.state;
        let mut mailbox = lock.lock().expect("control center worker mailbox");
        mailbox.stopping = true;
        mailbox.demand = false;
        signal.notify_one();
        drop(mailbox);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        unsafe {
            close(self.wake);
        }
    }
}

fn read_snapshot() -> ControlCenterSnapshot {
    let bus = SystemBus::connect();
    let (services, networks, adapters, bluetooth_adapter, wired_profiles) = match bus.as_ref() {
        Some(bus) => (
            system_services::read(bus),
            wifi::networks(bus),
            network_devices::devices(bus),
            bluetooth::adapter(bus),
            network_devices::profiles(bus),
        ),
        None => (Default::default(), Vec::new(), Vec::new(), None, Vec::new()),
    };
    ControlCenterSnapshot {
        bus_available: bus.is_some(),
        audio: audio::query(),
        outputs: audio::devices(audio::Direction::Output),
        inputs: audio::devices(audio::Direction::Input),
        streams: audio::streams(),
        networks,
        adapters,
        bluetooth_adapter,
        wired_profiles,
        bluetooth_devices: bluetooth::devices(),
        brightness: backlight::read(),
        services,
        uptime: crate::platform::system_stats::uptime(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mailbox_admission_coalesces_pending_demand() {
        let mut m = Mailbox::default();
        assert_eq!(admit(&mut m), RefreshAdmission::Accepted);
        assert_eq!(admit(&mut m), RefreshAdmission::Coalesced);
    }
    #[test]
    fn busy_submit_wakes_event_loop_and_retries_after_contention() {
        let w = RefreshWorker::new().expect("worker starts");
        let g = w.state.0.lock().expect("mailbox lock");
        assert_eq!(w.submit(), RefreshAdmission::Busy);
        let mut b = [0u8; 8];
        assert_eq!(unsafe { read(w.fd(), b.as_mut_ptr(), b.len()) }, 8);
        drop(g);
        assert_eq!(w.submit(), RefreshAdmission::Accepted);
    }
    #[test]
    fn publish_keeps_only_latest_generation() {
        let mut s = None;
        publish(&mut s, 1, "gen1");
        publish(&mut s, 2, "gen2");
        publish(&mut s, 1, "stale");
        assert_eq!(s, Some((2, "gen2")));
    }
}
