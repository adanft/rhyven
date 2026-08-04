//! Bounded local wallpaper discovery and `awww` application.

use crate::platform::icon::{IconPixels, decode_wallpaper_thumbnail};
use std::ffi::OsString;
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub(crate) const PAGE_SIZE: usize = 9;
pub(crate) const PAGE_COUNT: usize = 3;
const MAX_WALLPAPERS: usize = PAGE_SIZE * PAGE_COUNT;
const APPLY_TIMEOUT: Duration = Duration::from_secs(15);
const THUMBNAIL_QUEUE_CAPACITY: usize = PAGE_SIZE;
const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;

unsafe extern "C" {
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Svg,
}

impl ImageFormat {
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        if extension.eq_ignore_ascii_case("png") {
            Some(Self::Png)
        } else if extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg") {
            Some(Self::Jpeg)
        } else if extension.eq_ignore_ascii_case("webp") {
            Some(Self::Webp)
        } else if extension.eq_ignore_ascii_case("gif") {
            Some(Self::Gif)
        } else if extension.eq_ignore_ascii_case("svg") {
            Some(Self::Svg)
        } else {
            None
        }
    }

    pub(crate) const fn supports_preview(self) -> bool {
        !matches!(self, Self::Gif)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) path: PathBuf,
    pub(crate) format: ImageFormat,
}

/// A bounded, generation-tagged gallery update produced away from the Wayland thread.
pub(crate) enum GalleryUpdate {
    Discovered(Result<Vec<Entry>, String>),
    Thumbnail {
        generation: u64,
        path: PathBuf,
        pixels: Result<IconPixels, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ThumbnailDemand {
    generation: u64,
    entries: Vec<PathBuf>,
    width: u32,
    height: u32,
}

struct DemandSlot {
    latest: Option<ThumbnailDemand>,
    stopped: bool,
}

struct ResultQueue {
    discovery: Option<Result<Vec<Entry>, String>>,
    updates: std::collections::VecDeque<GalleryUpdate>,
}

impl ResultQueue {
    fn push(&mut self, update: GalleryUpdate) {
        if let GalleryUpdate::Discovered(discovery) = update {
            self.discovery = Some(discovery);
            return;
        }
        if self.updates.len() == THUMBNAIL_QUEUE_CAPACITY {
            self.updates.pop_front();
        }
        self.updates.push_back(update);
    }

    fn drain(&mut self) -> Vec<GalleryUpdate> {
        self.discovery
            .take()
            .map(GalleryUpdate::Discovered)
            .into_iter()
            .chain(self.updates.drain(..))
            .collect()
    }
}

/// Owns the single gallery worker. It never accesses Wayland, UI, or renderer state.
pub(crate) struct GalleryWorker {
    demand: Arc<(Mutex<DemandSlot>, Condvar)>,
    updates: Arc<Mutex<ResultQueue>>,
    wake: Arc<OwnedFd>,
    thread: Option<JoinHandle<()>>,
}

impl GalleryWorker {
    pub(crate) fn start() -> Result<Self, String> {
        // SAFETY: eventfd has no pointer arguments and returns a newly owned descriptor.
        let wake = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if wake < 0 {
            return Err(format!(
                "unable to create wallpaper worker eventfd: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `wake` is a non-negative descriptor newly returned above.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(wake) });
        let demand = Arc::new((
            Mutex::new(DemandSlot {
                latest: None,
                stopped: false,
            }),
            Condvar::new(),
        ));
        let updates = Arc::new(Mutex::new(ResultQueue {
            discovery: None,
            updates: std::collections::VecDeque::with_capacity(THUMBNAIL_QUEUE_CAPACITY),
        }));
        let worker_demand = Arc::clone(&demand);
        let worker_updates = Arc::clone(&updates);
        let worker_wake = Arc::clone(&wake);
        let thread = thread::Builder::new()
            .name("wayface-wallpaper".into())
            .spawn(move || run_gallery_worker(worker_demand, worker_updates, worker_wake))
            .map_err(|error| format!("unable to start wallpaper worker: {error}"))?;
        Ok(Self {
            demand,
            updates,
            wake,
            thread: Some(thread),
        })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    /// Replaces any not-yet-started page with the newest visible card demand.
    pub(crate) fn request_thumbnails(
        &self,
        generation: u64,
        entries: impl IntoIterator<Item = PathBuf>,
        width: u32,
        height: u32,
    ) {
        let entries: Vec<_> = entries.into_iter().take(PAGE_SIZE).collect();
        let (slot, ready) = &*self.demand;
        if let Ok(mut slot) = slot.lock()
            && !slot.stopped
        {
            slot.latest = Some(ThumbnailDemand {
                generation,
                entries,
                width,
                height,
            });
            ready.notify_one();
        }
    }

    pub(crate) fn drain(&self) -> Vec<GalleryUpdate> {
        consume_wake(self.wake.as_raw_fd());
        let Ok(mut queue) = self.updates.lock() else {
            return Vec::new();
        };
        queue.drain()
    }

    pub(crate) fn shutdown(&mut self) {
        let (slot, ready) = &*self.demand;
        if let Ok(mut slot) = slot.lock() {
            slot.stopped = true;
            slot.latest = None;
            ready.notify_one();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for GalleryWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_gallery_worker(
    shared_demand: Arc<(Mutex<DemandSlot>, Condvar)>,
    updates: Arc<Mutex<ResultQueue>>,
    wake: Arc<OwnedFd>,
) {
    publish_gallery_update(
        &updates,
        wake.as_raw_fd(),
        GalleryUpdate::Discovered(discover()),
    );
    loop {
        let Some(demand) = take_latest_demand(&shared_demand) else {
            return;
        };
        for path in demand.entries {
            if !generation_is_current(&shared_demand, demand.generation) {
                break;
            }
            let pixels = decode_wallpaper_thumbnail(&path, demand.width, demand.height);
            if !generation_is_current(&shared_demand, demand.generation) {
                break;
            }
            publish_gallery_update(
                &updates,
                wake.as_raw_fd(),
                GalleryUpdate::Thumbnail {
                    generation: demand.generation,
                    path,
                    pixels,
                },
            );
        }
    }
}

fn generation_is_current(demand: &Arc<(Mutex<DemandSlot>, Condvar)>, generation: u64) -> bool {
    let (slot, _) = &**demand;
    slot.lock().is_ok_and(|slot| {
        !slot.stopped
            && slot
                .latest
                .as_ref()
                .is_none_or(|latest| latest.generation == generation)
    })
}

fn take_latest_demand(demand: &Arc<(Mutex<DemandSlot>, Condvar)>) -> Option<ThumbnailDemand> {
    let (slot, ready) = &**demand;
    let mut slot = slot.lock().ok()?;
    while slot.latest.is_none() && !slot.stopped {
        slot = ready.wait(slot).ok()?;
    }
    (!slot.stopped).then(|| slot.latest.take()).flatten()
}

fn publish_gallery_update(updates: &Arc<Mutex<ResultQueue>>, wake: RawFd, update: GalleryUpdate) {
    if let Ok(mut updates) = updates.lock() {
        updates.push(update);
        signal_wake(wake);
    }
}

fn signal_wake(fd: RawFd) {
    let value = 1_u64;
    // SAFETY: `value` is eight initialized bytes and `fd` remains open through worker shutdown.
    let _ = unsafe { write(fd, (&raw const value).cast(), std::mem::size_of::<u64>()) };
}

fn consume_wake(fd: RawFd) {
    loop {
        let mut value = 0_u64;
        // SAFETY: `value` is eight writable bytes and the eventfd is nonblocking.
        let read_count = unsafe { read(fd, (&raw mut value).cast(), std::mem::size_of::<u64>()) };
        if read_count != std::mem::size_of::<u64>() as isize {
            return;
        }
    }
}

#[cfg(test)]
mod gallery_worker_tests {
    use super::*;

    #[test]
    fn latest_thumbnail_demand_replaces_the_previous_page() {
        let mut slot = DemandSlot {
            latest: Some(ThumbnailDemand {
                generation: 1,
                entries: vec![PathBuf::from("/one.png")],
                width: 100,
                height: 60,
            }),
            stopped: false,
        };
        slot.latest = Some(ThumbnailDemand {
            generation: 2,
            entries: vec![PathBuf::from("/two.png")],
            width: 100,
            height: 60,
        });

        assert_eq!(
            slot.latest.as_ref().map(|demand| demand.generation),
            Some(2)
        );
        assert_eq!(
            slot.latest.as_ref().map(|demand| demand.entries.len()),
            Some(1)
        );
    }

    #[test]
    fn result_queue_discards_oldest_update_at_its_fixed_bound() {
        let mut queue = ResultQueue {
            discovery: None,
            updates: std::collections::VecDeque::with_capacity(THUMBNAIL_QUEUE_CAPACITY),
        };
        for generation in 0..=THUMBNAIL_QUEUE_CAPACITY {
            queue.push(GalleryUpdate::Thumbnail {
                generation: generation as u64,
                path: PathBuf::from(format!("/{generation}.png")),
                pixels: Err("failed".into()),
            });
        }

        assert_eq!(queue.updates.len(), THUMBNAIL_QUEUE_CAPACITY);
        let Some(GalleryUpdate::Thumbnail { generation, .. }) = queue.updates.front() else {
            panic!("queue should retain thumbnail updates");
        };
        assert_eq!(*generation, 1);
    }

    #[test]
    fn result_queue_retains_discovery_before_a_full_thumbnail_batch() {
        let mut queue = ResultQueue {
            discovery: None,
            updates: std::collections::VecDeque::with_capacity(THUMBNAIL_QUEUE_CAPACITY),
        };
        queue.push(GalleryUpdate::Discovered(Ok(Vec::new())));
        for generation in 0..THUMBNAIL_QUEUE_CAPACITY {
            queue.push(GalleryUpdate::Thumbnail {
                generation: generation as u64,
                path: PathBuf::from(format!("/{generation}.png")),
                pixels: Err("failed".into()),
            });
        }

        let updates = queue.drain();
        assert_eq!(updates.len(), THUMBNAIL_QUEUE_CAPACITY + 1);
        assert!(
            matches!(updates.first(), Some(GalleryUpdate::Discovered(Ok(entries))) if entries.is_empty())
        );
    }

    #[test]
    fn consuming_the_wake_drains_all_pending_signals() {
        // SAFETY: eventfd has no pointer arguments and returns a newly owned descriptor.
        let wake = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        assert!(wake >= 0);
        // SAFETY: `wake` is a non-negative descriptor newly returned above.
        let wake = unsafe { OwnedFd::from_raw_fd(wake) };

        signal_wake(wake.as_raw_fd());
        signal_wake(wake.as_raw_fd());
        consume_wake(wake.as_raw_fd());

        let mut value = 0_u64;
        // SAFETY: `value` is eight writable bytes and the eventfd is nonblocking.
        let read_count = unsafe {
            read(
                wake.as_raw_fd(),
                (&raw mut value).cast(),
                std::mem::size_of::<u64>(),
            )
        };
        assert_ne!(read_count, std::mem::size_of::<u64>() as isize);
    }
}

pub(crate) fn discover() -> Result<Vec<Entry>, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is required to locate ~/Wallpapers")?;
    let home = PathBuf::from(home);
    if !home.is_absolute() {
        return Err("HOME must be an absolute path to locate ~/Wallpapers".into());
    }
    discover_in(&home.join("Wallpapers"))
}

fn discover_in(directory: &Path) -> Result<Vec<Entry>, String> {
    let metadata = fs::symlink_metadata(directory).map_err(|error| {
        format!(
            "cannot read wallpaper directory {}: {error}",
            directory.display()
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!(
            "wallpaper path {} is not a directory",
            directory.display()
        ));
    }
    let mut entries = Vec::with_capacity(MAX_WALLPAPERS);
    for entry in fs::read_dir(directory).map_err(|error| {
        format!(
            "cannot read wallpaper directory {}: {error}",
            directory.display()
        )
    })? {
        let entry =
            entry.map_err(|error| format!("cannot inspect wallpaper directory: {error}"))?;
        let path = entry.path();
        let Some(format) = ImageFormat::from_path(&path) else {
            continue;
        };
        if entry
            .file_type()
            .map_err(|error| format!("cannot inspect wallpaper {}: {error}", path.display()))?
            .is_file()
        {
            entries.push(Entry { path, format });
        }
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    entries.truncate(MAX_WALLPAPERS);
    Ok(entries)
}

pub(crate) fn command_arguments(path: &Path) -> Result<[OsString; 4], String> {
    if !path.is_absolute() || !is_regular_file(path) {
        return Err("selected wallpaper is no longer a regular local file".into());
    }
    Ok([
        OsString::from("img"),
        path.as_os_str().to_owned(),
        OsString::from("--transition-type"),
        OsString::from("random"),
    ])
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

pub(crate) struct Worker {
    cancelled: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<(), String>>>>,
}

impl Worker {
    pub(crate) fn start(path: PathBuf) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(None));
        let worker_cancelled = Arc::clone(&cancelled);
        let worker_result = Arc::clone(&result);
        let _ = thread::spawn(move || {
            let completion = apply(path, &worker_cancelled);
            if let Ok(mut result) = worker_result.lock() {
                *result = Some(completion);
            }
        });
        Self { cancelled, result }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn try_take(&self) -> Option<Result<(), String>> {
        self.result.lock().ok()?.take()
    }
}

fn apply(path: PathBuf, cancelled: &AtomicBool) -> Result<(), String> {
    let arguments = command_arguments(&path)?;
    let mut child = Command::new("awww")
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start awww: {error}"))?;
    let started = Instant::now();
    loop {
        if cancelled.load(Ordering::Acquire) || started.elapsed() >= APPLY_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancelled.load(Ordering::Acquire) {
                "wallpaper application cancelled".into()
            } else {
                "wallpaper application timed out".into()
            });
        }
        match child
            .try_wait()
            .map_err(|error| format!("cannot wait for awww: {error}"))?
        {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(format!("awww exited with status {status}")),
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "wayface-wallpaper-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn format_classification_accepts_supported_extensions_and_marks_gif_unpreviewable() {
        assert_eq!(
            ImageFormat::from_path(Path::new("one.JPEG")),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(
            ImageFormat::from_path(Path::new("one.webp")),
            Some(ImageFormat::Webp)
        );
        assert_eq!(ImageFormat::from_path(Path::new("one.txt")), None);
        assert!(!ImageFormat::Gif.supports_preview());
    }

    #[test]
    fn discovery_keeps_only_direct_regular_supported_files_in_stable_order_and_bound() {
        let root = temporary_directory("discover");
        fs::write(root.join("z.webp"), []).unwrap();
        fs::write(root.join("a.png"), []).unwrap();
        fs::write(root.join("skip.txt"), []).unwrap();
        fs::create_dir(root.join("nested.jpg")).unwrap();
        for index in 0..MAX_WALLPAPERS {
            fs::write(root.join(format!("bound-{index:02}.jpg")), []).unwrap();
        }

        let entries = discover_in(&root).unwrap();
        assert_eq!(entries.len(), MAX_WALLPAPERS);
        assert!(entries.windows(2).all(|pair| pair[0].path <= pair[1].path));
        assert!(entries.iter().all(|entry| {
            entry
                .path
                .extension()
                .is_none_or(|extension| extension != "txt")
        }));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn command_uses_literal_awww_arguments_for_an_absolute_regular_file() {
        let root = temporary_directory("command");
        let path = root.join("space name.png");
        fs::write(&path, []).unwrap();
        assert_eq!(
            command_arguments(&path).unwrap(),
            ["img", path.to_str().unwrap(), "--transition-type", "random"].map(OsString::from)
        );
        fs::remove_dir_all(root).unwrap();
    }
}
