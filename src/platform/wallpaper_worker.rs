//! Bounded off-thread wallpaper decoding.
//!
//! A background is one image per output at that output's own size, and the sources people choose
//! are photographs: four thousand pixels across is ordinary and takes seconds to decode. Doing
//! that where the event loop turns froze the whole shell for as long as it took — the same fault
//! a blocking swap caused, arrived at from the other direction, and measured the same way.
//!
//! So the loop asks and carries on. What comes back is tagged with the output it was decoded for
//! and the size it was decoded at, because both can have moved on by the time it arrives.

use super::icon::{IconPixels, InputLimit, decode_wallpaper_bytes, probe_dimensions, read_bounded};
use super::wake::WakeChannel;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// How long teardown waits for the thread to end once it has been told to.
///
/// An idle worker ends as soon as its queue closes, well inside this. A decode in flight is not
/// waited for past it, and neither is a read that will never come back — a regular file ignores
/// `O_NONBLOCK`, so a photograph on a stalled NFS, sshfs or FUSE mount holds its reader for as
/// long as the mount is stuck. The lock tears this down after its unlock has been sent, and a
/// lock that never exits is a screen the resident still believes covered.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WallpaperRequest {
    pub path: PathBuf,
    /// Every output the image has to cover, because it is one image for all of them.
    ///
    /// Decoded once at the size the most demanding of them needs, and framed per output while
    /// drawing. One decode per output read the same file three times to produce three images
    /// that differ only in how much of each is shown — three quarters of a second each, and
    /// three copies of the same photograph in memory.
    pub outputs: Vec<(i32, i32)>,
}

#[derive(Debug)]
pub(crate) struct WallpaperResult {
    pub path: PathBuf,
    /// What the request asked to cover, so a reply for a set of outputs that has since changed
    /// can be recognised as stale.
    pub outputs: Vec<(i32, i32)>,
    pub pixels: Result<IconPixels, String>,
    /// How long the decode took, so the wait between picking and seeing has a number.
    pub spent: std::time::Duration,
}

pub(crate) struct WallpaperWorker {
    requests: Option<SyncSender<WallpaperRequest>>,
    results: Option<Receiver<WallpaperResult>>,
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Disconnected when the thread has ended, however it ended: its only sender is dropped with
    /// the thread's closure. What lets teardown wait for the end with a bound, which a join cannot.
    ended: Option<Receiver<()>>,
    /// How the last shutdown let the thread go, so a test can tell a thread that ended when its
    /// queue closed from one that was waited out and left to the process's exit.
    #[cfg(test)]
    stopped: Option<Stopped>,
}

/// How a shutdown let the thread go.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopped {
    /// The thread ended inside [`SHUTDOWN_WAIT`] and was joined.
    Joined,
    /// The wait ran out with the thread still going, and it was left behind.
    Detached,
}

/// How a request's bytes are read. Always [`read_input`] outside tests; a test hands in a read
/// that never returns, which is what a file on a stalled network or FUSE mount is.
type Reader = fn(&Path) -> Result<Vec<u8>, String>;

impl WallpaperWorker {
    pub(crate) fn new() -> Result<Self, String> {
        Self::spawn(read_input)
    }

    fn spawn(read: Reader) -> Result<Self, String> {
        let wake =
            Arc::new(WakeChannel::new().map_err(|error| format!("wallpaper worker {error}"))?);
        let cancelled = Arc::new(AtomicBool::new(false));
        // One outstanding request per output, so three monitors can be decoding at once without
        // a fourth choice queuing behind them.
        let (tx, rx) = mpsc::sync_channel(4);
        let (result_tx, result_rx) = mpsc::sync_channel(4);
        let thread_wake = Arc::clone(&wake);
        let thread_cancelled = Arc::clone(&cancelled);
        let (ending, ended) = mpsc::sync_channel::<()>(0);
        let thread = thread::Builder::new()
            .name("rhyven-wallpaper".into())
            .spawn(move || {
                let _ending = ending;
                run(rx, result_tx, thread_wake, thread_cancelled, read);
            })
            .map_err(|error| format!("unable to start wallpaper worker: {error}"))?;
        Ok(Self {
            requests: Some(tx),
            results: Some(result_rx),
            wake,
            cancelled,
            thread: Some(thread),
            ended: Some(ended),
            #[cfg(test)]
            stopped: None,
        })
    }

    /// A worker whose bytes come from `read` rather than the file system, so a test can count
    /// what was asked for and answer it without a file.
    #[cfg(test)]
    pub(crate) fn reading_with(read: fn(&Path) -> Result<Vec<u8>, String>) -> Result<Self, String> {
        Self::spawn(read)
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    /// A full queue is a refusal rather than a wait: the loop must never block here, and a
    /// request that could not be taken is one the caller will make again on its next frame.
    pub(crate) fn submit(&self, request: WallpaperRequest) -> bool {
        match self.requests.as_ref().map(|tx| tx.try_send(request)) {
            Some(Ok(())) => true,
            Some(Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_))) | None => false,
        }
    }

    pub(crate) fn drain(&self) -> Vec<WallpaperResult> {
        self.wake.drain();
        let Some(results) = &self.results else {
            return Vec::new();
        };
        let mut output = Vec::new();
        loop {
            match results.try_recv() {
                Ok(value) => output.push(value),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return output,
            }
        }
    }

    /// Only performed by teardown; nothing on the poll or callback path ever waits here.
    ///
    /// Joined when the thread ends within [`SHUTDOWN_WAIT`], and otherwise let go: a thread still
    /// decoding or still stuck in a read is reclaimed by the process's exit, and whatever it
    /// finishes afterwards meets the cancellation and a closed queue and is thrown away.
    pub(crate) fn shutdown(&mut self) {
        self.requests = None;
        self.cancelled.store(true, Ordering::Release);
        self.results = None;
        let Some(thread) = self.thread.take() else {
            return;
        };
        let ended = self
            .ended
            .take()
            .map(|ended| ended.recv_timeout(SHUTDOWN_WAIT));
        let joined = matches!(ended, Some(Err(RecvTimeoutError::Disconnected)));
        if joined {
            let _ = thread.join();
        }
        #[cfg(test)]
        {
            self.stopped = Some(if joined {
                Stopped::Joined
            } else {
                Stopped::Detached
            });
        }
    }
}

impl Drop for WallpaperWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The size to decode at: what covers the output, capped by what the file actually holds.
///
/// Capped because covering a portrait output with a landscape image wants more width than the
/// source owns, and inventing those pixels here costs seconds for a magnification the renderer
/// does while drawing. Without a readable header the larger edge is asked for instead, which
/// still covers most arrangements.
/// The size to decode at: what covers the most demanding output, capped by what the file holds.
///
/// One size for every output, because one image serves them all and each is framed while
/// drawing. Capped because covering a portrait output with a landscape image wants more width
/// than the source owns, and inventing those pixels costs seconds for a magnification the
/// renderer does for nothing.
pub(crate) fn request_size(
    source: Option<(u32, u32)>,
    outputs: &[(i32, i32)],
) -> Option<(u32, u32)> {
    let largest = outputs
        .iter()
        .filter(|(width, height)| *width > 0 && *height > 0)
        .map(|(width, height)| u32::try_from(*width.max(height)).unwrap_or(1))
        .max()?
        .max(1);
    let Some((source_width, source_height)) = source else {
        return Some((largest, largest));
    };
    let mut wanted = (1_u32, 1_u32);
    for (width, height) in outputs {
        let Some((_, _, covered_width, covered_height)) = super::wallpaper::cover(
            (*width as f32, *height as f32),
            (source_width as f32, source_height as f32),
        ) else {
            continue;
        };
        wanted.0 = wanted.0.max(covered_width.ceil().max(1.0) as u32);
        wanted.1 = wanted.1.max(covered_height.ceil().max(1.0) as u32);
    }
    Some((wanted.0.min(source_width), wanted.1.min(source_height)))
}

fn run(
    requests: Receiver<WallpaperRequest>,
    results: SyncSender<WallpaperResult>,
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    read: Reader,
) {
    while let Ok(request) = requests.recv() {
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let started = std::time::Instant::now();
        let pixels = read(&request.path).and_then(|bytes| decode_input(&bytes, &request.outputs));
        let spent = started.elapsed();
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let result = WallpaperResult {
            path: request.path,
            outputs: request.outputs,
            pixels,
            spent,
        };
        // A refused result is a decode nobody is waiting for any more, which is what a full
        // queue means here. Blocking on it would hold the next request behind a reply the loop
        // has already stopped caring about.
        if results.try_send(result).is_err() {
            continue;
        }
        wake.signal();
    }
}

#[cfg(test)]
fn decode(request: &WallpaperRequest) -> Result<IconPixels, String> {
    let bytes = read_input(&request.path)?;
    decode_input(&bytes, &request.outputs)
}

fn decode_input(bytes: &[u8], outputs: &[(i32, i32)]) -> Result<IconPixels, String> {
    let (width, height) =
        request_size(probe_dimensions(bytes), outputs).ok_or("there is no output to cover")?;
    decode_wallpaper_bytes(bytes, width, height)
}

/// Everything this worker decodes is read as a wallpaper, the lock's included.
fn read_input(path: &Path) -> Result<Vec<u8>, String> {
    read_bounded(path, InputLimit::Wallpaper)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    /// Reads begun by [`never_returns`]. Only the test below hands that reader to a worker.
    static STALLED_READS: AtomicUsize = AtomicUsize::new(0);

    /// A read on a stalled NFS, sshfs or FUSE mount: a regular file ignores `O_NONBLOCK`, so the
    /// call simply does not come back, and nothing in this process can make it.
    fn never_returns(_: &Path) -> Result<Vec<u8>, String> {
        STALLED_READS.fetch_add(1, Ordering::SeqCst);
        loop {
            thread::park();
        }
    }

    /// The lock's teardown runs after the unlock has been sent, and a lock child that never
    /// exits is one the resident takes for a screen still covered: later locks are answered
    /// `AlreadyRunning` and a suspend is let through with nothing over it. So shutdown must come
    /// back with the read still stuck, and leave the thread to the process's exit.
    #[test]
    fn shutdown_does_not_wait_for_a_read_that_never_returns() {
        let mut worker = WallpaperWorker::spawn(never_returns).unwrap();
        assert!(worker.submit(WallpaperRequest {
            path: PathBuf::from("/stalled/mount/photograph.png"),
            outputs: vec![(16, 9)],
        }));
        let begun = Instant::now() + Duration::from_secs(2);
        while STALLED_READS.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < begun, "the worker never began the read");
            thread::sleep(Duration::from_millis(1));
        }
        let (finished, shut_down) = mpsc::channel();
        thread::spawn(move || {
            worker.shutdown();
            let _ = finished.send(worker.stopped);
        });
        let stopped = shut_down.recv_timeout(Duration::from_secs(2));
        assert!(
            stopped.is_ok(),
            "shutdown waited on a read that never returns"
        );
        assert_eq!(stopped.ok().flatten(), Some(Stopped::Detached));
    }

    /// Sparse, so the file is past the limit without a byte of it written. The message is the
    /// descriptor check's own, which refuses before any buffer is reserved or byte read.
    #[test]
    fn wallpaper_input_rejects_an_oversized_sparse_file() {
        let path =
            std::env::temp_dir().join(format!("rhyven-wallpaper-oversized-{}", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(InputLimit::Wallpaper.bytes() + 1).unwrap();
        let result = read_input(&path);
        let decoded = decode(&WallpaperRequest {
            path: path.clone(),
            outputs: vec![(16, 9)],
        });
        std::fs::remove_file(&path).unwrap();
        let refused = "wallpaper file exceeds the 64 MiB limit";
        assert_eq!(result.unwrap_err(), refused, "read before admission");
        assert_eq!(decoded.unwrap_err(), refused);
    }

    fn test_directory(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("rhyven-wallpaper-{name}-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        root
    }

    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 9"><rect width="16" height="9" fill="red"/></svg>"#;

    /// A one-pixel BMP whose pixels begin `offset` bytes in, behind the gap the format allows
    /// between its headers and its pixel array. Written sparse, so the gap costs no disk.
    fn distant_bmp(path: &std::path::Path, offset: u32) {
        use std::os::unix::fs::FileExt;
        let mut header = [0_u8; 54];
        header[0..2].copy_from_slice(b"BM");
        header[2..6].copy_from_slice(&(offset + 4).to_le_bytes());
        header[10..14].copy_from_slice(&offset.to_le_bytes());
        header[14..18].copy_from_slice(&40_u32.to_le_bytes());
        header[18..22].copy_from_slice(&1_i32.to_le_bytes());
        header[22..26].copy_from_slice(&1_i32.to_le_bytes());
        header[26..28].copy_from_slice(&1_u16.to_le_bytes());
        header[28..30].copy_from_slice(&24_u16.to_le_bytes());
        let file = std::fs::File::create(path).unwrap();
        file.write_all_at(&header, 0).unwrap();
        file.write_all_at(&[0x30, 0x20, 0x10, 0], u64::from(offset))
            .unwrap();
    }

    /// The resident's background and the lock's veil both decode here, and a photograph is
    /// routinely larger than the 8 MiB an icon is held to. Refused, the background never changed
    /// and the lock showed its floor.
    #[test]
    fn a_wallpaper_past_the_icon_file_limit_is_decoded_by_the_worker() {
        let root = test_directory("past-icon-limit");
        let path = root.join("photograph.bmp");
        distant_bmp(&path, 9 * 1024 * 1024);
        let decoded = decode(&WallpaperRequest {
            path,
            outputs: vec![(16, 9)],
        });
        std::fs::remove_dir_all(root).unwrap();

        let pixels = decoded.expect("a wallpaper past the icon limit decodes");

        assert_eq!((pixels.width, pixels.height), (1, 1));
        assert_eq!(pixels.pixels, [0x10, 0x20, 0x30, 255]);
    }

    #[test]
    fn wallpaper_path_rejects_special_files() {
        use std::os::unix::ffi::OsStrExt;
        unsafe extern "C" {
            fn mkfifo(path: *const std::ffi::c_char, mode: std::ffi::c_uint) -> std::ffi::c_int;
        }
        let root = test_directory("special");
        let socket_path = root.join("socket");
        let socket = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();
        let fifo_path = root.join("fifo");
        let name = std::ffi::CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is NUL-terminated and lives through the call; mode is valid mode_t.
        assert_eq!(unsafe { mkfifo(name.as_ptr(), 0o600) }, 0);
        // No FIFO writer: the shared nonblocking open must reject its descriptor before reading.
        for path in [&root, &socket_path, &fifo_path] {
            assert!(
                decode(&WallpaperRequest {
                    path: path.clone(),
                    outputs: vec![(16, 9)],
                })
                .is_err()
            );
        }
        drop(socket);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wallpaper_path_rejects_file_and_directory_symlinks() {
        let root = test_directory("symlinks");
        let source = root.join("source.svg");
        std::fs::write(&source, SVG).unwrap();
        let alias = root.join("alias.svg");
        std::os::unix::fs::symlink(&source, &alias).unwrap();
        let directory_alias = root.join("directory");
        std::os::unix::fs::symlink(&root, &directory_alias).unwrap();
        for path in [alias, directory_alias.join("source.svg")] {
            assert!(
                decode(&WallpaperRequest {
                    path,
                    outputs: vec![(16, 9)],
                })
                .is_err()
            );
        }
        assert!(
            decode(&WallpaperRequest {
                path: source,
                outputs: vec![(16, 9)],
            })
            .is_ok()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wallpaper_snapshot_survives_path_replacement() {
        let root = test_directory("snapshot");
        let path = root.join("source.svg");
        std::fs::write(&path, SVG).unwrap();
        let bytes = read_input(&path).unwrap();
        let replacement = root.join("replacement");
        std::fs::write(&replacement, b"not an image").unwrap();
        std::fs::rename(replacement, &path).unwrap();
        let pixels = decode_input(&bytes, &[(16, 9)]).unwrap();
        assert_eq!((pixels.width, pixels.height), (16, 16));
        assert!(pixels.pixels.as_chunks::<4>().0.contains(&[255, 0, 0, 255]));
        assert!(
            decode(&WallpaperRequest {
                path,
                outputs: vec![(16, 9)],
            })
            .is_err()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The ordinary path through the thread: a readable file comes back decoded, and an idle
    /// worker's shutdown is what ends the thread — at once, by closing the queue it sleeps on,
    /// rather than by outlasting [`SHUTDOWN_WAIT`] and being left behind.
    ///
    /// Asserted by which way shutdown let the thread go, and by what the thread lets go of when
    /// it ends, rather than by how long shutdown took: its run holds a handle on the wake channel
    /// and the cancellation until it returns, and a stopwatch around shutdown measured the
    /// machine's load as much as the worker. A thread that only ended once the wait was over is
    /// detached, never joined, so a shutdown that sat out the whole wait cannot pass for one that
    /// woke it.
    #[test]
    fn a_worker_delivers_its_decode_and_its_shutdown_ends_the_thread() {
        let root = test_directory("delivers");
        let path = root.join("source.svg");
        std::fs::write(&path, SVG).unwrap();
        let mut worker = WallpaperWorker::new().unwrap();
        assert!(worker.submit(WallpaperRequest {
            path: path.clone(),
            outputs: vec![(16, 9)],
        }));
        let due = Instant::now() + Duration::from_secs(10);
        let result = loop {
            if let Some(result) = worker.drain().pop() {
                break result;
            }
            assert!(Instant::now() < due, "the decode never arrived");
            thread::sleep(Duration::from_millis(5));
        };
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(result.path, path);
        assert_eq!(result.outputs, [(16, 9)]);
        assert!(result.pixels.is_ok());

        assert_eq!(Arc::strong_count(&worker.wake), 2, "the thread is running");
        worker.shutdown();
        assert!(worker.thread.is_none() && worker.ended.is_none());
        assert_eq!(
            worker.stopped,
            Some(Stopped::Joined),
            "an idle worker's thread was not woken by its queue closing"
        );
        // Joined, so its run has already returned and dropped both.
        assert_eq!(Arc::strong_count(&worker.wake), 1);
        assert_eq!(Arc::strong_count(&worker.cancelled), 1);
    }

    /// The three this session actually has, in the order they are laid out.
    const THREE: [(i32, i32); 3] = [(2560, 1440), (1920, 1080), (1440, 2560)];

    #[test]
    fn one_decode_serves_every_output_at_the_size_the_most_demanding_needs() {
        // The portrait output is the one that wants the most width from a landscape image, and
        // it is the one that decides. The other two are framed from the same pixels.
        assert_eq!(request_size(Some((3840, 2160)), &THREE), Some((3840, 2160)));
    }

    #[test]
    fn the_output_that_needs_most_decides_wherever_it_sits_in_the_list() {
        // A source large enough that the cap does not bite, so what is asked for is the widest
        // cover rather than whichever output happened to be considered last. With the cap in
        // play these two answers coincide, which is why this case exists.
        assert_eq!(
            request_size(Some((8000, 8000)), &[(3840, 2160), (800, 600)]),
            Some((3840, 3840))
        );
        assert_eq!(
            request_size(Some((8000, 8000)), &[(800, 600), (3840, 2160)]),
            Some((3840, 3840))
        );
    }

    #[test]
    fn a_request_never_asks_for_more_pixels_than_the_file_holds() {
        // Covering the portrait output wants 4551 by 2560, which a 1920 by 1080 file does not
        // have. Asking for them cost seconds for a magnification the renderer does anyway.
        assert_eq!(request_size(Some((1920, 1080)), &THREE), Some((1920, 1080)));
    }

    #[test]
    fn a_source_larger_than_every_cover_is_asked_for_only_what_covers() {
        // A single landscape output takes a quarter of a 3840 by 2160 photograph's pixels.
        assert_eq!(
            request_size(Some((3840, 2160)), &[(1920, 1080)]),
            Some((1920, 1080))
        );
    }

    #[test]
    fn an_unreadable_header_falls_back_to_the_largest_edge_of_any_output() {
        // Vector sources have no pixel size to report. The largest edge still covers most
        // arrangements, and is softer rather than wrong where the proportions disagree.
        assert_eq!(request_size(None, &THREE), Some((2560, 2560)));
    }

    #[test]
    fn nothing_worth_covering_is_not_decoded_for() {
        assert_eq!(request_size(Some((1920, 1080)), &[]), None);
        assert_eq!(request_size(Some((1920, 1080)), &[(0, 0)]), None);
    }
}
