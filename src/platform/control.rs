//! Local runtime control socket for mutually exclusive overlays.

use std::env;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

const APPLICATION_DIRECTORY: &str = "wayface";
const SOCKET_NAME: &str = "control.sock";
const ACKNOWLEDGEMENT: u8 = b'K';
const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Launcher,
    Screenshot,
}

impl Command {
    fn byte(self) -> u8 {
        match self {
            Self::Launcher => b'L',
            Self::Screenshot => b'S',
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            b'L' => Some(Self::Launcher),
            b'S' => Some(Self::Screenshot),
            _ => None,
        }
    }
}

pub(crate) enum Acquire {
    Existing,
    Owner(Server),
}

/// Acquires the per-session socket or asks its current owner to dismiss.
pub(crate) fn acquire(command: Command) -> Result<Acquire, String> {
    let socket_path = socket_path()?;
    match request_existing(&socket_path, command) {
        Ok(()) => Ok(Acquire::Existing),
        Err(error) if is_absent_server(&error) => Server::bind(socket_path, command),
        Err(error) => Err(format!("unable to contact the active overlay: {error}")),
    }
}

pub(crate) struct Server {
    listener: UnixListener,
    socket_path: PathBuf,
    connection: Option<UnixStream>,
    acknowledgement_queued: bool,
}

impl Server {
    fn bind(socket_path: PathBuf, command: Command) -> Result<Acquire, String> {
        match UnixListener::bind(&socket_path) {
            Ok(listener) => {
                listener.set_nonblocking(true).map_err(|error| {
                    format!("unable to configure runtime control socket: {error}")
                })?;
                Ok(Acquire::Owner(Self {
                    listener,
                    socket_path,
                    connection: None,
                    acknowledgement_queued: false,
                }))
            }
            Err(error) if error.kind() == ErrorKind::AddrInUse => {
                match request_existing(&socket_path, command) {
                    Ok(()) => Ok(Acquire::Existing),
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

    pub(crate) fn fd(&self) -> i32 {
        self.connection
            .as_ref()
            .map_or_else(|| self.listener.as_raw_fd(), AsRawFd::as_raw_fd)
    }

    pub(crate) fn events(&self) -> i16 {
        if self.acknowledgement_queued {
            crate::platform::timer::POLLOUT
        } else {
            crate::platform::timer::POLLIN
        }
    }

    /// Returns a complete typed request without blocking the Wayland loop.
    pub(crate) fn receive(&mut self, revents: i16) -> Option<Command> {
        if revents
            & (crate::platform::timer::POLLERR
                | crate::platform::timer::POLLHUP
                | crate::platform::timer::POLLNVAL)
            != 0
        {
            self.connection = None;
            self.acknowledgement_queued = false;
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
                let command = Command::from_byte(request[0]);
                if command.is_none() {
                    self.connection = None;
                }
                command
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

    /// Queues an acknowledgement after the overlay is no longer mapped.
    pub(crate) fn acknowledge(&mut self) -> bool {
        self.acknowledgement_queued = true;
        self.flush_acknowledgement()
    }

    pub(crate) fn flush_acknowledgement(&mut self) -> bool {
        if !self.acknowledgement_queued {
            return false;
        }
        let Some(connection) = self.connection.as_mut() else {
            return true;
        };
        match connection.write(&[ACKNOWLEDGEMENT]) {
            Ok(_) => {
                self.acknowledgement_queued = false;
                true
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(_) => {
                self.connection = None;
                self.acknowledgement_queued = false;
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

fn request_existing(socket_path: &Path, command: Command) -> std::io::Result<()> {
    let mut connection = UnixStream::connect(socket_path)?;
    connection.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    connection.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    connection.write_all(&[command.byte()])?;
    let mut acknowledgement = [0_u8; 1];
    connection.read_exact(&mut acknowledgement)?;
    if acknowledgement == [ACKNOWLEDGEMENT] {
        Ok(())
    } else {
        Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "runtime control socket returned an invalid acknowledgement",
        ))
    }
}

fn socket_path() -> Result<PathBuf, String> {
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
    Ok(runtime_socket_path(&application))
}

fn runtime_socket_path(application_directory: &Path) -> PathBuf {
    application_directory.join(SOCKET_NAME)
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
    use super::{APPLICATION_DIRECTORY, Command, SOCKET_NAME, runtime_socket_path};
    use std::path::Path;

    #[test]
    fn command_protocol_round_trips_only_known_commands() {
        for command in [Command::Launcher, Command::Screenshot] {
            assert_eq!(Command::from_byte(command.byte()), Some(command));
        }
        assert_eq!(Command::from_byte(b'?'), None);
    }

    #[test]
    fn socket_path_stays_under_the_application_runtime_directory() {
        let application = Path::new("/run/user/1000").join(APPLICATION_DIRECTORY);
        assert_eq!(
            runtime_socket_path(&application),
            application.join(SOCKET_NAME)
        );
    }
}
