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

const APPLICATION_DIRECTORY: &str = "wayface";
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
        matches!(self, Self::ControlCenter)
    }

    fn byte(self) -> u8 {
        match self {
            Self::Launcher => b'L',
            Self::Screenshot => b'S',
            Self::Wallpaper => b'W',
            Self::PowerMenu => b'P',
            Self::ThemeSelector => b'T',
            Self::ControlCenter => b'C',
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
            b'M' => Some(Self::TrayMenu),
            _ => None,
        }
    }
}

/// The outcome of a request to the active overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Response {
    Toggle,
    Handoff,
}

impl Response {
    fn for_request(active: Command, requested: Command) -> Self {
        if active == requested {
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
pub(crate) fn acquire(command: Command) -> Result<Acquire, String> {
    let socket_path = socket_path(command)?;
    match request_existing(&socket_path, command) {
        Ok(Response::Toggle) => Ok(Acquire::Existing),
        Ok(Response::Handoff) => Server::bind_after_handoff(&socket_path, command),
        Err(error) if is_absent_server(&error) => Server::bind(socket_path, command),
        Err(error) => Err(format!("unable to contact the active overlay: {error}")),
    }
}

pub(crate) struct Server {
    listener: UnixListener,
    socket_path: PathBuf,
    current_command: Command,
    connection: Option<UnixStream>,
    acknowledgement_queued: Option<Response>,
}

impl Server {
    fn bind(socket_path: PathBuf, command: Command) -> Result<Acquire, String> {
        match Self::try_bind(&socket_path, command) {
            Ok(server) => Ok(Acquire::Owner(server)),
            Err(error) if error.kind() == ErrorKind::AddrInUse => {
                match request_existing(&socket_path, command) {
                    Ok(Response::Toggle) => Ok(Acquire::Existing),
                    Ok(Response::Handoff) => Self::bind_after_handoff(&socket_path, command),
                    Err(existing) if is_absent_server(&existing) => {
                        remove_stale_socket(&socket_path)?;
                        Self::bind(socket_path, command)
                    }
                    Err(existing) => {
                        Err(format!("unable to contact the active overlay: {existing}"))
                    }
                }
            }
            Err(error) => Err(format!("unable to create runtime control socket: {error}")),
        }
    }

    fn try_bind(socket_path: &Path, command: Command) -> std::io::Result<Self> {
        let listener = UnixListener::bind(socket_path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            socket_path: socket_path.to_path_buf(),
            current_command: command,
            connection: None,
            acknowledgement_queued: None,
        })
    }

    fn bind_after_handoff(socket_path: &Path, command: Command) -> Result<Acquire, String> {
        let started = Instant::now();
        loop {
            match Self::try_bind(socket_path, command) {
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
            return None;
        }
        if revents & crate::platform::timer::POLLIN == 0 {
            return None;
        }
        let mut request = [0_u8; 1];
        let result = self.connection.as_mut()?.read(&mut request);
        match result {
            Ok(1) => {
                let response = Command::from_byte(request[0])
                    .map(|command| Response::for_request(self.current_command, command));
                if response.is_none() {
                    self.connection = None;
                }
                response
            }
            Ok(0) => {
                self.connection = None;
                None
            }
            Ok(_) => {
                self.connection = None;
                None
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => None,
            Err(_) => {
                self.connection = None;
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

fn request_existing(socket_path: &Path, command: Command) -> std::io::Result<Response> {
    let mut connection = UnixStream::connect(socket_path)?;
    connection.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    connection.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    connection.write_all(&[command.byte()])?;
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
        handoff_retry_delay, runtime_socket_path, Command, Response, APPLICATION_DIRECTORY,
        CLIENT_TIMEOUT, HANDOFF_RETRY_INTERVAL, MENU_SOCKET_NAME, SOCKET_NAME,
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
            assert_eq!(Response::for_request(command, command), Response::Toggle);
        }
    }

    #[test]
    fn response_classifies_different_commands_as_handoffs() {
        assert_eq!(
            Response::for_request(Command::Launcher, Command::Screenshot),
            Response::Handoff
        );
        assert_eq!(
            Response::for_request(Command::Screenshot, Command::Launcher),
            Response::Handoff
        );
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
