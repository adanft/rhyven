//! Private, session-local stream IPC syncing notifications between the resident
//! service and the unified Control Center overlay.
//!
//! Uses a single-client length-prefixed binary protocol over `AF_UNIX` `SOCK_STREAM`
//! inside `$XDG_RUNTIME_DIR/rhyven` (`0700` dir, `0600` socket, `SO_PEERCRED` UID
//! verification). Stream EOF immediately tells the resident that the panel closed so
//! notification toast suppression never gets stuck.

use crate::features::notifications::markup::BodyLink;
use crate::features::notifications::model::{
    NotificationAction, NotificationId, Urgency, openable_path,
};
use crate::platform::icon::IconPixels;
use crate::platform::secure_dir::{self, DirectoryAccess, effective_uid};
use crate::platform::timer::{POLLIN, POLLOUT};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;

const SOCKET_NAME: &str = "notifications-panel-v1.sock";
const LOCK_NAME: &str = "notifications-panel-v1.sock.lock";
const PROTOCOL_VERSION: u8 = 1;
const SOL_SOCKET: c_int = 1;
const SO_PEERCRED: c_int = 17;

const MAX_SNAPSHOT_FRAME: usize = 4 * 1024 * 1024;
const MAX_COMMAND_FRAME: usize = 8 * 1024;
const MAX_RECORDS: usize = 500;
const MAX_ACTIONS: usize = 8;
const MAX_LINKS: usize = 16;
const MAX_TEXT_BYTES: usize = 16 * 1024;
const MAX_SHORT_BYTES: usize = 2 * 1024;
const MAX_IMAGE_SIDE: i32 = 64;
const MAX_IMAGES_BUDGET: usize = 2 * 1024 * 1024;
const MAX_PENDING_COMMANDS: usize = 32;

#[repr(C)]
struct UCred {
    pid: i32,
    uid: u32,
    gid: u32,
}

unsafe extern "C" {
    fn fchmodat(dirfd: c_int, pathname: *const c_char, mode: c_uint, flags: c_int) -> c_int;
    fn getsockopt(
        fd: c_int,
        level: c_int,
        option: c_int,
        value: *mut c_void,
        len: *mut u32,
    ) -> c_int;
}

/// One notification entry mirrored from the resident service into the Control Center.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PanelNotification {
    pub id: NotificationId,
    pub app_name: String,
    pub app_icon: String,
    pub desktop_entry: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<NotificationAction>,
    pub body_links: Vec<BodyLink>,
    pub urgency: Urgency,
    pub unread: bool,
    pub received_unix: u64,
    pub actionable: bool,
    pub file: Option<String>,
    pub image: Option<Arc<IconPixels>>,
}

/// Full bounded notification view pushed from the resident to the Control Center.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NotificationSnapshot {
    pub available: bool,
    pub dnd_enabled: bool,
    pub unread_count: u32,
    pub records: Vec<PanelNotification>,
}

/// Action requested by the Control Center's Notifications tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotificationCommand {
    SetVisible(bool),
    ToggleDnd,
    ClearHistory,
    Dismiss(NotificationId),
    InvokeAction { id: NotificationId, key: String },
    OpenLink(String),
}

/// Events surfaced by [`Host`] to the resident event loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostEvent {
    Connected,
    Command(NotificationCommand),
    Disconnected,
}

fn verify_peer_uid(fd: RawFd) -> bool {
    let mut cred = UCred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<UCred>() as u32;
    // SAFETY: `fd` is a live Unix socket descriptor and `cred`/`len` match `SO_PEERCRED`.
    if unsafe {
        getsockopt(
            fd,
            SOL_SOCKET,
            SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    } != 0
    {
        return false;
    }
    len as usize == std::mem::size_of::<UCred>() && cred.uid == effective_uid()
}

struct FrameReader {
    max_frame: usize,
    header: [u8; 4],
    header_read: usize,
    body: Vec<u8>,
    body_read: usize,
}

impl FrameReader {
    fn new(max_frame: usize) -> Self {
        Self {
            max_frame,
            header: [0; 4],
            header_read: 0,
            body: Vec::new(),
            body_read: 0,
        }
    }

    /// Reads available frames without blocking. Returns `Err(())` on EOF, protocol error, or I/O error.
    fn read_frames(&mut self, stream: &mut UnixStream, limit: usize) -> Result<Vec<Vec<u8>>, ()> {
        let mut frames = Vec::new();
        while frames.len() < limit {
            if self.header_read < 4 {
                match stream.read(&mut self.header[self.header_read..]) {
                    Ok(0) => return Err(()),
                    Ok(n) => {
                        self.header_read += n;
                        if self.header_read < 4 {
                            break;
                        }
                        let len = u32::from_le_bytes(self.header) as usize;
                        if len == 0 || len > self.max_frame {
                            return Err(());
                        }
                        self.body = vec![0; len];
                        self.body_read = 0;
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => return Err(()),
                }
            }
            if self.header_read == 4 {
                match stream.read(&mut self.body[self.body_read..]) {
                    Ok(0) => return Err(()),
                    Ok(n) => {
                        self.body_read += n;
                        if self.body_read == self.body.len() {
                            frames.push(std::mem::take(&mut self.body));
                            self.header_read = 0;
                            self.body_read = 0;
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => return Err(()),
                }
            }
        }
        Ok(frames)
    }
}

struct FrameWriter {
    current: Vec<u8>,
    written: usize,
}

impl FrameWriter {
    fn new() -> Self {
        Self {
            current: Vec::new(),
            written: 0,
        }
    }

    fn is_idle(&self) -> bool {
        self.written >= self.current.len()
    }

    fn start_frame(&mut self, payload: &[u8]) {
        self.current.clear();
        self.current.reserve(4 + payload.len());
        self.current
            .extend_from_slice(&(payload.len() as u32).to_le_bytes());
        self.current.extend_from_slice(payload);
        self.written = 0;
    }

    fn flush(&mut self, stream: &mut UnixStream) -> Result<(), ()> {
        while self.written < self.current.len() {
            match stream.write(&self.current[self.written..]) {
                Ok(0) => return Err(()),
                Ok(n) => self.written += n,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return Err(()),
            }
        }
        if self.written >= self.current.len() {
            self.current.clear();
            self.written = 0;
        }
        Ok(())
    }
}

struct Peer {
    stream: UnixStream,
    reader: FrameReader,
    writer: FrameWriter,
    /// Coalesced latest snapshot waiting to be transmitted once the current frame finishes.
    queued_snapshot: Option<Vec<u8>>,
}

impl Peer {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            reader: FrameReader::new(MAX_COMMAND_FRAME),
            writer: FrameWriter::new(),
            queued_snapshot: None,
        }
    }

    fn wants_write(&self) -> bool {
        !self.writer.is_idle() || self.queued_snapshot.is_some()
    }

    fn flush_writes(&mut self) -> Result<(), ()> {
        self.writer.flush(&mut self.stream)?;
        while self.writer.is_idle() {
            let Some(next) = self.queued_snapshot.take() else {
                break;
            };
            self.writer.start_frame(&next);
            self.writer.flush(&mut self.stream)?;
        }
        Ok(())
    }
}

/// Resident-side server holding at most one active Control Center client.
pub(crate) struct Host {
    listener: UnixListener,
    directory: OwnedFd,
    _lock: File,
    peer: Option<Peer>,
}

impl Host {
    pub(crate) fn start() -> Option<Self> {
        let root = secure_dir::open_root("XDG_RUNTIME_DIR", DirectoryAccess::Private).ok()?;
        Self::start_in(&root)
    }

    fn start_in(root: &OwnedFd) -> Option<Self> {
        let directory = secure_dir::open_or_create_directory(
            root.as_raw_fd(),
            "rhyven",
            DirectoryAccess::Private,
        )
        .ok()?;
        let fd = directory.as_raw_fd();
        let lock = File::from(secure_dir::open_or_create_private_file(fd, LOCK_NAME).ok()?);
        lock.try_lock().ok()?;
        let path = format!("/proc/self/fd/{fd}/{SOCKET_NAME}");
        if path.len() >= 108 {
            return None;
        }
        if let Ok(metadata) = std::fs::symlink_metadata(&path) {
            if !metadata.file_type().is_socket() {
                return None;
            }
            secure_dir::unlink_child(fd, SOCKET_NAME).ok()?;
        }
        let listener = UnixListener::bind(&path).ok()?;
        let child = secure_dir::literal_name(SOCKET_NAME).ok()?;
        // SAFETY: `fd` is a validated private directory FD and `child` is a literal name.
        if unsafe { fchmodat(fd, child.as_ptr(), 0o600, 0) } < 0 {
            let _ = secure_dir::unlink_child(fd, SOCKET_NAME);
            return None;
        }
        listener.set_nonblocking(true).ok()?;
        Some(Self {
            listener,
            directory,
            _lock: lock,
            peer: None,
        })
    }

    pub(crate) fn listener_fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    pub(crate) fn peer_fd(&self) -> Option<(RawFd, i16)> {
        let peer = self.peer.as_ref()?;
        let mut events = POLLIN;
        if peer.wants_write() {
            events |= POLLOUT;
        }
        Some((peer.stream.as_raw_fd(), events))
    }

    pub(crate) fn has_peer(&self) -> bool {
        self.peer.is_some()
    }

    /// Queues the latest notification snapshot for the connected panel (coalescing bursts).
    /// Returns `false` if the peer disconnected while writing.
    pub(crate) fn publish(&mut self, snapshot: &NotificationSnapshot) -> bool {
        let Some(peer) = self.peer.as_mut() else {
            return true;
        };
        let encoded = encode_snapshot(snapshot);
        if encoded.len() > MAX_SNAPSHOT_FRAME {
            return true;
        }
        if peer.writer.is_idle() {
            peer.writer.start_frame(&encoded);
        } else {
            peer.queued_snapshot = Some(encoded);
        }
        if peer.flush_writes().is_err() {
            self.peer = None;
            return false;
        }
        true
    }

    /// Services ready listener and peer descriptors without blocking.
    pub(crate) fn poll_events(&mut self, listener_ready: bool, peer_ready: bool) -> Vec<HostEvent> {
        let mut events = Vec::new();
        if peer_ready && let Some(peer) = self.peer.as_mut() {
            let read_ok = match peer.reader.read_frames(&mut peer.stream, 16) {
                Ok(frames) => {
                    for frame in frames {
                        if let Some(cmd) = decode_command(&frame) {
                            events.push(HostEvent::Command(cmd));
                        }
                    }
                    true
                }
                Err(()) => false,
            };
            let write_ok = read_ok && peer.flush_writes().is_ok();
            if !write_ok {
                self.peer = None;
                events.push(HostEvent::Disconnected);
            }
        }
        if listener_ready {
            for _ in 0..4 {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        if !verify_peer_uid(stream.as_raw_fd())
                            || stream.set_nonblocking(true).is_err()
                        {
                            continue;
                        }
                        if self.peer.is_some() {
                            events.push(HostEvent::Disconnected);
                        }
                        self.peer = Some(Peer::new(stream));
                        events.push(HostEvent::Connected);
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        }
        events
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = secure_dir::unlink_child(self.directory.as_raw_fd(), SOCKET_NAME);
    }
}

/// Control Center client connected to the resident's notification panel host.
pub(crate) struct Client {
    stream: UnixStream,
    reader: FrameReader,
    writer: FrameWriter,
    queued: VecDeque<Vec<u8>>,
    closed: bool,
}

impl Client {
    pub(crate) fn connect() -> Option<Self> {
        let root = secure_dir::open_root("XDG_RUNTIME_DIR", DirectoryAccess::Private).ok()?;
        Self::connect_in(&root)
    }

    fn connect_in(root: &OwnedFd) -> Option<Self> {
        let directory = secure_dir::open_or_create_directory(
            root.as_raw_fd(),
            "rhyven",
            DirectoryAccess::Private,
        )
        .ok()?;
        let path = format!("/proc/self/fd/{}/{SOCKET_NAME}", directory.as_raw_fd());
        if path.len() >= 108 {
            return None;
        }
        let stream = UnixStream::connect(&path).ok()?;
        if !verify_peer_uid(stream.as_raw_fd()) {
            return None;
        }
        stream.set_nonblocking(true).ok()?;
        Some(Self {
            stream,
            reader: FrameReader::new(MAX_SNAPSHOT_FRAME),
            writer: FrameWriter::new(),
            queued: VecDeque::new(),
            closed: false,
        })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    pub(crate) fn events(&self) -> i16 {
        let mut events = POLLIN;
        if !self.writer.is_idle() || !self.queued.is_empty() {
            events |= POLLOUT;
        }
        events
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(crate) fn send(&mut self, command: NotificationCommand) -> bool {
        if self.closed || self.queued.len() >= MAX_PENDING_COMMANDS {
            return false;
        }
        let encoded = encode_command(&command);
        if encoded.len() > MAX_COMMAND_FRAME {
            return false;
        }
        if self.writer.is_idle() && self.queued.is_empty() {
            self.writer.start_frame(&encoded);
        } else {
            self.queued.push_back(encoded);
        }
        if self.flush_writes().is_err() {
            self.closed = true;
            return false;
        }
        true
    }

    fn flush_writes(&mut self) -> Result<(), ()> {
        self.writer.flush(&mut self.stream)?;
        while self.writer.is_idle() {
            let Some(next) = self.queued.pop_front() else {
                break;
            };
            self.writer.start_frame(&next);
            self.writer.flush(&mut self.stream)?;
        }
        Ok(())
    }

    /// Reads the newest snapshot available and flushes queued commands.
    pub(crate) fn poll_ready(&mut self) -> Option<NotificationSnapshot> {
        if self.closed {
            return None;
        }
        let mut latest = None;
        match self.reader.read_frames(&mut self.stream, 8) {
            Ok(frames) => {
                for frame in frames {
                    if let Some(snapshot) = decode_snapshot(&frame) {
                        latest = Some(snapshot);
                    }
                }
            }
            Err(()) => {
                self.closed = true;
                return None;
            }
        }
        if self.flush_writes().is_err() {
            self.closed = true;
        }
        latest
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
pub(crate) fn test_pair(root: &OwnedFd) -> (Host, Client) {
    let mut host = Host::start_in(root).expect("test host should bind");
    let client = Client::connect_in(root).expect("test client should connect");
    let events = host.poll_events(true, false);
    assert_eq!(events, vec![HostEvent::Connected]);
    (host, client)
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_str(out: &mut Vec<u8>, value: &str, max_bytes: usize) {
    let mut end = value.len().min(max_bytes);
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &value.as_bytes()[..end];
    push_u32(out, slice.len() as u32);
    out.extend_from_slice(slice);
}

struct Cursor<'a> {
    bytes: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.bytes.len() < n {
            return None;
        }
        let (head, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn string(&mut self, max_bytes: usize) -> Option<String> {
        let len = self.u32()? as usize;
        if len > max_bytes {
            return None;
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw).ok().map(str::to_owned)
    }
}

fn encode_snapshot(snapshot: &NotificationSnapshot) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.push(PROTOCOL_VERSION);
    out.push(u8::from(snapshot.available));
    out.push(u8::from(snapshot.dnd_enabled));
    push_u32(&mut out, snapshot.unread_count);
    let count = snapshot.records.len().min(MAX_RECORDS);
    push_u32(&mut out, count as u32);
    let mut image_budget = MAX_IMAGES_BUDGET;
    for record in snapshot.records.iter().take(count) {
        push_u32(&mut out, record.id.get());
        push_str(&mut out, &record.app_name, MAX_SHORT_BYTES);
        push_str(&mut out, &record.app_icon, MAX_SHORT_BYTES);
        push_str(&mut out, &record.desktop_entry, MAX_SHORT_BYTES);
        push_str(&mut out, &record.summary, MAX_SHORT_BYTES);
        push_str(&mut out, &record.body, MAX_TEXT_BYTES);
        out.push(match record.urgency {
            Urgency::Low => 0,
            Urgency::Normal => 1,
            Urgency::Critical => 2,
        });
        out.push(u8::from(record.unread));
        out.push(u8::from(record.actionable));
        push_u64(&mut out, record.received_unix);
        match &record.file {
            Some(path) => {
                out.push(1);
                push_str(&mut out, path, MAX_SHORT_BYTES);
            }
            None => out.push(0),
        }
        let actions = record.actions.len().min(MAX_ACTIONS);
        push_u32(&mut out, actions as u32);
        for action in record.actions.iter().take(actions) {
            push_str(&mut out, &action.key, MAX_SHORT_BYTES);
            push_str(&mut out, &action.label, MAX_SHORT_BYTES);
        }
        let links = record.body_links.len().min(MAX_LINKS);
        push_u32(&mut out, links as u32);
        for link in record.body_links.iter().take(links) {
            push_u32(&mut out, link.range.start as u32);
            push_u32(&mut out, link.range.end as u32);
            push_str(&mut out, &link.target, MAX_SHORT_BYTES);
        }
        if let Some(image) = &record.image
            && (1..=MAX_IMAGE_SIDE).contains(&image.width)
            && (1..=MAX_IMAGE_SIDE).contains(&image.height)
            && image.pixels.len() == (image.width * image.height * 4) as usize
            && image.pixels.len() <= image_budget
        {
            image_budget -= image.pixels.len();
            out.push(1);
            push_u32(&mut out, image.width as u32);
            push_u32(&mut out, image.height as u32);
            out.extend_from_slice(&image.pixels);
        } else {
            out.push(0);
        }
    }
    out
}

fn decode_snapshot(bytes: &[u8]) -> Option<NotificationSnapshot> {
    if bytes.len() > MAX_SNAPSHOT_FRAME {
        return None;
    }
    let mut cursor = Cursor::new(bytes);
    if cursor.u8()? != PROTOCOL_VERSION {
        return None;
    }
    let available = cursor.bool()?;
    let dnd_enabled = cursor.bool()?;
    let unread_count = cursor.u32()?;
    let count = cursor.u32()? as usize;
    if count > MAX_RECORDS {
        return None;
    }
    let mut records = Vec::with_capacity(count);
    let mut image_budget = MAX_IMAGES_BUDGET;
    for _ in 0..count {
        let id = NotificationId::new(cursor.u32()?)?;
        let app_name = cursor.string(MAX_SHORT_BYTES)?;
        let app_icon = cursor.string(MAX_SHORT_BYTES)?;
        let desktop_entry = cursor.string(MAX_SHORT_BYTES)?;
        let summary = cursor.string(MAX_SHORT_BYTES)?;
        let body = cursor.string(MAX_TEXT_BYTES)?;
        let urgency = match cursor.u8()? {
            0 => Urgency::Low,
            1 => Urgency::Normal,
            2 => Urgency::Critical,
            _ => return None,
        };
        let unread = cursor.bool()?;
        let actionable = cursor.bool()?;
        let received_unix = cursor.u64()?;
        let file = if cursor.bool()? {
            let raw = cursor.string(MAX_SHORT_BYTES)?;
            openable_path(&raw).then_some(raw)
        } else {
            None
        };
        let action_count = cursor.u32()? as usize;
        if action_count > MAX_ACTIONS {
            return None;
        }
        let mut actions = Vec::with_capacity(action_count);
        for _ in 0..action_count {
            let key = cursor.string(MAX_SHORT_BYTES)?;
            let label = cursor.string(MAX_SHORT_BYTES)?;
            actions.push(NotificationAction { key, label });
        }
        let link_count = cursor.u32()? as usize;
        if link_count > MAX_LINKS {
            return None;
        }
        let mut body_links = Vec::with_capacity(link_count);
        for _ in 0..link_count {
            let start = cursor.u32()? as usize;
            let end = cursor.u32()? as usize;
            let target = cursor.string(MAX_SHORT_BYTES)?;
            if let Some(link) = BodyLink::new(&body, start..end, target) {
                body_links.push(link);
            }
        }
        let image = if cursor.bool()? {
            let width = i32::try_from(cursor.u32()?).ok()?;
            let height = i32::try_from(cursor.u32()?).ok()?;
            if !(1..=MAX_IMAGE_SIDE).contains(&width) || !(1..=MAX_IMAGE_SIDE).contains(&height) {
                return None;
            }
            let len = (width * height * 4) as usize;
            if len > image_budget {
                return None;
            }
            image_budget -= len;
            let pixels = cursor.take(len)?.to_vec();
            Some(Arc::new(IconPixels {
                width,
                height,
                pixels,
            }))
        } else {
            None
        };
        records.push(PanelNotification {
            id,
            app_name,
            app_icon,
            desktop_entry,
            summary,
            body,
            actions,
            body_links,
            urgency,
            unread,
            received_unix,
            actionable,
            file,
            image,
        });
    }
    if !cursor.bytes.is_empty() {
        return None;
    }
    Some(NotificationSnapshot {
        available,
        dnd_enabled,
        unread_count,
        records,
    })
}

fn encode_command(command: &NotificationCommand) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.push(PROTOCOL_VERSION);
    match command {
        NotificationCommand::SetVisible(visible) => {
            out.push(0);
            out.push(u8::from(*visible));
        }
        NotificationCommand::ToggleDnd => out.push(1),
        NotificationCommand::ClearHistory => out.push(2),
        NotificationCommand::Dismiss(id) => {
            out.push(3);
            push_u32(&mut out, id.get());
        }
        NotificationCommand::InvokeAction { id, key } => {
            out.push(4);
            push_u32(&mut out, id.get());
            push_str(&mut out, key, MAX_SHORT_BYTES);
        }
        NotificationCommand::OpenLink(target) => {
            out.push(5);
            push_str(&mut out, target, MAX_SHORT_BYTES);
        }
    }
    out
}

fn decode_command(bytes: &[u8]) -> Option<NotificationCommand> {
    if bytes.len() > MAX_COMMAND_FRAME {
        return None;
    }
    let mut cursor = Cursor::new(bytes);
    if cursor.u8()? != PROTOCOL_VERSION {
        return None;
    }
    let command = match cursor.u8()? {
        0 => NotificationCommand::SetVisible(cursor.bool()?),
        1 => NotificationCommand::ToggleDnd,
        2 => NotificationCommand::ClearHistory,
        3 => NotificationCommand::Dismiss(NotificationId::new(cursor.u32()?)?),
        4 => {
            let id = NotificationId::new(cursor.u32()?)?;
            let key = cursor.string(MAX_SHORT_BYTES)?;
            NotificationCommand::InvokeAction { id, key }
        }
        5 => {
            let target = cursor.string(MAX_SHORT_BYTES)?;
            if !BodyLink::target_is_valid(&target) {
                return None;
            }
            NotificationCommand::OpenLink(target)
        }
        _ => return None,
    };
    cursor.bytes.is_empty().then_some(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rhyven-notif-panel-ipc-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn open(&self) -> OwnedFd {
            File::open(&self.0).unwrap().into()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn host_and_client_sync_snapshots_commands_and_eof_disconnect() {
        let dir = TempDir::new("sync");
        let root = dir.open();
        let (mut host, mut client) = test_pair(&root);
        let mode = std::fs::symlink_metadata(dir.0.join("rhyven").join(SOCKET_NAME))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let snapshot = NotificationSnapshot {
            available: true,
            dnd_enabled: true,
            unread_count: 1,
            records: vec![PanelNotification {
                id: NotificationId::new(7).unwrap(),
                app_name: "Chat".into(),
                app_icon: "chat".into(),
                desktop_entry: "org.example.Chat".into(),
                summary: "Hello".into(),
                body: "Visit https://example.org today".into(),
                actions: vec![NotificationAction {
                    key: "reply".into(),
                    label: "Reply".into(),
                }],
                body_links: vec![
                    BodyLink::new(
                        "Visit https://example.org today",
                        6..25,
                        "https://example.org".into(),
                    )
                    .unwrap(),
                ],
                urgency: Urgency::Critical,
                unread: true,
                received_unix: 1_700_000_000,
                actionable: true,
                file: Some("/tmp/capture.png".into()),
                image: Some(Arc::new(IconPixels {
                    width: 2,
                    height: 2,
                    pixels: vec![0xaa; 16],
                })),
            }],
        };

        host.publish(&snapshot);
        assert_eq!(client.poll_ready(), Some(snapshot));

        for cmd in [
            NotificationCommand::SetVisible(true),
            NotificationCommand::ToggleDnd,
            NotificationCommand::Dismiss(NotificationId::new(7).unwrap()),
            NotificationCommand::InvokeAction {
                id: NotificationId::new(7).unwrap(),
                key: "reply".into(),
            },
            NotificationCommand::OpenLink("https://example.org".into()),
            NotificationCommand::ClearHistory,
        ] {
            assert!(client.send(cmd.clone()));
            assert_eq!(host.poll_events(false, true), vec![HostEvent::Command(cmd)]);
        }

        drop(client);
        assert_eq!(host.poll_events(false, true), vec![HostEvent::Disconnected]);
        assert!(!host.has_peer());
    }

    #[test]
    fn decoder_rejects_malformed_links_versions_and_truncated_frames() {
        let bad_link = encode_command(&NotificationCommand::OpenLink("file:///etc/passwd".into()));
        assert_eq!(decode_command(&bad_link), None);
        assert_eq!(decode_command(&[99, 1]), None);
        assert_eq!(decode_snapshot(&[PROTOCOL_VERSION, 1]), None);
    }
}
