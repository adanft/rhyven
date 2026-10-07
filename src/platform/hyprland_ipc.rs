//! Hyprland's request and event sockets.
//!
//! The event stream says *that* something changed; a request says *what* the state now is. That
//! split is deliberate: the v2 workspace events carry an id and a name but not the output a
//! workspace belongs to, and a mapping rebuilt from event history drifts the moment one event is
//! missed. Events trigger, requests resolve.
//!
//! Everything here is feature-local. Without the compositor, without its sockets, or with a
//! stream that closes, the workspace module is empty and nothing else is affected.

use std::env;
use std::ffi::{OsString, c_char, c_int, c_void};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use super::descriptor::{CLOEXEC, NONBLOCK};

const AF_UNIX: c_int = 1;
const SOCK_STREAM: c_int = 1;
/// One event line cannot legitimately approach this. A longer one is discarded up to its
/// terminator rather than grown, so a stuck writer cannot make the buffer the failure.
const MAX_LINE_BYTES: usize = 4 * 1024;
const MAX_BUFFER_BYTES: usize = 64 * 1024;
/// A request reply lists every workspace and monitor. Bounded for the same reason.
const MAX_REPLY_BYTES: usize = 1024 * 1024;

/// How long one request may take before it is abandoned.
///
/// The compositor answers these in well under a millisecond. A socket that accepts the
/// connection and then never replies is the case this exists for: without a deadline the read
/// blocks forever, and the worker thread behind it stops taking any further demand, so the
/// workspaces freeze permanently rather than going briefly stale.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

#[repr(C)]
struct SockAddrUn {
    sun_family: u16,
    sun_path: [c_char; 108],
}

unsafe extern "C" {
    fn socket(domain: c_int, type_: c_int, protocol: c_int) -> c_int;
    fn connect(fd: c_int, addr: *const c_void, len: u32) -> c_int;
}

/// Where the compositor's two sockets live for this session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SocketPaths {
    pub request: PathBuf,
    pub event: PathBuf,
}

/// The only events worth reacting to. The eight state-changing ones all mean the same thing —
/// re-read the state — so they are not distinguished further; `Urgent` alone carries a payload,
/// since resolving it to a workspace needs the client address the event names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HyprEvent {
    StateChanged,
    WorkspaceChanged,
    FocusedWorkspace {
        output: String,
        workspace: i32,
    },
    /// A client requested attention while unfocused. `address` is Hyprland's bare hex form (no
    /// `0x`) — the same shape the event socket uses for every address-carrying event.
    Urgent {
        address: String,
    },
    /// Focus landed on a window, and this is what its title bar says. Empty when focus landed on
    /// nothing — the payload is a bare comma then — which is a title to clear, not to keep.
    ActiveWindow {
        title: String,
    },
    /// The v2 twin of the above: the focused client's address, for matching later title changes
    /// to the window that actually holds focus. Still a state change like it always was — the
    /// route must go on re-reading workspaces when it arrives.
    ActiveClient {
        address: String,
    },
    /// A window's title changed in place. Whose, is the address's business: only the one holding
    /// focus is worth repainting a bar for.
    WindowTitle {
        address: String,
        title: String,
    },
}

/// Resolves the socket directory, preferring the runtime directory and falling back to `/tmp`
/// exactly as Hyprland itself does.
///
/// The environment's signature is only a hint. A process launched from something older than the
/// current compositor — a terminal multiplexer's server, typically — carries the signature of an
/// instance that no longer exists, and Hyprland leaves the dead instance's directory behind. So
/// the named directory only counts when its request socket is actually present, and when it is
/// not, the remaining instances are searched — the one whose lock file names the display this
/// process draws on first, because the compositor painting these surfaces is by definition the
/// one whose workspaces belong on this bar.
///
/// A test build resolves nothing. Its binary runs inside the developer's own session, where the
/// search below finds — and connects to — the compositor they are working in; and the runtime
/// directory and `/tmp` are not the test's to replace. Tests exercise resolution through
/// [`paths_from_environment`] and [`resolve_paths`] and hand a runtime the paths they want.
pub(crate) fn socket_paths() -> Option<SocketPaths> {
    if cfg!(test) {
        return None;
    }
    paths_from_environment(
        env::var_os("HYPRLAND_INSTANCE_SIGNATURE"),
        env::var_os("XDG_RUNTIME_DIR"),
        env::var_os("WAYLAND_DISPLAY"),
        // A connection, not existence: a compositor killed outright leaves its socket file
        // behind, and a file nobody listens on would win over the instance actually running.
        |directory| UnixStream::connect(directory.join(".socket.sock")).is_ok(),
        discover_instances,
    )
}

/// The environment's three values, as [`socket_paths`] reads them, turned into a resolution: a
/// signature or display that is not UTF-8 names nothing, and discovered instances are ordered
/// against the display's bare socket name. The socket test and the instance listing are handed
/// in, so this runs without touching a socket or a directory.
fn paths_from_environment(
    signature: Option<OsString>,
    runtime_dir: Option<OsString>,
    display: Option<OsString>,
    has_socket: impl Fn(&std::path::Path) -> bool,
    discover: impl Fn(&std::path::Path) -> Vec<InstanceCandidate>,
) -> Option<SocketPaths> {
    let signature = signature.and_then(|raw| raw.into_string().ok());
    let runtime_dir = runtime_dir.map(PathBuf::from);
    let display = display.and_then(|raw| raw.into_string().ok());
    resolve_paths(
        signature.as_deref(),
        runtime_dir.as_deref(),
        has_socket,
        |base| prioritize_instances(discover(base), display.as_deref().map(socket_name)),
    )
}

/// The pure half of resolution. It takes the environment, the socket test, and the instance
/// listing as arguments so a test never has to mutate process-wide state to exercise it.
pub(crate) fn resolve_paths(
    signature: Option<&str>,
    runtime_dir: Option<&std::path::Path>,
    has_socket: impl Fn(&std::path::Path) -> bool,
    instances: impl Fn(&std::path::Path) -> Vec<PathBuf>,
) -> Option<SocketPaths> {
    let bases: Vec<PathBuf> = runtime_dir
        .map(|base| base.join("hypr"))
        .into_iter()
        .chain(std::iter::once(PathBuf::from("/tmp/hypr")))
        .collect();
    let named = signature
        .filter(|signature| !signature.is_empty())
        .and_then(|signature| {
            bases
                .iter()
                .map(|base| base.join(signature))
                .find(|directory| has_socket(directory))
        });
    let directory = named.or_else(|| {
        bases
            .iter()
            .flat_map(|base| instances(base))
            .find(|directory| has_socket(directory))
    })?;
    Some(SocketPaths {
        request: directory.join(".socket.sock"),
        event: directory.join(".socket2.sock"),
    })
}

/// One discovered instance directory and the facts that order it.
#[derive(Debug)]
pub(crate) struct InstanceCandidate {
    pub directory: PathBuf,
    /// The Wayland display named by the instance's lock file, when readable.
    pub display: Option<String>,
    /// When the instance's request socket was created.
    pub modified: std::time::SystemTime,
}

/// Every instance directory under one base that has a request socket at all.
fn discover_instances(base: &std::path::Path) -> Vec<InstanceCandidate> {
    let Ok(entries) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter_map(|path| {
            let modified = std::fs::metadata(path.join(".socket.sock"))
                .ok()?
                .modified()
                .ok()?;
            Some(InstanceCandidate {
                display: lock_display(&path),
                directory: path,
                modified,
            })
        })
        .collect()
}

/// The display an instance serves, from the second line of its lock file. Bounded, like every
/// other read in this module, though a legitimate lock is two short lines.
fn lock_display(directory: &std::path::Path) -> Option<String> {
    let file = std::fs::File::open(directory.join("hyprland.lock")).ok()?;
    let mut text = String::new();
    file.take(MAX_LINE_BYTES as u64)
        .read_to_string(&mut text)
        .ok()?;
    let name = text.lines().nth(1)?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Orders discovered instances: the one serving this process's own display first — that
/// compositor paints these very surfaces, so the pairing is a fact rather than a guess — and
/// newest first among the rest, which is only reached when no lock file settles it.
pub(crate) fn prioritize_instances(
    mut candidates: Vec<InstanceCandidate>,
    display: Option<&str>,
) -> Vec<PathBuf> {
    candidates.sort_by_key(|candidate| {
        let mismatched = match (display, candidate.display.as_deref()) {
            (Some(ours), Some(theirs)) => ours != theirs,
            _ => true,
        };
        (mismatched, std::cmp::Reverse(candidate.modified))
    });
    candidates
        .into_iter()
        .map(|candidate| candidate.directory)
        .collect()
}

/// `WAYLAND_DISPLAY` may be an absolute path, but a lock file always names the bare socket.
fn socket_name(display: &str) -> &str {
    display.rsplit('/').next().unwrap_or(display)
}

/// Classifies one event line. Unknown events are ignored without diagnostics: Hyprland emits
/// many, and reporting each one would be its own log flood.
pub(crate) fn classify(line: &str) -> Option<HyprEvent> {
    const WATCHED: [&str; 8] = [
        "workspacev2",
        "createworkspacev2",
        "destroyworkspacev2",
        "moveworkspacev2",
        "renameworkspace",
        "focusedmonv2",
        "monitoraddedv2",
        "monitorremoved",
    ];
    let (name, payload) = line.split_once(">>")?;
    if name == "urgent" {
        let address = payload.split(',').next().unwrap_or_default();
        return (!address.is_empty()).then(|| HyprEvent::Urgent {
            address: address.to_owned(),
        });
    }
    // Focus landing on nothing is reported by its own event with no payload to read.
    if name == "closewindow" {
        return Some(HyprEvent::StateChanged);
    }
    // The pair one focus change emits: v1 carries `class,title`, v2 the address. The title is
    // everything after the first comma, because a comma in a window's own title is the window's.
    if name == "activewindow" {
        let title = payload.split_once(',').map_or("", |(_, title)| title);
        return Some(HyprEvent::ActiveWindow {
            title: title.to_owned(),
        });
    }
    if name == "activewindowv2" {
        return Some(HyprEvent::ActiveClient {
            address: payload.trim().to_owned(),
        });
    }
    if name == "windowtitlev2" {
        let (address, title) = payload.split_once(',')?;
        return Some(HyprEvent::WindowTitle {
            address: address.to_owned(),
            title: title.to_owned(),
        });
    }
    if name == "focusedmonv2" {
        let (output, workspace) = payload.split_once(',')?;
        return Some(HyprEvent::FocusedWorkspace {
            output: (!output.is_empty()).then(|| output.to_owned())?,
            workspace: workspace.trim().parse().ok()?,
        });
    }
    if name == "workspacev2" {
        return Some(HyprEvent::WorkspaceChanged);
    }
    WATCHED.contains(&name).then_some(HyprEvent::StateChanged)
}

/// The event stream, read without blocking and parsed line by line.
#[derive(Debug)]
pub(crate) struct EventStream {
    stream: UnixStream,
    buffer: Vec<u8>,
    /// Set while discarding an over-long line, so its tail is not mistaken for a new event.
    skipping: bool,
}

impl EventStream {
    pub(crate) fn connect(paths: &SocketPaths) -> Option<Self> {
        Some(Self {
            stream: connect_nonblocking(&paths.event)?,
            buffer: Vec::with_capacity(MAX_LINE_BYTES),
            skipping: false,
        })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    /// Reads whatever is ready and returns the events in it. `None` means the stream ended and
    /// the caller should reconnect.
    pub(crate) fn drain(&mut self) -> Option<Vec<HyprEvent>> {
        let mut chunk = [0_u8; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(count) => {
                    if let Some(bytes) = chunk.get(..count) {
                        self.absorb(bytes);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        Some(self.take_events())
    }

    fn absorb(&mut self, bytes: &[u8]) {
        if self.buffer.len().saturating_add(bytes.len()) > MAX_BUFFER_BYTES {
            self.buffer.clear();
            self.skipping = true;
        }
        self.buffer.extend_from_slice(bytes);
    }

    fn take_events(&mut self) -> Vec<HyprEvent> {
        let mut events = Vec::new();
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=position).collect();
            if std::mem::take(&mut self.skipping) {
                continue;
            }
            if line.len() > MAX_LINE_BYTES {
                continue;
            }
            if let Ok(text) = std::str::from_utf8(&line[..line.len() - 1])
                && let Some(event) = classify(text)
            {
                events.push(event);
            }
        }
        // A partial line longer than any legitimate event is dropped along with its remainder.
        if self.buffer.len() > MAX_LINE_BYTES {
            self.buffer.clear();
            self.skipping = true;
        }
        events
    }
}

/// Sends one request and returns its reply. Requests are short and infrequent — one per change,
/// never on a timer — so a blocking round trip is acceptable where a poll loop stall would not be.
pub(crate) fn request(paths: &SocketPaths, command: &str) -> Option<String> {
    request_within(paths, command, REQUEST_TIMEOUT)
}

/// The request itself, with its deadline supplied so a test need not wait the real one out.
fn request_within(paths: &SocketPaths, command: &str, timeout: Duration) -> Option<String> {
    let mut stream = UnixStream::connect(&paths.request).ok()?;
    // Both directions, because a compositor that stops draining its side stalls the write just
    // as completely as one that never answers stalls the read.
    stream.set_write_timeout(Some(timeout)).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.write_all(command.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut reply = Vec::new();
    Read::by_ref(&mut stream)
        .take(MAX_REPLY_BYTES as u64 + 1)
        .read_to_end(&mut reply)
        .ok()?;
    (reply.len() <= MAX_REPLY_BYTES)
        .then(|| String::from_utf8(reply).ok())
        .flatten()
}

/// Extracts the workspaces of one output from a `j/workspaces` reply.
///
/// Parsed by splitting rather than through a JSON library, matching how the notification runtime
/// already reads `j/monitors`. The reply comes from the compositor on a session-private socket,
/// and every field is validated before use.
pub(crate) fn parse_workspaces(reply: &str) -> Vec<(i32, String, String, u32)> {
    reply
        .split('{')
        .skip(1)
        .filter_map(|object| {
            let id = field(object, "\"id\":")?.trim().parse::<i32>().ok()?;
            let name = quoted(object, "\"name\":")?;
            let monitor = quoted(object, "\"monitor\":")?;
            // Unlike id/monitor above, a missing or malformed window count is not fatal: it is
            // only a display hint, and defaulting to zero renders as an empty workspace rather
            // than dropping the workspace's pill from the bar entirely.
            let windows = field(object, "\"windows\":")
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            // A workspace with no output cannot be placed on any bar, and negative ids are
            // Hyprland's special workspaces, which this bar deliberately never shows.
            (id > 0 && !monitor.is_empty()).then_some((id, name, monitor, windows))
        })
        .collect()
}

/// Extracts each monitor's active workspace id from a `j/monitors` reply.
///
/// `activeWorkspace` is a nested object, so splitting the reply on braces would separate a
/// monitor's name from its own active id. Splitting on the key itself keeps them paired: the
/// name is the last one before the key, and the id is the first one after it.
pub(crate) fn parse_active_workspaces(reply: &str) -> Vec<(String, i32)> {
    let mut segments = reply.split("\"activeWorkspace\"");
    let mut preceding = segments.next().unwrap_or_default();
    let mut active = Vec::new();
    for segment in segments {
        if let Some(monitor) = last_quoted(preceding, "\"name\":")
            && let Some(id) = field(segment, "\"id\":").and_then(|id| id.trim().parse::<i32>().ok())
            && !monitor.is_empty()
        {
            active.push((monitor, id));
        }
        preceding = segment;
    }
    active
}

/// Resolves each pending urgent client address to its current workspace id from a `j/clients`
/// reply. The addresses come from raw `urgent>>ADDRESS` events; an address the reply does not
/// name — the client closed between the event and the snapshot — simply resolves to nothing.
///
/// Splitting on the `"address"` key — not on `{` — is deliberate and for the same reason
/// [`parse_active_workspaces`] splits on `"activeWorkspace"`: each client's `workspace` is a
/// nested object, so slicing on braces alone would separate a client's own fields from its
/// workspace id. Splitting on the key keeps them paired: everything between one client's
/// `"address"` and the next belongs to that one client, `workspace.id` included.
pub(crate) fn resolve_urgent_workspaces(reply: &str, addresses: &[String]) -> Vec<i32> {
    reply
        .split("\"address\":")
        .skip(1)
        .filter_map(|segment| {
            let candidate = segment.split('"').nth(1)?;
            addresses
                .iter()
                .any(|address| same_client_address(candidate, address))
                .then(|| field(segment, "\"id\":")?.trim().parse::<i32>().ok())
                .flatten()
        })
        .collect()
}

/// Whether two hex client addresses name the same client. A `j/clients` reply's `address` field
/// carries a `0x` prefix the event socket's bare-hex form does not, and hex admits case and
/// leading-zero variation, so both sides are normalized before comparing.
fn same_client_address(reply_form: &str, event_form: &str) -> bool {
    fn bare(address: &str) -> &str {
        let stripped = address
            .strip_prefix("0x")
            .or_else(|| address.strip_prefix("0X"))
            .unwrap_or(address);
        stripped.trim_start_matches('0')
    }
    bare(reply_form).eq_ignore_ascii_case(bare(event_form))
}

fn field<'a>(object: &'a str, key: &str) -> Option<&'a str> {
    object
        .split(key)
        .nth(1)?
        .split([',', '}'])
        .next()
        .map(str::trim)
}

/// The last value for `key` in a segment, which is the one belonging to the object the segment
/// ends inside.
fn last_quoted(segment: &str, key: &str) -> Option<String> {
    segment
        .rsplit(key)
        .next()
        .filter(|_| segment.contains(key))?
        .split('"')
        .nth(1)
        .map(str::to_owned)
}

fn quoted(object: &str, key: &str) -> Option<String> {
    object
        .split(key)
        .nth(1)?
        .split('"')
        .nth(1)
        .map(str::to_owned)
}

fn connect_nonblocking(path: &std::path::Path) -> Option<UnixStream> {
    let path = path.to_str()?;
    if path.len() >= 108 {
        return None;
    }
    // SAFETY: the descriptor is owned from here and closed by UnixStream.
    let fd = unsafe { socket(AF_UNIX, SOCK_STREAM | NONBLOCK | CLOEXEC, 0) };
    if fd < 0 {
        return None;
    }
    // SAFETY: socket() returned an exclusively owned descriptor.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut address = SockAddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0; 108],
    };
    for (slot, byte) in address.sun_path.iter_mut().zip(path.as_bytes()) {
        *slot = *byte as c_char;
    }
    // SAFETY: the address is fully initialized for this call and the descriptor is live.
    let result = unsafe {
        connect(
            owned.as_raw_fd(),
            (&raw const address).cast(),
            std::mem::size_of::<SockAddrUn>() as u32,
        )
    };
    // The event socket accepts immediately; a pending connect here means something is wrong.
    (result == 0).then(|| UnixStream::from(owned))
}

#[cfg(test)]
mod tests {

    /// A compositor that accepts the connection and never answers must not hold the caller.
    ///
    /// This is the failure the snapshot worker cannot survive on its own: its thread is the one
    /// blocked, so every later reading queues behind a request that will never return, and the
    /// workspaces freeze rather than going briefly stale.
    #[test]
    fn a_request_that_is_never_answered_gives_up_instead_of_blocking() {
        let path = std::env::temp_dir().join(format!(
            "rhyven-hypr-silent-{}-{:?}.sock",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("test socket");
        let accepted = std::thread::spawn(move || {
            // Held open and deliberately silent for longer than the deadline under test.
            let peer = listener.accept().map(|(stream, _)| stream);
            std::thread::sleep(Duration::from_millis(150));
            drop(peer);
        });

        let paths = SocketPaths {
            request: path.clone(),
            event: path.clone(),
        };
        let started = std::time::Instant::now();
        let reply = request_within(&paths, "j/monitors", Duration::from_millis(50));
        let waited = started.elapsed();

        assert!(reply.is_none());
        assert!(
            waited < Duration::from_millis(120),
            "gave up after {waited:?}, so the deadline did not apply"
        );
        accepted.join().expect("test listener");
        let _ = std::fs::remove_file(&path);
    }
    use super::*;

    #[test]
    fn only_state_changing_events_are_watched() {
        for line in [
            "workspacev2>>3,three",
            "createworkspacev2>>4,four",
            "destroyworkspacev2>>4,four",
            "moveworkspacev2>>4,four,DP-1",
            "renameworkspace>>4,renamed",
            "focusedmonv2>>DP-1,3",
            "monitoraddedv2>>1,DP-2,Example",
            "monitorremoved>>DP-2",
        ] {
            let expected = match line {
                "workspacev2>>3,three" => HyprEvent::WorkspaceChanged,
                "focusedmonv2>>DP-1,3" => HyprEvent::FocusedWorkspace {
                    output: "DP-1".into(),
                    workspace: 3,
                },
                _ => HyprEvent::StateChanged,
            };
            assert_eq!(classify(line), Some(expected), "{line}");
        }

        // Hyprland emits many events a bar has no use for. Ignoring them silently is the point.
        for line in [
            "openwindow>>abc,1,kitty,shell",
            "submap>>resize",
            "",
            ">>orphan",
            "workspace>>3",
        ] {
            assert_eq!(classify(line), None, "{line}");
        }
    }

    #[test]
    fn focusedmonv2_requires_a_typed_output_and_workspace_payload() {
        assert_eq!(
            classify("focusedmonv2>>DP-1,3"),
            Some(HyprEvent::FocusedWorkspace {
                output: "DP-1".into(),
                workspace: 3
            })
        );
        for line in [
            "focusedmonv2>>DP-1",
            "focusedmonv2>>,3",
            "focusedmonv2>>DP-1,nope",
        ] {
            assert_eq!(classify(line), None, "{line}");
        }
    }

    #[test]
    fn a_window_closing_is_a_reason_to_look_again() {
        // The event carries no payload this shell reads; it only marks state as stale.
        assert_eq!(classify("closewindow>>abc"), Some(HyprEvent::StateChanged));
        assert_eq!(
            classify("activewindowv2>>abc"),
            Some(HyprEvent::ActiveClient {
                address: "abc".into()
            })
        );
        // The v1 twin carries what the title bar says, comma and all: the split is at the first
        // comma because any further one belongs to the window's own title.
        assert_eq!(
            classify("activewindow>>firefox,Docs, and more - Firefox"),
            Some(HyprEvent::ActiveWindow {
                title: "Docs, and more - Firefox".into()
            })
        );
        // Focus on nothing is a bare comma or nothing at all, and both clear rather than keep.
        assert_eq!(
            classify("activewindow>>,"),
            Some(HyprEvent::ActiveWindow { title: "".into() })
        );
        assert_eq!(
            classify("activewindow>>"),
            Some(HyprEvent::ActiveWindow { title: "".into() })
        );
        assert_eq!(
            classify("windowtitlev2>>5c32,New Tab - Firefox"),
            Some(HyprEvent::WindowTitle {
                address: "5c32".into(),
                title: "New Tab - Firefox".into()
            })
        );
        // A title event that names no window matches no window.
        assert_eq!(classify("windowtitlev2>>notitle"), None);
    }

    #[test]
    fn the_v1_workspace_event_is_not_mistaken_for_its_v2_form() {
        // `workspace` and `workspacev2` differ only in suffix, and only the v2 form carries the
        // id this bar needs.
        assert_eq!(classify("workspace>>3"), None);
        assert_eq!(
            classify("workspacev2>>3,three"),
            Some(HyprEvent::WorkspaceChanged)
        );
    }

    #[test]
    fn an_urgent_event_carries_its_raw_client_address() {
        assert_eq!(
            classify("urgent>>5c3287b0a690"),
            Some(HyprEvent::Urgent {
                address: "5c3287b0a690".to_owned()
            })
        );
    }

    #[test]
    fn an_urgent_event_with_no_address_is_ignored() {
        assert_eq!(classify("urgent>>"), None);
        assert_eq!(classify("urgent"), None);
    }

    const WORKSPACES: &str = r#"[{"id": 1, "name": "1", "monitor": "DP-1", "windows": 2},
        {"id": 2, "name": "web", "monitor": "DP-1", "windows": 0},
        {"id": 5, "name": "5", "monitor": "HDMI-A-1", "windows": 1},
        {"id": -99, "name": "special:magic", "monitor": "DP-1", "windows": 1}]"#;

    const MONITORS: &str = r#"[{"id": 0, "name": "DP-1", "focused": true,
          "activeWorkspace": {"id": 2, "name": "web"}},
        {"id": 1, "name": "HDMI-A-1", "focused": false,
          "activeWorkspace": {"id": 5, "name": "5"}}]"#;

    // A real `hyprctl -j clients` capture, trimmed to the fields this module reads plus enough
    // surrounding noise to prove the split-on-key technique isn't only correct by accident for a
    // single entry.
    const CLIENTS: &str = r#"[{"address": "0x55c55ca53e20", "mapped": true, "hidden": false,
          "workspace": {"id": 8, "name": "8"}, "floating": false, "monitor": 0,
          "class": "firefox", "focusHistoryID": 9, "stableId": "0x1"},
        {"address": "0x1a2b3c4d5e6f", "mapped": true, "hidden": false,
          "workspace": {"id": 3, "name": "3"}, "floating": false, "monitor": 1,
          "class": "kitty", "focusHistoryID": 0, "stableId": "0x2"}]"#;

    #[test]
    fn workspaces_carry_their_output_and_skip_special_ones() {
        let parsed = parse_workspaces(WORKSPACES);

        assert_eq!(
            parsed,
            vec![
                (1, "1".to_owned(), "DP-1".to_owned(), 2),
                (2, "web".to_owned(), "DP-1".to_owned(), 0),
                (5, "5".to_owned(), "HDMI-A-1".to_owned(), 1),
            ]
        );
        // A special workspace is a compositor mechanism, not somewhere a click should take you.
        assert!(!parsed.iter().any(|(id, _, _, _)| *id < 0));
    }

    #[test]
    fn a_missing_or_malformed_window_count_defaults_to_zero_rather_than_dropping_the_workspace() {
        assert_eq!(
            parse_workspaces(r#"[{"id": 1, "name": "1", "monitor": "DP-1"}]"#),
            vec![(1, "1".to_owned(), "DP-1".to_owned(), 0)]
        );
        assert_eq!(
            parse_workspaces(r#"[{"id": 1, "name": "1", "monitor": "DP-1", "windows": "many"}]"#),
            vec![(1, "1".to_owned(), "DP-1".to_owned(), 0)]
        );
    }

    #[test]
    fn each_monitor_reports_its_own_active_workspace() {
        assert_eq!(
            parse_active_workspaces(MONITORS),
            vec![("DP-1".to_owned(), 2), ("HDMI-A-1".to_owned(), 5)]
        );
    }

    #[test]
    fn a_malformed_reply_yields_nothing_rather_than_guesses() {
        for reply in [
            "",
            "[]",
            "not json",
            "[{}]",
            r#"[{"id": "x", "name": "1"}]"#,
        ] {
            assert!(parse_workspaces(reply).is_empty(), "{reply}");
            assert!(parse_active_workspaces(reply).is_empty(), "{reply}");
        }
        // A workspace with no monitor cannot be placed on any bar.
        assert!(parse_workspaces(r#"[{"id": 1, "name": "1", "monitor": ""}]"#).is_empty());
    }

    #[test]
    fn a_known_addresses_workspace_id_is_resolved_from_clients() {
        // A raw event line carries the bare form; the reply carries `0x`. Both resolve.
        assert_eq!(
            resolve_urgent_workspaces(CLIENTS, &["55c55ca53e20".to_owned()]),
            vec![8]
        );
        assert_eq!(
            resolve_urgent_workspaces(CLIENTS, &["0x55c55ca53e20".to_owned()]),
            vec![8]
        );
        // Proves the split-on-key technique isn't only correct for the first entry.
        assert_eq!(
            resolve_urgent_workspaces(CLIENTS, &["1a2b3c4d5e6f".to_owned()]),
            vec![3]
        );
    }

    #[test]
    fn address_comparison_ignores_hex_case() {
        assert_eq!(
            resolve_urgent_workspaces(CLIENTS, &["55C55CA53E20".to_owned()]),
            vec![8]
        );
        assert_eq!(
            resolve_urgent_workspaces(CLIENTS, &["0X1A2B3C4D5E6F".to_owned()]),
            vec![3]
        );
    }

    #[test]
    fn every_pending_address_resolves_to_its_own_workspace() {
        // Two urgent events coalesced into one snapshot must both resolve, and an unknown
        // address alongside them takes nothing away from the ones that are known.
        assert_eq!(
            resolve_urgent_workspaces(
                CLIENTS,
                &[
                    "55c55ca53e20".to_owned(),
                    "deadbeef".to_owned(),
                    "1a2b3c4d5e6f".to_owned(),
                ]
            ),
            vec![8, 3]
        );
    }

    #[test]
    fn an_unknown_address_resolves_to_nothing() {
        // The client closed between the event and the snapshot. Urgency is a hint the bar can
        // afford to miss, so this is silence rather than an error.
        assert!(resolve_urgent_workspaces(CLIENTS, &["deadbeef".to_owned()]).is_empty());
    }

    #[test]
    fn a_malformed_clients_reply_yields_nothing_rather_than_guesses() {
        for reply in [
            "",
            "[]",
            "not json",
            "[{}]",
            r#"[{"address": "0x55c55ca53e20"}]"#,
        ] {
            assert!(
                resolve_urgent_workspaces(reply, &["55c55ca53e20".to_owned()]).is_empty(),
                "{reply}"
            );
        }
    }

    /// No instance listing, so only the environment's signature can resolve.
    fn no_instances(_: &std::path::Path) -> Vec<PathBuf> {
        Vec::new()
    }

    #[test]
    fn resolution_prefers_the_runtime_directory_and_falls_back_to_tmp() {
        let runtime = std::path::Path::new("/run/user/1000");
        let expected = runtime.join("hypr").join("abc");

        let paths = resolve_paths(
            Some("abc"),
            Some(runtime),
            |path| path == expected,
            no_instances,
        )
        .expect("the runtime directory resolves");
        assert_eq!(paths.event, expected.join(".socket2.sock"));
        assert_eq!(paths.request, expected.join(".socket.sock"));

        // With no runtime directory present, Hyprland's own legacy location is used.
        let legacy = PathBuf::from("/tmp/hypr/abc");
        let fallen_back = resolve_paths(
            Some("abc"),
            Some(runtime),
            |path| path == legacy,
            no_instances,
        )
        .expect("the legacy directory resolves");
        assert_eq!(fallen_back.event, legacy.join(".socket2.sock"));
    }

    #[test]
    fn without_a_compositor_there_is_nothing_to_connect_to() {
        // An absent or empty signature is not an error: it means no Hyprland, and the bar keeps
        // its clock and indicator.
        assert_eq!(
            resolve_paths(
                Some(""),
                Some(std::path::Path::new("/run")),
                |_| true,
                no_instances
            ),
            None
        );
        assert_eq!(
            resolve_paths(Some("abc"), None, |_| false, no_instances),
            None
        );
        assert_eq!(
            resolve_paths(
                Some("abc"),
                Some(std::path::Path::new("/run")),
                |_| false,
                no_instances
            ),
            None
        );
        assert_eq!(
            resolve_paths(
                None,
                Some(std::path::Path::new("/run")),
                |_| true,
                no_instances
            ),
            None
        );
    }

    #[test]
    fn a_dead_signature_falls_back_to_the_live_instance() {
        // The environment names an instance whose directory is still on disk but whose socket is
        // gone — the compositor restarted, and this process was launched from something older.
        // The one directory that still has a socket wins over the named one.
        let runtime = std::path::Path::new("/run/user/1000");
        let dead = runtime.join("hypr").join("dead");
        let live = runtime.join("hypr").join("live");

        let paths = resolve_paths(
            Some("dead"),
            Some(runtime),
            |path| path == live,
            |base| vec![base.join("live"), base.join("dead")],
        )
        .expect("the live instance resolves");

        assert_eq!(paths.request, live.join(".socket.sock"));
        assert_ne!(paths.request, dead.join(".socket.sock"));
    }

    #[test]
    fn discovery_works_without_any_signature_at_all() {
        // Launched from an environment that never saw Hyprland — a bare TTY service, a stale
        // multiplexer scrubbed of the variable — the bar still finds the live instance.
        let runtime = std::path::Path::new("/run/user/1000");
        let live = runtime.join("hypr").join("live");

        let paths = resolve_paths(
            None,
            Some(runtime),
            |path| path == live,
            |base| vec![base.join("live")],
        )
        .expect("discovery resolves");

        assert_eq!(paths.event, live.join(".socket2.sock"));
    }

    fn candidate(directory: &str, display: Option<&str>, age_seconds: u64) -> InstanceCandidate {
        InstanceCandidate {
            directory: directory.into(),
            display: display.map(str::to_owned),
            modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(age_seconds),
        }
    }

    #[test]
    fn the_instance_serving_this_display_beats_a_newer_one() {
        // A nested compositor is newer, but it is not the one painting these surfaces. The
        // pairing through the lock file is a fact; recency is only a guess.
        let ordered = prioritize_instances(
            vec![
                candidate("/run/hypr/nested", Some("wayland-2"), 100),
                candidate("/run/hypr/mine", Some("wayland-1"), 1),
            ],
            Some("wayland-1"),
        );

        assert_eq!(ordered[0], PathBuf::from("/run/hypr/mine"));
    }

    #[test]
    fn without_a_display_to_match_the_newest_instance_wins() {
        let ordered = prioritize_instances(
            vec![
                candidate("/run/hypr/old", None, 1),
                candidate("/run/hypr/new", None, 100),
            ],
            None,
        );

        assert_eq!(ordered[0], PathBuf::from("/run/hypr/new"));
    }

    #[test]
    fn an_unreadable_lock_defers_to_an_instance_that_names_the_display() {
        // A candidate whose lock could not be read might still be the right one, so it stays in
        // the list — but one that provably serves this display is asked first.
        let ordered = prioritize_instances(
            vec![
                candidate("/run/hypr/lockless", None, 100),
                candidate("/run/hypr/mine", Some("wayland-1"), 1),
            ],
            Some("wayland-1"),
        );

        assert_eq!(
            ordered,
            vec![
                PathBuf::from("/run/hypr/mine"),
                PathBuf::from("/run/hypr/lockless"),
            ]
        );
    }

    #[test]
    fn an_absolute_display_still_matches_the_lock_files_bare_name() {
        assert_eq!(socket_name("/run/user/1000/wayland-1"), "wayland-1");
        assert_eq!(socket_name("wayland-1"), "wayland-1");
    }

    #[test]
    fn a_live_named_instance_is_never_second_guessed() {
        // Discovery is a fallback, not an override: when the environment's signature still has a
        // live socket, another live instance — a nested compositor, say — must not steal it.
        let runtime = std::path::Path::new("/run/user/1000");
        let named = runtime.join("hypr").join("mine");

        let paths = resolve_paths(
            Some("mine"),
            Some(runtime),
            |_| true,
            |base| vec![base.join("other")],
        )
        .expect("the named instance resolves");

        assert_eq!(paths.request, named.join(".socket.sock"));
    }

    /// One discovered instance under `base`, as its directory listing would report it.
    fn discovered(
        base: &std::path::Path,
        name: &str,
        display: Option<&str>,
        age_seconds: u64,
    ) -> InstanceCandidate {
        InstanceCandidate {
            directory: base.join(name),
            display: display.map(str::to_owned),
            modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(age_seconds),
        }
    }

    /// `a` and a byte no UTF-8 string holds, which an environment variable can.
    fn not_utf8() -> OsString {
        std::os::unix::ffi::OsStringExt::from_vec(vec![b'a', 0xff])
    }

    #[test]
    fn the_environment_names_the_instance_it_resolves() {
        let runtime = std::path::Path::new("/run/user/1000");
        let named = runtime.join("hypr").join("abc");

        let paths = paths_from_environment(
            Some("abc".into()),
            Some(runtime.into()),
            Some("wayland-1".into()),
            |path| path == named,
            |_| panic!("a live named instance needs no search"),
        )
        .expect("the named instance resolves");

        assert_eq!(paths.request, named.join(".socket.sock"));
        assert_eq!(paths.event, named.join(".socket2.sock"));
    }

    #[test]
    fn discovery_is_ordered_against_the_displays_bare_name() {
        // No signature and two live instances: the one whose lock names this process's display
        // wins over a newer one — and the display reaches that comparison as the bare name a
        // lock file holds, though the environment gave it as a path.
        let runtime = std::path::Path::new("/run/user/1000");

        let paths = paths_from_environment(
            None,
            Some(runtime.into()),
            Some("/run/user/1000/wayland-1".into()),
            |_| true,
            |base| {
                vec![
                    discovered(base, "nested", Some("wayland-2"), 100),
                    discovered(base, "mine", Some("wayland-1"), 1),
                ]
            },
        )
        .expect("discovery resolves");

        assert_eq!(paths.request, runtime.join("hypr/mine/.socket.sock"));
    }

    #[test]
    fn a_signature_or_display_that_is_not_utf8_names_nothing() {
        // Read lossily, the signature would name a directory every socket test here accepts,
        // and the display would match the older instance's lock. Neither is a name, so
        // discovery runs and recency decides.
        let runtime = std::path::Path::new("/run/user/1000");
        let lossy = not_utf8().to_string_lossy().into_owned();

        let paths = paths_from_environment(
            Some(not_utf8()),
            Some(runtime.into()),
            Some(not_utf8()),
            |_| true,
            |base| {
                vec![
                    discovered(base, "lossy", Some(&lossy), 1),
                    discovered(base, "newest", None, 100),
                ]
            },
        )
        .expect("discovery resolves");

        assert_eq!(paths.request, runtime.join("hypr/newest/.socket.sock"));
    }

    #[test]
    fn the_runtime_directory_is_searched_before_the_legacy_location_and_only_when_set() {
        let legacy = PathBuf::from("/tmp/hypr");
        let live = legacy.join("live");
        for (runtime, expected) in [
            (
                Some("/run/user/1000"),
                vec![PathBuf::from("/run/user/1000/hypr"), legacy.clone()],
            ),
            (None, vec![legacy.clone()]),
        ] {
            let searched = std::cell::RefCell::new(Vec::new());

            let paths = paths_from_environment(
                None,
                runtime.map(OsString::from),
                None,
                |path| path == live,
                |base| {
                    searched.borrow_mut().push(base.to_owned());
                    vec![discovered(base, "live", None, 1)]
                },
            )
            .expect("the legacy instance resolves");

            assert_eq!(paths.request, live.join(".socket.sock"), "{runtime:?}");
            assert_eq!(searched.into_inner(), expected, "{runtime:?}");
        }
    }
}
