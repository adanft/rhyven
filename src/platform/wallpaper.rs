//! Bounded local wallpaper discovery and the choice made from it.
//!
//! Applying used to mean handing the file to a separate daemon and hoping. The shell draws its
//! own background now, so this stores the decision and the surfaces read it — what is left here
//! is finding the images and remembering which one was picked.

use super::preferences;
use crate::platform::icon::{IconPixels, InputLimit, decode_wallpaper_thumbnail, readable_length};
use crate::platform::wake::WakeChannel;
use std::collections::{HashMap, hash_map};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How many thumbnails one view of the gallery holds: four columns by three rows.
pub(crate) const PAGE_SIZE: usize = 12;
const THUMBNAIL_QUEUE_CAPACITY: usize = PAGE_SIZE;
/// Every item yielded by `read_dir` consumes this budget, whether it is usable or not. The
/// filesystem decides that iteration order, so discovery intentionally promises only the accepted
/// wallpapers from this bounded prefix, sorted afterward, not the lexicographically first files in
/// the whole directory.
const MAX_SCANNED_DIRECTORY_ENTRIES: usize = 1024;
/// Forty-two full pages plus one partial page of accepted supported wallpapers: large enough for a
/// local collection, bounded so gallery state and filtering cannot grow without limit.
const MAX_DISCOVERED_WALLPAPERS: usize = 512;
const THUMBNAIL_CACHE_DIRECTORY: &str = "rhyven/wallpaper-thumbnails";
const THUMBNAIL_CACHE_BUDGET: u64 = 16 * 1024 * 1024;
const THUMBNAIL_CACHE_MAX_DIMENSION: u32 = 512;
const THUMBNAIL_CACHE_MAX_PIXELS: u32 = 262_144;
const THUMBNAIL_CACHE_MAX_BYTES: usize = THUMBNAIL_CACHE_MAX_PIXELS as usize * 4;
const THUMBNAIL_CACHE_MAGIC: [u8; 8] = *b"WFTHMB01";
/// Bumped whenever what a cached entry *means* changes. Two invalidated the whole store when
/// thumbnails switched from fitting inside their card to covering it — the old entries were
/// contain-sized and would have kept every portrait blurry from the cache alone.
const THUMBNAIL_CACHE_VERSION: u32 = 2;
const THUMBNAIL_CACHE_HEADER_BYTES: usize = 72;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Svg,
    Bmp,
}

impl ImageFormat {
    /// The extension itself, upper-cased. Used wherever a format has to be read rather than
    /// recognised — a log line, a test, the ordering the chips are offered in.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WEBP",
            Self::Gif => "GIF",
            Self::Svg => "SVG",
            Self::Bmp => "BMP",
        }
    }

    /// What a filter chip shows: the icon font's own mark for this file type.
    ///
    /// A glyph rather than the three letters, because the chip is square and a mark fills a square
    /// where a word has to be shrunk to fit one. The first three are the reference rice's own
    /// choices. The last two are not — that vocabulary has no wallpaper format beyond these three,
    /// so a generic picture-file mark stands in for each rather than a letterform invented here.
    pub(crate) const fn glyph(self) -> &'static str {
        match self {
            // Deliberately NOT the reference rice's own pair: its icon table swaps these two —
            // `F0D78` is the icon font's GIF mark and `F0E2D` its PNG box — so copying it
            // faithfully put each mark on the other format's chip.
            Self::Png => "\u{F0E2D}",
            Self::Jpeg => "\u{F0225}",
            Self::Gif => "\u{F0D78}",
            Self::Webp => "\u{F021F}",
            Self::Svg => "\u{F0721}",
            Self::Bmp => "\u{F0721}",
        }
    }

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
        } else if extension.eq_ignore_ascii_case("bmp") {
            Some(Self::Bmp)
        } else {
            None
        }
    }

    pub(crate) const fn supports_preview(self) -> bool {
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// The picture itself, resolved: what its card previews, what choosing it stores, and what
    /// the applied choice is compared with.
    pub(crate) path: PathBuf,
    pub(crate) format: ImageFormat,
    /// How long the file was when the directory was listed. It decides only what the gallery
    /// shows: applying reads the length again.
    pub(crate) bytes: u64,
    /// The name of the link the picture was listed through, when it was listed through one
    /// rather than under its own name.
    pub(crate) listed_as: Option<OsString>,
}

impl Entry {
    /// What the card calls this picture: the name it has in the gallery's own directory.
    ///
    /// A path with no final component falls back to the whole path rather than to nothing, so a
    /// card never has an empty label.
    pub(crate) fn name(&self) -> &OsStr {
        self.listed_as
            .as_deref()
            .or_else(|| self.path.file_name())
            .unwrap_or(self.path.as_os_str())
    }

    /// Whether the file was past the wallpaper input limit when it was listed, so its card can
    /// say so rather than wait on a picture that can never decode.
    pub(crate) fn too_large(&self) -> bool {
        exceeds_wallpaper_limit(self.bytes)
    }
}

/// Whether a file of `bytes` is more than the background will ever read whole. The limit is the
/// decoder's own, so the gallery and the surfaces cannot disagree about where it falls.
fn exceeds_wallpaper_limit(bytes: u64) -> bool {
    !InputLimit::Wallpaper.admits(bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WallpaperDirectory(PathBuf);

impl WallpaperDirectory {
    pub(crate) fn new(path: PathBuf) -> Result<Self, String> {
        if path.is_absolute() {
            Ok(Self(path))
        } else {
            Err("wallpaper directory must be an absolute path".into())
        }
    }

    pub(crate) fn as_path(&self) -> &Path {
        &self.0
    }
}

/// Names the directory to look for wallpapers in, overriding the default beneath `$HOME`.
///
/// Renamed with the daemon it was named after. Nothing carries the old name forward: it pointed
/// at a directory rather than at that daemon, and a variable named after something this shell no
/// longer speaks to would outlive its own meaning.
const WALLPAPERS_DIR_ENV: &str = "RHYVEN_WALLPAPERS_DIR";

/// Resolves the wallpaper root once at overlay startup.
pub(crate) fn wallpaper_directory() -> Result<WallpaperDirectory, String> {
    wallpaper_directory_from(
        std::env::var_os(WALLPAPERS_DIR_ENV).as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn wallpaper_directory_from(
    configured: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Result<WallpaperDirectory, String> {
    if let Some(path) = configured.and_then(absolute_environment_path) {
        return WallpaperDirectory::new(path);
    }
    let home = home
        .and_then(absolute_environment_path)
        .ok_or("HOME must be a nonempty absolute path to locate ~/Wallpapers")?;
    WallpaperDirectory::new(home.join("Wallpapers"))
}

fn absolute_environment_path(value: &OsStr) -> Option<PathBuf> {
    let value = value.to_str()?;
    if value.is_empty() || value.as_bytes().contains(&0) {
        return None;
    }
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

/// A bounded, generation-tagged gallery update produced away from the Wayland thread.
pub(crate) enum GalleryUpdate {
    Discovered {
        generation: u64,
        entries: Result<Vec<Entry>, String>,
    },
    Thumbnail {
        discovery_generation: u64,
        generation: u64,
        path: PathBuf,
        pixels: Result<IconPixels, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ThumbnailDemand {
    discovery_generation: u64,
    generation: u64,
    entries: Vec<PathBuf>,
    width: u32,
    height: u32,
}

struct DemandSlot {
    latest: Option<ThumbnailDemand>,
    discovery: Option<u64>,
    current_discovery: u64,
    current_thumbnail: u64,
    stopped: bool,
}

struct ResultQueue {
    discovery: Option<(u64, Result<Vec<Entry>, String>)>,
    updates: std::collections::VecDeque<GalleryUpdate>,
}

impl ResultQueue {
    fn push(&mut self, update: GalleryUpdate) {
        if let GalleryUpdate::Discovered {
            generation,
            entries,
        } = update
        {
            self.discovery = Some((generation, entries));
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
            .map(|(generation, entries)| GalleryUpdate::Discovered {
                generation,
                entries,
            })
            .into_iter()
            .chain(self.updates.drain(..))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SourceSignature {
    size: u64,
    modified_seconds: i64,
    modified_nanos: u32,
    path_hash: [u64; 2],
}

impl SourceSignature {
    fn for_path(path: &Path) -> Option<Self> {
        let metadata = fs::symlink_metadata(path).ok()?;
        if !metadata.file_type().is_file() {
            return None;
        }
        let modified = metadata
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(Self {
            size: metadata.len(),
            modified_seconds: i64::try_from(modified.as_secs()).ok()?,
            modified_nanos: modified.subsec_nanos(),
            path_hash: path_hash(path),
        })
    }
}

struct ThumbnailCache {
    directory: PathBuf,
}

impl ThumbnailCache {
    fn open() -> Option<Self> {
        let base = cache_base_directory()?;
        Self::open_in(&base)
    }

    fn open_in(base: &Path) -> Option<Self> {
        let rhyven = base.join("rhyven");
        let directory = base.join(THUMBNAIL_CACHE_DIRECTORY);
        ensure_cache_directory(&rhyven).ok()?;
        ensure_cache_directory(&directory).ok()?;
        let cache = Self { directory };
        cache.trim();
        Some(cache)
    }

    fn load(
        &self,
        signature: SourceSignature,
        target_width: u32,
        target_height: u32,
    ) -> Option<IconPixels> {
        let path = self.entry_path(signature, target_width, target_height)?;
        let pixels = self.read_entry(&path, signature, target_width, target_height);
        if pixels.is_none() {
            let _ = fs::remove_file(path);
        }
        pixels
    }

    fn store(
        &self,
        signature: SourceSignature,
        target_width: u32,
        target_height: u32,
        pixels: &IconPixels,
    ) {
        if !valid_thumbnail_pixels(pixels) {
            return;
        }
        let Some(path) = self.entry_path(signature, target_width, target_height) else {
            return;
        };
        let header = cache_header(signature, target_width, target_height, pixels);
        let temporary = self.directory.join(format!(
            ".{}-{}-{}.tmp",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("thumbnail"),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        ));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(&header)?;
            file.write_all(&pixels.pixels)?;
            file.sync_all()?;
            fs::rename(&temporary, &path)
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temporary);
            return;
        }
        self.trim();
    }

    fn entry_path(
        &self,
        signature: SourceSignature,
        target_width: u32,
        target_height: u32,
    ) -> Option<PathBuf> {
        valid_target_dimensions(target_width, target_height).then(|| {
            self.directory.join(format!(
                "{}.rgba",
                cache_key(signature, target_width, target_height)
            ))
        })
    }

    fn read_entry(
        &self,
        path: &Path,
        signature: SourceSignature,
        target_width: u32,
        target_height: u32,
    ) -> Option<IconPixels> {
        let metadata = fs::symlink_metadata(path).ok()?;
        if !metadata.file_type().is_file()
            || metadata.len() < THUMBNAIL_CACHE_HEADER_BYTES as u64
            || metadata.len()
                > THUMBNAIL_CACHE_HEADER_BYTES as u64 + THUMBNAIL_CACHE_MAX_BYTES as u64
        {
            return None;
        }
        let mut file = File::open(path).ok()?;
        let mut bytes = [0_u8; THUMBNAIL_CACHE_HEADER_BYTES];
        file.read_exact(&mut bytes).ok()?;
        let header = parse_cache_header(&bytes)?;
        if header.signature != signature
            || header.target_width != target_width
            || header.target_height != target_height
            || !valid_pixel_dimensions(header.width, header.height)
        {
            return None;
        }
        let payload_bytes = thumbnail_byte_len(header.width, header.height)?;
        if header.payload_bytes != payload_bytes as u64
            || metadata.len() != THUMBNAIL_CACHE_HEADER_BYTES as u64 + header.payload_bytes
        {
            return None;
        }
        let mut pixels = vec![0; payload_bytes];
        file.read_exact(&mut pixels).ok()?;
        Some(IconPixels {
            width: i32::try_from(header.width).ok()?,
            height: i32::try_from(header.height).ok()?,
            pixels,
        })
    }

    fn trim(&self) {
        self.trim_to(THUMBNAIL_CACHE_BUDGET);
    }

    fn trim_to(&self, budget: u64) {
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return;
        };
        let mut entries: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                name.to_str()?.ends_with(".rgba").then_some(())?;
                let metadata = fs::symlink_metadata(entry.path()).ok()?;
                metadata.file_type().is_file().then_some((
                    metadata.len(),
                    metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
                    name,
                    entry.path(),
                ))
            })
            .collect();
        entries.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.2.cmp(&right.2)));
        let mut total: u64 = entries.iter().map(|entry| entry.0).sum();
        for (bytes, _, _, path) in entries {
            if total <= budget {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total = total.saturating_sub(bytes);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CacheHeader {
    signature: SourceSignature,
    target_width: u32,
    target_height: u32,
    width: u32,
    height: u32,
    payload_bytes: u64,
}

fn cache_base_directory() -> Option<PathBuf> {
    let path = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".cache"))
        })?;
    let metadata = fs::symlink_metadata(&path).ok()?;
    (!metadata.file_type().is_symlink() && metadata.is_dir()).then_some(path)
}

fn ensure_cache_directory(path: &Path) -> Result<(), ()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_symlink() && metadata.is_dir() => {}
        Ok(_) => return Err(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|_| ())?
        }
        Err(_) => return Err(()),
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|_| ())
}

fn thumbnail_from_cache_or_decode(
    cache: Option<&ThumbnailCache>,
    path: &Path,
    target_width: u32,
    target_height: u32,
) -> Result<IconPixels, String> {
    let signature = SourceSignature::for_path(path);
    if let (Some(cache), Some(signature)) = (cache, signature)
        && let Some(pixels) = cache.load(signature, target_width, target_height)
    {
        return Ok(pixels);
    }
    let pixels = decode_wallpaper_thumbnail(path, target_width, target_height)?;
    if let (Some(cache), Some(signature)) = (cache, signature)
        && SourceSignature::for_path(path) == Some(signature)
    {
        cache.store(signature, target_width, target_height, &pixels);
    }
    Ok(pixels)
}

fn valid_target_dimensions(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= THUMBNAIL_CACHE_MAX_DIMENSION
        && height <= THUMBNAIL_CACHE_MAX_DIMENSION
        && thumbnail_byte_len(width, height).is_some()
}

fn valid_pixel_dimensions(width: u32, height: u32) -> bool {
    width > 0 && height > 0 && valid_target_dimensions(width, height)
}

fn valid_thumbnail_pixels(pixels: &IconPixels) -> bool {
    let (Ok(width), Ok(height)) = (u32::try_from(pixels.width), u32::try_from(pixels.height))
    else {
        return false;
    };
    valid_pixel_dimensions(width, height)
        && thumbnail_byte_len(width, height).is_some_and(|bytes| bytes == pixels.pixels.len())
}

fn thumbnail_byte_len(width: u32, height: u32) -> Option<usize> {
    let pixels = width.checked_mul(height)?;
    (pixels <= THUMBNAIL_CACHE_MAX_PIXELS)
        .then_some(pixels as usize)
        .and_then(|pixels| pixels.checked_mul(4))
}

fn path_hash(path: &Path) -> [u64; 2] {
    [
        stable_hash(0xcbf2_9ce4_8422_2325, path.as_os_str().as_bytes()),
        stable_hash(0x9e37_79b9_7f4a_7c15, path.as_os_str().as_bytes()),
    ]
}

fn stable_hash(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn cache_key(signature: SourceSignature, target_width: u32, target_height: u32) -> String {
    let mut first = signature.path_hash[0];
    let mut second = signature.path_hash[1];
    for value in [
        signature.size,
        signature.modified_seconds as u64,
        u64::from(signature.modified_nanos),
        u64::from(target_width),
        u64::from(target_height),
    ] {
        first = stable_hash(first, &value.to_le_bytes());
        second = stable_hash(second, &value.to_le_bytes());
    }
    format!("{first:016x}{second:016x}")
}

fn cache_header(
    signature: SourceSignature,
    target_width: u32,
    target_height: u32,
    pixels: &IconPixels,
) -> [u8; THUMBNAIL_CACHE_HEADER_BYTES] {
    let mut bytes = [0_u8; THUMBNAIL_CACHE_HEADER_BYTES];
    bytes[..8].copy_from_slice(&THUMBNAIL_CACHE_MAGIC);
    write_u32(&mut bytes, 8, THUMBNAIL_CACHE_VERSION);
    write_u32(&mut bytes, 12, target_width);
    write_u32(&mut bytes, 16, target_height);
    write_u32(&mut bytes, 20, pixels.width as u32);
    write_u32(&mut bytes, 24, pixels.height as u32);
    write_u64(&mut bytes, 28, signature.size);
    write_u64(&mut bytes, 36, signature.modified_seconds as u64);
    write_u32(&mut bytes, 44, signature.modified_nanos);
    write_u64(&mut bytes, 48, signature.path_hash[0]);
    write_u64(&mut bytes, 56, signature.path_hash[1]);
    write_u64(&mut bytes, 64, pixels.pixels.len() as u64);
    bytes
}

fn parse_cache_header(bytes: &[u8; THUMBNAIL_CACHE_HEADER_BYTES]) -> Option<CacheHeader> {
    (bytes[..8] == THUMBNAIL_CACHE_MAGIC && read_u32(bytes, 8)? == THUMBNAIL_CACHE_VERSION)
        .then_some(())?;
    Some(CacheHeader {
        target_width: read_u32(bytes, 12)?,
        target_height: read_u32(bytes, 16)?,
        width: read_u32(bytes, 20)?,
        height: read_u32(bytes, 24)?,
        signature: SourceSignature {
            size: read_u64(bytes, 28)?,
            modified_seconds: read_u64(bytes, 36)? as i64,
            modified_nanos: read_u32(bytes, 44)?,
            path_hash: [read_u64(bytes, 48)?, read_u64(bytes, 56)?],
        },
        payload_bytes: read_u64(bytes, 64)?,
    })
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TimingSnapshot {
    expected: usize,
    delivered: usize,
    decoded: usize,
    decode_failed: usize,
    decode_total: Duration,
    decode_max: Duration,
}

struct TimedPage {
    generation: u64,
    started: Instant,
    snapshot: TimingSnapshot,
}

struct ThumbnailTiming {
    page: Option<TimedPage>,
}

impl ThumbnailTiming {
    fn begin_page(&mut self, generation: u64, expected: usize) {
        let started = Instant::now();
        self.page = Some(TimedPage {
            generation,
            started,
            snapshot: TimingSnapshot {
                expected,
                delivered: 0,
                decoded: 0,
                decode_failed: 0,
                decode_total: Duration::ZERO,
                decode_max: Duration::ZERO,
            },
        });
        if expected == 0
            && let Some(page) = &self.page
        {
            report_page_complete(started.elapsed(), &page.snapshot);
        }
    }

    fn record_decode(&mut self, generation: u64, elapsed: Duration, succeeded: bool) {
        let Some(page) = self
            .page
            .as_mut()
            .filter(|page| page.generation == generation)
        else {
            return;
        };
        page.snapshot.decoded += 1;
        page.snapshot.decode_failed += usize::from(!succeeded);
        page.snapshot.decode_total += elapsed;
        page.snapshot.decode_max = page.snapshot.decode_max.max(elapsed);
        record(&format!(
            "event=thumbnail_decode duration_us={} decoded={} decode_failed={}",
            elapsed.as_micros(),
            page.snapshot.decoded,
            page.snapshot.decode_failed,
        ));
    }

    fn record_delivery(&mut self, generation: u64) {
        let Some(page) = self
            .page
            .as_mut()
            .filter(|page| page.generation == generation)
        else {
            return;
        };
        page.snapshot.delivered += 1;
        let elapsed = page.started.elapsed();
        if page.snapshot.delivered == 1 {
            record(&format!(
                "event=first_thumbnail_delivered duration_us={} delivered={} expected={}",
                elapsed.as_micros(),
                page.snapshot.delivered,
                page.snapshot.expected,
            ));
        }
        if page.snapshot.delivered == page.snapshot.expected {
            report_page_complete(elapsed, &page.snapshot);
        }
    }
}

fn thumbnail_timing(enabled: bool) -> Option<ThumbnailTiming> {
    enabled.then_some(ThumbnailTiming { page: None })
}

fn thumbnail_timing_enabled() -> bool {
    crate::platform::log::debug_enabled()
}

/// One timing record, under the key that used to be the prefix of every line.
fn record(message: &str) {
    crate::platform::log::line(
        crate::platform::log::Level::Debug,
        "wallpaper.timing",
        message,
    );
}

fn report_discovery(elapsed: Duration, entries: usize, failed: bool) {
    record(&format!(
        "event=discovery duration_us={} entries={} failed={}",
        elapsed.as_micros(),
        entries,
        usize::from(failed),
    ));
}

fn report_page_complete(elapsed: Duration, snapshot: &TimingSnapshot) {
    record(&format!(
        "event=visible_page_complete duration_us={} delivered={} expected={} decoded={} decode_failed={} decode_total_us={} decode_max_us={}",
        elapsed.as_micros(),
        snapshot.delivered,
        snapshot.expected,
        snapshot.decoded,
        snapshot.decode_failed,
        snapshot.decode_total.as_micros(),
        snapshot.decode_max.as_micros(),
    ));
}

/// Owns the single gallery worker. It never accesses Wayland, UI, or renderer state.
pub(crate) struct GalleryWorker {
    demand: Arc<(Mutex<DemandSlot>, Condvar)>,
    updates: Arc<Mutex<ResultQueue>>,
    wake: Arc<WakeChannel>,
    timing: Option<Arc<Mutex<ThumbnailTiming>>>,
    thread: Option<JoinHandle<()>>,
}

impl GalleryWorker {
    pub(crate) fn start(directory: WallpaperDirectory) -> Result<Self, String> {
        let wake =
            Arc::new(WakeChannel::new().map_err(|error| format!("wallpaper gallery {error}"))?);
        let demand = Arc::new((
            Mutex::new(DemandSlot {
                latest: None,
                discovery: None,
                current_discovery: 0,
                current_thumbnail: 0,
                stopped: false,
            }),
            Condvar::new(),
        ));
        let updates = Arc::new(Mutex::new(ResultQueue {
            discovery: None,
            updates: std::collections::VecDeque::with_capacity(THUMBNAIL_QUEUE_CAPACITY),
        }));
        let timing =
            thumbnail_timing(thumbnail_timing_enabled()).map(|timing| Arc::new(Mutex::new(timing)));
        let worker_demand = Arc::clone(&demand);
        let worker_updates = Arc::clone(&updates);
        let worker_wake = Arc::clone(&wake);
        let worker_timing = timing.clone();
        let thread = thread::Builder::new()
            .name("rhyven-wallpaper".into())
            .spawn(move || {
                run_gallery_worker(
                    directory,
                    worker_demand,
                    worker_updates,
                    worker_wake,
                    worker_timing,
                )
            })
            .map_err(|error| format!("unable to start wallpaper worker: {error}"))?;
        Ok(Self {
            demand,
            updates,
            wake,
            timing,
            thread: Some(thread),
        })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    /// Replaces any not-yet-started page with the newest visible card demand.
    pub(crate) fn request_thumbnails(
        &self,
        discovery_generation: u64,
        generation: u64,
        entries: impl IntoIterator<Item = PathBuf>,
        width: u32,
        height: u32,
    ) {
        let entries: Vec<_> = entries.into_iter().take(PAGE_SIZE).collect();
        let expected = entries.len();
        let (slot, ready) = &*self.demand;
        if let Ok(mut slot) = slot.lock()
            && !slot.stopped
            && slot.current_discovery == discovery_generation
        {
            slot.current_thumbnail = generation;
            slot.latest = Some(ThumbnailDemand {
                discovery_generation,
                generation,
                entries,
                width,
                height,
            });
            if let Some(timing) = &self.timing
                && let Ok(mut timing) = timing.lock()
            {
                // Start before waking the worker so its first decode belongs to this page.
                timing.begin_page(generation, expected);
            }
            ready.notify_one();
        }
    }

    /// Coalesces pending rescans and invalidates thumbnail work from the previous directory view.
    pub(crate) fn request_discovery(&self, generation: u64) {
        let (slot, ready) = &*self.demand;
        if let Ok(mut slot) = slot.lock()
            && !slot.stopped
        {
            slot.current_discovery = generation;
            slot.discovery = Some(generation);
            slot.latest = None;
            ready.notify_one();
        }
    }

    /// Records delivery only after the owner loop accepts a current thumbnail update.
    pub(crate) fn thumbnail_delivered(&self, generation: u64) {
        if let Some(timing) = &self.timing
            && let Ok(mut timing) = timing.lock()
        {
            timing.record_delivery(generation);
        }
    }

    pub(crate) fn drain(&self) -> Vec<GalleryUpdate> {
        self.wake.drain();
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
            slot.discovery = None;
            ready.notify_one();
        }
        // Native image decoders cannot always be interrupted. Dropping the handle detaches the
        // worker while its Arc-owned demand, result, wake, and timing resources remain alive until
        // it observes `stopped` and exits; none of those resources can reach Wayland or UI state.
        drop(self.thread.take());
    }
}

impl Drop for GalleryWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_gallery_worker(
    directory: WallpaperDirectory,
    shared_demand: Arc<(Mutex<DemandSlot>, Condvar)>,
    updates: Arc<Mutex<ResultQueue>>,
    wake: Arc<WakeChannel>,
    timing: Option<Arc<Mutex<ThumbnailTiming>>>,
) {
    let cache = ThumbnailCache::open();
    run_discovery(
        0,
        &directory,
        &shared_demand,
        &updates,
        &wake,
        timing.as_ref(),
    );
    loop {
        let Some(demand) = take_next_demand(&shared_demand) else {
            return;
        };
        match demand {
            WorkerDemand::Discover(generation) => run_discovery(
                generation,
                &directory,
                &shared_demand,
                &updates,
                &wake,
                timing.as_ref(),
            ),
            WorkerDemand::Thumbnails(demand) => {
                let discovery_generation = demand.discovery_generation;
                let generation = demand.generation;
                for path in demand.entries {
                    if !thumbnail_generation_is_current(
                        &shared_demand,
                        discovery_generation,
                        generation,
                    ) {
                        break;
                    }
                    let decode_started = timing.as_ref().map(|_| Instant::now());
                    let pixels = thumbnail_from_cache_or_decode(
                        cache.as_ref(),
                        &path,
                        demand.width,
                        demand.height,
                    );
                    if let (Some(started), Some(timing)) = (decode_started, &timing)
                        && let Ok(mut timing) = timing.lock()
                    {
                        timing.record_decode(generation, started.elapsed(), pixels.is_ok());
                    }
                    if !thumbnail_generation_is_current(
                        &shared_demand,
                        discovery_generation,
                        generation,
                    ) {
                        break;
                    }
                    publish_gallery_update(
                        &updates,
                        &wake,
                        GalleryUpdate::Thumbnail {
                            discovery_generation,
                            generation,
                            path,
                            pixels,
                        },
                    );
                }
            }
        }
    }
}

fn run_discovery(
    generation: u64,
    directory: &WallpaperDirectory,
    demand: &Arc<(Mutex<DemandSlot>, Condvar)>,
    updates: &Arc<Mutex<ResultQueue>>,
    wake: &WakeChannel,
    timing: Option<&Arc<Mutex<ThumbnailTiming>>>,
) {
    let started = timing.map(|_| Instant::now());
    let entries = match discover_in_with(directory.as_path(), || {
        discovery_generation_is_current(demand, generation)
    }) {
        Ok(Some(entries)) => Ok(entries),
        Ok(None) => return,
        Err(error) => Err(error),
    };
    if let Some(started) = started {
        report_discovery(
            started.elapsed(),
            entries.as_ref().map_or(0, Vec::len),
            entries.is_err(),
        );
    }
    if discovery_generation_is_current(demand, generation) {
        publish_gallery_update(
            updates,
            wake,
            GalleryUpdate::Discovered {
                generation,
                entries,
            },
        );
    }
}

fn discovery_generation_is_current(
    demand: &Arc<(Mutex<DemandSlot>, Condvar)>,
    generation: u64,
) -> bool {
    let (slot, _) = &**demand;
    slot.lock()
        .is_ok_and(|slot| !slot.stopped && slot.current_discovery == generation)
}

fn thumbnail_generation_is_current(
    demand: &Arc<(Mutex<DemandSlot>, Condvar)>,
    discovery_generation: u64,
    generation: u64,
) -> bool {
    let (slot, _) = &**demand;
    slot.lock().is_ok_and(|slot| {
        !slot.stopped
            && slot.current_discovery == discovery_generation
            && slot.current_thumbnail == generation
    })
}

enum WorkerDemand {
    Discover(u64),
    Thumbnails(ThumbnailDemand),
}

fn take_next_demand(demand: &Arc<(Mutex<DemandSlot>, Condvar)>) -> Option<WorkerDemand> {
    let (slot, ready) = &**demand;
    let mut slot = slot.lock().ok()?;
    while slot.discovery.is_none() && slot.latest.is_none() && !slot.stopped {
        slot = ready.wait(slot).ok()?;
    }
    if slot.stopped {
        None
    } else if let Some(generation) = slot.discovery.take() {
        Some(WorkerDemand::Discover(generation))
    } else {
        slot.latest.take().map(WorkerDemand::Thumbnails)
    }
}

fn publish_gallery_update(
    updates: &Arc<Mutex<ResultQueue>>,
    wake: &WakeChannel,
    update: GalleryUpdate,
) {
    if let Ok(mut updates) = updates.lock() {
        updates.push(update);
        wake.signal();
    }
}

#[cfg(test)]
mod gallery_worker_tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn disabled_thumbnail_timing_has_no_probe() {
        assert!(thumbnail_timing(false).is_none());
    }

    #[test]
    fn enabled_thumbnail_timing_aggregates_current_page_results() {
        let mut timing = thumbnail_timing(true).expect("enabled timing probe");
        timing.begin_page(4, 2);
        timing.record_decode(4, Duration::from_micros(10), true);
        timing.record_decode(4, Duration::from_micros(15), false);
        timing.record_decode(3, Duration::from_micros(30), true);
        timing.record_delivery(4);

        let page = timing.page.as_ref().expect("current page timing");
        assert_eq!(page.snapshot.expected, 2);
        assert_eq!(page.snapshot.delivered, 1);
        assert_eq!(page.snapshot.decoded, 2);
        assert_eq!(page.snapshot.decode_failed, 1);
        assert_eq!(page.snapshot.decode_total, Duration::from_micros(25));
        assert_eq!(page.snapshot.decode_max, Duration::from_micros(15));
    }

    #[test]
    fn latest_thumbnail_demand_replaces_the_previous_page() {
        let mut slot = DemandSlot {
            latest: Some(ThumbnailDemand {
                discovery_generation: 1,
                generation: 1,
                entries: vec![PathBuf::from("/one.png")],
                width: 100,
                height: 60,
            }),
            discovery: None,
            current_discovery: 1,
            current_thumbnail: 1,
            stopped: false,
        };
        slot.latest = Some(ThumbnailDemand {
            discovery_generation: 1,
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
                discovery_generation: 0,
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
        queue.push(GalleryUpdate::Discovered {
            generation: 3,
            entries: Ok(Vec::new()),
        });
        for generation in 0..THUMBNAIL_QUEUE_CAPACITY {
            queue.push(GalleryUpdate::Thumbnail {
                discovery_generation: 3,
                generation: generation as u64,
                path: PathBuf::from(format!("/{generation}.png")),
                pixels: Err("failed".into()),
            });
        }

        let updates = queue.drain();
        assert_eq!(updates.len(), THUMBNAIL_QUEUE_CAPACITY + 1);
        assert!(
            matches!(updates.first(), Some(GalleryUpdate::Discovered { generation: 3, entries: Ok(entries) }) if entries.is_empty())
        );
    }

    #[test]
    fn discovery_and_thumbnail_generations_reject_stale_work() {
        let demand = Arc::new((
            Mutex::new(DemandSlot {
                latest: None,
                discovery: None,
                current_discovery: 5,
                current_thumbnail: 8,
                stopped: false,
            }),
            Condvar::new(),
        ));

        assert!(!discovery_generation_is_current(&demand, 4));
        assert!(discovery_generation_is_current(&demand, 5));
        assert!(!thumbnail_generation_is_current(&demand, 4, 8));
        assert!(!thumbnail_generation_is_current(&demand, 5, 7));
        assert!(thumbnail_generation_is_current(&demand, 5, 8));
    }

    #[test]
    fn shutdown_returns_without_waiting_for_a_blocked_worker() {
        let wake = Arc::new(WakeChannel::new().expect("wake channel"));
        let demand = Arc::new((
            Mutex::new(DemandSlot {
                latest: None,
                discovery: None,
                current_discovery: 0,
                current_thumbnail: 0,
                stopped: false,
            }),
            Condvar::new(),
        ));
        let updates = Arc::new(Mutex::new(ResultQueue {
            discovery: None,
            updates: std::collections::VecDeque::new(),
        }));
        let (blocked_tx, blocked_rx) = mpsc::sync_channel(0);
        let (release_tx, release_rx) = mpsc::sync_channel(0);
        let (done_tx, done_rx) = mpsc::channel();
        let worker_demand = Arc::clone(&demand);
        let worker_wake = Arc::clone(&wake);
        let thread = thread::spawn(move || {
            blocked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            let stopped = worker_demand.0.lock().unwrap().stopped;
            worker_wake.signal();
            done_tx.send(stopped).unwrap();
        });
        let worker = GalleryWorker {
            demand,
            updates,
            wake,
            timing: None,
            thread: Some(thread),
        };
        blocked_rx.recv().unwrap();
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let shutdown = thread::spawn(move || {
            let mut worker = worker;
            worker.shutdown();
            shutdown_tx.send(()).unwrap();
        });

        let returned_before_release = shutdown_rx.recv_timeout(Duration::from_secs(1)).is_ok();

        release_tx.send(()).unwrap();
        assert!(done_rx.recv_timeout(Duration::from_secs(1)).unwrap());
        shutdown.join().unwrap();
        assert!(
            returned_before_release,
            "shutdown waited for the blocked worker"
        );
    }
}

fn discover_in_with(
    directory: &Path,
    mut is_current: impl FnMut() -> bool,
) -> Result<Option<Vec<Entry>>, String> {
    if !is_current() {
        return Ok(None);
    }
    let unreadable = |error: std::io::Error| {
        format!(
            "cannot read wallpaper directory {}: {error}",
            directory.display()
        )
    };
    // Resolved once, before anything is listed. Every path listed here is a card's preview and
    // the choice made from that card, and each is read by a reader that follows no link at all,
    // so a collection reached through one — kept on another disk, say — is listed by where it
    // really is rather than as cards nothing could ever open.
    let resolved = fs::canonicalize(directory).map_err(unreadable)?;
    if !fs::symlink_metadata(&resolved)
        .map_err(unreadable)?
        .is_dir()
    {
        return Err(format!(
            "wallpaper path {} is not a directory",
            directory.display()
        ));
    }
    let entries = fs::read_dir(&resolved)
        .map_err(unreadable)?
        .map(|entry| entry.map_err(|error| format!("cannot inspect wallpaper directory: {error}")));
    discover_entries_with(
        entries,
        |entry| {
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| format!("cannot inspect wallpaper {}: {error}", path.display()))?;
            // Held to the rule every other acceptance of a wallpaper asks, so a card is listed
            // only for a file its preview and its choice can open. One that went away since the
            // directory was read is not listed at all.
            let kind = if file_type.is_file() {
                readable_length(&path).map_or(Scanned::Unlisted, |bytes| Scanned::File { bytes })
            } else if file_type.is_symlink() {
                scan_link(&path)
            } else {
                Scanned::Unlisted
            };
            Ok(ScannedDirectoryEntry { path, kind })
        },
        is_current,
    )
}

/// What a link in the gallery's directory lists as: the picture it names, by its resolved path,
/// so its preview and its choice are read where the no-link reader can open them.
///
/// Admitted as a plain file in the directory is — a regular file the bounded reader can open by a
/// path with no link left in it, whatever its length — so a link to nothing, to a directory, or
/// to anything that reader refuses is passed over like any other entry that is not a wallpaper.
/// A picture past the wallpaper limit is listed, and its card says it is too large, exactly as the
/// same file kept in the directory itself would be; choosing it is refused the same way too.
fn scan_link(link: &Path) -> Scanned {
    fs::canonicalize(link)
        .ok()
        .and_then(|target| readable_length(&target).map(|bytes| (target, bytes)))
        .map_or(Scanned::Unlisted, |(target, bytes)| Scanned::Link {
            target,
            bytes,
        })
}

struct ScannedDirectoryEntry {
    /// The entry's own path in the directory. Its name is what is listed and what decides the
    /// format, whatever it names.
    path: PathBuf,
    kind: Scanned,
}

enum Scanned {
    /// Nothing the gallery lists: not a wallpaper's kind of file, gone, or not admissible.
    Unlisted,
    /// A regular file the bounded reader can open by this path, whatever its length.
    File { bytes: u64 },
    /// A link naming a picture the bounded reader can open by `target`, whatever its length.
    Link { target: PathBuf, bytes: u64 },
}

fn discover_entries_with<T>(
    entries: impl IntoIterator<Item = Result<T, String>>,
    mut inspect: impl FnMut(T) -> Result<ScannedDirectoryEntry, String>,
    mut is_current: impl FnMut() -> bool,
) -> Result<Option<Vec<Entry>>, String> {
    // One card per picture, keyed by the resolved path every card previews, stores and outlines
    // its picture by, so two cards for one picture would be the same card twice. Deduplicated as
    // the directory is read, so the discovered limit counts pictures: links naming one picture
    // cost a scanned entry each, as anything else in the directory does, but only one card.
    let mut accepted: HashMap<PathBuf, Entry> = HashMap::new();
    for entry in entries.into_iter().take(MAX_SCANNED_DIRECTORY_ENTRIES) {
        if !is_current() {
            return Ok(None);
        }
        let entry = inspect(entry?)?;
        let Some(format) = ImageFormat::from_path(&entry.path) else {
            continue;
        };
        let (path, bytes, listed_as) = match entry.kind {
            Scanned::Unlisted => continue,
            Scanned::File { bytes } => (entry.path, bytes, None),
            Scanned::Link { target, bytes } => {
                (target, bytes, entry.path.file_name().map(OsStr::to_owned))
            }
        };
        let candidate = Entry {
            path,
            format,
            bytes,
            listed_as,
        };
        // The one kept is the picture's own entry when the directory holds it — `None` orders
        // first — and otherwise the link whose name sorts first. A full gallery refuses new
        // pictures but keeps reading, within the scan budget, so a picture first met through a
        // link is still listed by its own file when that comes later.
        let full = accepted.len() == MAX_DISCOVERED_WALLPAPERS;
        match accepted.entry(candidate.path.clone()) {
            hash_map::Entry::Occupied(mut kept) => {
                if candidate.listed_as < kept.get().listed_as {
                    kept.insert(candidate);
                }
            }
            hash_map::Entry::Vacant(slot) => {
                if !full {
                    slot.insert(candidate);
                }
            }
        }
    }
    let mut accepted: Vec<Entry> = accepted.into_values().collect();
    accepted.sort_by(|left, right| left.name().cmp(right.name()));
    Ok(Some(accepted))
}

/// Where an image sits on an output so that it covers it whole.
///
/// The rule the previous daemon used by default, and so the one this shell has always shown:
/// scale until neither edge falls short, center it, and let the surface clip whatever hangs
/// over. Every other arrangement — fitting inside, stretching, tiling — is a different answer
/// to the same question, and this is the one already in front of you.
///
/// Returned in the output's own pixels, with the origin free to be negative: that is what
/// overflow looks like, and the caller draws it rather than trimming it.
pub(crate) fn cover(output: (f32, f32), image: (f32, f32)) -> Option<(f32, f32, f32, f32)> {
    let ((screen_width, screen_height), (image_width, image_height)) = (output, image);
    if !(screen_width > 0.0 && screen_height > 0.0 && image_width > 0.0 && image_height > 0.0) {
        return None;
    }
    if !(screen_width.is_finite()
        && screen_height.is_finite()
        && image_width.is_finite()
        && image_height.is_finite())
    {
        return None;
    }
    // The larger of the two scales is what leaves no gap; the smaller would leave one edge short.
    let scale = (screen_width / image_width).max(screen_height / image_height);
    let width = image_width * scale;
    let height = image_height * scale;
    Some((
        (screen_width - width) / 2.0,
        (screen_height - height) / 2.0,
        width,
        height,
    ))
}

/// The wallpaper in use, named the way the gallery lists it.
///
/// The gallery lists every file by its resolved path, so the stored choice is resolved the same
/// way before the two are compared. A choice stored before choices were stored by that name — one
/// written through a `..` in the configured directory — would otherwise lose its card's outline.
pub(crate) fn applied() -> Option<PathBuf> {
    as_listed(preferences::wallpaper())
}

fn as_listed(stored: Option<PathBuf>) -> Option<PathBuf> {
    stored.and_then(|path| fs::canonicalize(path).ok())
}

/// Remembers the wallpaper somebody picked.
///
/// Storing is all this does now. The shell watches the directory this writes into and repaints
/// its own backgrounds when the path underneath them moves, where this used to hand the file to
/// a separate daemon and hope.
///
/// `name` is what the card that was chosen calls the picture, and it is only ever said back: a
/// picture listed through a link is refused by the link's name, the one whoever chose it saw,
/// while `path` is what is checked, measured and stored.
pub(crate) fn spawn_detached(path: PathBuf, name: &OsStr) -> Result<(), String> {
    remember_with(&path, name, preferences::set_wallpaper)
}

/// [`spawn_detached`] with the store a test hands it, so a gallery test drives the same checks and
/// the same refusal without ever reaching the preference store.
#[cfg(test)]
pub(crate) fn remember_into(
    path: PathBuf,
    name: &OsStr,
    store: impl FnOnce(&Path) -> Option<()>,
) -> Result<(), String> {
    remember_with(&path, name, store)
}

/// [`spawn_detached`] against a store it is handed, so a test can ask what would be stored
/// without touching the preference of whoever runs it.
fn remember_with(
    path: &Path,
    name: &OsStr,
    store: impl FnOnce(&Path) -> Option<()>,
) -> Result<(), String> {
    // Resolved once, here, and stored by the name the resolution found. Every surface reads the
    // stored choice through a reader that follows no link at all, so a picture reached through
    // one — a directory on another disk, a link to the file itself — is kept by where it really
    // is. A link swapped in after this is still refused by that reader.
    let (resolved, bytes) = path
        .is_absolute()
        .then(|| fs::canonicalize(path).ok())
        .flatten()
        .and_then(|resolved| readable_length(&resolved).map(|bytes| (resolved, bytes)))
        .ok_or_else(|| "selected wallpaper is no longer a regular local file".to_string())?;
    // Refused here, while whoever picked it can still be told why, rather than stored as a
    // choice no surface could ever paint. The length is read again rather than taken from the
    // listing; the surfaces read through a descriptor and refuse a file that grew after this.
    if exceeds_wallpaper_limit(bytes) {
        return Err(format!(
            "{} is larger than the {} MiB wallpaper limit",
            name.to_string_lossy(),
            InputLimit::Wallpaper.mebibytes()
        ));
    }
    store(&resolved).ok_or_else(|| "unable to remember the wallpaper".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::icon::read_bounded;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn an_image_wider_than_its_output_keeps_its_height_and_overflows_sideways() {
        // 32:9 onto 16:9. Height matches exactly; the extra width hangs off both edges evenly.
        let (x, y, width, height) = cover((1920.0, 1080.0), (3840.0, 1080.0)).expect("covers");

        assert_eq!((y, height), (0.0, 1080.0));
        assert_eq!(width, 3840.0);
        assert_eq!(x, -960.0, "the overflow is split, not pushed to one side");
    }

    #[test]
    fn an_image_taller_than_its_output_keeps_its_width_and_overflows_upwards() {
        let (x, y, width, height) = cover((1920.0, 1080.0), (1920.0, 2160.0)).expect("covers");

        assert_eq!((x, width), (0.0, 1920.0));
        assert_eq!(height, 2160.0);
        assert_eq!(y, -540.0);
    }

    #[test]
    fn a_small_image_is_scaled_up_rather_than_left_with_a_gap() {
        // Covering means covering. Leaving a 640x360 image at its own size would show the
        // compositor through three quarters of the screen.
        let (x, y, width, height) = cover((1920.0, 1080.0), (640.0, 360.0)).expect("covers");

        assert_eq!((x, y, width, height), (0.0, 0.0, 1920.0, 1080.0));
    }

    #[test]
    fn nothing_with_a_zero_or_impossible_side_is_covered_at_all() {
        assert_eq!(cover((1920.0, 1080.0), (0.0, 360.0)), None);
        assert_eq!(cover((0.0, 1080.0), (640.0, 360.0)), None);
        assert_eq!(cover((1920.0, 1080.0), (f32::NAN, 360.0)), None);
        assert_eq!(cover((1920.0, f32::INFINITY), (640.0, 360.0)), None);
    }

    fn temporary_directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rhyven-wallpaper-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        // By its resolved name, so a test about a path with no link in it has none even where
        // the temporary directory itself is reached through one.
        fs::canonicalize(path).unwrap()
    }

    #[test]
    fn all_discovered_image_formats_support_previews() {
        assert_eq!(
            ImageFormat::from_path(Path::new("one.JPEG")),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(
            ImageFormat::from_path(Path::new("one.webp")),
            Some(ImageFormat::Webp)
        );
        assert_eq!(
            ImageFormat::from_path(Path::new("one.gif")),
            Some(ImageFormat::Gif)
        );
        assert_eq!(ImageFormat::from_path(Path::new("one.txt")), None);
        assert!(
            [
                ImageFormat::Png,
                ImageFormat::Jpeg,
                ImageFormat::Webp,
                ImageFormat::Gif,
                ImageFormat::Svg,
            ]
            .into_iter()
            .all(ImageFormat::supports_preview)
        );
    }

    #[test]
    fn ordinary_discovery_is_bounded_filtered_and_sorted() {
        let root = temporary_directory("discover");
        fs::write(root.join("z.webp"), []).unwrap();
        fs::write(root.join("a.png"), []).unwrap();
        fs::write(root.join("skip.txt"), []).unwrap();
        fs::create_dir(root.join("nested.jpg")).unwrap();
        for index in 0..30 {
            fs::write(root.join(format!("wallpaper-{index:02}.jpg")), []).unwrap();
        }

        let entries = discover_in_with(&root, || true).unwrap().unwrap();
        assert_eq!(entries.len(), 32);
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
    fn discovery_stops_at_its_explicit_entry_bound() {
        let root = temporary_directory("discover-cap");
        for index in 0..=MAX_DISCOVERED_WALLPAPERS {
            fs::write(root.join(format!("wallpaper-{index:04}.png")), []).unwrap();
        }

        let entries = discover_in_with(&root, || true).unwrap().unwrap();

        assert_eq!(entries.len(), MAX_DISCOVERED_WALLPAPERS);
        assert!(entries.windows(2).all(|pair| pair[0].path <= pair[1].path));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn links_to_one_picture_count_once_against_the_discovered_limit() {
        let links = (0..MAX_DISCOVERED_WALLPAPERS).map(|index| {
            Ok(ScannedDirectoryEntry {
                path: PathBuf::from(format!("/wallpapers/link-{index:04}.png")),
                kind: Scanned::Link {
                    target: PathBuf::from("/elsewhere/picture.png"),
                    bytes: 0,
                },
            })
        });
        let distinct = std::iter::once(Ok(ScannedDirectoryEntry {
            path: PathBuf::from("/wallpapers/distinct.png"),
            kind: Scanned::File { bytes: 0 },
        }));

        let entries = discover_entries_with(links.chain(distinct), Ok, || true)
            .unwrap()
            .unwrap();

        let paths: Vec<_> = entries.iter().map(|entry| entry.path.as_path()).collect();
        assert_eq!(
            paths,
            [
                Path::new("/wallpapers/distinct.png"),
                Path::new("/elsewhere/picture.png"),
            ]
        );
        assert_eq!(
            entries[1].listed_as.as_deref(),
            Some(OsStr::new("link-0000.png"))
        );
    }

    #[test]
    fn a_pictures_own_file_still_wins_over_its_link_once_the_discovered_limit_is_reached() {
        // The link is read first and the picture's own file only after the limit is full: the
        // card is still listed under the file's own name, and no new picture is let in.
        let link = std::iter::once(Ok(ScannedDirectoryEntry {
            path: PathBuf::from("/wallpapers/a-link.png"),
            kind: Scanned::Link {
                target: PathBuf::from("/wallpapers/picture.png"),
                bytes: 0,
            },
        }));
        let filling = (1..MAX_DISCOVERED_WALLPAPERS).map(|index| {
            Ok(ScannedDirectoryEntry {
                path: PathBuf::from(format!("/wallpapers/wallpaper-{index:04}.png")),
                kind: Scanned::File { bytes: 0 },
            })
        });
        let later = [
            Ok(ScannedDirectoryEntry {
                path: PathBuf::from("/wallpapers/picture.png"),
                kind: Scanned::File { bytes: 0 },
            }),
            Ok(ScannedDirectoryEntry {
                path: PathBuf::from("/wallpapers/past-the-limit.png"),
                kind: Scanned::File { bytes: 0 },
            }),
        ];

        let entries = discover_entries_with(link.chain(filling).chain(later), Ok, || true)
            .unwrap()
            .unwrap();

        assert_eq!(entries.len(), MAX_DISCOVERED_WALLPAPERS);
        let picture = entries
            .iter()
            .find(|entry| entry.path == Path::new("/wallpapers/picture.png"))
            .expect("the picture keeps its card");
        assert_eq!(picture.listed_as, None);
        assert!(
            entries
                .iter()
                .all(|entry| entry.path != Path::new("/wallpapers/past-the-limit.png"))
        );
    }

    #[test]
    fn unsupported_entries_exhaust_the_total_scan_budget_before_later_wallpapers() {
        let inspected = std::cell::Cell::new(0);
        let unsupported = (0..MAX_SCANNED_DIRECTORY_ENTRIES).map(|index| {
            Ok(ScannedDirectoryEntry {
                path: PathBuf::from(format!("/wallpapers/unsupported-{index}.txt")),
                kind: if index % 2 == 0 {
                    Scanned::File { bytes: 0 }
                } else {
                    Scanned::Unlisted
                },
            })
        });
        let supported = std::iter::once(Ok(ScannedDirectoryEntry {
            path: PathBuf::from("/wallpapers/after-budget.png"),
            kind: Scanned::File { bytes: 0 },
        }));

        let entries = discover_entries_with(
            unsupported.chain(supported).inspect(|_| {
                inspected.set(inspected.get() + 1);
            }),
            Ok,
            || true,
        )
        .unwrap()
        .unwrap();

        assert!(entries.is_empty());
        assert_eq!(inspected.get(), MAX_SCANNED_DIRECTORY_ENTRIES);
    }

    #[test]
    fn discovery_cancellation_is_checked_between_directory_entries() {
        let root = temporary_directory("discover-cancel");
        for index in 0..8 {
            fs::write(root.join(format!("wallpaper-{index}.png")), []).unwrap();
        }
        let mut checks = 0;

        let entries = discover_in_with(&root, || {
            checks += 1;
            checks <= 3
        })
        .unwrap();

        assert!(entries.is_none());
        assert_eq!(checks, 4);
        fs::remove_dir_all(root).unwrap();
    }

    /// A sparse file of `length` bytes under an image's name: it costs no disk, and its length is
    /// all the apply path reads.
    fn sparse_wallpaper(root: &Path, name: &str, length: u64) -> PathBuf {
        let path = root.join(name);
        File::create(&path).unwrap().set_len(length).unwrap();
        path
    }

    #[test]
    fn a_wallpaper_over_the_input_limit_is_refused_and_the_stored_choice_kept() {
        let root = temporary_directory("apply-over-limit");
        let path = sparse_wallpaper(&root, "huge.png", InputLimit::Wallpaper.bytes() + 1);
        let previous = PathBuf::from("/home/someone/Wallpapers/kept.png");
        let mut stored = previous.clone();

        let result = remember_with(&path, OsStr::new("huge.png"), |path| {
            stored = path.to_owned();
            Some(())
        });

        assert_eq!(
            result,
            Err("huge.png is larger than the 64 MiB wallpaper limit".into())
        );
        assert_eq!(stored, previous);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_wallpaper_exactly_at_the_input_limit_is_still_stored() {
        let root = temporary_directory("apply-at-limit");
        let path = sparse_wallpaper(&root, "large.jpg", InputLimit::Wallpaper.bytes());
        let mut stored = PathBuf::from("/home/someone/Wallpapers/previous.png");

        let result = remember_with(&path, OsStr::new("large.jpg"), |path| {
            stored = path.to_owned();
            Some(())
        });

        assert_eq!(result, Ok(()));
        assert_eq!(stored, path);
        fs::remove_dir_all(root).unwrap();
    }

    /// A directory of one test's own, removed with everything in it however the test ends. A
    /// link inside it is removed as a link; what it names is never followed out of the directory.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A small picture every decoder build here can draw.
    const SMALL_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 9"><rect width="16" height="9" fill="navy"/></svg>"#;

    /// `real/Walls/a.svg` and a link `link` naming `real`: a collection kept on another disk and
    /// reached through a link to it. Returns the scratch directory and the picture's own path.
    fn linked_collection(name: &str) -> (Scratch, PathBuf) {
        let scratch = Scratch(temporary_directory(name));
        let walls = scratch.0.join("real").join("Walls");
        fs::create_dir_all(&walls).unwrap();
        fs::write(walls.join("a.svg"), SMALL_SVG).unwrap();
        std::os::unix::fs::symlink(scratch.0.join("real"), scratch.0.join("link")).unwrap();
        (scratch, walls.join("a.svg"))
    }

    /// What `remember_with` hands its store for `chosen`, beside what it answered. The card's
    /// name is only said back when a choice is refused for its length, which none of these is.
    fn remembered(chosen: &Path) -> (Result<(), String>, Option<PathBuf>) {
        let mut stored = None;
        let result = remember_with(chosen, OsStr::new("chosen"), |path| {
            stored = Some(path.to_owned());
            Some(())
        });
        (result, stored)
    }

    #[test]
    fn a_wallpaper_chosen_through_a_linked_directory_is_stored_where_the_reader_opens_it() {
        let (scratch, picture) = linked_collection("apply-through-link");

        let (result, stored) = remembered(&scratch.0.join("link/Walls/a.svg"));

        assert_eq!(result, Ok(()));
        let stored = stored.expect("the choice is stored");
        // Every surface reads the stored choice through a reader that follows no link at all, so
        // a path through one is a choice no surface could ever paint.
        read_bounded(&stored, InputLimit::Wallpaper)
            .expect("the stored path is one the bounded reader opens");
        assert_eq!(stored, picture);
    }

    #[test]
    fn a_link_to_one_picture_is_stored_by_the_picture_it_names() {
        let (scratch, picture) = linked_collection("apply-file-link");
        let link = scratch.0.join("chosen.svg");
        std::os::unix::fs::symlink(&picture, &link).unwrap();

        let (result, stored) = remembered(&link);

        assert_eq!(result, Ok(()));
        assert_eq!(stored, Some(picture));
    }

    #[test]
    fn a_gallery_listed_through_a_linked_directory_previews_its_cards() {
        let (scratch, picture) = linked_collection("discover-through-link");

        let entries = discover_in_with(&scratch.0.join("link/Walls"), || true)
            .unwrap()
            .unwrap();

        assert_eq!(entries.len(), 1);
        // The same reader the gallery's worker asks for every card on a page.
        let preview = thumbnail_from_cache_or_decode(None, &entries[0].path, 32, 32);
        assert!(preview.is_ok(), "the card has no preview: {preview:?}");
        assert_eq!(entries[0].path, picture);
    }

    /// A gallery `gallery/` beside `real/Walls/a.svg` and the link `gallery/linked.svg` naming
    /// it. Returns the scratch directory, the gallery and the picture's own path.
    fn gallery_with_linked_picture(name: &str) -> (Scratch, PathBuf, PathBuf) {
        let (scratch, picture) = linked_collection(name);
        let gallery = scratch.0.join("gallery");
        fs::create_dir(&gallery).unwrap();
        std::os::unix::fs::symlink(&picture, gallery.join("linked.svg")).unwrap();
        (scratch, gallery, picture)
    }

    #[test]
    fn a_linked_picture_is_listed_under_its_link_and_previewed_from_the_picture() {
        let (_scratch, gallery, picture) = gallery_with_linked_picture("discover-linked-file");

        let entries = discover_in_with(&gallery, || true).unwrap().unwrap();

        assert_eq!(entries.len(), 1, "the linked picture is not listed");
        assert_eq!(entries[0].name(), "linked.svg");
        assert_eq!(entries[0].format, ImageFormat::Svg);
        // Previewed, chosen and outlined by the picture itself, which the no-link reader opens.
        assert_eq!(entries[0].path, picture);
        let preview = thumbnail_from_cache_or_decode(None, &entries[0].path, 32, 32);
        assert!(preview.is_ok(), "the card has no preview: {preview:?}");
    }

    #[test]
    fn a_link_beside_its_picture_is_one_card_under_the_picture_s_own_name() {
        let scratch = Scratch(temporary_directory("discover-link-beside"));
        fs::write(scratch.0.join("b.svg"), SMALL_SVG).unwrap();
        // Sorts before the picture, and is still not the card that is kept.
        std::os::unix::fs::symlink(scratch.0.join("b.svg"), scratch.0.join("a.svg")).unwrap();

        let entries = discover_in_with(&scratch.0, || true).unwrap().unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name(), "b.svg");
        assert_eq!(entries[0].listed_as, None);
        assert_eq!(entries[0].path, scratch.0.join("b.svg"));
    }

    #[test]
    fn two_links_to_one_picture_are_one_card_under_the_first_name() {
        let (_scratch, gallery, picture) = gallery_with_linked_picture("discover-two-links");
        std::os::unix::fs::symlink(&picture, gallery.join("another.svg")).unwrap();
        // A link to the link is one more name for the same picture.
        std::os::unix::fs::symlink(gallery.join("linked.svg"), gallery.join("zz.svg")).unwrap();

        let entries = discover_in_with(&gallery, || true).unwrap().unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name(), "another.svg");
        assert_eq!(entries[0].path, picture);
    }

    #[test]
    fn links_to_nothing_or_a_directory_are_passed_over() {
        let (scratch, gallery, picture) = gallery_with_linked_picture("discover-bad-links");
        fs::remove_file(gallery.join("linked.svg")).unwrap();
        let link = |target: &Path, name: &str| {
            std::os::unix::fs::symlink(target, gallery.join(name)).unwrap();
        };
        link(&scratch.0.join("missing.png"), "dangling.png");
        link(&scratch.0.join("real"), "directory.png");
        // The link's own name decides whether it is a wallpaper, as a file's does.
        link(&picture, "notes.txt");
        sparse_wallpaper(&gallery, "plain.png", 0);

        let entries = discover_in_with(&gallery, || true).unwrap().unwrap();

        let names: Vec<_> = entries.iter().map(Entry::name).collect();
        assert_eq!(names, ["plain.png"]);
        assert_eq!(entries[0].listed_as, None);
    }

    #[test]
    fn a_link_to_a_picture_past_the_limit_is_listed_too_large_under_its_link() {
        let scratch = Scratch(temporary_directory("discover-linked-too-large"));
        let gallery = scratch.0.join("gallery");
        fs::create_dir(&gallery).unwrap();
        let huge = sparse_wallpaper(&scratch.0, "huge.png", InputLimit::Wallpaper.bytes() + 1);
        std::os::unix::fs::symlink(&huge, gallery.join("linked.png")).unwrap();

        let entries = discover_in_with(&gallery, || true).unwrap().unwrap();

        // The card a plain file of that length gets, named by the link.
        assert_eq!(entries.len(), 1, "the linked picture is not listed");
        assert_eq!(entries[0].name(), "linked.png");
        assert_eq!(entries[0].path, huge);
        assert!(entries[0].too_large());
        // And choosing it is still refused rather than stored, by the name its card shows.
        let mut stored = None;
        let result = remember_with(&entries[0].path, entries[0].name(), |path| {
            stored = Some(path.to_owned());
            Some(())
        });
        assert_eq!(
            result,
            Err("linked.png is larger than the 64 MiB wallpaper limit".into())
        );
        assert_eq!(stored, None);
    }

    #[test]
    fn a_link_beside_its_picture_past_the_limit_is_one_too_large_card() {
        let scratch = Scratch(temporary_directory("discover-link-beside-too-large"));
        let huge = sparse_wallpaper(&scratch.0, "huge.png", InputLimit::Wallpaper.bytes() + 1);
        // Sorts before the picture, and is still not the card that is kept.
        std::os::unix::fs::symlink(&huge, scratch.0.join("a.png")).unwrap();

        let entries = discover_in_with(&scratch.0, || true).unwrap().unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name(), "huge.png");
        assert_eq!(entries[0].listed_as, None);
        assert_eq!(entries[0].path, huge);
        assert!(entries[0].too_large());
    }

    #[test]
    fn a_linked_card_chosen_is_stored_as_its_picture_and_outlined_as_applied() {
        let (_scratch, gallery, picture) = gallery_with_linked_picture("applied-linked-file");
        let entries = discover_in_with(&gallery, || true).unwrap().unwrap();

        // What the gallery hands the store when the card is chosen, and what the link itself
        // would store if it were named instead.
        for chosen in [entries[0].path.clone(), gallery.join("linked.svg")] {
            let (result, stored) = remembered(&chosen);

            assert_eq!(result, Ok(()));
            assert_eq!(stored.as_deref(), Some(picture.as_path()));
            assert_eq!(as_listed(stored), Some(entries[0].path.clone()));
        }
    }

    #[test]
    fn a_choice_made_through_a_link_is_the_card_the_gallery_lists_through_it() {
        // The applied outline is an equality between the stored choice and a listed path, so the
        // two have to name the file the same way for the gallery to recognise its own choice.
        let (scratch, _) = linked_collection("applied-through-link");
        let gallery = scratch.0.join("link/Walls");
        let entries = discover_in_with(&gallery, || true).unwrap().unwrap();

        let (result, stored) = remembered(&gallery.join("a.svg"));

        assert_eq!(result, Ok(()));
        assert_eq!(stored.as_deref(), Some(entries[0].path.as_path()));
    }

    #[test]
    fn the_applied_choice_is_compared_by_the_name_the_gallery_lists() {
        // Admitted as written, since no link is in it, but listed by its resolved name.
        let (scratch, picture) = linked_collection("applied-as-listed");
        let written = scratch.0.join("real/Walls/../Walls/a.svg");

        assert_eq!(as_listed(Some(written)), Some(picture.clone()));
        assert_eq!(as_listed(Some(picture.clone())), Some(picture));
        assert_eq!(as_listed(None), None);
    }

    #[test]
    fn discovery_lists_what_each_file_measured_against_the_input_limit() {
        let root = temporary_directory("discover-lengths");
        sparse_wallpaper(&root, "fits.png", InputLimit::Wallpaper.bytes());
        sparse_wallpaper(&root, "huge.png", InputLimit::Wallpaper.bytes() + 1);

        let entries = discover_in_with(&root, || true).unwrap().unwrap();
        let measured: Vec<_> = entries
            .iter()
            .map(|entry| {
                (
                    entry.path.file_name().unwrap().to_owned(),
                    entry.too_large(),
                )
            })
            .collect();

        assert_eq!(
            measured,
            [
                (OsString::from("fits.png"), false),
                (OsString::from("huge.png"), true),
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wallpaper_directory_prefers_a_nonempty_absolute_override() {
        assert_eq!(
            wallpaper_directory_from(
                Some(OsStr::new("/srv/wallpapers")),
                Some(OsStr::new("/home/test")),
            )
            .unwrap()
            .as_path(),
            Path::new("/srv/wallpapers")
        );
    }

    #[test]
    fn wallpaper_directory_rejects_invalid_overrides_and_falls_back_to_home() {
        let malformed = OsString::from_vec(vec![b'/', 0xff]);
        for configured in [
            Some(OsStr::new("")),
            Some(OsStr::new("relative")),
            Some(malformed.as_os_str()),
        ] {
            assert_eq!(
                wallpaper_directory_from(configured, Some(OsStr::new("/home/test")))
                    .unwrap()
                    .as_path(),
                Path::new("/home/test/Wallpapers")
            );
        }
    }

    #[test]
    fn wallpaper_directory_requires_a_valid_absolute_home_for_fallback() {
        assert!(wallpaper_directory_from(None, None).is_err());
        assert!(
            wallpaper_directory_from(Some(OsStr::new("relative")), Some(OsStr::new("home")))
                .is_err()
        );
    }

    fn signature(name: &str) -> SourceSignature {
        SourceSignature {
            size: 42,
            modified_seconds: 12,
            modified_nanos: 34,
            path_hash: path_hash(Path::new(name)),
        }
    }

    fn pixels() -> IconPixels {
        IconPixels {
            width: 2,
            height: 2,
            pixels: vec![7; 16],
        }
    }

    #[test]
    fn cache_key_changes_with_source_freshness_and_target_dimensions() {
        let original = signature("/wallpapers/one.png");
        let changed = SourceSignature {
            size: original.size + 1,
            ..original
        };
        assert_ne!(cache_key(original, 32, 32), cache_key(changed, 32, 32));
        assert_ne!(cache_key(original, 32, 32), cache_key(original, 64, 32));
        assert!(
            cache_key(original, 32, 32)
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        );
    }

    #[test]
    fn cache_rejects_stale_and_corrupt_headers() {
        let directory = temporary_directory("cache-header");
        let cache = ThumbnailCache {
            directory: directory.clone(),
        };
        let current = signature("/wallpapers/one.png");
        let stale = SourceSignature {
            modified_seconds: current.modified_seconds + 1,
            ..current
        };
        let path = cache.entry_path(stale, 32, 32).unwrap();
        let thumbnail = pixels();
        fs::write(&path, cache_header(current, 32, 32, &thumbnail)).unwrap();
        assert!(cache.load(stale, 32, 32).is_none());

        let path = cache.entry_path(current, 32, 32).unwrap();
        fs::write(&path, [0_u8; THUMBNAIL_CACHE_HEADER_BYTES]).unwrap();
        assert!(cache.load(current, 32, 32).is_none());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cache_evicts_oldest_entries_until_within_budget() {
        let directory = temporary_directory("cache-budget");
        let cache = ThumbnailCache {
            directory: directory.clone(),
        };
        let thumbnail = pixels();
        for name in [
            "/wallpapers/a.png",
            "/wallpapers/b.png",
            "/wallpapers/c.png",
        ] {
            cache.store(signature(name), 32, 32, &thumbnail);
        }
        cache.trim_to((THUMBNAIL_CACHE_HEADER_BYTES + thumbnail.pixels.len()) as u64 * 2);
        let retained: Vec<_> = fs::read_dir(&directory)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".rgba"))
            .collect();
        assert_eq!(retained.len(), 2);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cache_open_trims_an_existing_cache_to_its_budget() {
        let base = temporary_directory("cache-open-budget");
        let directory = base.join(THUMBNAIL_CACHE_DIRECTORY);
        fs::create_dir_all(&directory).unwrap();
        for name in ["old.rgba", "new.rgba"] {
            fs::write(directory.join(name), vec![0; 9 * 1024 * 1024]).unwrap();
        }

        let cache = ThumbnailCache::open_in(&base).expect("cache opens");
        let total = fs::read_dir(cache.directory)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".rgba"))
            .fold(0_u64, |total, entry| {
                total.saturating_add(entry.metadata().map_or(0, |metadata| metadata.len()))
            });

        assert!(total <= THUMBNAIL_CACHE_BUDGET);
        fs::remove_dir_all(base).unwrap();
    }
}
