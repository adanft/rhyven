//! The control center as an overlay feature: reads on open, writes on press.

use super::model;
use super::model::{
    Control, ControlId, ControlIntent, ControlKind, Readings, Section, Tab, TabHeader,
    enterprise_control, secret_control,
};
use super::prompt::{self, EditingField, PromptLayout, PromptTarget, PromptView};
#[cfg(test)]
use super::scan;
use super::scan::{ScanWindow, Spinner};
use super::scene::{
    self, ControlTarget, Layout, NotificationTarget, NotificationsView, SidebarIndicators,
};
use super::worker::{JoinReport, RefreshAdmission, RefreshWorker, SnapshotScope, WorkerAction};
use crate::features::media::{Button as MediaButton, NowPlaying};
use crate::features::notifications::card::{
    BODY_LINES, BODY_SIZE, BodyActivation, CardRecord, CardZone, DEFAULT_ACTION,
    EXPANDED_BODY_LINES, HEADER_SIZE, resolve_body_activation,
};
use crate::features::notifications::center::CenterIntent;
use crate::features::notifications::model::{FileAction, NotificationAction, NotificationId};
use crate::platform::apps::{self, AppEntry};
use crate::platform::audio::{self, AudioEvents, AudioState, Device, Stream};
use crate::platform::backlight::{self, Brightness};
use crate::platform::bluetooth::{self, AdapterInfo, Device as BluetoothDevice};
use crate::platform::font::{FontRasterizer, TextRunRequest};
use crate::platform::glib_context::{GlibContext, GlibPoll};
use crate::platform::icon::IconPixels;
use crate::platform::network_devices::{self, Adapter, NetworkDevice, Profile};
use crate::platform::notification_panel_ipc::{self, NotificationCommand, NotificationSnapshot};
use crate::platform::preferences;
use crate::platform::secret_agent::{PendingSecret, SecretAgent, SecretEvent};
use crate::platform::system_bus::SystemBus;
use crate::platform::system_services::{self, SystemServices};
use crate::platform::wifi::{self, JoinOutcome, Network};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::platform::{media_ipc, mpris};
use crate::runtime::overlay::editor;
use crate::runtime::overlay::{
    FeatureSources, OverlayClipboardCompletion, OverlayClipboardIntent, OverlayEffect,
    OverlayFeature, OverlayScene, OverlaySession, PointerButton, PointerCursor, SessionInputEvent,
    TextCursorMapFeedback, TextLineMetricsFeedback,
};
use crate::shared::i18n::Language;
use crate::shared::ui::{
    Color, ConstrainedTextGeometry, EditAction, FontStack, FontWeight, LineMetrics, Motion, Rect,
    TextAlignment, TextCursorMap, TextInput, TextOverflow, motion,
};
use crate::theme::Theme;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Frame pacing interval while a notification card is smoothly expanding or collapsing.
const NOTIF_ANIMATION_STEP: Duration = Duration::from_millis(16);

/// How often the panel asks again for what nothing tells it about.
///
/// Network state has no subscription to sit on here, so it is polled. Three seconds is what the
/// reference uses: long enough that an open panel is not a poller, short enough that a cable
/// pulled out while someone is reading the panel does not stay connected on screen.
const NETWORK_POLL: Duration = Duration::from_secs(3);
/// Uptime changes once a minute at the resolution it is shown in, so asking any more often would
/// be work with nothing behind it.
const UPTIME_POLL: Duration = Duration::from_secs(60);
/// How long a requested scan is given before the list is read back.
///
/// Longer than the ordinary poll, and deliberately so: reading the moment the request lands
/// would return the same list it already had, and then the next read would be a full interval
/// away — a scan whose results show up later than if none had been asked for.
const SCAN_SETTLE: Duration = Duration::from_millis(1_500);
/// How far a read-back may sit from what was asked before it stops being rounding and starts
/// being a refusal. One percent, because that is the panel's own resolution: a device whose
/// steps do not land on every percent cannot answer any closer than this, and reporting it
/// would be reporting arithmetic.
const SLIDER_TOLERANCE: u8 = 1;

/// Whether a read-back is far enough from the request to be a refusal rather than rounding.
///
/// Separate from reporting it so the line between the two can be pinned without an output to
/// capture, which is how the rest of this shell's logging decisions are tested.
const fn slider_diverged(asked: u8, actual: u8) -> bool {
    actual.abs_diff(asked) > SLIDER_TOLERANCE
}
/// How soon the machine is read again while an act on a device is still out.
///
/// The three-second turn is what the panel keeps when nothing is happening. While a press is
/// waiting on a property to flip, it is up to three seconds of "please wait" after the thing has
/// already happened — and for a pairing it is three seconds before the connect that finishes the
/// act even starts. Shorter for exactly as long as something is owed, which is the rule a Wi-Fi
/// sweep already keeps with [`SCAN_SETTLE`].
const ATTEMPT_SETTLE: Duration = Duration::from_millis(600);

/// How long a Bluetooth discovery this panel started is allowed to run.
///
/// Every second of it is a radio actually looking, and unlike a Wi-Fi sweep it is one continuous
/// stretch rather than a series of asks: devices arrive across the whole of it because they
/// advertise on their own intervals, and one that has not spoken by the fifth second may simply
/// speak on the tenth.
///
/// Longer than the Wi-Fi window for that reason and not by coincidence — one radio hears
/// everyone in a second and has to be asked again to hear anyone new, the other hears people as
/// they get round to speaking.
const DISCOVERY_LIMIT: Duration = Duration::from_secs(15);

/// How long the panel waits for a join to report before it says nothing did.
///
/// It has to outlast the wait `nmcli` is given, or the question would give up on an answer that
/// was still on its way and tell the user silence when a reason was seconds out.
const JOIN_DEADLINE: Duration = Duration::from_secs(20);
/// What was asked of a device, which is the only thing that says the wait is over.
///
/// Chosen exactly as the worker chooses which call to make, because a mark that settled on
/// something other than what was actually asked is a row waiting for a state nobody requested —
/// which is what waiting on "connected" after a `Pair` was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeviceAim {
    /// Bond with a device the adapter does not know. BlueZ's `Pair` bonds and stops there, so
    /// this is over the moment the device is paired: connecting it is the press after, which is
    /// the second of the two controls a known device offers.
    Pair,
    Connect,
    Disconnect,
}

impl DeviceAim {
    /// What the panel is waiting for, given what the worker is about to do.
    const fn of(act: bluetooth::DeviceAct) -> Self {
        match act {
            bluetooth::DeviceAct::Pair => Self::Pair,
            bluetooth::DeviceAct::Connect | bluetooth::DeviceAct::TrustAndConnect => Self::Connect,
            bluetooth::DeviceAct::Disconnect => Self::Disconnect,
        }
    }

    /// What the adapter has to report for the wait to be over.
    fn reached(self, device: &BluetoothDevice) -> bool {
        match self {
            Self::Pair => device.paired,
            Self::Connect => device.connected,
            Self::Disconnect => !device.connected,
        }
    }

    /// How long to wait for it. Pairing waits on a person comparing six digits; the other two
    /// wait on a radio, which is the same thing a network join waits on.
    const fn deadline(self) -> Duration {
        match self {
            Self::Pair => PAIRING_DEADLINE,
            Self::Connect | Self::Disconnect => JOIN_DEADLINE,
        }
    }
}

/// How long a device may be marked as being paired before the row stops waiting.
///
/// Longer than a network's, because the two wait on different things: a join waits on a radio,
/// and a pairing waits on a person picking up the other device, finding the notification, and
/// comparing six digits. The resident shell holds its question open for ninety seconds for that
/// reason, and a row that gave up first would offer to pair a device already being paired.
const PAIRING_DEADLINE: Duration = Duration::from_secs(90);
const _: () = assert!(JOIN_DEADLINE.as_secs() > wifi::JOIN_WAIT.as_secs());

/// What the modal says about a join that came back refused, unreachable, or unexplained.
///
/// Fixed words, one per outcome, and never a line `nmcli` printed: a reason quoted from a process
/// this shell handed a passphrase to is a reason that could be carrying it.
const REASON_REFUSED: &str = "Wrong password. Check it and try again.";
const REASON_UNREACHABLE: &str = "That network did not answer. It may be out of range.";
const REASON_UNKNOWN: &str = "Could not connect. The network did not say why.";
/// And what it says when nothing came back at all, which is a different fact from a failure: the
/// join may still be running, and claiming it failed would be inventing an answer.
const REASON_SILENT: &str = "No answer yet. Try again, or close this.";

/// The words for one outcome that failed.
///
/// Unreachable and refused are kept apart, and anything else stays vague on purpose: sending
/// somebody to retype a passphrase that was right, because the network was simply not there, is
/// worse than admitting the reason is not known.
const fn join_reason(outcome: JoinOutcome) -> &'static str {
    match outcome {
        JoinOutcome::Refused => REASON_REFUSED,
        JoinOutcome::Unreachable => REASON_UNREACHABLE,
        JoinOutcome::Joined | JoinOutcome::Unknown => REASON_UNKNOWN,
    }
}

fn wifi_scan_available(
    wireless_enabled: Option<bool>,
    adapters: &[network_devices::NetworkDevice],
    scanning: bool,
) -> bool {
    wireless_enabled == Some(true)
        && adapters
            .iter()
            .any(|device| device.adapter == Adapter::Wireless)
        && !scanning
}

fn wifi_scan_eligible(
    before: Option<Section>,
    after: Option<Section>,
    wireless_enabled: Option<bool>,
    adapters: &[network_devices::NetworkDevice],
    scanning: bool,
) -> bool {
    reveals_networks(before, after) && wifi_scan_available(wireless_enabled, adapters, scanning)
}

/// Takes a reading that was asked for, and leaves what the panel has when it was not.
fn adopt<T>(held: &mut T, reading: Option<T>) {
    if let Some(reading) = reading {
        *held = reading;
    }
}

fn retain_wifi_answer(
    retained: &mut Vec<Network>,
    displayed: &mut Vec<Network>,
    fresh: Vec<Network>,
    scanning: bool,
) {
    if scanning && !fresh.is_empty() {
        *retained = fresh.clone();
        *displayed = fresh;
    } else if !fresh.is_empty() {
        for old in retained.iter_mut() {
            match fresh.iter().find(|network| network.ssid == old.ssid) {
                Some(new) => *old = new.clone(),
                // Kept in the list so it does not flicker out from under a pointer, but no longer
                // carrying what it was doing: an answer that did see other networks and did not
                // see this one is an answer that this one is not there, and a network the radio
                // cannot see is not one this machine is on. Left as it was, the row went on
                // offering to disconnect from something already out of range.
                None => old.active = false,
            }
        }
        *displayed = retained.clone();
    } else {
        *displayed = retained.clone();
    }
}
/// The longest a slider goes without sending the value it is showing.
///
/// A drag produces a pointer event per frame. Each one used to spawn a process or write a file
/// and then re-read the whole machine — every audio endpoint, every network property, the
/// Bluetooth listing — which made moving a volume slider by far the most expensive thing this
/// panel does. Seventy-five milliseconds is under what anyone feels as lag on a slider and an
/// order of magnitude fewer writes.
const SLIDER_WRITE: Duration = Duration::from_millis(75);
/// How long after the last write the reading is checked against what was asked for.
///
/// A write is a request, not a result: a daemon can clamp it, a device can refuse it, and a
/// backlight can have no permission to be written at all. This is how long the machine is given
/// to answer before the panel shows what it actually did.
const SLIDER_SETTLE: Duration = Duration::from_millis(250);
/// How far one arrow key moves a slider.
///
/// One percent, the same step the bar's wheel uses: fine enough to land exactly where you meant,
/// and the key's own repeat rate supplies the speed when you hold it.
const SLIDER_STEP: i16 = 1;

/// A slider value the user is holding that the machine has not confirmed yet.
///
/// The panel draws this rather than the last reading: a slider that snapped back between the
/// pointer moving and the write landing is one that stutters under the hand holding it, and the
/// three-second poll would otherwise overwrite a drag in progress with a value from before it
/// started.
#[derive(Debug, Clone, Copy)]
struct SliderDraft {
    /// Which control it belongs to, by identity rather than by row: rows are rebuilt constantly,
    /// and an index would address a different control the moment one appeared above it.
    id: ControlId,
    /// What the panel is showing under the hand.
    percent: u8,
    /// The last value actually sent, so a release with nothing new does not send it twice.
    sent: Option<u8>,
    /// When the next write may go out.
    next_write: Instant,
    /// When the reading is checked against what was asked for. Set only once the hand lets go:
    /// checking mid-drag would compare against a value the user has already moved past.
    settles_at: Option<Instant>,
}

/// What a field looks like on screen: its own text or its marks, with the caret in it.
///
/// The caret is drawn at the character the cursor is on rather than always at the end, which is
/// the only thing that makes moving it visible in a masked field — every mark looks the same, so
/// without it a user pressing left would see nothing happen at all.
fn shown(field: &TextInput) -> String {
    field.display_text()
}

#[derive(Clone)]
pub(crate) struct ControlCenterSnapshot {
    pub(crate) bus_available: bool,
    pub(crate) audio: AudioState,
    /// Absent means this reading was not asked to cover it, which is not the same as empty: the
    /// panel keeps what it had rather than blanking a list it simply did not re-read.
    pub(crate) outputs: Option<Vec<Device>>,
    pub(crate) inputs: Option<Vec<Device>>,
    pub(crate) streams: Option<Vec<Stream>>,
    pub(crate) networks: Option<Vec<Network>>,
    /// When the adapter last finished looking, which is the one thing that says a scan is over.
    /// Absent means the reading did not cover it — the same "keep what you have" every other
    /// optional field here means.
    pub(crate) wifi_last_scan: Option<i64>,
    pub(crate) adapters: Vec<NetworkDevice>,
    pub(crate) bluetooth_adapter: Option<AdapterInfo>,
    pub(crate) wired_profiles: Option<Vec<Profile>>,
    pub(crate) bluetooth_devices: Option<Vec<BluetoothDevice>>,
    pub(crate) brightness: Option<Brightness>,
    pub(crate) services: SystemServices,
    pub(crate) uptime: Option<String>,
}

/// A player can acknowledge SetPosition before its Position property catches up.
/// Keep the preview through stale replies, but never hide a refusal indefinitely.
#[derive(Clone, Copy)]
struct PendingSeek {
    origin: Option<f64>,
    seconds: f64,
    started: Instant,
    deadline: Instant,
}

impl PendingSeek {
    fn settled(&self, next: &NowPlaying, now: Instant) -> bool {
        let Some(position) = next.position else {
            return false;
        };
        let dt = now.saturating_duration_since(self.started).as_secs_f64();
        let rate = if next.controls.playing {
            next.rate
        } else {
            0.0
        };
        let expected = (self.seconds + dt * rate).clamp(0.0, next.length);
        let target_delta = (position - expected).abs();
        if target_delta <= 0.5 {
            return true;
        }
        // Streams (e.g. HLS/DASH in browsers) often snap seeks to a nearby keyframe.
        // Accept a reply within 3s of the requested trajectory when it clearly left
        // the pre-seek position behind, rather than freezing the clock until deadline.
        let Some(origin) = self.origin else {
            return false;
        };
        let origin_expected = (origin + dt * rate).clamp(0.0, next.length);
        target_delta <= 3.0 && target_delta < (position - origin_expected).abs()
    }
}

#[derive(Default)]
struct NotificationCache {
    ages: Vec<String>,
    actions: Vec<Vec<NotificationAction>>,
    app_name_widths: Vec<f32>,
    action_widths: Vec<Vec<f32>>,
    body_lines: Vec<u16>,
    geometries: Vec<Option<ConstrainedTextGeometry>>,
    images: Vec<Option<Arc<IconPixels>>>,
}

pub(crate) struct ControlCenterFeature {
    media_client: Option<media_ipc::Client>,
    media: Option<NowPlaying>,
    media_tick: Option<Instant>,
    media_drag: Option<f64>,
    pending_seek: Option<PendingSeek>,
    media_source_index: Option<usize>,
    notification_client: Option<notification_panel_ipc::Client>,
    notif_source_index: Option<usize>,
    notifications: NotificationSnapshot,
    notif_cache: NotificationCache,
    notif_scroll: f32,
    notif_expanded: HashSet<NotificationId>,
    notif_openings: HashMap<NotificationId, Instant>,
    notif_dismiss_successor: Option<(NotificationId, Option<NotificationId>)>,
    notif_rasterizer: Option<FontRasterizer>,
    /// The main context the bus dispatches through, and which this overlay's poll cycle drives.
    ///
    /// A synchronous property read works without one, which is why the panel could be built
    /// before this existed. Anything arriving unprompted — a signal, an incoming method call on an
    /// object this shell exports — needs a context somebody iterates, and GLib's default one is
    /// iterated by nobody here.
    context: Option<GlibContext>,
    /// The acquired poll transaction for the cycle in flight, between `prepare_sources` and
    /// `sources_ready`. Held rather than passed, because the session hands descriptors around by
    /// index and knows nothing about what produced them.
    plan: Option<GlibPoll>,
    worker: Option<RefreshWorker>,
    applied_generation: u64,
    pending_refresh: bool,
    prefetch_pending: bool,
    /// A level whose write has been let go of and whose reading has not come back yet.
    ///
    /// Kept rather than read for, because the reading that answers it is the worker's. The panel
    /// runs its own connection to the sound server for anything it asks on this thread, and that
    /// connection has its own cache of what every level is set to — filled by the change coming
    /// back around from a write made on the *other* one. Asked here a quarter of a second after
    /// the hand let go, it answers with the value from before the write, which the panel then
    /// adopts: the slider jumps back, and the log says the machine refused a change it had
    /// already made.
    settled: Option<(ControlId, u8)>,
    pending_actions: VecDeque<WorkerAction>,
    /// The system bus, absent when there is none to reach. Without it the network, Bluetooth,
    /// and power rows simply do not appear — the panel still offers whatever else it can.
    bus: Option<SystemBus>,
    audio: AudioState,
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    /// What each application is playing at. Re-read with the rest, since a program that starts
    /// or stops playing changes the panel's contents rather than one of its values.
    streams: Vec<Stream>,
    /// The installed programs, so a playback stream can be matched to the desktop entry that
    /// knows what its icon is called.
    ///
    /// Read at most once per panel, and only when something is playing: scanning the desktop
    /// files is the most expensive read here, and unlike a level it does not change while a
    /// panel is open. `None` is "not asked yet" and is what makes the read lazy — an empty
    /// answer is a machine with no desktop files, which must not be asked again every rebuild.
    apps: Option<Vec<AppEntry>>,
    /// What is in range. Empty when the radio is off, which is also when the list is not offered.
    networks: Vec<Network>,
    scan: ScanWindow,
    spin: Spinner,
    /// When a Bluetooth discovery this panel started is given up on.
    ///
    /// The one radio whose looking has no end of its own: a Wi-Fi scan is a burst the daemon
    /// finishes, and a discovery runs until something stops it. Left alone it ran for as long as
    /// the panel was open, which is a radio kept awake by a button somebody pressed once.
    bluetooth_deadline: Option<Instant>,
    last_nonempty_networks: Vec<Network>,
    /// What the adapter knows about. Empty when the radio is off, which is also when it is not
    /// offered.
    bluetooth_devices: Vec<BluetoothDevice>,
    /// This machine's own adapters, which answer a different question than the network list: not
    /// "what can I join" but "which part of this is broken".
    adapters: Vec<NetworkDevice>,
    /// The Bluetooth adapter itself, absent on a machine with none.
    bluetooth_adapter: Option<AdapterInfo>,
    /// The saved wired profiles. Only offered when there is more than one to choose between.
    wired_profiles: Vec<Profile>,
    /// Active tab in the unified Control Center left sidebar.
    tab: Tab,
    brightness: Option<Brightness>,
    services: SystemServices,
    /// How many whole lines the body is scrolled past. Lines, not pixels: overlay text has no
    /// clip, so a row half off the top would draw straight through the card above it.
    scroll: usize,
    /// How long the machine has been up.
    uptime: Option<String>,
    /// Last frame's measurement of the field being typed into, and the font's own line metrics.
    /// A caret and a selection are drawn from where the glyphs actually landed, so both arrive
    /// from the renderer rather than being assumed here.
    field_cursor_map: Option<TextCursorMap>,
    field_metrics: Option<LineMetrics>,
    /// What the pointer is doing to a prompt's field, when one is up.
    pointer_edit: editor::EditorPointer,
    /// The audio subscription, so a level changed by anything else reaches the panel without it
    /// having to ask. Absent where there is no PulseAudio client to subscribe with.
    ///
    /// Preferred over polling wherever it exists: an event says what moved the moment it moves,
    /// and a poll interval short enough to feel the same would be a panel that spends its life
    /// asking questions whose answer has not changed.
    audio_events: Option<AudioEvents>,
    audio_retry_at: Instant,
    audio_helpers: crate::platform::process::Helpers,
    /// Where the audio descriptor landed in what this cycle asked to watch, so its result is
    /// told apart from the bus's.
    /// How many of this cycle's descriptors belong to the bus. GLib refuses a result count that
    /// is not exactly its own, so anything appended after them has to be sliced off first.
    bus_sources: usize,
    /// When the polled readings next fall due.
    ///
    /// Deadlines rather than counters: a cycle woken by a keystroke must not advance them, or a
    /// panel somebody is typing into would poll far more often than one nobody is touching.
    next_network: Instant,
    next_uptime: Instant,
    /// This panel's own clock, started when it opened. What a scan indicator's phase is measured
    /// against: whether an adapter is scanning is a fact about the machine, and how far round the
    /// dot has got is a fact about this frame.
    rows: Vec<Control>,
    tab_header: Option<TabHeader>,
    pointer_hover: Option<ControlTarget>,
    /// Where the pointer is, while it is on this panel at all.
    ///
    /// Kept beside `pointer_hover` rather than derived from it: a target says which control
    /// answers a press, and the beam is owed to a field that answers none — hovering the band a
    /// question is typed into resolves to no target at all, by design.
    pointer: Option<(f32, f32)>,
    keyboard_focus: Option<ControlTarget>,
    /// True while a press is held on a slider, so dragging across the track keeps setting it.
    dragging: Option<usize>,
    /// The slider value being held, if one is. At most one: a pointer can only drag one track.
    draft: Option<SliderDraft>,
    /// What the user has typed into a prompt that wants a code or a password.
    ///
    /// One field, because only one question is ever open: the two agents cannot both be asking,
    /// since a person can only answer one thing at a time and the second is refused while the
    /// first is up.
    ///
    /// A full text field rather than a string that only grows: a generated wireless passphrase is
    /// forty characters out of a password manager, and typing it by hand because the prompt
    /// cannot paste is the whole reason people write them down instead.
    typed: TextInput,
    /// Whether the open password question is showing what has been typed into it.
    ///
    /// Only the single-field questions carry the control that sets this, and every question puts
    /// it back down at both ends: one that opened revealed because the last one was would put a
    /// passphrase on a screen nobody asked to show.
    revealed: bool,
    /// The secret agent this shell exports, registered for as long as the panel is open.
    secret_agent: Option<SecretAgent>,
    /// The network asking for its password, and the reply NetworkManager is waiting on.
    pending_secret: Option<PendingSecret>,
    pending_wifi_password: Option<String>,
    pending_wifi_attempt: Option<(String, bool, Instant)>,
    /// The device being paired, connected or disconnected: its path, the state that was asked
    /// for, and when to stop waiting. The same mark a network being joined leaves, for the same
    /// reason — pairing waits on a person comparing a code against another screen, and a row
    /// that still offers to pair while that is happening is a row saying nothing was pressed.
    pending_bluetooth_attempt: Option<(String, DeviceAim, Instant)>,
    /// The enterprise network being joined, if one is. Started by pressing it rather than by
    /// anything asking: there is no profile yet for NetworkManager to request secrets against.
    joining: Option<String>,
    /// The account name for that network, kept apart from `typed` so switching fields does not
    /// lose whichever one is not in front.
    identity: TextInput,
    /// Which of the two fields the keys are going into.
    typing_password: bool,
    /// The open question, held apart from the rows because it is a modal.
    ///
    /// It used to be inserted among them, which put a secret into something shaped exactly like
    /// the switches around it and scrolled it away with them. A row here would now be a control
    /// behind its own scrim.
    prompt: Option<Control>,
    /// Which part of that question the pointer is on. Its own field rather than `pointer_hover`,
    /// because the panel behind answers nothing while the question is up and the two must not be
    /// able to hold a highlight at the same time.
    prompt_hover: Option<PromptTarget>,
    /// What the last attempt to join reported, shown between the field and the answers.
    ///
    /// Always one of the fixed reasons above, never text a process printed: the modal is the one
    /// place a passphrase has just been, and a message quoted from `nmcli` is a message that could
    /// be quoting the argument it was handed.
    prompt_error: Option<String>,
    /// The join the open question is waiting on, and when waiting stops meaning anything.
    ///
    /// This is what keeps the modal up. Pressing Connect used to close it, which made a refused
    /// passphrase indistinguishable from a joined network — the question simply vanished either
    /// way. While this is set the question stays open in its busy state, Connect refuses a second
    /// press and is drawn refusing it, and only a report closes the question or fills the line
    /// above. The deadline is the answer that never came, not the only signal there is.
    ///
    /// Distinct from `pending_wifi_attempt`, which marks the row behind busy and settles on the
    /// network list showing the network active. That is the panel catching up; this is a person
    /// standing at a dialog waiting to be told.
    prompt_attempt: Option<Instant>,
    /// Clipboard work the session has not collected yet.
    pending_clipboard: Option<OverlayClipboardIntent>,
    theme: Theme,
    language: Language,
    width: i32,
    height: i32,
    /// The screen x the panel centers itself on: the middle of the bar module that opened it.
    /// Zero when nothing said — the panel then sits at the left margin, as the reference's does.
    anchor_x: f32,
    /// Where the bar that opened this panel ends, which is what the panel hangs under.
    ///
    /// Given by that bar rather than known here. This process used to hold the bar's height as a
    /// number of its own, which was a copy of something in another process — and it became wrong
    /// the first time a file changed the bar's margins.
    bar_bottom: f32,
    #[cfg(test)]
    settings_requested: bool,
}

fn reveals_networks(before: Option<Section>, after: Option<Section>) -> bool {
    after == Some(Section::Wifi) && before != after
}

impl Default for ControlCenterFeature {
    fn default() -> Self {
        let context = GlibContext::new();
        let audio_helpers = crate::platform::process::Helpers::default();
        // Connected with the context as thread-default, which is what binds everything the
        // connection later delivers to this overlay's poll cycle rather than to nowhere.
        let bus = match context.as_ref() {
            Some(context) => context.with_thread_default(SystemBus::connect),
            None => None,
        };
        // The panel opens with every section closed, so none of the lists a section hides is on
        // screen yet. Reading them here is the same work the three-second reading stopped doing
        // for the same reason — and here it is worse, because it is the delay between pressing
        // the control and seeing the panel: a wireless scan, two device listings, the streams and
        // the Bluetooth enumeration are about thirty-three milliseconds of it.
        //
        // Opening a section asks for its list, which is what makes leaving them out safe.
        let mut feature = Self {
            media_client: None,
            media: None,
            media_tick: None,
            media_drag: None,
            pending_seek: None,
            media_source_index: None,
            notification_client: None,
            notif_source_index: None,
            notifications: NotificationSnapshot::default(),
            notif_cache: NotificationCache::default(),
            notif_scroll: 0.0,
            notif_expanded: HashSet::new(),
            notif_openings: HashMap::new(),
            notif_dismiss_successor: None,
            notif_rasterizer: None,
            field_cursor_map: None,
            field_metrics: None,
            pointer_edit: editor::EditorPointer::default(),
            audio: audio::query(&audio_helpers),
            outputs: Vec::new(),
            inputs: Vec::new(),
            streams: Vec::new(),
            apps: None,
            networks: Vec::new(),
            scan: ScanWindow::default(),
            spin: Spinner::default(),
            bluetooth_deadline: None,
            last_nonempty_networks: Vec::new(),
            bluetooth_devices: Vec::new(),
            adapters: bus
                .as_ref()
                .map(network_devices::devices)
                .unwrap_or_default(),
            bluetooth_adapter: bus.as_ref().and_then(bluetooth::adapter),
            wired_profiles: bus
                .as_ref()
                .map(network_devices::profiles)
                .unwrap_or_default(),
            brightness: backlight::read(),
            services: bus.as_ref().map(system_services::read).unwrap_or_default(),
            scroll: 0,
            uptime: crate::platform::system_stats::uptime(),
            // On this overlay's own context, so the signals arrive on the same turn as the bus's
            // do and the subscription needs no descriptor of its own.
            audio_events: context
                .as_ref()
                .and_then(|context| AudioEvents::start(context, &audio_helpers)),
            audio_retry_at: Instant::now() + Duration::from_secs(5),
            audio_helpers,
            bus_sources: 0,
            // Due immediately after the first cycle rather than on open: the values above were
            // just read, and re-reading them before anything could have moved would be a poll
            // whose only effect is a second of latency on the first real one.
            next_network: Instant::now() + NETWORK_POLL,
            next_uptime: Instant::now() + UPTIME_POLL,
            bus,
            context,
            plan: None,
            worker: RefreshWorker::new(),
            applied_generation: 0,
            pending_refresh: false,
            prefetch_pending: false,
            settled: None,
            pending_actions: VecDeque::new(),
            typed: TextInput::default().sensitive(),
            revealed: false,
            secret_agent: None,
            pending_secret: None,
            pending_wifi_password: None,
            pending_wifi_attempt: None,
            pending_bluetooth_attempt: None,
            joining: None,
            identity: TextInput::default().sensitive(),
            typing_password: false,
            prompt: None,
            prompt_hover: None,
            prompt_error: None,
            prompt_attempt: None,
            pending_clipboard: None,
            tab: Tab::Home,
            rows: Vec::new(),
            tab_header: None,
            pointer_hover: None,
            pointer: None,
            keyboard_focus: None,
            dragging: None,
            draft: None,
            theme: preferences::current_theme(),
            language: Language::En,
            width: 0,
            height: 0,
            anchor_x: 0.0,
            bar_bottom: super::scene::BAR_BOTTOM_FALLBACK,
            #[cfg(test)]
            settings_requested: false,
        };
        // Registered after the first read, so a question that arrives immediately finds a panel
        // whose rows already exist to be drawn beside. Only the secret agent: pairing is answered
        // by the resident shell, which is up whether this panel is or not.
        feature.secret_agent = feature.bus.as_ref().and_then(SecretAgent::register);
        feature.rebuild();
        feature
    }
}

/// Whether this section change is the moment to ask the adapter to look again.
///
/// Opening the network list is the one moment somebody is definitely looking at it. Closing it is
/// not, and neither is opening any other section: a scan keeps the radio busy, and running one to
/// refresh a list nobody can see is battery spent on nothing.
fn same_action_resource(left: &WorkerAction, right: &WorkerAction) -> bool {
    let (WorkerAction::Intent(left), WorkerAction::Intent(right)) = (left, right) else {
        return false;
    };
    match (left, right) {
        (ControlIntent::SetVolume { .. }, ControlIntent::SetVolume { .. })
        | (ControlIntent::SetBrightness { .. }, ControlIntent::SetBrightness { .. })
        | (ControlIntent::SetWireless(_), ControlIntent::SetWireless(_))
        | (ControlIntent::SetBluetooth(_), ControlIntent::SetBluetooth(_)) => true,
        (
            ControlIntent::SetStreamVolume { id: a, .. },
            ControlIntent::SetStreamVolume { id: b, .. },
        ) => a == b,
        _ => false,
    }
}

impl ControlCenterFeature {
    /// Takes what the bar that opened this panel said about itself.
    ///
    /// Both or neither, and neither is what a `controlcenter` typed by hand gives: it has no bar
    /// behind it to ask, and the panel keeps its resting place.
    fn opened_from_a_bar(&mut self, anchor_x: Option<i32>, bar_bottom: Option<i32>) {
        if let Some(anchor_x) = anchor_x {
            self.anchor_x = anchor_x as f32;
        }
        if let Some(bar_bottom) = bar_bottom {
            self.bar_bottom = bar_bottom as f32;
        }
    }

    fn layout(&self) -> Layout {
        self.layout_at(self.width, self.height)
    }

    fn layout_at(&self, width: i32, height: i32) -> Layout {
        Layout::anchored_tab(
            width,
            height,
            self.anchor_x,
            self.bar_bottom,
            self.tab,
            &self.rows,
            self.scroll,
        )
        .with_header_toggle(
            self.tab_header
                .as_ref()
                .is_some_and(TabHeader::has_enabled_toggle),
        )
        .with_media(&self.rows, height, self.scroll, self.media.as_ref())
        .with_language(self.language)
    }

    fn open_section(&self) -> Option<Section> {
        self.tab.section()
    }

    fn open_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.scroll = 0;
        self.notif_scroll = 0.0;
        if tab == Tab::Notifications {
            self.rebuild_notification_cache();
            let _ = self.send_notification_command(NotificationCommand::SetVisible(true));
        } else if tab == Tab::Wifi
            && wifi_scan_available(
                self.services.wireless_enabled,
                &self.adapters,
                self.scan.is_running(),
            )
        {
            self.rescan_wifi();
        }
        self.pending_refresh = self.prefetch_pending || tab.section().is_some();
        if self.pending_refresh {
            self.flush_pending_actions();
        }
        self.rebuild();
    }

    fn switch_tab(&mut self, next: Tab) -> OverlayEffect {
        if next == self.tab {
            return OverlayEffect::None;
        }
        let before = self.tab;
        if before == Tab::Wifi {
            self.scan.stop();
        }
        if before == Tab::Notifications {
            self.notif_openings.clear();
            self.notif_dismiss_successor = None;
            let _ = self.send_notification_command(NotificationCommand::SetVisible(false));
        }
        self.tab = next;
        self.scroll = 0;
        self.dragging = None;
        self.media_drag = None;
        if next == Tab::Notifications {
            self.notif_scroll = 0.0;
            self.rebuild_notification_cache();
            let _ = self.send_notification_command(NotificationCommand::SetVisible(true));
        }
        if wifi_scan_eligible(
            before.section(),
            next.section(),
            self.services.wireless_enabled,
            &self.adapters,
            self.scan.is_running(),
        ) {
            self.rescan_wifi();
        }
        let now = Instant::now();
        if next.section().is_some()
            || (before == Tab::Notifications && next == Tab::Home && now >= self.next_network)
        {
            self.pending_refresh = true;
            self.flush_pending_actions();
        }
        self.arm_media_tick(now);
        self.rebuild();
        self.reconcile_pointer_hover();
        OverlayEffect::Redraw
    }

    fn send_notification_command(&mut self, command: NotificationCommand) -> OverlayEffect {
        let Some(client) = self.notification_client.as_mut() else {
            return OverlayEffect::None;
        };
        let sent = client.send(command);
        if !sent && client.is_closed() {
            self.notification_client = None;
            if self.notifications.available {
                let badge_before = (
                    self.notifications.dnd_enabled,
                    self.notifications.unread_count > 0,
                );
                self.notifications = NotificationSnapshot::default();
                self.notif_expanded.clear();
                self.notif_openings.clear();
                self.notif_dismiss_successor = None;
                self.notif_scroll = 0.0;
                self.notif_cache = NotificationCache::default();
                if self.tab == Tab::Notifications {
                    self.reconcile_pointer_hover();
                    return OverlayEffect::Redraw;
                }
                if badge_before.0 || badge_before.1 {
                    return OverlayEffect::Redraw;
                }
            }
        }
        OverlayEffect::None
    }

    fn notifications_ready(&mut self, ready: bool) -> bool {
        if !ready {
            return false;
        }
        let Some(client) = self.notification_client.as_mut() else {
            return false;
        };
        let snapshot = client.poll_ready();
        let badge_before = (
            self.notifications.dnd_enabled,
            self.notifications.unread_count > 0,
        );
        if client.is_closed() {
            self.notification_client = None;
            if self.notifications.available {
                self.notifications = NotificationSnapshot::default();
                self.notif_expanded.clear();
                self.notif_openings.clear();
                self.notif_dismiss_successor = None;
                self.notif_scroll = 0.0;
                self.notif_cache = NotificationCache::default();
                if self.tab == Tab::Notifications {
                    self.reconcile_pointer_hover();
                    return true;
                }
                return badge_before.0 || badge_before.1;
            }
            return false;
        }
        let Some(snapshot) = snapshot else {
            return false;
        };
        self.notif_expanded
            .retain(|id| snapshot.records.iter().any(|entry| entry.id == *id));
        self.notif_openings
            .retain(|id, _| snapshot.records.iter().any(|entry| entry.id == *id));
        if self.tab != Tab::Notifications {
            self.notif_dismiss_successor = None;
            self.notifications = snapshot;
            self.notif_cache = NotificationCache::default();
            let badge_after = (
                self.notifications.dnd_enabled,
                self.notifications.unread_count > 0,
            );
            return badge_after != badge_before;
        }
        let mut focus_replaced = false;
        if let Some(focused_id) = self.focused_notification_id()
            && !snapshot.records.iter().any(|entry| entry.id == focused_id)
        {
            focus_replaced = true;
            let successor = self
                .notif_dismiss_successor
                .take()
                .filter(|(dismissed, _)| *dismissed == focused_id)
                .and_then(|(_, next)| next)
                .filter(|next| snapshot.records.iter().any(|entry| entry.id == *next))
                .or_else(|| snapshot.records.last().map(|entry| entry.id));
            self.keyboard_focus = successor.map(|id| {
                ControlTarget::Notification(NotificationTarget::Card(id, CardZone::Surface))
            });
        } else if snapshot.records.is_empty() {
            self.notif_dismiss_successor = None;
        }
        self.notifications = snapshot;
        self.rebuild_notification_cache();
        let records = self.notification_records();
        self.notif_scroll = if focus_replaced {
            scene::notifications::offset_for_focus(
                self.layout(),
                self.notif_scroll,
                &records,
                self.focused_notification_id(),
            )
        } else {
            scene::notifications::clamp_scroll(self.layout(), self.notif_scroll, &records)
        };
        let live_targets = self.targets_for_keyboard();
        if self
            .keyboard_focus
            .is_some_and(|focus| !live_targets.contains(&focus))
        {
            self.keyboard_focus = None;
        }
        self.reconcile_pointer_hover();
        true
    }

    fn rebuild_notification_cache(&mut self) {
        if self.notifications.records.is_empty() {
            self.notif_cache = NotificationCache::default();
            return;
        }
        if self.notif_rasterizer.is_none() {
            self.notif_rasterizer = FontRasterizer::with_ui_font_family(
                preferences::session_config()
                    .font_family()
                    .map(str::to_owned),
            )
            .ok();
        }
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let count = self.notifications.records.len();
        let mut cache = NotificationCache {
            ages: Vec::with_capacity(count),
            actions: Vec::with_capacity(count),
            app_name_widths: Vec::with_capacity(count),
            action_widths: Vec::with_capacity(count),
            body_lines: Vec::with_capacity(count),
            geometries: Vec::with_capacity(count),
            images: Vec::with_capacity(count),
        };
        let language = self.language;
        let mut rasterizer = self.notif_rasterizer.as_mut();
        for entry in &self.notifications.records {
            cache.ages.push(crate::shared::i18n::format_relative_age(
                language,
                now_unix,
                entry.received_unix,
            ));
            let mut actions = if entry.actionable {
                entry.actions.clone()
            } else {
                Vec::new()
            };
            if entry.file.is_some() {
                actions.extend(
                    FileAction::ALL
                        .into_iter()
                        .map(|action| NotificationAction {
                            key: action.key().to_owned(),
                            label: crate::shared::i18n::tr(language, action.label()).to_owned(),
                        }),
                );
            }
            let notif_body_width = scene::notifications::card_body_width().round() as i32;
            let (app_name_width, action_widths, body_lines, geometry) = if let Some(rasterizer) =
                rasterizer.as_deref_mut()
            {
                let app_w = if entry.app_name.is_empty() {
                    0.0
                } else {
                    rasterizer
                        .run_width(TextRunRequest {
                            content: &entry.app_name,
                            font_stack: FontStack::UI,
                            pixel_size: HEADER_SIZE.round() as u32,
                            maximum_width: None,
                            maximum_lines: 1,
                            alignment: TextAlignment::Start,
                            overflow: TextOverflow::Clip,
                            weight: FontWeight::Regular,
                            color: Color::TRANSPARENT,
                            tints: &[],
                        })
                        // Add 2px of slack (matching resident toast measurement) so scale rounding
                        // never ellipsizes a short sender name like "discord" into "disco...".
                        .map_or(0.0, |width| width.ceil() + 2.0)
                };
                let act_w: Vec<f32> = actions
                    .iter()
                    .map(|action| {
                        if action.label.is_empty() {
                            0.0
                        } else {
                            rasterizer
                                .run_width(TextRunRequest {
                                    content: &action.label,
                                    font_stack: FontStack::UI,
                                    pixel_size: HEADER_SIZE.round() as u32,
                                    maximum_width: None,
                                    maximum_lines: 1,
                                    alignment: TextAlignment::Start,
                                    overflow: TextOverflow::Clip,
                                    weight: FontWeight::Medium,
                                    color: Color::TRANSPARENT,
                                    tints: &[],
                                })
                                .unwrap_or(0.0)
                        }
                    })
                    .collect();
                let lines = if entry.body.is_empty() {
                    0
                } else {
                    rasterizer
                        .line_count(TextRunRequest {
                            content: &entry.body,
                            font_stack: FontStack::UI,
                            pixel_size: BODY_SIZE.round() as u32,
                            maximum_width: Some(notif_body_width),
                            maximum_lines: EXPANDED_BODY_LINES,
                            alignment: TextAlignment::Start,
                            overflow: TextOverflow::EndEllipsis,
                            weight: FontWeight::Regular,
                            color: Color::TRANSPARENT,
                            tints: &[],
                        })
                        .unwrap_or(1)
                };
                let expanded = self.notif_expanded.contains(&entry.id);
                let moving = self.notif_openings.contains_key(&entry.id);
                let shaped_lines = if expanded || moving {
                    lines.min(EXPANDED_BODY_LINES)
                } else {
                    lines.min(BODY_LINES)
                };
                let geom =
                    if entry.body_links.is_empty() || entry.body.is_empty() || shaped_lines == 0 {
                        None
                    } else {
                        rasterizer
                            .constrained_geometry(TextRunRequest {
                                content: &entry.body,
                                font_stack: FontStack::UI,
                                pixel_size: BODY_SIZE.round() as u32,
                                maximum_width: Some(notif_body_width),
                                maximum_lines: shaped_lines,
                                alignment: TextAlignment::Start,
                                overflow: TextOverflow::EndEllipsis,
                                weight: FontWeight::Regular,
                                color: Color::TRANSPARENT,
                                tints: &[],
                            })
                            .ok()
                    };
                (app_w, act_w, lines, geom)
            } else {
                (
                    0.0,
                    vec![0.0; actions.len()],
                    u16::from(!entry.body.is_empty()),
                    None,
                )
            };
            cache.actions.push(actions);
            cache.app_name_widths.push(app_name_width);
            cache.action_widths.push(action_widths);
            cache.body_lines.push(body_lines);
            cache.geometries.push(geometry);
            cache.images.push(entry.image.clone());
        }
        self.notif_cache = cache;
    }

    fn focused_notification_id(&self) -> Option<NotificationId> {
        match self.keyboard_focus {
            Some(ControlTarget::Notification(NotificationTarget::Card(id, _))) => Some(id),
            _ => None,
        }
    }

    fn notif_opening_at(&self, id: NotificationId, now: Instant) -> f32 {
        self.notif_openings.get(&id).map_or(1.0, |started| {
            Motion::starting(Duration::ZERO, motion::SHORT)
                .at(now.saturating_duration_since(*started))
        })
    }

    fn notif_opening_remaining(&self, now: Instant) -> Option<Duration> {
        self.notif_openings
            .values()
            .filter_map(|started| {
                motion::SHORT.checked_sub(now.saturating_duration_since(*started))
            })
            .filter(|remaining| !remaining.is_zero())
            .max()
    }

    fn advance_notif_openings(&mut self, now: Instant) -> bool {
        if self.notif_openings.is_empty() {
            return false;
        }
        let before = self.notif_openings.len();
        self.notif_openings
            .retain(|_, started| now.saturating_duration_since(*started) < motion::SHORT);
        let settled = self.notif_openings.len() < before;
        if settled {
            self.rebuild_notification_cache();
        }
        let records = self.notification_records_at(now);
        self.notif_scroll = scene::notifications::offset_for_focus(
            self.layout(),
            self.notif_scroll,
            &records,
            self.focused_notification_id(),
        );
        self.reconcile_pointer_hover();
        true
    }

    fn notification_records(&self) -> Vec<CardRecord<'_>> {
        self.notification_records_at(Instant::now())
    }

    fn notification_records_at(&self, now: Instant) -> Vec<CardRecord<'_>> {
        let focused_id = self.focused_notification_id();
        self.notifications
            .records
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let expanded = self.notif_expanded.contains(&entry.id);
                CardRecord {
                    id: entry.id,
                    app_name: entry.app_name.as_str(),
                    age: self.notif_cache.ages.get(index).map_or("", String::as_str),
                    app_name_width: self
                        .notif_cache
                        .app_name_widths
                        .get(index)
                        .copied()
                        .unwrap_or(0.0),
                    icon_name: entry.app_icon.as_str(),
                    desktop_entry: entry.desktop_entry.as_str(),
                    image: entry.image.as_deref(),
                    summary: entry.summary.as_str(),
                    body: entry.body.as_str(),
                    actions: self
                        .notif_cache
                        .actions
                        .get(index)
                        .map_or(entry.actions.as_slice(), Vec::as_slice),
                    action_widths: self
                        .notif_cache
                        .action_widths
                        .get(index)
                        .map_or(&[][..], Vec::as_slice),
                    links: entry.body_links.as_slice(),
                    urgency: entry.urgency,
                    actionable: entry.actionable || entry.file.is_some(),
                    body_lines: self
                        .notif_cache
                        .body_lines
                        .get(index)
                        .copied()
                        .unwrap_or(u16::from(!entry.body.is_empty())),
                    allows_expansion: true,
                    expiry_fraction: None,
                    focused: focused_id == Some(entry.id),
                    deletes: true,
                    departure: 0.0,
                    arrival: 1.0,
                    opening: self.notif_opening_at(entry.id, now),
                    expanded,
                }
            })
            .collect()
    }

    fn toggle_notification_expanded(
        &mut self,
        id: NotificationId,
        target: Option<bool>,
    ) -> OverlayEffect {
        let Some(index) = self
            .notifications
            .records
            .iter()
            .position(|entry| entry.id == id)
        else {
            return OverlayEffect::None;
        };
        let body_lines = self.notif_cache.body_lines.get(index).copied().unwrap_or(0);
        if body_lines <= BODY_LINES {
            return OverlayEffect::None;
        }
        let was_expanded = self.notif_expanded.contains(&id);
        let next_expanded = target.unwrap_or(!was_expanded);
        if next_expanded == was_expanded {
            return OverlayEffect::None;
        }
        if next_expanded {
            self.notif_expanded.insert(id);
        } else {
            self.notif_expanded.remove(&id);
        }
        let now = Instant::now();
        self.notif_openings.insert(id, now);
        self.notif_expanded.retain(|live| {
            self.notifications
                .records
                .iter()
                .any(|entry| entry.id == *live)
        });
        self.notif_openings.retain(|live, _| {
            self.notifications
                .records
                .iter()
                .any(|entry| entry.id == *live)
        });
        self.rebuild_notification_cache();
        let records = self.notification_records_at(now);
        self.notif_scroll = scene::notifications::offset_for_focus(
            self.layout(),
            self.notif_scroll,
            &records,
            self.focused_notification_id(),
        );
        self.reconcile_pointer_hover();
        OverlayEffect::Redraw
    }

    fn dismiss_notification(&mut self, id: NotificationId) -> OverlayEffect {
        if self.focused_notification_id() == Some(id) {
            let successor = self
                .notifications
                .records
                .iter()
                .position(|entry| entry.id == id)
                .and_then(|index| {
                    self.notifications
                        .records
                        .get(index + 1)
                        .or_else(|| {
                            index
                                .checked_sub(1)
                                .and_then(|prev| self.notifications.records.get(prev))
                        })
                        .map(|entry| entry.id)
                });
            self.notif_dismiss_successor = Some((id, successor));
        }
        self.send_notification_command(NotificationCommand::Dismiss(id))
    }

    fn resolve_pointer_hover(&self, x: f32, y: f32) -> Option<ControlTarget> {
        let layout = self.layout();
        if let Some(target) = layout.target_at(x, y, &self.rows) {
            return Some(target);
        }
        if self.tab != Tab::Notifications {
            return None;
        }
        let records = self.notification_records();
        let raw = scene::notifications::target_at(
            layout,
            x,
            y,
            self.notifications.available,
            &records,
            self.notif_scroll,
        )?;
        let refined = match raw {
            NotificationTarget::Card(id, CardZone::Body) => {
                let row = scene::notifications::rows(layout, &records, self.notif_scroll)
                    .into_iter()
                    .find(|row| row.id == id)?;
                let record = records.get(row.index)?;
                let has_default = record.actionable
                    && record
                        .actions
                        .iter()
                        .any(|action| action.key == DEFAULT_ACTION);
                let zone = match self
                    .notif_cache
                    .geometries
                    .get(row.index)
                    .and_then(Option::as_ref)
                {
                    Some(geometry) => {
                        let (bx, by) = row.card.body_position(x, y);
                        match resolve_body_activation(record.links, geometry, bx, by, has_default) {
                            BodyActivation::Link(_) => CardZone::Body,
                            BodyActivation::DefaultAction => CardZone::WholeCard,
                            BodyActivation::Inert => CardZone::Surface,
                        }
                    }
                    None if has_default => CardZone::WholeCard,
                    None => CardZone::Surface,
                };
                NotificationTarget::Card(id, zone)
            }
            other => other,
        };
        Some(ControlTarget::Notification(refined))
    }

    fn targets_for_keyboard(&self) -> Vec<ControlTarget> {
        let layout = self.layout();
        let mut targets = layout.targets(&self.rows);
        if self.tab == Tab::Notifications && self.notifications.available {
            targets.push(ControlTarget::Notification(NotificationTarget::Dnd));
            if !self.notifications.records.is_empty() {
                targets.push(ControlTarget::Notification(NotificationTarget::Clear));
                for entry in &self.notifications.records {
                    targets.push(ControlTarget::Notification(NotificationTarget::Card(
                        entry.id,
                        CardZone::Surface,
                    )));
                }
            }
        }
        targets
    }

    fn press_notification(&mut self, x: f32, y: f32) -> OverlayEffect {
        let layout = self.layout();
        let records = self.notification_records();
        let Some(intent) = scene::notifications::hit(
            layout,
            x,
            y,
            self.notifications.available,
            &records,
            self.notif_scroll,
        ) else {
            return OverlayEffect::None;
        };
        match intent {
            CenterIntent::ToggleDoNotDisturb => {
                self.send_notification_command(NotificationCommand::ToggleDnd)
            }
            CenterIntent::ClearHistory => {
                self.notif_dismiss_successor = None;
                self.send_notification_command(NotificationCommand::ClearHistory)
            }
            CenterIntent::Dismiss(id) => self.dismiss_notification(id),
            CenterIntent::InvokeAction { id, key } => {
                self.send_notification_command(NotificationCommand::InvokeAction { id, key })
            }
            CenterIntent::ToggleExpanded(id) => self.toggle_notification_expanded(id, None),
            CenterIntent::PressBody {
                index,
                x,
                y,
                maximum_lines,
            } => {
                let Some(entry) = self.notifications.records.get(index) else {
                    return OverlayEffect::None;
                };
                let has_default = entry.actionable
                    && entry
                        .actions
                        .iter()
                        .any(|action| action.key == DEFAULT_ACTION);
                let live_geometry = if maximum_lines > 0 && !entry.body_links.is_empty() {
                    self.notif_rasterizer.as_mut().and_then(|rasterizer| {
                        rasterizer
                            .constrained_geometry(TextRunRequest {
                                content: &entry.body,
                                font_stack: FontStack::UI,
                                pixel_size: BODY_SIZE.round() as u32,
                                maximum_width: Some(
                                    scene::notifications::card_body_width().round() as i32,
                                ),
                                maximum_lines,
                                alignment: TextAlignment::Start,
                                overflow: TextOverflow::EndEllipsis,
                                weight: FontWeight::Regular,
                                color: Color::TRANSPARENT,
                                tints: &[],
                            })
                            .ok()
                    })
                } else {
                    None
                };
                let geometry = live_geometry.as_ref().or_else(|| {
                    self.notif_cache
                        .geometries
                        .get(index)
                        .and_then(Option::as_ref)
                });
                if let Some(geometry) = geometry {
                    match resolve_body_activation(&entry.body_links, geometry, x, y, has_default) {
                        BodyActivation::Link(target) => {
                            let target = target.to_owned();
                            return self
                                .send_notification_command(NotificationCommand::OpenLink(target));
                        }
                        BodyActivation::DefaultAction => {
                            let id = entry.id;
                            return self.send_notification_command(
                                NotificationCommand::InvokeAction {
                                    id,
                                    key: DEFAULT_ACTION.to_owned(),
                                },
                            );
                        }
                        BodyActivation::Inert => return OverlayEffect::None,
                    }
                }
                if has_default {
                    let id = entry.id;
                    return self.send_notification_command(NotificationCommand::InvokeAction {
                        id,
                        key: DEFAULT_ACTION.to_owned(),
                    });
                }
                OverlayEffect::None
            }
        }
    }

    fn media_action(&mut self, button: MediaButton, fraction: f64) -> OverlayEffect {
        let (Some(state), Some(client)) = (&self.media, &self.media_client) else {
            return OverlayEffect::None;
        };
        if !state.controls.allows(button) {
            return OverlayEffect::None;
        }
        let sent = client.send(mpris::Command {
            generation: state.generation,
            button,
            fraction,
        });
        if sent && button == MediaButton::Seek {
            let now = Instant::now();
            let deadline = now + Duration::from_millis(1500);
            let origin = self
                .pending_seek
                .and_then(|seek| seek.origin)
                .or_else(|| state.elapsed(now));
            self.pending_seek = Some(PendingSeek {
                origin,
                seconds: fraction * state.length,
                started: now,
                deadline,
            });
            self.media_tick = Some(deadline);
            return OverlayEffect::Redraw;
        }
        OverlayEffect::None
    }

    fn media_ready(&mut self, readable: bool, now: Instant) -> bool {
        let update = readable
            .then(|| self.media_client.as_ref()?.receive())
            .flatten();
        let changed = update.is_some();
        if let Some(next) = update {
            if self.media.as_ref().map(|s| s.generation) != next.as_ref().map(|s| s.generation)
                || !next
                    .as_ref()
                    .is_some_and(|s| s.controls.allows(MediaButton::Seek))
            {
                self.media_drag = None;
                self.pending_seek = None;
            } else if let Some(seek) = self.pending_seek
                && next.as_ref().is_some_and(|s| seek.settled(s, now))
            {
                self.pending_seek = None;
            }
            self.media = next;
            let layout = self.layout();
            self.scroll = layout.clamp_scroll(&self.rows, self.scroll);
            if let Some(ControlTarget::Media(button)) = self.keyboard_focus
                && !self
                    .media
                    .as_ref()
                    .is_some_and(|s| s.controls.allows(button))
            {
                self.keyboard_focus = None;
            }
            self.reconcile_pointer_hover();
        }
        let due = self.media_tick.is_some_and(|t| now >= t);
        if changed || due {
            if self.pending_seek.is_some_and(|seek| now >= seek.deadline) {
                self.pending_seek = None;
            }
            self.arm_media_tick(now);
        }
        changed || due
    }

    fn arm_media_tick(&mut self, now: Instant) {
        if let Some(seek) = self.pending_seek {
            self.media_tick = Some(seek.deadline);
            return;
        }
        self.media_tick = self
            .media
            .as_ref()
            .filter(|s| {
                s.controls.playing
                    && s.elapsed(now).is_some_and(|pos| {
                        if s.rate > 0.0 {
                            pos < s.length
                        } else {
                            s.rate < 0.0 && pos > 0.0
                        }
                    })
                    && self.layout().has_media()
            })
            .map(|_| now + Duration::from_secs(1));
    }

    fn rebuild(&mut self) {
        let previous_rows = self.rows.clone();
        let focus_position = self.keyboard_focus.and_then(|focus| {
            self.targets_for_keyboard()
                .iter()
                .position(|target| *target == focus)
        });
        // Derived from whichever question is open rather than set when each one arrives. Three
        // paths open a question and only one of them used to remember; the one that forgot drew
        // a wireless passphrase in clear text on a panel open in whatever room the user is in.
        let secret = self.pending_secret.is_some()
            || self.pending_wifi_password.is_some()
            || self.joining.is_some();
        // Revealed only where a control exists to reveal it: `revealed` is put back down at both
        // ends of every question, so it can only be up while one of those is open.
        self.typed.set_password(secret && !self.revealed);
        // Read once, and only once something is actually playing. Scanning every installed
        // desktop file is the most expensive thing this panel does, and a machine with nothing
        // playing has no row that would use the answer.
        if self.apps.is_none() && !self.streams.is_empty() {
            self.apps = Some(apps::discover());
        }
        let (rows, header) = self.content_for_state();
        self.rows = rows;
        self.tab_header = header;
        // The question is not one of them. It is asked on its own scrim in front of the whole
        // panel, so the rows behind it stay exactly the rows the panel had.
        // An attempt already out. Only the two questions that start one can be busy — the agent's
        // is answered over D-Bus and reports through its own request.
        let busy = self.prompt_attempt.is_some();
        self.prompt = if let Some(pending) = self.pending_secret.as_ref() {
            Some(secret_control(
                &pending.request.name,
                &shown(&self.typed),
                self.revealed,
                false,
            ))
        } else if let Some(ssid) = self.pending_wifi_password.as_ref() {
            Some(secret_control(
                ssid,
                &shown(&self.typed),
                self.revealed,
                busy,
            ))
        } else if let Some(ssid) = self.joining.as_ref() {
            Some(enterprise_control(
                ssid,
                &shown(&self.identity),
                &shown(&self.typed),
                busy,
            ))
        } else {
            None
        };
        if self.prompt.is_none() {
            // Nothing to be over, so nothing may still be lit on it. The attempt goes with it:
            // every way out of the question passes through here, and a deadline still armed for a
            // dialog nobody can see would report a reason to nowhere.
            self.prompt_hover = None;
            self.prompt_error = None;
            self.prompt_attempt = None;
        }
        let layout = self.layout();
        self.scroll = layout.clamp_scroll(&self.rows, self.scroll);
        let targets = self.targets_for_keyboard();
        self.keyboard_focus = focus_position
            .and_then(|position| targets.get(position.min(targets.len().saturating_sub(1))))
            .copied();
        if self.rows != previous_rows {
            self.reconcile_pointer_hover();
        }
    }

    /// Puts the hover back on whatever now sits under a pointer that never moved.
    ///
    /// Rows changing is not the pointer leaving. Pressing a card opens its section and rewrites
    /// the list under a stationary pointer, and a hover dropped there stays dropped until the
    /// user jiggles the mouse — the panel goes dark under the very control that was just
    /// pressed. Re-resolved against the rows that exist now, exactly as `reconcile_toast_hover`
    /// does for a column a new arrival reshuffled.
    ///
    /// Cleared only where there is genuinely nothing to light: no pointer on the surface, or a
    /// question owning it, since nothing behind that scrim answers a press.
    fn reconcile_pointer_hover(&mut self) {
        self.pointer_hover = match self.pointer {
            Some((x, y)) if self.prompt.is_none() => self.resolve_pointer_hover(x, y),
            _ => None,
        };
    }

    /// Rebuilds, and reports whether what the panel actually draws moved.
    ///
    /// Compared rather than assumed. A reading can change without changing a single row — a
    /// signal strength that rounds to the same bar, a byte counter behind a figure shown in
    /// megabytes — and repainting on those would fight the hover under the pointer and redraw a
    /// still picture every three seconds.
    fn rebuilt_changed(&mut self) -> bool {
        let rows = self.rows.clone();
        let header = self.tab_header.clone();
        // The question too, now that it is not one of the rows: a change in what it asks is a
        // change to what the screen shows, and comparing only the rows behind it would miss it.
        let asked = self.prompt.clone();
        self.rebuild();
        self.rows != rows || self.tab_header != header || self.prompt != asked
    }

    fn settle_wifi_attempt(&mut self, now: Instant) -> bool {
        let settled =
            self.pending_wifi_attempt
                .as_ref()
                .is_some_and(|(ssid, desired, deadline)| {
                    self.networks
                        .iter()
                        .any(|network| network.ssid == *ssid && network.active == *desired)
                        || now >= *deadline
                });
        if settled {
            self.pending_wifi_attempt = None;
        }
        settled
    }

    /// How long until the machine is read again.
    fn network_poll(&self) -> Duration {
        match self.pending_bluetooth_attempt.is_some() {
            true => ATTEMPT_SETTLE,
            false => NETWORK_POLL,
        }
    }

    /// Whether the adapter has done what was asked of it, or the wait has run out.
    ///
    /// Settled on what the adapter reports rather than on the call returning: `Pair` returns when
    /// BlueZ is done with it, and what the panel is drawing is the device's own state.
    fn settle_bluetooth_attempt(&mut self, now: Instant) -> bool {
        let Some((path, aim, deadline)) = self.pending_bluetooth_attempt.clone() else {
            return false;
        };
        let reached = |aim: DeviceAim, devices: &[BluetoothDevice]| {
            devices
                .iter()
                .any(|device| device.path == path && aim.reached(device))
        };
        let done = reached(aim, &self.bluetooth_devices);
        if !done && now < deadline {
            return false;
        }
        self.pending_bluetooth_attempt = None;
        // Pairing is half the act. BlueZ bonds and stops there — it raises a link to do the
        // bonding, which is why a device reads as connected for a moment and then drops — so a
        // pairing that worked leaves a device the user asked to use sitting there unused, waiting
        // for a second press nobody knew was owed. The panel takes that press itself.
        //
        // Only on a pairing that actually landed, and only when the link is not already up: a
        // device that came up with the bonding needs nothing, and a pairing that ran out of time
        // is not one to chase.
        // Whatever the adapter says about the link right now. BlueZ raises one to do the bonding
        // and drops it when the bonding ends, so a reading taken inside that second says the act
        // is already finished — and what follows it is a device bonded and idle.
        if done && aim == DeviceAim::Pair {
            self.pending_bluetooth_attempt = Some((
                path.clone(),
                DeviceAim::Connect,
                now + DeviceAim::Connect.deadline(),
            ));
            // Named rather than left to be read again, for the same reason: asked to choose from
            // a reading taken inside that second, the worker chooses to disconnect.
            self.submit_external(WorkerAction::Intent(
                ControlIntent::ConnectBluetoothDevice { path },
            ));
        }
        true
    }

    /// Re-reads whatever has fallen due, and redraws only if the panel changed.
    fn reconcile(&mut self) -> OverlayEffect {
        let now = Instant::now();
        let mut due = self.flush_draft(now, false);
        due |= self.settle_draft(now);
        let mut notif_ages_changed = false;
        let network_due = self.tab != Tab::Notifications && now >= self.next_network;
        let uptime_due = now >= self.next_uptime;
        // The slider's own deadlines first: what the user is holding is more urgent than
        // anything on a three-second clock, and settling one changes what the rows say.
        // Skip the 3s device/network poll while sitting on Notifications, keeping only the
        // 60s clock to advance relative notification timestamps.
        if network_due || uptime_due {
            if network_due {
                self.next_network = now + self.network_poll();
                self.pending_refresh = true;
            }
            if uptime_due {
                self.next_uptime = now + UPTIME_POLL;
                if self.tab == Tab::Notifications {
                    if !self.notifications.records.is_empty() {
                        let before_ages = self.notif_cache.ages.clone();
                        self.rebuild_notification_cache();
                        notif_ages_changed = self.notif_cache.ages != before_ages;
                    }
                } else {
                    self.next_network = now + self.network_poll();
                    self.pending_refresh = true;
                }
            }
            due = true;
        }
        self.flush_pending_actions();
        if let Some(worker) = self.worker.as_ref()
            && let Some((generation, snapshot)) = worker.take()
            && generation > self.applied_generation
        {
            self.applied_generation = generation;
            self.audio = snapshot.audio;
            // Each of these is adopted only when the reading covered it. Absent is "not asked",
            // and what the panel already holds is the best answer to that.
            adopt(&mut self.outputs, snapshot.outputs);
            adopt(&mut self.inputs, snapshot.inputs);
            adopt(&mut self.streams, snapshot.streams);
            if snapshot.bus_available {
                self.services = snapshot.services;
                self.adapters = snapshot.adapters;
                self.bluetooth_adapter = snapshot.bluetooth_adapter;
                adopt(&mut self.wired_profiles, snapshot.wired_profiles);
                adopt(&mut self.bluetooth_devices, snapshot.bluetooth_devices);
            }
            self.brightness = snapshot.brightness;
            if let Some(networks) = snapshot.networks {
                retain_wifi_answer(
                    &mut self.last_nonempty_networks,
                    &mut self.networks,
                    networks,
                    self.scan.is_running(),
                );
            }
            self.settle_wifi_scan(snapshot.wifi_last_scan);
            self.uptime = snapshot.uptime;
            // The demand is cleared where it is submitted, not here. A reading answers the
            // request that produced it and says nothing about one made since — and one made
            // since is exactly what a demand still standing here is, because `flush` above only
            // leaves it standing when the worker was too busy to take it. Clearing it dropped
            // that request, and whatever asked for it waited for the next three-second turn.
            self.settle_wifi_attempt(now);
            self.settle_bluetooth_attempt(now);
            // After the readings above are in, because what it compares is what they say.
            self.report_settled();
            due = true;
        }
        // Taken on its own rather than with the reading above, because it has to survive a stale
        // generation: the batch that carried a join is often the one a later refresh supersedes,
        // and this is the answer somebody is holding a modal open for.
        if let Some(reported) = self.worker.as_ref().and_then(RefreshWorker::take_join) {
            due |= self.apply_join_report(&reported);
        }
        // Nothing answered in time. Said as silence rather than as failure: the join may well
        // still be running, and calling it failed would be inventing a fact about the machine.
        if self.prompt_attempt.is_some_and(|deadline| now >= deadline) {
            self.prompt_attempt = None;
            self.pending_wifi_attempt = None;
            self.prompt_error = Some(REASON_SILENT.to_owned());
            due = true;
        }
        if self.scan.has_expired(now) {
            self.scan.stop();
            due = true;
        }
        // A discovery nobody stopped is stopped here. Unlike the Wi-Fi clock above this ends the
        // looking itself and not the mark over it, because a discovery has no end of its own.
        if self
            .bluetooth_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.bluetooth_deadline = None;
            if self
                .bluetooth_adapter
                .as_ref()
                .is_some_and(|adapter| adapter.discovering)
            {
                self.pending_actions.push_back(WorkerAction::Intent(
                    ControlIntent::SetBluetoothScanning(false),
                ));
            }
            due = true;
        }
        if !due {
            return OverlayEffect::None;
        }
        let changed = self.rebuilt_changed();
        self.redraw_if(changed || notif_ages_changed)
    }

    /// Re-reads what the audio subscription said had moved.
    ///
    /// A subscription that ended is restarted rather than mourned: PulseAudio restarting must not
    /// cost this panel its levels for as long as it stays open, the same way a compositor
    /// restart does not cost the bar its workspaces.
    fn drain_audio(&mut self) -> OverlayEffect {
        self.drain_audio_at(Instant::now())
    }

    fn drain_audio_at(&mut self, now: Instant) -> OverlayEffect {
        if self.audio_events.is_none() && now >= self.audio_retry_at {
            self.audio_retry_at = now + Duration::from_secs(5);
            self.audio_events = self
                .context
                .as_ref()
                .and_then(|context| AudioEvents::start(context, &self.audio_helpers));
        }
        let relevant = match self
            .audio_events
            .as_mut()
            .map(|events| events.drain(&self.audio_helpers))
        {
            Some(Some(relevant)) => relevant,
            Some(None) => {
                self.audio_events = None;
                self.audio_retry_at = now + Duration::from_secs(5);
                true
            }
            None => return OverlayEffect::None,
        };
        if !relevant {
            return OverlayEffect::None;
        }
        // Asked for, not read here. Reading it is nine `pactl` processes — about thirty-seven
        // milliseconds — and this runs on the panel's own loop, so a volume change made anywhere
        // else on the machine froze the panel for that long. Holding a volume key froze it
        // repeatedly, because every event took its own reading.
        //
        // The worker takes it instead, and the demand coalesces: a burst of events is one
        // reading, off the thread that draws.
        self.pending_refresh = true;
        OverlayEffect::None
    }

    /// Moves one slider, drawing the new value at once and sending it at most so often.
    ///
    /// The draft is what makes the two independent. What the user is holding shows immediately,
    /// because that is the whole point of dragging something; what the machine is told catches
    /// up on its own rhythm.
    fn slide_to(&mut self, index: usize, percent: u8) -> OverlayEffect {
        let Some(id) = self.rows.get(index).map(|row| row.id) else {
            return OverlayEffect::None;
        };
        if self.rows[index].slide_intent(percent).is_none() {
            return OverlayEffect::None;
        }
        let now = Instant::now();
        let draft = self.draft.take().filter(|draft| draft.id == id);
        self.draft = Some(SliderDraft {
            id,
            percent,
            // A slider the user picked up again is not settling any more, and what was already
            // sent still counts: moving back onto a value that has already gone out must not
            // send it a second time.
            settles_at: None,
            sent: draft.and_then(|draft| draft.sent),
            next_write: draft.map_or(now, |draft| draft.next_write),
        });
        self.flush_draft(now, false);
        let changed = self.rebuilt_changed();
        self.redraw_if(changed)
    }

    /// Moves one level by a step a notch, or reports nothing when this row is not one to move.
    ///
    /// The value stepped from is the draft when there is one, so a wheel spun faster than the
    /// write interval keeps counting from where it left off rather than from the last reading —
    /// which is behind by however many notches went out since.
    ///
    /// Saturating at both ends: a wheel at zero must not come back at full, which is the one
    /// mistake in a volume control that is heard rather than seen.
    fn wheel_level(&mut self, index: usize, notches: i32) -> Option<OverlayEffect> {
        let row = self.rows.get(index)?;
        let ControlKind::Slider { value, .. } = row.kind else {
            return None;
        };
        // Asked with the value it already has: what is being tested is whether this row answers
        // a level at all, not what any particular level would mean.
        row.slide_intent(value)?;
        let current = self
            .draft
            .filter(|draft| draft.id == row.id)
            .map_or(value, |draft| draft.percent);
        let next = i32::from(current)
            .saturating_add(notches.saturating_mul(i32::from(SLIDER_STEP)))
            .clamp(0, 100) as u8;
        if next == current {
            // Already at the end it was pushed towards. The list must not move instead: a wheel
            // aimed at a level that is already full is still aimed at the level.
            return Some(OverlayEffect::None);
        }
        let effect = self.slide_to(index, next);
        // A wheel never lets go, so the settle a release would have set is set here and pushed
        // forward by every further notch. Without it the draft outlives the gesture and the
        // panel keeps drawing a value nothing will ever check.
        if let Some(draft) = self.draft.as_mut() {
            draft.settles_at = Some(Instant::now() + SLIDER_SETTLE);
        }
        Some(effect)
    }

    /// Sends what the draft is showing, if it is due and is not what already went out.
    ///
    /// Reports whether anything was written, so a caller can tell a slider that moved from one
    /// that only looks like it did.
    fn flush_draft(&mut self, now: Instant, committed: bool) -> bool {
        let Some(draft) = self.draft else {
            return false;
        };
        if now < draft.next_write || draft.sent == Some(draft.percent) {
            return false;
        }
        let Some(index) = self.rows.iter().position(|row| row.id == draft.id) else {
            return false;
        };
        let Some(intent) = self.rows[index].slide_intent(draft.percent) else {
            return false;
        };
        self.write_slider(intent, committed);
        if let Some(held) = self.draft.as_mut() {
            held.sent = Some(draft.percent);
            held.next_write = now + SLIDER_WRITE;
        }
        true
    }

    /// Sends one slider's value and nothing else.
    ///
    /// Split from [`Self::perform`] because that ends in a full re-read: every audio endpoint,
    /// every network property, the Bluetooth listing. Doing that between one pointer event and
    /// the next is what made a drag the most expensive gesture in this panel.
    fn write_slider(&mut self, intent: ControlIntent, committed: bool) {
        let action = if committed {
            WorkerAction::SliderRelease(intent)
        } else {
            WorkerAction::SliderDraft(intent)
        };
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        match worker.submit_action(action.clone(), self.snapshot_scope()) {
            RefreshAdmission::Accepted | RefreshAdmission::Coalesced => {
                self.pending_refresh = true;
            }
            RefreshAdmission::Busy => self.enqueue_pending_action(action),
        }
    }

    fn enqueue_pending_action(&mut self, action: WorkerAction) {
        if let WorkerAction::SliderDraft(_) = &action
            && let Some(existing) = self.pending_actions.iter_mut().rev().find(|existing| {
                matches!(existing, WorkerAction::SliderDraft(_))
                    && same_action_resource(existing, &action)
            })
        {
            *existing = action;
            return;
        }
        if self.pending_actions.len() < 32 {
            self.pending_actions.push_back(action);
        }
    }

    /// What a reading has to cover right now: the one section whose list is on screen.
    fn snapshot_scope(&self) -> SnapshotScope {
        SnapshotScope {
            open: self.open_section(),
            prefetch: self.prefetch_pending,
        }
    }

    fn flush_pending_actions(&mut self) {
        let scope = self.snapshot_scope();
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        if self.pending_refresh
            && matches!(
                worker.submit(scope),
                RefreshAdmission::Accepted | RefreshAdmission::Coalesced
            )
        {
            self.pending_refresh = false;
            self.prefetch_pending = false;
        }
        if let Some(intent) = self.pending_actions.pop_front() {
            if matches!(
                worker.submit_action(intent.clone(), scope),
                RefreshAdmission::Accepted | RefreshAdmission::Coalesced
            ) {
                self.pending_refresh = true;
            } else {
                self.pending_actions.push_front(intent);
            }
        }
    }

    /// Lets go of a slider: the final value goes out now, whatever the throttle said.
    ///
    /// The last thing the user did is the one value that must not be dropped. Everything before
    /// it was a position on the way there.
    fn release_draft(&mut self) {
        let now = Instant::now();
        // The throttle exists to thin out the positions on the way to a value. It does not apply
        // to the value itself, so the deadline is brought forward rather than waited on.
        if let Some(draft) = self.draft.as_mut() {
            draft.next_write = now;
        }
        self.flush_draft(now, true);
        if let Some(draft) = self.draft.as_mut() {
            draft.settles_at = Some(now + SLIDER_SETTLE);
        }
    }

    /// Drops a draft without sending it.
    ///
    /// What the panel goes back to showing is the last value that actually went out, which is
    /// what the machine is doing — not the position the pointer happened to be at when it left.
    fn cancel_draft(&mut self) {
        self.draft = None;
    }

    /// Reads back what the machine actually did with what it was told, once the hand has let go.
    ///
    /// A write is a request. A daemon can clamp it, a device can refuse it, and a backlight can
    /// have no permission to be written at all — so the draft ends here, at whatever the reading
    /// says, rather than leaving the panel showing a value nothing agreed to.
    fn settle_draft(&mut self, now: Instant) -> bool {
        let Some(draft) = self
            .draft
            .filter(|draft| draft.settles_at.is_some_and(|at| now >= at))
        else {
            return false;
        };
        self.draft = None;
        // Asked of the worker rather than read here. The worker is the thread that wrote this
        // level and waited for the sound server to say so, and the reading it takes afterwards
        // is that same connection answering — where a reading taken on this thread would be a
        // second connection answering from a cache the write never touched.
        self.settled = Some((draft.id, draft.percent));
        self.pending_refresh = true;
        true
    }

    /// Compares a settled level against what the reading that followed it says.
    ///
    /// Only once, and only against a reading taken after the write: a value the machine clamped
    /// or refused is worth saying, and one that simply had not arrived yet is not.
    ///
    /// Nor is one the device merely rounded. A percent is the finest thing this panel can ask
    /// for, and neither a sound server holding a float nor a backlight holding raw levels has a
    /// step that lands on every one of them — so a reading a percent away is the same request
    /// expressed in the steps that device actually has. Saying so unconditionally made an
    /// ordinary drag report a fault, and a log that reports ordinary things is one nobody reads
    /// when it reports a real one.
    fn report_settled(&mut self) {
        let Some((id, asked)) = self.settled.take() else {
            return;
        };
        let actual = self
            .content_for_state()
            .0
            .into_iter()
            .find(|row| row.id == id)
            .and_then(|row| match row.kind {
                ControlKind::Slider { value, .. } => Some(value),
                _ => None,
            });
        if let Some(actual) = actual.filter(|actual| slider_diverged(asked, *actual)) {
            crate::platform::log::line(
                crate::platform::log::Level::State,
                "controlcenter.slider",
                &format!("asked for {asked}% and the machine reports {actual}%"),
            );
        }
    }

    /// Asks the adapter to look again, and brings the read-back forward to meet the answer.
    ///
    /// Nothing waits for the scan. Its results arrive as access points appearing, which the
    /// panel's own clock already re-reads — this only moves that read close enough to the scan
    /// that the user sees the result of the thing they just did.
    fn rescan_wifi(&mut self) {
        if !wifi_scan_available(
            self.services.wireless_enabled,
            &self.adapters,
            self.scan.is_running(),
        ) {
            return;
        }
        let now = Instant::now();
        self.scan.start(now);
        self.spin.restart(now);
        self.next_network = now + SCAN_SETTLE;
    }

    /// Ends a sweep when the adapter reports having finished one since it was asked for.
    ///
    /// The adapter publishes the moment it last finished looking, which is the only exact word on
    /// when a sweep is over. Nothing else has one: a clock can only guess, and a guess safe
    /// enough never to cut a sweep short is a mark left turning after every sweep that finished
    /// sooner. So the sweep ends when that moment moves past what it read before asking, and the
    /// list is read at once rather than on the ordinary clock.
    ///
    /// `None` is not news: a reading that did not cover this says nothing about the sweep, and
    /// the ceiling is what ends one nothing is covering.
    fn settle_wifi_scan(&mut self, last: Option<i64>) {
        if self.scan.settle(last) {
            self.next_network = Instant::now();
        }
    }

    /// Whether an adapter is looking for something right now.
    fn scanning(&self) -> bool {
        self.scan.is_running()
            || self
                .bluetooth_adapter
                .as_ref()
                .is_some_and(|adapter| adapter.discovering)
    }

    /// How long this cycle may wait before something the panel polls falls due.
    fn until_due(&self, now: Instant) -> Duration {
        let mut due = if self.tab == Tab::Notifications {
            self.next_uptime
        } else {
            self.next_network.min(self.next_uptime)
        };
        if let Some(tick) = self.media_tick {
            due = due.min(tick);
        }
        if self.tab == Tab::Notifications && !self.notif_openings.is_empty() {
            let step = self
                .notif_opening_remaining(now)
                .map_or(Duration::ZERO, |remaining| {
                    remaining.min(NOTIF_ANIMATION_STEP)
                });
            due = due.min(now + step);
        }
        if self.audio_events.is_none() && self.context.is_some() {
            due = due.min(self.audio_retry_at);
        }
        if let Some((_, _, deadline)) = self.pending_wifi_attempt {
            due = due.min(deadline);
        }
        if let Some((_, _, deadline)) = self.pending_bluetooth_attempt {
            due = due.min(deadline);
        }
        // A scan window owes two things: the next sweep inside it and its own end. A cycle that
        // slept past either would leave the mark turning over a radio that had stopped.
        if let Some(deadline) = self.scan.deadline() {
            due = due.min(deadline);
        }
        if let Some(deadline) = self.bluetooth_deadline {
            due = due.min(deadline);
        }
        // The open question's own deadline. A cycle that slept past it would leave somebody
        // watching a busy Connect with nothing on its way to end the wait.
        if let Some(deadline) = self.prompt_attempt {
            due = due.min(deadline);
        }
        // A held slider has deadlines of its own: the write it owes and, once released, the
        // reading it has to check itself against. A cycle that slept past either would leave a
        // value the user chose unsent.
        if let Some(draft) = self.draft {
            if draft.sent != Some(draft.percent) {
                due = due.min(draft.next_write);
            }
            if let Some(settles_at) = draft.settles_at {
                due = due.min(settles_at);
            }
        }
        due.saturating_duration_since(now)
    }

    /// The rows this panel would draw for what it currently knows.
    ///
    /// The arrangement itself lives in the model, beside every card it assembles. What the shell
    /// still owns is the gathering: which of its sixty fields are readings and which are its own
    /// machinery, and that a slider under a hand outranks the last thing the machine said.
    fn content_for_state(&self) -> (Vec<Control>, Option<TabHeader>) {
        let readings = Readings {
            audio: self.audio,
            outputs: &self.outputs,
            inputs: &self.inputs,
            streams: &self.streams,
            apps: self.apps.as_deref().unwrap_or_default(),
            networks: &self.networks,
            bluetooth_devices: &self.bluetooth_devices,
            adapters: &self.adapters,
            bluetooth_adapter: self.bluetooth_adapter.as_ref(),
            wired_profiles: &self.wired_profiles,
            brightness: self.brightness,
            services: &self.services,
            wifi_scanning: self.scan.is_running(),
            joining_device: self
                .pending_bluetooth_attempt
                .as_ref()
                .map(|(path, _, _)| path.as_str()),
            joining_network: self
                .pending_wifi_attempt
                .as_ref()
                .map(|(ssid, _, _)| ssid.as_str()),
            held_slider: self.draft.map(|draft| (draft.id, draft.percent)),
        };
        (
            model::rows_for_tab(self.tab, &readings),
            model::tab_header(self.tab, &readings),
        )
    }

    fn toggle_tab_header(&mut self) -> OverlayEffect {
        let Some(intent) = self
            .tab_header
            .as_ref()
            .and_then(|header| model::header_toggle_intent(self.tab, header))
        else {
            return OverlayEffect::None;
        };
        self.perform(intent)
    }

    /// Asks for a reading of whatever a write may have changed.
    ///
    /// Reading back rather than assuming the write landed: a daemon can refuse — no permission, a
    /// hardware rfkill switch, an adapter that vanished — and a control that moved anyway would
    /// be telling the user something untrue about their own machine.
    ///
    /// Asked of the worker rather than taken here. Taking it here meant eleven synchronous bus
    /// reads on the panel's own loop, each of which waits up to half a second — and the moment
    /// this runs is the moment NetworkManager is busiest, because what just happened is that
    /// somebody answered a wireless password. Idle it measured forty milliseconds; with the
    /// daemon associating it is seconds, and for that long the panel answers nothing at all.
    ///
    /// Nothing at all includes the control socket another invocation uses to reach it, whose
    /// handshake gives up after two. That is what turned a slow reading into "rhyven stopped":
    /// pressing the control again found an overlay that could not answer, and the new process
    /// exited rather than reaching the one already up.
    fn refresh(&mut self) -> OverlayEffect {
        self.pending_refresh = true;
        self.rebuild();
        OverlayEffect::Redraw
    }

    fn submit_external(&mut self, action: WorkerAction) -> OverlayEffect {
        let scope = self.snapshot_scope();
        let admission = self
            .worker
            .as_ref()
            .map(|worker| worker.submit_action(action.clone(), scope));
        match admission {
            Some(RefreshAdmission::Accepted | RefreshAdmission::Coalesced) => {
                self.pending_refresh = true;
                OverlayEffect::Redraw
            }
            Some(RefreshAdmission::Busy) | None => {
                self.enqueue_pending_action(action);
                OverlayEffect::None
            }
        }
    }

    fn perform(&mut self, intent: ControlIntent) -> OverlayEffect {
        match intent {
            ControlIntent::JoinNetwork { ssid } => {
                if self
                    .networks
                    .iter()
                    .any(|network| network.ssid == ssid && network.enterprise)
                {
                    self.joining = Some(ssid);
                    self.identity.clear();
                    self.reset_prompt_field();
                    self.typing_password = false;
                    self.rebuild();
                    return OverlayEffect::Redraw;
                }
                if self
                    .networks
                    .iter()
                    .find(|network| network.ssid == ssid)
                    .is_some_and(|network| network.secured && !network.known)
                {
                    self.pending_wifi_password = Some(ssid);
                    self.reset_prompt_field();
                    self.rebuild();
                    return OverlayEffect::Redraw;
                }
                if self.pending_wifi_attempt.is_none() {
                    self.pending_wifi_attempt =
                        Some((ssid.clone(), true, Instant::now() + Duration::from_secs(20)));
                }
                let effect =
                    self.submit_external(WorkerAction::Intent(ControlIntent::JoinNetwork { ssid }));
                self.rebuild();
                effect
            }
            ControlIntent::AnswerSecret { accept } => self.answer_secret(accept),
            ControlIntent::AnswerEnterprise { accept } => self.answer_enterprise(accept),
            // Nothing leaves the panel: the mask is a fact about this field, and `rebuild` reads
            // it back off this flag on the next pass.
            ControlIntent::RevealSecret => {
                self.revealed = !self.revealed;
                self.rebuild();
                OverlayEffect::Redraw
            }
            // One rule for both radios: pressing a scan that is running stops it, and pressing
            // one that is not starts it. Stopping a Wi-Fi scan is local, because the daemon
            // offers no way to stop one — what it stops is this panel's waiting, and the scan
            // itself is over in about a second either way.
            ControlIntent::RescanWifi if self.scan.is_running() => {
                self.scan.stop();
                self.rebuild();
                OverlayEffect::Redraw
            }
            ControlIntent::RescanWifi => {
                self.rescan_wifi();
                let effect = self.submit_external(WorkerAction::Intent(ControlIntent::RescanWifi));
                self.rebuild();
                effect
            }
            ControlIntent::SetBluetoothScanning(scanning) => {
                let now = Instant::now();
                if scanning {
                    self.spin.restart(now);
                }
                // Bounded, so one press cannot leave a radio looking for the rest of the session.
                self.bluetooth_deadline = scanning.then(|| now + DISCOVERY_LIMIT);
                self.submit_external(WorkerAction::Intent(ControlIntent::SetBluetoothScanning(
                    scanning,
                )))
            }
            ControlIntent::UseBluetoothDevice { path } => {
                // Read from the same decision the worker acts on, rather than from a second
                // reading of the same three booleans — two readings is how the mark ended up
                // waiting for a state nobody had asked for.
                let aim = self
                    .bluetooth_devices
                    .iter()
                    .find(|device| device.path == path)
                    .map_or(DeviceAim::Pair, |device| {
                        DeviceAim::of(bluetooth::act_for(device))
                    });
                if self.pending_bluetooth_attempt.is_none() {
                    self.pending_bluetooth_attempt =
                        Some((path.clone(), aim, Instant::now() + aim.deadline()));
                }
                let effect =
                    self.submit_external(WorkerAction::Intent(ControlIntent::UseBluetoothDevice {
                        path,
                    }));
                self.rebuild();
                effect
            }
            intent => self.submit_external(WorkerAction::Intent(intent)),
        }
    }

    /// Launches the standalone settings overlay and dismisses this panel.
    ///
    /// Uses `/proc/self/exe` directly (never `PATH`), matching how the bar and lock supervisor
    /// launch sibling commands from the running binary even after an in-place upgrade.
    fn open_settings(&mut self) -> OverlayEffect {
        #[cfg(test)]
        {
            self.settings_requested = true;
            OverlayEffect::Dismiss
        }
        #[cfg(not(test))]
        {
            let command = crate::platform::process::DirectCommand::direct(
                std::path::PathBuf::from("/proc/self/exe"),
                vec![std::ffi::OsString::from("settings")],
            );
            if let Err(error) = crate::platform::process::spawn(command) {
                crate::platform::log::line(
                    crate::platform::log::Level::Error,
                    "controlcenter.settings",
                    &format!("unable to open settings: {error}"),
                );
            }
            OverlayEffect::Dismiss
        }
    }

    fn press(&mut self, x: f32, y: f32) -> OverlayEffect {
        let layout = self.layout();
        // The one dismissal a menu keeps for itself: with no focus grab held, an outside press
        // arrives here rather than clearing a grab, and it means close.
        if !layout.panel.contains(x, y) {
            return OverlayEffect::Dismiss;
        }
        match layout.target_at(x, y, &self.rows) {
            Some(ControlTarget::Sidebar(tab)) => self.switch_tab(tab),
            Some(ControlTarget::TabToggle) => self.toggle_tab_header(),
            Some(ControlTarget::Media(MediaButton::Seek)) => {
                self.media_drag = Some(layout.media_fraction(x));
                OverlayEffect::Redraw
            }
            Some(ControlTarget::Media(button)) => self.media_action(button, 0.0),
            Some(ControlTarget::Settings) => self.open_settings(),
            Some(ControlTarget::Notification(_)) | Some(ControlTarget::Entry { .. }) => {
                OverlayEffect::None
            }
            Some(ControlTarget::Track(index)) => {
                self.dragging = Some(index);
                let percent = layout.percent_at(&self.rows, index, x);
                self.slide_to(index, percent)
            }
            Some(ControlTarget::Remove { row, option }) => {
                match self.rows[row].remove_intent(option) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
            // Clicking a Home overview card navigates straight into its dedicated tab.
            Some(ControlTarget::Chevron(index)) => self.fold(index),
            // A row's badge and the control at its trailing edge both mean "act on this row" —
            // the mute a per-application level carries is the same intent the badge used to
            // carry, reached at the other end of the row.
            Some(ControlTarget::Glyph(index) | ControlTarget::Mute(index)) => {
                match self.rows[index].press_intent(None) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
            Some(ControlTarget::Option { row, option }) => {
                match self.rows[row].press_intent(Some(option)) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
            None if self.tab == Tab::Notifications => self.press_notification(x, y),
            None => OverlayEffect::None,
        }
    }

    /// Acts on the highlighted control, which is what a press on it would have done.
    ///
    /// A slider is the one exception: there is no place on its track a key aimed at, so Enter
    /// leaves it alone and the arrows move it instead.
    fn activate_highlight(&mut self) -> OverlayEffect {
        match self.keyboard_focus {
            Some(ControlTarget::Sidebar(tab)) => self.switch_tab(tab),
            Some(ControlTarget::TabToggle) => self.toggle_tab_header(),
            Some(ControlTarget::Media(MediaButton::Seek)) => OverlayEffect::None,
            Some(ControlTarget::Media(button)) => self.media_action(button, 0.0),
            Some(ControlTarget::Settings) => self.open_settings(),
            Some(ControlTarget::Notification(NotificationTarget::Dnd)) => {
                self.send_notification_command(NotificationCommand::ToggleDnd)
            }
            Some(ControlTarget::Notification(NotificationTarget::Clear)) => {
                self.send_notification_command(NotificationCommand::ClearHistory)
            }
            Some(ControlTarget::Notification(NotificationTarget::Card(id, _))) => {
                let Some(entry) = self
                    .notifications
                    .records
                    .iter()
                    .find(|entry| entry.id == id)
                else {
                    return OverlayEffect::None;
                };
                if entry.actionable
                    && entry
                        .actions
                        .iter()
                        .any(|action| action.key == DEFAULT_ACTION)
                {
                    return self.send_notification_command(NotificationCommand::InvokeAction {
                        id,
                        key: DEFAULT_ACTION.to_owned(),
                    });
                }
                self.toggle_notification_expanded(id, None)
            }
            Some(ControlTarget::Entry { .. } | ControlTarget::Track(_)) | None => {
                OverlayEffect::None
            }
            Some(ControlTarget::Chevron(index)) => self.fold(index),
            Some(ControlTarget::Glyph(index) | ControlTarget::Mute(index)) => {
                match self.rows[index].press_intent(None) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
            Some(ControlTarget::Remove { row, option }) => {
                match self.rows[row].remove_intent(option) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
            Some(ControlTarget::Option { row, option }) => {
                match self.rows[row].press_intent(Some(option)) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
        }
    }

    /// Moves the highlight by one control, wrapping at the ends, and scrolls it into view.
    fn move_highlight(&mut self, delta: isize) -> OverlayEffect {
        let targets = self.targets_for_keyboard();
        let Some(count) = isize::try_from(targets.len())
            .ok()
            .filter(|count| *count > 0)
        else {
            return OverlayEffect::None;
        };
        let at = self
            .keyboard_focus
            .and_then(|current| targets.iter().position(|target| *target == current));
        let next = match at {
            Some(position) => (isize::try_from(position).unwrap_or(0) + delta).rem_euclid(count),
            // Nothing highlighted yet, so the first press enters from the end it came from.
            None if delta < 0 => count - 1,
            None => 0,
        };
        let Some(target) = targets.get(usize::try_from(next).unwrap_or(0)).copied() else {
            return OverlayEffect::None;
        };
        self.keyboard_focus = Some(target);
        self.reveal(target);
        OverlayEffect::Redraw
    }

    /// Puts the highlight on the first or last control the walk reaches.
    fn highlight_edge(&mut self, first: bool) -> OverlayEffect {
        let targets = self.targets_for_keyboard();
        let target = if first {
            targets.first().copied()
        } else {
            targets.last().copied()
        };
        let Some(target) = target else {
            return OverlayEffect::None;
        };
        self.keyboard_focus = Some(target);
        self.reveal(target);
        OverlayEffect::Redraw
    }

    /// Scrolls just far enough that one row is on the panel.
    ///
    /// Just far enough, and only when it has to: a walk that recentered the list on every step
    /// would move everything the user is reading to keep one row still.
    fn reveal(&mut self, target: ControlTarget) {
        if let ControlTarget::Notification(NotificationTarget::Card(id, _)) = target {
            let records = self.notification_records();
            self.notif_scroll = scene::notifications::offset_for_focus(
                self.layout(),
                self.notif_scroll,
                &records,
                Some(id),
            );
            return;
        }
        self.scroll = self.layout().reveal_target(&self.rows, target);
    }

    /// Navigates from a Home overview card into its dedicated tab.
    fn fold(&mut self, index: usize) -> OverlayEffect {
        let Some(section) = self.rows.get(index).and_then(|row| row.section) else {
            return OverlayEffect::None;
        };
        self.switch_tab(Tab::from_section(section))
    }

    /// Nudges the highlighted slider, or expands/collapses a focused notification card.
    fn nudge(&mut self, delta: i16) -> OverlayEffect {
        if let Some(ControlTarget::Notification(NotificationTarget::Card(id, _))) =
            self.keyboard_focus
        {
            return self.toggle_notification_expanded(id, Some(delta > 0));
        }
        if self.keyboard_focus == Some(ControlTarget::Media(MediaButton::Seek))
            && let Some(state) = &self.media
            && let Some(fraction) = self
                .pending_seek
                .map(|s| s.seconds / state.length)
                .or_else(|| state.fraction(Instant::now()))
        {
            let next = fraction + f64::from(delta.signum()) * 5.0 / state.length;
            return self.media_action(MediaButton::Seek, next.clamp(0.0, 1.0));
        }
        let Some(ControlTarget::Track(index)) = self.keyboard_focus else {
            return OverlayEffect::None;
        };
        let Some(ControlKind::Slider { value, .. }) = self.rows.get(index).map(|row| &row.kind)
        else {
            return OverlayEffect::None;
        };
        let percent = *value;
        let next = (i16::from(percent) + delta).clamp(0, 100);
        let next = u8::try_from(next).unwrap_or(0);
        if next == percent {
            return OverlayEffect::None;
        }
        let effect = self.slide_to(index, next);
        // Nothing holds the track between key presses, so each one is its own whole gesture and
        // has to be released the way a click is.
        self.release_draft();
        effect
    }
}

impl ControlCenterFeature {
    fn insert_capped(&mut self, text: &str, cap: usize) -> OverlayEffect {
        let field = self.typed_field();
        let addition = if cap == 0 {
            text.to_owned()
        } else {
            let room = cap.saturating_sub(field.text().chars().count());
            text.chars().take(room).collect()
        };
        if addition.is_empty() {
            return OverlayEffect::None;
        }
        let changed = field.insert(&addition);
        self.redraw_if(changed)
    }

    /// Puts the answer field back to how a question has to find it: empty, masked, and holding
    /// the keyboard.
    ///
    /// Called at both ends of every question. Opening, the keyboard goes to the field at once: a
    /// prompt whose entire purpose is typing that made the user find it first is a prompt that
    /// loses the first word. Nothing is taken from anything else being typed into — this panel
    /// has exactly one field, and the highlight dropped here was on a row.
    ///
    /// Closing, the text leaves the process the moment it stops being asked for, and the mask
    /// goes back down so the next question cannot open revealed because this one was.
    fn reset_prompt_field(&mut self) {
        self.typed.clear();
        self.revealed = false;
        self.keyboard_focus = None;
    }

    /// Asks the session for the clipboard, to be inserted when it arrives.
    fn request_paste(&mut self) -> OverlayEffect {
        self.pending_clipboard = Some(OverlayClipboardIntent::Read);
        OverlayEffect::None
    }

    /// Rebuilds and redraws only when something actually changed.
    fn redraw_if(&mut self, changed: bool) -> OverlayEffect {
        if !changed {
            return OverlayEffect::None;
        }
        self.rebuild();
        OverlayEffect::Redraw
    }

    /// Routes a key to the open password request.
    ///
    /// Same rules as the pairing prompt — escape declines rather than dismissing the panel — with
    /// no cap on length: a passphrase is up to sixty-three characters and nothing here should be
    /// deciding which of them the user is allowed to have.
    fn type_into_secret(&mut self, input: &KeyInput) -> OverlayEffect {
        match input {
            KeyInput::Action(KeyAction::Dismiss) => self.answer_secret(false),
            KeyInput::Action(KeyAction::Activate) => self.answer_secret(true),
            KeyInput::Text(text) | KeyInput::ComposedText(text) => self.insert_capped(text, 0),
            input => self.edit_prompt(input),
        }
    }

    /// Sends the typed password to NetworkManager, or tells it the user declined.
    ///
    /// An empty password is not sent. NetworkManager would take it, fail to associate, and ask
    /// again — which reads as the shell losing the keystrokes rather than as the network refusing
    /// an empty key.
    fn answer_secret(&mut self, accept: bool) -> OverlayEffect {
        if self.pending_secret.is_none() {
            let Some(ssid) = self.pending_wifi_password.clone() else {
                return OverlayEffect::None;
            };
            if !accept {
                self.close_question();
                self.rebuild();
                return OverlayEffect::Redraw;
            }
            // One attempt at a time. The answer to the last press has not come back, and a second
            // `nmcli` for the same network would race the first — the same refusal the recessed
            // Connect is already drawing.
            if self.prompt_attempt.is_some() || self.typed.text().is_empty() {
                return OverlayEffect::None;
            }
            let password = self.typed.text().to_owned();
            // The question stays open and the key stays in its field: a refusal has to land
            // somewhere, and the field it lands in is the one the user retypes into. Both ways out
            // of the question clear it, so nothing outlives the dialog.
            self.prompt_error = None;
            self.prompt_attempt = Some(Instant::now() + JOIN_DEADLINE);
            self.submit_external(WorkerAction::JoinSecret {
                ssid: ssid.clone(),
                password,
            });
            self.pending_wifi_attempt = Some((ssid, true, Instant::now() + JOIN_DEADLINE));
            self.rebuild();
            return OverlayEffect::Redraw;
        }
        let Some(pending) = self.pending_secret.take() else {
            return OverlayEffect::None;
        };
        if accept {
            if self.typed.text().is_empty() {
                self.pending_secret = Some(pending);
                return OverlayEffect::None;
            }
            pending.answer(self.typed.text());
        } else {
            pending.decline();
        }
        // Cleared the moment it leaves, so a password is not sitting in this process waiting for
        // the panel to be closed.
        self.reset_prompt_field();
        self.refresh()
    }

    /// Creates the profile for the network being joined, or abandons it.
    ///
    /// Both fields are required. A name with no secret authenticates nobody, and a secret with no
    /// name has nothing to authenticate — NetworkManager would take either, fail, and leave the
    /// user with a profile that does not work and no reason on screen.
    fn answer_enterprise(&mut self, accept: bool) -> OverlayEffect {
        let Some(ssid) = self.joining.clone() else {
            return OverlayEffect::None;
        };
        if !accept {
            // Cleared the moment they leave, so neither sits in this process waiting for the
            // panel to be closed.
            self.close_question();
            return self.refresh();
        }
        if self.prompt_attempt.is_some()
            || self.identity.text().is_empty()
            || self.typed.text().is_empty()
        {
            return OverlayEffect::None;
        }
        // Both fields stay put until the profile reports: a refused account is retyped into the
        // same two bands, and the question is the only thing that clears them.
        self.prompt_error = None;
        self.prompt_attempt = Some(Instant::now() + JOIN_DEADLINE);
        self.submit_external(WorkerAction::JoinEnterprise {
            ssid: ssid.clone(),
            identity: self.identity.text().to_owned(),
            password: self.typed.text().to_owned(),
        });
        self.pending_wifi_attempt = Some((ssid, true, Instant::now() + JOIN_DEADLINE));
        self.rebuild();
        OverlayEffect::Redraw
    }

    /// The network the open question is about, whichever question it is.
    fn asked_network(&self) -> Option<&str> {
        self.pending_wifi_password
            .as_deref()
            .or(self.joining.as_deref())
    }

    /// Puts the open question away and leaves nothing of it behind.
    ///
    /// The one exit, taken by every way out: joined, cancelled, escaped, or pressed off through
    /// the scrim. An attempt already sent is left to finish — killing `nmcli` part-way through an
    /// association would leave NetworkManager half-configured, and somebody closing the dialog is
    /// saying they no longer want to be told, not that the machine must undo it.
    fn close_question(&mut self) {
        self.pending_wifi_password = None;
        self.joining = None;
        self.prompt_attempt = None;
        self.prompt_error = None;
        self.identity.clear();
        self.typing_password = false;
        self.reset_prompt_field();
    }

    /// Lands what a join reported on the question that is waiting for it.
    ///
    /// A report about anything else is dropped: a question abandoned and reopened for another
    /// network must not be closed by the answer to the first one.
    fn apply_join_report(&mut self, reported: &JoinReport) -> bool {
        if self.prompt_attempt.is_none() || self.asked_network() != Some(reported.ssid.as_str()) {
            return false;
        }
        self.prompt_attempt = None;
        if reported.outcome == JoinOutcome::Joined {
            self.close_question();
            return true;
        }
        // The row behind stops looking busy too: nothing is in flight for that network now.
        self.pending_wifi_attempt = None;
        self.prompt_error = Some(join_reason(reported.outcome).to_owned());
        // And the caret goes back into the secret with what is there selected, so the retry
        // replaces the key the network refused instead of appending to it.
        self.typing_password = true;
        self.typed.apply(EditAction::SelectAll);
        true
    }

    /// Routes a key to the account being typed.
    fn type_into_enterprise(&mut self, input: &KeyInput) -> OverlayEffect {
        match input {
            KeyInput::Action(KeyAction::Dismiss) => self.answer_enterprise(false),
            KeyInput::Action(KeyAction::Activate) => self.answer_enterprise(true),
            // Tab moves between the two, which is what it does in every other form.
            KeyInput::Action(KeyAction::Tab) => {
                self.typing_password = !self.typing_password;
                self.rebuild();
                OverlayEffect::Redraw
            }
            KeyInput::Text(text) | KeyInput::ComposedText(text) => self.insert_capped(text, 0),
            input => self.edit_prompt(input),
        }
    }

    /// One key, given to whichever field the question is being answered in.
    ///
    /// The same handling every other field in the shell gets, with one thing refused: this text
    /// may not leave. A passkey somebody is comparing and a password about to be sent do not
    /// belong on a clipboard. Pasting in is the other direction and stays allowed.
    fn edit_prompt(&mut self, input: &KeyInput) -> OverlayEffect {
        let cursor_map = self.field_cursor_map.take();
        let outcome = editor::edit(
            self.typed_field(),
            cursor_map.as_ref(),
            input,
            editor::EditPolicy {
                text_may_leave: false,
            },
        );
        self.field_cursor_map = cursor_map;
        match outcome {
            editor::EditOutcome::Edited => {
                self.rebuild();
                OverlayEffect::Redraw
            }
            editor::EditOutcome::Paste => self.request_paste(),
            // Nothing behind an open question may answer a key meant for it.
            editor::EditOutcome::Took
            | editor::EditOutcome::Passed
            | editor::EditOutcome::Copy { .. } => OverlayEffect::None,
        }
    }

    /// The modal the open question is asked in, or nothing when none is.
    fn prompt_layout(&self) -> Option<PromptLayout> {
        PromptLayout::in_language(
            self.width,
            self.height,
            self.prompt.as_ref()?,
            self.prompt_error.as_deref(),
            self.language,
        )
    }

    /// The field the keys are going into, exactly as it was drawn.
    ///
    /// Whatever the reveal mark took is taken here too: a pointer that measured the band the field
    /// sits in rather than the field itself would put the caret under the eye.
    fn typed_band(&self) -> Option<Rect> {
        let editing = self.editing_field(false)?;
        Some(self.prompt_layout()?.text_band(editing.band))
    }

    /// Which offset in the typed field a pointer here lands on, or nothing when it is elsewhere.
    fn field_boundary(&self, x: i32, y: i32) -> Option<usize> {
        let editing = self.editing_field(false)?;
        let metrics = editing.metrics?;
        let band = self.typed_band()?;
        editor::text_boundary(
            band,
            prompt::field_layout(band).viewport(metrics),
            editing.query,
            self.field_cursor_map.as_ref(),
            (x, y),
        )
    }

    /// Resolves a press inside the open question, so nothing behind the scrim can answer one.
    ///
    /// A press that lands on the backdrop abandons the question: the scrim takes every press the
    /// dialog does not, and letting it fall through to the panel would act on a control the person
    /// pressing cannot see.
    fn press_prompt(&mut self, x: f32, y: f32) -> OverlayEffect {
        let (Some(layout), Some(asked)) = (self.prompt_layout(), self.prompt.as_ref()) else {
            return OverlayEffect::None;
        };
        let intent = match layout.target_at(x, y) {
            // The eye is the only thing here a press can reach that is not an answer, and the
            // question still states what it means: one source for the act, whichever surface asks.
            Some(PromptTarget::Reveal) => asked.press_intent(None),
            Some(PromptTarget::Answer(option)) => asked.press_intent(Some(option)),
            Some(PromptTarget::Close) => return self.abandon_prompt(),
            None if layout.dismisses(x, y) => return self.abandon_prompt(),
            None => return OverlayEffect::None,
        };
        match intent {
            Some(intent) => self.perform(intent),
            None => OverlayEffect::None,
        }
    }

    /// Puts the open question away without answering it, whichever question it is.
    ///
    /// Escape, the close control and a press on the scrim all mean this, and none of them should
    /// have to know whether a passphrase or an account is being asked for.
    fn abandon_prompt(&mut self) -> OverlayEffect {
        if self.joining.is_some() {
            self.answer_enterprise(false)
        } else {
            self.answer_secret(false)
        }
    }

    /// The field a prompt is being typed into right now, and everything needed to draw it.
    ///
    /// Nothing when no question is up. A secret asks for one thing and puts it in the first
    /// band; an account asks for two and the answer moves between them, so which band is being
    /// edited is a fact the panel has to state rather than assume.
    fn editing_field(&self, caret_visible: bool) -> Option<EditingField<'_>> {
        // Both single-field questions, not just the agent's. The one that was missing here drew
        // no caret, never looked focused, and could not be clicked into — `field_boundary` gives
        // up on the same answer this returns.
        let (band, query) = if self.pending_secret.is_some() || self.pending_wifi_password.is_some()
        {
            (0, &self.typed)
        } else if self.joining.is_some() {
            if self.typing_password {
                (1, &self.typed)
            } else {
                (0, &self.identity)
            }
        } else {
            return None;
        };
        Some(EditingField {
            band,
            query,
            cursor_map: self.field_cursor_map.as_ref(),
            caret_visible,
            metrics: self.field_metrics,
        })
    }

    fn typed_field(&mut self) -> &mut TextInput {
        if self.joining.is_some() && !self.typing_password {
            &mut self.identity
        } else {
            &mut self.typed
        }
    }

    /// Takes whatever the secret agent collected while this cycle was dispatching.
    fn drain_secrets(&mut self) -> OverlayEffect {
        let Some(agent) = self.secret_agent.as_ref() else {
            return OverlayEffect::None;
        };
        let events = agent.drain();
        if events.is_empty() {
            return OverlayEffect::None;
        }
        for event in events {
            match event {
                SecretEvent::Ask(pending) => {
                    // One question at a time.
                    if self.pending_secret.is_some() {
                        pending.abandon();
                    } else {
                        self.reset_prompt_field();
                        self.pending_secret = Some(pending);
                    }
                }
                SecretEvent::Cancel { path, setting } => {
                    // Guarded by both, because NetworkManager names them and a cancel can arrive
                    // for a request that was already answered while another one opened.
                    let matches = self.pending_secret.as_ref().is_some_and(|pending| {
                        pending.request.path == path && pending.request.setting == setting
                    });
                    if matches {
                        if let Some(pending) = self.pending_secret.take() {
                            pending.abandon();
                        }
                        self.reset_prompt_field();
                    }
                }
            }
        }
        self.rebuild();
        OverlayEffect::Redraw
    }

    /// Acquires this cycle's poll transaction, or reports nothing to watch.
    ///
    /// A context that will not acquire means something else on this thread holds it, which cannot
    /// happen here — but reporting no descriptors is the honest answer either way, and the next
    /// cycle asks again.
    fn prepare_bus(&mut self) -> FeatureSources {
        let Some(context) = self.context.as_ref() else {
            return FeatureSources::default();
        };
        let Ok(plan) = context.prepare_poll() else {
            return FeatureSources::default();
        };
        let timeout = match plan.timeout() {
            // GLib spells "no deadline of my own" as -1, which is the session's default too.
            negative if negative < 0 => None,
            milliseconds => Some(Duration::from_millis(milliseconds as u64)),
        };
        let fds: Vec<_> = plan.fds().collect();
        self.bus_sources = fds.len();
        self.plan = Some(plan);
        FeatureSources { fds, timeout }
    }

    /// Dispatches whatever the bus delivered this cycle.
    ///
    /// Takes only the bus's own results: GLib refuses a count that is not exactly the one it
    /// asked for, and everything appended after them belongs to somebody else.
    fn dispatch_bus(&mut self, revents: &[i16]) -> OverlayEffect {
        let (Some(context), Some(plan)) = (self.context.as_ref(), self.plan.take()) else {
            return OverlayEffect::None;
        };
        let revents = &revents[..self.bus_sources.min(revents.len())];
        // A failed completion has already released the context by dropping the plan, and the next
        // cycle prepares a fresh one. There is nothing here to report to the user.
        let _ = context.complete_poll(plan, revents);
        // Dispatching is what runs the secret agent's callback, so its mailbox is drained
        // immediately after rather than on the next cycle: a question the user cannot see yet is
        // a network waiting for no reason.
        self.drain_secrets()
    }
}

impl OverlayFeature for ControlCenterFeature {
    fn take_clipboard_intent(&mut self) -> Option<OverlayClipboardIntent> {
        self.pending_clipboard.take()
    }

    /// Inserts whatever the clipboard held into the field in front.
    ///
    /// Reading only. Nothing here ever writes: copying a passphrase out of the prompt asking for
    /// it would put a secret on a clipboard every other application can read, and gains the user
    /// nothing they did not already have.
    fn clipboard_completed(&mut self, completion: OverlayClipboardCompletion) -> OverlayEffect {
        let OverlayClipboardCompletion::Read(Some(text)) = completion else {
            return OverlayEffect::None;
        };
        // A clipboard can hold a whole file. Only the first line is a credential, and the
        // newline that follows one copied out of a document is not part of it.
        let line = text.lines().next().unwrap_or_default().to_owned();
        if line.is_empty() {
            return OverlayEffect::None;
        }
        // No cap: a passphrase is up to sixty-three characters and nothing here should be
        // deciding which of them the user is allowed to have.
        self.insert_capped(&line, 0)
    }

    fn prepare_sources(&mut self) -> FeatureSources {
        let mut sources = self.prepare_bus();
        self.media_source_index = None;
        if let Some(client) = &self.media_client {
            self.media_source_index = Some(sources.fds.len());
            sources
                .fds
                .push((client.fd(), crate::platform::timer::POLLIN));
        }
        self.notif_source_index = None;
        if let Some(client) = &self.notification_client
            && !client.is_closed()
        {
            self.notif_source_index = Some(sources.fds.len());
            sources.fds.push((client.fd(), client.events()));
        }
        if let Some(worker) = self.worker.as_ref() {
            sources
                .fds
                .push((worker.fd(), crate::platform::timer::POLLIN));
        }
        // Only the fallback child has a descriptor of its own; a watched session listens on this
        // overlay's own context, which is already in this set.
        if let Some(fd) = self.audio_events.as_ref().and_then(AudioEvents::fd) {
            sources.fds.push((fd, crate::platform::timer::POLLIN));
        }
        // Whichever comes first: the bus has its own deadlines, and so does this panel. Taking
        // the later of the two would let one of them run late for the length of the other.
        let now = Instant::now();
        let mut due = self.until_due(now);
        // A scan indicator has to keep moving while the adapter is looking. Woken for its next
        // step and nothing finer: between two steps the mark is drawn exactly as it already
        // stands, and every frame is a whole panel repainted, so something that only says
        // "working" does not earn sixty — or thirty — of those a second.
        if self.scanning() {
            due = due.min(self.spin.until_step(now));
        }
        sources.timeout = Some(sources.timeout.map_or(due, |bus| bus.min(due)));
        sources
    }

    /// The panel's whole reconciliation, in one place: what the bus delivered, what the audio
    /// subscription said moved, and whatever fell due while this cycle was waiting.
    fn sources_ready(&mut self, revents: &[i16]) -> OverlayEffect {
        let media_readable = self
            .media_source_index
            .and_then(|index| revents.get(index))
            .is_some_and(|events| events & crate::platform::timer::POLLIN != 0);
        let notif_ready = self
            .notif_source_index
            .and_then(|index| revents.get(index))
            .is_some_and(|events| *events != 0);
        let bus = self.dispatch_bus(revents);
        let media = self.media_ready(media_readable, Instant::now());
        let notifs = self.notifications_ready(notif_ready);
        if let Some(worker) = self.worker.as_ref() {
            worker.drain_event();
        }
        // Asked every cycle rather than when a descriptor says so. The subscription listens on
        // this overlay's own context, which the bus dispatch above has just turned, so by here
        // whatever arrived has already been delivered and the only question left is whether any
        // of it mattered.
        let audio = self.drain_audio();
        let polled = self.reconcile();
        let notif_animating =
            self.tab == Tab::Notifications && self.advance_notif_openings(Instant::now());
        // Redrawn on its own clock rather than waiting for a reading to change: the whole point
        // of the indicator is that it moves while nothing else does. Only when it actually
        // moves, though — a cycle that leaves the mark on the spoke it was already on has
        // nothing new to show and asking for a frame there repaints the panel for nothing.
        let stepped = self.scanning() && self.spin.step(Instant::now());
        // The strongest answer wins: three sources looked at, and any one of them having moved
        // the panel is a reason to draw it.
        for effect in [bus, audio, polled] {
            if matches!(effect, OverlayEffect::Redraw) {
                return effect;
            }
        }
        if stepped || media || notifs || notif_animating {
            return OverlayEffect::Redraw;
        }
        OverlayEffect::None
    }

    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
        self.arm_media_tick(Instant::now());
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        self.layout_at(width, height).panel
    }

    /// A menu, not a modal — the reference's own words for this panel. It survives another
    /// overlay opening, and closes itself on an outside press or Escape.
    fn is_modal(&self) -> bool {
        false
    }

    /// Every pressable thing shows the pointer, and the field a question is typed into shows the
    /// beam — the same rule the launcher, the chooser and the gallery already keep for theirs.
    ///
    /// Only the field actually taking keys, because only that one answers a press by moving the
    /// caret. A beam over a band that would swallow the click promises an edit that never happens.
    fn hovered_cursor(&self) -> Option<PointerCursor> {
        // While a question is up the panel behind it is not a thing the pointer can address at
        // all, so only what the dialog offers may claim a cursor.
        if self.prompt.is_some() {
            if self.prompt_hover.is_some() {
                return Some(PointerCursor::Pointer);
            }
            let (x, y) = self.pointer?;
            return self
                .typed_band()
                .is_some_and(|band| band.contains(x, y))
                .then_some(PointerCursor::Text);
        }
        match self.pointer_hover {
            Some(
                ControlTarget::Sidebar(_)
                | ControlTarget::TabToggle
                | ControlTarget::Settings
                | ControlTarget::Media(_)
                | ControlTarget::Glyph(_)
                | ControlTarget::Chevron(_)
                | ControlTarget::Mute(_)
                | ControlTarget::Remove { .. }
                | ControlTarget::Track(_)
                | ControlTarget::Option { .. },
            ) => Some(PointerCursor::Pointer),
            Some(ControlTarget::Notification(target)) => target
                .uses_pointer_cursor()
                .then_some(PointerCursor::Pointer),
            Some(ControlTarget::Entry { .. }) | None => None,
        }
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            // Both single-field questions. The plain-WPA one used to fall past every arm here to
            // the catch-all at the bottom, so a field whose whole purpose is typing took no
            // typing at all — and Escape reached the panel-dismiss arm below, closing the whole
            // control center instead of the question it was aimed at.
            SessionInputEvent::Key { ref input, .. }
                if self.pending_secret.is_some() || self.pending_wifi_password.is_some() =>
            {
                self.type_into_secret(input)
            }
            SessionInputEvent::Key { ref input, .. } if self.joining.is_some() => {
                self.type_into_enterprise(input)
            }
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            } => OverlayEffect::Dismiss,
            // Walking the panel owns keyboard focus. Pointer hover remains independent so moving
            // across an inert card body cannot steal the action the keyboard is prepared to use.
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Down | KeyAction::Tab),
                ..
            } => self.move_highlight(1),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Up | KeyAction::Backtab),
                ..
            } => self.move_highlight(-1),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Home { .. }),
                ..
            } => self.highlight_edge(true),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::End { .. }),
                ..
            } => self.highlight_edge(false),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Activate),
                ..
            } => self.activate_highlight(),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Delete { .. } | KeyAction::Backspace { .. }),
                ..
            } if self.tab == Tab::Notifications => {
                if let Some(id) = self.focused_notification_id() {
                    return self.dismiss_notification(id);
                }
                OverlayEffect::None
            }
            // A slider has no place on it a key can aim at, so the arrows move it in steps
            // instead. On anything else they mean nothing, which is what they do.
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Right { .. }),
                ..
            } => self.nudge(SLIDER_STEP),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Left { .. }),
                ..
            } => self.nudge(-SLIDER_STEP),
            SessionInputEvent::PointerPressed {
                x,
                y,
                time_millis,
                button: PointerButton::Left,
                ..
            } => {
                // A press in an open question's field edits it and does nothing else. Checked
                // first, so a press there can never also reach a control behind the prompt.
                if let Some(at) = self.field_boundary(x, y) {
                    // Lifted out and put back so the gesture and the field it edits are not two
                    // borrows of the same value at once.
                    let mut gesture = std::mem::take(&mut self.pointer_edit);
                    let cursor_map = self.field_cursor_map.take();
                    let changed = gesture.pressed(
                        self.typed_field(),
                        cursor_map.as_ref(),
                        at,
                        time_millis,
                        x,
                        y,
                    );
                    self.field_cursor_map = cursor_map;
                    self.pointer_edit = gesture;
                    return if changed {
                        OverlayEffect::Redraw
                    } else {
                        OverlayEffect::None
                    };
                }
                self.pointer_edit.cancel();
                // An open question owns every press on the surface: its dialog answers what lands
                // on it, its scrim abandons it, and nothing behind either of them is reachable.
                if self.prompt.is_some() {
                    return self.press_prompt(x as f32, y as f32);
                }
                self.press(x as f32, y as f32)
            }
            SessionInputEvent::PointerMoved { x, y } => {
                self.pointer = Some((x as f32, y as f32));
                // Nothing behind the scrim lights up either: a panel that went on highlighting
                // under a modal would be promising presses it no longer takes.
                if let Some(layout) = self.prompt_layout() {
                    self.pointer_hover = None;
                    let hovered = layout.target_at(x as f32, y as f32);
                    if std::mem::replace(&mut self.prompt_hover, hovered) == hovered {
                        return OverlayEffect::None;
                    }
                    return OverlayEffect::Redraw;
                }
                // A held press on a track keeps setting it, so a drag behaves like a slider
                // rather than like a series of separate clicks.
                if self.media_drag.is_some() {
                    self.media_drag = Some(self.layout().media_fraction(x as f32));
                    return OverlayEffect::Redraw;
                }
                if let Some(index) = self.dragging {
                    let percent = self.layout().percent_at(&self.rows, index, x as f32);
                    return self.slide_to(index, percent);
                }
                let hovered = self.resolve_pointer_hover(x as f32, y as f32);
                if std::mem::replace(&mut self.pointer_hover, hovered) == hovered {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            SessionInputEvent::PointerReleased {
                button: PointerButton::Left,
                ..
            } => {
                if let Some(fraction) = self.media_drag.take() {
                    if self.prompt.is_none() {
                        self.media_action(MediaButton::Seek, fraction);
                    }
                    return OverlayEffect::Redraw;
                }
                if self.dragging.take().is_some() {
                    self.release_draft();
                }
                OverlayEffect::None
            }
            // A list that scrolled under an open question would move the rows behind it out from
            // under a scrim the user cannot press through anyway.
            SessionInputEvent::PointerScrolled { .. } if self.prompt.is_some() => {
                OverlayEffect::None
            }
            // A wheel over a level moves that level, which is what a wheel over a level means
            // everywhere else — on the bar, and in every mixer this panel sits beside. The list
            // still moves everywhere it is not over one.
            SessionInputEvent::PointerScrolled { rows }
                if rows != 0
                    && let Some(ControlTarget::Track(index)) = self.pointer_hover
                    && let Some(effect) = self.wheel_level(index, -rows) =>
            {
                effect
            }
            SessionInputEvent::PointerScrolled { rows } if rows != 0 => {
                let layout = self.layout();
                if self.tab == Tab::Notifications {
                    if !self
                        .pointer
                        .is_some_and(|(x, y)| scene::notifications::viewport(layout).contains(x, y))
                    {
                        return OverlayEffect::None;
                    }
                    let records = self.notification_records();
                    let next =
                        scene::notifications::scroll_by(layout, self.notif_scroll, rows, &records);
                    if (next - self.notif_scroll).abs() < f32::EPSILON {
                        return OverlayEffect::None;
                    }
                    self.notif_scroll = next;
                    self.reconcile_pointer_hover();
                    return OverlayEffect::Redraw;
                }
                // A wheel moves what is under it. The header card is fixed and, while a section
                // is open, so is every card above it — a wheel there was moving a list somewhere
                // else on the panel, which reads as the panel answering a gesture nobody aimed
                // at it.
                if !self
                    .pointer
                    .is_some_and(|(x, y)| layout.scroll_viewport(&self.rows).contains(x, y))
                {
                    return OverlayEffect::None;
                }
                let next = layout.scroll_by(&self.rows, rows);
                if next == self.scroll {
                    return OverlayEffect::None;
                }
                self.scroll = next;
                // The list moved, not the pointer: the same reason a rebuild re-resolves rather
                // than clears, and the row that slid under the pointer is the one now lit.
                self.reconcile_pointer_hover();
                OverlayEffect::Redraw
            }
            SessionInputEvent::PointerLeft => {
                // Forgotten with the hover, so the beam reverts the moment the pointer is off the
                // field rather than staying on whatever it was last over.
                self.pointer = None;
                // The pointer leaving mid-drag is not a choice, so nothing new is sent. What the
                // panel goes back to showing is the last value that actually went out, which is
                // what the machine is doing.
                let dragged = self.dragging.take().is_some();
                let media_dragged = self.media_drag.take().is_some();
                if dragged {
                    self.cancel_draft();
                }
                let changed = dragged && self.rebuilt_changed();
                let lit = self.pointer_hover.take().is_some() | self.prompt_hover.take().is_some();
                if !lit && !changed && !media_dragged {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            _ => OverlayEffect::None,
        }
    }

    /// The shell's field size, like every other surface that takes typing. This panel used to set
    /// its bands in its own reading size, which is what made its question a different control.
    fn field_text_size(&self) -> f32 {
        prompt::FIELD_TEXT_SIZE
    }

    fn text_line_metrics_feedback(&mut self, feedback: TextLineMetricsFeedback) {
        self.field_metrics = Some(feedback.metrics);
    }

    fn text_cursor_map_feedback(&mut self, feedback: TextCursorMapFeedback) {
        self.field_cursor_map = Some(feedback.into_cursor_map());
    }

    fn scene(&self, width: i32, height: i32, caret_visible: bool) -> OverlayScene {
        let notif_records = if self.tab == Tab::Notifications {
            self.notification_records()
        } else {
            Vec::new()
        };
        let notifications = (self.tab == Tab::Notifications).then_some(NotificationsView {
            available: self.notifications.available,
            dnd_enabled: self.notifications.dnd_enabled,
            records: &notif_records,
            images: &self.notif_cache.images,
            geometries: &self.notif_cache.geometries,
            scroll_offset: self.notif_scroll,
        });
        scene::compose_tab(
            scene::View {
                controls: &self.rows,
                open: self.open_section(),
                pointer_hover: self.pointer_hover,
                keyboard_focus: self.keyboard_focus,
                spin: self.spin.turns(),
                avatar: self.services.avatar.as_deref(),
                name: self.services.name.as_deref(),
                uptime: self.uptime.as_deref(),
                theme: &self.theme,
                scroll: self.scroll,
                prompt: self.prompt.as_ref().map(|control| PromptView {
                    control,
                    error: self.prompt_error.as_deref(),
                    hover: self.prompt_hover,
                    editing: self.editing_field(caret_visible),
                    palette: &self.theme.palette,
                }),
                width,
                height,
                anchor_x: self.anchor_x,
                bar_bottom: self.bar_bottom,
            },
            self.tab,
            self.language,
            self.tab_header.as_ref(),
            (self.tab == Tab::Home)
                .then(|| {
                    self.media.as_ref().map(|state| scene::MediaView {
                        state,
                        elapsed: self
                            .media_drag
                            .map(|f| f * state.length)
                            .or_else(|| self.pending_seek.map(|s| s.seconds))
                            .or_else(|| state.elapsed(Instant::now())),
                    })
                })
                .flatten(),
            notifications,
            SidebarIndicators {
                dnd_enabled: self.notifications.dnd_enabled,
                unread_count: self.notifications.unread_count as usize,
            },
        )
    }
}

pub(crate) fn run(
    anchor_x: Option<i32>,
    bar_bottom: Option<i32>,
    tab: Option<Tab>,
    control: crate::platform::control::Server,
) -> Result<(), String> {
    let mut feature = ControlCenterFeature {
        media_client: media_ipc::Client::connect(),
        notification_client: notification_panel_ipc::Client::connect(),
        ..ControlCenterFeature::default()
    };
    if feature.worker.is_none() {
        return Err("control center refresh worker is unavailable".into());
    }
    feature.language = preferences::session_config().language();
    feature.opened_from_a_bar(anchor_x, bar_bottom);
    feature.prefetch_pending = true;
    feature.open_tab(tab.unwrap_or(Tab::Home));
    OverlaySession::with_control(feature, control).run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::controlcenter::model::{ControlId, ControlKind, DeviceOption, RowAction};
    use crate::platform::audio::Endpoint;
    use crate::platform::system_services::{BluetoothState, PowerProfile};
    use crate::platform::wifi::Network;

    /// A field already holding `text`, as a user who typed it would leave it.
    fn field(text: &str) -> TextInput {
        let mut input = TextInput::default();
        input.insert(text);
        input
    }

    fn press_key(feature: &mut ControlCenterFeature, action: KeyAction) -> OverlayEffect {
        feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(action),
            reset_caret: false,
        })
    }

    #[test]
    fn media_seek_release_does_not_paint_the_old_position_while_waiting() {
        let dir = std::env::temp_dir().join(format!("rhyven-media-seek-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (mut host, client) = media_ipc::test_pair(&std::fs::File::open(&dir).unwrap().into());
        let mut feature = fixture();
        feature.resized(1920, 1080);
        feature.media_client = Some(client);
        let mut state = NowPlaying::sample();
        state.controls.playing = false;
        state.art = Some(std::sync::Arc::new(crate::platform::icon::IconPixels {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        }));
        host.receive(Some(&state));
        feature.media_ready(true, Instant::now());
        host.receive(Some(&state));
        assert!(
            feature
                .scene(1920, 1080, false)
                .images
                .iter()
                .any(|image| image.pixels == state.art)
        );
        let shows = |feature: &ControlCenterFeature, label: &str| {
            feature
                .scene(1920, 1080, false)
                .text
                .iter()
                .any(|t| t.content == label)
        };
        assert!(shows(&feature, "0:30"));
        feature.media_drag = Some(0.75);
        assert!(shows(&feature, "1:30"));
        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: 0,
            y: 0,
        });
        assert_eq!(host.receive(Some(&state)).unwrap().fraction, 0.75);
        assert!(
            shows(&feature, "1:30"),
            "release must not snap back to 0:30"
        );
        host.publish(Some(&state));
        feature.media_ready(true, Instant::now());
        assert!(shows(&feature, "1:30"), "old in-flight reading");
        host.receive(Some(&state));
        state.position = Some(90.0);
        host.publish(Some(&state));
        feature.media_ready(true, Instant::now());
        assert!(shows(&feature, "1:30"));
        assert!(feature.pending_seek.is_none());
        feature.keyboard_focus = Some(ControlTarget::Media(MediaButton::Seek));
        feature.nudge(-1);
        feature.nudge(-1);
        assert!(
            shows(&feature, "1:20"),
            "successive nudges use the requested position"
        );
        let expiry = feature.pending_seek.unwrap().deadline;
        assert_eq!(feature.media_tick, Some(expiry));
        assert!(feature.media_ready(false, expiry));
        assert!(
            shows(&feature, "1:30"),
            "refusal restores the actual position"
        );
        assert!(feature.media_tick.is_none());
        host.receive(Some(&state));
        feature.nudge(1);
        state.generation += 1;
        state.position = Some(3.0);
        host.publish(Some(&state));
        feature.media_ready(true, Instant::now());
        assert!(shows(&feature, "0:03"), "new track supersedes the preview");
        drop(feature);
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn media_pending_seek_settles_on_playing_drift_and_keyframe_snaps_but_rejects_stale_replies() {
        let started = Instant::now();
        let seek = PendingSeek {
            origin: Some(30.0),
            seconds: 90.0,
            started,
            deadline: started + Duration::from_millis(1500),
        };
        let mut next = NowPlaying::sample();
        next.controls.playing = true;
        next.rate = 1.0;

        // Stale pre-seek reading still near 30s must not settle the seek.
        next.position = Some(30.4);
        assert!(!seek.settled(&next, started + Duration::from_millis(400)));

        // Playing reply after 800ms of buffering matches the projected 90.8s trajectory.
        next.position = Some(90.8);
        assert!(seek.settled(&next, started + Duration::from_millis(800)));

        // HLS/DASH keyframe snap 2s short of 90.4s is far from origin (30.4s) and settles.
        next.position = Some(88.4);
        assert!(seek.settled(&next, started + Duration::from_millis(400)));

        // A small 1s seek refused by the player (staying at 30.0s) must not settle early.
        let tiny = PendingSeek {
            origin: Some(30.0),
            seconds: 31.0,
            started,
            deadline: started + Duration::from_millis(1500),
        };
        next.controls.playing = false;
        next.position = Some(30.0);
        assert!(!tiny.settled(&next, started + Duration::from_millis(200)));
    }

    #[test]
    fn media_ticks_only_while_visible_and_playing() {
        let mut feature = fixture();
        let state = NowPlaying::sample();
        let now = state.sampled;
        feature.media = Some(state);
        feature.resized(1920, 1080);
        feature.arm_media_tick(now);
        assert_eq!(feature.media_tick, Some(now + Duration::from_secs(1)));
        assert!(!feature.media_ready(false, now));
        assert!(feature.media_ready(false, now + Duration::from_secs(1)));
        feature.media.as_mut().unwrap().controls.playing = false;
        feature.arm_media_tick(now);
        assert!(feature.media_tick.is_none());
        feature.media.as_mut().unwrap().controls.playing = true;
        feature.resized(400, 180);
        assert!(feature.media_tick.is_none());
    }

    #[test]
    fn a_prompt_names_the_band_it_is_typed_into() {
        // A secret asks for one thing; an account asks for two and the answer moves between
        // them. Which band the caret belongs to is a fact the panel has to state, because the
        // field is drawn where it says and nowhere else.
        let mut feature = fixture();
        assert!(feature.editing_field(true).is_none());

        feature.joining = Some("Network".into());
        feature.typing_password = false;
        assert_eq!(feature.editing_field(true).map(|field| field.band), Some(0));
        feature.typing_password = true;
        assert_eq!(feature.editing_field(true).map(|field| field.band), Some(1));
    }

    #[test]
    fn a_field_shows_what_it_holds_and_no_caret_of_its_own() {
        // The caret is a rule drawn over the text now, from where the glyphs actually landed.
        // It used to be a bar wedged into the string, which is a caret that cannot be measured,
        // cannot be selected around, and turns up in the text a test reads back.
        let mut secret = field("abcd");
        secret.set_password(true);

        let drawn = shown(&secret);

        assert_eq!(drawn.chars().count(), 4);
        assert!(!drawn.contains("abcd"));
        assert!(!drawn.contains('\u{2502}'));
    }

    #[test]
    fn the_panel_can_be_walked_and_acted_on_from_the_keyboard() {
        let mut feature = fixture();
        feature.resized(1920, 1080);
        assert!(feature.keyboard_focus.is_none());

        // Nothing highlighted yet, so down enters at the first control.
        press_key(&mut feature, KeyAction::Down);
        let first = feature.keyboard_focus.expect("the walk landed somewhere");
        press_key(&mut feature, KeyAction::Down);
        assert_ne!(feature.keyboard_focus, Some(first));
        // And back is back, not somewhere new.
        press_key(&mut feature, KeyAction::Up);
        assert_eq!(feature.keyboard_focus, Some(first));
        // Tab is the same walk, which is what it is everywhere else.
        press_key(&mut feature, KeyAction::Tab);
        press_key(&mut feature, KeyAction::Backtab);
        assert_eq!(feature.keyboard_focus, Some(first));
    }

    #[test]
    fn pressing_the_profile_settings_button_launches_settings_and_dismisses() {
        let mut feature = fixture();
        feature.resized(1920, 1080);
        let button = feature.layout().settings_button();
        let x = (button.x + button.width * 0.5) as i32;
        let y = (button.y + button.height * 0.5) as i32;

        assert_eq!(
            feature.handle_input(SessionInputEvent::PointerMoved { x, y }),
            OverlayEffect::Redraw
        );
        assert_eq!(feature.hovered_cursor(), Some(PointerCursor::Pointer));
        assert_eq!(
            feature.handle_input(SessionInputEvent::PointerPressed {
                button: PointerButton::Left,
                x,
                y,
                serial: 1,
                time_millis: 1,
            }),
            OverlayEffect::Dismiss
        );
        assert!(feature.settings_requested);

        // Keyboard activation on the focused settings button triggers the same path.
        let mut by_key = fixture();
        by_key.resized(1920, 1080);
        by_key.keyboard_focus = Some(ControlTarget::Settings);
        assert_eq!(
            press_key(&mut by_key, KeyAction::Activate),
            OverlayEffect::Dismiss
        );
        assert!(by_key.settings_requested);
    }

    #[test]
    fn the_arrows_move_the_highlighted_slider_and_nothing_else() {
        let mut feature = fixture();
        feature.resized(1920, 1080);
        let track = feature
            .layout()
            .targets(&feature.rows)
            .into_iter()
            .find(|target| matches!(target, ControlTarget::Track(_)))
            .expect("the panel has a slider");
        let ControlTarget::Track(index) = track else {
            unreachable!("filtered above")
        };
        let before = match feature.rows[index].kind {
            ControlKind::Slider { value, .. } => value,
            _ => unreachable!("a track belongs to a slider"),
        };

        feature.keyboard_focus = Some(track);
        press_key(
            &mut feature,
            KeyAction::Right {
                extend: false,
                by_word: false,
            },
        );
        let after = match feature.rows[index].kind {
            ControlKind::Slider { value, .. } => value,
            _ => unreachable!("a track belongs to a slider"),
        };
        assert!(after > before, "{before} -> {after}");

        // A slider has no place a key can aim at, so Enter leaves it alone rather than guessing.
        assert_eq!(
            press_key(&mut feature, KeyAction::Activate),
            OverlayEffect::None
        );

        // And on anything that is not a slider the arrows mean nothing.
        feature.keyboard_focus = feature
            .layout()
            .targets(&feature.rows)
            .into_iter()
            .find(|target| matches!(target, ControlTarget::Glyph(_)));
        assert_eq!(
            press_key(
                &mut feature,
                KeyAction::Left {
                    extend: false,
                    by_word: false
                }
            ),
            OverlayEffect::None
        );
    }

    #[test]
    fn home_and_end_reach_the_ends_the_walk_would() {
        let mut feature = fixture();
        feature.resized(1920, 1080);
        let targets = feature.layout().targets(&feature.rows);

        press_key(&mut feature, KeyAction::End { extend: false });
        assert_eq!(feature.keyboard_focus, targets.last().copied());
        press_key(&mut feature, KeyAction::Home { extend: false });
        assert_eq!(feature.keyboard_focus, targets.first().copied());
    }

    #[test]
    fn walking_past_the_fold_scrolls_what_it_lands_on_into_view() {
        // A walk that stopped at the fold could not reach the controls under it, and one that
        // moved the highlight without moving the panel would be acting on something the person
        // pressing cannot see.
        let mut feature = fixture();
        feature.resized(1920, 1080);
        // Enough controls to overflow. The panel's height is capped whatever the screen is, so
        // whether it scrolls is a question about how many rows there are.
        let base = feature.rows.clone();
        for _ in 0..8 {
            if Layout::max_scroll(&feature.rows) > 0 {
                break;
            }
            feature.rows.extend(base.iter().cloned());
        }
        assert!(Layout::max_scroll(&feature.rows) > 0, "the panel scrolls");

        press_key(&mut feature, KeyAction::End { extend: false });

        let row = Layout::target_row(feature.keyboard_focus.expect("the walk landed somewhere"));
        let line = Layout::line_of(&feature.rows, row).expect("the row is on a line");
        let on_screen = Layout::visible_lines(&feature.rows);
        assert!(
            line >= feature.scroll && line < feature.scroll + on_screen,
            "line {line} is highlighted off a panel showing {}..{}",
            feature.scroll,
            feature.scroll + on_screen
        );
    }

    /// What the bar said reaches the scene, both halves of it.
    ///
    /// Two places to drop it and neither reports: taken on the way in and handed to the scene on
    /// the way out. The panel opens inside the bar either way, and looks like a rendering fault
    /// rather than a number that never arrived.
    #[test]
    fn what_the_bar_said_about_itself_reaches_the_scene() {
        let mut feature = fixture();
        let resting = feature.scene(1920, 1080, false);
        let top = |scene: &OverlayScene| {
            scene
                .shapes
                .first()
                .map(|shape| shape.bounds.y)
                .expect("the panel is drawn")
        };

        feature.opened_from_a_bar(Some(1620), Some(96));
        assert_eq!(feature.bar_bottom, 96.0, "taken on the way in");

        let hung = feature.scene(1920, 1080, false);
        assert!(
            top(&hung) > top(&resting),
            "and handed to the scene: a taller bar puts the panel lower, {} vs {}",
            top(&hung),
            top(&resting)
        );
        assert_eq!(top(&hung), 96.0 + super::super::scene::PANEL_GAP);

        // Nothing from a bar leaves both where they were.
        let mut typed = fixture();
        typed.opened_from_a_bar(None, None);
        assert_eq!(top(&typed.scene(1920, 1080, false)), top(&resting));
    }

    #[test]
    fn failed_audio_subscription_retries_by_deadline_not_by_frame() {
        let mut feature = fixture();
        let now = Instant::now();
        feature.context = GlibContext::new();
        feature.audio_events = Some(AudioEvents::Ended);
        feature.drain_audio_at(now);
        assert!(feature.audio_events.is_none());
        assert_eq!(feature.until_due(now), Duration::from_secs(5));
        for offset in [0, 1, 2, 4] {
            feature.drain_audio_at(now + Duration::from_secs(offset));
            assert!(feature.audio_events.is_none());
            assert_eq!(feature.audio_retry_at, now + Duration::from_secs(5));
        }
    }

    /// A feature with a known state and no bus, so nothing here can reach a real daemon.
    pub(super) fn fixture() -> ControlCenterFeature {
        let mut feature = ControlCenterFeature {
            media_client: None,
            media: None,
            media_tick: None,
            media_drag: None,
            pending_seek: None,
            media_source_index: None,
            notification_client: None,
            notif_source_index: None,
            notifications: NotificationSnapshot::default(),
            notif_cache: NotificationCache::default(),
            notif_scroll: 0.0,
            notif_expanded: HashSet::new(),
            notif_openings: HashMap::new(),
            notif_dismiss_successor: None,
            notif_rasterizer: None,
            bar_bottom: super::scene::BAR_BOTTOM_FALLBACK,
            language: Language::En,
            settings_requested: false,
            field_cursor_map: None,
            field_metrics: None,
            pointer_edit: editor::EditorPointer::default(),
            // Never the machine's own: a unit test must not read the desktop database, and every
            // test that wants an icon hands its own entries to `attach_stream_icons`.
            apps: Some(Vec::new()),
            scroll: 0,
            uptime: None,
            draft: None,
            // No subscription and no deadline that will ever come due: a unit test must not
            // spawn a PulseAudio client, and nothing here is measuring real time.
            audio_events: None,
            audio_retry_at: Instant::now() + Duration::from_secs(5),
            audio_helpers: crate::platform::process::Helpers::default(),
            bus_sources: 0,
            next_network: Instant::now() + Duration::from_secs(3_600),
            next_uptime: Instant::now() + Duration::from_secs(3_600),
            joining: None,
            identity: TextInput::default().sensitive(),
            typing_password: false,
            prompt: None,
            prompt_hover: None,
            prompt_error: None,
            prompt_attempt: None,
            pending_clipboard: None,
            bus: None,
            context: None,
            plan: None,
            worker: None,
            applied_generation: 0,
            pending_refresh: false,
            prefetch_pending: false,
            settled: None,
            pending_actions: VecDeque::new(),
            typed: TextInput::default().sensitive(),
            revealed: false,
            secret_agent: None,
            pending_secret: None,
            pending_wifi_password: None,
            pending_wifi_attempt: None,
            pending_bluetooth_attempt: None,
            audio: AudioState {
                sink: Endpoint {
                    volume: 40,
                    muted: false,
                    available: true,
                },
                source: Endpoint::default(),
            },
            brightness: None,
            services: SystemServices {
                power_profile: Some(PowerProfile::Balanced),
                link: None,
                bluetooth: Some(BluetoothState::Powered),
                bluetooth_connected: 0,
                wireless_enabled: Some(true),
                wireless: None,
                avatar: None,
                name: None,
            },
            outputs: Vec::new(),
            inputs: Vec::new(),
            streams: Vec::new(),
            networks: Vec::new(),
            scan: ScanWindow::default(),
            spin: Spinner::default(),
            bluetooth_deadline: None,
            last_nonempty_networks: Vec::new(),
            bluetooth_devices: Vec::new(),
            adapters: Vec::new(),
            bluetooth_adapter: None,
            wired_profiles: Vec::new(),
            tab: Tab::Home,
            rows: Vec::new(),
            tab_header: None,
            pointer_hover: None,
            pointer: None,
            keyboard_focus: None,
            dragging: None,
            theme: Theme::DEFAULT,
            width: 1920,
            height: 1080,
            anchor_x: 960.0,
        };
        // Registered after the first read, so a question that arrives immediately finds a panel
        // whose rows already exist to be drawn beside. Only the secret agent: pairing is answered
        // by the resident shell, which is up whether this panel is or not.
        feature.secret_agent = feature.bus.as_ref().and_then(SecretAgent::register);
        feature.rebuild();
        feature
    }

    #[test]
    fn every_card_opens_something() {
        // A card is a control, and a control that does nothing when it is pressed is worse than
        // one that is not there. Whatever the machine has, each card the panel draws has to have
        // a body to show — even if that body is a list of one or a single line of diagnostics.
        let mut feature = fixture();
        let adapter = |interface: &str, kind| NetworkDevice {
            interface: interface.into(),
            adapter: kind,
            state: network_devices::LinkState::Disconnected,
            address: None,
            carrier: false,
        };
        feature.adapters = vec![
            adapter("enp6s0", Adapter::Wired),
            adapter("wlo1", Adapter::Wireless),
        ];
        feature.services.wireless_enabled = Some(false);
        feature.services.bluetooth = Some(BluetoothState::Off);
        feature.bluetooth_adapter = Some(AdapterInfo {
            name: "diobyos".into(),
            powered: false,
            discoverable: false,
            discovering: false,
        });
        feature.rebuild();

        for id in [
            ControlId::Wireless,
            ControlId::Ethernet,
            ControlId::Output,
            ControlId::Bluetooth,
        ] {
            let card = feature.rows.iter().find(|row| row.id == id);
            assert!(
                card.is_some_and(|row| row.section.is_some()),
                "{id:?} draws no chevron in {:?}",
                feature.rows.iter().map(|row| row.id).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn the_panel_offers_only_what_this_machine_has() {
        let feature = fixture();

        // No microphone and no backlight in the fixture, so neither gets a row.
        let ids: Vec<_> = feature.rows.iter().map(|row| row.id).collect();
        assert_eq!(
            ids,
            vec![
                super::super::model::ControlId::OutputVolume,
                // Present even with no backlight, dimmed: the reference always draws the pair.
                super::super::model::ControlId::Brightness,
                super::super::model::ControlId::Wireless,
                // The card that names the output in use, which the fixture has even with one
                // device: there is always something sound is going to.
                super::super::model::ControlId::Output,
                super::super::model::ControlId::Bluetooth,
            ]
        );
    }

    #[test]
    fn without_a_system_bus_a_switch_press_changes_nothing() {
        let mut feature = fixture();
        let before = feature.services.clone();

        // The rows still draw — they were read before the bus went away — but pressing one
        // cannot pretend to have worked.
        let effect = feature.perform(ControlIntent::SetWireless(false));

        assert_eq!(effect, OverlayEffect::None);
        assert_eq!(feature.services, before);
    }

    #[test]
    fn the_trailing_control_on_an_application_level_silences_that_application() {
        // The whole point of moving it: the badge slot is the program's picture now, so the
        // press that used to land on the leading edge has to land at the trailing one and mean
        // exactly the same thing.
        let mut feature = fixture();
        feature.rows = vec![Control {
            id: ControlId::Stream(7),
            section: None,
            glyph: "",
            label: "mpv".into(),
            kind: ControlKind::Slider {
                value: 60,
                muted: false,
                app: Some(crate::features::controlcenter::model::AppStream::default()),
            },
        }];
        let layout = feature.layout();
        let mute = layout.mute(&feature.rows, 0).expect("an application mutes");

        assert_eq!(
            layout.target_at(
                mute.x + mute.width * 0.5,
                mute.y + mute.height * 0.5,
                &feature.rows
            ),
            Some(ControlTarget::Mute(0))
        );
        feature.press(mute.x + mute.width * 0.5, mute.y + mute.height * 0.5);
        assert!(
            feature.pending_actions.iter().any(|action| matches!(
                action,
                WorkerAction::Intent(ControlIntent::ToggleStreamMute { id: 7 })
            )),
            "the press did not reach the mute intent"
        );
        // And it did not start a drag: the control stands inside the track's press band, and a
        // press that both muted and set a level would be two acts from one click.
        assert!(feature.dragging.is_none());
    }

    #[test]
    fn a_press_outside_the_panel_closes_the_menu() {
        // A menu holds no focus grab, so the outside press is its own to answer — and it means
        // close. Inside the panel, a press on nothing at all stays inert.
        let mut feature = fixture();

        assert_eq!(feature.press(0.0, 0.0), OverlayEffect::Dismiss);
        let panel = feature.layout().panel;
        assert_eq!(
            feature.press(panel.x + panel.width - 1.0, panel.y + 1.0),
            OverlayEffect::None
        );
        assert!(feature.dragging.is_none());
    }

    #[test]
    fn an_inert_entry_body_has_no_press_action_or_pointer_cursor() {
        let mut feature = fixture();
        feature.rows = vec![Control {
            id: ControlId::BluetoothDevices,
            section: None,
            glyph: "",
            label: "Devices".into(),
            kind: ControlKind::Devices {
                options: vec![DeviceOption {
                    name: "/device/headphones".into(),
                    description: "Headphones".into(),
                    meta: Some("Available".into()),
                    is_default: false,
                    removable: false,
                    action: RowAction::Link { pair: true },
                    glyph: None,
                    locked: false,
                }],
            },
        }];
        let entry = feature.layout().device(&feature.rows, 0, 0);
        let x = (entry.x + 4.0) as i32;
        let y = (entry.y + entry.height * 0.5) as i32;
        let keyboard_focus = ControlTarget::Option { row: 0, option: 0 };
        feature.keyboard_focus = Some(keyboard_focus);

        assert_eq!(
            feature.handle_input(SessionInputEvent::PointerMoved { x, y }),
            OverlayEffect::Redraw
        );
        assert_eq!(
            feature.pointer_hover,
            Some(ControlTarget::Entry { row: 0, option: 0 })
        );
        assert_eq!(feature.keyboard_focus, Some(keyboard_focus));
        assert_eq!(feature.hovered_cursor(), None);
        assert_eq!(feature.press(x as f32, y as f32), OverlayEffect::None);
    }

    #[test]
    fn rebuild_clamps_scroll_and_keeps_only_live_focus() {
        let mut feature = with_a_network();
        feature.tab = Tab::Wifi;
        feature.resized(480, 220);
        feature.rebuild();
        let targets = feature.layout().targets(&feature.rows);
        feature.keyboard_focus = targets.last().copied();
        feature.pointer_hover = Some(ControlTarget::Entry { row: 0, option: 0 });
        feature.scroll = usize::MAX;

        feature.networks.clear();
        feature.rebuild();

        let layout = feature.layout();
        assert!(feature.scroll <= layout.max_scroll_for(&feature.rows));
        assert!(feature.pointer_hover.is_none());
        let live = layout.targets(&feature.rows);
        assert!(
            feature
                .keyboard_focus
                .is_none_or(|focus| live.contains(&focus))
        );
    }

    /// Which row the fixture's own volume slider is, since the panel builds its rows from what
    /// the machine has rather than from a fixed list.
    fn slider_row(feature: &ControlCenterFeature) -> usize {
        feature
            .rows
            .iter()
            .position(|row| row.id == ControlId::OutputVolume)
            .expect("the fixture has an output volume slider")
    }

    fn drafted(feature: &ControlCenterFeature) -> Option<u8> {
        feature.draft.map(|draft| draft.percent)
    }

    #[test]
    fn the_open_ethernet_section_stays_inside_the_panel() {
        let mut feature = fixture();
        feature.brightness = Some(Brightness { percentage: 20 });
        feature.audio.source = crate::platform::audio::Endpoint {
            volume: 90,
            muted: false,
            available: true,
        };
        feature.services.wireless_enabled = Some(false);
        feature.services.bluetooth = Some(BluetoothState::Off);
        feature.adapters = vec![
            NetworkDevice {
                adapter: Adapter::Wired,
                interface: "enp6s0".into(),
                address: Some("192.168.1.12".into()),
                state: network_devices::LinkState::Connected,
                carrier: true,
            },
            NetworkDevice {
                adapter: Adapter::Wireless,
                interface: "wlan0".into(),
                address: None,
                state: network_devices::LinkState::Unavailable,
                carrier: false,
            },
        ];
        feature.wired_profiles = vec![Profile {
            name: "Wired connection 1".into(),
            path: "/profile/1".into(),
            interface: Some("enp6s0".into()),
            active: true,
        }];
        feature.resized(1920, 1080);
        feature.tab = Tab::Ethernet;
        feature.rebuild();

        let layout = feature.layout();
        let bottom = layout.panel.y + layout.panel.height;
        let scene = feature.scene(1920, 1080, false);
        for text in &scene.text {
            assert!(
                text.baseline.1 <= bottom + 0.5,
                "text {:?} has baseline {} past the panel bottom {bottom}",
                text.content,
                text.baseline.1,
            );
        }
        // An open section's words are cut by the rect they carry rather than by where their
        // baseline lands, so the rect is what has to stay inside the panel.
        for (clip, text) in &scene.confined_text {
            assert!(
                clip.y + clip.height <= bottom + 0.5,
                "text {:?} is confined by a rect reaching past the panel bottom {bottom}",
                text.content,
            );
        }
        for shape in &scene.shapes {
            let shape_bottom = shape.bounds.y + shape.bounds.height;
            let clipped = shape
                .clip
                .is_some_and(|clip| clip.bounds.y + clip.bounds.height <= bottom + 0.5);
            assert!(
                shape_bottom <= bottom + 0.5 || clipped,
                "a shape reaches {shape_bottom} past the panel bottom {bottom} without a clip",
            );
        }
        // Staying inside the panel must never be achieved by not drawing what fits: the
        // section's last row is the profile the whole section exists to reach.
        assert!(
            scene
                .confined_text
                .iter()
                .any(|(_, text)| text.content == "Wired connection 1"),
            "the connection profile row is missing from a panel with room for it",
        );
    }

    /// The ceiling has to clear a real sweep, and the discovery has to outlast it.
    #[test]
    fn a_sweeps_ceiling_never_cuts_a_sweep_short() {
        const {
            // Measured on this machine a sweep lands near a second, and the ceiling has to clear
            // that by enough that no ordinary radio is cut off before it finishes.
            assert!(scan::CEILING.as_millis() >= 3_000);
            // And the discovery is the longer of the two, because it hears devices as they get
            // round to speaking rather than all at once.
            assert!(DISCOVERY_LIMIT.as_millis() > scan::CEILING.as_millis());
        }
    }

    /// One rule for both radios: pressing a scan that is running stops it.
    #[test]
    fn pressing_a_running_scan_stops_it_in_either_radio() {
        let mut feature = fixture();
        feature.scan.start(Instant::now());

        feature.perform(ControlIntent::RescanWifi);

        assert!(!feature.scan.is_running(), "a second press asks it to stop");
        assert!(feature.scan.deadline().is_none());
    }

    /// A discovery nobody stops is stopped anyway, because it has no end of its own.
    #[test]
    fn a_bluetooth_discovery_left_running_is_given_up_on() {
        let mut feature = fixture();
        feature.bluetooth_adapter = Some(AdapterInfo {
            name: "hci0".into(),
            powered: true,
            discoverable: false,
            discovering: true,
        });

        feature.perform(ControlIntent::SetBluetoothScanning(true));
        assert!(feature.bluetooth_deadline.is_some(), "the clock is wound");

        // Let it run out with the radio still looking.
        feature.bluetooth_deadline = Some(Instant::now() - Duration::from_millis(1));
        feature.pending_actions.clear();
        feature.reconcile();

        assert!(
            feature.pending_actions.iter().any(|action| matches!(
                action,
                WorkerAction::Intent(ControlIntent::SetBluetoothScanning(false))
            )),
            "nothing asked the radio to stop looking"
        );
        assert!(feature.bluetooth_deadline.is_none());
    }

    /// A sweep ends when the adapter says it ended, and its results are read there and then.
    #[test]
    fn a_sweep_ends_when_the_adapter_reports_finishing_it() {
        let mut feature = fixture();
        // The panel had already read the adapter before anybody asked for a sweep; that reading
        // is what the next one is measured against.
        feature.settle_wifi_scan(Some(100));
        feature.scan.start(Instant::now());
        feature.next_network = Instant::now() + Duration::from_secs(3);

        // A reading that did not cover it says nothing, and one from the same moment is the
        // sweep it already knew about.
        feature.settle_wifi_scan(None);
        feature.settle_wifi_scan(Some(100));
        assert!(
            feature.scan.is_running(),
            "neither of those is a sweep ending"
        );

        // A later one is the sweep being over.
        feature.settle_wifi_scan(Some(101));
        assert!(!feature.scan.is_running());
        assert!(
            feature.scan.deadline().is_none(),
            "the ceiling that would have ended it is dropped with it"
        );
        assert!(
            feature.next_network <= Instant::now(),
            "and what it found is read now rather than on the ordinary clock"
        );
    }

    fn observed_fixture() -> (ControlCenterFeature, std::sync::mpsc::Receiver<String>) {
        let (sender, receiver) = std::sync::mpsc::sync_channel(8);
        let _ = crate::platform::machine_writes::taken();
        let mut feature = fixture();
        let snapshot = ControlCenterSnapshot {
            bus_available: true,
            audio: feature.audio,
            outputs: Some(feature.outputs.clone()),
            inputs: Some(feature.inputs.clone()),
            streams: Some(feature.streams.clone()),
            networks: Some(feature.networks.clone()),
            adapters: feature.adapters.clone(),
            bluetooth_adapter: feature.bluetooth_adapter.clone(),
            wired_profiles: Some(feature.wired_profiles.clone()),
            bluetooth_devices: Some(feature.bluetooth_devices.clone()),
            brightness: feature.brightness,
            services: feature.services.clone(),
            uptime: feature.uptime.clone(),
            wifi_last_scan: None,
        };
        feature.worker = RefreshWorker::new_with_observer(sender, move |_scope| snapshot.clone());
        (feature, receiver)
    }

    fn recv_worker_write(
        feature: &mut ControlCenterFeature,
        receiver: &std::sync::mpsc::Receiver<String>,
    ) -> String {
        for _ in 0..100_000_000 {
            match receiver.try_recv() {
                Ok(write) => return write,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    feature.flush_pending_actions();
                    std::thread::yield_now();
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    panic!("worker write observer disconnected")
                }
            }
        }
        panic!("worker write did not arrive within the bounded reconciliation loop")
    }

    /// A reading that did not cover a list says so by leaving it out, and leaving it out has to
    /// mean "keep what you have" — not "there is nothing".
    #[test]
    fn a_source_a_reading_skipped_leaves_what_the_panel_already_held() {
        let mut held = vec!["kept".to_owned()];
        adopt(&mut held, None);
        assert_eq!(held, vec!["kept".to_owned()], "absent is not empty");

        adopt(&mut held, Some(Vec::new()));
        assert!(
            held.is_empty(),
            "a reading that covered it and found nothing is an answer, and replaces"
        );

        adopt(&mut held, Some(vec!["fresh".to_owned()]));
        assert_eq!(held, vec!["fresh".to_owned()]);
    }

    /// Reading by scope only works if opening a section asks for the list it just revealed.
    #[test]
    fn opening_a_section_asks_for_the_list_it_reveals() {
        let mut feature = fixture();
        let index = feature
            .rows
            .iter()
            .position(|row| row.section.is_some())
            .expect("the panel has a section to open");
        let section = feature.rows[index].section.expect("section");
        feature.pending_refresh = false;

        feature.fold(index);

        assert_eq!(feature.open_section(), Some(section), "the section opened");
        assert_eq!(feature.tab, Tab::from_section(section));
        assert!(
            feature.pending_refresh,
            "a reading taken while it was closed did not cover this list, so one is owed now"
        );

        // Returning to Home via the sidebar narrows the scope back to None.
        feature.pending_refresh = false;
        feature.switch_tab(Tab::Home);
        assert_eq!(feature.open_section(), None);
        assert_eq!(feature.tab, Tab::Home);
    }

    /// The panel has to keep answering while the machine works, and it was not.
    ///
    /// Re-reading here meant eleven bus reads on the panel's own loop, half a second each at
    /// worst — and this runs right after a wireless password is answered, when NetworkManager is
    /// busiest. The control socket another invocation reaches it through gives up after two
    /// seconds, so a slow reading read as "rhyven stopped".
    #[test]
    fn a_reading_owed_after_an_answer_is_asked_for_rather_than_taken() {
        let mut feature = fixture();
        feature.pending_refresh = false;

        let effect = feature.refresh();

        assert!(
            feature.pending_refresh,
            "the reading is owed, and the worker is what takes it"
        );
        assert!(
            matches!(effect, OverlayEffect::Redraw),
            "the rows are rebuilt from what is already held, so the panel answers immediately"
        );
    }

    /// The declined half of the same question takes the same path.
    #[test]
    fn declining_a_wireless_question_does_not_read_the_bus_on_the_panels_loop() {
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.pending_refresh = false;

        let effect = feature.answer_enterprise(false);

        assert_eq!(feature.joining, None, "the question closed");
        assert!(feature.pending_refresh, "and asked for a reading");
        assert!(matches!(effect, OverlayEffect::Redraw));
    }

    /// A row kept so the list does not flicker must not keep claiming what it was doing.
    #[test]
    fn a_network_the_radio_stopped_seeing_stops_claiming_to_be_the_one_in_use() {
        let network = |ssid: &str, active: bool| Network {
            ssid: ssid.into(),
            strength: 80,
            secured: true,
            enterprise: false,
            active,
            known: true,
        };
        let mut retained = vec![network("FRANCO", true), network("Vecino", false)];
        let mut displayed = Vec::new();

        // An answer that saw other networks and did not see FRANCO. Not a scan that found
        // nothing — that one is an answer about the radio, not about any network.
        retain_wifi_answer(
            &mut retained,
            &mut displayed,
            vec![network("Vecino", false)],
            false,
        );

        let franco = displayed
            .iter()
            .find(|entry| entry.ssid == "FRANCO")
            .expect("the row stays, so the list does not flicker out from under a pointer");
        assert!(
            !franco.active,
            "a network the radio cannot see is not one this machine is on, and the row was still \
             offering to disconnect from it"
        );
    }

    /// A wheel over a level is aimed at the level, not at the list under it.
    #[test]
    fn the_wheel_moves_the_level_it_is_pointed_at_rather_than_the_list() {
        let (mut feature, writes) = observed_fixture();
        let row = slider_row(&feature);
        let track = feature.layout().track(&feature.rows, row);
        let x = (track.x + track.width * 0.5) as i32;
        let y = (track.y + track.height * 0.5) as i32;
        feature.handle_input(SessionInputEvent::PointerMoved { x, y });
        assert_eq!(feature.pointer_hover, Some(ControlTarget::Track(row)));
        let before = feature.scroll;
        let level = match feature.rows[row].kind {
            ControlKind::Slider { value, .. } => value,
            _ => unreachable!("the fixture has an output volume slider"),
        };

        // The wheel reports downward motion as positive, so this is a push away from the user.
        feature.handle_input(SessionInputEvent::PointerScrolled { rows: -3 });

        assert_eq!(
            drafted(&feature),
            Some(level + 3),
            "three notches away from the user raise the level by three"
        );
        assert_eq!(feature.scroll, before, "the list must not have moved");
        assert_eq!(
            [recv_worker_write(&mut feature, &writes)],
            ["pactl set-sink-volume @DEFAULT_SINK@ {}%".replace("{}", &(level + 3).to_string())]
        );
        // A wheel never lets go, so the settle a release would have set has to be set anyway or
        // the draft outlives the gesture.
        assert!(feature.draft.and_then(|draft| draft.settles_at).is_some());
    }

    /// And a wheel anywhere else in the body still moves the list, which is the whole gesture it
    /// used to be.
    #[test]
    fn the_wheel_away_from_a_level_still_scrolls() {
        let mut feature = fixture();
        // Short enough that the rows do not all fit, because a list with room for everything has
        // nowhere to scroll to and would pass this without proving anything.
        feature.resized(1920, 240);
        let body = feature.layout().scroll_viewport(&feature.rows);
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (body.x + body.width * 0.5) as i32,
            y: (body.y + body.height * 0.5) as i32,
        });
        feature.pointer_hover = None;

        feature.handle_input(SessionInputEvent::PointerScrolled { rows: 3 });

        assert!(feature.scroll > 0, "the list moved");
        assert!(feature.draft.is_none(), "and no level was touched");
    }

    /// Opening on a specific tab lands straight on that tab's controls while preserving Home intact.
    #[test]
    fn opening_on_a_tab_shows_that_tabs_content_and_sidebar_switches_cleanly() {
        let mut feature = with_a_network();
        feature.services.wireless_enabled = Some(true);
        feature.services.bluetooth = Some(BluetoothState::Powered);

        feature.open_tab(Tab::Wifi);
        assert_eq!(feature.tab, Tab::Wifi);
        assert_eq!(feature.open_section(), Some(Section::Wifi));
        let ids: Vec<_> = feature.rows.iter().map(|row| row.id).collect();
        assert!(!ids.contains(&ControlId::Wireless), "{ids:?}");
        assert!(ids.contains(&ControlId::WifiNetworks), "{ids:?}");
        assert!(!ids.contains(&ControlId::Brightness), "{ids:?}");
        assert!(
            feature
                .tab_header
                .as_ref()
                .is_some_and(|header| header.title == "Wi-Fi" && header.has_enabled_toggle())
        );

        // Clicking the Home sidebar icon brings back the full Home dashboard.
        let home_btn = feature.layout().sidebar_button(Tab::Home);
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (home_btn.x + home_btn.width * 0.5) as i32,
            y: (home_btn.y + home_btn.height * 0.5) as i32,
        });
        assert_eq!(
            feature.pointer_hover,
            Some(ControlTarget::Sidebar(Tab::Home))
        );
        assert_eq!(feature.hovered_cursor(), Some(PointerCursor::Pointer));

        feature.press(
            home_btn.x + home_btn.width * 0.5,
            home_btn.y + home_btn.height * 0.5,
        );
        assert_eq!(feature.tab, Tab::Home);
        let home_ids: Vec<_> = feature.rows.iter().map(|row| row.id).collect();
        assert!(home_ids.contains(&ControlId::OutputVolume), "{home_ids:?}");
        assert!(home_ids.contains(&ControlId::Brightness), "{home_ids:?}");
        assert!(home_ids.contains(&ControlId::Wireless), "{home_ids:?}");
    }

    #[test]
    fn notifications_tab_syncs_ipc_visibility_snapshots_and_actions() {
        use crate::features::notifications::model::{NotificationAction, NotificationId, Urgency};
        use crate::platform::notification_panel_ipc::{HostEvent, PanelNotification};

        let dir = std::env::temp_dir().join(format!("rhyven-cc-notif-tab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let root: std::os::fd::OwnedFd = std::fs::File::open(&dir).unwrap().into();
        let (mut host, client) = notification_panel_ipc::test_pair(&root);

        let mut feature = fixture();
        feature.resized(1920, 1080);
        feature.notification_client = Some(client);

        let id = NotificationId::new(42).unwrap();
        let snapshot = NotificationSnapshot {
            available: true,
            dnd_enabled: false,
            unread_count: 1,
            records: vec![PanelNotification {
                id,
                app_name: "Mail".into(),
                app_icon: String::new(),
                desktop_entry: String::new(),
                summary: "New message".into(),
                body: "Hello from unified center".into(),
                actions: vec![NotificationAction {
                    key: "reply".into(),
                    label: "Reply".into(),
                }],
                body_links: Vec::new(),
                urgency: Urgency::Normal,
                unread: true,
                received_unix: 1_700_000_000,
                actionable: true,
                file: None,
                image: None,
            }],
        };
        host.publish(&snapshot);
        assert!(feature.notifications_ready(true));
        assert_eq!(feature.notifications.unread_count, 1);

        // Switching into the Notifications tab informs the resident so toasts pause.
        feature.switch_tab(Tab::Notifications);
        assert_eq!(
            host.poll_events(false, true),
            vec![HostEvent::Command(NotificationCommand::SetVisible(true))]
        );
        let scene = feature.scene(1920, 1080, false);
        assert!(scene.text.iter().any(|t| t.content == "New message"));

        // Pressing DND sends ToggleDnd over IPC.
        let dnd = scene::notifications::dnd_bounds(feature.layout(), true);
        feature.press(dnd.x + dnd.width * 0.5, dnd.y + dnd.height * 0.5);
        assert_eq!(
            host.poll_events(false, true),
            vec![HostEvent::Command(NotificationCommand::ToggleDnd)]
        );

        // Pressing Clear sends ClearHistory over IPC.
        let clear = scene::notifications::clear_bounds(feature.layout());
        feature.press(clear.x + clear.width * 0.5, clear.y + clear.height * 0.5);
        assert_eq!(
            host.poll_events(false, true),
            vec![HostEvent::Command(NotificationCommand::ClearHistory)]
        );

        // Leaving Notifications tab informs the resident so toasts resume.
        feature.switch_tab(Tab::Home);
        assert_eq!(
            host.poll_events(false, true),
            vec![HostEvent::Command(NotificationCommand::SetVisible(false))]
        );

        drop(feature);
        drop(host);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detail_tabs_wire_header_toggle_discoverable_switch_and_audio_mute_card() {
        use crate::features::controlcenter::model::HeaderAccessory;
        use crate::platform::bluetooth::AdapterInfo;
        use crate::platform::network_devices::{LinkState, NetworkDevice};

        let mut feature = fixture();
        feature.resized(1920, 1080);
        feature.services.wireless_enabled = Some(false);
        feature.services.bluetooth = Some(BluetoothState::Powered);
        feature.services.bluetooth_connected = 1;
        feature.bluetooth_adapter = Some(AdapterInfo {
            name: "hci0".into(),
            powered: true,
            discovering: false,
            discoverable: false,
        });
        feature.adapters = vec![
            NetworkDevice {
                adapter: Adapter::Wireless,
                interface: "wlan0".into(),
                address: None,
                state: LinkState::Disconnected,
                carrier: false,
            },
            NetworkDevice {
                adapter: Adapter::Wired,
                interface: "enp3s0".into(),
                address: None,
                state: LinkState::Disconnected,
                carrier: false,
            },
        ];

        // Wi-Fi off shows a clean off-state message and an enabled header switch (no Home card).
        feature.open_tab(Tab::Wifi);
        assert_eq!(feature.rows.len(), 1);
        assert_eq!(feature.rows[0].label, "Wi-Fi is off");
        let header = feature.tab_header.as_ref().expect("wifi header");
        assert_eq!(header.subtitle.as_deref(), Some("wlan0 · Off"));
        assert_eq!(
            header.accessory,
            HeaderAccessory::Toggle {
                on: false,
                enabled: true,
            }
        );
        let toggle = feature.layout().header_toggle();
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (toggle.x + toggle.width * 0.5) as i32,
            y: (toggle.y + toggle.height * 0.5) as i32,
        });
        assert_eq!(feature.pointer_hover, Some(ControlTarget::TabToggle));
        assert_eq!(feature.hovered_cursor(), Some(PointerCursor::Pointer));

        // Ethernet unplugged disables the header toggle and shows a clear status message.
        feature.open_tab(Tab::Ethernet);
        assert_eq!(feature.rows.len(), 1);
        assert_eq!(feature.rows[0].label, "No cable connected");
        assert_eq!(
            feature.tab_header.as_ref().map(|h| &h.accessory),
            Some(&HeaderAccessory::Toggle {
                on: false,
                enabled: false,
            })
        );
        assert!(matches!(feature.toggle_tab_header(), OverlayEffect::None));

        // Bluetooth powered shows explicit Discoverable ToggleSwitch row (no Home card or info heading).
        feature.open_tab(Tab::Bluetooth);
        assert_eq!(
            feature
                .tab_header
                .as_ref()
                .and_then(|h| h.subtitle.as_deref()),
            Some("hci0 · 1 connected")
        );
        assert_eq!(feature.rows[0].id, ControlId::BluetoothAdapter);
        assert_eq!(feature.rows[0].label, "Discoverable");
        assert_eq!(
            feature.rows[0].press_intent(None),
            Some(ControlIntent::SetBluetoothDiscoverable(true))
        );

        // Sound tab puts active device + live percentage in header and skips redundant volume heading.
        feature.audio.sink = Endpoint {
            available: true,
            volume: 65,
            muted: false,
        };
        feature.outputs = vec![Device {
            name: "sink.0".into(),
            description: "Built-in Speakers".into(),
            is_default: true,
        }];
        feature.open_tab(Tab::Sound);
        assert_eq!(
            feature
                .tab_header
                .as_ref()
                .and_then(|h| h.subtitle.as_deref()),
            Some("Built-in Speakers")
        );
        assert_eq!(
            feature.tab_header.as_ref().map(|h| &h.accessory),
            Some(&HeaderAccessory::Reading {
                text: "65%".into(),
                active: true,
            })
        );
        assert_eq!(feature.rows[0].id, ControlId::OutputLevel);
        assert!(
            !feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::Heading("Output volume"))
        );
        let mute_btn = feature.layout().glyph_for(&feature.rows, 0);
        assert_eq!(
            feature.layout().target_at(
                mute_btn.x + mute_btn.width * 0.5,
                mute_btn.y + mute_btn.height * 0.5,
                &feature.rows,
            ),
            Some(ControlTarget::Glyph(0))
        );
    }

    #[test]
    fn notifications_expand_collapse_animates_and_keeps_stable_keyboard_focus() {
        use crate::features::notifications::model::{NotificationId, Urgency};
        use crate::platform::notification_panel_ipc::{HostEvent, PanelNotification};

        let dir =
            std::env::temp_dir().join(format!("rhyven-cc-notif-expand-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let root: std::os::fd::OwnedFd = std::fs::File::open(&dir).unwrap().into();
        let (mut host, client) = notification_panel_ipc::test_pair(&root);

        let mut feature = fixture();
        feature.resized(1920, 1080);
        feature.notification_client = Some(client);

        let id1 = NotificationId::new(101).unwrap();
        let id2 = NotificationId::new(102).unwrap();
        let long_body = "One long notification message that wraps well beyond two lines so the \
                         expand chevron appears and clicking it grows the card smoothly across \
                         multiple lines without truncating everything to a single line.";
        let make_entry = |id: NotificationId, summary: &str, body: &str| PanelNotification {
            id,
            app_name: "App".into(),
            app_icon: String::new(),
            desktop_entry: String::new(),
            summary: summary.into(),
            body: body.into(),
            actions: Vec::new(),
            body_links: Vec::new(),
            urgency: Urgency::Normal,
            unread: true,
            received_unix: 1_700_000_000,
            actionable: false,
            file: None,
            image: None,
        };
        host.publish(&NotificationSnapshot {
            available: true,
            dnd_enabled: false,
            unread_count: 2,
            records: vec![
                make_entry(id1, "First", long_body),
                make_entry(id2, "Second", "Short body"),
            ],
        });
        assert!(feature.notifications_ready(true));
        feature.switch_tab(Tab::Notifications);
        let _ = host.poll_events(false, true);

        // At rest, a collapsed long-body card stays at 2 lines (opening == 1.0, expanded == false).
        let collapsed_records = feature.notification_records();
        assert!(
            collapsed_records[0].body_lines > BODY_LINES,
            "body must wrap past 2 lines: got {}",
            collapsed_records[0].body_lines
        );
        assert_eq!(collapsed_records[0].opening, 1.0);
        assert!(!collapsed_records[0].expanded);
        assert_eq!(
            collapsed_records[0].body_band_lines(),
            f32::from(BODY_LINES)
        );
        assert_eq!(collapsed_records[0].shaped_body_lines(), BODY_LINES);
        let collapsed_height = collapsed_records[0].height();

        // Click the expand chevron: card enters animated expansion.
        let placed =
            scene::notifications::rows(feature.layout(), &collapsed_records, feature.notif_scroll);
        let expand_btn = placed[0].card.expand.expect("expand chevron must appear");
        let effect = feature.press(
            expand_btn.x + expand_btn.width * 0.5,
            expand_btn.y + expand_btn.height * 0.5,
        );
        assert!(matches!(effect, OverlayEffect::Redraw));
        assert!(feature.notif_expanded.contains(&id1));
        let started = *feature
            .notif_openings
            .get(&id1)
            .expect("opening motion started");

        // Mid-transition: height is strictly between collapsed and expanded, body uses clipped band.
        let mid = feature.notification_records_at(started + motion::SHORT / 2);
        assert!(mid[0].body_band_moving());
        assert!(mid[0].height() > collapsed_height);

        // After motion::SHORT completes, the card settles at its full expanded height.
        assert!(feature.advance_notif_openings(started + motion::SHORT));
        assert!(feature.notif_openings.is_empty());
        let expanded_records = feature.notification_records();
        assert_eq!(expanded_records[0].opening, 1.0);
        assert!(expanded_records[0].expanded);
        assert_eq!(
            expanded_records[0].shaped_body_lines(),
            expanded_records[0].body_lines.min(EXPANDED_BODY_LINES)
        );
        let expanded_height = expanded_records[0].height();
        assert!(expanded_height > collapsed_height);

        // Rendered OverlayText keeps multiline constraint (not forced to 1 line).
        let expanded_scene = feature.scene(1920, 1080, false);
        let body_run = expanded_scene
            .text
            .iter()
            .find(|run| run.content == long_body)
            .expect("expanded body text in scene");
        assert!(
            body_run
                .constraint
                .is_some_and(|c| c.maximum_lines > BODY_LINES),
            "expanded body must allow > 2 lines: {:?}",
            body_run.constraint
        );

        // Keyboard Left collapses a focused card; Right expands it again.
        feature.keyboard_focus = Some(ControlTarget::Notification(NotificationTarget::Card(
            id1,
            CardZone::Surface,
        )));
        assert!(matches!(
            feature.handle_input(SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Left {
                    extend: false,
                    by_word: false,
                }),
                serial: 0,
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        ));
        assert!(!feature.notif_expanded.contains(&id1));
        let collapse_started = *feature
            .notif_openings
            .get(&id1)
            .expect("closing motion started");
        assert!(feature.advance_notif_openings(collapse_started + motion::SHORT));
        assert_eq!(feature.notification_records()[0].height(), collapsed_height);

        assert!(matches!(
            feature.handle_input(SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Right {
                    extend: false,
                    by_word: false,
                }),
                serial: 0,
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        ));
        assert!(feature.notif_expanded.contains(&id1));
        let reopen_started = *feature.notif_openings.get(&id1).unwrap();
        assert!(feature.advance_notif_openings(reopen_started + motion::SHORT));

        // New notification arriving at the top keeps keyboard focus locked on the same NotificationId.
        let id0 = NotificationId::new(100).unwrap();
        feature.keyboard_focus = Some(ControlTarget::Notification(NotificationTarget::Card(
            id1,
            CardZone::Surface,
        )));
        host.publish(&NotificationSnapshot {
            available: true,
            dnd_enabled: false,
            unread_count: 3,
            records: vec![
                make_entry(id0, "Newest", "Fresh"),
                make_entry(id1, "First", long_body),
                make_entry(id2, "Second", "Short body"),
            ],
        });
        assert!(feature.notifications_ready(true));
        assert_eq!(feature.focused_notification_id(), Some(id1));

        // Pressing Delete on focused id1 advances keyboard focus to its successor id2 once removed.
        feature.handle_input(SessionInputEvent::Key {
            input: KeyInput::Action(KeyAction::Delete { by_word: false }),
            serial: 0,
            reset_caret: false,
        });
        assert_eq!(
            host.poll_events(false, true),
            vec![HostEvent::Command(NotificationCommand::Dismiss(id1))]
        );
        host.publish(&NotificationSnapshot {
            available: true,
            dnd_enabled: false,
            unread_count: 2,
            records: vec![
                make_entry(id0, "Newest", "Fresh"),
                make_entry(id2, "Second", "Short body"),
            ],
        });
        assert!(feature.notifications_ready(true));
        assert_eq!(feature.focused_notification_id(), Some(id2));

        drop(feature);
        drop(host);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notifications_cache_defers_shaping_until_notifications_tab_opens() {
        use crate::features::notifications::model::{NotificationId, Urgency};
        use crate::platform::notification_panel_ipc::PanelNotification;

        let dir = std::env::temp_dir().join(format!("rhyven-cc-notif-lazy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let root: std::os::fd::OwnedFd = std::fs::File::open(&dir).unwrap().into();
        let (mut host, client) = notification_panel_ipc::test_pair(&root);

        let mut feature = fixture();
        feature.resized(1920, 1080);
        feature.notification_client = Some(client);

        let entry = |id: u32, unread: bool| PanelNotification {
            id: NotificationId::new(id).unwrap(),
            app_name: "Chat".into(),
            app_icon: String::new(),
            desktop_entry: String::new(),
            summary: format!("Message {id}"),
            body: "Hello from background".into(),
            actions: Vec::new(),
            body_links: Vec::new(),
            urgency: Urgency::Normal,
            unread,
            received_unix: 1_700_000_000,
            actionable: false,
            file: None,
            image: None,
        };

        // First unread snapshot on Home repaints the sidebar badge, but defers Pango shaping.
        host.publish(&NotificationSnapshot {
            available: true,
            dnd_enabled: false,
            unread_count: 1,
            records: vec![entry(1, true)],
        });
        assert!(feature.notifications_ready(true));
        assert!(feature.notif_rasterizer.is_none());
        assert!(feature.notif_cache.ages.is_empty());

        // A second snapshot that keeps the exact same sidebar badge state avoids a redundant redraw.
        host.publish(&NotificationSnapshot {
            available: true,
            dnd_enabled: false,
            unread_count: 2,
            records: vec![entry(2, true), entry(1, true)],
        });
        assert!(!feature.notifications_ready(true));
        assert!(feature.notif_rasterizer.is_none());
        assert!(feature.notif_cache.ages.is_empty());

        // Switching to the Notifications tab builds the shaped cache lazily on demand.
        feature.switch_tab(Tab::Notifications);
        assert_eq!(feature.notif_cache.ages.len(), 2);

        drop(feature);
        drop(host);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notifications_tab_pauses_network_poll_and_keeps_uptime_age_refresh() {
        let mut feature = fixture();
        let now = Instant::now();
        feature.next_network = now + Duration::from_secs(3);
        feature.next_uptime = now + Duration::from_secs(60);

        // On Home, the 3s network poll governs the next wakeup.
        assert_eq!(feature.until_due(now), Duration::from_secs(3));

        // On Notifications, the 3s device poll is paused so only the 60s age clock wakes.
        feature.switch_tab(Tab::Notifications);
        assert_eq!(feature.until_due(now), Duration::from_secs(60));
        feature.next_network = now - Duration::from_secs(1);
        feature.pending_refresh = false;
        let _ = feature.reconcile();
        assert!(
            !feature.pending_refresh,
            "expired network deadline must not submit a device poll while on Notifications"
        );

        // Returning to Home after the network deadline elapsed requests a fresh read immediately.
        feature.switch_tab(Tab::Home);
        assert!(feature.pending_refresh);
    }

    /// The header card is not the list, and a wheel on it is not aimed at the list.
    #[test]
    fn the_wheel_on_the_header_card_moves_nothing() {
        let mut feature = fixture();
        // The same cramped panel the test above scrolls, so the only difference between them is
        // where the pointer is.
        feature.resized(1920, 240);
        let layout = feature.layout();
        let body = layout.scroll_viewport(&feature.rows);
        assert!(
            layout.panel.y < body.y,
            "the header stands above the body, or there is nothing to aim at"
        );
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (layout.panel.x + layout.panel.width * 0.5) as i32,
            y: (layout.panel.y + (body.y - layout.panel.y) * 0.5) as i32,
        });

        assert!(matches!(
            feature.handle_input(SessionInputEvent::PointerScrolled { rows: 3 }),
            OverlayEffect::None
        ));
        assert_eq!(feature.scroll, 0, "the list stayed where it was");
    }

    /// With a section open, everything above it is fixed too. Those cards are what the open list
    /// was scrolled past, not part of it.
    #[test]
    fn the_wheel_on_a_card_above_an_open_section_moves_nothing() {
        let mut feature = open_on_the_network_list();
        // Enough of them that the open list has somewhere to go. One network scrolls nowhere, and
        // a refusal proved against a list that could not move anyway proves nothing.
        feature.networks = (0..12)
            .map(|index| Network {
                enterprise: false,
                ssid: format!("Net {index}"),
                known: false,
                strength: 70,
                secured: true,
                active: false,
            })
            .collect();
        feature.rebuild();
        feature.resized(1920, 1080);
        let layout = feature.layout();
        let detail = layout.scroll_viewport(&feature.rows);
        assert!(
            detail.y > layout.panel.y,
            "the open section starts below something, or there is nothing to aim above it"
        );

        // Proved to move first, so that refusing it afterwards is a refusal rather than a list
        // with nowhere to go passing on its own emptiness.
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (detail.x + detail.width * 0.5) as i32,
            y: (detail.y + detail.height * 0.5) as i32,
        });
        feature.handle_input(SessionInputEvent::PointerScrolled { rows: 3 });
        assert!(feature.scroll > 0, "the open list scrolls");
        feature.scroll = 0;

        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (detail.x + detail.width * 0.5) as i32,
            y: (detail.y - 1.0) as i32,
        });

        assert!(matches!(
            feature.handle_input(SessionInputEvent::PointerScrolled { rows: 3 }),
            OverlayEffect::None
        ));
        assert_eq!(feature.scroll, 0, "the open list stayed where it was");
    }

    #[test]
    fn a_hundred_movements_do_not_become_a_hundred_writes() {
        let (mut feature, writes) = observed_fixture();
        let row = slider_row(&feature);

        // Every position shows at once — that is what dragging something means — but the machine
        // is told at most once per interval. Without this, each of these was a process spawned
        // and a full re-read of every audio endpoint and network property behind it.
        for percent in 1..=100_u8 {
            feature.slide_to(row, percent);
        }

        assert_eq!(drafted(&feature), Some(100));
        // And the machine really was told exactly once — the recorded write is the whole list.
        assert_eq!(
            [recv_worker_write(&mut feature, &writes)],
            ["pactl set-sink-volume @DEFAULT_SINK@ 1%"]
        );
        assert_eq!(feature.draft.and_then(|draft| draft.sent), Some(1));
        // And what the panel draws is the value under the hand, not the one that went out.
        assert!(matches!(
            feature.rows[row].kind,
            ControlKind::Slider { value: 100, .. }
        ));
    }

    /// The reading that answers a settled level is the worker's, not one taken here.
    #[test]
    fn a_rounded_read_back_is_not_a_refusal_and_a_clamped_one_is() {
        // What the machine did with what it was told, when the step it has does not land on the
        // percent it was given. Ordinary, and it used to print a line every time.
        assert!(!slider_diverged(62, 63));
        assert!(!slider_diverged(62, 61));
        assert!(!slider_diverged(62, 62));
        // Refused outright, or clamped to a limit. Both are worth saying, and both survive.
        assert!(slider_diverged(62, 60));
        assert!(slider_diverged(80, 100));
        assert!(slider_diverged(40, 0));
    }

    #[test]
    fn a_settled_level_waits_for_the_workers_reading_rather_than_taking_its_own() {
        let (mut feature, _writes) = observed_fixture();
        let row = slider_row(&feature);
        let id = feature.rows[row].id;
        let held = feature.audio;
        feature.slide_to(row, 33);
        // Let go, and then let its quarter-second pass.
        feature.draft = feature.draft.map(|draft| SliderDraft {
            settles_at: Some(Instant::now() - Duration::from_millis(1)),
            ..draft
        });

        assert!(feature.settle_draft(Instant::now()));

        assert!(feature.draft.is_none(), "the draft ended");
        assert_eq!(
            feature.settled,
            Some((id, 33)),
            "and what it asked for is remembered for the reading to answer"
        );
        assert!(feature.pending_refresh, "which the worker is asked to take");
        // And nothing was read here. A reading taken on this thread comes from a second
        // connection to the sound server whose cache the write never touched, so it answers with
        // the value from before it — which the panel would then adopt, snapping the slider back.
        assert_eq!(
            feature.audio, held,
            "the panel's own reading was not replaced by one taken on this thread"
        );
    }

    #[test]
    fn letting_go_always_sends_the_value_it_was_let_go_at() {
        let (mut feature, writes) = observed_fixture();
        let row = slider_row(&feature);
        feature.dragging = Some(row);
        feature.slide_to(row, 10);
        feature.slide_to(row, 90);
        // Throttled: 90 has not gone out.
        assert_eq!(feature.draft.and_then(|draft| draft.sent), Some(10));

        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: 0,
            y: 0,
        });

        // The last thing the user did is the one value that must not be dropped; everything
        // before it was a position on the way there.
        assert_eq!(feature.draft.and_then(|draft| draft.sent), Some(90));
        assert!(feature.draft.and_then(|draft| draft.settles_at).is_some());
        assert_eq!(
            [
                recv_worker_write(&mut feature, &writes),
                recv_worker_write(&mut feature, &writes),
            ],
            [
                "pactl set-sink-volume @DEFAULT_SINK@ 10%",
                "pactl set-sink-volume @DEFAULT_SINK@ 90%",
            ]
        );
        assert!(feature.dragging.is_none());
    }

    #[test]
    fn a_drag_along_a_quick_track_sets_the_level_it_is_drawn_at() {
        let mut feature = fixture();
        let row = slider_row(&feature);
        let layout = feature.layout();
        let track = layout.track(&feature.rows, row);
        let y = (track.y + track.height * 0.5) as i32;
        // A pointer arrives as whole pixels, so each fraction is taken at the pixel a drag could
        // really be delivered at rather than at an exact quarter of the track.
        let sample =
            |percent: u8| (track.x + track.width * f32::from(percent) / 100.0).round() as i32;

        // The press and every motion after it read the pointer in the same coordinates the track
        // is drawn in, so widening the row's inset moved the drawing and the drag together. A map
        // left behind on the old, longer track would answer every one of these too high.
        let start = sample(25);
        press_at(&mut feature, start as f32, y as f32);
        assert_eq!(feature.dragging, Some(row));
        assert_eq!(
            drafted(&feature),
            Some(layout.percent_at(&feature.rows, row, start as f32))
        );

        for percent in [50_u8, 75, 100, 0] {
            let x = sample(percent);
            feature.handle_input(SessionInputEvent::PointerMoved { x, y });
            let drawn = layout.percent_at(&feature.rows, row, x as f32);
            assert_eq!(drafted(&feature), Some(drawn));
            // And that map is the fraction of the track it was sampled at, to the nearest pixel
            // the pointer could land on.
            assert!(
                drawn.abs_diff(percent) <= 1,
                "{percent}% of the track read back as {drawn}%"
            );
        }

        // Both ends stay reachable: the wider inset shortened the track without putting either
        // end beyond where a drag can go.
        assert_eq!(layout.percent_at(&feature.rows, row, track.x), 0);
        assert_eq!(
            layout.percent_at(&feature.rows, row, track.x + track.width),
            100
        );
    }

    #[test]
    fn a_pointer_that_leaves_mid_drag_goes_back_to_what_actually_went_out() {
        let mut feature = fixture();
        let row = slider_row(&feature);
        feature.dragging = Some(row);
        feature.slide_to(row, 10);
        feature.slide_to(row, 90);

        feature.handle_input(SessionInputEvent::PointerLeft);

        // The pointer leaving is not a choice, so 90 is never sent and never shown. What the
        // panel goes back to is what the machine is actually doing.
        assert!(feature.draft.is_none());
        assert!(feature.dragging.is_none());
        assert!(!matches!(
            feature.rows[row].kind,
            ControlKind::Slider { value: 90, .. }
        ));
    }

    #[test]
    fn a_reading_from_before_the_drag_cannot_overwrite_what_is_being_held() {
        let mut feature = fixture();
        let row = slider_row(&feature);
        feature.slide_to(row, 90);
        // What the three-second poll would have found: the level from before the drag started.
        feature.next_uptime = Instant::now();

        feature.reconcile();

        assert_eq!(drafted(&feature), Some(90));
        assert!(matches!(
            feature.rows[slider_row(&feature)].kind,
            ControlKind::Slider { value: 90, .. }
        ));
    }

    #[test]
    fn a_held_slider_is_a_deadline_the_cycle_cannot_sleep_past() {
        let mut feature = fixture();
        let row = slider_row(&feature);
        feature.slide_to(row, 10);
        // Throttled and unsent, so the cycle owes it a wake-up.
        feature.slide_to(row, 90);
        assert_ne!(feature.draft.and_then(|draft| draft.sent), Some(90));

        let due = feature.until_due(Instant::now());

        assert!(due <= SLIDER_WRITE);
        // Nothing held means nothing owed, and the panel goes back to its own slow clock.
        feature.cancel_draft();
        assert!(feature.until_due(Instant::now()) > SLIDER_WRITE);
    }

    #[test]
    fn releasing_ends_a_drag() {
        let mut feature = fixture();
        feature.dragging = Some(0);

        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: 0,
            y: 0,
        });

        assert!(feature.dragging.is_none());
    }

    #[test]
    fn leaving_the_surface_ends_a_drag_too() {
        let mut feature = fixture();
        feature.dragging = Some(0);

        feature.handle_input(SessionInputEvent::PointerLeft);

        // Otherwise the pointer could return anywhere on screen and resume setting a volume.
        assert!(feature.dragging.is_none());
    }

    #[test]
    fn escape_closes_the_panel() {
        let mut feature = fixture();

        let effect = feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(KeyAction::Dismiss),
            reset_caret: false,
        });

        assert_eq!(effect, OverlayEffect::Dismiss);
    }

    #[test]
    fn the_panel_the_session_clips_to_is_the_one_hit_testing_uses() {
        let feature = fixture();

        assert_eq!(feature.panel_bounds(1920, 1080), feature.layout().panel);
    }

    #[test]
    fn a_wireless_passphrase_is_masked_by_the_question_being_open() {
        // Three paths open a question and only one of them used to set the mask. Deriving it
        // from the open question is what stops the next one forgetting.
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.typed = field("hunter2");

        feature.rebuild();

        assert!(!shown(&feature.typed).contains("hunter2"));
    }

    #[test]
    fn a_secret_is_never_drawn_as_itself() {
        // A pairing code exists to be read off the screen and compared. A password does not, and
        // the panel is open in whatever room the user is in.
        let mut secret = field("hunter2");
        secret.set_password(true);

        let drawn = shown(&secret);

        assert!(!drawn.contains("hunter2"));
        assert!(!drawn.contains('h'));
        // One mark per character, so the user can still see their own typing land.
        assert_eq!(drawn.chars().count(), "hunter2".chars().count());
    }

    #[test]
    fn one_mark_per_character_however_wide_the_character_is() {
        // Counted in characters rather than bytes: a passphrase with an accent would otherwise
        // grow the field by more marks than the user typed.
        let mut secret = field("contraseña");
        secret.set_password(true);

        assert_eq!(shown(&secret).chars().count(), 10);
    }

    #[test]
    fn a_pasted_password_lands_in_the_field() {
        // A generated passphrase is forty characters out of a manager, and typing it by hand
        // because the prompt cannot paste is why people write them down instead.
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.typing_password = true;

        feature.clipboard_completed(OverlayClipboardCompletion::Read(Some(
            "correct horse battery staple".into(),
        )));

        assert_eq!(feature.typed.text(), "correct horse battery staple");
    }

    #[test]
    fn only_the_first_line_of_a_clipboard_is_taken() {
        // A clipboard can hold a whole file, and the newline after a password copied out of a
        // document is not part of the password.
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.typing_password = true;

        feature.clipboard_completed(OverlayClipboardCompletion::Read(Some(
            "secret\nand more\n".into(),
        )));

        assert_eq!(feature.typed.text(), "secret");
    }

    #[test]
    fn an_empty_clipboard_changes_nothing() {
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.typing_password = true;

        let effect =
            feature.clipboard_completed(OverlayClipboardCompletion::Read(Some("\n".into())));

        assert!(matches!(effect, OverlayEffect::None));
        assert!(feature.typed.text().is_empty());
    }

    #[test]
    fn pressing_paste_asks_the_session_for_the_clipboard() {
        // The read is the session's to do; this only requests it.
        let mut feature = fixture();
        feature.joining = Some("Campus".into());

        feature.type_into_enterprise(&KeyInput::Action(KeyAction::Paste));

        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Read)
        ));
    }

    #[test]
    fn nothing_here_ever_writes_to_the_clipboard() {
        // Copying a passphrase out of the prompt asking for it would put a secret where every
        // other application in the session can read it.
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.typed = field("hunter2");

        for action in [KeyAction::Copy, KeyAction::Cut] {
            feature.type_into_enterprise(&KeyInput::Action(action));
        }

        assert!(feature.take_clipboard_intent().is_none());
        assert_eq!(feature.typed.text(), "hunter2");
    }

    #[test]
    fn an_empty_password_is_not_sent() {
        // NetworkManager would take it, fail to associate, and ask again — which reads as the
        // shell losing the keystrokes rather than as the network refusing an empty key. The
        // question stays open so the user can finish it.
        let mut feature = fixture();
        feature.joining = Some("Campus".to_owned());
        feature.identity = field("someone");
        feature.typed.clear();

        assert!(matches!(
            feature.answer_enterprise(true),
            OverlayEffect::None
        ));
        assert_eq!(feature.joining.as_deref(), Some("Campus"));
    }

    #[test]
    fn a_password_leaves_the_process_the_moment_the_question_closes() {
        // Nothing here should be holding one until the panel happens to be closed.
        let mut feature = fixture();
        feature.joining = Some("Campus".to_owned());
        feature.identity = field("someone");
        feature.typed = field("hunter2");

        feature.answer_enterprise(false);

        assert!(feature.typed.text().is_empty());
        assert!(feature.identity.text().is_empty());
    }

    /// A panel with a network in range, which is what gives the wireless row a list to hide.
    fn with_a_network() -> ControlCenterFeature {
        let mut feature = fixture();
        feature.networks = vec![Network {
            enterprise: false,
            ssid: "Home".into(),
            known: false,
            strength: 70,
            secured: true,
            active: false,
        }];
        feature.rebuild();
        feature
    }

    /// Where the control that opens whichever row heads `section` sits.
    ///
    /// A card opens from its body; every other heading has an arrow. Whichever this row is, this
    /// is the thing a person would aim at.
    fn section_opener(feature: &ControlCenterFeature, section: Section) -> Rect {
        let index = feature
            .rows
            .iter()
            .position(|row| row.section == Some(section))
            .expect("the row heading this section is showing");
        feature
            .layout()
            .chevron(&feature.rows, index)
            .unwrap_or_else(|| feature.layout().card_body(&feature.rows, index))
    }

    /// Presses the control that opens whichever row heads `section`.
    fn press_section(feature: &mut ControlCenterFeature, section: Section) {
        let opener = section_opener(feature, section);
        feature.press(
            opener.x + opener.width * 0.5,
            opener.y + opener.height * 0.5,
        );
    }

    #[test]
    fn pressing_a_card_reconciles_hover_under_the_stationary_pointer() {
        let mut feature = with_a_network();
        let opener = section_opener(&feature, Section::Wifi);
        let x = (opener.x + opener.width * 0.5) as i32;
        let y = (opener.y + opener.height * 0.5) as i32;

        feature.handle_input(SessionInputEvent::PointerMoved { x, y });
        assert!(feature.pointer_hover.is_some());

        // Clicking a Home overview card switches into its tab and re-resolves pointer hover.
        feature.press(x as f32, y as f32);
        assert_eq!(feature.tab, Tab::Wifi);
        assert_eq!(
            feature.pointer_hover,
            feature.resolve_pointer_hover(x as f32, y as f32)
        );

        // Clicking the Home sidebar icon returns to Home.
        let home = feature.layout().sidebar_button(Tab::Home);
        let hx = (home.x + home.width * 0.5) as i32;
        let hy = (home.y + home.height * 0.5) as i32;
        feature.handle_input(SessionInputEvent::PointerMoved { x: hx, y: hy });
        feature.press(hx as f32, hy as f32);
        assert_eq!(feature.tab, Tab::Home);
        assert_eq!(
            feature.pointer_hover,
            Some(ControlTarget::Sidebar(Tab::Home))
        );
    }

    #[test]
    fn a_rebuild_that_moves_the_rows_forgets_a_pointer_that_has_gone() {
        let mut feature = with_a_network();
        let closed = feature.rows.len();
        let opener = section_opener(&feature, Section::Wifi);
        let x = (opener.x + opener.width * 0.5) as i32;
        let y = (opener.y + opener.height * 0.5) as i32;

        feature.handle_input(SessionInputEvent::PointerMoved { x, y });
        assert!(feature.pointer_hover.is_some());
        feature.handle_input(SessionInputEvent::PointerLeft);
        assert!(feature.pointer.is_none());

        feature.tab = Tab::Wifi;
        feature.rebuild();

        // The rows really did change; there is simply no pointer left to resolve against.
        assert_ne!(feature.rows.len(), closed);
        assert!(feature.pointer_hover.is_none());
    }

    #[test]
    fn opening_a_section_shows_its_list_and_returning_home_hides_it_again() {
        let mut feature = with_a_network();
        let closed = feature.rows.len();
        assert!(
            !feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::WifiNetworks)
        );

        press_section(&mut feature, Section::Wifi);

        assert_eq!(feature.tab, Tab::Wifi);
        assert!(
            feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::WifiNetworks)
        );

        feature.switch_tab(Tab::Home);

        assert_eq!(feature.tab, Tab::Home);
        assert_eq!(feature.rows.len(), closed);
    }

    /// A device being paired or connected says so, exactly as a network being joined does.
    ///
    /// Pairing waits on a person reading a code off one screen and comparing it against another.
    /// Nothing said that was happening: the press left no mark, the row kept offering to pair,
    /// and the panel only changed a poll later when the adapter happened to agree. Reported as
    /// "I press pair and the interface does not change, as if I never clicked".
    #[test]
    fn a_device_being_used_says_so_until_the_adapter_agrees() {
        let path = "/org/bluez/hci0/dev_11_22_33_44_55_66";
        let mut feature = with_a_network();
        feature.bluetooth_devices = vec![BluetoothDevice {
            path: path.into(),
            name: "Headphones".into(),
            paired: false,
            trusted: false,
            connected: false,
            icon: None,
            battery: None,
        }];
        feature.tab = Tab::Bluetooth;
        feature.rebuild();

        let action = |feature: &ControlCenterFeature| {
            feature
                .rows
                .iter()
                .find(|row| row.id == ControlId::BluetoothDevices)
                .and_then(|row| match &row.kind {
                    ControlKind::Devices { options } => options
                        .iter()
                        .find(|option| option.description == "Headphones"),
                    _ => None,
                })
                .map(|option| option.action)
        };
        assert_eq!(action(&feature), Some(RowAction::Link { pair: true }));

        feature.perform(ControlIntent::UseBluetoothDevice { path: path.into() });
        assert_eq!(
            action(&feature),
            Some(RowAction::Busy),
            "the press left no mark on the row it was aimed at"
        );

        // It settles when the adapter reports what was asked for, not on a timer — and a pairing
        // that landed goes on to the link, so the row keeps saying so through both halves.
        feature.bluetooth_devices[0].paired = true;
        assert!(feature.settle_bluetooth_attempt(Instant::now()));
        feature.rebuild();
        assert_eq!(action(&feature), Some(RowAction::Busy), "still connecting");

        feature.bluetooth_devices[0].connected = true;
        assert!(feature.settle_bluetooth_attempt(Instant::now()));
        feature.rebuild();
        assert_ne!(action(&feature), Some(RowAction::Busy));
    }

    /// The panel looks more often while it is waiting on something it asked for.
    ///
    /// A pairing lands, and nothing happens until the next read — so the connect that finishes
    /// the act was starting up to a full turn late, with "please wait" on screen for a device
    /// that had already been bonded for three seconds.
    #[test]
    fn the_panel_reads_the_machine_sooner_while_a_press_is_still_out() {
        let path = "/org/bluez/hci0/dev_11_22_33_44_55_66";
        let mut feature = with_a_network();
        assert_eq!(feature.network_poll(), NETWORK_POLL);

        feature.pending_bluetooth_attempt = Some((
            path.into(),
            DeviceAim::Pair,
            Instant::now() + PAIRING_DEADLINE,
        ));
        assert_eq!(feature.network_poll(), ATTEMPT_SETTLE);
        assert!(ATTEMPT_SETTLE < NETWORK_POLL);

        // And it goes back to its own pace the moment nothing is owed, rather than reading the
        // machine twice a second for the rest of the session.
        feature.pending_bluetooth_attempt = None;
        assert_eq!(feature.network_poll(), NETWORK_POLL);
    }

    /// Pressing pair pairs *and* connects, because that is what pressing pair means.
    ///
    /// BlueZ's `Pair` bonds and stops. It raises a link to do the bonding, so the device reads as
    /// connected for a second or two and then drops — which is the "it looks connected and then
    /// it is not" that was reported. Pairing then left a device sitting in the known list waiting
    /// for a second press nobody asked for.
    #[test]
    fn pairing_a_device_goes_on_to_connect_it() {
        let path = "/org/bluez/hci0/dev_11_22_33_44_55_66";
        let mut feature = with_a_network();
        feature.bluetooth_devices = vec![BluetoothDevice {
            path: path.into(),
            name: "Headphones".into(),
            paired: false,
            trusted: false,
            connected: false,
            icon: None,
            battery: None,
        }];
        feature.tab = Tab::Bluetooth;
        feature.rebuild();
        feature.perform(ControlIntent::UseBluetoothDevice { path: path.into() });
        feature.pending_actions.clear();

        // BlueZ finishes bonding. It is paired, and it is not connected.
        feature.bluetooth_devices[0].paired = true;
        assert!(feature.settle_bluetooth_attempt(Instant::now()));

        // So the panel goes on with the other half of the act, without being asked twice.
        assert!(
            feature.pending_actions.iter().any(|action| matches!(
                action,
                WorkerAction::Intent(ControlIntent::ConnectBluetoothDevice { path: asked })
                    if asked == path
            )),
            "pairing stopped halfway and waited for a second press"
        );
        // And it keeps saying so, rather than going quiet between the two halves.
        assert_eq!(
            feature
                .pending_bluetooth_attempt
                .as_ref()
                .map(|(_, aim, _)| *aim),
            Some(DeviceAim::Connect)
        );

        // Once it is connected there is nothing left to chase.
        feature.bluetooth_devices[0].connected = true;
        feature.pending_actions.clear();
        assert!(feature.settle_bluetooth_attempt(Instant::now()));
        assert!(feature.pending_bluetooth_attempt.is_none());
        assert!(
            feature.pending_actions.is_empty(),
            "a connected device was chased anyway"
        );
    }

    /// The link BlueZ raises to do the bonding must not be mistaken for the link being up.
    ///
    /// Measured on the machine: `Pair` takes about a second, and `Connected` reads true for that
    /// second and false again the moment bonding ends. A panel reading the adapter twice a second
    /// lands inside that window regularly — and both halves of this act used to be skipped by it.
    /// The chain read "already connected, nothing to do" and stopped; the worker, asked to choose
    /// again from the same reading, would have chosen to disconnect. Either way the device ends
    /// bonded and idle, which is the two-press pairing that would not go away.
    #[test]
    fn a_link_raised_to_do_the_bonding_does_not_end_the_act() {
        let path = "/org/bluez/hci0/dev_04_CD_E0_0C_10_34";
        let mut feature = with_a_network();
        feature.bluetooth_devices = vec![BluetoothDevice {
            path: path.into(),
            name: "LD-S001".into(),
            paired: false,
            trusted: false,
            connected: false,
            icon: None,
            battery: None,
        }];
        feature.tab = Tab::Bluetooth;
        feature.rebuild();
        feature.perform(ControlIntent::UseBluetoothDevice { path: path.into() });
        feature.pending_actions.clear();

        // The reading lands inside the bonding: paired already, and the adapter's own link up.
        feature.bluetooth_devices[0].paired = true;
        feature.bluetooth_devices[0].connected = true;
        assert!(feature.settle_bluetooth_attempt(Instant::now()));

        // The act goes on regardless, and it says exactly what it wants rather than asking for
        // the state to be read a second time — a second reading inside that window chooses to
        // disconnect the device the user just asked to use.
        assert!(
            feature.pending_actions.iter().any(|action| matches!(
                action,
                WorkerAction::Intent(ControlIntent::ConnectBluetoothDevice { path: asked })
                    if asked == path
            )),
            "the bonding's own link was taken for the act being finished"
        );
    }

    /// Every state a device can be in, and what its row offers in each.
    ///
    /// Written down because the flow was asked about and the answer was not obvious from any one
    /// place: the group comes from `paired`, the word comes from `connected`, and whether it can
    /// be forgotten comes from `paired` again — three decisions in three files.
    ///
    /// A device nobody has paired offers one control and that is correct: there is no pairing to
    /// remove, and a control offering to remove nothing is a control that lies. Everything the
    /// adapter remembers offers two.
    #[test]
    fn what_a_device_offers_in_each_state_it_can_be_in() {
        let path = "/org/bluez/hci0/dev_11_22_33_44_55_66";
        let listed = |paired, connected| {
            let mut feature = with_a_network();
            feature.bluetooth_devices = vec![BluetoothDevice {
                path: path.into(),
                name: "Headphones".into(),
                paired,
                trusted: paired,
                connected,
                icon: None,
                battery: None,
            }];
            feature.tab = Tab::Bluetooth;
            feature.rebuild();
            let row = feature
                .rows
                .iter()
                .find(|row| row.id == ControlId::BluetoothDevices)
                .expect("a device list");
            let ControlKind::Devices { options } = &row.kind else {
                panic!("not a device list");
            };
            let option = options.first().expect("the device");
            (
                row.label.clone(),
                scene::action_word(option),
                option.removable,
            )
        };

        // In range and unknown: one control, and pairing is what it offers.
        assert_eq!(
            listed(false, false),
            ("Available devices".to_owned(), "Pair", false)
        );
        // Remembered and idle: the group changes, and now there are two — connect it, or forget
        // it. This is the state a device lands in the moment BlueZ finishes bonding.
        assert_eq!(
            listed(true, false),
            ("Known devices".to_owned(), "Connect", true)
        );
        // Remembered and in use: still two, and the first one now takes the link down.
        assert_eq!(
            listed(true, true),
            ("Known devices".to_owned(), "Disconnect", true)
        );
    }

    /// Pairing is done when the device is paired. Connecting is a second press.
    ///
    /// The mark waited on the device reporting itself connected whatever had been asked of it,
    /// and `Pair` does not connect — BlueZ bonds and stops. So a device that paired perfectly
    /// well moved into the known list still saying "please wait", with its own action inert and
    /// only the control that forgets it left to press. One button where there are two.
    #[test]
    fn a_pairing_settles_on_being_paired_and_not_on_being_connected() {
        let path = "/org/bluez/hci0/dev_11_22_33_44_55_66";
        let mut feature = with_a_network();
        feature.bluetooth_devices = vec![BluetoothDevice {
            path: path.into(),
            name: "Headphones".into(),
            paired: false,
            trusted: false,
            connected: false,
            icon: None,
            battery: None,
        }];
        feature.tab = Tab::Bluetooth;
        feature.rebuild();
        feature.perform(ControlIntent::UseBluetoothDevice { path: path.into() });

        // BlueZ bonded it. It is not connected, and nothing said it would be.
        feature.bluetooth_devices[0].paired = true;
        assert!(
            feature.settle_bluetooth_attempt(Instant::now()),
            "a paired device is what pairing was waiting for"
        );

        // The wait that ends here is the pairing's. What follows is the connect it goes on to
        // make, and when that lands the row offers both of a known device's controls: what to do
        // with it, and forgetting it. Neither is the waiting word.
        feature.bluetooth_devices[0].connected = true;
        assert!(feature.settle_bluetooth_attempt(Instant::now()));
        assert!(feature.pending_bluetooth_attempt.is_none());
        feature.rebuild();
        let option = feature
            .rows
            .iter()
            .find(|row| row.id == ControlId::BluetoothDevices)
            .and_then(|row| match &row.kind {
                ControlKind::Devices { options } => options.first(),
                _ => None,
            })
            .expect("the device is listed");
        assert_eq!(option.action, RowAction::Link { pair: false });
        assert!(option.removable, "a known device offers to be forgotten");
    }

    /// An attempt nobody answers has to end, or the row waits for the rest of the session.
    #[test]
    fn an_unanswered_pairing_stops_waiting_on_its_own() {
        let path = "/org/bluez/hci0/dev_11_22_33_44_55_66";
        let mut feature = with_a_network();
        feature.pending_bluetooth_attempt = Some((
            path.into(),
            DeviceAim::Pair,
            Instant::now() - Duration::from_secs(1),
        ));

        assert!(feature.settle_bluetooth_attempt(Instant::now()));
        assert!(feature.pending_bluetooth_attempt.is_none());
    }

    #[test]
    fn opening_a_section_closes_whichever_was_open() {
        // Two long lists at once is the panel this exists to prevent.
        let mut feature = with_a_network();
        feature.bluetooth_devices = vec![BluetoothDevice {
            path: "/org/bluez/hci0/dev_11_22_33_44_55_66".into(),
            name: "Headphones".into(),
            paired: true,
            trusted: true,
            connected: false,
            icon: None,
            battery: None,
        }];
        feature.rebuild();

        press_section(&mut feature, Section::Wifi);
        feature.switch_tab(Tab::Bluetooth);

        assert_eq!(feature.open_section(), Some(Section::Bluetooth));
        assert!(
            !feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::WifiNetworks)
        );
        assert!(
            feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::BluetoothDevices)
        );
    }

    #[test]
    fn an_account_with_a_field_missing_is_never_sent() {
        // NetworkManager would take it, fail, and leave the user with a profile that does not
        // work and nothing on screen to say why.
        for (identity, password) in [("", "secret"), ("student", ""), ("", "")] {
            let mut feature = fixture();
            feature.joining = Some("Campus".into());
            feature.identity = field(identity);
            feature.typed = field(password);

            assert!(matches!(
                feature.answer_enterprise(true),
                OverlayEffect::None
            ));
            assert_eq!(feature.joining.as_deref(), Some("Campus"));
        }
    }

    #[test]
    fn declining_an_account_clears_both_fields() {
        // Neither should sit in this process waiting for the panel to be closed.
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.identity = field("student");
        feature.typed = field("hunter2");

        feature.answer_enterprise(false);

        assert!(feature.joining.is_none());
        assert!(feature.identity.text().is_empty());
        assert!(feature.typed.text().is_empty());
    }

    #[test]
    fn tab_moves_between_the_two_fields_and_typing_follows_it() {
        let mut feature = fixture();
        feature.joining = Some("Campus".into());

        feature.type_into_enterprise(&KeyInput::Text("a".into()));
        assert_eq!(feature.identity.text(), "a");
        assert!(feature.typed.text().is_empty());

        feature.type_into_enterprise(&KeyInput::Action(KeyAction::Tab));
        feature.type_into_enterprise(&KeyInput::Text("b".into()));

        assert_eq!(feature.identity.text(), "a");
        assert_eq!(feature.typed.text(), "b");
    }

    #[test]
    fn backspace_only_shortens_the_field_in_front() {
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.identity = field("student");
        feature.typed = field("hunter2");

        feature.type_into_enterprise(&KeyInput::Action(KeyAction::Backspace { by_word: false }));

        assert_eq!(feature.identity.text(), "studen");
        assert_eq!(feature.typed.text(), "hunter2");
    }

    #[test]
    fn escape_abandons_the_account_rather_than_the_panel() {
        let mut feature = fixture();
        feature.joining = Some("Campus".into());

        let effect = feature.handle_input(SessionInputEvent::Key {
            input: KeyInput::Action(KeyAction::Dismiss),
            serial: 0,
            reset_caret: false,
        });

        assert!(!matches!(effect, OverlayEffect::Dismiss));
        assert!(feature.joining.is_none());
    }

    #[test]
    fn a_reading_that_fell_due_redraws_only_when_the_panel_actually_moved() {
        let mut feature = fixture();
        // Due now. The fixture parks its deadlines an hour out so nothing polls behind a test's
        // back; this is the one that asks to be polled.
        feature.next_uptime = Instant::now();
        let before = feature.rows.clone();

        // Nothing under this fixture can have changed — there is no bus, and its uptime reads as
        // nothing both times — so the tick costs no repaint at all. A panel that redrew on every
        // tick would fight the hover under the pointer and repaint a still picture every three
        // seconds for as long as it stayed open.
        assert!(matches!(feature.reconcile(), OverlayEffect::None));
        assert_eq!(feature.rows, before);
        // And the deadline moved, so the next cycle does not poll again immediately.
        assert!(feature.next_uptime > Instant::now());

        // When a reading does move a row, the same path draws it.
        feature.next_uptime = Instant::now();
        feature.services.wireless_enabled = Some(false);

        assert!(matches!(feature.reconcile(), OverlayEffect::Redraw));
        assert_ne!(feature.rows, before);
    }

    #[test]
    fn only_revealing_the_network_list_asks_the_adapter_to_look_again() {
        // Opening it is the one moment somebody is definitely looking at the list.
        assert!(reveals_networks(None, Some(Section::Wifi)));
        assert!(reveals_networks(
            Some(Section::Bluetooth),
            Some(Section::Wifi)
        ));
        // Closing it is not, and neither is opening anything else: a scan keeps the radio busy,
        // and running one to refresh a list nobody can see is battery spent on nothing.
        assert!(!reveals_networks(Some(Section::Wifi), None));
        assert!(!reveals_networks(
            Some(Section::Wifi),
            Some(Section::Bluetooth)
        ));
        assert!(!reveals_networks(None, Some(Section::Bluetooth)));
        // And a section that was already open is not revealed by staying open, so a redraw that
        // happens to run this check does not scan on every cycle.
        assert!(!reveals_networks(Some(Section::Wifi), Some(Section::Wifi)));

        // The panel routes its own presses through it.
        let mut feature = fixture();
        press_section(&mut feature, Section::Wifi);
        assert_eq!(feature.open_section(), Some(Section::Wifi));
        feature.switch_tab(Tab::Home);
        assert_eq!(feature.open_section(), None);
    }

    #[test]
    fn a_cycle_woken_by_something_else_does_not_move_the_deadlines() {
        // Deadlines rather than counters. A panel somebody is typing into wakes many times a
        // second, and advancing on every wake would make it poll far more often than one nobody
        // is touching — the exact opposite of what a deadline is for.
        let mut feature = fixture();
        let (network, uptime) = (feature.next_network, feature.next_uptime);

        for _ in 0..8 {
            assert!(matches!(feature.sources_ready(&[]), OverlayEffect::None));
        }

        assert_eq!(feature.next_network, network);
        assert_eq!(feature.next_uptime, uptime);
    }

    #[test]
    fn what_the_bus_is_handed_is_only_ever_its_own() {
        // GLib refuses a result count that is not exactly the one it asked for, and the audio
        // descriptor is appended after the bus's. Handing it the whole slice would fail the
        // completion every cycle on any machine that has both.
        let mut feature = fixture();
        feature.bus_sources = 0;

        // More results than the bus asked for, which is what an appended source produces.
        assert!(matches!(
            feature.dispatch_bus(&[crate::platform::timer::POLLIN]),
            OverlayEffect::None
        ));
    }

    #[test]
    fn wifi_scanning_uses_the_animation_clock() {
        let mut feature = fixture();
        feature.scan.start(Instant::now());
        feature.bluetooth_adapter = Some(AdapterInfo {
            name: "bluez".into(),
            powered: true,
            discoverable: false,
            discovering: false,
        });

        assert!(feature.scanning());
        assert!(
            feature
                .prepare_sources()
                .timeout
                .is_some_and(|timeout| timeout <= motion::SPIN_STEP)
        );
    }

    #[test]
    fn the_open_wifi_section_heads_two_groups_of_networks() {
        let mut feature = fixture();
        feature.adapters = vec![NetworkDevice {
            interface: "wlo1".into(),
            adapter: Adapter::Wireless,
            state: network_devices::LinkState::Connected,
            address: None,
            carrier: true,
        }];
        feature.networks = vec![
            Network {
                enterprise: false,
                ssid: "Home".into(),
                known: true,
                strength: 70,
                secured: true,
                active: true,
            },
            Network {
                enterprise: false,
                ssid: "Depot".into(),
                known: true,
                strength: 30,
                secured: true,
                active: false,
            },
            Network {
                enterprise: false,
                ssid: "Cafe".into(),
                known: false,
                strength: 40,
                secured: false,
                active: false,
            },
        ];
        // Folded, the whole stretch is absent and there is no order to check.
        feature.tab = Tab::Wifi;
        feature.rebuild();

        // The Wi-Fi tab puts adapter/IP status in its pinned header and lists only the two
        // network groups in the body, with no repeated Wi-Fi card or Wi-Fi info block.
        let stretch: Vec<_> = feature.rows.iter().map(|row| row.id).collect();
        assert_eq!(
            stretch,
            vec![
                ControlId::Heading("Known networks"),
                ControlId::WifiNetworks,
                ControlId::WifiScan,
                ControlId::WifiNetworks,
            ]
        );
        assert_eq!(
            feature
                .tab_header
                .as_ref()
                .and_then(|header| header.subtitle.as_deref()),
            Some("wlo1 · Not connected")
        );
        // What each list is headed by, in order: the scan row is the in-range group's heading, as
        // it is the control that fills it.
        let headings: Vec<_> = feature
            .rows
            .iter()
            .filter(|row| {
                matches!(row.id, ControlId::WifiScan)
                    || matches!(row.id, ControlId::Heading(label) if label != "Wi-Fi info")
            })
            .map(|row| row.label.as_str())
            .collect();
        assert_eq!(headings, vec!["Known networks", "Available networks"]);

        // Joined and merely saved are one group, joined first, and it still offers to leave.
        let known = feature
            .rows
            .iter()
            .position(|row| row.id == ControlId::Heading("Known networks"))
            .expect("the known group's heading");
        let ControlKind::Devices { options } = &feature.rows[known + 1].kind else {
            unreachable!()
        };
        let names: Vec<_> = options
            .iter()
            .map(|option| option.description.as_str())
            .collect();
        assert_eq!(names, vec!["Home", "Depot"]);
        assert_eq!(
            feature.rows[known + 1].press_intent(Some(0)),
            Some(ControlIntent::DisconnectNetwork {
                ssid: "Home".to_owned()
            })
        );
    }

    #[test]
    fn unknown_secured_wifi_opens_password_before_launch() {
        let mut feature = with_a_network();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });

        assert_eq!(feature.pending_wifi_password.as_deref(), Some("Home"));
        assert_eq!(
            feature.prompt.as_ref().map(|asked| asked.id),
            Some(ControlId::Secret)
        );
        assert!(crate::platform::machine_writes::taken().is_empty());
        feature.typed = field("secret");
        feature.rebuild();
        assert!(!shown(&feature.typed).contains("secret"));
    }

    #[test]
    fn wifi_password_submission_starts_one_busy_attempt_and_holds_the_question_open() {
        // The question used to close on the press, which made a refused passphrase look exactly
        // like a joined network. It stays up now, holding what was typed, until something reports.
        let (mut feature, writes) = observed_fixture();
        feature.networks = with_a_network().networks;
        feature.rebuild();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        feature.typed = field("hunter2");
        feature.tab = Tab::Wifi;

        feature.perform(ControlIntent::AnswerSecret { accept: true });

        // Over the bus, not through a process: a join carrying a passphrase never reaches a
        // command line, so what the machine is asked is an activation rather than an `nmcli`.
        assert_eq!(
            [recv_worker_write(&mut feature, &writes)],
            ["NetworkManager activate Home"]
        );
        assert_eq!(feature.typed.text(), "hunter2");
        assert_eq!(feature.pending_wifi_password.as_deref(), Some("Home"));
        assert!(feature.prompt_attempt.is_some());
        assert_eq!(
            feature.pending_wifi_attempt.map(|(_, desired, _)| desired),
            Some(true)
        );
        let row = feature
            .rows
            .iter()
            .find(|row| row.id == ControlId::WifiNetworks)
            .expect("wifi row");
        let options = match &row.kind {
            ControlKind::Devices { options } => options,
            _ => panic!("wifi row is not a device list"),
        };
        assert_eq!(
            options
                .iter()
                .find(|option| option.name == "Home")
                .map(|option| option.action),
            Some(RowAction::Busy)
        );
    }

    /// A network in range, an adapter to have found it, and the Wi-Fi section open — the panel a
    /// user is looking at when they press a secured network they have never joined.
    fn open_on_the_network_list() -> ControlCenterFeature {
        let mut feature = with_a_network();
        feature.adapters = vec![NetworkDevice {
            interface: "wlo1".into(),
            adapter: Adapter::Wireless,
            state: network_devices::LinkState::Connected,
            address: None,
            carrier: true,
        }];
        feature.tab = Tab::Wifi;
        feature.rebuild();
        feature
    }

    fn type_text(feature: &mut ControlCenterFeature, text: &str) -> OverlayEffect {
        feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Text(text.to_owned()),
            reset_caret: false,
        })
    }

    fn asked(feature: &ControlCenterFeature) -> &Control {
        feature.prompt.as_ref().expect("a question is open")
    }

    /// The modal the open question is drawn in, at the size the fixture's surface is.
    fn modal(feature: &ControlCenterFeature) -> PromptLayout {
        feature.prompt_layout().expect("a question is open")
    }

    fn press_at(feature: &mut ControlCenterFeature, x: f32, y: f32) -> OverlayEffect {
        feature.handle_input(SessionInputEvent::PointerPressed {
            serial: 1,
            time_millis: 0,
            x: x as i32,
            y: y as i32,
            button: PointerButton::Left,
        })
    }

    #[test]
    fn a_wpa_password_prompt_takes_the_keys_the_user_types() {
        // Driven through the session's own key events, which is the one thing the two tests
        // above never did: both assign `typed` and answer directly, so `handle_input` — where
        // this question had no arm of its own and every keystroke fell to the catch-all — was
        // never on the path they covered.
        let mut feature = open_on_the_network_list();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });

        type_text(&mut feature, "hun");
        type_text(&mut feature, "ter2");

        assert_eq!(feature.typed.text(), "hunter2");
        assert_eq!(feature.pending_wifi_password.as_deref(), Some("Home"));
    }

    #[test]
    fn a_question_takes_the_keyboard_the_moment_it_opens() {
        // A prompt whose entire purpose is typing that made the user find it first is a prompt
        // that loses the first word. Nothing is taken from anything else: this panel has one
        // field, and the highlight dropped here was on a row.
        let mut feature = open_on_the_network_list();
        feature.keyboard_focus = Some(ControlTarget::Glyph(0));

        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });

        assert!(feature.keyboard_focus.is_none());
        assert_eq!(feature.editing_field(true).map(|field| field.band), Some(0));
    }

    #[test]
    fn escape_cancels_the_question_and_leaves_the_panel_open() {
        // It used to reach the panel's own dismiss arm and close the whole control center, which
        // answers a question nobody asked by throwing away the one they did.
        let mut feature = open_on_the_network_list();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "hunter2");

        let effect = press_key(&mut feature, KeyAction::Dismiss);

        assert!(matches!(effect, OverlayEffect::Redraw));
        assert!(feature.pending_wifi_password.is_none());
        assert!(feature.typed.text().is_empty());
        assert!(
            feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::WifiNetworks)
        );
    }

    #[test]
    fn enter_submits_the_question_rather_than_the_row_behind_it() {
        // It used to reach `activate_highlight` and act on whatever row the walk had last
        // touched — a network, a switch, anything but the question in front of it.
        let (mut feature, writes) = observed_fixture();
        feature.networks = with_a_network().networks;
        feature.rebuild();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "hunter2");

        press_key(&mut feature, KeyAction::Activate);

        // Over the bus, not through a process: a join carrying a passphrase never reaches a
        // command line, so what the machine is asked is an activation rather than an `nmcli`.
        assert_eq!(
            [recv_worker_write(&mut feature, &writes)],
            ["NetworkManager activate Home"]
        );
        // And the question it submitted is still the one on screen, waiting to be told.
        assert!(feature.prompt_attempt.is_some());
    }

    #[test]
    fn enter_sends_only_a_question_that_has_something_to_send() {
        // The same refusal the recessed Connect draws. An empty key would be taken by
        // NetworkManager, fail to associate and be asked for again, which reads as the shell
        // having lost the keystrokes rather than as the network refusing an empty one.
        let mut feature = open_on_the_network_list();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });

        assert!(matches!(
            press_key(&mut feature, KeyAction::Activate),
            OverlayEffect::None
        ));
        assert_eq!(feature.pending_wifi_password.as_deref(), Some("Home"));
        assert!(crate::platform::machine_writes::taken().is_empty());

        type_text(&mut feature, "h");
        press_key(&mut feature, KeyAction::Activate);

        assert!(feature.prompt_attempt.is_some());
    }

    #[test]
    fn the_reveal_control_lifts_the_mask_and_puts_it_back() {
        // A passphrase typed blind and refused is one the user cannot tell from a network that
        // said no. The mask is theirs to lift for as long as this question is open.
        let mut feature = open_on_the_network_list();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "hunter2");
        assert!(!shown(&feature.typed).contains("hunter2"));

        feature.perform(ControlIntent::RevealSecret);

        assert!(shown(&feature.typed).contains("hunter2"));

        feature.perform(ControlIntent::RevealSecret);

        assert!(!shown(&feature.typed).contains("hunter2"));
    }

    #[test]
    fn the_next_question_never_opens_showing_what_the_last_one_hid() {
        let mut feature = open_on_the_network_list();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        feature.perform(ControlIntent::RevealSecret);

        feature.perform(ControlIntent::AnswerSecret { accept: false });
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "hunter2");

        assert!(!feature.revealed);
        assert!(!shown(&feature.typed).contains("hunter2"));
    }

    #[test]
    fn a_reason_the_join_path_reports_reaches_the_question_that_asked() {
        // The line itself: absent rather than empty when there is nothing to report, so the
        // answers move up instead of leaving a hole, and gone with the question that carried it.
        let mut feature = open_on_the_network_list();
        feature.resized(1920, 1080);
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        let quiet = modal(&feature);

        feature.prompt_error = Some("Wrong password".into());
        let reporting = modal(&feature);
        let sheet = reporting.modal.dialog;
        let scene = feature.scene(1920, 1080, true);

        assert_eq!(quiet.error_line(), None);
        assert!(reporting.error_line().is_some());
        assert!(sheet.height > quiet.modal.dialog.height);
        assert!(
            scene
                .scissored_text
                .iter()
                .any(|(clip, item)| item.content == "Wrong password" && *clip == sheet)
        );

        feature.perform(ControlIntent::AnswerSecret { accept: false });
        assert!(feature.prompt_error.is_none());
    }

    /// The password question with an attempt already out: what the panel is between the press on
    /// Connect and being told anything at all.
    fn waiting_on_a_join() -> ControlCenterFeature {
        let mut feature = open_on_the_network_list();
        feature.resized(1920, 1080);
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "hunter2");
        feature.perform(ControlIntent::AnswerSecret { accept: true });
        assert!(feature.prompt_attempt.is_some());
        feature
    }

    /// One join reported back the way `reconcile` lands one: applied, then the panel rebuilt from
    /// what it said.
    fn reported(feature: &mut ControlCenterFeature, ssid: &str, outcome: JoinOutcome) -> bool {
        let landed = feature.apply_join_report(&JoinReport {
            ssid: ssid.to_owned(),
            outcome,
        });
        feature.rebuild();
        landed
    }

    #[test]
    fn an_account_question_waits_on_its_profile_the_same_way() {
        // The other question that starts a join, and the same rules: it stays up while the
        // profile is being brought up, refuses a second Connect, and closes only on success.
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.identity = field("student");
        feature.typed = field("hunter2");
        feature.rebuild();

        feature.answer_enterprise(true);

        assert_eq!(feature.joining.as_deref(), Some("Campus"));
        assert!(feature.prompt_attempt.is_some());
        assert!(matches!(
            asked(&feature).kind,
            ControlKind::Prompt { ready: false, .. }
        ));
        assert!(matches!(
            feature.answer_enterprise(true),
            OverlayEffect::None
        ));

        reported(&mut feature, "Campus", JoinOutcome::Refused);
        assert_eq!(feature.prompt_error.as_deref(), Some(REASON_REFUSED));
        assert_eq!(feature.joining.as_deref(), Some("Campus"));
        // The caret lands in the secret rather than the account: one of the two was rejected, and
        // it is not the name.
        assert!(feature.typing_password);
        assert_eq!(feature.typed.selected_text(), Some("hunter2"));

        // Connect is offered again, and the attempt that works is what puts the question away.
        feature.answer_enterprise(true);
        assert!(reported(&mut feature, "Campus", JoinOutcome::Joined));
        assert!(feature.joining.is_none());
        assert!(feature.identity.text().is_empty());
        assert!(feature.typed.text().is_empty());
    }

    #[test]
    fn a_refused_passphrase_keeps_the_question_up_and_says_so() {
        // The whole point. A wrong key used to close the dialog exactly as a right one did, which
        // left the user with no way to tell a failed join from a successful one.
        let mut feature = waiting_on_a_join();

        assert!(reported(&mut feature, "Home", JoinOutcome::Refused));

        assert_eq!(feature.pending_wifi_password.as_deref(), Some("Home"));
        assert!(feature.prompt.is_some());
        assert_eq!(feature.prompt_error.as_deref(), Some(REASON_REFUSED));
        assert!(modal(&feature).error_line().is_some());
        // Nothing is in flight any more, so Connect is offered again — with the refused key
        // selected, so retyping replaces it instead of appending to it.
        assert!(feature.prompt_attempt.is_none());
        assert!(feature.pending_wifi_attempt.is_none());
        assert_eq!(feature.typed.selected_text(), Some("hunter2"));
        assert!(matches!(
            asked(&feature).kind,
            ControlKind::Prompt { ready: true, .. }
        ));

        // And the retry really does replace it rather than lengthen it.
        type_text(&mut feature, "correct horse");
        assert_eq!(feature.typed.text(), "correct horse");
    }

    #[test]
    fn only_a_join_that_worked_closes_the_question() {
        let mut feature = waiting_on_a_join();

        assert!(reported(&mut feature, "Home", JoinOutcome::Joined));

        assert!(feature.prompt.is_none());
        assert!(feature.pending_wifi_password.is_none());
        assert!(feature.prompt_attempt.is_none());
        assert!(feature.prompt_error.is_none());
        // The key goes with the question, as it does at every other exit.
        assert!(feature.typed.text().is_empty());
        // The panel behind is still open: closing a question is not closing the control center.
        assert!(
            feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::WifiNetworks)
        );
    }

    #[test]
    fn a_refused_key_and_a_network_out_of_range_are_not_told_as_the_same_thing() {
        // Sending somebody to retype a passphrase that was right, because the network was simply
        // not there, is worse than admitting the reason is not known — so the vague case stays
        // vague rather than borrowing the wording of either.
        let reasons = [
            JoinOutcome::Refused,
            JoinOutcome::Unreachable,
            JoinOutcome::Unknown,
        ]
        .map(|outcome| {
            let mut feature = waiting_on_a_join();
            reported(&mut feature, "Home", outcome);
            feature.prompt_error.clone().expect("a reason is shown")
        });

        assert_eq!(reasons[0], REASON_REFUSED);
        assert_eq!(reasons[1], REASON_UNREACHABLE);
        assert_eq!(reasons[2], REASON_UNKNOWN);
        assert_ne!(reasons[0], reasons[1]);
        assert_ne!(reasons[1], reasons[2]);
        assert_ne!(reasons[0], reasons[2]);
    }

    #[test]
    fn a_join_that_never_reports_says_silence_rather_than_failure() {
        // The deadline is the answer that never came, not proof that anything went wrong: the
        // join may still be running, and calling it failed would be inventing a fact.
        let mut feature = waiting_on_a_join();
        feature.prompt_attempt = Some(Instant::now() - Duration::from_secs(1));

        feature.reconcile();

        assert_eq!(feature.prompt_error.as_deref(), Some(REASON_SILENT));
        assert_ne!(feature.prompt_error.as_deref(), Some(REASON_REFUSED));
        assert!(feature.prompt.is_some());
        assert!(feature.prompt_attempt.is_none());
    }

    #[test]
    fn connect_refuses_a_second_press_while_an_attempt_is_out_and_draws_it_recessed() {
        // The rule the busy rescan control set and the empty Connect already follows: what
        // refuses a press is drawn refusing it, answers no intent, and is not a hover target.
        let mut feature = waiting_on_a_join();
        let layout = modal(&feature);
        let accept = layout.answer(0);
        let (x, y) = (
            accept.x + accept.width * 0.5,
            accept.y + accept.height * 0.5,
        );

        assert!(matches!(
            asked(&feature).kind,
            ControlKind::Prompt { ready: false, .. }
        ));
        assert_eq!(asked(&feature).press_intent(Some(0)), None);
        assert_eq!(layout.target_at(x, y), None);

        // Neither a press nor Enter starts a second `nmcli` for the same network.
        let deadline = feature.prompt_attempt;
        press_at(&mut feature, x, y);
        press_key(&mut feature, KeyAction::Activate);

        assert_eq!(feature.prompt_attempt, deadline);
        assert_eq!(feature.pending_wifi_password.as_deref(), Some("Home"));
    }

    #[test]
    fn every_way_out_still_closes_a_question_with_an_attempt_in_flight() {
        // Escape, Cancel and a press on the scrim, all mid-attempt. A dialog that has to wait for
        // a network before it will let go is a dialog the user is stuck in. The `nmcli` already
        // sent is left to finish: killing it part-way through an association would leave
        // NetworkManager half-configured, and closing the question only says "stop telling me".
        for exit in 0..3 {
            let mut feature = waiting_on_a_join();
            match exit {
                0 => {
                    press_key(&mut feature, KeyAction::Dismiss);
                }
                1 => {
                    let cancel = modal(&feature).answer(1);
                    press_at(
                        &mut feature,
                        cancel.x + cancel.width * 0.5,
                        cancel.y + cancel.height * 0.5,
                    );
                }
                _ => {
                    press_at(&mut feature, 2.0, 2.0);
                }
            }

            assert!(feature.prompt.is_none(), "exit={exit}");
            assert!(feature.prompt_attempt.is_none(), "exit={exit}");
            assert!(feature.typed.text().is_empty(), "exit={exit}");
            assert!(
                feature
                    .rows
                    .iter()
                    .any(|row| row.id == ControlId::WifiNetworks),
                "exit={exit}"
            );
        }
    }

    #[test]
    fn the_answer_to_one_network_never_closes_a_question_about_another() {
        // The user gave up on one network and asked for the next. The first attempt is still out
        // there and will report; it must not answer a question it was never asked.
        let mut feature = waiting_on_a_join();
        press_key(&mut feature, KeyAction::Dismiss);
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "second try");

        assert!(!reported(&mut feature, "Cafe", JoinOutcome::Joined));

        assert!(feature.prompt.is_some());
        assert_eq!(feature.typed.text(), "second try");
        assert!(feature.prompt_error.is_none());
    }

    #[test]
    fn nothing_the_question_reports_can_carry_the_passphrase() {
        // The modal is the one place a secret has just been, so what it says has to come from a
        // fixed set of words rather than from anything `nmcli` printed. Checked across everything
        // the outside can see: the reason, every run of text drawn, and what went to the machine.
        let mut feature = waiting_on_a_join();
        let _ = crate::platform::machine_writes::taken();

        for outcome in [
            JoinOutcome::Refused,
            JoinOutcome::Unreachable,
            JoinOutcome::Unknown,
        ] {
            feature.prompt_attempt = Some(Instant::now() + JOIN_DEADLINE);
            reported(&mut feature, "Home", outcome);

            let reason = feature.prompt_error.clone().expect("a reason is shown");
            assert!(!reason.contains("hunter2"), "{reason}");
            assert!(
                [REASON_REFUSED, REASON_UNREACHABLE, REASON_UNKNOWN].contains(&reason.as_str())
            );
            assert!(
                !feature
                    .scene(1920, 1080, true)
                    .scissored_text
                    .iter()
                    .any(|(_, run)| run.content.contains("hunter2"))
            );
        }
        assert!(
            !crate::platform::machine_writes::taken()
                .iter()
                .any(|line| line.contains("hunter2"))
        );
        // The key is still in the field, which is the only place it belongs while the question is
        // open — and it is drawn masked there, not as itself.
        assert_eq!(feature.typed.text(), "hunter2");
        assert!(!shown(&feature.typed).contains("hunter2"));
    }

    #[test]
    fn an_empty_question_refuses_its_own_connect() {
        // Noctalia's is always enabled and silently does nothing. A control that refuses a press
        // must say so — the rule the busy rescan control already follows — so it answers no
        // intent, is not offered to the walk, and is not a hover target either.
        let mut feature = open_on_the_network_list();
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });

        let asked_now = asked(&feature);
        assert!(matches!(
            asked_now.kind,
            ControlKind::Prompt { ready: false, .. }
        ));
        assert!(asked_now.press_intent(Some(0)).is_none());
        // Cancelling is still there: a question that could neither be answered nor abandoned
        // would be a screen the user cannot get out of.
        assert!(asked_now.press_intent(Some(1)).is_some());
        // And the press that would send nothing lands on nothing: the recessed drawing and the
        // refusal are the same fact, resolved where the press is.
        let layout = modal(&feature);
        let accept = layout.answer(0);
        assert_eq!(
            layout.target_at(
                accept.x + accept.width * 0.5,
                accept.y + accept.height * 0.5
            ),
            None
        );

        type_text(&mut feature, "h");

        let asked_now = asked(&feature);
        assert!(matches!(
            asked_now.kind,
            ControlKind::Prompt { ready: true, .. }
        ));
        assert!(asked_now.press_intent(Some(0)).is_some());
        let layout = modal(&feature);
        let accept = layout.answer(0);
        assert_eq!(
            layout.target_at(
                accept.x + accept.width * 0.5,
                accept.y + accept.height * 0.5
            ),
            Some(PromptTarget::Answer(0))
        );
    }

    #[test]
    fn a_question_is_a_modal_rather_than_a_row_on_the_panel() {
        // It used to be inserted among the rows, above the network list it came out of, which put
        // a secret into something shaped exactly like the switches around it and scrolled it away
        // with them. The panel behind is now exactly the panel it always was.
        let mut feature = open_on_the_network_list();
        let before = feature.rows.clone();

        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });

        assert!(feature.prompt.is_some());
        assert_eq!(feature.rows, before);
        assert!(
            !feature
                .rows
                .iter()
                .any(|row| matches!(row.kind, ControlKind::Prompt { .. })),
            "the question is still a row"
        );
        // And it is drawn last, over everything the panel put down: the scrim is what makes the
        // panel unreachable, and one drawn under a row would leave that row lit through it.
        let scene = feature.scene(1920, 1080, true);
        let layout = modal(&feature);
        let scrim = scene
            .overlays
            .iter()
            .position(|shape| shape.bounds == layout.modal.scrim)
            .expect("the scrim is drawn");
        let dialog = scene
            .overlays
            .iter()
            .position(|shape| shape.bounds == layout.modal.dialog)
            .expect("the dialog is drawn");
        assert_eq!(scrim, 0, "something went on the scrim's own layer first");
        assert_eq!(dialog, scrim + 1);
        // The panel drew its own rows in the layers under it, so the scrim really is over them.
        assert!(!scene.shapes.is_empty());
        assert!(scene.text.iter().any(|item| item.content == "Wi-Fi"));
    }

    #[test]
    fn an_open_list_behind_the_question_is_painted_under_it_rather_than_through_it() {
        // The panel's cut rows and the editor's own runs used to share one layer, and that layer
        // is drawn after every shape: an open network list painted its names straight through the
        // dialog asking for one of those networks' passwords. They are separate layers now, and
        // the question's is the later one.
        let mut feature = open_on_the_network_list();
        feature.resized(1920, 1080);
        feature.field_metrics = Some(field_metrics());
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        let scene = feature.scene(1920, 1080, true);
        let viewport = feature
            .layout()
            .detail_viewport(&feature.rows)
            .expect("the open section has a viewport");
        let sheet = modal(&feature).modal.dialog;

        // The list's own names travel with the rect that cuts them, in the panel's layer.
        assert!(
            scene
                .confined_text
                .iter()
                .any(|(clip, item)| item.content == "Home" && *clip == viewport)
        );
        // And nothing of the panel's is left in the layer the question draws in.
        assert!(
            scene
                .scissored_text
                .iter()
                .all(|(clip, _)| *clip != viewport),
            "a panel row is still in the layer the question draws in",
        );
        assert!(
            scene
                .scissored_text
                .iter()
                .any(|(clip, item)| item.content == "Connect to Wi-Fi" && *clip == sheet)
        );
    }

    #[test]
    fn nothing_behind_the_scrim_answers_a_press_or_lights_under_the_pointer() {
        // The panel is still on screen and still says what the machine is doing; it simply stops
        // being something the pointer can address. A press on the scrim abandons the question, and
        // one inside the dialog never does.
        let mut feature = open_on_the_network_list();
        feature.resized(1920, 1080);
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "hunter2");
        let panel = feature.layout().panel;
        let dialog = modal(&feature).modal.dialog;
        let mut at = |x: f32, y: f32| {
            feature.handle_input(SessionInputEvent::PointerMoved {
                x: x as i32,
                y: y as i32,
            });
        };

        // A row of the panel, well clear of the dialog in the middle of the screen.
        at(panel.x + panel.width * 0.5, panel.y + 4.0);
        assert!(feature.pointer_hover.is_none());
        assert!(feature.prompt_hover.is_none());
        assert_eq!(feature.hovered_cursor(), None);
        // Scrolling it is refused too, so the rows cannot move under a scrim nobody can press
        // through.
        let scroll = feature.scroll;
        assert!(matches!(
            feature.handle_input(SessionInputEvent::PointerScrolled { rows: 3 }),
            OverlayEffect::None
        ));
        assert_eq!(feature.scroll, scroll);

        // A press there abandons the question rather than reaching the row under it.
        press_at(&mut feature, panel.x + panel.width * 0.5, panel.y + 4.0);
        assert!(feature.pending_wifi_password.is_none());
        assert!(feature.typed.text().is_empty());
        assert!(feature.prompt.is_none());
        // The panel is still open: abandoning a question is not abandoning the control center.
        assert!(
            feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::WifiNetworks)
        );

        // And a press inside the dialog that is on nothing in particular changes nothing at all.
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "hunter2");
        let heading = modal(&feature).heading().title();
        press_at(&mut feature, heading.x + 2.0, heading.y + 1.0);
        assert_eq!(feature.pending_wifi_password.as_deref(), Some("Home"));
        assert!(dialog.contains(heading.x + 2.0, heading.y + 1.0));
    }

    #[test]
    fn the_backdrop_and_the_close_control_both_put_the_question_away() {
        for press_close in [false, true] {
            let mut feature = open_on_the_network_list();
            feature.resized(1920, 1080);
            feature.perform(ControlIntent::JoinNetwork {
                ssid: "Home".into(),
            });
            type_text(&mut feature, "hunter2");
            let layout = modal(&feature);
            let (x, y) = if press_close {
                let close = layout.heading().close();
                (close.x + close.width * 0.5, close.y + close.height * 0.5)
            } else {
                (2.0, 2.0)
            };
            assert_eq!(layout.dismisses(x, y), !press_close);

            press_at(&mut feature, x, y);

            assert!(feature.prompt.is_none(), "close={press_close}");
            assert!(feature.typed.text().is_empty(), "close={press_close}");
            assert!(crate::platform::machine_writes::taken().is_empty());
        }
    }

    /// What the renderer answers with for the size this panel sets its fields in: the UI face's
    /// own numbers at `FIELD_TEXT_SIZE`, which is what its baseline is centered from.
    fn field_metrics() -> LineMetrics {
        LineMetrics {
            ascender: 13.0,
            descender: -4.0,
            line_height: 17.0,
        }
    }

    #[test]
    fn the_field_is_measured_at_the_size_it_is_drawn_in() {
        // Line metrics describe exactly one size. Asked for at the shell's 16 while a prompt band
        // is set at the panel's own reading size, the baseline they center positions ink nobody
        // is drawing, and the text sits below the middle of its band by the difference between
        // the two ascenders.
        let mut feature = open_on_the_network_list();
        feature.resized(1920, 1080);
        feature.field_metrics = Some(field_metrics());
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        type_text(&mut feature, "hunter2");

        let drawn = feature
            .scene(1920, 1080, true)
            .clipped_text
            .into_iter()
            .next()
            .expect("the field taking keys");

        assert_eq!(feature.field_text_size(), prompt::FIELD_TEXT_SIZE);
        assert_eq!(drawn.style.size, feature.field_text_size());
    }

    #[test]
    fn the_cursor_states_what_a_press_would_do() {
        // The beam over the band that takes keys, the pointer over anything that answers a press,
        // and nothing beside them — the rule the launcher, the chooser and the gallery already
        // keep for their own fields. Until now this panel was the one that never claimed a beam.
        let mut feature = open_on_the_network_list();
        feature.resized(1920, 1080);
        feature.field_metrics = Some(field_metrics());
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        let layout = modal(&feature);
        let band = layout.band(0);
        let text_band = layout.text_band(0);
        let heading = layout.heading().title();
        let middle = band.y + band.height * 0.5;
        let mut at = |x: f32, y: f32| {
            feature.handle_input(SessionInputEvent::PointerMoved {
                x: x as i32,
                y: y as i32,
            });
            feature.hovered_cursor()
        };

        assert_eq!(
            at(text_band.x + text_band.width * 0.5, middle),
            Some(PointerCursor::Text)
        );
        // The eye is drawn inside the same band and answers a press, so it keeps the pointer.
        assert_eq!(
            at(
                (text_band.x + text_band.width + band.x + band.width) * 0.5,
                middle
            ),
            Some(PointerCursor::Pointer)
        );
        // The question's own heading takes no press and edits nothing.
        assert_eq!(at(heading.x + heading.width * 0.5, heading.y + 1.0), None);
        // And the beam reverts the moment the pointer is off the panel entirely.
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: (text_band.x + text_band.width * 0.5) as i32,
            y: middle as i32,
        });
        assert_eq!(feature.hovered_cursor(), Some(PointerCursor::Text));
        feature.handle_input(SessionInputEvent::PointerLeft);
        assert_eq!(feature.hovered_cursor(), None);
    }

    #[test]
    fn a_press_on_the_eye_reaches_the_eye_and_not_the_field_around_it() {
        // A press in the field is checked before every control on the panel, so the one control
        // drawn inside a band only answers because the band gave up that width first.
        let mut feature = open_on_the_network_list();
        feature.resized(1920, 1080);
        // Measured, or the field answers nothing anywhere and this proves only that.
        feature.field_metrics = Some(field_metrics());
        feature.perform(ControlIntent::JoinNetwork {
            ssid: "Home".into(),
        });
        let layout = modal(&feature);
        let band = layout.band(0);
        let text_band = layout.text_band(0);
        let x = ((text_band.x + text_band.width + band.x + band.width) * 0.5) as i32;
        let y = (band.y + band.height * 0.5) as i32;

        assert!(
            feature
                .field_boundary((text_band.x + text_band.width * 0.5) as i32, y)
                .is_some(),
            "the field answers where it is drawn"
        );
        assert!(feature.field_boundary(x, y).is_none());

        type_text(&mut feature, "hunter2");
        feature.handle_input(SessionInputEvent::PointerPressed {
            serial: 1,
            time_millis: 0,
            x,
            y,
            button: PointerButton::Left,
        });

        assert!(feature.revealed);
        assert!(shown(&feature.typed).contains("hunter2"));
    }

    #[test]
    fn wifi_attempt_timeout_clears_busy_state() {
        let mut feature = with_a_network();
        let now = Instant::now();
        feature.pending_wifi_attempt = Some(("Home".into(), true, now - Duration::from_secs(1)));
        feature.tab = Tab::Wifi;
        feature.rebuild();
        assert!(feature.rows.iter().any(|row| matches!(&row.kind, ControlKind::Devices { options } if options.iter().any(|option| option.action == RowAction::Busy))));
        assert!(feature.until_due(now) <= Duration::from_secs(1));

        assert!(feature.settle_wifi_attempt(now));
        feature.rebuild();
        let row = feature
            .rows
            .iter()
            .find(|row| row.id == ControlId::WifiNetworks)
            .expect("wifi row");
        let options = match &row.kind {
            ControlKind::Devices { options } => options,
            _ => panic!("wifi row is not a device list"),
        };
        assert_eq!(
            options
                .iter()
                .find(|option| option.name == "Home")
                .map(|option| option.action),
            Some(RowAction::Link { pair: false })
        );
    }

    #[test]
    fn wifi_scan_tick_advances_rendered_spinner() {
        let mut feature = with_a_network();
        feature.adapters.push(network_devices::NetworkDevice {
            adapter: Adapter::Wireless,
            interface: "wlan0".into(),
            address: None,
            state: network_devices::LinkState::Disconnected,
            carrier: true,
        });
        feature.tab = Tab::Wifi;
        feature.scan.start(Instant::now());
        feature.rebuild();

        // A step is due, so this cycle both moves the mark and asks for the frame that shows it.
        feature.spin.restart(Instant::now() - motion::SPIN_STEP);
        let before = feature.spin.turns();
        let before_scene = feature.scene(1920, 1080, false);
        assert!(matches!(feature.sources_ready(&[]), OverlayEffect::Redraw));
        assert_ne!(feature.spin.turns(), before);
        assert!(feature.spin.turns().is_finite() && (0.0..1.0).contains(&feature.spin.turns()));
        let after_scene = feature.scene(1920, 1080, false);
        // The scan sits inside the open section, so its mark travels confined by that viewport
        // like every other thing the section draws.
        assert_ne!(
            before_scene.clipped_icon_glyphs[0].1.turns,
            after_scene.clipped_icon_glyphs[0].1.turns
        );
    }

    #[test]
    fn a_scan_that_has_just_begun_asks_for_its_step_rather_than_no_wait_at_all() {
        // A wait of zero is not "wake immediately" to a timerfd — `it_value` of zero is the exact
        // value `Timer::disarm` writes, and the session survives one only because it clamps the
        // ask back up to a nanosecond. What the ask actually buys is a wake that lands before the
        // mark is due to move, which is the one cost a stepped indicator exists to remove.
        let mut feature = fixture();
        feature.adapters = vec![NetworkDevice {
            interface: "wlo1".into(),
            adapter: Adapter::Wireless,
            state: network_devices::LinkState::Connected,
            address: None,
            carrier: true,
        }];
        feature.rescan_wifi();
        assert!(feature.scanning());

        let timeout = feature
            .prepare_sources()
            .timeout
            .expect("the panel keeps its own clock");
        assert!(
            timeout > Duration::ZERO,
            "a scan that just began asked for no wait at all"
        );
        assert!(timeout <= motion::SPIN_STEP);
    }

    #[test]
    fn the_first_step_of_a_scan_falls_one_step_after_it_started() {
        // The clock is started where the mark is put back on its first spoke, so the first step
        // is one step away and not two. Started on the first cycle instead, the mark stood still
        // for two steps at the beginning of every scan — the stutter a step is sized to avoid.
        let mut feature = fixture();
        feature.scan.start(Instant::now());
        feature.spin.restart(Instant::now() - motion::SPIN_STEP);

        assert!(feature.spin.step(Instant::now()), "the first step was owed");
        assert_eq!(
            feature.spin.turns() * motion::SPIN_SPOKES as f32,
            1.0,
            "one spoke on, not two and not none"
        );
    }

    #[test]
    fn a_scanning_panel_asks_for_one_frame_a_step_rather_than_one_a_cycle() {
        // Every frame is a whole surface repainted, and between two steps the mark stands exactly
        // where it already stood: a cycle that woke for something else owes no frame at all.
        let mut feature = fixture();
        feature.scan.start(Instant::now());
        assert!(feature.scanning());

        // The first cycle of a scan starts the step clock without moving anything.
        assert!(matches!(feature.sources_ready(&[]), OverlayEffect::None));
        let owed = feature.spin.until_step(Instant::now());
        // Cycles inside one step ask for nothing, however many of them the bus provokes.
        for _ in 0..8 {
            assert!(matches!(feature.sources_ready(&[]), OverlayEffect::None));
        }
        assert!(
            feature.spin.until_step(Instant::now()) <= owed,
            "the clock ran on rather than being restarted by every cycle"
        );
        assert_eq!(feature.spin.turns(), 0.0, "and the mark stood still");

        // And the cycle the step falls due in asks for exactly one.
        feature.spin.restart(Instant::now() - motion::SPIN_STEP);
        assert!(matches!(feature.sources_ready(&[]), OverlayEffect::Redraw));
        assert_eq!(feature.spin.turns() * motion::SPIN_SPOKES as f32, 1.0);
        assert!(matches!(feature.sources_ready(&[]), OverlayEffect::None));
    }

    #[test]
    fn without_a_context_the_panel_watches_nothing_but_keeps_its_own_clock() {
        // A machine with no bus still opens the panel. Naming a descriptor there would have the
        // session poll something nobody reads — but the deadline stays, because what this panel
        // reads without a bus at all, its uptime and its Bluetooth listing, still goes stale.
        let mut feature = fixture();

        let requested = feature.prepare_sources();

        assert!(requested.fds.is_empty());
        assert!(requested.timeout.is_some());
        // Nothing is due yet, so being woken costs no repaint.
        assert!(matches!(feature.sources_ready(&[]), OverlayEffect::None));
    }

    #[test]
    fn wifi_scan_eligibility_only_opens_one_burst() {
        let adapter = network_devices::NetworkDevice {
            adapter: Adapter::Wireless,
            interface: "wlan0".into(),
            address: None,
            state: network_devices::LinkState::Disconnected,
            carrier: true,
        };
        let adapters = std::slice::from_ref(&adapter);

        assert!(wifi_scan_available(Some(true), adapters, false));
        assert!(!wifi_scan_available(Some(false), adapters, false));
        assert!(!wifi_scan_available(Some(true), &[], false));
        assert!(!wifi_scan_available(Some(true), adapters, true));

        assert!(wifi_scan_eligible(
            None,
            Some(Section::Wifi),
            Some(true),
            adapters,
            false
        ));
        assert!(!wifi_scan_eligible(
            Some(Section::Wifi),
            Some(Section::Wifi),
            Some(true),
            adapters,
            false
        ));
        assert!(!wifi_scan_eligible(
            None,
            Some(Section::Wifi),
            Some(false),
            adapters,
            false
        ));
        assert!(!wifi_scan_eligible(
            None,
            Some(Section::Wifi),
            Some(true),
            &[],
            false
        ));
        assert!(!wifi_scan_eligible(
            None,
            Some(Section::Wifi),
            Some(true),
            &[adapter],
            true
        ));
    }

    #[test]
    fn refresh_never_collapses_retained_wifi_membership() {
        let mut retained = vec![
            Network {
                ssid: "A".into(),
                strength: 50,
                secured: true,
                enterprise: false,
                active: false,
                known: false,
            },
            Network {
                ssid: "B".into(),
                strength: 40,
                secured: false,
                enterprise: false,
                active: false,
                known: false,
            },
        ];
        let mut displayed = retained.clone();
        retain_wifi_answer(
            &mut retained,
            &mut displayed,
            vec![Network {
                ssid: "A".into(),
                strength: 90,
                secured: true,
                enterprise: false,
                active: true,
                known: false,
            }],
            false,
        );
        assert_eq!(
            displayed
                .iter()
                .map(|network| network.ssid.as_str())
                .collect::<Vec<_>>(),
            ["A", "B"]
        );
        assert!(displayed[0].active);
        retain_wifi_answer(&mut retained, &mut displayed, Vec::new(), false);
        assert_eq!(displayed, retained);
        assert_eq!(displayed.len(), 2);
    }

    #[test]
    fn wifi_loss_clears_retained_rows_but_section_close_does_not() {
        let mut retained = vec![Network {
            ssid: "Home".into(),
            strength: 80,
            secured: true,
            enterprise: false,
            active: false,
            known: false,
        }];
        let mut displayed = retained.clone();
        retain_wifi_answer(&mut retained, &mut displayed, Vec::new(), false);
        assert_eq!(displayed, retained);
        retained.clear();
        displayed.clear();
        assert!(retained.is_empty() && displayed.is_empty());
    }
}

#[cfg(test)]
mod live_probe {
    use super::tests::fixture;
    use super::*;

    /// Prepares and completes one real cycle against the real bus.
    ///
    /// Asserts nothing about what is on the machine — a container has no system bus, and that is
    /// an ordinary environment. What it proves is that the acquisition, the query, and the
    /// completion agree with each other, which nothing synthetic can show.
    #[test]
    #[ignore = "live session: polls the host system bus; cargo test -- --ignored"]
    fn one_poll_cycle_against_the_real_bus_balances() {
        let Some(context) = GlibContext::new() else {
            return;
        };
        let Some(_bus) = context.with_thread_default(SystemBus::connect) else {
            return;
        };
        let mut feature = fixture();
        feature.context = Some(context);

        let requested = feature.prepare_sources();
        // A live connection always watches at least its own socket.
        assert!(!requested.fds.is_empty());

        let quiet = vec![0i16; requested.fds.len()];
        assert!(matches!(feature.sources_ready(&quiet), OverlayEffect::None));
        // The plan is consumed, so the next cycle acquires cleanly rather than finding it held.
        assert!(feature.plan.is_none());
        assert!(!feature.prepare_sources().fds.is_empty());
    }
}
