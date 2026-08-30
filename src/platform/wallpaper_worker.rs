//! Bounded off-thread wallpaper decoding.
//!
//! A background is one image per output at that output's own size, and the sources people choose
//! are photographs: four thousand pixels across is ordinary and takes seconds to decode. Doing
//! that where the event loop turns froze the whole shell for as long as it took — the same fault
//! a blocking swap caused, arrived at from the other direction, and measured the same way.
//!
//! So the loop asks and carries on. What comes back is tagged with the output it was decoded for
//! and the size it was decoded at, because both can have moved on by the time it arrives.

use super::icon::{IconPixels, decode_wallpaper, probe_dimensions};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};

const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;

unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WallpaperRequest {
    /// Which output asked, so a reply that outlived its surface can be discarded.
    pub output_global: u32,
    pub path: PathBuf,
    /// The surface's own size, which is what the image has to cover.
    pub width: i32,
    pub height: i32,
}

#[derive(Debug)]
pub(crate) struct WallpaperResult {
    pub output_global: u32,
    pub path: PathBuf,
    pub width: i32,
    pub height: i32,
    pub pixels: Result<IconPixels, String>,
}

pub(crate) struct WallpaperWorker {
    requests: Option<SyncSender<WallpaperRequest>>,
    results: Option<Receiver<WallpaperResult>>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WallpaperWorker {
    pub(crate) fn new() -> Result<Self, String> {
        // SAFETY: eventfd has no pointer arguments and returns a newly owned descriptor.
        let fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if fd < 0 {
            return Err(format!(
                "unable to create wallpaper worker eventfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: fd is newly returned and exclusively owned here.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let cancelled = Arc::new(AtomicBool::new(false));
        // One outstanding request per output, so three monitors can be decoding at once without
        // a fourth choice queuing behind them.
        let (tx, rx) = mpsc::sync_channel(4);
        let (result_tx, result_rx) = mpsc::sync_channel(4);
        let thread_wake = Arc::clone(&wake);
        let thread_cancelled = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("wayface-wallpaper".into())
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
        consume(self.fd());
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
pub(crate) fn request_size(
    source: Option<(u32, u32)>,
    width: i32,
    height: i32,
) -> Option<(u32, u32)> {
    let fallback = u32::try_from(width.max(height)).ok()?.max(1);
    let Some((source_width, source_height)) = source else {
        return Some((fallback, fallback));
    };
    let (_, _, covered_width, covered_height) = super::wallpaper::cover(
        (width as f32, height as f32),
        (source_width as f32, source_height as f32),
    )?;
    Some((
        (covered_width.ceil().max(1.0) as u32).min(source_width),
        (covered_height.ceil().max(1.0) as u32).min(source_height),
    ))
}

fn run(
    requests: Receiver<WallpaperRequest>,
    results: SyncSender<WallpaperResult>,
    wake: Arc<OwnedFd>,
    cancelled: Arc<AtomicBool>,
) {
    while let Ok(request) = requests.recv() {
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let pixels = decode(&request);
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let result = WallpaperResult {
            output_global: request.output_global,
            path: request.path,
            width: request.width,
            height: request.height,
            pixels,
        };
        // A refused result is a decode nobody is waiting for any more, which is what a full
        // queue means here. Blocking on it would hold the next request behind a reply the loop
        // has already stopped caring about.
        if results.try_send(result).is_err() {
            continue;
        }
        signal(wake.as_raw_fd());
    }
}

fn decode(request: &WallpaperRequest) -> Result<IconPixels, String> {
    let bytes = std::fs::read(&request.path)
        .map_err(|error| format!("cannot read {}: {error}", request.path.display()))?;
    let (width, height) = request_size(probe_dimensions(&bytes), request.width, request.height)
        .ok_or("the output has no size to cover")?;
    decode_wallpaper(&request.path, width, height)
}

fn signal(fd: RawFd) {
    let value: u64 = 1;
    // SAFETY: the descriptor is an eventfd owned by this worker and the buffer is eight bytes.
    unsafe {
        write(fd, std::ptr::from_ref(&value).cast(), 8);
    }
}

fn consume(fd: RawFd) {
    let mut value: u64 = 0;
    // SAFETY: the descriptor is an eventfd owned by this worker and the buffer is eight bytes.
    unsafe {
        read(fd, std::ptr::from_mut(&mut value).cast(), 8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_never_asks_for_more_pixels_than_the_file_holds() {
        // A landscape image covering a portrait output wants 4551 by 2560, which a 1920 by 1080
        // file does not have. Asking for them cost seconds of blocked event loop.
        assert_eq!(
            request_size(Some((1920, 1080)), 1440, 2560),
            Some((1920, 1080))
        );
    }

    #[test]
    fn a_source_larger_than_the_cover_is_asked_for_only_what_covers() {
        // Decoding all of a 3840 by 2160 photograph to fill a 1920 by 1080 output would pay for
        // four times the pixels that get drawn.
        assert_eq!(
            request_size(Some((3840, 2160)), 1920, 1080),
            Some((1920, 1080))
        );
    }

    #[test]
    fn an_unreadable_header_falls_back_to_the_larger_edge() {
        // Vector sources have no pixel size to report. Fitting the larger edge still covers most
        // arrangements, and is softer rather than wrong where the proportions disagree.
        assert_eq!(request_size(None, 1440, 2560), Some((2560, 2560)));
    }

    #[test]
    fn an_output_with_no_size_is_not_decoded_for() {
        assert_eq!(request_size(Some((1920, 1080)), 0, 0), None);
    }
}
