//! Reading directories and previewing files, away from the thread that draws.
//!
//! Nothing here writes. A directory can sit on a disk that is asleep or a mount that is stuck, and
//! a photograph takes as long to decode as it takes. One thread reads folders and previews, which
//! are answers somebody is waiting for one at a time; a few others make thumbnails, which come by
//! the page. Apart, so stepping into a folder never waits for a picture of the last one. The newest
//! request of each kind replaces an older one that has not started: a person who has already moved
//! on does not want the folder they left.
//!
//! Results name the path they answer for, which is what lets the owner recognise a late one.

use super::gio;
use super::icon::{
    IconPixels, InputLimit, ThemedIcon, decode_wallpaper_bytes, probe_dimensions, read_bounded,
};
use super::names::{search_key, sort_key};
use super::places::Location;
use super::thumbnail::{ImageFormat, ThumbnailCache, thumbnail_from_cache_or_decode};
use super::trash::{self, Trashed};
use super::wake::WakeChannel;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::fd::RawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::SystemTime;

/// How many entries one folder may bring into memory. A folder past it says so.
const MAX_ENTRIES: usize = 50_000;
/// How often a long listing looks up to see whether anybody still wants it.
const CANCEL_CHECK_INTERVAL: usize = 256;
/// How much of a text file a preview reads, and how much of one line it keeps.
const TEXT_PREVIEW_BYTES: u64 = 64 * 1024;
const TEXT_PREVIEW_COLUMNS: usize = 400;
/// The most threads making thumbnails at once. Each may hold one whole photograph while it works, so
/// this bounds memory as much as it does the processor.
const MAX_DECODERS: usize = 4;
/// Delivered thumbnails the owner has not collected yet.
const MAX_WAITING_THUMBNAILS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileKind {
    Directory,
    File,
}

/// One entry of a folder, described once when the folder was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileEntry {
    pub(crate) path: PathBuf,
    /// What to show. Lossy only where the file system holds a name that is not UTF-8.
    pub(crate) name: String,
    /// The name as a search sees it, and as the user's language orders it.
    pub(crate) search_key: String,
    pub(crate) sort_key: Vec<u8>,
    pub(crate) kind: FileKind,
    pub(crate) bytes: u64,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) icon: ThemedIcon,
    /// Whether this is a picture the decoders can make a thumbnail of.
    pub(crate) pictured: bool,
    /// Set for what is in the trash, which goes by the name it had.
    pub(crate) trashed: Option<Trashed>,
}

impl FileEntry {
    pub(crate) fn is_directory(&self) -> bool {
        self.kind == FileKind::Directory
    }

    /// Never in the trash: emptying it takes everything, so everything is shown.
    pub(crate) fn is_hidden(&self) -> bool {
        self.trashed.is_none() && self.name.starts_with('.')
    }
}

/// Why a folder could not be read, as far as a person can do something about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FolderError {
    Denied,
    Missing,
    NotAFolder,
    /// Anything rarer, in the system's own words.
    Other(String),
}

impl From<std::io::Error> for FolderError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            ErrorKind::PermissionDenied => Self::Denied,
            ErrorKind::NotFound => Self::Missing,
            ErrorKind::NotADirectory => Self::NotAFolder,
            _ => Self::Other(error.to_string()),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Listing {
    pub(crate) entries: Vec<FileEntry>,
    /// The folder holds more than [`MAX_ENTRIES`] and only the first of them are here.
    pub(crate) truncated: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Preview {
    Picture(IconPixels),
    Text(Vec<String>),
    /// Nothing this shell can show: a program, an archive, a file it may not read.
    Unavailable,
}

pub(crate) enum FilesUpdate {
    Listed {
        location: Location,
        listing: Result<Listing, FolderError>,
    },
    Thumbnail {
        path: PathBuf,
        pixels: Option<IconPixels>,
    },
    Previewed {
        path: PathBuf,
        preview: Preview,
    },
}

/// What has been asked for and not started, one slot per kind.
#[derive(Default)]
struct Demand {
    listing: Option<Location>,
    preview: Option<PreviewDemand>,
    thumbnails: Option<ThumbnailDemand>,
    /// Being made right now. A view that scrolls asks again for what has not arrived yet, and a
    /// second thread must not start on a picture the first is already halfway through.
    decoding: Vec<PathBuf>,
    stopped: bool,
}

struct PreviewDemand {
    path: PathBuf,
    size: (u32, u32),
}

struct ThumbnailDemand {
    /// Taken from the front, so the first row fills first.
    paths: std::collections::VecDeque<PathBuf>,
    size: u32,
}

enum Reading {
    List(Location),
    Preview(PreviewDemand),
}

impl Demand {
    /// Where the user is comes before what they are looking at.
    fn take_reading(&mut self) -> Option<Reading> {
        self.listing
            .take()
            .map(Reading::List)
            .or_else(|| self.preview.take().map(Reading::Preview))
    }

    /// The next picture nobody is making, marked as being made until [`Self::made`].
    fn take_thumbnail(&mut self) -> Option<(PathBuf, u32)> {
        let demand = self.thumbnails.as_mut()?;
        while let Some(path) = demand.paths.pop_front() {
            if !self.decoding.contains(&path) {
                self.decoding.push(path.clone());
                return Some((path, demand.size));
            }
        }
        self.thumbnails = None;
        None
    }

    fn made(&mut self, path: &Path) {
        self.decoding.retain(|making| making != path);
    }
}

#[derive(Default)]
struct Results {
    listed: Option<(Location, Result<Listing, FolderError>)>,
    previewed: Option<(PathBuf, Preview)>,
    thumbnails: Vec<(PathBuf, Option<IconPixels>)>,
}

struct Shared {
    demand: Mutex<Demand>,
    ready: Condvar,
    results: Mutex<Results>,
    wake: WakeChannel,
}

/// Owns the file worker's threads. They never touch Wayland, UI or renderer state.
pub(crate) struct FilesWorker {
    shared: Arc<Shared>,
}

impl FilesWorker {
    pub(crate) fn start() -> Result<Self, String> {
        let shared = Arc::new(Shared {
            demand: Mutex::default(),
            ready: Condvar::new(),
            results: Mutex::default(),
            wake: WakeChannel::new().map_err(|error| format!("file worker {error}"))?,
        });
        // Built first, so a thread that cannot start still stops the ones that did.
        let worker = Self { shared };
        worker.spawn("rhyven-files", read)?;
        let cache = Arc::new(ThumbnailCache::open());
        // Half the machine at most: whatever else is running matters more than decoration.
        let decoders = thread::available_parallelism()
            .map_or(1, |threads| threads.get() / 2)
            .clamp(1, MAX_DECODERS);
        for _ in 0..decoders {
            let cache = Arc::clone(&cache);
            worker.spawn("rhyven-thumbs", move |shared| {
                make_thumbnails(shared, cache.as_ref().as_ref());
            })?;
        }
        Ok(worker)
    }

    /// Never joined: a read on a stuck mount cannot be interrupted, and the window must still close.
    /// A thread holds only its own share of this and ends when it sees `stopped`.
    fn spawn(&self, name: &str, work: impl FnOnce(&Shared) + Send + 'static) -> Result<(), String> {
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name(name.into())
            .spawn(move || work(&shared))
            .map(drop)
            .map_err(|error| format!("unable to start the file worker: {error}"))
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.shared.wake.as_raw_fd()
    }

    /// Lists `location`. The pictures wanted before are asked for again once it is known what is in
    /// it; a preview somebody is waiting for is not, and stays wanted.
    pub(crate) fn list(&self, location: Location) {
        self.ask(|demand| {
            demand.listing = Some(location);
            demand.thumbnails = None;
        });
    }

    /// Asks for the pictures now on screen, replacing any still waiting from an earlier view.
    pub(crate) fn thumbnails(&self, paths: Vec<PathBuf>, size: u32) {
        self.ask(|demand| {
            demand.thumbnails = Some(ThumbnailDemand {
                paths: paths.into(),
                size,
            });
        });
    }

    /// `size` is the box a picture has to fit, in physical pixels.
    pub(crate) fn preview(&self, path: PathBuf, size: (u32, u32)) {
        self.ask(|demand| demand.preview = Some(PreviewDemand { path, size }));
    }

    fn ask(&self, change: impl FnOnce(&mut Demand)) {
        if let Ok(mut demand) = self.shared.demand.lock() {
            change(&mut demand);
            // Which thread is wanted depends on what was asked for; the others go back to sleep.
            self.shared.ready.notify_all();
        }
    }

    pub(crate) fn drain(&self) -> Vec<FilesUpdate> {
        self.shared.wake.drain();
        let Ok(mut results) = self.shared.results.lock() else {
            return Vec::new();
        };
        let results = std::mem::take(&mut *results);
        let listed = results
            .listed
            .map(|(location, listing)| FilesUpdate::Listed { location, listing });
        let previewed = results
            .previewed
            .map(|(path, preview)| FilesUpdate::Previewed { path, preview });
        listed
            .into_iter()
            .chain(previewed)
            .chain(
                results
                    .thumbnails
                    .into_iter()
                    .map(|(path, pixels)| FilesUpdate::Thumbnail { path, pixels }),
            )
            .collect()
    }
}

impl Drop for FilesWorker {
    fn drop(&mut self) {
        self.ask(|demand| {
            *demand = Demand {
                stopped: true,
                ..Demand::default()
            };
        });
    }
}

fn read(shared: &Shared) {
    while let Some(reading) = next(shared, Demand::take_reading) {
        match reading {
            Reading::List(location) => {
                let superseded = || {
                    shared
                        .demand
                        .lock()
                        .map_or(true, |demand| demand.stopped || demand.listing.is_some())
                };
                if let Some(listing) = list(&location, superseded) {
                    publish(shared, |results| {
                        results.listed = Some((location, listing));
                        results.thumbnails.clear();
                    });
                }
            }
            Reading::Preview(PreviewDemand { path, size }) => {
                let preview = preview(&path, size);
                publish(shared, |results| results.previewed = Some((path, preview)));
            }
        }
    }
}

fn make_thumbnails(shared: &Shared, cache: Option<&ThumbnailCache>) {
    while let Some((path, size)) = next(shared, Demand::take_thumbnail) {
        // By its real name: the decoder follows no link, and a folder is often reached through one.
        let pixels = fs::canonicalize(&path)
            .ok()
            .and_then(|real| thumbnail_from_cache_or_decode(cache, &real, size, size).ok());
        // Handed over before it stops counting as being made, so there is no moment at which it is
        // neither and could be started again.
        publish(shared, |results| {
            if results.thumbnails.len() == MAX_WAITING_THUMBNAILS {
                results.thumbnails.remove(0);
            }
            results.thumbnails.push((path.clone(), pixels));
        });
        if let Ok(mut demand) = shared.demand.lock() {
            demand.made(&path);
        }
    }
}

/// Blocks until `take` finds something to do; `None` once the owner is gone.
fn next<T>(shared: &Shared, mut take: impl FnMut(&mut Demand) -> Option<T>) -> Option<T> {
    let mut demand = shared.demand.lock().ok()?;
    loop {
        if demand.stopped {
            return None;
        }
        if let Some(work) = take(&mut demand) {
            return Some(work);
        }
        demand = shared.ready.wait(demand).ok()?;
    }
}

fn publish(shared: &Shared, change: impl FnOnce(&mut Results)) {
    if let Ok(mut results) = shared.results.lock() {
        change(&mut results);
        shared.wake.signal();
    }
}

/// Reads what is in one place, or gives up with `None` once `superseded` says nobody is waiting.
fn list(
    location: &Location,
    mut superseded: impl FnMut() -> bool,
) -> Option<Result<Listing, FolderError>> {
    match location {
        Location::Folder(directory) => {
            let mut listing = Listing::default();
            let read = read_into(&mut listing, directory, &mut superseded, describe)?;
            Some(read.map(|()| listing))
        }
        Location::Trash => list_trash(&trash::folders(), superseded),
    }
}

/// The trash as one listing. A folder of it that is not there holds nothing, and one that cannot be
/// read matters only when there is nothing else to show.
fn list_trash(
    folders: &[trash::Folder],
    mut superseded: impl FnMut() -> bool,
) -> Option<Result<Listing, FolderError>> {
    let mut listing = Listing::default();
    let mut refused = None;
    for folder in folders {
        let found = |entry: &fs::DirEntry| described_as(entry, Some(folder.item(entry.path())));
        match read_into(&mut listing, &folder.files(), &mut superseded, found)? {
            Ok(()) | Err(FolderError::Missing) => {}
            Err(error) => refused = Some(error),
        }
    }
    Some(match refused {
        Some(error) if listing.entries.is_empty() => Err(error),
        _ => Ok(listing),
    })
}

/// Adds what `directory` holds to `listing`; `None` once nobody is waiting for it.
fn read_into(
    listing: &mut Listing,
    directory: &Path,
    superseded: &mut impl FnMut() -> bool,
    describe: impl Fn(&fs::DirEntry) -> FileEntry,
) -> Option<Result<(), FolderError>> {
    let reader = match fs::read_dir(directory) {
        Ok(reader) => reader,
        Err(error) => return Some(Err(error.into())),
    };
    for (index, entry) in reader.enumerate() {
        if index % CANCEL_CHECK_INTERVAL == 0 && superseded() {
            return None;
        }
        // An entry that vanished while the folder was being read is simply not in it.
        let Ok(entry) = entry else { continue };
        if listing.entries.len() == MAX_ENTRIES {
            listing.truncated = true;
            break;
        }
        listing.entries.push(describe(&entry));
    }
    Some(Ok(()))
}

fn describe(entry: &fs::DirEntry) -> FileEntry {
    described_as(entry, None)
}

fn described_as(entry: &fs::DirEntry, trashed: Option<Trashed>) -> FileEntry {
    let path = entry.path();
    // Followed, so a link to a folder opens like one. A link to nothing is still listed, as itself.
    let metadata = fs::metadata(&path).or_else(|_| entry.metadata()).ok();
    let directory = metadata.as_ref().is_some_and(fs::Metadata::is_dir);
    let regular = metadata.as_ref().is_some_and(fs::Metadata::is_file);
    let known_as = trashed.as_ref().map_or(path.as_path(), Trashed::known_as);
    let name = known_as
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    FileEntry {
        search_key: search_key(&name),
        sort_key: sort_key(&name),
        name,
        kind: if directory {
            FileKind::Directory
        } else {
            FileKind::File
        },
        bytes: metadata.as_ref().map_or(0, fs::Metadata::len),
        modified: metadata.and_then(|metadata| metadata.modified().ok()),
        icon: gio::icon(&path).unwrap_or_else(|| ThemedIcon::new("text-x-generic", "")),
        pictured: regular && ImageFormat::from_path(&path).is_some(),
        path,
        trashed,
    }
}

fn preview(path: &Path, size: (u32, u32)) -> Preview {
    let picture = ImageFormat::from_path(path)
        .and_then(|_| fs::canonicalize(path).ok())
        .and_then(|real| picture(&real, size));
    match picture {
        Some(pixels) => Preview::Picture(pixels),
        None => text(path).map_or(Preview::Unavailable, Preview::Text),
    }
}

fn picture(path: &Path, size: (u32, u32)) -> Option<IconPixels> {
    let bytes = read_bounded(path, InputLimit::Wallpaper).ok()?;
    let (width, height) = probe_dimensions(&bytes).map_or(size, |source| fit(source, size));
    decode_wallpaper_bytes(&bytes, width, height).ok()
}

/// The largest size with `source`'s proportions inside `bounds`, never enlarged.
pub(crate) fn fit(source: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let (width, height) = (f64::from(source.0.max(1)), f64::from(source.1.max(1)));
    let scale = (f64::from(bounds.0) / width)
        .min(f64::from(bounds.1) / height)
        .min(1.0);
    let edge = |length: f64| ((length * scale).round() as u32).max(1);
    (edge(width), edge(height))
}

/// The start of a text file, or `None` for anything that does not read as text.
fn text(path: &Path) -> Option<Vec<String>> {
    // Opened without blocking and checked on the descriptor: a FIFO with nobody writing to it
    // would otherwise hold this thread for ever.
    let file = File::options()
        .read(true)
        .custom_flags(super::descriptor::NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(TEXT_PREVIEW_BYTES).read_to_end(&mut bytes).ok()?;
    readable(&bytes)
}

fn readable(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.contains(&0) {
        return None;
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        // Only a character cut in half by the read limit is forgiven, not a file that is not text.
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    Some(
        text.lines()
            .map(|line| {
                line.replace('\t', "    ")
                    .chars()
                    .filter(|character| !character.is_control())
                    .take(TEXT_PREVIEW_COLUMNS)
                    .collect()
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "rhyven-files-{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn here(path: &Path) -> Location {
        Location::Folder(path.to_owned())
    }

    fn named<'a>(listing: &'a Listing, name: &str) -> &'a FileEntry {
        listing
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
    }

    #[test]
    fn a_folder_lists_what_it_holds_and_follows_links_to_folders() {
        let scratch = Scratch::new("list");
        fs::create_dir(scratch.0.join("inside")).unwrap();
        fs::write(scratch.0.join("photo.PNG"), [0; 10]).unwrap();
        fs::write(scratch.0.join(".secret"), "x").unwrap();
        std::os::unix::fs::symlink("inside", scratch.0.join("link")).unwrap();
        std::os::unix::fs::symlink("nowhere", scratch.0.join("broken")).unwrap();

        let listing = list(&here(&scratch.0), || false).unwrap().unwrap();

        assert_eq!(listing.entries.len(), 5);
        assert!(!listing.truncated);
        assert!(named(&listing, "inside").is_directory());
        assert!(named(&listing, "link").is_directory());
        assert!(!named(&listing, "broken").is_directory());
        assert!(named(&listing, ".secret").is_hidden());
        let photo = named(&listing, "photo.PNG");
        assert!(photo.pictured);
        assert_eq!(photo.bytes, 10);
    }

    #[test]
    fn a_listing_nobody_wants_any_more_stops_and_a_missing_folder_says_so() {
        let scratch = Scratch::new("superseded");
        fs::write(scratch.0.join("a"), "").unwrap();
        assert!(list(&here(&scratch.0), || true).is_none());
        let refused = |path: &Path| list(&here(path), || false).unwrap().unwrap_err();
        assert_eq!(refused(&scratch.0.join("gone")), FolderError::Missing);
        assert_eq!(refused(&scratch.0.join("a")), FolderError::NotAFolder);
        assert_eq!(
            FolderError::from(std::io::Error::from(ErrorKind::PermissionDenied)),
            FolderError::Denied
        );
    }

    #[test]
    fn the_worker_answers_the_newest_folder_and_names_it() {
        let scratch = Scratch::new("worker");
        fs::write(scratch.0.join("note.txt"), "hello\n\tworld\n").unwrap();
        let worker = FilesWorker::start().unwrap();
        worker.list(here(&scratch.0));

        let deadline = Instant::now() + Duration::from_secs(5);
        let wanted = |accept: &mut dyn FnMut(FilesUpdate) -> bool| {
            while Instant::now() < deadline {
                if worker.drain().into_iter().any(&mut *accept) {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            false
        };
        assert!(wanted(&mut |update| matches!(
            update,
            FilesUpdate::Listed { location, listing: Ok(listing) }
                if location == here(&scratch.0) && listing.entries.len() == 1
        )));

        worker.preview(scratch.0.join("note.txt"), (100, 100));
        assert!(wanted(&mut |update| matches!(
            update,
            FilesUpdate::Previewed { preview: Preview::Text(lines), .. }
                if lines == ["hello", "    world"]
        )));
    }

    #[test]
    fn a_folder_is_read_before_a_preview() {
        let mut demand = Demand {
            listing: Some(Location::Trash),
            preview: Some(PreviewDemand {
                path: "/file".into(),
                size: (1, 1),
            }),
            ..Demand::default()
        };
        assert!(matches!(demand.take_reading(), Some(Reading::List(_))));
        assert!(matches!(demand.take_reading(), Some(Reading::Preview(_))));
        assert!(demand.take_reading().is_none());
    }

    #[test]
    fn a_picture_being_made_is_not_started_twice_however_often_it_is_asked_for() {
        let page = |paths: &[&str]| {
            Some(ThumbnailDemand {
                paths: paths.iter().map(PathBuf::from).collect(),
                size: 64,
            })
        };
        let mut demand = Demand {
            thumbnails: page(&["/one", "/two"]),
            ..Demand::default()
        };
        assert_eq!(demand.take_thumbnail(), Some(("/one".into(), 64)));

        // The view scrolled by a row and asked again for everything still missing.
        demand.thumbnails = page(&["/one", "/two", "/three"]);
        assert_eq!(demand.take_thumbnail(), Some(("/two".into(), 64)));
        assert_eq!(demand.take_thumbnail(), Some(("/three".into(), 64)));
        assert_eq!(demand.take_thumbnail(), None);

        demand.made(Path::new("/one"));
        demand.thumbnails = page(&["/one", "/two"]);
        assert_eq!(demand.take_thumbnail(), Some(("/one".into(), 64)));
        assert_eq!(demand.take_thumbnail(), None, "/two is still being made");
    }

    #[test]
    fn every_picture_asked_for_is_answered_once_across_the_threads() {
        let scratch = Scratch::new("thumbnails");
        let paths: Vec<PathBuf> = (0..40)
            .map(|index| scratch.0.join(format!("{index}.png")))
            .collect();
        // Not pictures at all: what is counted is the answer, and a refusal is one.
        for path in &paths {
            fs::write(path, "x").unwrap();
        }
        let worker = FilesWorker::start().unwrap();
        worker.thumbnails(paths.clone(), 32);

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut answered = Vec::new();
        while answered.len() < paths.len() && Instant::now() < deadline {
            answered.extend(worker.drain().into_iter().map(|update| match update {
                FilesUpdate::Thumbnail { path, pixels: None } => path,
                _ => panic!("only refused thumbnails were due"),
            }));
            thread::sleep(Duration::from_millis(2));
        }
        answered.sort();
        let mut expected = paths;
        expected.sort();
        assert_eq!(answered, expected);
    }

    #[test]
    fn only_text_previews_as_text() {
        assert_eq!(
            readable(b"one\ntwo"),
            Some(vec!["one".into(), "two".into()])
        );
        assert_eq!(readable(b"\x7fELF\0\0"), None);
        assert_eq!(readable(b"caf\xe9 latin-1"), None);
        // The read limit fell inside the last character.
        assert_eq!(
            readable("caf\u{e9}".as_bytes().split_at(4).0),
            Some(vec!["caf".into()])
        );
    }

    #[test]
    fn a_picture_fits_its_box_without_being_enlarged() {
        assert_eq!(fit((4000, 2000), (800, 800)), (800, 400));
        assert_eq!(fit((1000, 4000), (800, 800)), (200, 800));
        assert_eq!(fit((64, 32), (800, 800)), (64, 32));
    }

    #[test]
    fn a_pipe_is_not_waited_on() {
        assert_eq!(text(Path::new("/dev/null")), None, "not a regular file");
    }

    #[test]
    fn reading_the_folder_again_does_not_forget_the_preview_somebody_is_waiting_for() {
        let worker = FilesWorker {
            shared: Arc::new(Shared {
                demand: Mutex::default(),
                ready: Condvar::new(),
                results: Mutex::default(),
                wake: WakeChannel::new().unwrap(),
            }),
        };
        worker.preview("/folder/file".into(), (1, 1));
        worker.list(here(Path::new("/folder")));
        let mut demand = worker.shared.demand.lock().unwrap();
        assert!(matches!(demand.take_reading(), Some(Reading::List(_))));
        assert!(matches!(demand.take_reading(), Some(Reading::Preview(_))));
    }

    #[test]
    fn the_trash_is_one_listing_under_the_names_things_had_and_hides_none() {
        let scratch = Scratch::new("trash");
        let folder = |name: &str| {
            let path = scratch.0.join(name);
            for part in ["files", "info"] {
                fs::create_dir_all(path.join(part)).unwrap();
            }
            trash::Folder::for_test(path)
        };
        let (home, disk) = (folder("home"), folder("disk"));
        let put = |folder: &trash::Folder, name: &str, original: &str| {
            fs::write(folder.files().join(name), "x").unwrap();
            let note = folder.files().join(format!("../info/{name}.trashinfo"));
            fs::write(note, format!("[Trash Info]\nPath={original}\n")).unwrap();
        };
        put(&home, "notes.2.txt", "/x/notes.txt");
        put(&disk, ".secret", "/x/.secret");
        fs::write(home.files().join("stray"), "").unwrap();
        let gone = trash::Folder::for_test(scratch.0.join("gone"));

        let listing = list_trash(&[home, gone.clone(), disk], || false)
            .unwrap()
            .unwrap();
        assert_eq!(listing.entries.len(), 3);
        let notes = named(&listing, "notes.txt");
        assert!(notes.path.ends_with("home/files/notes.2.txt"));
        let original = notes.trashed.as_ref().unwrap().original.as_deref();
        assert_eq!(original, Some(Path::new("/x/notes.txt")));
        assert!(!named(&listing, ".secret").is_hidden());
        assert!(named(&listing, "stray").trashed.is_some());
        assert_eq!(
            list_trash(&[gone], || false),
            Some(Ok(Listing::default())),
            "a trash nothing was ever put in is empty"
        );
    }
}
