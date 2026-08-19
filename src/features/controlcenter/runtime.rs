//! The control centre as an overlay feature: reads on open, writes on press.

use super::model::{
    AudioInputs, BluetoothInputs, Control, ControlId, ControlIntent, ControlKind, Section,
    adapter_control, bluetooth_adapter_control, controls, enterprise_control, ethernet_control,
    pairing_control, secret_control, sectioned, wired_profiles_control,
};
use super::scene::{self, ControlTarget, Layout};
use crate::bluetooth::pairing::{
    PairingAnswer, PairingEnd, PairingPrompt, PairingState, parse_passkey,
};
use crate::platform::audio::{self, AudioEvents, AudioState, Device, Stream};
use crate::platform::backlight::{self, Brightness};
use crate::platform::bluetooth::{self, AdapterInfo, Device as BluetoothDevice};
use crate::platform::bluetooth_agent::{AgentEvent, BluetoothAgent, PendingCall};
use crate::platform::glib_context::{GlibContext, GlibPoll};
use crate::platform::network_devices::{self, Adapter, NetworkDevice, Profile};
use crate::platform::preferences;
use crate::platform::secret_agent::{PendingSecret, SecretAgent, SecretEvent};
use crate::platform::system_bus::SystemBus;
use crate::platform::system_services::{self, SystemServices};
use crate::platform::wifi::{self, Network};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    FeatureSources, OverlayClipboardCompletion, OverlayClipboardIntent, OverlayEffect,
    OverlayFeature, OverlayScene, OverlaySession, PointerCursor, SessionInputEvent,
};
use crate::shared::ui::Rect;
use crate::shared::ui::{EditAction, TextInput};
use crate::theme::Theme;
use std::time::{Duration, Instant};

/// The longest legacy Bluetooth PIN. A passkey is six digits and fits well inside it.
const MAX_TYPED: usize = 16;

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
fn shown(field: &TextInput, focused: bool) -> String {
    let text = field.display_text();
    if !focused {
        return text;
    }
    // The cursor indexes the real text in bytes; the marks are one per character, so the caret
    // goes after however many characters precede it.
    let before = field.text()[..field.cursor()].chars().count();
    let mut shown: String = text.chars().take(before).collect();
    shown.push(CARET);
    shown.extend(text.chars().skip(before));
    shown
}

/// What marks where typing lands.
const CARET: char = '\u{2502}';

/// The edit one key means, or `None` when it means nothing to a single-line field.
///
/// Copy and cut are deliberately absent. These fields hold a passkey somebody is comparing and a
/// password somebody is about to send, and neither is worth putting on a clipboard every other
/// application in the session can read.
fn edit_action(action: KeyAction) -> Option<EditAction> {
    Some(match action {
        KeyAction::Backspace { by_word } => EditAction::Backspace { by_word },
        KeyAction::Delete { by_word } => EditAction::Delete { by_word },
        KeyAction::Left { extend, by_word } => EditAction::MoveLeft { extend, by_word },
        KeyAction::Right { extend, by_word } => EditAction::MoveRight { extend, by_word },
        KeyAction::Home { extend } => EditAction::Home { extend },
        KeyAction::End { extend } => EditAction::End { extend },
        KeyAction::SelectAll => EditAction::SelectAll,
        _ => return None,
    })
}

pub(crate) struct ControlCenterFeature {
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
    /// The system bus, absent when there is none to reach. Without it the network, Bluetooth,
    /// and power rows simply do not appear — the panel still offers whatever else it can.
    bus: Option<SystemBus>,
    audio: AudioState,
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    /// What each application is playing at. Re-read with the rest, since a program that starts
    /// or stops playing changes the panel's contents rather than one of its values.
    streams: Vec<Stream>,
    /// What is in range. Empty when the radio is off, which is also when the list is not offered.
    networks: Vec<Network>,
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
    /// Which list is showing. At most one: the panel exists to be read at a glance, and two long
    /// lists open at once is the panel this was added to prevent.
    open_section: Option<Section>,
    brightness: Option<Brightness>,
    services: SystemServices,
    /// How many whole lines the body is scrolled past. Lines, not pixels: overlay text has no
    /// clip, so a row half off the top would draw straight through the card above it.
    scroll: usize,
    /// How long the machine has been up.
    uptime: Option<String>,
    /// The audio subscription, so a level changed by anything else reaches the panel without it
    /// having to ask. Absent where there is no PulseAudio client to subscribe with.
    ///
    /// Preferred over polling wherever it exists: an event says what moved the moment it moves,
    /// and a poll interval short enough to feel the same would be a panel that spends its life
    /// asking questions whose answer has not changed.
    audio_events: Option<AudioEvents>,
    /// Where the audio descriptor landed in what this cycle asked to watch, so its result is
    /// told apart from the bus's.
    audio_source: Option<usize>,
    /// How many of this cycle's descriptors belong to the bus. GLib refuses a result count that
    /// is not exactly its own, so anything appended after them has to be sliced off first.
    bus_sources: usize,
    /// When the polled readings next fall due.
    ///
    /// Deadlines rather than counters: a cycle woken by a keystroke must not advance them, or a
    /// panel somebody is typing into would poll far more often than one nobody is touching.
    next_network: Instant,
    next_uptime: Instant,
    rows: Vec<Control>,
    hovered: Option<ControlTarget>,
    /// True while a press is held on a slider, so dragging across the track keeps setting it.
    dragging: Option<usize>,
    /// The slider value being held, if one is. At most one: a pointer can only drag one track.
    draft: Option<SliderDraft>,
    /// The pairing agent this shell exports, absent when there is no bus to export it on.
    ///
    /// Registered when the panel opens and unregistered when it closes, which is exactly as long
    /// as there is somewhere to draw the question. An agent that outlived its window would be
    /// answering BlueZ on behalf of a user who is not being shown anything.
    agent: Option<BluetoothAgent>,
    /// The question currently being asked, with no D-Bus in it.
    pairing: PairingState,
    /// The reply channel BlueZ is still waiting on for that question.
    ///
    /// Held apart from the request so the pure state stays pure: one is what the panel draws, the
    /// other is a pointer that must be answered exactly once.
    pending_call: Option<PendingCall>,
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
    /// The secret agent this shell exports, registered for as long as the panel is open.
    secret_agent: Option<SecretAgent>,
    /// The network asking for its password, and the reply NetworkManager is waiting on.
    pending_secret: Option<PendingSecret>,
    /// The enterprise network being joined, if one is. Started by pressing it rather than by
    /// anything asking: there is no profile yet for NetworkManager to request secrets against.
    joining: Option<String>,
    /// The account name for that network, kept apart from `typed` so switching fields does not
    /// lose whichever one is not in front.
    identity: TextInput,
    /// Which of the two fields the keys are going into.
    typing_password: bool,
    /// Clipboard work the session has not collected yet.
    pending_clipboard: Option<OverlayClipboardIntent>,
    theme: Theme,
    width: i32,
    height: i32,
}

impl Default for ControlCenterFeature {
    fn default() -> Self {
        let context = GlibContext::new();
        // Connected with the context as thread-default, which is what binds everything the
        // connection later delivers to this overlay's poll cycle rather than to nowhere.
        let bus = match context.as_ref() {
            Some(context) => context.with_thread_default(SystemBus::connect),
            None => None,
        };
        let mut feature = Self {
            audio: audio::query(),
            outputs: audio::devices(audio::Direction::Output),
            inputs: audio::devices(audio::Direction::Input),
            streams: audio::streams(),
            networks: bus.as_ref().map(wifi::networks).unwrap_or_default(),
            bluetooth_devices: bluetooth::devices(),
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
            audio_events: AudioEvents::start(),
            audio_source: None,
            bus_sources: 0,
            // Due immediately after the first cycle rather than on open: the values above were
            // just read, and re-reading them before anything could have moved would be a poll
            // whose only effect is a second of latency on the first real one.
            next_network: Instant::now() + NETWORK_POLL,
            next_uptime: Instant::now() + UPTIME_POLL,
            bus,
            context,
            plan: None,
            agent: None,
            pairing: PairingState::default(),
            pending_call: None,
            typed: TextInput::default(),
            secret_agent: None,
            pending_secret: None,
            joining: None,
            identity: TextInput::default(),
            typing_password: false,
            pending_clipboard: None,
            open_section: None,
            rows: Vec::new(),
            hovered: None,
            dragging: None,
            draft: None,
            theme: preferences::current_theme(),
            width: 0,
            height: 0,
        };
        // Registered after the first read, so a question that arrives immediately finds a panel
        // whose rows already exist to be drawn beside.
        feature.agent = feature.bus.as_ref().and_then(BluetoothAgent::register);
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
fn reveals_networks(before: Option<Section>, after: Option<Section>) -> bool {
    after == Some(Section::Wifi) && before != after
}

impl ControlCenterFeature {
    fn layout(&self) -> Layout {
        Layout::centered(self.width, self.height, &self.rows, self.scroll)
    }

    fn rebuild(&mut self) {
        // Derived from whichever question is open rather than set when each one arrives. Three
        // paths open a question and only one of them used to remember; the one that forgot drew
        // a wireless passphrase in clear text on a panel open in whatever room the user is in.
        let secret = self.pending_secret.is_some() || self.joining.is_some();
        self.typed.set_password(secret);
        self.rows = self.rows_for_state();
        // An open question goes at the top, above everything the panel is reporting. It is the
        // only row with a deadline on it — the device is waiting — and it is what the user opened
        // this panel to answer.
        if let Some(request) = self.pairing.pending() {
            self.rows
                .insert(0, pairing_control(request, &shown(&self.typed, true)));
        } else if let Some(pending) = self.pending_secret.as_ref() {
            self.rows.insert(
                0,
                secret_control(&pending.request.name, &shown(&self.typed, true)),
            );
        } else if let Some(ssid) = self.joining.as_ref() {
            self.rows.insert(
                0,
                enterprise_control(
                    ssid,
                    &shown(&self.identity, !self.typing_password),
                    &shown(&self.typed, self.typing_password),
                ),
            );
        }
    }

    /// Rebuilds, and reports whether what the panel actually draws moved.
    ///
    /// Compared rather than assumed. A reading can change without changing a single row — a
    /// signal strength that rounds to the same bar, a byte counter behind a figure shown in
    /// megabytes — and repainting on those would fight the hover under the pointer and redraw a
    /// still picture every three seconds.
    fn rebuilt_changed(&mut self) -> bool {
        let before = std::mem::take(&mut self.rows);
        self.rebuild();
        self.rows != before
    }

    /// Re-reads whatever has fallen due, and redraws only if the panel changed.
    fn reconcile(&mut self) -> OverlayEffect {
        let now = Instant::now();
        // The slider's own deadlines first: what the user is holding is more urgent than
        // anything on a three-second clock, and settling one changes what the rows say.
        let mut due = self.flush_draft(now);
        due |= self.settle_draft(now);
        if now >= self.next_network {
            self.next_network = now + NETWORK_POLL;
            if let Some(bus) = self.bus.as_ref() {
                self.services = system_services::read(bus);
                self.networks = wifi::networks(bus);
                self.adapters = network_devices::devices(bus);
                self.bluetooth_adapter = bluetooth::adapter(bus);
                self.wired_profiles = network_devices::profiles(bus);
            }
            self.bluetooth_devices = bluetooth::devices();
            due = true;
        }
        if now >= self.next_uptime {
            self.next_uptime = now + UPTIME_POLL;
            self.uptime = crate::platform::system_stats::uptime();
            due = true;
        }
        if !due {
            return OverlayEffect::None;
        }
        let changed = self.rebuilt_changed();
        self.redraw_if(changed)
    }

    /// Re-reads what the audio subscription said had moved.
    ///
    /// A subscription that ended is restarted rather than mourned: PulseAudio restarting must not
    /// cost this panel its levels for as long as it stays open, the same way a compositor
    /// restart does not cost the bar its workspaces.
    fn drain_audio(&mut self) -> OverlayEffect {
        let relevant = match self.audio_events.as_mut().map(AudioEvents::drain) {
            Some(Some(relevant)) => relevant,
            Some(None) => {
                self.audio_events = AudioEvents::start();
                true
            }
            None => return OverlayEffect::None,
        };
        if !relevant {
            return OverlayEffect::None;
        }
        self.audio = audio::query();
        self.outputs = audio::devices(audio::Direction::Output);
        self.inputs = audio::devices(audio::Direction::Input);
        self.streams = audio::streams();
        let changed = self.rebuilt_changed();
        self.redraw_if(changed)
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
        self.flush_draft(now);
        let changed = self.rebuilt_changed();
        self.redraw_if(changed)
    }

    /// Sends what the draft is showing, if it is due and is not what already went out.
    ///
    /// Reports whether anything was written, so a caller can tell a slider that moved from one
    /// that only looks like it did.
    fn flush_draft(&mut self, now: Instant) -> bool {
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
        self.write_slider(intent);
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
    fn write_slider(&mut self, intent: ControlIntent) {
        match intent {
            ControlIntent::SetVolume { direction, percent } => {
                audio::set_volume(self.audio.sink, direction, percent);
            }
            ControlIntent::SetStreamVolume { id, percent } => {
                audio::set_stream_volume(id, percent);
            }
            ControlIntent::SetBrightness { percent } => {
                // Floored the same way the wheel is: a screen taken to zero is one the user
                // cannot find their way back from, because the slider goes with it.
                backlight::set(percent.max(1));
            }
            _ => {}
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
        self.flush_draft(now);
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
        self.audio = audio::query();
        self.streams = audio::streams();
        self.brightness = backlight::read();
        let actual = self
            .rows_for_state()
            .into_iter()
            .find(|row| row.id == draft.id)
            .and_then(|row| match row.kind {
                ControlKind::Slider { value, .. } => Some(value),
                _ => None,
            });
        if let Some(actual) = actual.filter(|actual| *actual != draft.percent) {
            crate::platform::log::line(
                crate::platform::log::Level::State,
                "controlcenter.slider",
                &format!(
                    "asked for {}% and the machine reports {actual}%",
                    draft.percent
                ),
            );
        }
        true
    }

    /// Asks the adapter to look again, and brings the read-back forward to meet the answer.
    ///
    /// Nothing waits for the scan. Its results arrive as access points appearing, which the
    /// panel's own clock already re-reads — this only moves that read close enough to the scan
    /// that the user sees the result of the thing they just did.
    fn rescan_wifi(&mut self) {
        let Some(bus) = self.bus.as_ref() else {
            return;
        };
        if wifi::request_scan(bus) {
            self.next_network = Instant::now() + SCAN_SETTLE;
        }
    }

    /// How long this cycle may wait before something the panel polls falls due.
    fn until_due(&self, now: Instant) -> Duration {
        let mut due = self.next_network.min(self.next_uptime);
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

    fn rows_for_state(&self) -> Vec<Control> {
        let rows = controls(
            AudioInputs {
                state: self.audio,
                outputs: self.outputs.clone(),
                inputs: self.inputs.clone(),
                streams: self.streams.clone(),
            },
            self.brightness,
            &self.services,
            self.networks.clone(),
            BluetoothInputs {
                devices: self.bluetooth_devices.clone(),
                discovering: self
                    .bluetooth_adapter
                    .as_ref()
                    .is_some_and(|adapter| adapter.discovering),
            },
        );
        // The wired card sits with the radios rather than under the diagnostics: it answers the
        // same question they do — is this way of reaching the network doing anything — and
        // reading it means looking in one place instead of two.
        let mut rows = rows;
        if let Some(wired) = self
            .adapters
            .iter()
            .find(|device| device.adapter == Adapter::Wired)
        {
            let before_wireless = rows
                .iter()
                .position(|row| row.id == ControlId::Wireless)
                .unwrap_or(rows.len());
            rows.insert(before_wireless, ethernet_control(wired));
        }
        // Underneath everything that can be changed. A user scanning the panel is looking for a
        // control; the readings are what they come back for when the control did not help.
        let mut rows = sectioned(rows, self.open_section);
        rows.extend(self.adapters.iter().map(adapter_control));
        rows.extend(wired_profiles_control(&self.wired_profiles));
        if let Some(adapter) = self.bluetooth_adapter.as_ref() {
            let connected = self
                .bluetooth_devices
                .iter()
                .filter(|device| device.connected)
                .count();
            rows.push(bluetooth_adapter_control(adapter, connected));
        }
        // A value the user is holding outranks the last reading. This is also what keeps the
        // three-second poll from overwriting a drag in progress with a level from before it
        // started — a stale answer cannot reach the screen because it is not what is drawn.
        if let Some(draft) = self.draft
            && let Some(row) = rows.iter_mut().find(|row| row.id == draft.id)
            && let ControlKind::Slider { value, .. } = &mut row.kind
        {
            *value = draft.percent;
        }
        rows
    }

    /// Re-reads whatever a write may have changed.
    ///
    /// Reading back rather than assuming the write landed: a daemon can refuse — no permission, a
    /// hardware rfkill switch, an adapter that vanished — and a control that moved anyway would
    /// be telling the user something untrue about their own machine.
    fn refresh(&mut self) -> OverlayEffect {
        self.audio = audio::query();
        self.outputs = audio::devices(audio::Direction::Output);
        self.inputs = audio::devices(audio::Direction::Input);
        self.streams = audio::streams();
        self.brightness = backlight::read();
        if let Some(bus) = self.bus.as_ref() {
            self.services = system_services::read(bus);
            self.networks = wifi::networks(bus);
            self.adapters = network_devices::devices(bus);
            self.bluetooth_adapter = bluetooth::adapter(bus);
            self.wired_profiles = network_devices::profiles(bus);
        }
        self.bluetooth_devices = bluetooth::devices();
        self.rebuild();
        OverlayEffect::Redraw
    }

    fn perform(&mut self, intent: ControlIntent) -> OverlayEffect {
        match intent {
            // The three slider intents write and stop there. Their read-back is the draft's own,
            // which happens once the hand lets go rather than between pointer events.
            intent @ (ControlIntent::SetVolume { .. }
            | ControlIntent::SetStreamVolume { .. }
            | ControlIntent::SetBrightness { .. }) => {
                self.write_slider(intent);
                let changed = self.rebuilt_changed();
                return self.redraw_if(changed);
            }
            ControlIntent::ToggleMute { direction } => {
                audio::toggle_mute(direction);
            }
            ControlIntent::SetWireless(enabled) => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                system_services::set_wireless_enabled(bus, enabled);
            }
            ControlIntent::SetBluetooth(powered) => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                system_services::set_bluetooth_powered(bus, powered);
            }
            ControlIntent::UseBluetoothDevice { path } => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                // Whatever this device needs next. Pairing is the only one that opens a
                // conversation; the other two are immediate.
                let device = self
                    .bluetooth_devices
                    .iter()
                    .find(|device| device.path == path);
                match device {
                    Some(device) if device.connected => bluetooth::disconnect(bus, &path),
                    Some(device) if device.paired => bluetooth::connect(bus, &path),
                    Some(_) => bluetooth::pair(bus, &path),
                    None => false,
                };
            }
            ControlIntent::JoinNetwork { ssid } => {
                // An enterprise network has nothing for a secret agent to answer yet: there is no
                // profile, so nothing asks. It is set up here instead.
                if self
                    .networks
                    .iter()
                    .any(|network| network.ssid == ssid && network.enterprise)
                {
                    self.joining = Some(ssid);
                    self.identity.clear();
                    self.typed.clear();
                    self.typing_password = false;
                    self.rebuild();
                    return OverlayEffect::Redraw;
                }
                wifi::join(&ssid, None);
            }
            ControlIntent::ToggleStreamMute { id } => {
                audio::toggle_stream_mute(id);
            }
            ControlIntent::SetDefaultDevice { direction, name } => {
                audio::set_default_device(direction, &name);
            }
            ControlIntent::SetPowerProfile(profile) => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                system_services::set_power_profile(bus, profile);
            }
            ControlIntent::AnswerPairing { accept } => return self.answer_pairing(accept),
            ControlIntent::AnswerSecret { accept } => return self.answer_secret(accept),
            ControlIntent::AnswerEnterprise { accept } => return self.answer_enterprise(accept),
            ControlIntent::SetBluetoothScanning(scanning) => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                bluetooth::set_discovering(bus, scanning);
            }
            ControlIntent::ForgetBluetoothDevice { path } => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                bluetooth::forget(bus, &path);
            }
            ControlIntent::UseWiredProfile { path, active } => {
                let Some(bus) = self.bus.as_ref() else {
                    return OverlayEffect::None;
                };
                network_devices::set_profile_active(bus, &path, !active);
            }
        }
        self.refresh()
    }

    fn press(&mut self, x: f32, y: f32) -> OverlayEffect {
        let layout = self.layout();
        match layout.target_at(x, y, &self.rows) {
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
            Some(ControlTarget::Chevron(index)) => {
                let section = self.rows[index].section;
                // Pressing the open one closes it, and opening another closes the first.
                let before = self.open_section;
                self.open_section = if self.open_section == section {
                    None
                } else {
                    section
                };
                if reveals_networks(before, self.open_section) {
                    self.rescan_wifi();
                }
                self.rebuild();
                OverlayEffect::Redraw
            }
            Some(ControlTarget::Glyph(index)) => match self.rows[index].press_intent(None) {
                Some(intent) => self.perform(intent),
                None => OverlayEffect::None,
            },
            Some(ControlTarget::Option { row, option }) => {
                match self.rows[row].press_intent(Some(option)) {
                    Some(intent) => self.perform(intent),
                    None => OverlayEffect::None,
                }
            }
            None => OverlayEffect::None,
        }
    }
}

impl ControlCenterFeature {
    /// Routes a key to the open pairing question.
    ///
    /// Escape answers it rather than dismissing the panel: a question left open is a device
    /// waiting on a reply that will never come, and refusing is the answer a user who pressed
    /// escape meant. Enter accepts, which for a typed code means sending what is in the field.
    fn type_into_prompt(&mut self, input: &KeyInput) -> OverlayEffect {
        let typing = self
            .pairing
            .pending()
            .is_some_and(|request| request.prompt.needs_input());
        match input {
            KeyInput::Action(KeyAction::Dismiss) => self.answer_pairing(false),
            KeyInput::Action(KeyAction::Activate) => self.answer_pairing(true),
            KeyInput::Action(KeyAction::Paste) if typing => self.request_paste(),
            KeyInput::Action(action) if typing => {
                let Some(action) = edit_action(*action) else {
                    return OverlayEffect::None;
                };
                let changed = self.typed.apply(action);
                self.redraw_if(changed)
            }
            KeyInput::Text(text) | KeyInput::ComposedText(text) if typing => {
                self.insert_capped(text, MAX_TYPED)
            }
            _ => OverlayEffect::None,
        }
    }

    /// Inserts text into the field in front, refusing what will not fit.
    ///
    /// Capped at what the longest legacy PIN can be. Past that the characters are not going to
    /// reach the radio, and a field that kept accepting them would be showing the user a code
    /// that is not the one being sent. A cap of zero means no cap, which is what a passphrase
    /// needs — nothing here should decide how long somebody's password is allowed to be.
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

    /// Sends the user's decision to BlueZ and closes the question.
    ///
    /// The answer is shaped by the question, not by the button: accepting `RequestPasskey` means
    /// sending the digits typed, and accepting `Confirm` means sending nothing at all. A typed
    /// value that is not a passkey BlueZ would take is refused here rather than sent — the panel
    /// keeps the question open so the user can correct it, which is what a rejected pairing does
    /// not allow.
    fn answer_pairing(&mut self, accept: bool) -> OverlayEffect {
        let Some(request) = self.pairing.pending() else {
            return OverlayEffect::None;
        };
        let answer = match (accept, &request.prompt) {
            (false, _) => PairingAnswer::Reject,
            (true, PairingPrompt::RequestPasskey) => match parse_passkey(self.typed.text()) {
                Some(passkey) => PairingAnswer::Passkey(passkey),
                None => return OverlayEffect::None,
            },
            (true, PairingPrompt::RequestPin) => {
                let pin = self.typed.text().trim();
                if pin.is_empty() {
                    return OverlayEffect::None;
                }
                PairingAnswer::Pin(pin.to_owned())
            }
            (true, _) => PairingAnswer::Accept,
        };
        // Checked against the open question rather than trusted: an answer of the wrong shape
        // means it was routed to the wrong question, and sending it anyway would confirm a
        // pairing whose code nobody saw.
        if !self.pairing.accepts(&answer) {
            return OverlayEffect::None;
        }
        if let Some(call) = self.pending_call.take() {
            call.answer(&answer);
        }
        let answered = self.pairing.resolve(PairingEnd::Answered);
        // Accepting is also a decision about next time: a device the user just agreed to should
        // not ask the same question the next time it comes into range.
        if let (true, Some(bus), Some((request, _))) = (accept, self.bus.as_ref(), answered) {
            bluetooth::trust(bus, &request.device);
        }
        self.typed.clear();
        // Accepting starts the rest of the pairing, so the device list is re-read: what was
        // "pair" a moment ago is about to become "connect".
        self.refresh()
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
            KeyInput::Action(KeyAction::Paste) => self.request_paste(),
            KeyInput::Action(action) => {
                let Some(action) = edit_action(*action) else {
                    return OverlayEffect::None;
                };
                let changed = self.typed.apply(action);
                self.redraw_if(changed)
            }
            KeyInput::Text(text) | KeyInput::ComposedText(text) => self.insert_capped(text, 0),
        }
    }

    /// Sends the typed password to NetworkManager, or tells it the user declined.
    ///
    /// An empty password is not sent. NetworkManager would take it, fail to associate, and ask
    /// again — which reads as the shell losing the keystrokes rather than as the network refusing
    /// an empty key.
    fn answer_secret(&mut self, accept: bool) -> OverlayEffect {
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
        self.typed.clear();
        self.refresh()
    }

    /// Creates the profile for the network being joined, or abandons it.
    ///
    /// Both fields are required. A name with no secret authenticates nobody, and a secret with no
    /// name has nothing to authenticate — NetworkManager would take either, fail, and leave the
    /// user with a profile that does not work and no reason on screen.
    fn answer_enterprise(&mut self, accept: bool) -> OverlayEffect {
        let Some(ssid) = self.joining.take() else {
            return OverlayEffect::None;
        };
        if accept {
            if self.identity.text().is_empty() || self.typed.text().is_empty() {
                self.joining = Some(ssid);
                return OverlayEffect::None;
            }
            wifi::join_enterprise(&ssid, self.identity.text(), self.typed.text());
        }
        // Cleared the moment they leave, so neither sits in this process waiting for the panel
        // to be closed.
        self.identity.clear();
        self.typed.clear();
        self.typing_password = false;
        self.refresh()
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
            KeyInput::Action(KeyAction::Paste) => self.request_paste(),
            KeyInput::Action(action) => {
                let Some(action) = edit_action(*action) else {
                    return OverlayEffect::None;
                };
                let changed = self.typed_field().apply(action);
                self.redraw_if(changed)
            }
            KeyInput::Text(text) | KeyInput::ComposedText(text) => self.insert_capped(text, 0),
        }
    }

    /// Whichever field the keys are going into.
    ///
    /// The account form has two; every other question has one, and there `typing_password` is
    /// never set — so the same accessor serves all three.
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
                    // One question at a time, and a pairing question outranks this one: it has a
                    // device counting down on the other side, while a network waits patiently.
                    if self.pending_secret.is_some() || self.pairing.pending().is_some() {
                        pending.abandon();
                    } else {
                        self.typed.clear();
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
                        self.typed.clear();
                    }
                }
            }
        }
        self.rebuild();
        OverlayEffect::Redraw
    }

    /// Takes whatever the agent collected while this cycle was dispatching.
    fn drain_agent(&mut self) -> OverlayEffect {
        let Some(agent) = self.agent.as_ref() else {
            return OverlayEffect::None;
        };
        let events = agent.drain();
        if events.is_empty() {
            return OverlayEffect::None;
        }
        for event in events {
            match event {
                AgentEvent::Ask(call) => {
                    // Refused rather than replaced when one is already open: BlueZ reads a refusal
                    // as "this agent is busy" and can fall back, while replacing would leave the
                    // first device waiting on an answer nobody is going to give.
                    if self.pairing.ask(call.request.clone()) {
                        self.typed.clear();
                        self.pending_call = Some(call);
                    } else {
                        call.abandon();
                    }
                }
                // `Cancel` names no device — the interface does not carry one — so it can only
                // mean whatever is open. A cancel arriving late, for a question already answered
                // while another device asked in between, would close the newer one. Nothing in
                // the protocol distinguishes the two.
                AgentEvent::Cancel | AgentEvent::Released => {
                    if let Some(call) = self.pending_call.take() {
                        call.abandon();
                    }
                    self.pairing.resolve(PairingEnd::Cancelled);
                    self.typed.clear();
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
        // Dispatching is what runs the agent's callback, so its mailbox is drained immediately
        // after rather than on the next cycle: a question the user cannot see yet is a device
        // waiting for no reason.
        let paired = self.drain_agent();
        let secrets = self.drain_secrets();
        // Either draining may have changed the panel, so the stronger of the two answers wins.
        if matches!(paired, OverlayEffect::Redraw) {
            paired
        } else {
            secrets
        }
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
        let cap = if self.pairing.pending().is_some() {
            MAX_TYPED
        } else {
            0
        };
        self.insert_capped(&line, cap)
    }

    fn prepare_sources(&mut self) -> FeatureSources {
        let mut sources = self.prepare_bus();
        self.audio_source = self.audio_events.as_ref().map(|events| {
            let index = sources.fds.len();
            sources
                .fds
                .push((events.fd(), crate::platform::timer::POLLIN));
            index
        });
        // Whichever comes first: the bus has its own deadlines, and so does this panel. Taking
        // the later of the two would let one of them run late for the length of the other.
        let due = self.until_due(Instant::now());
        sources.timeout = Some(sources.timeout.map_or(due, |bus| bus.min(due)));
        sources
    }

    /// The panel's whole reconciliation, in one place: what the bus delivered, what the audio
    /// subscription said moved, and whatever fell due while this cycle was waiting.
    fn sources_ready(&mut self, revents: &[i16]) -> OverlayEffect {
        let bus = self.dispatch_bus(revents);
        let audio = match self.audio_source {
            Some(index) if revents.get(index).is_some_and(|ready| *ready != 0) => {
                self.drain_audio()
            }
            _ => OverlayEffect::None,
        };
        let polled = self.reconcile();
        // The strongest answer wins: three sources looked at, and any one of them having moved
        // the panel is a reason to draw it.
        for effect in [bus, audio, polled] {
            if matches!(effect, OverlayEffect::Redraw) {
                return effect;
            }
        }
        OverlayEffect::None
    }

    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Layout::centered(width, height, &self.rows, self.scroll).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        self.hovered.map(|_| PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            // A key goes to the open question first, when there is one. Closing the panel out
            // from under a device that is waiting would leave it waiting until it gives up.
            SessionInputEvent::Key { ref input, .. } if self.pairing.pending().is_some() => {
                self.type_into_prompt(input)
            }
            SessionInputEvent::Key { ref input, .. } if self.pending_secret.is_some() => {
                self.type_into_secret(input)
            }
            SessionInputEvent::Key { ref input, .. } if self.joining.is_some() => {
                self.type_into_enterprise(input)
            }
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            } => OverlayEffect::Dismiss,
            SessionInputEvent::PointerPressed { x, y, .. } => self.press(x as f32, y as f32),
            SessionInputEvent::PointerMoved { x, y } => {
                // A held press on a track keeps setting it, so a drag behaves like a slider
                // rather than like a series of separate clicks.
                if let Some(index) = self.dragging {
                    let percent = self.layout().percent_at(&self.rows, index, x as f32);
                    return self.slide_to(index, percent);
                }
                let hovered = self.layout().target_at(x as f32, y as f32, &self.rows);
                if std::mem::replace(&mut self.hovered, hovered) == hovered {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            SessionInputEvent::PointerReleased { .. } => {
                if self.dragging.take().is_some() {
                    self.release_draft();
                }
                OverlayEffect::None
            }
            SessionInputEvent::PointerScrolled { rows } if rows != 0 => {
                let next = self
                    .scroll
                    .saturating_add_signed(rows.signum() as isize)
                    .min(Layout::max_scroll(&self.rows));
                if next == self.scroll {
                    return OverlayEffect::None;
                }
                self.scroll = next;
                OverlayEffect::Redraw
            }
            SessionInputEvent::PointerLeft => {
                // The pointer leaving mid-drag is not a choice, so nothing new is sent. What the
                // panel goes back to showing is the last value that actually went out, which is
                // what the machine is doing.
                let dragged = self.dragging.take().is_some();
                if dragged {
                    self.cancel_draft();
                }
                let changed = dragged && self.rebuilt_changed();
                if self.hovered.take().is_none() && !changed {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, _caret_visible: bool) -> OverlayScene {
        scene::compose(scene::View {
            controls: &self.rows,
            open: self.open_section,
            hovered: self.hovered,
            avatar: self.services.avatar.as_deref(),
            name: self.services.name.as_deref(),
            uptime: self.uptime.as_deref(),
            theme: &self.theme,
            scroll: self.scroll,
            width,
            height,
        })
    }
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    OverlaySession::with_control(ControlCenterFeature::default(), control).run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::pairing::PairingRequest;
    use crate::features::controlcenter::model::{ControlId, ControlKind};
    use crate::platform::audio::Endpoint;
    use crate::platform::system_services::{BluetoothState, PowerProfile};
    use crate::platform::wifi::Network;

    /// A field already holding `text`, as a user who typed it would leave it.
    fn field(text: &str) -> TextInput {
        let mut input = TextInput::default();
        input.insert(text);
        input
    }

    /// A feature with a known state and no bus, so nothing here can reach a real daemon.
    pub(super) fn fixture() -> ControlCenterFeature {
        let mut feature = ControlCenterFeature {
            scroll: 0,
            uptime: None,
            draft: None,
            // No subscription and no deadline that will ever come due: a unit test must not
            // spawn a PulseAudio client, and nothing here is measuring real time.
            audio_events: None,
            audio_source: None,
            bus_sources: 0,
            next_network: Instant::now() + Duration::from_secs(3_600),
            next_uptime: Instant::now() + Duration::from_secs(3_600),
            joining: None,
            identity: TextInput::default(),
            typing_password: false,
            pending_clipboard: None,
            bus: None,
            context: None,
            plan: None,
            agent: None,
            pairing: PairingState::default(),
            pending_call: None,
            typed: TextInput::default(),
            secret_agent: None,
            pending_secret: None,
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
                avatar: None,
                name: None,
            },
            outputs: Vec::new(),
            inputs: Vec::new(),
            streams: Vec::new(),
            networks: Vec::new(),
            bluetooth_devices: Vec::new(),
            adapters: Vec::new(),
            bluetooth_adapter: None,
            wired_profiles: Vec::new(),
            open_section: None,
            rows: Vec::new(),
            hovered: None,
            dragging: None,
            theme: Theme::DEFAULT,
            width: 1920,
            height: 1080,
        };
        // Registered after the first read, so a question that arrives immediately finds a panel
        // whose rows already exist to be drawn beside.
        feature.agent = feature.bus.as_ref().and_then(BluetoothAgent::register);
        feature.secret_agent = feature.bus.as_ref().and_then(SecretAgent::register);
        feature.rebuild();
        feature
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
                super::super::model::ControlId::Wireless,
                super::super::model::ControlId::Bluetooth,
                super::super::model::ControlId::PowerProfile,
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
    fn a_press_outside_every_control_is_inert() {
        let mut feature = fixture();

        assert_eq!(feature.press(0.0, 0.0), OverlayEffect::None);
        assert!(feature.dragging.is_none());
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
    fn a_hundred_movements_do_not_become_a_hundred_writes() {
        let mut feature = fixture();
        let row = slider_row(&feature);

        // Every position shows at once — that is what dragging something means — but the machine
        // is told at most once per interval. Without this, each of these was a process spawned
        // and a full re-read of every audio endpoint and network property behind it.
        for percent in 1..=100_u8 {
            feature.slide_to(row, percent);
        }

        assert_eq!(drafted(&feature), Some(100));
        assert_eq!(feature.draft.and_then(|draft| draft.sent), Some(1));
        // And what the panel draws is the value under the hand, not the one that went out.
        assert!(matches!(
            feature.rows[row].kind,
            ControlKind::Slider { value: 100, .. }
        ));
    }

    #[test]
    fn letting_go_always_sends_the_value_it_was_let_go_at() {
        let mut feature = fixture();
        let row = slider_row(&feature);
        feature.dragging = Some(row);
        feature.slide_to(row, 10);
        feature.slide_to(row, 90);
        // Throttled: 90 has not gone out.
        assert_eq!(feature.draft.and_then(|draft| draft.sent), Some(10));

        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            time_millis: 0,
            x: 0,
            y: 0,
        });

        // The last thing the user did is the one value that must not be dropped; everything
        // before it was a position on the way there.
        assert_eq!(feature.draft.and_then(|draft| draft.sent), Some(90));
        assert!(feature.draft.and_then(|draft| draft.settles_at).is_some());
        assert!(feature.dragging.is_none());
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

    fn asking(feature: &mut ControlCenterFeature, prompt: PairingPrompt) {
        assert!(feature.pairing.ask(PairingRequest {
            device: "/org/bluez/hci0/dev_11_22_33_44_55_66".into(),
            prompt,
        }));
        feature.rebuild();
    }

    #[test]
    fn an_open_question_is_the_first_thing_the_panel_shows() {
        // Above every reading, because it is the only row with a device waiting on it.
        let mut feature = fixture();
        let without = feature.rows.len();

        asking(&mut feature, PairingPrompt::Confirm { passkey: 42 });

        assert_eq!(feature.rows.len(), without + 1);
        assert_eq!(feature.rows[0].id, ControlId::Pairing);
        assert!(matches!(feature.rows[0].kind, ControlKind::Prompt { .. }));
    }

    #[test]
    fn a_confirmation_code_is_shown_with_its_leading_zeros() {
        // The other device shows six digits. Dropping a leading zero would have the user compare
        // two codes that differ only in the part this shell decided not to draw.
        let mut feature = fixture();

        asking(&mut feature, PairingPrompt::Confirm { passkey: 42 });

        let ControlKind::Prompt { detail, .. } = &feature.rows[0].kind else {
            panic!("a pairing question must draw as a prompt");
        };
        assert_eq!(detail.as_deref(), Some("000042"));
    }

    #[test]
    fn a_pin_is_shown_exactly_as_bluez_sent_it() {
        // A PIN is a string: it can have leading zeros and nothing says it is decimal.
        let mut feature = fixture();

        asking(
            &mut feature,
            PairingPrompt::DisplayPin { pin: "0000".into() },
        );

        let ControlKind::Prompt { detail, .. } = &feature.rows[0].kind else {
            panic!("a pairing question must draw as a prompt");
        };
        assert_eq!(detail.as_deref(), Some("0000"));
    }

    #[test]
    fn a_passkey_that_bluez_would_not_take_leaves_the_question_open() {
        // Refused rather than sent, and refused rather than rejected: the user gets to correct a
        // typo, which a rejection would not allow.
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::RequestPasskey);
        feature.typed = field("12x");

        let effect = feature.answer_pairing(true);

        assert!(matches!(effect, OverlayEffect::None));
        assert!(feature.pairing.pending().is_some());
    }

    #[test]
    fn an_empty_field_is_not_an_answer() {
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::RequestPin);

        assert!(matches!(feature.answer_pairing(true), OverlayEffect::None));
        assert!(feature.pairing.pending().is_some());
    }

    #[test]
    fn rejecting_closes_the_question_however_it_was_asked() {
        // Every prompt takes a rejection, including the ones that need a value to accept.
        for prompt in [
            PairingPrompt::Confirm { passkey: 1 },
            PairingPrompt::RequestPasskey,
            PairingPrompt::RequestPin,
            PairingPrompt::Authorize,
        ] {
            let mut feature = fixture();
            asking(&mut feature, prompt);

            feature.answer_pairing(false);

            assert!(feature.pairing.pending().is_none());
        }
    }

    #[test]
    fn escape_answers_the_question_instead_of_closing_the_panel() {
        // A panel dismissed over an open question leaves a device waiting until it gives up.
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::Authorize);

        let effect = feature.handle_input(SessionInputEvent::Key {
            input: KeyInput::Action(KeyAction::Dismiss),
            serial: 0,
            reset_caret: false,
        });

        assert!(!matches!(effect, OverlayEffect::Dismiss));
        assert!(feature.pairing.pending().is_none());
    }

    #[test]
    fn typing_only_reaches_a_question_that_asked_for_something() {
        // A confirmation shows a code the user compares; keys are not part of answering it, and
        // one that changed a field nobody can see would be worse than one that does nothing.
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::Confirm { passkey: 1 });

        feature.handle_input(SessionInputEvent::Key {
            input: KeyInput::Text("7".into()),
            serial: 0,
            reset_caret: false,
        });

        assert!(feature.typed.text().is_empty());
    }

    #[test]
    fn a_typed_code_stops_at_the_longest_one_that_can_be_sent() {
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::RequestPin);

        for _ in 0..MAX_TYPED + 8 {
            feature.handle_input(SessionInputEvent::Key {
                input: KeyInput::Text("9".into()),
                serial: 0,
                reset_caret: false,
            });
        }

        assert_eq!(feature.typed.text().chars().count(), MAX_TYPED);
    }

    #[test]
    fn a_wireless_passphrase_is_masked_by_the_question_being_open() {
        // Three paths open a question and only one of them used to set the mask. Deriving it
        // from the open question is what stops the next one forgetting.
        let mut feature = fixture();
        feature.joining = Some("Campus".into());
        feature.typed = field("hunter2");

        feature.rebuild();

        assert!(!shown(&feature.typed, false).contains("hunter2"));
    }

    #[test]
    fn a_pairing_code_is_not_masked_by_the_same_rule() {
        // It exists to be compared against another screen, and hiding it would hide exactly what
        // the question asks about.
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::RequestPasskey);
        feature.typed = field("123456");

        feature.rebuild();

        assert_eq!(shown(&feature.typed, false), "123456");
    }

    #[test]
    fn a_secret_is_never_drawn_as_itself() {
        // A pairing code exists to be read off the screen and compared. A password does not, and
        // the panel is open in whatever room the user is in.
        let mut secret = field("hunter2");
        secret.set_password(true);

        let drawn = shown(&secret, false);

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

        assert_eq!(shown(&secret, false).chars().count(), 10);
    }

    #[test]
    fn a_code_the_user_has_to_compare_is_shown_as_itself() {
        // The other device is displaying the same digits. Masking them would hide exactly what
        // the question is asking about.
        assert_eq!(shown(&field("123456"), false), "123456");
    }

    #[test]
    fn the_caret_sits_where_typing_will_land_and_not_always_at_the_end() {
        // In a masked field every mark looks the same, so without this a user pressing left
        // would see nothing happen at all.
        let mut secret = field("abcd");
        secret.set_password(true);
        secret.apply(EditAction::MoveLeft {
            extend: false,
            by_word: false,
        });

        let drawn = shown(&secret, true);

        let caret = drawn.chars().position(|character| character == CARET);
        assert_eq!(caret, Some(3));
        assert_eq!(drawn.chars().count(), 5);
    }

    #[test]
    fn a_field_nobody_is_typing_into_shows_no_caret() {
        // The account form has two, and two carets would say typing lands in both.
        assert!(!shown(&field("student"), false).contains(CARET));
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
    fn a_paste_into_a_pairing_code_still_stops_at_what_can_be_sent() {
        // Past the cap the characters do not reach the radio, and a field that kept them would
        // show a code that is not the one being sent.
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::RequestPin);

        feature.clipboard_completed(OverlayClipboardCompletion::Read(Some("9".repeat(40))));

        assert_eq!(feature.typed.text().chars().count(), MAX_TYPED);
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
        // shell losing the keystrokes rather than as the network refusing an empty key.
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::RequestPin);
        feature.typed.clear();

        assert!(matches!(feature.answer_pairing(true), OverlayEffect::None));
    }

    #[test]
    fn a_password_leaves_the_process_the_moment_the_question_closes() {
        // Nothing here should be holding one until the panel happens to be closed.
        let mut feature = fixture();
        asking(&mut feature, PairingPrompt::RequestPin);
        feature.typed = field("hunter2");

        feature.answer_pairing(false);

        assert!(feature.typed.text().is_empty());
    }

    /// A panel with a network in range, which is what gives the wireless row a list to hide.
    fn with_a_network() -> ControlCenterFeature {
        let mut feature = fixture();
        feature.networks = vec![Network {
            enterprise: false,
            ssid: "Home".into(),
            strength: 70,
            secured: true,
            active: false,
        }];
        feature.rebuild();
        feature
    }

    /// Presses the control that opens whichever row heads `section`.
    fn press_section(feature: &mut ControlCenterFeature, section: Section) {
        let index = feature
            .rows
            .iter()
            .position(|row| row.section == Some(section))
            .expect("the row heading this section is showing");
        // A card opens from its body; every other heading has an arrow. Whichever this row is,
        // the test presses the thing a person would.
        let opener = feature
            .layout()
            .chevron(&feature.rows, index)
            .unwrap_or_else(|| feature.layout().card_body(&feature.rows, index));
        feature.press(
            opener.x + opener.width * 0.5,
            opener.y + opener.height * 0.5,
        );
    }

    #[test]
    fn opening_a_section_shows_its_list_and_closing_it_hides_it_again() {
        let mut feature = with_a_network();
        let closed = feature.rows.len();
        assert!(
            !feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::WifiNetworks)
        );

        press_section(&mut feature, Section::Wifi);

        assert_eq!(feature.open_section, Some(Section::Wifi));
        assert!(
            feature
                .rows
                .iter()
                .any(|row| row.id == ControlId::WifiNetworks)
        );

        press_section(&mut feature, Section::Wifi);

        assert!(feature.open_section.is_none());
        assert_eq!(feature.rows.len(), closed);
    }

    #[test]
    fn opening_a_section_closes_whichever_was_open() {
        // Two long lists at once is the panel this exists to prevent.
        let mut feature = with_a_network();
        feature.bluetooth_devices = vec![BluetoothDevice {
            path: "/org/bluez/hci0/dev_11_22_33_44_55_66".into(),
            name: "Headphones".into(),
            paired: true,
            connected: false,
        }];
        feature.rebuild();

        press_section(&mut feature, Section::Wifi);
        press_section(&mut feature, Section::Bluetooth);

        assert_eq!(feature.open_section, Some(Section::Bluetooth));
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
        assert_eq!(feature.open_section, Some(Section::Wifi));
        press_section(&mut feature, Section::Wifi);
        assert_eq!(feature.open_section, None);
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
