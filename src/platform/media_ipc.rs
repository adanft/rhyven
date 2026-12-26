//! Private datagrams for the single menu slot. The resident sends a complete, bounded
//! view, never a file path or bus address. Only it can choose a destination for a command.

use super::icon::IconPixels;
use super::mpris::Command;
use super::secure_dir::{self, DirectoryAccess};
use crate::features::media::{Button, Controls, NowPlaying, Repeat};
use std::ffi::{c_char, c_int, c_uint};
use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

unsafe extern "C" {
    fn fchmodat(dirfd: c_int, pathname: *const c_char, mode: c_uint, flags: c_int) -> c_int;
}

const HOST: &str = "media-v1.sock";
const PANEL: &str = "media-panel-v1.sock";
const MAX: usize = 60 * 1024;
const SUBSCRIBE: &[u8] = b"watch";
const RECEIVED: &[u8] = b"seen";

struct Endpoint {
    socket: UnixDatagram,
    directory: OwnedFd,
    _lock: File,
    name: &'static str,
}

impl Endpoint {
    fn bind(name: &'static str) -> Option<Self> {
        let root = secure_dir::open_root("XDG_RUNTIME_DIR", DirectoryAccess::Private).ok()?;
        Self::bind_in(&root, name)
    }

    fn bind_in(root: &OwnedFd, name: &'static str) -> Option<Self> {
        let directory = secure_dir::open_or_create_directory(
            root.as_raw_fd(),
            "rhyven",
            DirectoryAccess::Private,
        )
        .ok()?;
        let fd = directory.as_raw_fd();
        let lock =
            File::from(secure_dir::open_or_create_private_file(fd, &format!("{name}.lock")).ok()?);
        lock.try_lock().ok()?;
        let path = format!("/proc/self/fd/{fd}/{name}");
        if path.len() >= 108 {
            return None;
        }
        if let Ok(metadata) = std::fs::symlink_metadata(&path) {
            if !metadata.file_type().is_socket() {
                return None;
            }
            secure_dir::unlink_child(fd, name).ok()?;
        }
        let socket = UnixDatagram::bind(path).ok()?;
        let child = secure_dir::literal_name(name).ok()?;
        // SAFETY: `fd` is a validated private directory FD and `child` is a literal name.
        if unsafe { fchmodat(fd, child.as_ptr(), 0o600, 0) } < 0 {
            let _ = secure_dir::unlink_child(fd, name);
            return None;
        }
        let endpoint = Self {
            socket,
            directory,
            name,
            _lock: lock,
        };
        endpoint.socket.set_nonblocking(true).ok()?;
        Some(endpoint)
    }

    fn peer(&self, name: &str) -> PathBuf {
        format!("/proc/self/fd/{}/{name}", self.directory.as_raw_fd()).into()
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = secure_dir::unlink_child(self.directory.as_raw_fd(), self.name);
    }
}

pub(crate) struct Host {
    endpoint: Endpoint,
    delivery: Delivery,
}

/// Keep one snapshot in flight. If the menu stalls, send the latest state
/// when it catches up, rather than dropping the last update in a burst.
enum Delivery {
    Closed,
    Ready,
    InFlight,
    Changed,
}

impl Host {
    pub fn start() -> Option<Self> {
        Some(Self {
            endpoint: Endpoint::bind(HOST)?,
            delivery: Delivery::Closed,
        })
    }
    pub fn fd(&self) -> RawFd {
        self.endpoint.socket.as_raw_fd()
    }

    pub fn receive(&mut self, state: Option<&NowPlaying>) -> Option<Command> {
        let mut bytes = [0; 18];
        let n = self.endpoint.socket.recv(&mut bytes).ok()?;
        if &bytes[..n] == SUBSCRIBE
            || (&bytes[..n] == RECEIVED && matches!(self.delivery, Delivery::Changed))
        {
            self.delivery = Delivery::Ready;
            self.publish(state);
            return None;
        }
        if &bytes[..n] == RECEIVED && matches!(self.delivery, Delivery::InFlight) {
            self.delivery = Delivery::Ready;
            return None;
        }
        if n != 17 {
            return None;
        }
        let button = *Button::ALL.get(bytes[0] as usize)?;
        let generation = u64::from_le_bytes(bytes[1..9].try_into().ok()?);
        let fraction = f64::from_le_bytes(bytes[9..17].try_into().ok()?);
        if !(0.0..=1.0).contains(&fraction) {
            return None;
        }
        Some(Command {
            generation,
            button,
            fraction,
        })
    }

    pub fn publish(&mut self, state: Option<&NowPlaying>) {
        match self.delivery {
            Delivery::Closed => return,
            Delivery::Ready => {}
            Delivery::InFlight | Delivery::Changed => {
                self.delivery = Delivery::Changed;
                return;
            }
        }
        let mut bytes = state.map_or_else(Vec::new, encode);
        if bytes.len() > MAX {
            // Fall back to metadata without artwork rather than exceeding the receiver's bound.
            if let Some(state) = state
                && state.art.is_some()
            {
                let mut trimmed = state.clone();
                trimmed.art = None;
                bytes = encode(&trimmed);
            }
            if bytes.len() > MAX {
                super::log::line(
                    super::log::Level::Error,
                    "media.ipc",
                    "media snapshot exceeded datagram size budget; dropping update",
                );
                return;
            }
        }
        self.delivery = match self
            .endpoint
            .socket
            .send_to(&bytes, self.endpoint.peer(PANEL))
        {
            Ok(_) => Delivery::InFlight,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                // Peer queue is temporarily full; keep pending so its next RECEIVED ack retries.
                Delivery::Changed
            }
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused
                ) =>
            {
                Delivery::Closed
            }
            Err(error) => {
                super::log::line(
                    super::log::Level::Error,
                    "media.ipc",
                    &format!("unable to publish media snapshot: {error}"),
                );
                Delivery::Closed
            }
        };
    }
}

pub(crate) struct Client(Endpoint);

#[cfg(test)]
pub(crate) fn test_pair(root: &OwnedFd) -> (Host, Client) {
    let host = Host {
        endpoint: Endpoint::bind_in(root, HOST).unwrap(),
        delivery: Delivery::Closed,
    };
    let client = Client::subscribe(Endpoint::bind_in(root, PANEL).unwrap()).unwrap();
    (host, client)
}

impl Client {
    pub fn connect() -> Option<Self> {
        Self::subscribe(Endpoint::bind(PANEL)?)
    }
    fn subscribe(endpoint: Endpoint) -> Option<Self> {
        endpoint.socket.connect(endpoint.peer(HOST)).ok()?;
        endpoint.socket.send(SUBSCRIBE).ok()?;
        Some(Self(endpoint))
    }
    pub fn fd(&self) -> RawFd {
        self.0.socket.as_raw_fd()
    }
    pub fn send(&self, command: Command) -> bool {
        let mut bytes = [command.button as u8; 17];
        bytes[1..9].copy_from_slice(&command.generation.to_le_bytes());
        bytes[9..].copy_from_slice(&command.fraction.to_le_bytes());
        self.0.socket.send(&bytes).is_ok()
    }
    pub fn receive(&self) -> Option<Option<NowPlaying>> {
        let mut bytes = vec![0; MAX + 1];
        let n = self.0.socket.recv(&mut bytes).ok()?;
        let _ = self.0.socket.send(RECEIVED);
        if n == 0 {
            return Some(None);
        }
        decode(&bytes[..n]).map(Some)
    }
}

// UTF-8 fields are single lines. Binary artwork follows their final newline.
fn encode(s: &NowPlaying) -> Vec<u8> {
    let c = s.controls;
    let shuffle = c.shuffle.map_or(2, u8::from);
    let repeat = match c.repeat {
        Some(Repeat::Off) => 0,
        Some(Repeat::Playlist) => 1,
        Some(Repeat::Track) => 2,
        None => 3,
    };
    let (w, h) = s.art.as_ref().map_or((0, 0), |p| (p.width, p.height));
    let mut bytes = format!(
        "{} {} {} {shuffle} {repeat} {} {} {} {w} {h}\n{}\n{}\n{}\n{}\n",
        s.generation,
        c.enabled,
        c.playing,
        s.elapsed(Instant::now()).unwrap_or(-1.0),
        s.length,
        s.rate,
        s.source,
        s.title,
        s.artist,
        s.album
    )
    .into_bytes();
    if let Some(art) = &s.art {
        bytes.extend_from_slice(&art.pixels);
    }
    bytes
}

fn decode(bytes: &[u8]) -> Option<NowPlaying> {
    if bytes.len() > MAX {
        return None;
    }
    let mut parts = bytes.splitn(6, |b| *b == b'\n');
    let mut field = || {
        std::str::from_utf8(parts.next()?)
            .ok()
            .filter(|s| s.len() <= 1024)
    };
    let mut fields = field()?.split_ascii_whitespace();
    let generation = fields.next()?.parse().ok()?;
    let controls = Controls {
        enabled: fields.next()?.parse().ok()?,
        playing: fields.next()?.parse().ok()?,
        shuffle: match fields.next()? {
            "0" => Some(false),
            "1" => Some(true),
            "2" => None,
            _ => return None,
        },
        repeat: match fields.next()? {
            "0" => Some(Repeat::Off),
            "1" => Some(Repeat::Playlist),
            "2" => Some(Repeat::Track),
            "3" => None,
            _ => return None,
        },
    };
    let pos: f64 = fields.next()?.parse().ok()?;
    let length: f64 = fields.next()?.parse().ok()?;
    let rate: f64 = fields.next()?.parse().ok()?;
    let width: i32 = fields.next()?.parse().ok()?;
    let height: i32 = fields.next()?.parse().ok()?;
    if !(-1.0..=length).contains(&pos)
        || !(0.0..=604800.0).contains(&length)
        || !(-100.0..=100.0).contains(&rate)
        || fields.next().is_some()
    {
        return None;
    }
    let source = field()?.to_owned();
    let title = field()?.to_owned();
    let artist = field()?.to_owned();
    let album = field()?.to_owned();
    let data = parts.next()?;
    let art = match (width, height) {
        (0, 0) if data.is_empty() => None,
        (1..=112, 1..=112) if data.len() == (width * height * 4) as usize => {
            Some(Arc::new(IconPixels {
                width,
                height,
                pixels: data.to_vec(),
            }))
        }
        _ => return None,
    };
    Some(NowPlaying {
        generation,
        source,
        title,
        artist,
        album,
        art,
        controls,
        position: (pos >= 0.0).then_some(pos),
        length,
        rate,
        sampled: Instant::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn panel_reconnects_and_receives_the_last_change_after_a_burst() {
        let dir = std::env::temp_dir().join(format!("rhyven-media-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let root: OwnedFd = File::open(&dir).unwrap().into();
        let (mut host, client) = test_pair(&root);
        let mode = std::fs::symlink_metadata(dir.join("rhyven").join(HOST))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert!(Endpoint::bind_in(&root, PANEL).is_none());
        let mut state = NowPlaying::sample();
        host.receive(Some(&state));
        for n in 2..30 {
            state.generation = n;
            host.publish(Some(&state));
        }
        assert_eq!(client.receive().unwrap().unwrap().generation, 1);
        host.receive(Some(&state));
        assert_eq!(client.receive().unwrap().unwrap().generation, 29);
        host.receive(Some(&state));
        client.send(Command {
            generation: 29,
            button: Button::Seek,
            fraction: 0.5,
        });
        let command = host.receive(Some(&state)).unwrap();
        assert_eq!(
            (command.generation, command.button, command.fraction),
            (29, Button::Seek, 0.5)
        );
        drop(client);
        host.publish(None);
        let client = Client::subscribe(Endpoint::bind_in(&root, PANEL).unwrap()).unwrap();
        host.receive(None);
        assert_eq!(client.receive(), Some(None));
        drop(client);
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn oversized_artwork_falls_back_to_metadata_without_breaking_delivery() {
        let dir = std::env::temp_dir().join(format!("rhyven-media-max-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let root: OwnedFd = File::open(&dir).unwrap().into();
        let (mut host, client) = test_pair(&root);
        let mut state = NowPlaying::sample();
        state.art = Some(Arc::new(IconPixels {
            width: 112,
            height: 112,
            pixels: vec![0; MAX + 100],
        }));
        host.receive(Some(&state));
        let received = client.receive().unwrap().unwrap();
        assert_eq!(received.title, state.title);
        assert!(received.art.is_none());
        drop(client);
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bounded_snapshot_preserves_paused_position_and_binary_art() {
        let packet = b"3 42 false 1 2 3 100 1 1 1\nTest\nSong\nArtist\n\n\0\n\xff\xff";
        let state = decode(packet).unwrap();
        assert_eq!(encode(&state), packet);
        assert!(decode(&packet[..packet.len() - 1]).is_none());
        assert!(decode(b"3 42 false 1 2 3 NaN 1 0 0\na\nb\nc\nd\n").is_none());
    }
}
