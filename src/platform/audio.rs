//! Output and input volume, read through PulseAudio's own command-line client.
//!
//! Wayface links no audio library. A missing one would stop the whole shell from starting, which
//! contradicts audio being feature-local — the same reasoning that already keeps notification
//! sound playback on a spawned player rather than a linked library.
//!
//! What it does instead is subscribe. `pactl subscribe` is a long-lived child whose stdout is an
//! event stream, so this module joins the poll cycle like every other source and never samples on
//! a timer. A short query runs only when an event says something actually changed, so an idle
//! session spawns nothing at all. That is the same rule the status bar plan already applies to
//! compositor state: events trigger, a request resolves.

use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Child, ChildStdout, Command, Stdio};

/// The longest event line worth keeping. Real lines are far shorter; the cap only exists so a
/// misbehaving producer cannot grow the buffer without bound.
const MAX_LINE_BYTES: usize = 512;
const MAX_BUFFER_BYTES: usize = 8 * 1024;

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

/// A live subscription to PulseAudio's change events.
pub(crate) struct AudioEvents {
    child: Child,
    stdout: ChildStdout,
    buffer: Vec<u8>,
    /// Set while discarding an over-long line, so its tail is not mistaken for a new event.
    skipping: bool,
}

impl AudioEvents {
    /// Starts the subscription, or `None` when there is no PulseAudio client to start.
    pub(crate) fn start() -> Option<Self> {
        let mut child = Command::new("pactl")
            .arg("subscribe")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        set_nonblocking(stdout.as_raw_fd())?;
        Some(Self {
            child,
            stdout,
            buffer: Vec::with_capacity(MAX_LINE_BYTES),
            skipping: false,
        })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.stdout.as_raw_fd()
    }

    /// Reads whatever is ready and reports whether any of it was worth a refresh.
    ///
    /// `None` means the subscription ended and the caller should restart it — a PulseAudio
    /// restart must not require restarting Wayface, the same way a Hyprland restart does not.
    pub(crate) fn drain(&mut self) -> Option<bool> {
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

impl Drop for AudioEvents {
    /// The subscription is a child of this process and must not outlive it. Killing before
    /// reaping keeps a shutdown from blocking on a process that would otherwise never exit.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Sets an endpoint's volume, clamped to what a control can express.
///
/// Absolute rather than relative: a slider knows the value it wants, and a relative step would
/// drift from what the user is looking at if anything else adjusted the same device meanwhile.
pub(crate) fn set_volume(target: Endpoint, kind: Direction, percent: u8) -> bool {
    let percent = percent.min(100);
    run_command(
        kind.set_volume_command(),
        kind.name(),
        &format!("{percent}%"),
    )
    .is_some()
        && target.available
}

/// Flips an endpoint's mute state.
///
/// `toggle` rather than an explicit on/off: the daemon owns the current state, and computing the
/// opposite here would race anything else that muted the same device between the read and write.
pub(crate) fn toggle_mute(kind: Direction) -> bool {
    run_command(kind.set_mute_command(), kind.name(), "toggle").is_some()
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
}

/// Runs one `pactl` command with literal arguments. No shell, and the only caller-supplied part
/// is a percentage this module formatted itself.
fn run_command(command: &str, target: &str, value: &str) -> Option<()> {
    let status = Command::new("pactl")
        .arg(command)
        .arg(target)
        .arg(value)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    status.success().then_some(())
}

/// Reads both endpoints. Runs only in response to an event, never on a timer.
pub(crate) fn query() -> AudioState {
    AudioState {
        sink: query_endpoint("get-sink-volume", "get-sink-mute", DEFAULT_SINK),
        source: query_endpoint("get-source-volume", "get-source-mute", DEFAULT_SOURCE),
    }
}

/// One endpoint's volume and mute state.
///
/// A query that fails leaves the endpoint unavailable rather than reporting a plausible zero: no
/// answer and "silent" are different facts, and only one of them is worth showing as a reading.
fn query_endpoint(volume_command: &str, mute_command: &str, target: &str) -> Endpoint {
    let Some(volume) = run(volume_command, target)
        .as_deref()
        .and_then(parse_volume)
    else {
        return Endpoint::default();
    };
    Endpoint {
        volume,
        muted: run(mute_command, target)
            .as_deref()
            .and_then(parse_mute)
            .unwrap_or(false),
        available: true,
    }
}

/// Runs one `pactl` query with literal arguments. No shell, and nothing here is caller-supplied.
fn run(command: &str, target: &str) -> Option<String> {
    let output = Command::new("pactl")
        .arg(command)
        .arg(target)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// Marks a descriptor non-blocking, so a read on an empty pipe returns rather than stalling the
/// one event loop this process has.
fn set_nonblocking(fd: RawFd) -> Option<()> {
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    const O_NONBLOCK: i32 = 0o4000;

    unsafe extern "C" {
        fn fcntl(fd: RawFd, command: i32, ...) -> i32;
    }

    // SAFETY: `fd` is owned by the caller and outlives this call; both commands take an int.
    let flags = unsafe { fcntl(fd, F_GETFL) };
    if flags < 0 {
        return None;
    }
    // SAFETY: as above.
    if unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) } < 0 {
        return None;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
