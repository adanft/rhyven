//! Decoded image previews, and the bounded disk cache that keeps them.
//!
//! Shared by whatever shows a directory of pictures: the wallpaper gallery and the file manager
//! ask for the same thing, and one store under one budget answers both.

use crate::platform::icon::{IconPixels, decode_wallpaper_thumbnail};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const THUMBNAIL_CACHE_DIRECTORY: &str = "rhyven/wallpaper-thumbnails";
/// Around six hundred pictures at the sizes this shell asks for: a folder of holiday photographs
/// fits, and browsing a second one does not throw the first away.
const THUMBNAIL_CACHE_BUDGET: u64 = 128 * 1024 * 1024;
/// What a trim leaves, so a full cache is not trimmed again by the very next picture.
const THUMBNAIL_CACHE_TRIMMED: u64 = THUMBNAIL_CACHE_BUDGET / 4 * 3;
const THUMBNAIL_CACHE_MAX_DIMENSION: u32 = 512;
const THUMBNAIL_CACHE_MAX_PIXELS: u32 = 262_144;
const THUMBNAIL_CACHE_MAX_BYTES: usize = THUMBNAIL_CACHE_MAX_PIXELS as usize * 4;
const THUMBNAIL_CACHE_MAGIC: [u8; 8] = *b"WFTHMB01";
/// Bumped whenever what a cached entry *means* changes. Two invalidated the whole store when
/// thumbnails switched from fitting inside their card to covering it — the old entries were
/// contain-sized and would have kept every portrait blurry from the cache alone.
const THUMBNAIL_CACHE_VERSION: u32 = 2;
const THUMBNAIL_CACHE_HEADER_BYTES: usize = 72;

/// The picture formats this shell can decode, told apart by extension.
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

/// Decoded previews kept on disk between runs, private to this user and bounded in bytes.
///
/// Shared between threads: every entry is written under a name of its own and renamed into place.
pub(crate) struct ThumbnailCache {
    directory: PathBuf,
    /// What the directory held when it was last read, plus everything stored since. An estimate —
    /// another process stores here too — that only decides when reading it again is worth it.
    held: AtomicU64,
}

impl ThumbnailCache {
    pub(crate) fn open() -> Option<Self> {
        let base = cache_base_directory()?;
        Self::open_in(&base)
    }

    fn open_in(base: &Path) -> Option<Self> {
        let rhyven = base.join("rhyven");
        let directory = base.join(THUMBNAIL_CACHE_DIRECTORY);
        ensure_cache_directory(&rhyven).ok()?;
        ensure_cache_directory(&directory).ok()?;
        let cache = Self {
            directory,
            held: AtomicU64::new(0),
        };
        cache.trim_to(THUMBNAIL_CACHE_BUDGET);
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
            // Not flushed to the disk: this can be made again, and an entry a crash left short or
            // empty fails the checks every read makes and is replaced.
            fs::rename(&temporary, &path)
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temporary);
            return;
        }
        let stored = (header.len() + pixels.pixels.len()) as u64;
        if self.held.fetch_add(stored, Ordering::Relaxed) + stored > THUMBNAIL_CACHE_BUDGET {
            self.trim_to(THUMBNAIL_CACHE_TRIMMED);
        }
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

    /// Reads what is really there, and removes the oldest entries until `budget` holds the rest.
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
        self.held.store(total, Ordering::Relaxed);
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

pub(crate) fn thumbnail_from_cache_or_decode(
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rhyven-thumbnail-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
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
            held: AtomicU64::new(0),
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
            held: AtomicU64::new(0),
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
            // Sparse: only the length counts, and the budget is far more than a test should write.
            let file = File::create(directory.join(name)).unwrap();
            file.set_len(THUMBNAIL_CACHE_BUDGET / 8 * 5).unwrap();
        }

        let cache = ThumbnailCache::open_in(&base).expect("cache opens");
        let total = fs::read_dir(&cache.directory)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".rgba"))
            .fold(0_u64, |total, entry| {
                total.saturating_add(entry.metadata().map_or(0, |metadata| metadata.len()))
            });

        assert_eq!(total, THUMBNAIL_CACHE_BUDGET / 8 * 5, "one of the two went");
        assert_eq!(cache.held.load(Ordering::Relaxed), total);
        fs::remove_dir_all(base).unwrap();
    }

    /// Reading the directory for every picture stored is what made a first visit to a large folder
    /// slower the fuller the cache was.
    #[test]
    fn storing_reads_the_directory_again_only_once_the_budget_is_passed() {
        let directory = temporary_directory("cache-count");
        let cache = ThumbnailCache {
            directory: directory.clone(),
            held: AtomicU64::new(0),
        };
        let thumbnail = pixels();
        let each = (THUMBNAIL_CACHE_HEADER_BYTES + thumbnail.pixels.len()) as u64;
        cache.store(signature("/a.png"), 32, 32, &thumbnail);
        // Something this process did not store is not noticed while there is room.
        fs::write(directory.join("other.rgba"), [0; 10]).unwrap();
        cache.store(signature("/b.png"), 32, 32, &thumbnail);
        assert_eq!(cache.held.load(Ordering::Relaxed), each * 2);

        cache.held.store(THUMBNAIL_CACHE_BUDGET, Ordering::Relaxed);
        cache.store(signature("/c.png"), 32, 32, &thumbnail);
        assert_eq!(
            cache.held.load(Ordering::Relaxed),
            each * 3 + 10,
            "counted afresh, and nothing removed while it all fits"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn an_entry_a_crash_left_short_is_dropped_and_made_again() {
        let directory = temporary_directory("cache-short");
        let cache = ThumbnailCache {
            directory: directory.clone(),
            held: AtomicU64::new(0),
        };
        let source = signature("/a.png");
        cache.store(source, 32, 32, &pixels());
        let path = cache.entry_path(source, 32, 32).unwrap();
        for length in [THUMBNAIL_CACHE_HEADER_BYTES as u64 + 3, 0] {
            cache.store(source, 32, 32, &pixels());
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(length)
                .unwrap();
            assert!(cache.load(source, 32, 32).is_none());
            assert!(!path.exists());
        }
        cache.store(source, 32, 32, &pixels());
        assert_eq!(cache.load(source, 32, 32), Some(pixels()));
        fs::remove_dir_all(directory).unwrap();
    }
}
