//! Hyprland's request and event sockets.
//!
//! The event stream says *that* something changed; a request says *what* the state now is. That
//! split is deliberate: the v2 workspace events carry an address and a name but not the output a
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
use std::time::{Duration, Instant};

use super::descriptor::{CLOEXEC, NONBLOCK};
use super::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, PollFd, poll};

mod json;
use json::Value;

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

/// Structural changes ask for a snapshot; focus and title changes may be applied locally.
/// Urgency carries the client address a snapshot must resolve to a workspace.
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
        |directory| connect_nonblocking(&directory.join(".socket.sock")).is_some(),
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
    const WATCHED: [&str; 10] = [
        "createworkspacev2",
        "destroyworkspacev2",
        "moveworkspacev2",
        "renameworkspace",
        "monitoraddedv2",
        "monitorremoved",
        "openwindow",
        "movewindow",
        "movewindowv2",
        "closewindow",
    ];
    let (name, payload) = line.split_once(">>")?;
    if name == "urgent" {
        let address = payload.split(',').next().unwrap_or_default();
        return (!address.is_empty()).then(|| HyprEvent::Urgent {
            address: address.to_owned(),
        });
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
        let workspace = workspace.trim();
        if output.is_empty() || workspace.is_empty() {
            return None;
        }
        // Since 0.57 the payload is an address, not necessarily a numbered id. The bar only
        // lists numbered workspaces, but must still clear their focus when a named one activates.
        return Some(match workspace.parse() {
            Ok(workspace) => HyprEvent::FocusedWorkspace {
                output: output.to_owned(),
                workspace,
            },
            Err(_) => HyprEvent::StateChanged,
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
    let deadline = Instant::now().checked_add(timeout)?;
    if Instant::now() >= deadline {
        return None;
    }
    // AF_UNIX nonblocking connect either succeeds immediately or refuses admission. In
    // particular a full accept backlog must not block before the request's deadline even starts.
    let mut stream = connect_nonblocking(&paths.request)?;
    let mut written = 0;
    while written < command.len() {
        if Instant::now() >= deadline {
            return None;
        }
        match stream.write(&command.as_bytes()[written..]) {
            Ok(0) => return None,
            Ok(count) => written += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_ready(&stream, POLLOUT, deadline)?;
            }
            Err(_) => return None,
        }
    }
    let mut reply = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        // A timeout on each read alone lets a trickling peer hold the worker forever.
        if Instant::now() >= deadline {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return String::from_utf8(reply).ok(),
            Ok(count) => {
                if reply.len().checked_add(count)? > MAX_REPLY_BYTES {
                    return None;
                }
                reply.extend_from_slice(&chunk[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_ready(&stream, POLLIN, deadline)?;
            }
            Err(_) => return None,
        }
    }
}

fn wait_ready(stream: &UnixStream, events: i16, deadline: Instant) -> Option<()> {
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        if remaining.is_zero() {
            return None;
        }
        let timeout = i32::try_from(remaining.as_millis().max(1)).unwrap_or(i32::MAX);
        let mut fd = PollFd {
            fd: stream.as_raw_fd(),
            events,
            revents: 0,
        };
        // SAFETY: one live socket descriptor and one writable poll record for this call.
        let ready = unsafe { poll(&mut fd, 1, timeout) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        if ready > 0 {
            if fd.revents & (POLLERR | POLLNVAL) != 0 {
                return None;
            }
            // A hangup is readable EOF, not a reason to lose bytes preceding it.
            if fd.revents & (events | POLLHUP) != 0 {
                return Some(());
            }
            return None;
        }
    }
}

/// Extracts the numbered workspaces from a `j/workspaces` reply.
pub(crate) fn parse_workspaces(reply: &str) -> Vec<(i32, String, String, u32)> {
    let Some(value) = Value::parse(reply) else {
        return Vec::new();
    };
    value
        .array()
        .unwrap_or_default()
        .iter()
        .filter_map(|object| {
            let id = object.get("id")?.integer()?;
            let name = object.get("name")?.string()?.to_owned();
            let monitor = object.get("monitor")?.string()?.to_owned();
            // Unlike id/monitor above, a missing or malformed window count is not fatal: it is
            // only a display hint, and defaulting to zero renders as an empty workspace rather
            // than dropping the workspace's pill from the bar entirely.
            let windows = object.get("windows").and_then(Value::unsigned).unwrap_or(0);
            // Named/special workspaces have negative ids on older Hyprland and no id on 0.57.
            // Neither is listed by this bar; an absent id must never be borrowed from a neighbour.
            (id > 0 && !monitor.is_empty()).then_some((id, name, monitor, windows))
        })
        .collect()
}

/// Extracts each monitor's active workspace id from a `j/monitors` reply.
///
/// The optional id belongs to this nested object only, never to another monitor or workspace.
pub(crate) fn parse_active_workspaces(reply: &str) -> Vec<(String, i32)> {
    let Some(value) = Value::parse(reply) else {
        return Vec::new();
    };
    value
        .array()
        .unwrap_or_default()
        .iter()
        .filter_map(|monitor| {
            let name = monitor.get("name")?.string()?;
            let id = monitor.get("activeWorkspace")?.get("id")?.integer()?;
            (!name.is_empty()).then(|| (name.to_owned(), id))
        })
        .collect()
}

/// The unique focused connector, excluding workspace names and display-description prose.
pub(crate) fn focused_connector_name(reply: &str) -> Option<String> {
    let value = Value::parse(reply)?;
    let mut names = value.array()?.iter().filter_map(|monitor| {
        if !monitor.get("focused")?.boolean()? {
            return None;
        }
        let name = monitor.get("name")?.string()?;
        (name.contains('-')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
        .then_some(name)
    });
    let name = names.next()?;
    names.next().is_none().then(|| name.to_owned())
}

/// Resolves each pending urgent client address to its current workspace id from a `j/clients`
/// reply. The addresses come from raw `urgent>>ADDRESS` events; an address the reply does not
/// name — the client closed between the event and the snapshot — simply resolves to nothing.
///
/// Each client's address is read at its own depth, independently of the address Hyprland 0.57
/// added to its nested workspace. Field order, escaped titles and new nested fields do not matter.
pub(crate) fn resolve_urgent_workspaces(reply: &str, addresses: &[String]) -> Vec<i32> {
    let Some(value) = Value::parse(reply) else {
        return Vec::new();
    };
    value
        .array()
        .unwrap_or_default()
        .iter()
        .filter_map(|client| {
            let address = client.get("address")?.string()?;
            if !addresses
                .iter()
                .any(|candidate| same_client_address(address, candidate))
            {
                return None;
            }
            client.get("workspace")?.get("id")?.integer()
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

fn connect_nonblocking(path: &std::path::Path) -> Option<UnixStream> {
    let path = path.to_str()?;
    if path.len() >= 108 || path.as_bytes().contains(&0) {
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
    unsafe extern "C" {
        fn listen(fd: c_int, backlog: c_int) -> c_int;
    }

    #[test]
    fn a_full_accept_backlog_cannot_block_before_the_request_deadline() {
        let path = std::env::temp_dir().join(format!(
            "rhyven-hypr-backlog-{}-{:?}.sock",
            std::process::id(),
            std::thread::current().id()
        ));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        // SAFETY: a live private listening socket; reduce its backlog without accepting peers.
        assert_eq!(unsafe { listen(listener.as_raw_fd(), 1) }, 0);
        let mut peers = Vec::new();
        for _ in 0..8 {
            let Some(peer) = connect_nonblocking(&path) else {
                break;
            };
            peers.push(peer);
        }
        assert!(
            !peers.is_empty() && peers.len() < 8,
            "the private backlog must be full"
        );
        // The child bounds even a regression to blocking connect: no hung test thread is left.
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "platform::hyprland_ipc::tests::full_backlog_fixture",
            ])
            .env("RHYVEN_HYPR_BACKLOG_FIXTURE", &path);
        let result = crate::platform::process::status_until(
            command,
            Instant::now() + Duration::from_secs(2),
        );
        drop(peers);
        drop(listener);
        std::fs::remove_file(path).unwrap();
        assert!(
            result
                .unwrap()
                .expect("backlog must not block connect")
                .success()
        );
    }

    #[test]
    fn full_backlog_fixture() {
        let Some(path) = std::env::var_os("RHYVEN_HYPR_BACKLOG_FIXTURE") else {
            return;
        };
        let paths = SocketPaths {
            request: path.into(),
            event: "".into(),
        };
        assert!(request_within(&paths, "j/monitors", Duration::from_millis(50)).is_none());
    }

    /// A bounded private compositor peer. It never discovers or connects to the live session.
    fn reply_from_peer(
        timeout: Duration,
        command: &str,
        serve: impl FnOnce(UnixStream) + Send + 'static,
    ) -> Option<String> {
        let path = std::env::temp_dir().join(format!(
            "rhyven-hypr-peer-{}-{:?}.sock",
            std::process::id(),
            std::thread::current().id()
        ));
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("private socket");
        listener.set_nonblocking(true).unwrap();
        let peer = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(2);
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < until, "request never connected");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("private accept failed: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            serve(stream);
        });
        let paths = SocketPaths {
            request: path.clone(),
            event: path.clone(),
        };
        let reply = request_within(&paths, command, timeout);
        let result = peer.join();
        std::fs::remove_file(path).unwrap();
        result.expect("private peer completed");
        reply
    }

    #[test]
    fn fragmented_replies_are_read_through_eof_but_invalid_utf8_and_excess_bytes_are_refused() {
        for (bytes, expected) in [
            (b"[{\"id\":7}]".to_vec(), Some("[{\"id\":7}]".to_owned())),
            (
                vec![b' '; MAX_REPLY_BYTES],
                Some(" ".repeat(MAX_REPLY_BYTES)),
            ),
            (vec![0xff], None),
            (vec![b' '; MAX_REPLY_BYTES + 1], None),
        ] {
            assert_eq!(
                reply_from_peer(Duration::from_secs(2), "j/monitors", move |mut peer| {
                    let mut command = [0; 10];
                    peer.read_exact(&mut command).unwrap();
                    assert_eq!(&command, b"j/monitors");
                    for fragment in bytes.chunks(1024) {
                        if peer.write_all(fragment).is_err() {
                            break;
                        }
                    }
                }),
                expected
            );
        }
    }

    #[test]
    fn a_trickling_reply_does_not_restart_the_request_deadline() {
        let reply = reply_from_peer(Duration::from_millis(100), "j/monitors", |mut peer| {
            let mut command = [0; 10];
            peer.read_exact(&mut command).unwrap();
            for _ in 0..60 {
                if peer.write_all(b" ").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        assert!(
            reply.is_none(),
            "partial progress must not extend the total budget"
        );
    }

    #[test]
    fn a_peer_that_never_reads_cannot_hold_a_write_past_the_request_deadline() {
        let reply = reply_from_peer(
            Duration::from_millis(50),
            &"x".repeat(MAX_REPLY_BYTES),
            |peer| {
                std::thread::sleep(Duration::from_millis(150));
                drop(peer);
            },
        );
        assert!(reply.is_none());
        let (stream, _peer) = UnixStream::pair().unwrap();
        assert!(wait_ready(&stream, POLLIN, Instant::now()).is_none());
        let paths = SocketPaths {
            request: "/nonexistent/socket".into(),
            event: "".into(),
        };
        assert!(request_within(&paths, "", Duration::ZERO).is_none());
    }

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
            "openwindow>>abc,1,kitty,shell",
            "movewindow>>abc,2",
            "movewindowv2>>abc,2,two",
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
        for line in ["submap>>resize", "", ">>orphan", "workspace>>3"] {
            assert_eq!(classify(line), None, "{line}");
        }
    }

    #[test]
    fn focusedmonv2_requires_an_output_and_a_workspace_address() {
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
            "focusedmonv2>>DP-1,",
        ] {
            assert_eq!(classify(line), None, "{line}");
        }
    }

    #[test]
    fn named_and_special_focus_addresses_reconcile_instead_of_leaving_numeric_focus_behind() {
        for line in [
            "focusedmonv2>>DP-1,name:dev",
            "focusedmonv2>>DP-1,special:quake",
            "focusedmonv2>>DP-1,future-address",
        ] {
            assert_eq!(classify(line), Some(HyprEvent::StateChanged));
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
    fn an_absent_workspace_id_is_not_borrowed_from_the_next_monitor_or_special_workspace() {
        let reply = r#"[{"id":0,"name":"DP-1",
            "activeWorkspace":{"address":"name:dev","type":"named","name":"dev"},
            "specialWorkspace":{"id":99,"name":"special:quake"}},
            {"id":1,"name":"HDMI-A-1","activeWorkspace":{"address":"5","id":5}}]"#;
        assert_eq!(parse_active_workspaces(reply), vec![("HDMI-A-1".into(), 5)]);
        assert!(
            parse_active_workspaces(
                r#"[{"id":0,"name":"DP-1",
            "activeWorkspace":{"address":"name:dev","name":"dev"}}]"#
            )
            .is_empty()
        );
    }

    #[test]
    fn unknown_nested_fields_field_order_and_quoted_braces_do_not_change_workspace_ownership() {
        let reply = r#"[{"metadata":{"id":99,"name":"wrong","monitor":"wrong"},
            "monitor" : "DP-1", "name":"dev{rust \"name\": \"not a key\"",
            "windows":2,"id":7}]"#;
        assert_eq!(
            parse_workspaces(reply),
            vec![(
                7,
                "dev{rust \"name\": \"not a key\"".into(),
                "DP-1".into(),
                2
            )]
        );
        let monitors = r#"[{"activeWorkspace":{"name":"dev{rust","id":7},
            "description":"panel }[ \"focused\":false", "focused":true, "name":"DP-1"}]"#;
        assert_eq!(parse_active_workspaces(monitors), vec![("DP-1".into(), 7)]);
        assert_eq!(focused_connector_name(monitors).as_deref(), Some("DP-1"));
    }

    #[test]
    fn focused_monitor_fields_are_typed_unique_and_local() {
        for reply in [
            r#"[{"name":"DP-1","focused":"true"}]"#,
            r#"[{"name":"DP-1","nested":{"focused":true}}]"#,
            r#"[{"name":"DP-1","focused":true},{"name":"HDMI-A-1","focused":true}]"#,
            r#"[{"name":"DP-1","name":"DP-2","focused":true}]"#,
            r#"[{"name":"DP-1","focused":true}] trailing"#,
        ] {
            assert!(focused_connector_name(reply).is_none(), "{reply}");
        }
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

    /// A `j/clients` reply as Hyprland 0.57 writes it: each client's `workspace` object carries an
    /// `address` of its own, ahead of its `id`.
    const CLIENTS_WITH_WORKSPACE_ADDRESS: &str = r#"[{
        "address": "0x5592d15c14c0", "mapped": true, "hidden": false,
        "workspace": {"address": "7", "id": 7, "type": "normal", "name": "7"},
        "floating": false, "monitor": 1, "class": "com.mitchellh.ghostty"
    },{
        "address": "0x5592d1a00010", "mapped": true, "hidden": false,
        "workspace": {"address": "2", "id": 2, "type": "normal", "name": "2"},
        "floating": false, "monitor": 0, "class": "firefox"
    }]"#;

    #[test]
    fn a_workspace_that_names_its_own_address_still_resolves_its_id() {
        assert_eq!(
            resolve_urgent_workspaces(CLIENTS_WITH_WORKSPACE_ADDRESS, &["5592d15c14c0".to_owned()]),
            vec![7]
        );
        assert_eq!(
            resolve_urgent_workspaces(
                CLIENTS_WITH_WORKSPACE_ADDRESS,
                &["5592d1a00010".to_owned(), "5592d15c14c0".to_owned()]
            ),
            vec![7, 2]
        );
        // A workspace's own address is not a client's, so it never resolves anything.
        assert!(
            resolve_urgent_workspaces(CLIENTS_WITH_WORKSPACE_ADDRESS, &["7".to_owned()]).is_empty()
        );
    }

    #[test]
    fn urgent_clients_keep_their_own_workspace_when_fields_move_or_a_named_id_is_absent() {
        let reply = r#"[{"workspace":{"address":"name:dev","name":"dev"},
            "address":"0xabc","title":"} { \"workspace\": \"address\": \"id\":"},
            {"workspace":{"address":"7","id":7},
            "metadata":{"address":"0xabc","id":99},"address":"0xdef"}]"#;
        assert!(resolve_urgent_workspaces(reply, &["abc".into()]).is_empty());
        assert_eq!(resolve_urgent_workspaces(reply, &["def".into()]), vec![7]);
        assert!(
            resolve_urgent_workspaces(&format!("{reply} trailing"), &["def".into()]).is_empty()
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
