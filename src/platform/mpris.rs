//! MPRIS 2.2. The session loop listens; only the worker waits for players or decodes covers.

use super::gvariant::Variant;
use super::icon;
use super::system_bus::{Call, Property, SystemBus};
use super::wake::WakeChannel;
use crate::features::media::{Button, Controls, NowPlaying, Repeat, Selection};
use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::fs;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const MAX_PLAYERS: usize = 12;
const SHUTDOWN_WAIT: Duration = Duration::from_millis(250);
const BROKER: Call<'static> = Call {
    service: "org.freedesktop.DBus",
    path: "/org/freedesktop/DBus",
    interface: "org.freedesktop.DBus",
    method: "ListNames",
};

/// One batch per worker turn. A membership change supersedes individual signals.
#[derive(Default)]
pub(crate) struct Changes {
    pub discover: bool,
    owners: Vec<String>,
}

impl Changes {
    pub fn pending(&self) -> bool {
        self.discover || !self.owners.is_empty()
    }

    fn mark(&mut self, owner: &str) {
        if self.discover || self.owners.iter().any(|s| s == owner) {
            return;
        }
        if self.owners.len() == MAX_PLAYERS {
            self.discover = true;
        } else {
            self.owners.push(owner.to_owned());
        }
    }

    fn needs_discovery(&self, known: &[Player]) -> bool {
        // A previously stopped player isn't in our active list. Its first
        // signal must go through name resolution, not an unverified sender.
        self.discover
            || self
                .owners
                .iter()
                .any(|owner| !known.iter().any(|p| p.owner == *owner))
    }
}

// Player volume isn't the audio device volume. Never drop a mixed update
// or an invalidation, even when Volume is the only explicit value.
fn volume_only(args: &Variant) -> bool {
    args.is("(sa{sv}as)")
        && args.child(2).is_some_and(|keys| keys.count() == 0)
        && args
            .child(1)
            .is_some_and(|values| values.count() == 1 && values.lookup("Volume").is_some())
}

unsafe extern "C" fn names_changed(
    _: *mut c_void,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
    _: *mut c_void,
    data: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: watch registers a boxed RefCell<Changes> on the resident's context; the
    // bus unsubscribes on that thread before the box is dropped.
    if let Ok(mut changes) = unsafe { &*data.cast::<RefCell<Changes>>() }.try_borrow_mut() {
        changes.discover = true;
    }
}

unsafe extern "C" fn player_changed(
    _: *mut c_void,
    sender: *const c_char,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
    args: *mut c_void,
    data: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: watch registers a boxed RefCell<Changes> on the resident's context; the
    // bus unsubscribes on that thread before the box is dropped.
    let Ok(mut changes) = unsafe { &*data.cast::<RefCell<Changes>>() }.try_borrow_mut() else {
        return;
    };
    // SAFETY: GDBus lends the arguments and NUL-terminated sender for this call.
    if changes.discover
        || unsafe { Variant::borrowed(args) }
            .as_ref()
            .is_some_and(volume_only)
    {
        return;
    }
    if !sender.is_null()
        // SAFETY: checked non-null; the sender is borrowed only for this call.
        && let Ok(owner) = unsafe { CStr::from_ptr(sender) }.to_str()
        && owner.len() <= 255
    {
        changes.mark(owner);
    } else {
        changes.discover = true;
    }
}

/// # Safety
/// The cell must stay at a stable address until the bus unsubscribes. Its
/// owner must not borrow it during dispatch on the thread-default context.
pub(crate) unsafe fn watch(bus: &mut SystemBus, changes: &RefCell<Changes>) {
    let data = ptr::from_ref(changes).cast_mut().cast::<c_void>();
    // SAFETY: both callbacks run serially in the owner's context and borrow the
    // same RefCell<Changes> via shared pointer. The box stays put when the
    // resident takes its contents to submit a batch.
    unsafe {
        bus.watch_names_with(c"org.mpris.MediaPlayer2", names_changed, data);
        for interface in [PROPERTIES, PLAYER] {
            bus.watch_interface_with(interface, Some(PATH), player_changed, data);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Command {
    pub generation: u64,
    pub button: Button,
    pub fraction: f64,
}

#[derive(Clone)]
struct Player {
    owner: String,
    track: Option<String>,
    artwork: Option<String>,
    art_stamp: Option<(u64, SystemTime)>,
    state: NowPlaying,
}

fn label(value: Option<Variant>) -> String {
    value
        .and_then(|v| v.as_string_within(2048))
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

fn artists(value: Option<Variant>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if value.is("s") {
        return label(Some(value));
    }
    if !value.is("as") {
        return String::new();
    }
    let joined = (0..value.count().min(16))
        .filter_map(|i| {
            let part = label(value.child(i));
            (!part.is_empty()).then_some(part)
        })
        .collect::<Vec<_>>()
        .join(", ");
    joined.chars().take(160).collect()
}

fn signed_micros(value: Variant) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|v| i64::try_from(v).ok()))
}

fn art_file_stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() {
        return None;
    }
    Some((metadata.len(), metadata.modified().ok()?))
}

fn decode(owner: String, source: String, props: &Variant) -> Option<Player> {
    decode_with_position(owner, source, props, None)
}

fn decode_with_position(
    owner: String,
    source: String,
    props: &Variant,
    fallback_position: Option<i64>,
) -> Option<Player> {
    if !props.is("a{sv}") || props.count() > 128 {
        return None;
    }
    let status = props.lookup("PlaybackStatus")?.as_string_within(16)?;
    let playing = match status.as_str() {
        "Playing" => true,
        "Paused" => false,
        _ => return None,
    };
    let meta = props
        .lookup("Metadata")
        .filter(|v| v.is("a{sv}") && v.count() <= 128)?;
    let title = label(meta.lookup("xesam:title"));
    let album = label(meta.lookup("xesam:album"));
    let artist = artists(meta.lookup("xesam:artist"));
    let track = meta
        .lookup("mpris:trackid")
        .filter(|v| v.is("o"))
        .and_then(|v| v.as_string_within(1024))
        .filter(|s| s != "/org/mpris/MediaPlayer2/TrackList/NoTrack");
    let artwork = meta
        .lookup("mpris:artUrl")
        .and_then(|v| v.as_string_within(4096));
    let length = meta
        .lookup("mpris:length")
        .and_then(signed_micros)
        .filter(|v| (1..=604_800_000_000).contains(v))
        .unwrap_or(0) as f64
        / 1e6;
    let position = props
        .lookup("Position")
        .and_then(signed_micros)
        .or(fallback_position)
        .filter(|&v| v >= 0 && length > 0.0)
        .map(|v| (v as f64 / 1e6).min(length));
    let rate = props
        .lookup("Rate")
        .and_then(|v| v.as_double())
        .filter(|v| v.is_finite() && v.abs() <= 100.0)
        .unwrap_or(1.0);
    let mut controls = Controls {
        playing,
        shuffle: props.lookup("Shuffle").and_then(|v| v.as_bool()),
        repeat: match label(props.lookup("LoopStatus")).as_str() {
            "None" => Some(Repeat::Off),
            "Track" => Some(Repeat::Track),
            "Playlist" => Some(Repeat::Playlist),
            _ => None,
        },
        ..Controls::default()
    };
    let can = |key| props.lookup(key).and_then(|v| v.as_bool()) == Some(true);
    if can("CanControl") {
        for (button, allowed) in [
            (Button::Previous, can("CanGoPrevious")),
            (Button::Next, can("CanGoNext")),
            (
                Button::PlayPause,
                can(if playing { "CanPause" } else { "CanPlay" }),
            ),
            (Button::Shuffle, controls.shuffle.is_some()),
            (Button::Repeat, controls.repeat.is_some()),
            (
                Button::Seek,
                can("CanSeek") && track.is_some() && position.is_some(),
            ),
        ] {
            if allowed {
                controls.enable(button);
            }
        }
    }
    let state = NowPlaying {
        generation: 0,
        title: if title.is_empty() {
            source.clone()
        } else {
            title
        },
        artist,
        album,
        source,
        controls,
        art: None,
        position,
        length,
        rate,
        sampled: Instant::now(),
    };
    Some(Player {
        owner,
        track,
        artwork,
        art_stamp: None,
        state,
    })
}

fn read_player(bus: &SystemBus, owner: String, source: String) -> Option<Player> {
    let props = bus
        .call_reply(
            Call {
                service: &owner,
                path: PATH,
                interface: PROPERTIES,
                method: "GetAll",
            },
            SystemBus::string_argument(PLAYER),
        )?
        .child(0)?;
    let player = decode(owner.clone(), source.clone(), &props)?;
    if player.state.position.is_some() || player.state.length <= 0.0 {
        return Some(player);
    }
    // Some players omit Position from GetAll while answering Properties.Get.
    let fallback = bus.i64(Property {
        service: &owner,
        path: PATH,
        interface: PLAYER,
        name: "Position",
    });
    if fallback.is_none() {
        return Some(player);
    }
    decode_with_position(owner, source, &props, fallback)
}

fn players(bus: &SystemBus, stopped: &AtomicBool) -> Vec<Player> {
    let Some(names) = bus
        .call_reply(BROKER, ptr::null_mut())
        .and_then(|v| v.child(0))
    else {
        return Vec::new();
    };
    let mut names: Vec<_> = (0..names.count().min(4096))
        .filter_map(|i| names.child(i)?.as_string_within(255))
        .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
        .collect();
    names.sort_unstable();
    names.truncate(MAX_PLAYERS);
    names
        .into_iter()
        .take_while(|_| !stopped.load(Ordering::Acquire))
        .filter_map(|name| {
            // Address the unique owner so an action cannot launch or control a replacement.
            let owner = bus
                .call_reply(
                    Call {
                        method: "GetNameOwner",
                        ..BROKER
                    },
                    SystemBus::string_argument(&name),
                )?
                .child(0)?
                .as_string_within(255)?;
            let source = name
                .strip_prefix(ROOT)?
                .trim_start_matches('.')
                .split('.')
                .next()?
                .to_owned();
            read_player(bus, owner, source)
        })
        .collect()
}

impl Player {
    fn act(&self, command: Command, bus: &SystemBus) -> bool {
        let state = &self.state;
        let property = |name| Property {
            service: &self.owner,
            path: PATH,
            interface: PLAYER,
            name,
        };
        let mut args = ptr::null_mut();
        let method = match command.button {
            Button::Previous => "Previous",
            Button::Next => "Next",
            Button::PlayPause => {
                if state.controls.playing {
                    "Pause"
                } else {
                    "Play"
                }
            }
            Button::Shuffle => {
                return bus.set_bool(property("Shuffle"), state.controls.shuffle != Some(true));
            }
            Button::Repeat => {
                return bus.set_string(
                    property("LoopStatus"),
                    match state.controls.repeat {
                        Some(Repeat::Off) => "Playlist",
                        Some(Repeat::Playlist) => "Track",
                        _ => "None",
                    },
                );
            }
            Button::Seek => {
                let Some(path) = &self.track else {
                    return false;
                };
                let micros = (state.length * command.fraction.clamp(0.0, 1.0) * 1e6) as i64;
                let Some(position) = SystemBus::position_argument(path, micros) else {
                    return false;
                };
                args = position;
                "SetPosition"
            }
            Button::Player => return false,
        };
        bus.call(
            Call {
                service: &self.owner,
                path: PATH,
                interface: PLAYER,
                method,
            },
            args,
        )
    }
}

fn local_art(url: &str) -> Option<PathBuf> {
    let encoded = url
        .strip_prefix("file://localhost")
        .or_else(|| url.strip_prefix("file://"))?;
    if !encoded.starts_with('/') || encoded.contains(['?', '#']) {
        return None;
    }
    let mut bytes = Vec::new();
    let mut input = encoded.bytes();
    while let Some(b) = input.next() {
        bytes.push(if b == b'%' {
            let mut digit = || char::from(input.next()?).to_digit(16);
            (digit()? * 16 + digit()?) as u8
        } else {
            b
        });
    }
    if bytes.contains(&0) {
        return None;
    }
    let path = PathBuf::from(String::from_utf8(bytes).ok()?);
    // Admit only safe user cache directories, Flatpak app cache/mpris subtrees,
    // and Firefox's dedicated firefox-mpris PNG directory — never arbitrary dotfiles.
    let mut parts = path.components();
    while let Some(part) = parts.next() {
        let name = part.as_os_str().to_str()?;
        if matches!(name, ".cache" | ".local") || !name.starts_with('.') {
            continue;
        }
        if name == ".var" {
            let mut rest = parts.as_path().components();
            let app = rest.next()?.as_os_str().to_str()?;
            let app_id = rest.next()?.as_os_str().to_str()?;
            let child = rest.next()?.as_os_str().to_str()?;
            if app == "app"
                && !app_id.starts_with('.')
                && matches!(
                    child,
                    "cache" | ".cache" | ".local" | ".mozilla" | ".config"
                )
            {
                continue;
            }
            return None;
        }
        let directory = parts.as_path().parent()?.to_str()?;
        if path.extension().is_some_and(|ext| ext == "png")
            && matches!(
                (name, directory),
                (".config", "mozilla/firefox/firefox-mpris")
                    | (".mozilla", "firefox/firefox-mpris")
            )
        {
            continue;
        }
        return None;
    }
    if ["/proc", "/sys", "/dev"]
        .iter()
        .any(|root| path.starts_with(root))
    {
        return None;
    }
    Some(path)
}

#[derive(Default)]
struct Service {
    selection: Selection,
    // Last advertised metadata only. Decoded pixels belong to `current` alone.
    players: Vec<Player>,
    current: Option<Player>,
    generation: u64,
}

impl Service {
    fn refresh(&mut self, bus: &SystemBus, changes: &Changes, stopped: &AtomicBool) {
        if changes.needs_discovery(&self.players) {
            self.players = players(bus, stopped);
            return;
        }
        self.players.retain_mut(|player| {
            if !changes.owners.contains(&player.owner) || stopped.load(Ordering::Acquire) {
                return true;
            }
            let Some(next) = read_player(bus, player.owner.clone(), player.state.source.clone())
            else {
                return false;
            };
            *player = next;
            true
        });
    }

    fn update(
        &mut self,
        bus: &SystemBus,
        command: Option<Command>,
        mut changes: Changes,
        stopped: &AtomicBool,
    ) -> Option<NowPlaying> {
        let mut cycle = false;
        if let Some(cmd) = command
            && let Some(player) = &self.current
            && cmd.generation == player.state.generation
            && player.state.controls.allows(cmd.button)
        {
            cycle = cmd.button == Button::Player;
            if !cycle {
                if !player.act(cmd, bus) {
                    super::log::line(super::log::Level::Debug, "media", "player declined control");
                }
                // Some players acknowledge a command without emitting a signal.
                changes.mark(&player.owner);
            }
        }
        self.refresh(bus, &changes, stopped);
        if stopped.load(Ordering::Acquire) {
            return None;
        }
        let names: Vec<_> = self
            .players
            .iter()
            .map(|p| (p.owner.as_str(), p.state.controls.playing))
            .collect();
        let selected = self.selection.select(&names, cycle);
        let previous = self.current.take();
        let mut player = self.players[selected?].clone();
        if self.players.len() > 1 {
            player.state.controls.enable(Button::Player);
        }
        let art_path = player.artwork.as_deref().and_then(local_art);
        let art_stamp = art_path.as_deref().and_then(art_file_stamp);
        player.art_stamp = art_stamp;
        let same = previous.as_ref().filter(|old| {
            old.owner == player.owner
                && old.track == player.track
                && old.state.title == player.state.title
                && old.artwork == player.artwork
                && old.art_stamp == art_stamp
        });
        if let Some(old) = same {
            player.state.art = old.state.art.clone();
            player.state.source.clone_from(&old.state.source);
        } else {
            self.generation = self.generation.wrapping_add(1);
            if let Some(name) = bus
                .string_within(
                    Property {
                        service: &player.owner,
                        path: PATH,
                        interface: ROOT,
                        name: "Identity",
                    },
                    128,
                )
                .filter(|name| !name.is_empty() && !name.contains(char::is_control))
            {
                player.state.source = name;
            }
            player.state.art = art_path
                .as_deref()
                .and_then(icon::cover_preview)
                .map(Arc::new);
        }
        player.state.generation = self.generation;
        let result = player.state.clone();
        self.current = Some(player);
        Some(result)
    }
}

/// One read at a time. Signals during a read leave one bounded batch.
pub(crate) struct Worker {
    tx: Option<mpsc::SyncSender<(Option<Command>, Changes)>>,
    rx: Option<mpsc::Receiver<Option<NowPlaying>>>,
    wake: Arc<WakeChannel>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    ended: Option<mpsc::Receiver<()>>,
    pub busy: bool,
}

impl Worker {
    pub fn start() -> Option<Self> {
        Self::spawn_with(|requests, results, wake, stop| {
            let mut service = Service::default();
            let mut bus: Option<SystemBus> = None;
            while let Ok((command, mut changes)) = requests.recv() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if bus.as_ref().is_none_or(SystemBus::is_closed) {
                    bus = SystemBus::connect_session_private();
                    service.current = None;
                    service.players.clear();
                    service.selection = Selection::default();
                    changes.discover = true;
                }
                let result = bus
                    .as_ref()
                    .and_then(|b| service.update(b, command, changes, &stop));
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if results.try_send(result).is_err() {
                    break;
                }
                wake.signal();
            }
        })
    }

    fn spawn_with(
        body: impl FnOnce(
            mpsc::Receiver<(Option<Command>, Changes)>,
            mpsc::SyncSender<Option<NowPlaying>>,
            Arc<WakeChannel>,
            Arc<AtomicBool>,
        ) + Send
        + 'static,
    ) -> Option<Self> {
        let wake = Arc::new(WakeChannel::new().ok()?);
        let signal = wake.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let (tx, requests) = mpsc::sync_channel::<(Option<Command>, Changes)>(1);
        let (results, rx) = mpsc::sync_channel(1);
        let (ended_tx, ended) = mpsc::sync_channel::<()>(0);
        let thread = thread::Builder::new()
            .name("rhyven-media".into())
            .spawn(move || {
                let _ended = ended_tx;
                body(requests, results, signal, stop);
            })
            .ok()?;
        Some(Self {
            tx: Some(tx),
            rx: Some(rx),
            wake,
            stopped,
            thread: Some(thread),
            ended: Some(ended),
            busy: false,
        })
    }

    pub fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    pub fn submit(&mut self, command: Option<Command>, changes: Changes) {
        if !self.busy
            && self
                .tx
                .as_ref()
                .is_some_and(|tx| tx.try_send((command, changes)).is_ok())
        {
            self.busy = true;
        }
    }

    pub fn drain(&mut self) -> Option<Option<NowPlaying>> {
        self.wake.drain();
        let state = self.rx.as_ref()?.try_recv().ok()?;
        self.busy = false;
        Some(state)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.tx = None;
        self.rx = None;
        let Some(thread) = self.thread.take() else {
            return;
        };
        let finished = self.ended.take().is_some_and(|ended| {
            matches!(
                ended.recv_timeout(SHUTDOWN_WAIT),
                Err(RecvTimeoutError::Disconnected)
            )
        });
        if finished {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_standalone_volume_changes_are_ignored() {
        for (args, ignored) in [
            ("('player', {'Volume': <0.5>}, @as [])", true),
            (
                "('player', {'Volume': <0.5>, 'Rate': <1.0>}, @as [])",
                false,
            ),
            ("('player', {'Volume': <0.5>}, ['Metadata'])", false),
            ("('player', @a{sv} {}, ['PlaybackStatus'])", false),
            ("(int64 5000000,)", false),
        ] {
            assert_eq!(
                volume_only(&Variant::parsed(args).unwrap()),
                ignored,
                "{args}"
            );
        }
    }

    #[test]
    fn repeated_signals_share_one_read_but_unknown_owners_require_discovery() {
        let known = [Player {
            owner: ":1.2".into(),
            track: None,
            artwork: None,
            art_stamp: None,
            state: NowPlaying::sample(),
        }];
        let mut changes = Changes::default();
        assert!(!changes.pending());
        for _ in 0..100 {
            changes.mark(":1.2");
        }
        assert_eq!(changes.owners, [":1.2"]);
        assert!(!changes.needs_discovery(&known));
        changes.mark(":1.3");
        assert!(changes.needs_discovery(&known));
        for n in 4..100 {
            changes.mark(&format!(":1.{n}"));
        }
        assert!(changes.discover);
        assert_eq!(changes.owners.len(), MAX_PLAYERS);
    }

    #[test]
    fn reads_typed_properties_and_only_enables_advertised_controls() {
        let props = Variant::parsed(
            r#"{
            'PlaybackStatus': <'Playing'>, 'CanControl': <true>, 'CanPause': <true>,
            'CanSeek': <true>, 'Rate': <1.5>, 'Position': <int64 2000000>,
            'Metadata': <{'xesam:title': <'A\nsong'>, 'xesam:artist': <['Singer']>,
                'mpris:trackid': <objectpath '/track/1'>, 'mpris:length': <int64 9000000>}>
        }"#,
        )
        .unwrap();
        let state = decode(":1.2".into(), "Test".into(), &props).unwrap().state;
        assert_eq!(
            (state.title.as_str(), state.artist.as_str()),
            ("A song", "Singer")
        );
        assert!(state.controls.allows(Button::PlayPause));
        assert!(state.controls.allows(Button::Seek));
        assert!(!state.controls.allows(Button::Next));
        assert_eq!(
            state.elapsed(state.sampled + std::time::Duration::from_secs(2)),
            Some(5.0)
        );
        assert_eq!(
            state.elapsed(state.sampled + std::time::Duration::from_secs(9)),
            Some(9.0)
        );
        assert!(
            decode(
                String::new(),
                String::new(),
                &Variant::parsed("true").unwrap()
            )
            .is_none()
        );
    }

    #[test]
    fn firefox_artwork_is_not_a_general_exception_for_hidden_directories() {
        for directory in [".config/mozilla/firefox", ".mozilla/firefox"] {
            let path = format!("/home/test/{directory}/firefox-mpris/albumArt_01.png");
            assert_eq!(local_art(&format!("file://{path}")), Some(path.into()));
        }
        for path in [
            ".config/other/firefox-mpris/art.png",
            ".config/mozilla/firefox/profile/art.png",
            ".config/mozilla/firefox/firefox-mpris/child/file.png",
            ".config/mozilla/firefox/firefox-mpris/%2e%2e/file.png",
            ".config/mozilla/firefox/firefox-mpris/.hidden.png",
            ".config/mozilla/firefox/firefox-mpris/settings.json",
            ".hidden/.config/mozilla/firefox/firefox-mpris/art.png",
        ] {
            assert_eq!(local_art(&format!("file:///home/test/{path}")), None);
        }
    }

    #[test]
    fn only_local_artwork() {
        assert_eq!(local_art("file:///tmp/a%20b"), Some("/tmp/a b".into()));
        assert_eq!(
            local_art("file://localhost/tmp/a%20b"),
            Some("/tmp/a b".into())
        );
        for uri in [
            "https://example.org/cover",
            "file://host/foo",
            "file://localhostfoo/tmp/a",
            "file:///tmp/a%00b",
            "file:///tmp/%2e%2e/etc",
            "file:///proc/self/fd/3",
        ] {
            assert_eq!(local_art(uri), None, "{uri}");
        }
    }

    #[test]
    fn flatpak_cache_and_mpris_paths_are_narrowly_admitted() {
        for path in [
            ".var/app/com.spotify.Client/cache/art/cover.jpg",
            ".var/app/com.spotify.Client/.cache/cover.png",
            ".var/app/org.mozilla.firefox/.mozilla/firefox/firefox-mpris/art.png",
            ".var/app/org.mozilla.firefox/.config/mozilla/firefox/firefox-mpris/art.png",
        ] {
            let full = format!("/home/test/{path}");
            assert_eq!(
                local_art(&format!("file://{full}")),
                Some(full.into()),
                "{path}"
            );
        }
        for path in [
            ".var/other/cache/art.png",
            ".var/app/com.spotify.Client/config/secret.png",
            ".var/app/com.spotify.Client/.ssh/id.png",
            ".var/app/org.mozilla.firefox/.config/other/art.png",
            ".var/app/com.spotify.Client/cache/.hidden/art.png",
        ] {
            assert_eq!(
                local_art(&format!("file:///home/test/{path}")),
                None,
                "{path}"
            );
        }
    }

    #[test]
    fn accepts_u64_length_multiple_artists_and_fallback_position() {
        let props = Variant::parsed(
            r#"{
            'PlaybackStatus': <'Playing'>, 'CanControl': <true>, 'CanSeek': <true>,
            'Metadata': <{
                'xesam:title': <'Track'>,
                'xesam:artist': <['Singer A', '  ', 'Singer B']>,
                'mpris:trackid': <objectpath '/track/1'>,
                'mpris:length': <uint64 120000000>
            }>
        }"#,
        )
        .unwrap();
        let without_pos = decode(":1.2".into(), "VLC".into(), &props).unwrap().state;
        assert_eq!(without_pos.length, 120.0);
        assert_eq!(without_pos.artist, "Singer A, Singer B");
        assert_eq!(without_pos.position, None);
        assert!(!without_pos.controls.allows(Button::Seek));

        let with_fallback =
            decode_with_position(":1.2".into(), "VLC".into(), &props, Some(4_000_000))
                .unwrap()
                .state;
        assert_eq!(with_fallback.position, Some(4.0));
        assert!(with_fallback.controls.allows(Button::Seek));

        let string_artist = Variant::parsed(
            r#"{
            'PlaybackStatus': <'Paused'>,
            'Metadata': <{'xesam:title': <'Solo'>, 'xesam:artist': <'Single Artist'>}>
        }"#,
        )
        .unwrap();
        assert_eq!(
            decode(":1.3".into(), "App".into(), &string_artist)
                .unwrap()
                .state
                .artist,
            "Single Artist"
        );
    }

    #[test]
    fn callbacks_share_refcell_safely_and_ignore_null_or_reentrant_borrows() {
        let changes = Box::new(RefCell::new(Changes::default()));
        let data = ptr::from_ref(&*changes).cast_mut().cast::<c_void>();
        let sender = c":1.42";
        // SAFETY: null pointers and live RefCell pointer match the callback contract.
        unsafe {
            names_changed(
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            player_changed(
                ptr::null_mut(),
                sender.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                data,
            );
            assert_eq!(changes.borrow().owners, [":1.42"]);
            // Active borrow must not panic if a callback ever fires unexpectedly.
            let _guard = changes.borrow_mut();
            names_changed(
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                data,
            );
            drop(_guard);
            names_changed(
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                data,
            );
            assert!(changes.borrow().discover);
        }
    }

    #[test]
    fn worker_shutdown_does_not_hang_on_a_stalled_read() {
        let entered = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&entered);
        let mut worker = Worker::spawn_with(move |requests, _results, _wake, _stop| {
            let _ = requests.recv();
            flag.store(true, Ordering::Release);
            loop {
                thread::park();
            }
        })
        .unwrap();
        worker.submit(None, Changes::default());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !entered.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "worker never started");
            thread::sleep(Duration::from_millis(1));
        }
        let started = Instant::now();
        drop(worker);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "bounded shutdown took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn art_stamp_rejects_symlinks_and_detects_in_place_updates() {
        let dir = std::env::temp_dir().join(format!("rhyven-mpris-stamp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let file = dir.join("cover.png");
        let link = dir.join("link.png");
        fs::write(&file, b"short").unwrap();
        let first = art_file_stamp(&file);
        assert!(first.is_some());
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(art_file_stamp(&link), None);
        fs::write(&file, b"longer-replacement").unwrap();
        let second = art_file_stamp(&file);
        assert!(second.is_some());
        assert_ne!(first, second);
        let _ = fs::remove_dir_all(&dir);
    }
}
