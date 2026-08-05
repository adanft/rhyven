//! Private, session-local notification-center control IPC.
//!
//! This adapter deliberately does not share the overlay control socket: it owns its
//! descriptor-relative runtime directory policy and only accepts one fixed request.

use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, PollFd, poll};
use std::env;
use std::ffi::{CString, c_char, c_int, c_long, c_uint, c_void};
use std::fs::{self, File, Metadata};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::time::{Duration, Instant};

const AF_UNIX: c_int = 1;
const SOCK_SEQPACKET: c_int = 5;
const SOCK_NONBLOCK: c_int = 0o4000;
const SOCK_CLOEXEC: c_int = 0o2000000;
const SOL_SOCKET: c_int = 1;
const SO_ERROR: c_int = 4;
const SO_PEERCRED: c_int = 17;
const EINPROGRESS: c_int = 115;
const F_SETLK: c_int = 6;
const F_WRLCK: i16 = 1;
const SEEK_SET: i16 = 0;
const AT_FDCWD: c_int = -100;
const O_RDONLY: u64 = 0;
const O_RDWR: u64 = 2;
const O_CREAT: u64 = 0o100;
const O_CLOEXEC: u64 = 0o2000000;
const O_DIRECTORY: u64 = 0o200000;
const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
const RESOLVE_NO_SYMLINKS: u64 = 0x04;
const RESOLVE_BENEATH: u64 = 0x08;
const SYS_OPENAT2: c_long = 437;
const MAX_PEERS: usize = 8;
const MAX_ACCEPTS_PER_TURN: usize = 4;
const MAX_PACKET: usize = 32;
const PEER_TIMEOUT: Duration = Duration::from_secs(2);
const CLIENT_TIMEOUT_MS: c_int = 1_000;
const SOCKET_NAME: &str = "notifications.sock";
const LOCK_NAME: &str = "notifications.lock";
const APPLICATION_DIRECTORY: &str = "wayface";
const OPEN_CENTER_V1: &[u8] = b"OPEN_CENTER_V1";
const OK: &[u8] = b"OK";
const UNAVAILABLE: &[u8] = b"UNAVAILABLE";
const INVALID: &[u8] = b"INVALID";

#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

#[repr(C)]
struct SockAddrUn {
    sun_family: u16,
    sun_path: [c_char; 108],
}

#[repr(C)]
struct UCred {
    pid: i32,
    uid: u32,
    gid: u32,
}

#[repr(C)]
struct Flock {
    l_type: i16,
    l_whence: i16,
    l_start: i64,
    l_len: i64,
    l_pid: i32,
}

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn mkdirat(dirfd: c_int, pathname: *const c_char, mode: c_uint) -> c_int;
    fn unlinkat(dirfd: c_int, pathname: *const c_char, flags: c_int) -> c_int;
    fn socket(domain: c_int, type_: c_int, protocol: c_int) -> c_int;
    fn bind(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn accept4(fd: c_int, addr: *mut c_void, len: *mut u32, flags: c_int) -> c_int;
    fn connect(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn recv(fd: c_int, buffer: *mut c_void, len: usize, flags: c_int) -> isize;
    fn send(fd: c_int, buffer: *const c_void, len: usize, flags: c_int) -> isize;
    fn getsockopt(
        fd: c_int,
        level: c_int,
        option: c_int,
        value: *mut c_void,
        len: *mut u32,
    ) -> c_int;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn geteuid() -> u32;
}

pub(crate) struct Server {
    _root: OwnedFd,
    directory: OwnedFd,
    _lock: OwnedFd,
    listener: OwnedFd,
    peers: Vec<Peer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    OpenCenter,
}

struct Peer {
    fd: OwnedFd,
    deadline: Instant,
}

impl Server {
    /// Starts the listener after D-Bus ownership has been acquired.
    pub(crate) fn start() -> Result<Self, String> {
        let runtime = RuntimeDirectory::open_for_server()?;
        let lock = open_child(
            runtime.directory.as_raw_fd(),
            LOCK_NAME,
            O_RDWR | O_CREAT,
            0o600,
        )
        .map_err(|error| format!("unable to create notification listener lock: {error}"))?;
        lock_listener(&lock)?;
        let listener = bind_listener(runtime.directory.as_raw_fd())?;
        Ok(Self {
            _root: runtime.root,
            directory: runtime.directory,
            _lock: lock,
            listener,
            peers: Vec::with_capacity(MAX_PEERS),
        })
    }

    pub(crate) fn append_poll_fds(&self, fds: &mut Vec<PollFd>) -> usize {
        let start = fds.len();
        fds.push(PollFd {
            fd: self.listener.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        });
        fds.extend(self.peers.iter().map(|peer| PollFd {
            fd: peer.fd.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        }));
        start
    }

    pub(crate) fn poll_fd_count(&self) -> usize {
        1 + self.peers.len()
    }

    /// Returns one owned action for a validated request; the runtime owns its transition.
    pub(crate) fn process_poll(&mut self, revents: &[i16], now: Instant) -> Option<Action> {
        let (&listener_events, peer_events) = revents.split_first()?;
        if listener_events & POLLIN != 0 {
            self.accept_peers(now);
        }
        let mut open_center = false;
        let mut retained = Vec::with_capacity(self.peers.len());
        for (index, peer) in self.peers.drain(..).enumerate() {
            let events = peer_events.get(index).copied().unwrap_or(0);
            if now >= peer.deadline || events & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                continue;
            }
            match receive_request(peer.fd.as_raw_fd()) {
                RequestResult::Pending => retained.push(peer),
                RequestResult::OpenCenter => open_center = true,
                RequestResult::Invalid => {
                    let _ = send_packet(peer.fd.as_raw_fd(), INVALID);
                }
                RequestResult::Closed => {}
            }
        }
        self.peers = retained;
        open_center.then_some(Action::OpenCenter)
    }

    fn accept_peers(&mut self, now: Instant) {
        for _ in 0..MAX_ACCEPTS_PER_TURN {
            let fd = unsafe {
                // SAFETY: listener is live and accept4 returns a newly owned descriptor on success.
                accept4(
                    self.listener.as_raw_fd(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    SOCK_NONBLOCK | SOCK_CLOEXEC,
                )
            };
            if fd < 0 {
                break;
            }
            // SAFETY: accept4 returned exclusive ownership of this descriptor.
            let peer = unsafe { OwnedFd::from_raw_fd(fd) };
            if !peer_uid_admitted(peer_effective_uid(peer.as_raw_fd()), effective_uid()) {
                continue;
            }
            if self.peers.len() >= MAX_PEERS {
                let _ = send_packet(peer.as_raw_fd(), UNAVAILABLE);
                continue;
            }
            self.peers.push(Peer {
                fd: peer,
                deadline: now + PEER_TIMEOUT,
            });
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The retained directory FD contains this literal child; teardown is idempotent.
        let _ = unlink_child(self.directory.as_raw_fd(), SOCKET_NAME);
    }
}

pub(crate) fn request_open_center() -> Result<(), String> {
    let runtime = RuntimeDirectory::open_for_client()
        .map_err(|_| "notification service is unavailable".to_string())?;
    let path = child_proc_path(runtime.directory.as_raw_fd(), SOCKET_NAME)?;
    let metadata =
        fs::symlink_metadata(&path).map_err(|_| "notification service is unavailable")?;
    if !is_safe_socket_metadata(&metadata, effective_uid()) {
        return Err("notification service socket is unsafe".into());
    }
    let fd = new_socket()?;
    let address = socket_address(&path)?;
    let result = unsafe {
        // SAFETY: address points to a fully initialized Unix-domain address for this call.
        connect(
            fd.as_raw_fd(),
            (&address as *const SockAddrUn).cast(),
            std::mem::size_of::<SockAddrUn>() as u32,
        )
    };
    if result < 0 {
        let error = io::Error::last_os_error();
        if !connection_is_pending(&error) {
            return Err("notification service is unavailable".into());
        }
    }
    wait_writable(fd.as_raw_fd())?;
    connection_completed(fd.as_raw_fd())?;
    if !peer_uid_admitted(peer_effective_uid(fd.as_raw_fd()), effective_uid()) {
        return Err("notification service identity changed".into());
    }
    send_packet(fd.as_raw_fd(), OPEN_CENTER_V1)?;
    let reply = receive_reply(fd.as_raw_fd())?;
    client_reply_result(&reply)
}

struct RuntimeDirectory {
    root: OwnedFd,
    directory: OwnedFd,
}

impl RuntimeDirectory {
    fn open_for_server() -> Result<Self, String> {
        let root = open_runtime_root()?;
        let directory = match open_child(
            root.as_raw_fd(),
            APPLICATION_DIRECTORY,
            O_RDONLY | O_DIRECTORY,
            0,
        ) {
            Ok(fd) => fd,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                create_directory(root.as_raw_fd(), APPLICATION_DIRECTORY)?;
                open_child(
                    root.as_raw_fd(),
                    APPLICATION_DIRECTORY,
                    O_RDONLY | O_DIRECTORY,
                    0,
                )
                .map_err(|error| {
                    format!("unable to open notification runtime directory: {error}")
                })?
            }
            Err(error) => {
                return Err(format!(
                    "unable to open notification runtime directory: {error}"
                ));
            }
        };
        validate_directory_fd(&directory, effective_uid())?;
        Ok(Self { root, directory })
    }

    fn open_for_client() -> Result<Self, String> {
        let root = open_runtime_root()?;
        let directory = open_child(
            root.as_raw_fd(),
            APPLICATION_DIRECTORY,
            O_RDONLY | O_DIRECTORY,
            0,
        )
        .map_err(|_| "notification runtime directory is unavailable".to_string())?;
        validate_directory_fd(&directory, effective_uid())?;
        Ok(Self { root, directory })
    }
}

fn open_runtime_root() -> Result<OwnedFd, String> {
    let value =
        env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is required for notifications")?;
    let path = value
        .into_string()
        .map_err(|_| "XDG_RUNTIME_DIR is not valid UTF-8")?;
    if !runtime_path_is_absolute(&path) {
        return Err("XDG_RUNTIME_DIR must be an absolute path".into());
    }
    let path = CString::new(path).map_err(|_| "XDG_RUNTIME_DIR contains a NUL byte")?;
    let fd = openat2(
        AT_FDCWD,
        &path,
        O_RDONLY | O_DIRECTORY | O_CLOEXEC,
        0,
        RESOLVE_NO_MAGICLINKS | RESOLVE_NO_SYMLINKS,
    )
    .map_err(|error| format!("unable to open XDG_RUNTIME_DIR: {error}"))?;
    validate_directory_fd(&fd, effective_uid())?;
    Ok(fd)
}

fn open_child(dirfd: RawFd, name: &str, flags: u64, mode: u64) -> Result<OwnedFd, io::Error> {
    let name = literal_name(name)?;
    openat2(
        dirfd,
        &name,
        flags | O_CLOEXEC,
        mode,
        RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS | RESOLVE_NO_SYMLINKS,
    )
}

fn openat2(
    dirfd: RawFd,
    path: &CString,
    flags: u64,
    mode: u64,
    resolve: u64,
) -> Result<OwnedFd, io::Error> {
    let how = OpenHow {
        flags,
        mode,
        resolve,
    };
    let fd = unsafe {
        // SAFETY: `path` and `how` remain valid through the syscall; openat2 returns an owned fd.
        syscall(
            SYS_OPENAT2,
            dirfd,
            path.as_ptr(),
            &how,
            std::mem::size_of::<OpenHow>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat2 returned an exclusively owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

fn validate_directory_fd(fd: &OwnedFd, uid: u32) -> Result<(), String> {
    // SAFETY: temporary File ownership is returned intact with into_raw_fd before this function exits.
    let file = unsafe { File::from_raw_fd(fd.as_raw_fd()) };
    let metadata = file
        .metadata()
        .map_err(|error| format!("unable to inspect runtime directory: {error}"))?;
    let _ = std::mem::ManuallyDrop::new(file);
    is_safe_directory_metadata(&metadata, uid)
        .then_some(())
        .ok_or_else(|| "runtime directory must be effective-UID-owned and mode 0700".into())
}

fn is_safe_directory_metadata(metadata: &Metadata, uid: u32) -> bool {
    metadata.is_dir() && metadata.uid() == uid && metadata.mode() & 0o077 == 0
}

fn is_safe_socket_metadata(metadata: &Metadata, uid: u32) -> bool {
    metadata.file_type().is_socket() && metadata.uid() == uid && metadata.mode() & 0o077 == 0
}

fn create_directory(dirfd: RawFd, name: &str) -> Result<(), String> {
    let name = literal_name(name).map_err(|error| error.to_string())?;
    let result = unsafe {
        // SAFETY: dirfd is a retained trusted directory and name is a literal single component.
        mkdirat(dirfd, name.as_ptr(), 0o700)
    };
    if result < 0 && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
        return Err(format!(
            "unable to create notification runtime directory: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn bind_listener(dirfd: RawFd) -> Result<OwnedFd, String> {
    let path = child_proc_path(dirfd, SOCKET_NAME)?;
    let listener = new_socket()?;
    let address = socket_address(&path)?;
    let bind_result = unsafe {
        // SAFETY: address is initialized for this call and listener is an AF_UNIX socket.
        bind(
            listener.as_raw_fd(),
            (&address as *const SockAddrUn).cast(),
            std::mem::size_of::<SockAddrUn>() as u32,
        )
    };
    if bind_result < 0 && io::Error::last_os_error().kind() == io::ErrorKind::AddrInUse {
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("unable to inspect notification socket: {error}"))?;
        if !should_recover_stale_socket(
            true,
            is_safe_socket_metadata(&metadata, effective_uid()),
            socket_refused(&path)?,
        ) {
            return Err("active notification service already owns the runtime socket".into());
        }
        unlink_child(dirfd, SOCKET_NAME)?;
        return bind_listener(dirfd);
    }
    if bind_result < 0 {
        return Err(format!(
            "unable to bind notification socket: {}",
            io::Error::last_os_error()
        ));
    }
    let name = literal_name(SOCKET_NAME).map_err(|error| error.to_string())?;
    let chmod_result = libc_fchmodat(dirfd, name.as_ptr(), 0o600, 0);
    if chmod_result < 0 {
        return Err(format!(
            "unable to secure notification socket: {}",
            io::Error::last_os_error()
        ));
    }
    if unsafe { listen(listener.as_raw_fd(), MAX_PEERS as c_int) } < 0 {
        return Err(format!(
            "unable to listen for notification requests: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(listener)
}

unsafe extern "C" {
    fn fchmodat(dirfd: c_int, pathname: *const c_char, mode: c_uint, flags: c_int) -> c_int;
}
fn libc_fchmodat(dirfd: RawFd, name: *const c_char, mode: c_uint, flags: c_int) -> c_int {
    unsafe { fchmodat(dirfd, name, mode, flags) }
}

fn socket_refused(path: &str) -> Result<bool, String> {
    let fd = new_socket()?;
    let address = socket_address(path)?;
    let result = unsafe {
        connect(
            fd.as_raw_fd(),
            (&address as *const SockAddrUn).cast(),
            std::mem::size_of::<SockAddrUn>() as u32,
        )
    };
    if result == 0 {
        return Ok(false);
    }
    Ok(matches!(
        io::Error::last_os_error().raw_os_error(),
        Some(111)
    ))
}

fn new_socket() -> Result<OwnedFd, String> {
    let fd = unsafe { socket(AF_UNIX, SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(format!(
            "unable to create notification socket: {}",
            io::Error::last_os_error()
        ));
    }
    // SAFETY: socket returned an exclusively owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn peer_effective_uid(fd: RawFd) -> Option<u32> {
    let mut credential = UCred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<UCred>() as u32;
    (unsafe {
        getsockopt(
            fd,
            SOL_SOCKET,
            SO_PEERCRED,
            (&mut credential as *mut UCred).cast(),
            &mut len,
        ) == 0
    } && (len == std::mem::size_of::<UCred>() as u32))
        .then_some(credential.uid)
}

fn connection_is_pending(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock || error.raw_os_error() == Some(EINPROGRESS)
}

fn connection_completed(fd: RawFd) -> Result<(), String> {
    let mut error = 0;
    let mut len = std::mem::size_of::<c_int>() as u32;
    let result = unsafe {
        // SAFETY: `error` and `len` point to initialized, writable storage for `getsockopt`.
        getsockopt(
            fd,
            SOL_SOCKET,
            SO_ERROR,
            (&mut error as *mut c_int).cast(),
            &mut len,
        )
    };
    if result != 0 || len != std::mem::size_of::<c_int>() as u32 || error != 0 {
        return Err("notification service is unavailable".into());
    }
    Ok(())
}

fn peer_uid_admitted(peer_uid: Option<u32>, effective_uid: u32) -> bool {
    peer_uid == Some(effective_uid)
}

fn should_recover_stale_socket(
    lock_held: bool,
    safe_socket: bool,
    connection_refused: bool,
) -> bool {
    lock_held && safe_socket && connection_refused
}

fn runtime_path_is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

fn receive_request(fd: RawFd) -> RequestResult {
    let mut packet = [0_u8; MAX_PACKET];
    let result = unsafe { recv(fd, packet.as_mut_ptr().cast(), packet.len(), 0) };
    match result {
        value
            if value == OPEN_CENTER_V1.len() as isize
                && &packet[..OPEN_CENTER_V1.len()] == OPEN_CENTER_V1 =>
        {
            let _ = send_packet(fd, OK);
            RequestResult::OpenCenter
        }
        0 => RequestResult::Closed,
        value if value > 0 => RequestResult::Invalid,
        _ if io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock => {
            RequestResult::Pending
        }
        _ => RequestResult::Closed,
    }
}

enum RequestResult {
    Pending,
    OpenCenter,
    Invalid,
    Closed,
}

fn send_packet(fd: RawFd, packet: &[u8]) -> Result<(), String> {
    let result = unsafe { send(fd, packet.as_ptr().cast(), packet.len(), 0) };
    (result == packet.len() as isize)
        .then_some(())
        .ok_or_else(|| "notification IPC write failed".into())
}

fn receive_reply(fd: RawFd) -> Result<Vec<u8>, String> {
    wait_readable(fd)?;
    let mut packet = [0_u8; MAX_PACKET];
    let result = unsafe { recv(fd, packet.as_mut_ptr().cast(), packet.len(), 0) };
    if result <= 0 || result as usize > MAX_PACKET {
        return Err("notification service is unavailable".into());
    }
    Ok(packet[..result as usize].to_vec())
}

fn client_reply_result(reply: &[u8]) -> Result<(), String> {
    match reply {
        OK => Ok(()),
        UNAVAILABLE => Err("notification center is unavailable".into()),
        INVALID => Err("notification service rejected the request".into()),
        _ => Err("notification service returned an invalid response".into()),
    }
}

fn wait_writable(fd: RawFd) -> Result<(), String> {
    wait(fd, POLLOUT)
}
fn wait_readable(fd: RawFd) -> Result<(), String> {
    wait(fd, POLLIN)
}
fn wait(fd: RawFd, events: i16) -> Result<(), String> {
    let mut fds = [PollFd {
        fd,
        events,
        revents: 0,
    }];
    let result = unsafe { poll(fds.as_mut_ptr(), fds.len(), CLIENT_TIMEOUT_MS) };
    if result == 1 && fds[0].revents & (POLLERR | POLLHUP | POLLNVAL) == 0 {
        Ok(())
    } else {
        Err("notification service is unavailable".into())
    }
}

fn lock_listener(lock: &OwnedFd) -> Result<(), String> {
    let mut flock = Flock {
        l_type: F_WRLCK,
        l_whence: SEEK_SET,
        l_start: 0,
        l_len: 0,
        l_pid: 0,
    };
    let result = unsafe { fcntl(lock.as_raw_fd(), F_SETLK, &mut flock) };
    (result == 0)
        .then_some(())
        .ok_or_else(|| "notification service is already starting or running".into())
}

fn unlink_child(dirfd: RawFd, name: &str) -> Result<(), String> {
    let name = literal_name(name).map_err(|error| error.to_string())?;
    let result = unsafe { unlinkat(dirfd, name.as_ptr(), 0) };
    if result < 0 && io::Error::last_os_error().kind() != io::ErrorKind::NotFound {
        return Err(format!(
            "unable to remove stale notification socket: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn literal_name(name: &str) -> Result<CString, io::Error> {
    if name.is_empty() || name.contains(['/', '\0']) || matches!(name, "." | "..") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid runtime child name",
        ));
    }
    CString::new(name).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime child name contains NUL",
        )
    })
}

fn child_proc_path(dirfd: RawFd, name: &str) -> Result<String, String> {
    literal_name(name).map_err(|error| error.to_string())?;
    Ok(format!("/proc/self/fd/{dirfd}/{name}"))
}

fn socket_address(path: &str) -> Result<SockAddrUn, String> {
    let bytes = path.as_bytes();
    if bytes.len() >= 108 || bytes.contains(&0) {
        return Err("notification socket path is invalid".into());
    }
    let mut address = SockAddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0; 108],
    };
    for (target, source) in address.sun_path.iter_mut().zip(bytes) {
        *target = *source as c_char;
    }
    Ok(address)
}

fn effective_uid() -> u32 {
    unsafe { geteuid() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixDatagram;

    #[test]
    fn protocol_accepts_only_the_fixed_request() {
        assert_eq!(OPEN_CENTER_V1, b"OPEN_CENTER_V1");
        assert!(OPEN_CENTER_V1.len() <= MAX_PACKET);
        assert!(INVALID.len() <= MAX_PACKET);
    }

    #[test]
    fn literal_names_reject_traversal_and_separators() {
        assert!(literal_name("../socket").is_err());
        assert!(literal_name("socket/name").is_err());
        assert!(literal_name(".").is_err());
    }

    #[test]
    fn malformed_runtime_paths_are_rejected_before_opening() {
        assert!(!runtime_path_is_absolute("relative/runtime"));
        assert!(!runtime_path_is_absolute(""));
        assert!(runtime_path_is_absolute("/run/user/1000"));
    }

    #[test]
    fn ownership_mode_and_type_helpers_reject_unsafe_objects() {
        let root = std::env::temp_dir().join(format!("wayface-ipc-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).expect("test directory should be created");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
            .expect("test directory mode should be set");
        let uid = effective_uid();
        assert!(is_safe_directory_metadata(
            &fs::metadata(&root).expect("directory metadata should exist"),
            uid
        ));
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755))
            .expect("test directory mode should be changed");
        assert!(!is_safe_directory_metadata(
            &fs::metadata(&root).expect("directory metadata should exist"),
            uid
        ));

        let regular = root.join("regular");
        fs::write(&regular, b"not a socket").expect("regular test file should be created");
        assert!(!is_safe_socket_metadata(
            &fs::symlink_metadata(&regular).expect("regular metadata should exist"),
            uid
        ));
        let socket_path = root.join("socket");
        let socket = UnixDatagram::bind(&socket_path).expect("test socket should bind");
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))
            .expect("test socket mode should be set");
        assert!(is_safe_socket_metadata(
            &fs::symlink_metadata(&socket_path).expect("socket metadata should exist"),
            uid
        ));
        drop(socket);
        fs::remove_dir_all(root).expect("test directory should be removed");
    }

    #[test]
    fn peer_admission_requires_the_effective_uid() {
        assert!(peer_uid_admitted(Some(1000), 1000));
        assert!(!peer_uid_admitted(Some(1001), 1000));
        assert!(!peer_uid_admitted(None, 1000));
    }

    #[test]
    fn bounded_peer_policy_is_fixed() {
        assert_eq!(MAX_PEERS, 8);
        const { assert!(MAX_ACCEPTS_PER_TURN <= MAX_PEERS) };
    }

    #[test]
    fn stale_socket_recovery_requires_the_listener_lock() {
        assert!(should_recover_stale_socket(true, true, true));
        assert!(!should_recover_stale_socket(false, true, true));
        assert!(!should_recover_stale_socket(true, false, true));
        assert!(!should_recover_stale_socket(true, true, false));
    }

    #[test]
    fn unavailable_client_result_is_actionable() {
        assert_eq!(
            wait(-1, POLLIN),
            Err("notification service is unavailable".into())
        );
        assert_eq!(
            client_reply_result(UNAVAILABLE),
            Err("notification center is unavailable".into())
        );
    }

    #[test]
    fn pending_connect_accepts_in_progress_until_poll_confirms_completion() {
        assert!(connection_is_pending(&io::Error::from_raw_os_error(
            EINPROGRESS
        )));
        assert!(!connection_is_pending(&io::Error::from(
            io::ErrorKind::ConnectionRefused
        )));
    }
}
