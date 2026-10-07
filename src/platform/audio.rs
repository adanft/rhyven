//! Output and input volume, read through PulseAudio's own command-line client.
//!
//! Rhyven links no audio library. A missing one would stop the whole shell from starting, which
//! contradicts audio being feature-local — the same reasoning that already keeps notification
//! sound playback on a spawned player rather than a linked library.
//!
//! What it does instead is subscribe. `pactl subscribe` is a long-lived child whose stdout is an
//! event stream, so this module joins the poll cycle like every other source and never samples on
//! a timer. A short query runs only when an event says something actually changed, so an idle
//! session spawns nothing at all. That is the same rule the status bar plan already applies to
//! compositor state: events trigger, a request resolves.

use super::process::{Helper, Helpers};
use super::timer::TimerFd;
use crate::platform::glib_context::GlibContext;
use crate::platform::wireplumber::Session;
#[cfg(not(test))]
use std::cell::RefCell;
use std::ffi::CStr;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::process::{ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// The longest event line worth keeping. Real lines are far shorter; the cap only exists so a
/// misbehaving producer cannot grow the buffer without bound.
const MAX_LINE_BYTES: usize = 512;
const MAX_BUFFER_BYTES: usize = 8 * 1024;
const MAX_QUERY_OUTPUT: usize = 16 * 1024;
const MAX_LIST_OUTPUT: usize = 1024 * 1024;
const QUERY_TIMEOUT: Duration = Duration::from_millis(750);

/// The default sink and source, named the way PulseAudio's own client resolves them.
const DEFAULT_SINK: &str = "@DEFAULT_SINK@";
const DEFAULT_SOURCE: &str = "@DEFAULT_SOURCE@";

/// One endpoint's state: how loud it is, whether it is silenced, and whether it exists at all.
///
/// `available` is not the same as "volume is zero". A machine with no sound card and a machine
/// turned all the way down are different situations, and a bar that drew them identically would
/// be hiding a hardware fault behind a plausible reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Endpoint {
    pub volume: u8,
    pub muted: bool,
    pub available: bool,
}

/// The output and input endpoints together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct AudioState {
    pub sink: Endpoint,
    pub source: Endpoint,
}

/// Parses the percentage out of a `pactl get-sink-volume` reply.
///
/// The reply states every channel separately — `front-left: 32764 / 50% / -18.06 dB, ...` — and
/// the first channel is taken as the module's reading. A per-channel breakdown is a mixer's
/// concern; a bar shows one number, and showing the loudest or an average would both misreport a
/// deliberately unbalanced setup just as badly.
pub(crate) fn parse_volume(reply: &str) -> Option<u8> {
    reply.split('/').find_map(|segment| {
        let trimmed = segment.trim();
        trimmed
            .strip_suffix('%')
            .and_then(|value| value.trim().parse::<u16>().ok())
            // PulseAudio allows amplification past 100%; the bar clamps rather than overflowing,
            // since a module has no room to explain what 150% means.
            .map(|value| u8::try_from(value.min(100)).unwrap_or(100))
    })
}

/// Parses a `pactl get-sink-mute` reply, which is exactly `Mute: yes` or `Mute: no`.
pub(crate) fn parse_mute(reply: &str) -> Option<bool> {
    let value = reply.split_once(':')?.1.trim();
    match value {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// Whether a subscription line concerns anything this module reports.
///
/// `pactl subscribe` reports every object in the server, most of which a volume module does not
/// care about. Filtering here rather than at the query keeps an unrelated client connecting or a
/// stream starting from costing four process spawns.
pub(crate) fn is_relevant(line: &str) -> bool {
    // The object type is matched as a whole token, never as a prefix. `sink-input` starts with
    // `sink` but is a single application's own stream — refreshing the device volume every time a
    // media player adjusts itself would spawn queries for something this module never displays.
    let Some(object) = line
        .split_once(" on ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
    else {
        return false;
    };
    // A server change is how a default-device switch is announced, and that changes both
    // endpoints at once even though neither sink nor source is named.
    matches!(object, "sink" | "source" | "server")
}

/// A live subscription to what is happening to audio on this machine.
///
/// Two shapes, and the ordinary one costs nothing. The session manager reports changes on a
/// context its owner already folds into a poll, so it needs no descriptor and no child: the
/// signals arrive on the same turn of the same cycle as everything else GLib carries for that
/// loop. A machine with no session manager falls back to the child this shell used to spawn
/// always — because a subscription is a client of the sound server, the server admits a fixed
/// number of them, and every one not spawned is one that cannot be left behind holding a slot.
pub(crate) enum AudioEvents {
    /// The timer is a single deadline wake; GLib events, not a timer cadence, advance readiness.
    Preparing(Session, TimerFd, Instant),
    Watched(Session),
    Subscribed(Subscription),
    Ended,
}

#[derive(Debug, PartialEq, Eq)]
enum PreparationStatus {
    Waiting,
    Ready,
    Expired,
}

fn preparation_status(ready: bool, now: Instant, deadline: Instant) -> PreparationStatus {
    if ready {
        PreparationStatus::Ready
    } else if now >= deadline {
        PreparationStatus::Expired
    } else {
        PreparationStatus::Waiting
    }
}

impl AudioEvents {
    /// Starts preparation without waiting, preferring the session manager and falling back to a
    /// child on failure or deadline. The caller continues driving GLib while it is pending.
    pub(crate) fn start(context: &GlibContext, helpers: &Helpers) -> Option<Self> {
        Self::prepare(context).or_else(|| Subscription::start(helpers).map(Self::Subscribed))
    }

    fn prepare(context: &GlibContext) -> Option<Self> {
        let timer = TimerFd::new().ok()?;
        let deadline = Instant::now() + super::wireplumber::READY_TIMEOUT;
        timer.arm_after(super::wireplumber::READY_TIMEOUT).ok()?;
        Some(Self::Preparing(
            Session::start_on(context)?,
            timer,
            deadline,
        ))
    }

    /// The descriptor this needs in the caller's poll, when it needs one at all.
    ///
    /// Nothing for a watched session: what it listens on is the caller's own context, already in
    /// that poll and already turned by it.
    pub(crate) fn fd(&self) -> Option<RawFd> {
        match self {
            Self::Preparing(_, timer, _) => Some(timer.fd()),
            Self::Ended => None,
            Self::Watched(_) => None,
            Self::Subscribed(subscription) => Some(subscription.fd()),
        }
    }

    /// Reports whether anything happened worth a refresh.
    ///
    /// `None` means the subscription ended and the caller should start again — a sound server
    /// restarting must not require restarting Rhyven, the same way a compositor restart does
    /// not.
    pub(crate) fn drain(&mut self, helpers: &Helpers) -> Option<bool> {
        if let Self::Preparing(session, _, deadline) = self {
            let status = preparation_status(
                session.poll_ready() && session.connected(),
                Instant::now(),
                *deadline,
            );
            if status == PreparationStatus::Ready {
                if let Self::Preparing(session, _, _) = std::mem::replace(self, Self::Ended) {
                    *self = Self::Watched(session);
                }
                return Some(true);
            }
            if status == PreparationStatus::Waiting {
                return Some(false);
            }
            // Disconnect callbacks and retire the native watch before starting the fallback.
            *self = Self::Ended;
            *self = Subscription::start(helpers).map(Self::Subscribed)?;
            return Some(true);
        }
        match self {
            Self::Preparing(..) => Some(false),
            Self::Ended => None,
            Self::Watched(session) => session.connected().then(|| session.take_changed()),
            Self::Subscribed(subscription) => subscription.drain(),
        }
    }
}

/// A live subscription to PulseAudio's change events, for a machine with no session manager.
///
/// Kept for the same reason every `pactl` path below it is kept: a shell that stopped noticing
/// volume changes on a machine it could still read would be worse than one that spawns a child
/// to hear them. On the ordinary machine nothing here runs — the session manager answers first,
/// and this child is never spawned at all.
pub(crate) struct Subscription {
    _child: Helper,
    stdout: ChildStdout,
    buffer: Vec<u8>,
    /// Set while discarding an over-long line, so its tail is not mistaken for a new event.
    skipping: bool,
}

impl Subscription {
    /// Starts the subscription, or `None` when there is no PulseAudio client to start.
    ///
    /// The child is tied to this process's lifetime before it ever runs `pactl`. It has to be:
    /// a subscription is a client of the sound server, the server admits a fixed number of
    /// clients, and one left behind holds its slot for as long as it lives. Enough of them and
    /// the server refuses every client on the machine — which is every application's audio, not
    /// only this shell's, and it stays broken until somebody finds the orphans and kills them.
    fn start(helpers: &Helpers) -> Option<Self> {
        let mut command = Command::new("pactl");
        command
            .arg("subscribe")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = helpers.spawn(command).ok()?;
        // A read on this pipe while the subscription is quiet must return rather than stall the
        // one event loop this process has.
        let stdout = child.take_stdout().ok()?;
        Some(Self {
            _child: child,
            stdout,
            buffer: Vec::with_capacity(MAX_LINE_BYTES),
            skipping: false,
        })
    }

    fn fd(&self) -> RawFd {
        self.stdout.as_raw_fd()
    }

    /// Reads whatever is ready and reports whether any of it was worth a refresh.
    ///
    /// `None` means the subscription ended and the caller should restart it — a PulseAudio
    /// restart must not require restarting Rhyven, the same way a Hyprland restart does not.
    fn drain(&mut self) -> Option<bool> {
        let mut chunk = [0_u8; 4096];
        loop {
            match self.stdout.read(&mut chunk) {
                Ok(0) => return None,
                Ok(count) => self.absorb(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        Some(self.take_relevance())
    }

    fn absorb(&mut self, bytes: &[u8]) {
        if self.buffer.len().saturating_add(bytes.len()) > MAX_BUFFER_BYTES {
            self.buffer.clear();
            self.skipping = true;
        }
        self.buffer.extend_from_slice(bytes);
    }

    /// Collapses every buffered line into one answer. A burst of twenty events still costs one
    /// refresh, which is the whole reason the caller asks a question rather than reading a list.
    fn take_relevance(&mut self) -> bool {
        let mut relevant = false;
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=position).collect();
            if std::mem::take(&mut self.skipping) {
                continue;
            }
            if line.len() > MAX_LINE_BYTES {
                continue;
            }
            if let Ok(text) = std::str::from_utf8(&line[..line.len() - 1]) {
                relevant |= is_relevant(text);
            }
        }
        if self.buffer.len() > MAX_LINE_BYTES {
            self.buffer.clear();
            self.skipping = true;
        }
        relevant
    }
}

/// Sets an endpoint's volume, clamped to what a control can express.
///
/// Absolute rather than relative: a slider knows the value it wants, and a relative step would
/// drift from what the user is looking at if anything else adjusted the same device meanwhile.
pub(crate) fn set_volume(
    helpers: &Helpers,
    target: Endpoint,
    kind: Direction,
    percent: u8,
) -> bool {
    if helpers.is_cancelled() {
        return false;
    }
    let percent = percent.min(100);
    let written = with_session(|session| {
        !helpers.is_cancelled() && session.set_endpoint_level(kind.media_class(), percent)
    })
    .unwrap_or_else(|| {
        run_command(
            helpers,
            kind.set_volume_command(),
            kind.name(),
            &format!("{percent}%"),
        )
        .is_some()
    });
    written && target.available
}

/// Applies absolute endpoint fields for a coalesced bar intent. Check validity again after
/// native session preparation and between fallback commands: connection loss may happen while
/// a worker is inside either backend. A native call already issued remains irreversible.
pub(crate) fn set_endpoint(
    helpers: &Helpers,
    kind: Direction,
    percent: Option<u8>,
    muted: Option<bool>,
    current: impl Fn() -> bool,
) -> bool {
    let allowed = || !helpers.is_cancelled() && current();
    if !allowed() || (percent.is_none() && muted.is_none()) {
        return false;
    }
    let percent = percent.map(|percent| percent.min(100));
    with_session(|session| {
        allowed() && session.set_endpoint_state(kind.media_class(), percent, muted)
    })
    .unwrap_or_else(|| {
        let volume_written = percent.is_none_or(|percent| {
            allowed()
                && run_command(
                    helpers,
                    kind.set_volume_command(),
                    kind.name(),
                    &format!("{percent}%"),
                )
                .is_some()
        });
        volume_written
            && muted.is_none_or(|muted| {
                allowed()
                    && run_command(
                        helpers,
                        kind.set_mute_command(),
                        kind.name(),
                        if muted { "1" } else { "0" },
                    )
                    .is_some()
            })
    })
}

/// Flips an endpoint's mute state.
///
/// Read and flipped rather than asked to toggle, because the session manager offers no toggle.
///
/// That reopens a window `pactl`'s own `toggle` closed: anything else muting the same device
/// between the read and the write is overwritten rather than respected. It is the width of one
/// signal round trip through a module already in memory — tens of microseconds against the tens
/// of milliseconds a fork and an exec used to cost — and the fallback below still toggles.
pub(crate) fn toggle_mute(helpers: &Helpers, kind: Direction) -> bool {
    if helpers.is_cancelled() {
        return false;
    }
    with_session(|session| {
        !helpers.is_cancelled() && session.toggle_endpoint_mute(kind.media_class())
    })
    .unwrap_or_else(|| {
        run_command(helpers, kind.set_mute_command(), kind.name(), "toggle").is_some()
    })
}

/// Which end of the audio path a control is addressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Output,
    Input,
}

impl Direction {
    const fn name(self) -> &'static str {
        match self {
            Self::Output => DEFAULT_SINK,
            Self::Input => DEFAULT_SOURCE,
        }
    }

    const fn set_volume_command(self) -> &'static str {
        match self {
            Self::Output => "set-sink-volume",
            Self::Input => "set-source-volume",
        }
    }

    const fn set_mute_command(self) -> &'static str {
        match self {
            Self::Output => "set-sink-mute",
            Self::Input => "set-source-mute",
        }
    }

    /// The session manager's own name for this direction, which is how a device is recognised
    /// and how the default one is asked for.
    const fn media_class(self) -> &'static CStr {
        match self {
            Self::Output => c"Audio/Sink",
            Self::Input => c"Audio/Source",
        }
    }

    const fn list_command(self) -> &'static str {
        match self {
            Self::Output => "sinks",
            Self::Input => "sources",
        }
    }

    const fn default_query(self) -> &'static str {
        match self {
            Self::Output => "get-default-sink",
            Self::Input => "get-default-source",
        }
    }

    const fn set_default_command(self) -> &'static str {
        match self {
            Self::Output => "set-default-sink",
            Self::Input => "set-default-source",
        }
    }
}

/// Runs one `pactl` command with literal arguments. No shell, and the only caller-supplied part
/// is a percentage this module formatted itself.
#[cfg(not(test))]
fn run_command(helpers: &Helpers, command: &str, target: &str, value: &str) -> Option<()> {
    let mut process = Command::new("pactl");
    process.arg(command).arg(target);
    // Some commands take only a target; passing an empty argument would be a literal empty name.
    if !value.is_empty() {
        process.arg(value);
    }
    let status = helpers
        .status_until(process, Instant::now() + QUERY_TIMEOUT)
        .ok()??;
    status.success().then_some(())
}

/// What the test build runs instead: the command is recorded, and the machine is never touched.
///
/// Every write this module makes funnels through here, so this one swap is what keeps a unit
/// test that drags a slider from dragging the developer's actual volume with it. The listings
/// are deliberately not swapped — reading changes nothing, and the live probes depend on them.
#[cfg(test)]
fn run_command(_helpers: &Helpers, command: &str, target: &str, value: &str) -> Option<()> {
    let mut line = format!("pactl {command} {target}");
    if !value.is_empty() {
        line.push(' ');
        line.push_str(value);
    }
    super::machine_writes::record(line);
    Some(())
}

/// One selectable audio device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device {
    /// The internal name, which is what a selection sends back.
    pub name: String,
    /// What the user sees. The internal name is unreadable — `alsa_output.pci-0000_00_1f.3` —
    /// so a device with no description is not offered rather than shown as that.
    pub description: String,
    pub is_default: bool,
}

/// Pairs each `Name:` with the `Description:` that follows it in a verbose device listing.
///
/// The short listing carries only internal names, and the verbose one is the only place the
/// human-readable label appears. Parsed by walking the pairs in order rather than by section, so
/// a field this shell does not read cannot break the ones it does.
pub(crate) fn parse_devices(listing: &str, default_name: &str) -> Vec<Device> {
    let mut devices = Vec::new();
    let mut pending: Option<String> = None;
    for line in listing.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("Name: ") {
            pending = Some(name.trim().to_owned());
        } else if let Some(description) = line.strip_prefix("Description: ")
            && let Some(name) = pending.take()
        {
            let description = description.trim();
            if description.is_empty() {
                continue;
            }
            devices.push(Device {
                is_default: name == default_name,
                name,
                description: description.to_owned(),
            });
        } else if let Some(nickname) = line.strip_prefix("node.nick = ")
            && let Some(device) = devices.last_mut()
        {
            // The short name the sound server gives the same device: "ALC897 Analog" where the
            // description says "Built-in Audio Analog Stereo". It arrives after the description
            // in the same block, so it replaces one already taken rather than waiting for one.
            //
            // Preferred because a card names the device in use and has half a panel to do it in.
            // The long form is the card plus the profile spelled out, and what a reader loses to
            // that is the end of the name — which is the half that says which device it is.
            let nickname = nickname.trim().trim_matches('"').trim();
            if !nickname.is_empty() {
                device.description = nickname.to_owned();
            }
        }
    }
    devices
}

/// Whether a source is a real input rather than the loopback of an output.
///
/// Every sink has a matching `.monitor` source that captures what is being played. Offering one
/// as a microphone would let a user pick their own speakers as an input, which is a real thing
/// PipeWire allows and never a thing anyone means to do here.
pub(crate) fn is_capture_source(name: &str) -> bool {
    !name.ends_with(".monitor")
}

/// One application's own playback stream.
///
/// Everything past the level is what the stream says about itself rather than about its volume:
/// a mixer that shows one row per program has to say which program, and the sound server is the
/// only thing that knows. Each is optional because each is optional in the listing — a stream
/// that names nothing but itself is still a stream somebody is playing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Stream {
    /// The sink-input id, which is how the server addresses this stream.
    pub id: u32,
    /// The application's name. Two windows of one program share it, which is why the id and not
    /// the name is what a change is sent against.
    pub name: String,
    pub volume: u8,
    pub muted: bool,
    /// `media.name`: what the program is playing right now — a track, a tab's title, a call.
    /// The one fact that tells two rows of one browser apart.
    pub media: Option<String>,
    /// `application.process.binary`: the executable behind the stream. The most reliable of the
    /// three names an icon can be looked up by, because it is the one the kernel supplies rather
    /// than one the program chose for itself.
    pub binary: Option<String>,
    /// `application.id`: the reverse-DNS name a program gives itself, which is usually also its
    /// desktop entry's — `org.mpv.Media-Player`, `org.mozilla.firefox`.
    pub app_id: Option<String>,
    /// `application.icon_name`: the icon the program nominates. Taken last, because Electron
    /// programs nominate Chromium's.
    pub icon_name: Option<String>,
}

/// One `Sink Input` section as it is being read, before it is known to be whole.
///
/// Its own type rather than a tuple: eight fields of which four are `Option<String>` is exactly
/// the shape where a positional write lands in the wrong slot and still compiles.
#[derive(Default)]
struct PartialStream {
    id: u32,
    name: Option<String>,
    volume: Option<u8>,
    muted: bool,
    media: Option<String>,
    binary: Option<String>,
    app_id: Option<String>,
    icon_name: Option<String>,
}

/// Parses `pactl list sink-inputs` into the streams a mixer can show.
///
/// Walked as a sequence of `Sink Input #id` sections rather than parsed as a whole, so a field
/// this shell does not read cannot break the ones it does — and a stream that ends mid-section,
/// which happens when an application quits while the listing is being written, is dropped rather
/// than half-built.
pub(crate) fn parse_streams(listing: &str) -> Vec<Stream> {
    let mut streams = Vec::new();
    let mut current: Option<PartialStream> = None;

    let flush = |streams: &mut Vec<Stream>, current: Option<PartialStream>| {
        // A level and a name are what a row cannot be drawn without. Everything else only makes
        // the row better, so its absence must never drop the stream.
        if let Some(PartialStream {
            id,
            name: Some(name),
            volume: Some(volume),
            muted,
            media,
            binary,
            app_id,
            icon_name,
        }) = current
        {
            streams.push(Stream {
                id,
                name,
                volume,
                muted,
                media,
                binary,
                app_id,
                icon_name,
            });
        }
    };

    for line in listing.lines() {
        let trimmed = line.trim();
        if let Some(id) = trimmed.strip_prefix("Sink Input #") {
            flush(&mut streams, current.take());
            current = id.trim().parse().ok().map(|id| PartialStream {
                id,
                ..PartialStream::default()
            });
        } else if let Some(entry) = current.as_mut() {
            if trimmed.starts_with("Volume:") {
                entry.volume = parse_volume(trimmed);
            } else if let Some(muted) = trimmed
                .strip_prefix("Mute:")
                .and_then(|_| parse_mute(trimmed))
            {
                entry.muted = muted;
            } else if let Some(name) = property(trimmed, "application.name") {
                entry.name = Some(name);
            } else if let Some(media) = property(trimmed, "media.name") {
                entry.media = Some(media);
            } else if let Some(binary) = property(trimmed, "application.process.binary") {
                entry.binary = Some(binary);
            } else if let Some(app_id) = property(trimmed, "application.id") {
                entry.app_id = Some(app_id);
            } else if let Some(icon) = property(trimmed, "application.icon_name") {
                entry.icon_name = Some(icon);
            }
        }
    }
    flush(&mut streams, current);
    streams
}

/// One `key = "value"` line of a properties block, unquoted, or nothing when the line is about
/// something else.
///
/// Empty values are dropped rather than kept: a property set to nothing says no more than an
/// absent one, and letting `""` through would make every caller check for it again.
fn property(line: &str, key: &str) -> Option<String> {
    let value = line
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?
        .trim()
        .trim_matches('"')
        .trim();
    (!value.is_empty()).then(|| value.to_owned())
}

// Both of these belong to the live path only. The test build stubs `with_session` out, so a
// session is never opened there and neither the state nor the slot it lives in has a use.
#[cfg(not(test))]
thread_local! {
    /// One session per thread that reads streams, opened on the first reading and closed with the
    /// thread — which for the panel's refresh worker is when the panel closes.
    ///
    /// Thread-local because a WirePlumber core dispatches on the context that created it, and a
    /// context is turned by one thread at a time. Two threads sharing one would be a data race a
    /// `static` would not have caught.
    static SESSION: RefCell<Manager> = const { RefCell::new(Manager::Untried) };
}

/// What this thread has found out about talking to the session manager.
///
/// Three states and not two, because "no session" has to tell a first reading apart from a
/// machine that has none: reconnecting on every reading would cost more than the answer. An
/// absent backend stays cached until the worker owner explicitly starts a new connection epoch.
#[cfg(not(test))]
enum Manager {
    Untried,
    Absent,
    Live(Session),
}

/// Forget this worker thread's native session after a connection epoch change. Do this on the
/// owner thread, before the next read/write: retaining a disconnected core (or a cached Absent)
/// would make a reconnected subscription keep reading a backend that can never recover.
pub(crate) fn reset_session() {
    #[cfg(not(test))]
    SESSION.with_borrow_mut(|held| *held = Manager::Untried);
}

/// Runs `body` against this thread's session, or reports nothing when the machine has none.
///
/// Every reading and every write below goes through here, so the fallback to `pactl` is decided
/// in one place rather than in each of them — and so the test build can close the whole path in
/// one place rather than in each of them.
#[cfg(not(test))]
fn with_session<T>(body: impl FnOnce(&Session) -> T) -> Option<T> {
    SESSION.with_borrow_mut(|held| {
        if matches!(held, Manager::Untried) {
            *held = Session::start().map_or(Manager::Absent, Manager::Live);
        }
        let Manager::Live(session) = held else {
            return None;
        };
        session.refresh();
        Some(body(session))
    })
}

/// What the test build does instead: there is no session, so everything falls through to the
/// `pactl` path — whose writes are recorded rather than run.
///
/// The seam has to be here and not further down. A write that reached the session manager would
/// change the developer's own volume, which is exactly what [`machine_writes`] exists to prevent,
/// and it would reach it without passing the command recorder that prevents it.
///
/// [`machine_writes`]: super::machine_writes
#[cfg(test)]
fn with_session<T>(_body: impl FnOnce(&Session) -> T) -> Option<T> {
    None
}

/// Every application currently playing something.
///
/// Asked of WirePlumber, which is the session manager PipeWire actually runs under and holds all
/// of this already: the nodes, what they published about themselves, and their levels. `pactl` is
/// the fallback and no longer the source — it is a fork, an exec and a page of text per reading,
/// from a shim that answers for the PulseAudio protocol and drops what natively-connected
/// programs publish about themselves.
///
/// The rows are still keyed by `object.serial`, which is the number the shim calls a sink input
/// and therefore the number every write below is still addressed by.
pub(crate) fn streams(helpers: &Helpers) -> Vec<Stream> {
    if helpers.is_cancelled() {
        return Vec::new();
    }
    with_session(|session| {
        session
            .streams()
            .into_iter()
            .map(|node| Stream {
                id: node.id,
                name: node.name,
                volume: node.volume,
                muted: node.muted,
                media: node.media,
                binary: node.binary,
                app_id: node.app_id,
                icon_name: node.icon_name,
            })
            .collect()
    })
    .unwrap_or_else(|| parse_streams(&run_list(helpers, "sink-inputs").unwrap_or_default()))
}

/// Sets one stream's volume, leaving every other application alone.
pub(crate) fn set_stream_volume(helpers: &Helpers, id: u32, percent: u8) -> bool {
    if helpers.is_cancelled() {
        return false;
    }
    with_session(|session| !helpers.is_cancelled() && session.set_stream_level(id, percent))
        .unwrap_or_else(|| {
            run_command(
                helpers,
                "set-sink-input-volume",
                &id.to_string(),
                &format!("{}%", percent.min(100)),
            )
            .is_some()
        })
}

/// Flips one stream's mute, read and written for the same reason [`toggle_mute`] is.
pub(crate) fn toggle_stream_mute(helpers: &Helpers, id: u32) -> bool {
    if helpers.is_cancelled() {
        return false;
    }
    with_session(|session| !helpers.is_cancelled() && session.toggle_stream_mute(id))
        .unwrap_or_else(|| {
            run_command(helpers, "set-sink-input-mute", &id.to_string(), "toggle").is_some()
        })
}

/// Lists the devices in one direction, marking the current default.
pub(crate) fn devices(helpers: &Helpers, kind: Direction) -> Vec<Device> {
    if helpers.is_cancelled() {
        return Vec::new();
    }
    let read = with_session(|session| {
        session
            .devices(kind.media_class())
            .into_iter()
            .map(|device| Device {
                name: device.name,
                description: device.description,
                is_default: device.is_default,
            })
            .collect::<Vec<_>>()
    });
    let read = read.unwrap_or_else(|| {
        let default = run(helpers, kind.default_query(), "").unwrap_or_default();
        parse_devices(
            &run_list(helpers, kind.list_command()).unwrap_or_default(),
            default.trim(),
        )
    });
    let mut devices: Vec<_> = read
        .into_iter()
        .filter(|device| kind != Direction::Input || is_capture_source(&device.name))
        .collect();
    sort_devices(&mut devices);
    devices
}

/// Orders devices with the active one first, then a stable human-readable order.
///
/// Both directions, because both are lists somebody picks from. Only the outputs were sorted, and
/// what the inputs had instead was whatever order the sound server happened to hand them over in
/// — which puts the microphone in use wherever it lands and is free to move it between one
/// reading and the next. A list that reorders itself under a pointer is one where the device that
/// gets picked is the one that arrived, not the one that was aimed at.
fn sort_devices(devices: &mut [Device]) {
    devices.sort_by(|left, right| {
        right.is_default.cmp(&left.is_default).then_with(|| {
            left.description
                .to_ascii_lowercase()
                .cmp(&right.description.to_ascii_lowercase())
                .then_with(|| left.name.cmp(&right.name))
        })
    });
}

/// Makes a device the default for its direction.
pub(crate) fn set_default_device(helpers: &Helpers, kind: Direction, name: &str) -> bool {
    if helpers.is_cancelled() {
        return false;
    }
    with_session(|session| {
        !helpers.is_cancelled() && session.set_default_device(kind.media_class(), name)
    })
    .unwrap_or_else(|| run_command(helpers, kind.set_default_command(), name, "").is_some())
}

/// Runs a `pactl list` with no target argument.
fn run_list(helpers: &Helpers, command: &str) -> Option<String> {
    let mut process = Command::new("pactl");
    process.args(["list", command]);
    let output = helpers
        .output_until(process, Instant::now() + QUERY_TIMEOUT, MAX_LIST_OUTPUT)
        .ok()??;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}

/// Reads both endpoints. Runs only in response to an event, never on a timer.
pub(crate) fn query(helpers: &Helpers) -> AudioState {
    if helpers.is_cancelled() {
        return AudioState::default();
    }
    if let Some(state) = with_session(|session| AudioState {
        sink: endpoint_of(session, Direction::Output),
        source: endpoint_of(session, Direction::Input),
    }) {
        return state;
    }
    let deadline = Instant::now() + QUERY_TIMEOUT;
    AudioState {
        sink: query_endpoint(
            helpers,
            ("get-sink-volume", "get-sink-mute", DEFAULT_SINK),
            deadline,
        ),
        source: query_endpoint(
            helpers,
            ("get-source-volume", "get-source-mute", DEFAULT_SOURCE),
            deadline,
        ),
    }
}

/// One endpoint as the session manager reports it.
///
/// Unavailable when there is no default node in that direction, which is the same distinction the
/// text queries below draw: no answer and "silent" are different facts, and a machine with no
/// microphone must not be drawn as one turned all the way down.
fn endpoint_of(session: &Session, kind: Direction) -> Endpoint {
    session
        .endpoint(kind.media_class())
        .map_or_else(Endpoint::default, |(volume, muted)| Endpoint {
            volume,
            muted,
            available: true,
        })
}

/// One endpoint's volume and mute state.
///
/// A query that fails leaves the endpoint unavailable rather than reporting a plausible zero: no
/// answer and "silent" are different facts, and only one of them is worth showing as a reading.
fn query_endpoint(helpers: &Helpers, commands: (&str, &str, &str), deadline: Instant) -> Endpoint {
    let (volume_command, mute_command, target) = commands;
    let Some(volume) = run_until(helpers, volume_command, target, deadline)
        .as_deref()
        .and_then(parse_volume)
    else {
        return Endpoint::default();
    };
    Endpoint {
        volume,
        muted: run_until(helpers, mute_command, target, deadline)
            .as_deref()
            .and_then(parse_mute)
            .unwrap_or(false),
        available: true,
    }
}

fn run_until(
    helpers: &Helpers,
    subcommand: &str,
    target: &str,
    deadline: Instant,
) -> Option<String> {
    let mut command = Command::new("pactl");
    command.args([subcommand, target]);
    let output = helpers
        .output_until(command, deadline, MAX_QUERY_OUTPUT)
        .ok()??;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}

/// Runs one `pactl` query with literal arguments. No shell, and nothing here is caller-supplied.
fn run(helpers: &Helpers, command: &str, target: &str) -> Option<String> {
    let mut process = Command::new("pactl");
    process.arg(command);
    if !target.is_empty() {
        process.arg(target);
    }
    let output = helpers
        .output_until(process, Instant::now() + QUERY_TIMEOUT, MAX_QUERY_OUTPUT)
        .ok()??;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_endpoint_fallback_clamps_volume_and_never_sends_toggle() {
        super::super::machine_writes::taken();
        let helpers = Helpers::default();
        assert!(set_endpoint(
            &helpers,
            Direction::Output,
            Some(255),
            Some(false),
            || true
        ));
        assert!(set_endpoint(
            &helpers,
            Direction::Input,
            None,
            Some(true),
            || true
        ));
        assert_eq!(
            super::super::machine_writes::taken(),
            [
                "pactl set-sink-volume @DEFAULT_SINK@ 100%",
                "pactl set-sink-mute @DEFAULT_SINK@ 0",
                "pactl set-source-mute @DEFAULT_SOURCE@ 1",
            ]
        );
    }

    #[test]
    fn invalidated_endpoint_work_stops_before_the_next_fallback_write() {
        super::super::machine_writes::taken();
        let helpers = Helpers::default();
        let checks = std::cell::Cell::new(0);
        let current = || {
            checks.set(checks.get() + 1);
            checks.get() < 3 // Initial check, volume write, then epoch lost before mute.
        };
        assert!(!set_endpoint(
            &helpers,
            Direction::Output,
            Some(60),
            Some(false),
            current
        ));
        assert_eq!(
            super::super::machine_writes::taken(),
            ["pactl set-sink-volume @DEFAULT_SINK@ 60%"]
        );
        assert!(!set_endpoint(
            &helpers,
            Direction::Input,
            None,
            Some(true),
            || false
        ));
        assert!(super::super::machine_writes::taken().is_empty());
    }

    #[test]
    fn native_preparation_is_pending_until_ready_or_its_single_deadline() {
        let now = Instant::now();
        let deadline = now + super::super::wireplumber::READY_TIMEOUT;
        assert_eq!(
            preparation_status(false, now, deadline),
            PreparationStatus::Waiting
        );
        assert_eq!(
            preparation_status(false, deadline - Duration::from_nanos(1), deadline),
            PreparationStatus::Waiting
        );
        assert_eq!(
            preparation_status(true, now, deadline),
            PreparationStatus::Ready
        );
        assert_eq!(
            preparation_status(false, deadline, deadline),
            PreparationStatus::Expired
        );
        // If readiness and the timeout are observed on the same turn, usable audio wins.
        assert_eq!(
            preparation_status(true, deadline, deadline),
            PreparationStatus::Ready
        );
    }

    #[test]
    fn ended_audio_has_no_ready_descriptor_or_repeated_fallback_attempt() {
        let helpers = Helpers::new(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true,
        )));
        let mut events = AudioEvents::Ended;
        for _ in 0..3 {
            assert!(events.fd().is_none());
            assert_eq!(events.drain(&helpers), None);
        }
    }

    #[test]
    fn cancelled_owner_starts_no_further_reads_or_writes() {
        super::super::machine_writes::taken();
        let helpers = Helpers::new(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true,
        )));
        let endpoint = Endpoint {
            available: true,
            volume: 50,
            muted: false,
        };
        assert!(!set_endpoint(
            &helpers,
            Direction::Output,
            Some(70),
            Some(false),
            || true
        ));
        assert!(!set_volume(&helpers, endpoint, Direction::Output, 75));
        assert!(!toggle_mute(&helpers, Direction::Input));
        assert!(!set_stream_volume(&helpers, 1, 75));
        assert!(!toggle_stream_mute(&helpers, 1));
        assert!(!set_default_device(&helpers, Direction::Output, "fixture"));
        assert_eq!(query(&helpers), AudioState::default());
        assert!(devices(&helpers, Direction::Output).is_empty());
        assert!(streams(&helpers).is_empty());
        assert!(super::super::machine_writes::taken().is_empty());
    }

    #[test]
    fn devices_sort_active_then_description_then_name() {
        let mut outputs = vec![
            Device {
                name: "zeta".into(),
                description: "speakers".into(),
                is_default: false,
            },
            Device {
                name: "beta".into(),
                description: "alpha".into(),
                is_default: false,
            },
            Device {
                name: "alpha".into(),
                description: "ALPHA".into(),
                is_default: false,
            },
            Device {
                name: "active".into(),
                description: "zzz".into(),
                is_default: true,
            },
        ];
        sort_devices(&mut outputs);

        assert_eq!(
            outputs
                .iter()
                .map(|device| device.name.as_str())
                .collect::<Vec<_>>(),
            ["active", "alpha", "beta", "zeta"]
        );
    }

    #[test]
    fn a_device_takes_the_short_name_the_server_gives_it() {
        // "ALC897 Analog" is what a card has room to say. The description is the card plus its
        // profile spelled out, and a slot that has to cut it loses the end — which is the half
        // that says which device this is.
        let listing = "Sink #57\n\tName: alsa_output.pci-0000_00_1f.3.analog-stereo\n\t\
Description: Built-in Audio Analog Stereo\n\tProperties:\n\t\tnode.nick = \"ALC897 Analog\"\n";

        let devices = parse_devices(listing, "alsa_output.pci-0000_00_1f.3.analog-stereo");

        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].description, "ALC897 Analog");
        assert!(devices[0].is_default);
    }

    #[test]
    fn a_device_with_no_short_name_keeps_its_description() {
        let listing = "Sink #1\n\tName: only\n\tDescription: Some Long Device Name\n";

        let devices = parse_devices(listing, "other");

        assert_eq!(devices[0].description, "Some Long Device Name");
        assert!(!devices[0].is_default);
    }

    #[test]
    fn the_first_channels_percentage_is_the_modules_reading() {
        let reply = "Volume: front-left: 32764 /  50% / -18.06 dB,   \
                     front-right: 32764 /  50% / -18.06 dB\n        balance 0.00\n";

        assert_eq!(parse_volume(reply), Some(50));
    }

    #[test]
    fn an_unbalanced_pair_reports_the_first_channel_rather_than_averaging() {
        // Averaging or taking the loudest would both misreport a deliberately unbalanced setup;
        // a bar has one number and no room to explain which channel it chose.
        let reply = "Volume: front-left: 0 /   0% / -inf dB,   front-right: 65536 / 100% / 0.00 dB";

        assert_eq!(parse_volume(reply), Some(0));
    }

    #[test]
    fn amplification_past_full_clamps_to_what_a_module_can_state() {
        let reply = "Volume: front-left: 98304 / 150% / 7.04 dB";

        assert_eq!(parse_volume(reply), Some(100));
    }

    #[test]
    fn a_reply_without_a_percentage_is_refused() {
        assert!(parse_volume("").is_none());
        assert!(parse_volume("Volume: front-left: 32764 / -18.06 dB").is_none());
        // A failed query returns its error text, which must never parse as a reading.
        assert!(parse_volume("Failure: No such entity").is_none());
    }

    #[test]
    fn mute_is_read_only_from_the_two_answers_that_exist() {
        assert_eq!(parse_mute("Mute: yes\n"), Some(true));
        assert_eq!(parse_mute("Mute: no\n"), Some(false));
        assert!(parse_mute("Mute: maybe").is_none());
        assert!(parse_mute("").is_none());
    }

    #[test]
    fn only_events_about_audio_endpoints_cost_a_query() {
        assert!(is_relevant("Event 'change' on sink #47"));
        assert!(is_relevant("Event 'change' on source #48"));
        // A default-device switch is announced as a server change and names neither endpoint.
        assert!(is_relevant("Event 'change' on server #0"));

        // Everything else in the server is somebody else's business.
        assert!(!is_relevant("Event 'new' on client #1234"));
        assert!(!is_relevant("Event 'remove' on module #12"));
        assert!(!is_relevant(""));
        assert!(!is_relevant("sink"));
    }

    #[test]
    fn an_applications_own_stream_is_not_a_device_change() {
        // `sink-input` and `source-output` begin with the words above but are one application's
        // stream. A media player nudging its own volume must not cost four process spawns.
        assert!(!is_relevant("Event 'change' on sink-input #99"));
        assert!(!is_relevant("Event 'new' on source-output #7"));
    }

    const LISTING: &str = "\
Sink #55
\tName: alsa_output.usb-3142_fifine_Microphone-00.analog-stereo
\tDescription: fifine Microphone Analog Stereo
\tDriver: PipeWire
Sink #57
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo
\tDescription: Built-in Audio Analog Stereo
";

    #[test]
    fn each_device_pairs_its_internal_name_with_the_label_a_user_reads() {
        let devices = parse_devices(LISTING, "alsa_output.pci-0000_00_1f.3.analog-stereo");

        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].description, "fifine Microphone Analog Stereo");
        assert!(!devices[0].is_default);
        assert_eq!(devices[1].description, "Built-in Audio Analog Stereo");
        assert!(devices[1].is_default);
    }

    #[test]
    fn a_device_with_no_label_is_not_offered() {
        // The internal name is unreadable, so showing it would be worse than showing nothing.
        let listing = "\tName: alsa_output.thing\n\tDescription: \n";

        assert!(parse_devices(listing, "").is_empty());
    }

    #[test]
    fn a_malformed_listing_yields_nothing_rather_than_guesses() {
        assert!(parse_devices("", "").is_empty());
        assert!(parse_devices("\tDescription: orphaned\n", "").is_empty());
        // A name with no description that follows never becomes a device.
        assert!(parse_devices("\tName: alone\n", "").is_empty());
    }

    #[test]
    fn a_monitor_is_never_offered_as_a_microphone() {
        // Every sink has a matching `.monitor` source capturing what is played through it.
        // Offering one would let a user pick their own speakers as an input.
        assert!(!is_capture_source(
            "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor"
        ));
        assert!(is_capture_source(
            "alsa_input.usb-3142_fifine_Microphone-00.analog-stereo"
        ));
    }

    const STREAMS: &str = "\
Sink Input #33722
\tDriver: PipeWire
\tMute: no
\tVolume: front-left: 36862 /  56% / -14.99 dB,   front-right: 36862 /  56% / -14.99 dB
\tProperties:
\t\tapplication.name = \"Firefox\"
\t\tapplication.process.binary = \"firefox\"
\t\tapplication.icon_name = \"firefox\"
\t\tmedia.name = \"a very long track title nobody needs in a mixer\"
Sink Input #35200
\tMute: yes
\tVolume: front-left: 65536 / 100% / 0.00 dB
\tProperties:
\t\tapplication.name = \"mpv\"
\t\tapplication.id = \"org.mpv.Media-Player\"
\t\tmedia.name = \"\"
";

    #[test]
    fn each_stream_carries_its_own_id_name_level_and_mute() {
        let streams = parse_streams(STREAMS);

        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0].id, 33722);
        assert_eq!(streams[0].name, "Firefox");
        assert_eq!(streams[0].volume, 56);
        assert!(!streams[0].muted);
        assert_eq!(streams[1].id, 35200);
        assert_eq!(streams[1].name, "mpv");
        assert_eq!(streams[1].volume, 100);
        assert!(streams[1].muted);
    }

    #[test]
    fn a_stream_carries_what_it_is_playing_and_what_it_is_called_by() {
        // The same listing the level is read from already names the program's binary, its
        // reverse-DNS id and what it is playing. A mixer row wants all three, and reading them
        // here is what keeps it from spawning a second `pactl` to ask again.
        let streams = parse_streams(STREAMS);

        assert_eq!(
            streams[0].media.as_deref(),
            Some("a very long track title nobody needs in a mixer")
        );
        assert_eq!(streams[0].binary.as_deref(), Some("firefox"));
        assert_eq!(streams[0].icon_name.as_deref(), Some("firefox"));
        assert_eq!(streams[0].app_id, None);
        assert_eq!(streams[1].app_id.as_deref(), Some("org.mpv.Media-Player"));
        // An empty property says no more than a missing one, and a subtitle drawn from `""`
        // would reserve a line to write nothing on.
        assert_eq!(streams[1].media, None);
        assert_eq!(streams[1].binary, None);
    }

    #[test]
    fn two_streams_of_one_application_stay_separate() {
        // Firefox opens one per tab playing audio. They share a name, so the id is what a change
        // is sent against — using the name would move every tab at once.
        let listing = STREAMS.replace("mpv", "Firefox");

        let streams = parse_streams(&listing);

        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0].name, streams[1].name);
        assert_ne!(streams[0].id, streams[1].id);
    }

    #[test]
    fn a_stream_that_ends_mid_section_is_dropped_rather_than_half_built() {
        // An application quitting while the listing is written truncates it.
        let truncated = "Sink Input #1\n\tVolume: front-left: 32768 / 50% / -6 dB\n";

        assert!(parse_streams(truncated).is_empty());
    }

    #[test]
    fn a_listing_with_nothing_playing_yields_nothing() {
        assert!(parse_streams("").is_empty());
        assert!(parse_streams("Failure: Connection refused").is_empty());
    }

    #[test]
    fn an_unavailable_endpoint_is_not_a_silent_one() {
        let missing = Endpoint::default();

        // Both read as zero, but only one of them is a real reading — the module needs to be able
        // to tell a machine with no sound card from one turned all the way down.
        assert!(!missing.available);
        assert_eq!(missing.volume, 0);
        assert!(
            Endpoint {
                volume: 0,
                muted: false,
                available: true
            } != missing
        );
    }
}

#[cfg(test)]
mod live_probe {
    use super::*;

    /// Lists whatever audio devices this machine actually has.
    ///
    /// Asserts nothing — a build machine may have no sound server at all. What it proves is that
    /// the verbose listing this parser reads still has the shape it expects, which is the part a
    /// fixture cannot keep honest as PulseAudio changes.
    #[test]
    #[ignore = "live session: runs pactl against the sound server; cargo test -- --ignored"]
    fn listing_the_live_devices_does_not_crash() {
        for kind in [Direction::Output, Direction::Input] {
            for device in devices(&Helpers::default(), kind) {
                println!(
                    "{kind:?}: {} default={}",
                    device.description, device.is_default
                );
            }
        }
    }
}

#[cfg(test)]
mod stream_probe {
    use super::*;

    /// Reads whatever is playing on this machine right now.
    ///
    /// Asserts nothing — a session may be silent. What it proves is that the section walk still
    /// matches the shape PulseAudio actually emits, which a fixture cannot keep honest.
    #[test]
    #[ignore = "live session: runs pactl against the sound server; cargo test -- --ignored"]
    fn listing_the_live_streams_does_not_crash() {
        for stream in streams(&Helpers::default()) {
            println!(
                "stream #{} {} at {}% muted={}",
                stream.id, stream.name, stream.volume, stream.muted
            );
        }
    }
}
