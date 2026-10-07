use super::model::{ControlIntent, Section};
use super::runtime::ControlCenterSnapshot;
use crate::platform::process::Helpers;
use crate::platform::system_bus::SystemBus;
use crate::platform::wake::WakeChannel;
use crate::platform::wifi::JoinOutcome;
use crate::platform::{audio, backlight, bluetooth, log, network_devices, system_services, wifi};
use std::collections::VecDeque;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

/// What one reading has to cover.
///
/// The panel draws at most one section's list at a time, and reading a list nobody is looking at
/// costs exactly what reading one they are looking at costs: a wireless scan is ten milliseconds
/// and a Bluetooth enumeration is five, whether or not the rows they fill are on screen.
///
/// Carried with the demand rather than read from the panel, because the worker has no panel to
/// ask — and because a demand that coalesces has to say what it was for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SnapshotScope {
    /// The section whose list is open, when one is.
    pub(crate) open: Option<Section>,
}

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

/// The wired profile this panel last took down, kept so the next "on" can put that one back.
///
/// It lives in the worker thread's own loop state: created with the thread, lent to each batch,
/// dropped when the panel closes. Not in the snapshot, because a snapshot is a reading of the
/// machine and this is a memory of what this panel did to it — publishing it would let a stale
/// generation resurrect it. Not in the feature either, because both the intent that writes it and
/// the intent that reads it run over here, and a memory that has to cross the mailbox to reach
/// its own reader is a memory with two chances to be wrong.
#[derive(Default)]
struct WiredMemory {
    /// The settings object of the last profile this panel successfully deactivated. Cleared the
    /// moment one comes back up: it has served its purpose, and holding it would let a profile
    /// switched off minutes ago outrank one the user has since chosen by hand.
    taken_down: Option<String>,
}

#[derive(Default)]
struct Mailbox {
    demand: bool,
    /// What the panel has open, as of the last thing it said — a demand or an action.
    ///
    /// Kept beside the demand rather than inside it, because an action needs it too: carrying out
    /// a press on a Bluetooth device means finding that device in the reading taken alongside it,
    /// and a reading scoped to nothing would have no list to find it in. Replaced rather than
    /// merged: what is open *now* is what any reading is for.
    scope: SnapshotScope,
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
    wake: Arc<WakeChannel>,
    state: Arc<(Mutex<Mailbox>, Condvar)>,
    stop: Arc<AtomicBool>,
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

fn admit(mailbox: &mut Mailbox, scope: SnapshotScope) -> RefreshAdmission {
    if mailbox.stopping {
        return RefreshAdmission::Busy;
    }
    mailbox.scope = scope;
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
            Self::new_inner(
                None,
                Arc::new(|scope| read_snapshot(scope, &Helpers::default())),
            )
        }
        #[cfg(not(test))]
        Self::new_inner(None, ())
    }

    #[cfg(test)]
    pub(crate) fn new_with_observer(
        observer: SyncSender<String>,
        reader: impl Fn(SnapshotScope) -> ControlCenterSnapshot + Send + Sync + 'static,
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
        #[cfg(test)] reader: Arc<dyn Fn(SnapshotScope) -> ControlCenterSnapshot + Send + Sync>,
        #[cfg(not(test))] _reader: (),
    ) -> Option<Self> {
        let wake = Arc::new(WakeChannel::new().ok()?);
        let worker_wake = Arc::clone(&wake);
        let state = Arc::new((Mutex::new(Mailbox::default()), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_state = Arc::clone(&state);
        let worker_stop = Arc::clone(&stop);
        #[cfg(test)]
        let worker_observer = observer.clone();
        #[cfg(test)]
        let worker_reader = Arc::clone(&reader);
        let thread = thread::Builder::new()
            .name("control-center-refresh".into())
            .spawn(move || {
                let helpers = Helpers::new(Arc::clone(&worker_stop));
                let (lock, signal) = &*worker_state;
                let mut generation: u64 = 0;
                // Outlives every batch and nothing else: what the toggle turned off has to still
                // be known when it is turned back on, and must not survive the panel.
                let mut wired = WiredMemory::default();
                loop {
                    let mut mailbox = lock.lock().expect("control center worker mailbox");
                    while mailbox.actions.is_empty() && !mailbox.demand && !mailbox.stopping {
                        mailbox = signal.wait(mailbox).expect("control center worker wait");
                    }
                    if mailbox.stopping || worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    mailbox.demand = false;
                    // Whatever the panel last said it had open. An action batch that arrived
                    // without a demand still needs it: the reading taken beside the action is
                    // what the action looks its own target up in.
                    let scope = mailbox.scope;
                    let end = mailbox.actions.len().min(ACTION_BATCH);
                    let actions = mailbox.actions.drain(..end).collect::<Vec<_>>();
                    drop(mailbox);
                    let reported = apply_actions(
                        actions,
                        scope,
                        &mut wired,
                        &helpers,
                        #[cfg(test)]
                        worker_observer.as_deref(),
                        #[cfg(test)]
                        worker_reader.as_ref(),
                        #[cfg(not(test))]
                        None,
                        #[cfg(not(test))]
                        |scope| read_snapshot(scope, &helpers),
                    );
                    // Handed over before the reading below, not with it. This is the answer
                    // somebody is holding a modal open for, and the reading is housekeeping —
                    // taken from a daemon that has just been made busy by the very act being
                    // reported on, so it is the slowest it ever is exactly here. Publishing them
                    // together made a wireless refusal arrive after the panel had given up
                    // waiting, and "the network did not say why" is what it says when nothing
                    // arrives, not when nothing was said.
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(reported) = reported {
                        let mut mailbox = lock.lock().expect("control center worker mailbox");
                        if mailbox.stopping {
                            break;
                        }
                        mailbox.join = Some(reported);
                        drop(mailbox);
                        worker_wake.signal();
                    }
                    let Some(snapshot) = read_snapshot_if_running(worker_stop.as_ref(), || {
                        #[cfg(test)]
                        {
                            worker_reader.as_ref()(scope)
                        }
                        #[cfg(not(test))]
                        {
                            read_snapshot(scope, &helpers)
                        }
                    }) else {
                        break;
                    };
                    generation = generation.wrapping_add(1);
                    let mut mailbox = lock.lock().expect("control center worker mailbox");
                    if mailbox.stopping || worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    publish(&mut mailbox.result, generation, snapshot);
                    drop(mailbox);
                    worker_wake.signal();
                }
            })
            .ok()?;
        Some(Self {
            wake,
            state,
            stop,
            thread: Some(thread),
            #[cfg(test)]
            observer,
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        #[cfg(test)]
        let _ = &self.observer;
        self.wake.as_raw_fd()
    }
    pub(crate) fn submit_action(
        &self,
        intent: WorkerAction,
        scope: SnapshotScope,
    ) -> RefreshAdmission {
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
        // Recorded even when the queue refuses the action: what the panel has open is a fact
        // about the panel, not about whether this particular press was taken.
        mailbox.scope = scope;
        let admission = queue_action(&mut mailbox, intent);
        if admission != RefreshAdmission::Busy {
            signal.notify_one();
        } else {
            self.signal_event();
        }
        admission
    }
    pub(crate) fn submit(&self, scope: SnapshotScope) -> RefreshAdmission {
        let (lock, signal) = &*self.state;
        let Ok(mut mailbox) = lock.try_lock() else {
            self.signal_event();
            return RefreshAdmission::Busy;
        };
        let admission = admit(&mut mailbox, scope);
        if admission == RefreshAdmission::Accepted {
            signal.notify_one();
        }
        admission
    }
    pub(crate) fn drain_event(&self) {
        self.wake.drain();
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
        self.wake.signal();
    }
}

impl Drop for RefreshWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let (lock, signal) = &*self.state;
        let mut mailbox = lock.lock().expect("control center worker mailbox");
        request_stop(&mut mailbox);
        signal.notify_all();
        drop(mailbox);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn request_stop(mailbox: &mut Mailbox) {
    mailbox.stopping = true;
    mailbox.demand = false;
    mailbox.actions.clear();
    mailbox.result = None;
    mailbox.join = None;
}

fn read_snapshot_if_running(
    stop: &AtomicBool,
    reader: impl FnOnce() -> ControlCenterSnapshot,
) -> Option<ControlCenterSnapshot> {
    if stop.load(Ordering::Acquire) {
        None
    } else {
        Some(reader())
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
        // One cable, one toggle. Mashing the badge queued an activation per press, and each one
        // asks the daemon to bring a link up — a queue of them is several seconds of the panel
        // fighting itself over a resource with exactly one state.
        | (ControlIntent::SetEthernet(_), ControlIntent::SetEthernet(_))
        | (ControlIntent::SetBluetooth(_), ControlIntent::SetBluetooth(_))
        // One machine, one stance. The button computes its target from the profile the panel
        // last heard about, so mashing it before the daemon answers sends the same target over
        // and over — and once the answer lands, the newest target is the only one worth sending.
        | (ControlIntent::SetPowerProfile(_), ControlIntent::SetPowerProfile(_))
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
    scope: SnapshotScope,
    wired: &mut WiredMemory,
    helpers: &Helpers,
    #[cfg(test)] observer: Option<&(dyn Fn() + Send + Sync)>,
    #[cfg(test)] reader: &(dyn Fn(SnapshotScope) -> ControlCenterSnapshot + Send + Sync),
    #[cfg(not(test))] _observer: Option<&()>,
    #[cfg(not(test))] reader: impl Fn(SnapshotScope) -> ControlCenterSnapshot,
) -> Option<JoinReport> {
    if helpers.is_cancelled() {
        return None;
    }
    #[cfg(test)]
    let bus = None;
    #[cfg(not(test))]
    let bus = SystemBus::connect();
    if helpers.is_cancelled() {
        return None;
    }
    let before = reader(scope);
    let mut reported = None;
    for intent in actions {
        if helpers.is_cancelled() {
            break;
        }
        // The last join in a batch wins: two of them is somebody who answered twice, and the
        // second is the one they are waiting on.
        if let Some(report) = apply_action(&intent, bus.as_ref(), &before, wired, helpers) {
            reported = Some(report);
        }
        #[cfg(test)]
        if let Some(observer) = observer {
            observer();
        }
    }
    reported
}

/// Carries out one action, and reports back when it is one whose outcome somebody is waiting on.
///
/// Only joining answers. Everything else here changes the machine and is read back by the snapshot
/// that follows, which is a truer report than anything a write could return.
fn apply_action(
    action: &WorkerAction,
    bus: Option<&SystemBus>,
    snapshot: &ControlCenterSnapshot,
    wired: &mut WiredMemory,
    helpers: &Helpers,
) -> Option<JoinReport> {
    match action {
        WorkerAction::Intent(intent)
        | WorkerAction::SliderDraft(intent)
        | WorkerAction::SliderRelease(intent) => {
            if let ControlIntent::JoinNetwork { ssid } = intent {
                return Some(JoinReport {
                    ssid: ssid.clone(),
                    outcome: wifi::join(helpers, ssid),
                });
            }
            apply_intent(intent, bus, snapshot, wired, helpers);
            None
        }
        // Both secret-carrying joins go over the system bus rather than through a command line,
        // so both are handed it. What a missing bus means is theirs to decide, not this dispatch's.
        WorkerAction::JoinSecret { ssid, password } => Some(JoinReport {
            ssid: ssid.clone(),
            outcome: wifi::join_secured(bus, ssid, password),
        }),
        WorkerAction::JoinEnterprise {
            ssid,
            identity,
            password,
        } => Some(JoinReport {
            ssid: ssid.clone(),
            outcome: wifi::join_enterprise(bus, ssid, identity, password),
        }),
    }
}

fn apply_intent(
    intent: &ControlIntent,
    bus: Option<&SystemBus>,
    snapshot: &ControlCenterSnapshot,
    wired: &mut WiredMemory,
    helpers: &Helpers,
) {
    match intent {
        ControlIntent::SetVolume { direction, percent } => {
            // The endpoint this write is addressed to, not always the output one. What the
            // argument is for is the availability behind the write — a level written to hardware
            // that is not there did not land — and answering that for the speakers when the
            // microphone was moved is answering about the wrong device.
            let endpoint = match direction {
                audio::Direction::Output => snapshot.audio.sink,
                audio::Direction::Input => snapshot.audio.source,
            };
            audio::set_volume(helpers, endpoint, *direction, *percent);
        }
        ControlIntent::SetStreamVolume { id, percent } => {
            audio::set_stream_volume(helpers, *id, *percent);
        }
        ControlIntent::SetBrightness { percent } => {
            backlight::set(helpers, (*percent).max(1));
        }
        ControlIntent::ToggleMute { direction } => {
            audio::toggle_mute(helpers, *direction);
        }
        ControlIntent::ToggleStreamMute { id } => {
            audio::toggle_stream_mute(helpers, *id);
        }
        ControlIntent::SetDefaultDevice { direction, name } => {
            audio::set_default_device(helpers, *direction, name);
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
        ControlIntent::SetPowerProfile(profile) => {
            if let Some(bus) = bus {
                system_services::set_power_profile(bus, *profile);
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
        ControlIntent::ConnectBluetoothDevice { path } => {
            if let Some(bus) = bus {
                // Trusted first, always: an untrusted device makes BlueZ ask the agent to
                // authorise every profile it wants, and setting a flag that is already set costs
                // one property write.
                bluetooth::trust(bus, path);
                bluetooth::connect(bus, path);
            }
        }
        ControlIntent::ForgetBluetoothDevice { path } => {
            if let Some(bus) = bus {
                bluetooth::forget(bus, path);
            }
        }
        ControlIntent::UseBluetoothDevice { path } => {
            if let Some(bus) = bus
                // The list is only read while its section is open, which is the only place this
                // press can come from — and a press against a list that is not there does nothing
                // rather than guessing.
                && let Some(device) = snapshot
                    .bluetooth_devices
                    .iter()
                    .flatten()
                    .find(|device| device.path == *path)
            {
                match bluetooth::act_for(device) {
                    bluetooth::DeviceAct::Disconnect => {
                        bluetooth::disconnect(bus, path);
                    }
                    bluetooth::DeviceAct::Connect => {
                        bluetooth::connect(bus, path);
                    }
                    // Trusted before the link goes up, never after: an untrusted device makes
                    // BlueZ ask the agent to authorise every profile it wants, and a phone offers
                    // more than a dozen. That is the pairing question appearing five times over.
                    bluetooth::DeviceAct::TrustAndConnect => {
                        bluetooth::trust(bus, path);
                        bluetooth::connect(bus, path);
                    }
                    bluetooth::DeviceAct::Pair => {
                        bluetooth::pair(bus, path);
                    }
                }
            }
        }
        // Run by `apply_action` rather than here: joining is the one act whose outcome a
        // question stays open waiting for, so the caller keeps what it said.
        ControlIntent::JoinNetwork { .. } => {}
        ControlIntent::DisconnectNetwork { ssid } => {
            wifi::disconnect(helpers, ssid);
        }
        ControlIntent::ForgetNetwork { ssid } => {
            wifi::forget(helpers, ssid);
        }
        ControlIntent::RescanWifi => {
            if let Some(bus) = bus {
                wifi::request_scan(bus);
            }
        }
        ControlIntent::SetEthernet(up) => {
            if let Some(bus) = bus {
                let Some(profile) = network_devices::wired_toggle_target(
                    snapshot.wired_profiles.as_deref().unwrap_or_default(),
                    &snapshot.adapters,
                    wired.taken_down.as_deref(),
                    *up,
                ) else {
                    // Nothing was even attempted, so the toggle will spring back on the next
                    // reading with no trace of why. Said out loud, because a press that quietly
                    // does nothing is the exact failure this arm used to produce.
                    log::line(
                        log::Level::Error,
                        ETHERNET,
                        if *up {
                            "no saved wired profile matches a port this machine has"
                        } else {
                            "no saved wired profile is applied"
                        },
                    );
                    return;
                };
                let path = profile.path.clone();
                set_wired(bus, wired, path, *up);
            }
        }
        ControlIntent::UseWiredProfile { path, active } => {
            if let Some(bus) = bus {
                // Pressing a listed profile applies it, or takes it down when it is the applied
                // one — the same two acts the toggle makes, so it remembers the same way.
                set_wired(bus, wired, path.clone(), !active);
            }
        }
        // Answered by the panel itself and never by the machine: two of them decide what a
        // later `JoinSecret` or `JoinEnterprise` carries, and the third only moves a mask.
        ControlIntent::AnswerSecret { .. }
        | ControlIntent::AnswerEnterprise { .. }
        | ControlIntent::RevealSecret => {}
    }
}

/// The one key every wired failure speaks under, so a log is grepped by the thing that broke.
const ETHERNET: &str = "controlcenter.ethernet";

/// Applies or takes down one wired profile, keeps the memory of it, and says so when refused.
///
/// The returned answer used to be dropped on the floor, which made a request NetworkManager
/// refused — no compatible device, no permission, no cable — indistinguishable from one it
/// accepted. There is no modal open behind an Ethernet press to put a reason in, the way there is
/// behind a Wi-Fi passphrase, so the reason goes to the log rather than into a surface invented
/// for it.
fn set_wired(bus: &SystemBus, wired: &mut WiredMemory, path: String, up: bool) {
    if !network_devices::set_profile_active(bus, &path, up) {
        log::line(
            log::Level::Error,
            ETHERNET,
            if up {
                "NetworkManager refused to bring the wired link up"
            } else {
                "NetworkManager refused to take the wired link down"
            },
        );
        return;
    }
    // Only a request the daemon accepted is worth remembering, and only taking one down leaves
    // anything to remember: on the way back up the memory is spent, and keeping it would let it
    // outrank a profile chosen since.
    wired.taken_down = (!up).then_some(path);
}

/// Reads what the panel is showing, and nothing it is not.
///
/// Every source below that is `None` was not asked for, which the panel reads as "keep what you
/// have" rather than "there is nothing". The difference matters: a list blanked because nobody
/// was looking at it would be empty for the moment after its section is opened again.
///
/// What stays unconditional is what the collapsed rows themselves are drawn from — the volume and
/// brightness readings, the service states each toggle shows, the adapter a row names. Only the
/// lists a section hides are conditional, because only they are what a closed section stops
/// drawing.
fn read_snapshot(scope: SnapshotScope, helpers: &Helpers) -> ControlCenterSnapshot {
    let open = scope.open;
    let bus = SystemBus::connect();
    let (services, networks, wifi_last_scan, adapters, bluetooth_adapter, wired_profiles) =
        match bus.as_ref() {
            Some(bus) => (
                system_services::read(bus),
                (open == Some(Section::Wifi)).then(|| wifi::networks(bus, helpers)),
                (open == Some(Section::Wifi))
                    .then(|| wifi::last_scan(bus))
                    .flatten(),
                network_devices::devices(bus),
                bluetooth::adapter(bus),
                (open == Some(Section::Ethernet)).then(|| network_devices::profiles(bus)),
            ),
            None => (Default::default(), None, None, Vec::new(), None, None),
        };
    ControlCenterSnapshot {
        bus_available: bus.is_some(),
        audio: audio::query(helpers),
        outputs: (open == Some(Section::Output))
            .then(|| audio::devices(helpers, audio::Direction::Output)),
        inputs: (open == Some(Section::Input))
            .then(|| audio::devices(helpers, audio::Direction::Input)),
        // The output card hides the applications as well as the devices sound could go to.
        streams: (open == Some(Section::Output)).then(|| audio::streams(helpers)),
        networks,
        wifi_last_scan,
        adapters,
        bluetooth_adapter,
        wired_profiles,
        bluetooth_devices: (open == Some(Section::Bluetooth))
            .then(|| bluetooth::devices(bus.as_ref())),
        brightness: backlight::read(),
        services,
        uptime: crate::platform::system_stats::uptime(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::wake::probe::is_woken;

    fn empty_snapshot() -> ControlCenterSnapshot {
        ControlCenterSnapshot {
            bus_available: false,
            audio: Default::default(),
            outputs: None,
            inputs: None,
            streams: None,
            networks: None,
            wifi_last_scan: None,
            adapters: Vec::new(),
            bluetooth_adapter: None,
            wired_profiles: None,
            bluetooth_devices: None,
            brightness: None,
            services: Default::default(),
            uptime: None,
        }
    }
    /// The answer somebody is holding a modal open for does not wait for housekeeping.
    ///
    /// It used to be handed back together with the reading taken after the action — a reading
    /// from a daemon the action had just made busy, so the slowest it ever is. A wireless
    /// refusal then arrived after the panel had already given up, and "the network did not say
    /// why" is what it says when nothing arrives, not when nothing was said.
    #[test]
    fn a_join_is_answered_without_waiting_for_the_reading_that_follows_it() {
        let mut wired = WiredMemory::default();
        let helpers = Helpers::default();
        let taken = std::sync::atomic::AtomicUsize::new(0);
        // Counted, not read: the real reading reaches the system bus and the sound server, and
        // what is asserted here is only how often the actions ask for one.
        let reader = |_scope: SnapshotScope| {
            taken.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            empty_snapshot()
        };

        let reported = apply_actions(
            vec![WorkerAction::JoinSecret {
                ssid: "Cafe".into(),
                password: "hunter2".into(),
            }],
            SnapshotScope::default(),
            &mut wired,
            &helpers,
            None,
            &reader,
        );

        let reported = reported.expect("a join answers");
        assert_eq!(reported.ssid, "Cafe");
        // One reading, not two: the one the actions are carried out against. Whatever the caller
        // takes afterwards is its own business, and the answer above no longer sits behind it.
        assert_eq!(
            taken.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the answer is produced before anything is read back"
        );
    }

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
    fn mashing_the_ethernet_badge_coalesces_into_one_request() {
        // One cable has one state, and each queued press asks the daemon to change it. Left to
        // queue, five presses are five activations racing each other over seconds.
        let mut mailbox = Mailbox::default();
        for up in [true, false, true, false, true] {
            queue_action(
                &mut mailbox,
                WorkerAction::Intent(ControlIntent::SetEthernet(up)),
            );
        }

        assert_eq!(mailbox.actions.len(), 1);
        // And the one left is the last press, which is the state the user is actually asking for.
        assert!(matches!(
            mailbox.actions.front(),
            Some(WorkerAction::Intent(ControlIntent::SetEthernet(true)))
        ));
    }

    #[test]
    fn mashing_the_stance_button_coalesces_into_one_write() {
        // One machine has one stance. The button computes its target from the profile the panel
        // last heard about, so presses before the daemon answers all name the same one — and once
        // it answers, the newest is the only target worth sending.
        use crate::platform::system_services::PowerProfile;
        let mut mailbox = Mailbox::default();
        for profile in [
            PowerProfile::Performance,
            PowerProfile::Performance,
            PowerProfile::PowerSaver,
        ] {
            queue_action(
                &mut mailbox,
                WorkerAction::Intent(ControlIntent::SetPowerProfile(profile)),
            );
        }

        assert_eq!(mailbox.actions.len(), 1);
        assert!(matches!(
            mailbox.actions.front(),
            Some(WorkerAction::Intent(ControlIntent::SetPowerProfile(
                PowerProfile::PowerSaver
            )))
        ));
    }

    #[test]
    fn the_ethernet_toggle_does_not_swallow_an_unrelated_request() {
        // Coalescing is per resource. A wireless press queued between two wired ones has to
        // survive them, or one badge would eat another's press.
        let mut mailbox = Mailbox::default();
        queue_action(
            &mut mailbox,
            WorkerAction::Intent(ControlIntent::SetEthernet(false)),
        );
        queue_action(
            &mut mailbox,
            WorkerAction::Intent(ControlIntent::SetWireless(false)),
        );
        queue_action(
            &mut mailbox,
            WorkerAction::Intent(ControlIntent::SetEthernet(true)),
        );

        assert_eq!(mailbox.actions.len(), 2);
    }

    #[test]
    fn action_batch_preserves_unconsumed_actions() {
        let action = WorkerAction::Intent(ControlIntent::RescanWifi);
        let mut actions = VecDeque::from(vec![action; ACTION_BATCH + 2]);
        assert_eq!(actions.drain(..ACTION_BATCH).count(), ACTION_BATCH);
        assert_eq!(actions.len(), 2);
    }

    /// An action is carried out against the reading taken beside it, so that reading has to
    /// cover the list the action names.
    #[test]
    fn an_action_carries_what_the_panel_has_open() {
        let mut mailbox = Mailbox::default();
        let bluetooth = SnapshotScope {
            open: Some(Section::Bluetooth),
        };
        mailbox.scope = bluetooth;

        // A press with no reading owed alongside it. The batch is still read at this scope —
        // scoped to nothing, a press on a Bluetooth device would look for it in a list that was
        // never read and quietly do nothing.
        queue_action(
            &mut mailbox,
            WorkerAction::Intent(ControlIntent::UseBluetoothDevice {
                path: "/dev/0".into(),
            }),
        );
        assert!(!mailbox.demand, "no reading was asked for");
        assert_eq!(
            mailbox.scope, bluetooth,
            "the scope is the panel's, not the demand's"
        );
    }

    #[test]
    fn mailbox_admission_coalesces_pending_demand() {
        let mut m = Mailbox::default();
        let closed = SnapshotScope::default();
        let wifi = SnapshotScope {
            open: Some(Section::Wifi),
        };
        assert_eq!(admit(&mut m, closed), RefreshAdmission::Accepted);
        assert_eq!(admit(&mut m, wifi), RefreshAdmission::Coalesced);
        // Replaced rather than merged: a demand made while a section was closed and taken after
        // it opened has to cover the list that is now on screen, or the panel opens onto rows it
        // will not fill until the next turn.
        assert_eq!(m.scope, wifi);
    }
    #[test]
    fn stopping_clears_pending_work_and_results() {
        let mut mailbox = Mailbox {
            demand: true,
            actions: VecDeque::from([WorkerAction::Intent(ControlIntent::RescanWifi)]),
            result: Some((1, empty_snapshot())),
            join: Some(JoinReport {
                ssid: "Cafe".into(),
                outcome: JoinOutcome::Joined,
            }),
            ..Mailbox::default()
        };

        request_stop(&mut mailbox);

        assert!(mailbox.stopping);
        assert!(!mailbox.demand);
        assert!(mailbox.actions.is_empty());
        assert!(mailbox.result.is_none());
        assert!(mailbox.join.is_none());
    }

    #[test]
    fn cancellation_skips_actions_queued_after_the_checkpoint() {
        crate::platform::machine_writes::taken();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let after_first = Arc::clone(&stop);
        let observer = || after_first.store(true, std::sync::atomic::Ordering::Release);
        let snapshot = empty_snapshot();
        let reader = move |_scope: SnapshotScope| snapshot.clone();
        let mut wired = WiredMemory::default();

        let reported = apply_actions(
            vec![
                WorkerAction::Intent(ControlIntent::SetBrightness { percent: 10 }),
                WorkerAction::Intent(ControlIntent::SetBrightness { percent: 20 }),
            ],
            SnapshotScope::default(),
            &mut wired,
            &Helpers::new(Arc::clone(&stop)),
            Some(&observer),
            &reader,
        );

        assert!(reported.is_none());
        assert_eq!(
            crate::platform::machine_writes::taken(),
            vec!["brightnessctl set 10%"]
        );
    }

    #[test]
    fn cancellation_skips_the_post_action_snapshot() {
        let stop = std::sync::atomic::AtomicBool::new(true);
        let reads = std::sync::atomic::AtomicUsize::new(0);

        let snapshot = read_snapshot_if_running(&stop, || {
            reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            empty_snapshot()
        });

        assert!(snapshot.is_none());
        assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn busy_submit_wakes_event_loop_and_retries_after_contention() {
        // An accepted demand is read on the worker's thread, so the reader is a stub: the real
        // one would reach the system bus and the sound server once this test admits a demand.
        let w = RefreshWorker::new_inner(None, Arc::new(|_scope| empty_snapshot()))
            .expect("worker starts");
        let g = w.state.0.lock().expect("mailbox lock");
        assert_eq!(w.submit(SnapshotScope::default()), RefreshAdmission::Busy);
        // A submit that could not take the mailbox still wakes the loop, so the panel comes back
        // for the demand it could not queue.
        assert!(is_woken(w.fd()));
        drop(g);
        assert!((0..10_000).any(|_| {
            std::thread::yield_now();
            w.submit(SnapshotScope::default()) == RefreshAdmission::Accepted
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
