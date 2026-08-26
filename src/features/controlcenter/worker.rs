use super::model::ControlIntent;
use super::runtime::ControlCenterSnapshot;
use crate::platform::system_bus::SystemBus;
use crate::platform::wifi::JoinOutcome;
use crate::platform::{audio, backlight, bluetooth, network_devices, system_services, wifi};
use std::collections::VecDeque;
use std::os::fd::RawFd;
#[cfg(test)]
use std::sync::mpsc::SyncSender;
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

const ACTION_CAPACITY: usize = 32;
const ACTION_BATCH: usize = 8;

#[derive(Clone)]
pub(crate) enum WorkerAction {
    Intent(ControlIntent),
    SliderDraft(ControlIntent),
    SliderRelease(ControlIntent),
    JoinSecret {
        ssid: String,
        password: String,
    },
    JoinEnterprise {
        ssid: String,
        identity: String,
        password: String,
    },
}

/// What one join reported, and which network it was about.
///
/// The network is named so that a question the user abandoned and reopened somewhere else cannot
/// be answered by the attempt before it. Nothing else travels: the outcome is a variant, and the
/// key that was sent is not in this struct because it is not in any value on this path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JoinReport {
    pub ssid: String,
    pub outcome: JoinOutcome,
}

#[derive(Default)]
struct Mailbox {
    demand: bool,
    actions: VecDeque<WorkerAction>,
    result: Option<(u64, ControlCenterSnapshot)>,
    /// What the last join reported, waiting to be collected.
    ///
    /// Its own slot rather than a field of `result`, because that slot coalesces: a newer reading
    /// supersedes an older one, and an answer somebody is holding a modal open for must not be
    /// dropped by a refresh that happened to finish after it. Same mutex and same wake, so it is
    /// one path back and not a second channel.
    join: Option<JoinReport>,
    stopping: bool,
}

pub(crate) struct RefreshWorker {
    wake: RawFd,
    state: Arc<(Mutex<Mailbox>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    #[cfg(test)]
    observer: Option<Arc<dyn Fn() + Send + Sync>>,
}

fn queue_action(mailbox: &mut Mailbox, action: WorkerAction) -> RefreshAdmission {
    if mailbox.stopping {
        return RefreshAdmission::Busy;
    }

    match &action {
        WorkerAction::SliderDraft(_) => {
            if let Some(index) = mailbox.actions.iter().rposition(|existing| {
                matches!(existing, WorkerAction::SliderDraft(_)) && same_resource(existing, &action)
            }) {
                mailbox.actions[index] = action;
                return RefreshAdmission::Coalesced;
            }
        }
        WorkerAction::Intent(_) => {
            if let Some(index) = mailbox.actions.iter().rposition(|existing| {
                same_resource(existing, &action)
                    && !matches!(existing, WorkerAction::SliderRelease(_))
            }) {
                mailbox.actions[index] = action;
                return RefreshAdmission::Coalesced;
            }
        }
        _ => {}
    }

    if mailbox.actions.len() >= ACTION_CAPACITY {
        return RefreshAdmission::Busy;
    }
    mailbox.actions.push_back(action);
    RefreshAdmission::Accepted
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
        #[cfg(test)]
        {
            Self::new_inner(None, Arc::new(read_snapshot))
        }
        #[cfg(not(test))]
        Self::new_inner(None, ())
    }

    #[cfg(test)]
    pub(crate) fn new_with_observer(
        observer: SyncSender<String>,
        reader: impl Fn() -> ControlCenterSnapshot + Send + Sync + 'static,
    ) -> Option<Self> {
        Self::new_inner(
            Some(Arc::new(move || {
                for write in crate::platform::machine_writes::taken() {
                    let _ = observer.send(write);
                }
            })),
            Arc::new(reader),
        )
    }

    fn new_inner(
        #[cfg(test)] observer: Option<Arc<dyn Fn() + Send + Sync>>,
        #[cfg(not(test))] _observer: Option<()>,
        #[cfg(test)] reader: Arc<dyn Fn() -> ControlCenterSnapshot + Send + Sync>,
        #[cfg(not(test))] _reader: (),
    ) -> Option<Self> {
        let wake = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if wake < 0 {
            return None;
        }
        let state = Arc::new((Mutex::new(Mailbox::default()), Condvar::new()));
        let worker_state = Arc::clone(&state);
        #[cfg(test)]
        let worker_observer = observer.clone();
        #[cfg(test)]
        let worker_reader = Arc::clone(&reader);
        let thread = thread::Builder::new()
            .name("control-center-refresh".into())
            .spawn(move || {
                let (lock, signal) = &*worker_state;
                let mut generation: u64 = 0;
                loop {
                    let mut mailbox = lock.lock().expect("control center worker mailbox");
                    while mailbox.actions.is_empty() && !mailbox.demand && !mailbox.stopping {
                        mailbox = signal.wait(mailbox).expect("control center worker wait");
                    }
                    if mailbox.stopping {
                        break;
                    }
                    mailbox.demand = false;
                    let end = mailbox.actions.len().min(ACTION_BATCH);
                    let actions = mailbox.actions.drain(..end).collect::<Vec<_>>();
                    drop(mailbox);
                    let (snapshot, reported) = apply_actions(
                        actions,
                        #[cfg(test)]
                        worker_observer.as_deref(),
                        #[cfg(test)]
                        worker_reader.as_ref(),
                        #[cfg(not(test))]
                        None,
                        #[cfg(not(test))]
                        read_snapshot,
                    );
                    generation = generation.wrapping_add(1);
                    let mut mailbox = lock.lock().expect("control center worker mailbox");
                    publish(&mut mailbox.result, generation, snapshot);
                    if let Some(reported) = reported {
                        mailbox.join = Some(reported);
                    }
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
            #[cfg(test)]
            observer,
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        #[cfg(test)]
        let _ = &self.observer;
        self.wake
    }
    pub(crate) fn submit_action(&self, intent: WorkerAction) -> RefreshAdmission {
        let (lock, signal) = &*self.state;
        let mut mailbox = match lock.try_lock() {
            Ok(mailbox) => mailbox,
            Err(_) if matches!(intent, WorkerAction::SliderRelease(_)) => {
                std::thread::yield_now();
                match lock.try_lock() {
                    Ok(mailbox) => mailbox,
                    Err(_) => {
                        self.signal_event();
                        return RefreshAdmission::Busy;
                    }
                }
            }
            Err(_) => {
                self.signal_event();
                return RefreshAdmission::Busy;
            }
        };
        let admission = queue_action(&mut mailbox, intent);
        if admission != RefreshAdmission::Busy {
            signal.notify_one();
        } else {
            self.signal_event();
        }
        admission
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
    /// Takes what the last join reported, if one has.
    ///
    /// Separate from [`Self::take`] because it must survive a stale generation: the reading that
    /// carries a join is often the one a later refresh supersedes, and the answer is what a
    /// question is waiting on.
    pub(crate) fn take_join(&self) -> Option<JoinReport> {
        let Ok(mut mailbox) = self.state.0.try_lock() else {
            self.signal_event();
            return None;
        };
        mailbox.join.take()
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

fn same_resource(left: &WorkerAction, right: &WorkerAction) -> bool {
    let left = match left {
        WorkerAction::Intent(left)
        | WorkerAction::SliderDraft(left)
        | WorkerAction::SliderRelease(left) => left,
        _ => return false,
    };
    let right = match right {
        WorkerAction::Intent(right)
        | WorkerAction::SliderDraft(right)
        | WorkerAction::SliderRelease(right) => right,
        _ => return false,
    };
    match (left, right) {
        (ControlIntent::SetVolume { .. }, ControlIntent::SetVolume { .. })
        | (ControlIntent::SetBrightness { .. }, ControlIntent::SetBrightness { .. })
        | (ControlIntent::SetWireless(_), ControlIntent::SetWireless(_))
        | (ControlIntent::SetBluetooth(_), ControlIntent::SetBluetooth(_))
        | (ControlIntent::SetBluetoothScanning(_), ControlIntent::SetBluetoothScanning(_))
        | (
            ControlIntent::SetBluetoothDiscoverable(_),
            ControlIntent::SetBluetoothDiscoverable(_),
        ) => true,
        (
            ControlIntent::SetStreamVolume { id: a, .. },
            ControlIntent::SetStreamVolume { id: b, .. },
        ) => a == b,
        _ => false,
    }
}

fn apply_actions(
    actions: Vec<WorkerAction>,
    #[cfg(test)] observer: Option<&(dyn Fn() + Send + Sync)>,
    #[cfg(test)] reader: &(dyn Fn() -> ControlCenterSnapshot + Send + Sync),
    #[cfg(not(test))] _observer: Option<&()>,
    #[cfg(not(test))] reader: fn() -> ControlCenterSnapshot,
) -> (ControlCenterSnapshot, Option<JoinReport>) {
    #[cfg(test)]
    let bus = None;
    #[cfg(not(test))]
    let bus = SystemBus::connect();
    let before = reader();
    let mut reported = None;
    for intent in actions {
        // The last join in a batch wins: two of them is somebody who answered twice, and the
        // second is the one they are waiting on.
        if let Some(report) = apply_action(&intent, bus.as_ref(), &before) {
            reported = Some(report);
        }
        #[cfg(test)]
        if let Some(observer) = observer {
            observer();
        }
    }
    (reader(), reported)
}

/// Carries out one action, and reports back when it is one whose outcome somebody is waiting on.
///
/// Only joining answers. Everything else here changes the machine and is read back by the snapshot
/// that follows, which is a truer report than anything a write could return.
fn apply_action(
    action: &WorkerAction,
    bus: Option<&SystemBus>,
    snapshot: &ControlCenterSnapshot,
) -> Option<JoinReport> {
    match action {
        WorkerAction::Intent(intent)
        | WorkerAction::SliderDraft(intent)
        | WorkerAction::SliderRelease(intent) => {
            if let ControlIntent::JoinNetwork { ssid } = intent {
                return Some(JoinReport {
                    ssid: ssid.clone(),
                    outcome: wifi::join(ssid, None),
                });
            }
            apply_intent(intent, bus, snapshot);
            None
        }
        WorkerAction::JoinSecret { ssid, password } => Some(JoinReport {
            ssid: ssid.clone(),
            outcome: wifi::join(ssid, Some(password)),
        }),
        WorkerAction::JoinEnterprise {
            ssid,
            identity,
            password,
        } => Some(JoinReport {
            ssid: ssid.clone(),
            outcome: wifi::join_enterprise(ssid, identity, password),
        }),
    }
}

fn apply_intent(intent: &ControlIntent, bus: Option<&SystemBus>, snapshot: &ControlCenterSnapshot) {
    match intent {
        ControlIntent::SetVolume { direction, percent } => {
            audio::set_volume(snapshot.audio.sink, *direction, *percent);
        }
        ControlIntent::SetStreamVolume { id, percent } => {
            audio::set_stream_volume(*id, *percent);
        }
        ControlIntent::SetBrightness { percent } => {
            backlight::set((*percent).max(1));
        }
        ControlIntent::ToggleMute { direction } => {
            audio::toggle_mute(*direction);
        }
        ControlIntent::ToggleStreamMute { id } => {
            audio::toggle_stream_mute(*id);
        }
        ControlIntent::SetDefaultDevice { direction, name } => {
            audio::set_default_device(*direction, name);
        }
        ControlIntent::SetWireless(value) => {
            if let Some(bus) = bus {
                system_services::set_wireless_enabled(bus, *value);
            }
        }
        ControlIntent::SetBluetooth(value) => {
            if let Some(bus) = bus {
                system_services::set_bluetooth_powered(bus, *value);
            }
        }
        ControlIntent::SetBluetoothDiscoverable(value) => {
            if let Some(bus) = bus {
                bluetooth::set_discoverable(bus, *value);
            }
        }
        ControlIntent::SetBluetoothScanning(value) => {
            if let Some(bus) = bus {
                bluetooth::set_discovering(bus, *value);
            }
        }
        ControlIntent::ForgetBluetoothDevice { path } => {
            if let Some(bus) = bus {
                bluetooth::forget(bus, path);
            }
        }
        ControlIntent::UseBluetoothDevice { path } => {
            if let Some(bus) = bus
                && let Some(device) = snapshot
                    .bluetooth_devices
                    .iter()
                    .find(|device| device.path == *path)
            {
                if device.connected {
                    bluetooth::disconnect(bus, path);
                } else if device.paired {
                    bluetooth::connect(bus, path);
                } else {
                    bluetooth::pair(bus, path);
                }
            }
        }
        // Run by `apply_action` rather than here: joining is the one act whose outcome a
        // question stays open waiting for, so the caller keeps what it said.
        ControlIntent::JoinNetwork { .. } => {}
        ControlIntent::DisconnectNetwork { ssid } => {
            wifi::disconnect(ssid);
        }
        ControlIntent::ForgetNetwork { ssid } => {
            wifi::forget(ssid);
        }
        ControlIntent::RescanWifi => {
            if let Some(bus) = bus {
                wifi::request_scan(bus);
            }
        }
        ControlIntent::SetEthernet(up) => {
            if let Some(bus) = bus {
                let profile = if *up {
                    snapshot.wired_profiles.first()
                } else {
                    snapshot
                        .wired_profiles
                        .iter()
                        .find(|profile| profile.active)
                };
                if let Some(profile) = profile {
                    network_devices::set_profile_active(bus, &profile.path, *up);
                }
            }
        }
        ControlIntent::UseWiredProfile { path, active } => {
            if let Some(bus) = bus {
                network_devices::set_profile_active(bus, path, !active);
            }
        }
        // Answered by the panel itself and never by the machine: two of them decide what a
        // later `JoinSecret` or `JoinEnterprise` carries, and the third only moves a mask.
        ControlIntent::AnswerSecret { .. }
        | ControlIntent::AnswerEnterprise { .. }
        | ControlIntent::RevealSecret => {}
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
        bluetooth_devices: bluetooth::devices(bus.as_ref()),
        brightness: backlight::read(),
        services,
        uptime: crate::platform::system_stats::uptime(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slider_releases_remain_ordered_after_draft_coalescing() {
        let mut mailbox = Mailbox::default();
        let slider = |percent| ControlIntent::SetVolume {
            direction: audio::Direction::Output,
            percent,
        };
        queue_action(&mut mailbox, WorkerAction::SliderDraft(slider(10)));
        queue_action(&mut mailbox, WorkerAction::SliderRelease(slider(90)));

        let values = mailbox
            .actions
            .iter()
            .map(|action| match action {
                WorkerAction::SliderDraft(ControlIntent::SetVolume { percent, .. }) => percent,
                WorkerAction::SliderRelease(ControlIntent::SetVolume { percent, .. }) => percent,
                _ => panic!("unexpected queued action"),
            })
            .collect::<Vec<_>>();
        assert_eq!(values.into_iter().copied().collect::<Vec<_>>(), [10, 90]);
    }

    #[test]
    fn action_batch_preserves_unconsumed_actions() {
        let action = WorkerAction::Intent(ControlIntent::RescanWifi);
        let mut actions = VecDeque::from(vec![action; ACTION_BATCH + 2]);
        assert_eq!(actions.drain(..ACTION_BATCH).count(), ACTION_BATCH);
        assert_eq!(actions.len(), 2);
    }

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
        assert!((0..10_000).any(|_| {
            std::thread::yield_now();
            w.submit() == RefreshAdmission::Accepted
        }));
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
