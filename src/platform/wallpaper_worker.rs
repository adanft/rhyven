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
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};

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
}

impl WallpaperWorker {
    pub(crate) fn new() -> Result<Self, String> {
        let wake =
            Arc::new(WakeChannel::new().map_err(|error| format!("wallpaper worker {error}"))?);
        let cancelled = Arc::new(AtomicBool::new(false));
        // One outstanding request per output, so three monitors can be decoding at once without
        // a fourth choice queuing behind them.
        let (tx, rx) = mpsc::sync_channel(4);
        let (result_tx, result_rx) = mpsc::sync_channel(4);
        let thread_wake = Arc::clone(&wake);
        let thread_cancelled = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("rhyven-wallpaper".into())
            .spawn(move || {
                run(rx, result_tx, thread_wake, thread_cancelled);
            })
            .map_err(|error| format!("unable to start wallpaper worker: {error}"))?;
        Ok(Self {
            requests: Some(tx),
            results: Some(result_rx),
            wake,
            cancelled,
            thread: Some(thread),
        })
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

    /// Only performed by teardown. Joining waits for the decode in flight; nothing on the poll
    /// or callback path ever joins.
    pub(crate) fn shutdown(&mut self) {
        self.requests = None;
        self.cancelled.store(true, Ordering::Release);
        self.results = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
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
) {
    while let Ok(request) = requests.recv() {
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let started = std::time::Instant::now();
        let pixels = decode(&request);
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
fn read_input(path: &std::path::Path) -> Result<Vec<u8>, String> {
    read_bounded(path, InputLimit::Wallpaper)
}

#[cfg(test)]
mod tests {
    use super::*;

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
