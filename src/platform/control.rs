//! Local runtime control socket for mutually exclusive overlays.

use std::env;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const APPLICATION_DIRECTORY: &str = "rhyven";
/// The menu slot's own socket, beside the modal one.
const MENU_SOCKET_NAME: &str = "control-center.sock";
const SOCKET_NAME: &str = "control.sock";
const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);
const HANDOFF_RETRY_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Launcher,
    Screenshot,
    Wallpaper,
    PowerMenu,
    ThemeSelector,
    ControlCenter,
    Calendar,
    /// A tray item's menu. Which item it is travels in this process's own arguments rather than
    /// through this protocol: the slot is what makes a second press close the first menu, and it
    /// would be the same slot whichever icon was pressed.
    TrayMenu,
}

impl Command {
    /// Whether this overlay is a menu that coexists with the modal overlays.
    ///
    /// The modals share one slot, and acquiring it closes whichever holds it — one overlay at
    /// a time. A menu lives outside that: it keeps a socket of its own, so opening a modal
    /// neither closes it nor waits on it, and a second press still toggles it.
    const fn coexists(self) -> bool {
        matches!(self, Self::ControlCenter | Self::Calendar)
    }

    /// Whether this command frames an optional identity beside its command byte.
    ///
    /// Tray menus share one slot across every icon, and the control center shares its menu slot
    /// between the full panel (`None`) and each compact quick-card (`Some("wifi")`, etc.).
    const fn carries_identity(self) -> bool {
        matches!(self, Self::TrayMenu | Self::ControlCenter)
    }

    fn byte(self) -> u8 {
        match self {
            Self::Launcher => b'L',
            Self::Screenshot => b'S',
            Self::Wallpaper => b'W',
            Self::PowerMenu => b'P',
            Self::ThemeSelector => b'T',
            Self::ControlCenter => b'C',
            Self::Calendar => b'A',
            Self::TrayMenu => b'M',
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            b'L' => Some(Self::Launcher),
            b'S' => Some(Self::Screenshot),
            b'W' => Some(Self::Wallpaper),
            b'P' => Some(Self::PowerMenu),
            b'T' => Some(Self::ThemeSelector),
            b'C' => Some(Self::ControlCenter),
            b'A' => Some(Self::Calendar),
            b'M' => Some(Self::TrayMenu),
            _ => None,
        }
    }
}

/// How much identity a tray-menu request may carry. Far beyond any real bus name and object
/// path, and a bound because the bytes come from another process.
const IDENTITY_LIMIT: usize = 4096;

/// One request off the wire, as far as the bytes so far allow.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedRequest {
    /// More bytes may still arrive.
    Incomplete,
    /// Not a request this protocol knows; the connection is beyond saving.
    Invalid,
    Complete {
        command: Command,
        identity: Option<String>,
    },
}

fn bounded_utf8(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn normalized_identity(command: Command, identity: Option<&str>) -> Option<String> {
    if !command.carries_identity() {
        return None;
    }
    let trimmed = bounded_utf8(identity?, IDENTITY_LIMIT);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Encodes one request: the command's byte, plus a length-prefixed UTF-8 identity for commands
/// that share one slot across distinct targets (tray items and control-center quick-cards).
fn encode_request(command: Command, identity: Option<&str>) -> Vec<u8> {
    let mut message = vec![command.byte()];
    if command.carries_identity() {
        let bounded = identity.map_or("", |value| bounded_utf8(value, IDENTITY_LIMIT));
        let bytes = bounded.as_bytes();
        message.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        message.extend_from_slice(bytes);
    }
    message
}

/// Decodes as much of a request as `buffer` holds.
///
/// Incremental on purpose: the socket is non-blocking and a framed request may arrive in
/// pieces, and a parser that treated a partial read as garbage would drop real requests.
fn parse_request(buffer: &[u8]) -> ParsedRequest {
    let Some(&first) = buffer.first() else {
        return ParsedRequest::Incomplete;
    };
    let Some(command) = Command::from_byte(first) else {
        return ParsedRequest::Invalid;
    };
    if !command.carries_identity() {
        return ParsedRequest::Complete {
            command,
            identity: None,
        };
    }
    if buffer.len() < 3 {
        return ParsedRequest::Incomplete;
    }
    let length = usize::from(u16::from_be_bytes([buffer[1], buffer[2]]));
    if length > IDENTITY_LIMIT {
        return ParsedRequest::Invalid;
    }
    if buffer.len() < 3 + length {
        return ParsedRequest::Incomplete;
    }
    let identity = std::str::from_utf8(&buffer[3..3 + length])
        .ok()
        .filter(|identity| !identity.is_empty())
        .map(str::to_owned);
    ParsedRequest::Complete { command, identity }
}

/// The outcome of a request to the active overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Response {
    Toggle,
    Handoff,
}

impl Response {
    /// Toggle only when the request names exactly what is already running.
    ///
    /// For every modal the command alone decides, as it always has. For a tray menu the item's
    /// identity decides too: pressing icon B while icon A's menu is open must close A and open
    /// B in that one press, and an identity that is missing on either side is treated as a
    /// different one — replacing is recoverable, refusing to open is not.
    fn for_request(
        active: Command,
        active_identity: Option<&str>,
        requested: Command,
        requested_identity: Option<&str>,
    ) -> Self {
        if active == requested && active_identity == requested_identity {
            Self::Toggle
        } else {
            Self::Handoff
        }
    }

    fn byte(self) -> u8 {
        match self {
            Self::Toggle => b'T',
            Self::Handoff => b'H',
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            b'T' => Some(Self::Toggle),
            b'H' => Some(Self::Handoff),
            _ => None,
        }
    }
}

pub(crate) enum Acquire {
    Existing,
    Owner(Server),
}

/// Acquires the per-session socket or asks its current owner to dismiss or hand off.
///
/// The identity travels only with a tray menu, naming which item's menu this process is: the
/// slot is one whichever icon was pressed, and the identity is what lets its holder tell a
/// second press on the same icon from a press on a different one.
pub(crate) fn acquire(command: Command, identity: Option<&str>) -> Result<Acquire, String> {
    let socket_path = socket_path(command)?;
    match request_existing(&socket_path, command, identity) {
        Ok(Response::Toggle) => Ok(Acquire::Existing),
        Ok(Response::Handoff) => Server::bind_after_handoff(&socket_path, command, identity),
        Err(error) if is_absent_server(&error) => Server::bind(socket_path, command, identity),
        Err(error) => Err(format!("unable to contact the active overlay: {error}")),
    }
}

pub(crate) struct Server {
    listener: UnixListener,
    socket_path: PathBuf,
    current_command: Command,
    /// Which item's menu this owner is showing, when it is a tray menu.
    current_identity: Option<String>,
    connection: Option<UnixStream>,
    /// What the current connection has sent so far, until it parses as a whole request.
    request: Vec<u8>,
    acknowledgement_queued: Option<Response>,
}

impl Server {
    fn bind(
        socket_path: PathBuf,
        command: Command,
        identity: Option<&str>,
    ) -> Result<Acquire, String> {
        match Self::try_bind(&socket_path, command, identity) {
            Ok(server) => Ok(Acquire::Owner(server)),
            Err(error) if error.kind() == ErrorKind::AddrInUse => {
                match request_existing(&socket_path, command, identity) {
                    Ok(Response::Toggle) => Ok(Acquire::Existing),
                    Ok(Response::Handoff) => {
                        Self::bind_after_handoff(&socket_path, command, identity)
                    }
                    Err(existing) if is_absent_server(&existing) => {
                        remove_stale_socket(&socket_path)?;
                        Self::bind(socket_path, command, identity)
                    }
                    Err(existing) => {
                        Err(format!("unable to contact the active overlay: {existing}"))
                    }
                }
            }
            Err(error) => Err(format!("unable to create runtime control socket: {error}")),
        }
    }

    fn try_bind(
        socket_path: &Path,
        command: Command,
        identity: Option<&str>,
    ) -> std::io::Result<Self> {
        let listener = UnixListener::bind(socket_path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            socket_path: socket_path.to_path_buf(),
            current_command: command,
            current_identity: normalized_identity(command, identity),
            connection: None,
            request: Vec::new(),
            acknowledgement_queued: None,
        })
    }

    fn bind_after_handoff(
        socket_path: &Path,
        command: Command,
        identity: Option<&str>,
    ) -> Result<Acquire, String> {
        let started = Instant::now();
        loop {
            match Self::try_bind(socket_path, command, identity) {
                Ok(server) => return Ok(Acquire::Owner(server)),
                Err(error) if error.kind() == ErrorKind::AddrInUse => {
                    let Some(delay) = handoff_retry_delay(started.elapsed()) else {
                        return Err(
                            "active overlay did not release the runtime control socket".into()
                        );
                    };
                    thread::sleep(delay);
                }
                Err(error) => {
                    return Err(format!("unable to create runtime control socket: {error}"));
                }
            }
        }
    }

    pub(crate) fn fd(&self) -> i32 {
        self.connection
            .as_ref()
            .map_or_else(|| self.listener.as_raw_fd(), AsRawFd::as_raw_fd)
    }

    pub(crate) fn events(&self) -> i16 {
        if self.acknowledgement_queued.is_some() {
            crate::platform::timer::POLLOUT
        } else {
            crate::platform::timer::POLLIN
        }
    }

    /// Returns a complete typed response without blocking the Wayland loop.
    pub(crate) fn receive(&mut self, revents: i16) -> Option<Response> {
        if revents
            & (crate::platform::timer::POLLERR
                | crate::platform::timer::POLLHUP
                | crate::platform::timer::POLLNVAL)
            != 0
        {
            self.connection = None;
            self.acknowledgement_queued = None;
            return None;
        }
        if self.connection.is_none() {
            if revents & crate::platform::timer::POLLIN == 0 {
                return None;
            }
            let Ok((connection, _)) = self.listener.accept() else {
                return None;
            };
            if connection.set_nonblocking(true).is_err() {
                return None;
            }
            self.connection = Some(connection);
            self.request.clear();
            return None;
        }
        if revents & crate::platform::timer::POLLIN == 0 {
            return None;
        }
        let mut chunk = [0_u8; 256];
        let result = self.connection.as_mut()?.read(&mut chunk);
        match result {
            Ok(0) => {
                self.connection = None;
                self.request.clear();
                None
            }
            Ok(read) => {
                self.request.extend_from_slice(&chunk[..read]);
                match parse_request(&self.request) {
                    ParsedRequest::Incomplete => {
                        // A stream that never completes a frame is bounded here rather than
                        // trusted to stop on its own.
                        if self.request.len() > 3 + IDENTITY_LIMIT {
                            self.connection = None;
                            self.request.clear();
                        }
                        None
                    }
                    ParsedRequest::Invalid => {
                        self.connection = None;
                        self.request.clear();
                        None
                    }
                    ParsedRequest::Complete { command, identity } => {
                        self.request.clear();
                        Some(Response::for_request(
                            self.current_command,
                            self.current_identity.as_deref(),
                            command,
                            identity.as_deref(),
                        ))
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => None,
            Err(_) => {
                self.connection = None;
                self.request.clear();
                None
            }
        }
    }

    /// Queues a response after the overlay is no longer mapped.
    pub(crate) fn acknowledge(&mut self, response: Response) -> bool {
        self.acknowledgement_queued = Some(response);
        self.flush_acknowledgement()
    }

    pub(crate) fn flush_acknowledgement(&mut self) -> bool {
        let Some(response) = self.acknowledgement_queued else {
            return false;
        };
        let Some(connection) = self.connection.as_mut() else {
            return true;
        };
        match connection.write(&[response.byte()]) {
            Ok(_) => {
                self.acknowledgement_queued = None;
                true
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(_) => {
                self.connection = None;
                self.acknowledgement_queued = None;
                true
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
    }
}

fn request_existing(
    socket_path: &Path,
    command: Command,
    identity: Option<&str>,
) -> std::io::Result<Response> {
    let mut connection = UnixStream::connect(socket_path)?;
    connection.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    connection.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    connection.write_all(&encode_request(command, identity))?;
    let mut response = [0_u8; 1];
    connection.read_exact(&mut response)?;
    Response::from_byte(response[0]).ok_or_else(|| {
        std::io::Error::new(
            ErrorKind::InvalidData,
            "runtime control socket returned an invalid response",
        )
    })
}

fn handoff_retry_delay(elapsed: Duration) -> Option<Duration> {
    (elapsed < CLIENT_TIMEOUT).then(|| HANDOFF_RETRY_INTERVAL.min(CLIENT_TIMEOUT - elapsed))
}

fn socket_path(command: Command) -> Result<PathBuf, String> {
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| "XDG_RUNTIME_DIR is required for runtime control".to_string())?;
    if !runtime.is_absolute() {
        return Err("XDG_RUNTIME_DIR must be an absolute path".into());
    }
    validate_runtime_directory(&runtime)?;
    let application = runtime.join(APPLICATION_DIRECTORY);
    match fs::create_dir(&application) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(format!(
                "unable to create runtime application directory: {error}"
            ));
        }
    }
    fs::set_permissions(&application, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("unable to secure runtime application directory: {error}"))?;
    validate_runtime_directory(&application)?;
    Ok(runtime_socket_path(&application, command))
}

fn runtime_socket_path(application_directory: &Path, command: Command) -> PathBuf {
    // A menu's socket is its own: the modal slot must not reach it.
    if command.coexists() {
        application_directory.join(MENU_SOCKET_NAME)
    } else {
        application_directory.join(SOCKET_NAME)
    }
}

fn validate_runtime_directory(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        format!(
            "unable to inspect runtime directory {}: {error}",
            path.display()
        )
    })?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "runtime directory {} must not be a symlink",
            path.display()
        ));
    }
    if !metadata.is_dir() {
        return Err(format!(
            "runtime path {} is not a directory",
            path.display()
        ));
    }
    if metadata.uid() != effective_uid() {
        return Err(format!(
            "runtime directory {} is not owned by this user",
            path.display()
        ));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(format!(
            "runtime directory {} is accessible by other users",
            path.display()
        ));
    }
    Ok(())
}

fn remove_stale_socket(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("unable to inspect runtime control socket: {error}"))?;
    if !metadata.file_type().is_socket() || metadata.uid() != effective_uid() {
        return Err("runtime control path is not this user's socket".into());
    }
    fs::remove_file(path)
        .map_err(|error| format!("unable to remove stale runtime control socket: {error}"))
}

fn effective_uid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid has no arguments and cannot violate Rust memory safety.
    unsafe { geteuid() }
}

fn is_absent_server(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::ConnectionRefused
    )
}

#[cfg(test)]
mod tests {
    use super::{
        APPLICATION_DIRECTORY, CLIENT_TIMEOUT, Command, HANDOFF_RETRY_INTERVAL, MENU_SOCKET_NAME,
        Response, SOCKET_NAME, handoff_retry_delay, runtime_socket_path,
    };
    use std::path::Path;
    use std::time::Duration;

    #[test]
    fn command_protocol_round_trips_only_known_commands() {
        for command in [Command::Launcher, Command::Screenshot] {
            assert_eq!(Command::from_byte(command.byte()), Some(command));
        }
        assert_eq!(Command::from_byte(b'?'), None);
    }

    #[test]
    fn response_classifies_matching_commands_as_toggles() {
        for command in [Command::Launcher, Command::Screenshot] {
            assert_eq!(
                Response::for_request(command, None, command, None),
                Response::Toggle
            );
        }
    }

    #[test]
    fn response_classifies_different_commands_as_handoffs() {
        assert_eq!(
            Response::for_request(Command::Launcher, None, Command::Screenshot, None),
            Response::Handoff
        );
        assert_eq!(
            Response::for_request(Command::Screenshot, None, Command::Launcher, None),
            Response::Handoff
        );
    }

    #[test]
    fn the_same_tray_item_toggles_and_a_different_one_replaces() {
        // Pressing icon B while icon A's menu is open must close A and open B in that one
        // press; pressing A again still closes it and opens nothing.
        let steam = Some("org.kde.StatusNotifierItem-10-1\n/StatusNotifierItem");
        let discord = Some("org.kde.StatusNotifierItem-11-1\n/StatusNotifierItem");

        assert_eq!(
            Response::for_request(Command::TrayMenu, steam, Command::TrayMenu, steam),
            Response::Toggle
        );
        assert_eq!(
            Response::for_request(Command::TrayMenu, steam, Command::TrayMenu, discord),
            Response::Handoff
        );
    }

    #[test]
    fn an_unknown_tray_identity_replaces_rather_than_refuses() {
        // Replacing is recoverable — the wrong menu closes and the right one opens on the next
        // press at worst. Refusing to open is a press that did nothing.
        let steam = Some("steam\n/StatusNotifierItem");

        assert_eq!(
            Response::for_request(Command::TrayMenu, steam, Command::TrayMenu, None),
            Response::Handoff
        );
        assert_eq!(
            Response::for_request(Command::TrayMenu, None, Command::TrayMenu, steam),
            Response::Handoff
        );
    }

    #[test]
    fn a_request_round_trips_through_its_own_framing() {
        let identity = "org.kde.StatusNotifierItem-10-1\n/StatusNotifierItem";

        let framed = super::encode_request(Command::TrayMenu, Some(identity));

        assert_eq!(
            super::parse_request(&framed),
            super::ParsedRequest::Complete {
                command: Command::TrayMenu,
                identity: Some(identity.to_owned()),
            }
        );
    }

    #[test]
    fn control_center_quick_card_identities_round_trip_and_classify_correctly() {
        let wifi = super::encode_request(Command::ControlCenter, Some("wifi"));
        let audio = super::encode_request(Command::ControlCenter, Some("audio"));
        let full = super::encode_request(Command::ControlCenter, None);

        let parsed_wifi = super::parse_request(&wifi);
        let parsed_audio = super::parse_request(&audio);
        let parsed_full = super::parse_request(&full);

        assert_eq!(
            parsed_wifi,
            super::ParsedRequest::Complete {
                command: Command::ControlCenter,
                identity: Some("wifi".to_owned()),
            }
        );
        assert_eq!(
            parsed_audio,
            super::ParsedRequest::Complete {
                command: Command::ControlCenter,
                identity: Some("audio".to_owned()),
            }
        );
        assert_eq!(
            parsed_full,
            super::ParsedRequest::Complete {
                command: Command::ControlCenter,
                identity: None,
            }
        );

        assert_eq!(
            Response::for_request(
                Command::ControlCenter,
                Some("wifi"),
                Command::ControlCenter,
                Some("wifi"),
            ),
            Response::Toggle
        );
        assert_eq!(
            Response::for_request(
                Command::ControlCenter,
                Some("wifi"),
                Command::ControlCenter,
                Some("audio"),
            ),
            Response::Handoff
        );
        assert_eq!(
            Response::for_request(
                Command::ControlCenter,
                None,
                Command::ControlCenter,
                Some("wifi")
            ),
            Response::Handoff
        );
        assert_eq!(
            Response::for_request(
                Command::ControlCenter,
                Some("wifi"),
                Command::ControlCenter,
                None
            ),
            Response::Handoff
        );
        assert_eq!(
            Response::for_request(Command::ControlCenter, None, Command::ControlCenter, None),
            Response::Toggle
        );
    }

    #[test]
    fn oversized_multibyte_identity_truncates_on_a_utf8_boundary() {
        // Every character is 4 bytes, so a naive byte slice at IDENTITY_LIMIT + 1 or misaligned
        // boundary would break UTF-8 and drop the whole identity to None on decode.
        let oversized = format!("a{}", "😀".repeat(super::IDENTITY_LIMIT / 4 + 2));
        let framed = super::encode_request(Command::TrayMenu, Some(&oversized));
        match super::parse_request(&framed) {
            super::ParsedRequest::Complete {
                command: Command::TrayMenu,
                identity: Some(decoded),
            } => {
                assert!(decoded.len() <= super::IDENTITY_LIMIT);
                assert!(oversized.starts_with(&decoded));
            }
            other => panic!("expected valid truncated UTF-8 identity, got {other:?}"),
        }
    }

    #[test]
    fn a_modal_request_stays_one_byte() {
        // The modals never carry an identity, and their protocol does not change shape.
        let framed = super::encode_request(Command::Launcher, None);

        assert_eq!(framed, vec![Command::Launcher.byte()]);
        assert_eq!(
            super::parse_request(&framed),
            super::ParsedRequest::Complete {
                command: Command::Launcher,
                identity: None,
            }
        );
    }

    #[test]
    fn a_partial_frame_waits_and_a_liar_is_dropped() {
        // A non-blocking socket may deliver a framed request in pieces; a partial read is not
        // garbage. A length past the bound is: nothing legitimate frames one.
        let framed = super::encode_request(Command::TrayMenu, Some("steam\n/path"));

        assert_eq!(
            super::parse_request(&framed[..2]),
            super::ParsedRequest::Incomplete
        );
        let liar = [Command::TrayMenu.byte(), 0xFF, 0xFF];
        assert_eq!(super::parse_request(&liar), super::ParsedRequest::Invalid);
    }

    #[test]
    fn response_protocol_round_trips_only_known_responses() {
        for response in [Response::Toggle, Response::Handoff] {
            assert_eq!(Response::from_byte(response.byte()), Some(response));
        }
        assert_eq!(Response::from_byte(b'?'), None);
    }

    #[test]
    fn handoff_retry_is_bounded_by_the_client_timeout() {
        assert_eq!(
            handoff_retry_delay(Duration::ZERO),
            Some(HANDOFF_RETRY_INTERVAL)
        );
        assert_eq!(
            handoff_retry_delay(CLIENT_TIMEOUT - Duration::from_millis(1)),
            Some(Duration::from_millis(1))
        );
        assert_eq!(handoff_retry_delay(CLIENT_TIMEOUT), None);
    }

    #[test]
    fn socket_path_stays_under_the_application_runtime_directory() {
        let application = Path::new("/run/user/1000").join(APPLICATION_DIRECTORY);
        assert_eq!(
            runtime_socket_path(&application, Command::Launcher),
            application.join(SOCKET_NAME)
        );
        // A menu keeps a socket of its own, so the modal slot can never close it.
        assert_eq!(
            runtime_socket_path(&application, Command::ControlCenter),
            application.join(MENU_SOCKET_NAME)
        );
    }
}
