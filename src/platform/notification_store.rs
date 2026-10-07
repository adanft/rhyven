//! Private-local notification storage rooted at `$XDG_STATE_HOME/rhyven/notifications`.
//!
//! Storage is feature-local: an unsafe, unreachable, or unusable root disables persistence and
//! leaves notification delivery untouched. There is deliberately no `/tmp` fallback, because a
//! world-writable directory cannot hold private notification content.

use crate::features::notifications::markup::BodyLink;
use crate::features::notifications::model::{
    HistoryRecord, NotificationAction, NotificationId, Urgency, openable_path,
};
use crate::platform::icon::IconPixels;
use crate::platform::secure_dir::{
    DirectoryAccess, create_private_file, open_or_create_directory, open_private_file,
    rename_child, sync_directory, unlink_child,
};
use crate::platform::state_dir::{
    APPLICATION_DIRECTORY, StateRoot, open_state_home, resolve_state_root,
};
use crate::platform::wake::WakeChannel;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::Hasher;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

const STORE_DIRECTORY: &str = "notifications";
const HISTORY_NAME: &str = "history";
const HISTORY_TEMPORARY: &str = "history.new";
/// Where a record's attached picture is kept.
///
/// Beside the history rather than inside it: the history is a text file a person can read, and a
/// bitmap per record would turn it into a picture archive nothing could inspect. One file per
/// record, named by the record's own identifier, so no index has to be kept in step.
const IMAGE_DIRECTORY: &str = "images";
/// A sidecar's header: width then height, little-endian, before the pixels.
const IMAGE_HEADER_BYTES: usize = 8;
/// What a sidecar may hold. Four channels at the edge the adapter already caps an image to, plus
/// its header — a file larger than this was not written by this shell.
const MAXIMUM_IMAGE_BYTES: usize = 64 * 64 * 4 + IMAGE_HEADER_BYTES;
/// v5 makes sidecar replacement crash-safe. V4 records can be restored because their text columns
/// are identical, but their unproven sidecars are invalidated during a bounded one-time migration.
const LEGACY_V4_FORMAT_HEADER: &str = "rhyven-notifications v4";
const LEGACY_V5_FORMAT_HEADER: &str = "rhyven-notifications v5";
/// Bumped whenever a field is added, which is what makes an older store fail its header check
/// and be discarded whole rather than parsed with its columns one position out. History is the
/// one thing here that is cheap to lose and expensive to misread.
const FORMAT_HEADER: &str = "rhyven-notifications v6";
/// The plan's retention budget: at most 500 records OR 64 MiB of stored bytes, whichever binds
/// first. Image sidecars will draw from this same budget when they land. It doubles as the read
/// bound, because a file larger than anything we would ever write is corrupt by definition.
const RETENTION_BYTES: usize = 64 * 1024 * 1024;
const MAXIMUM_RECORDS: usize = 500;
const MAXIMUM_ACTIONS: usize = 8;
const MAXIMUM_LINKS: usize = 16;
/// The opened notification store directory. Holding every ancestor descriptor keeps later
/// operations bound to the exact directories that were validated.
#[derive(Debug)]
pub(crate) struct StoreRoot {
    _state: OwnedFd,
    _application: OwnedFd,
    _directory: OwnedFd,
    images: OwnedFd,
    /// What the sidecar named by each record ID was last seen — or last written — to hold.
    ///
    /// This exists so a save can tell which pictures actually changed. Without it every save has
    /// to assume every stored picture might be an older record's, which means unlinking and
    /// rewriting all of them: work proportional to the whole history rather than to the change,
    /// on a file that almost never differs from what is already there.
    ///
    /// An ID with no entry is unknown, and unknown is never treated as a match.
    sidecars: Mutex<HashMap<u32, StoredSidecar>>,
}

/// What the store believes the images directory currently holds under one record's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoredSidecar {
    /// The name is not there.
    Absent,
    /// A file is there and held exactly these bytes when it was last read or written.
    Present(SidecarFingerprint),
}

/// A sidecar's exact bytes, reduced to something small enough to keep for every retained record.
///
/// Never written to disk and never compared across processes: every fingerprint is produced and
/// consumed by the same run of the same binary, so the standard hasher's documented instability
/// between Rust releases costs nothing here. Two independently seeded hashes are carried beside
/// the byte length because the one failure that matters is a wrong "these are the same", which
/// would leave a previous record's picture attached to a new record that reused its ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SidecarFingerprint {
    length: usize,
    low: u64,
    high: u64,
}

impl SidecarFingerprint {
    fn of(bytes: &[u8]) -> Self {
        Self {
            length: bytes.len(),
            low: seeded_hash(0, bytes),
            high: seeded_hash(0x9E37_79B9_7F4A_7C15, bytes),
        }
    }
}

fn seeded_hash(seed: u64, bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write_u64(seed);
    hasher.write(bytes);
    hasher.finish()
}

/// What one retained record's sidecar needs, decided before anything on disk is touched.
#[derive(Debug)]
struct SidecarPlan {
    id: u32,
    name: String,
    /// Whether the stored file must be gone before the history that names this record is
    /// published. False only when the file is known to hold exactly what this record wants, or
    /// is known not to exist at all.
    invalidate: bool,
    /// The bytes to write after the history is published, or `None` when the record has no
    /// storable picture or the file already holds the right ones.
    write: Option<Vec<u8>>,
}

/// The persisted notification-center state.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) dnd_enabled: bool,
    pub(crate) records: Vec<HistoryRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Migration {
    None,
    V4,
    V5,
}

impl StoreRoot {
    pub(crate) fn open() -> Result<Self, String> {
        Self::open_at(resolve_state_root()?)
    }

    /// Opens an already-resolved root, so callers and tests never have to mutate the
    /// process environment to choose one.
    fn open_at(root: StateRoot) -> Result<Self, String> {
        let state = open_state_home(root)?;
        let application = open_or_create_directory(
            state.as_raw_fd(),
            APPLICATION_DIRECTORY,
            DirectoryAccess::Private,
        )?;
        let directory = open_or_create_directory(
            application.as_raw_fd(),
            STORE_DIRECTORY,
            DirectoryAccess::Private,
        )?;
        let images = open_or_create_directory(
            directory.as_raw_fd(),
            IMAGE_DIRECTORY,
            DirectoryAccess::Private,
        )?;
        Ok(Self {
            _state: state,
            _application: application,
            _directory: directory,
            images,
            sidecars: Mutex::new(HashMap::new()),
        })
    }

    fn directory_fd(&self) -> std::os::fd::RawFd {
        self._directory.as_raw_fd()
    }

    /// Reads the stored snapshot. A missing file is an empty history, not a failure.
    pub(crate) fn load(&self) -> Result<Snapshot, String> {
        let fd = match open_private_file(self.directory_fd(), HISTORY_NAME) {
            Ok(fd) => fd,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Snapshot::default());
            }
            Err(error) => return Err(format!("unable to open stored history: {error}")),
        };
        let mut file = File::from(fd);
        let mut bytes = Vec::new();
        // Reading one byte past the bound distinguishes "at the limit" from "over it".
        Read::by_ref(&mut file)
            .take(RETENTION_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("unable to read stored history: {error}"))?;
        if bytes.len() > RETENTION_BYTES {
            return Err("stored history exceeds its size bound".into());
        }
        let text = String::from_utf8(bytes).map_err(|_| "stored history is not UTF-8")?;
        let (mut snapshot, migration) = decode_for_load(&text)?;
        if migration == Migration::V4 {
            // V4 sidecars carry no provenance. Saving the text-only snapshot first invalidates at
            // most the retained record IDs, then publishes v6, so none can be attached here even
            // when the best-effort rewrite is interrupted or fails.
            let _ = self.save(&snapshot);
            return Ok(snapshot);
        }
        for record in &mut snapshot.records {
            record.image = self.read_image(record.id);
        }
        if migration == Migration::V5 {
            // V5 sidecars are current and proven. Read them before rewriting the text as v6 so
            // image planning recognizes the same bytes and leaves those files untouched.
            let _ = self.save(&snapshot);
        }
        Ok(snapshot)
    }

    /// Reads one record's sidecar, or `None` when it has none.
    ///
    /// A missing, oversized, or short file is simply no picture: the record is what matters, and
    /// a notification that lost its avatar shows its application's icon exactly as it did before
    /// pictures were kept at all.
    fn read_image(&self, id: NotificationId) -> Option<IconPixels> {
        decode_image(&self.observe_sidecar(id.get())?)
    }

    /// Looks at one sidecar, records what the file holds, and hands back its bytes.
    ///
    /// Every outcome is recorded so a later save can skip a file that already holds the right
    /// bytes. A name that is not there is remembered as absent; a file that cannot be opened or
    /// read leaves the ID unrecorded, because "I could not look" is not "it matches".
    fn observe_sidecar(&self, id: u32) -> Option<Vec<u8>> {
        let name = id.to_string();
        let opened = match open_private_file(self.images.as_raw_fd(), &name) {
            Ok(fd) => fd,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.remember(id, Some(StoredSidecar::Absent));
                return None;
            }
            Err(_) => {
                self.remember(id, None);
                return None;
            }
        };
        let mut bytes = Vec::new();
        if Read::by_ref(&mut File::from(opened))
            .take(MAXIMUM_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            self.remember(id, None);
            return None;
        }
        self.remember(
            id,
            Some(StoredSidecar::Present(SidecarFingerprint::of(&bytes))),
        );
        Some(bytes)
    }

    /// Records what one ID's sidecar holds, or forgets it when `state` is `None`.
    ///
    /// A poisoned map is left alone: an entry that cannot be written is an ID that stays unknown,
    /// and unknown is invalidated rather than trusted.
    fn remember(&self, id: u32, state: Option<StoredSidecar>) {
        if let Ok(mut sidecars) = self.sidecars.lock() {
            match state {
                Some(state) => {
                    sidecars.insert(id, state);
                }
                None => {
                    sidecars.remove(&id);
                }
            }
        }
    }

    /// What one ID's sidecar holds, reading the file when this process has not looked yet.
    ///
    /// `load` fills this in for every restored record out of the read it already performs, so the
    /// first save after a restart finds every ID known and rewrites none of them. The read here
    /// only covers an ID that reached a save without ever passing through a load.
    fn stored_sidecar(&self, id: u32) -> Option<StoredSidecar> {
        if let Ok(sidecars) = self.sidecars.lock()
            && let Some(known) = sidecars.get(&id)
        {
            return Some(*known);
        }
        self.observe_sidecar(id);
        self.sidecars.lock().ok()?.get(&id).copied()
    }

    /// Decides what each retained record's sidecar needs before anything is unlinked or written.
    ///
    /// This is the whole point of the bookkeeping: a record whose stored picture already is its
    /// picture needs no unlink and no write, which is nearly every record on nearly every save.
    /// Everything else — a different picture, a picture that is now gone, a file that could not
    /// be read, an ID never looked at — is invalidated, exactly as an unconditional rewrite did.
    fn plan_images(&self, retained: &[HistoryRecord]) -> Vec<SidecarPlan> {
        retained
            .iter()
            .map(|record| {
                let id = record.id.get();
                // A picture that cannot be encoded is no picture at all: the stored file must go
                // rather than stay behind as the only thing under this record's name.
                let wanted = record.image.as_ref().and_then(encode_image);
                let stored = self.stored_sidecar(id);
                let settled = match (stored, &wanted) {
                    (Some(StoredSidecar::Absent), None) => true,
                    (Some(StoredSidecar::Present(held)), Some(bytes)) => {
                        held == SidecarFingerprint::of(bytes)
                    }
                    _ => false,
                };
                SidecarPlan {
                    id,
                    name: id.to_string(),
                    invalidate: !settled && stored != Some(StoredSidecar::Absent),
                    write: if settled { None } else { wanted },
                }
            })
            .collect()
    }

    /// Writes the pictures the plan calls for, and deletes every sidecar no record kept.
    ///
    /// Deleting by walking the directory rather than by remembering what was written last time:
    /// a shell that crashed between two saves would otherwise leak a file per notification it
    /// never got to clean up.
    fn save_images(&self, plans: &[SidecarPlan]) {
        let images = self.images.as_raw_fd();
        let mut touched = false;
        for plan in plans {
            let Some(bytes) = plan.write.as_ref() else {
                continue;
            };
            touched = true;
            // Written under a sibling name and renamed over the real one, for the same reason the
            // history is: a crash mid-write must not leave a file that decodes as some other
            // picture.
            let temporary = format!("{}.new", plan.name);
            let _ = unlink_child(images, &temporary);
            // Nothing is under this record's name until the rename lands, and a write that fails
            // partway must not leave the store believing otherwise. The ID is forgotten first so
            // an unexpected exit from this loop leaves it unknown, then set to what is true.
            self.remember(plan.id, None);
            let Ok(fd) = create_private_file(images, &temporary) else {
                self.remember(plan.id, Some(StoredSidecar::Absent));
                continue;
            };
            if write_all_and_sync(File::from(fd), bytes).is_err()
                || rename_child(images, &temporary, &plan.name).is_err()
            {
                let _ = unlink_child(images, &temporary);
                // The invalidation already removed the old file and the rename never happened, so
                // this ID now genuinely has no picture. The next save encodes and writes it again
                // rather than skipping it as unchanged.
                self.remember(plan.id, Some(StoredSidecar::Absent));
                continue;
            }
            self.remember(
                plan.id,
                Some(StoredSidecar::Present(SidecarFingerprint::of(bytes))),
            );
        }
        // Borrowed and hashed rather than copied and scanned: this is asked once per file in the
        // directory, against every record the history kept, so a linear walk of owned names costs
        // a quarter of a million string comparisons and five hundred allocations at capacity to
        // answer a question that is the same shape as a lookup.
        let kept: HashSet<&str> = plans.iter().map(|plan| plan.name.as_str()).collect();
        for name in stored_image_names(&self.images) {
            if !kept.contains(name.as_str()) {
                let _ = unlink_child(images, &name);
                touched = true;
            }
        }
        // A record that fell out of the history took its sidecar with it, and the delete above is
        // best-effort, so what was believed about those IDs is dropped rather than carried. That
        // also bounds the map to the retained records instead of to every ID the session issued.
        let retained_ids: HashSet<u32> = plans.iter().map(|plan| plan.id).collect();
        if let Ok(mut sidecars) = self.sidecars.lock() {
            sidecars.retain(|id, _| retained_ids.contains(id));
        }
        // Nothing was created or removed when no plan asked for it, and there is no directory
        // entry to make durable.
        if touched {
            let _ = sync_directory(images);
        }
    }

    /// Removes any sidecar that could belong to an older incarnation of a retained ID.
    ///
    /// This is deliberately bounded by the retained record limit rather than by directory size.
    /// Unretained files cannot load, and a later reuse invalidates that ID before publishing it.
    fn invalidate_retained_images(&self, plans: &[SidecarPlan]) -> Result<(), String> {
        let images = self.images.as_raw_fd();
        for plan in plans.iter().filter(|plan| plan.invalidate) {
            let temporary = format!("{}.new", plan.name);
            // Forgotten before the first unlink and only re-recorded once both succeeded: a
            // failure partway through must leave the ID unknown rather than claiming a file that
            // was already removed is still the one it used to be.
            self.remember(plan.id, None);
            for stale in [&plan.name, &temporary] {
                match unlink_child(images, stale) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(format!(
                            "unable to invalidate notification image {stale}: {error}"
                        ));
                    }
                }
            }
            self.remember(plan.id, Some(StoredSidecar::Absent));
        }
        sync_directory(images)
            .map_err(|error| format!("unable to sync notification image invalidation: {error}"))
    }

    /// Replaces the stored snapshot atomically: a crash leaves either the old file or the new
    /// one, never a partial write.
    /// Returns how many records were persisted, which is fewer than the snapshot holds when
    /// the retention budget binds first.
    pub(crate) fn save(&self, snapshot: &Snapshot) -> Result<usize, String> {
        let directory = self.directory_fd();
        let retained = retained(&snapshot.records)?;
        // Decided before anything is touched, so an unchanged picture can be left exactly where
        // it is instead of being unlinked and written back byte for byte on every save.
        let plans = self.plan_images(retained);
        // Invalidate before publishing history. A crash may lose a decorative image, but can never
        // leave old pixels associated with a newly published record that reused the same ID.
        // Only the records whose stored file is wrong, unreadable, or unknown are invalidated: one
        // whose sidecar already holds precisely the bytes this save would write has no older
        // record's pixels in it to lose.
        self.invalidate_retained_images(&plans)?;
        // A leftover temporary from an interrupted save would make O_EXCL fail, so clear it
        // first. Its content is worthless by definition.
        let _ = unlink_child(directory, HISTORY_TEMPORARY);
        let fd = create_private_file(directory, HISTORY_TEMPORARY)
            .map_err(|error| format!("unable to create the history temporary: {error}"))?;
        let text = encode(snapshot)?;
        let persisted = retained.len();
        if let Err(error) = write_all_and_sync(File::from(fd), text.as_bytes()) {
            let _ = unlink_child(directory, HISTORY_TEMPORARY);
            return Err(error);
        }
        if let Err(error) = rename_child(directory, HISTORY_TEMPORARY, HISTORY_NAME) {
            let _ = unlink_child(directory, HISTORY_TEMPORARY);
            return Err(format!("unable to replace stored history: {error}"));
        }
        // The rename itself must reach the disk, or a crash can lose an already-synced file.
        sync_directory(directory)
            .map_err(|error| format!("unable to sync the history directory: {error}"))?;
        // After the history, and never allowed to fail the save: a picture is a decoration and
        // the records are the thing worth keeping.
        self.save_images(&plans);
        Ok(persisted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaveResult {
    pub(crate) generation: u64,
    pub(crate) retained: usize,
    pub(crate) requested: usize,
    pub(crate) error: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveAdmission {
    Accepted,
    Busy,
    Disabled,
}
#[derive(Debug)]
struct Request {
    generation: u64,
    snapshot: Snapshot,
}
#[derive(Debug)]
pub(crate) struct NotificationStoreWorker {
    request: Arc<Mutex<Option<Request>>>,
    results: Arc<Mutex<Option<SaveResult>>>,
    wake: Arc<WakeChannel>,
    stop: Arc<AtomicBool>,
    parker: thread::Thread,
    thread: Option<JoinHandle<()>>,
    disabled: bool,
}
impl NotificationStoreWorker {
    #[cfg(test)]
    pub(crate) fn with_test_saver(
        saver: impl Fn(&Snapshot) -> Result<usize, String> + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::new_with_saver(saver)
    }

    pub(crate) fn new(store: StoreRoot) -> Result<Self, String> {
        Self::new_with_saver(move |snapshot| store.save(snapshot))
    }

    fn new_with_saver(
        saver: impl Fn(&Snapshot) -> Result<usize, String> + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let wake = Arc::new(WakeChannel::new()?);
        let request = Arc::new(Mutex::new(None));
        let results = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_sender, thread_receiver) = std::sync::mpsc::sync_channel(1);
        let r = Arc::clone(&request);
        let o = Arc::clone(&results);
        let s = Arc::clone(&stop);
        let w = Arc::clone(&wake);
        let saver = Arc::new(saver);
        // A refused thread drops this closure with every handle it took, so returning the error
        // closes the wake channel with the rest of this frame, as the startup failure below does.
        let thread = thread::Builder::new()
            .name("rhyven-notification-store".into())
            .spawn(move || {
                let current = thread::current();
                thread_sender.send(current.clone()).ok();
                run_store_worker(r, o, s, w, saver);
            })
            .map_err(|error| format!("unable to start notification store worker: {error}"))?;
        let parker = thread_receiver
            .recv()
            .map_err(|_| "notification store worker exited during startup".to_string())?;
        Ok(Self {
            request,
            results,
            wake,
            stop,
            parker,
            thread: Some(thread),
            disabled: false,
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
    pub(crate) fn submit(&mut self, generation: u64, snapshot: Snapshot) -> SaveAdmission {
        if self.disabled {
            return SaveAdmission::Disabled;
        }
        let Ok(mut slot) = self.request.try_lock() else {
            return SaveAdmission::Busy;
        };
        *slot = Some(Request {
            generation,
            snapshot,
        });
        drop(slot);
        self.parker.unpark();
        SaveAdmission::Accepted
    }
    /// Takes the latest result, if the worker has produced one.
    ///
    /// An error result does not disable the worker: it is still running and will take the next
    /// request. Whether and when to offer one again is the caller's decision, made with a
    /// backoff this side knows nothing about.
    pub(crate) fn drain(&mut self) -> Option<SaveResult> {
        self.wake.drain();
        self.results.try_lock().ok().and_then(|mut s| s.take())
    }
    pub(crate) fn shutdown_with_latest(
        &mut self,
        latest: Option<(u64, Snapshot)>,
    ) -> Option<SaveResult> {
        self.disabled = true;
        if let Some((generation, snapshot)) = latest
            && let Ok(mut slot) = self.request.lock()
        {
            *slot = Some(Request {
                generation,
                snapshot,
            });
        }
        self.stop.store(true, Ordering::Release);
        self.parker.unpark();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.results
            .lock()
            .ok()
            .and_then(|mut result| result.take())
    }
    pub(crate) fn shutdown(&mut self) {
        let _ = self.shutdown_with_latest(None);
    }

    /// Stops admission without joining. The resident retains this owner until completion or
    /// final process teardown; a blocked save must not allow unlimited replacement writers.
    pub(crate) fn cancel_without_join(&mut self) {
        self.disabled = true;
        self.stop.store(true, Ordering::Release);
        self.parker.unpark();
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}
impl Drop for NotificationStoreWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn run_store_worker(
    request: Arc<Mutex<Option<Request>>>,
    results: Arc<Mutex<Option<SaveResult>>>,
    stop: Arc<AtomicBool>,
    wake: Arc<WakeChannel>,
    saver: Arc<impl Fn(&Snapshot) -> Result<usize, String> + Send + Sync>,
) {
    loop {
        if let Some(r) = request.lock().ok().and_then(|mut s| s.take()) {
            let requested = r.snapshot.records.len();
            let result = match saver(&r.snapshot) {
                Ok(retained) => SaveResult {
                    generation: r.generation,
                    retained,
                    requested,
                    error: None,
                },
                Err(error) => SaveResult {
                    generation: r.generation,
                    retained: 0,
                    requested,
                    error: Some(error),
                },
            };
            // A failed save is reported and the worker stays. It used to leave on the first
            // error, on the reasoning that a store which refused once would refuse again — and
            // for a record the validator rejects that was true. But the validator is fed by the
            // same bounds the sanitizer keeps, and every other failure here is the disk: a
            // volume that filled once, a transient `EIO`, a directory that could not be synced
            // this second. Leaving on those made a full disk the end of history for the session,
            // and nothing offered it again after the space came back. The runtime owns the retry
            // and its backoff; this thread only has to still be here when it comes.
            if let Ok(mut s) = results.lock() {
                *s = Some(result);
            }
            wake.signal();
            continue;
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        thread::park();
    }
}
/// A sidecar's bytes: its dimensions, then its pixels.
///
/// Its own two numbers rather than a picture format: the pixels are already straight RGBA by the
/// time they get here, and encoding them as a PNG only to decode one at startup would be work
/// done twice for a file nothing outside this shell reads.
fn encode_image(image: &IconPixels) -> Option<Vec<u8>> {
    let width = u32::try_from(image.width).ok()?;
    let height = u32::try_from(image.height).ok()?;
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    // Zero by zero would write a header with no pixels — a file the reader is right to refuse,
    // and therefore one that must never be written in the first place.
    if width == 0
        || height == 0
        || image.pixels.len() != expected
        || expected + IMAGE_HEADER_BYTES > MAXIMUM_IMAGE_BYTES
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(expected + IMAGE_HEADER_BYTES);
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&image.pixels);
    Some(bytes)
}

/// Reads a sidecar back, refusing anything that does not describe itself consistently.
///
/// The file is this shell's own, but it lives on a disk anyone with the account can write to, so
/// its header is checked against its length rather than trusted — the alternative is a shell that
/// crashes at startup because something replaced a cache file.
fn decode_image(bytes: &[u8]) -> Option<IconPixels> {
    if bytes.len() < IMAGE_HEADER_BYTES || bytes.len() > MAXIMUM_IMAGE_BYTES {
        return None;
    }
    let width = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || bytes.len() != expected + IMAGE_HEADER_BYTES {
        return None;
    }
    Some(IconPixels {
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
        pixels: bytes[IMAGE_HEADER_BYTES..].to_vec(),
    })
}

/// Every sidecar currently on disk, by name.
///
/// Reopened through `/proc/self/fd` because a directory is listed by path and this store only
/// ever holds descriptors — which is the whole point: the descriptors were validated once, and
/// naming them this way keeps the listing bound to the same directory rather than to a path that
/// could have been replaced underneath it.
fn stored_image_names(images: &OwnedFd) -> Vec<String> {
    let path = format!("/proc/self/fd/{}", images.as_raw_fd());
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect()
}

fn write_all_and_sync(mut file: File, bytes: &[u8]) -> Result<(), String> {
    file.write_all(bytes)
        .map_err(|error| format!("unable to write stored history: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("unable to sync stored history: {error}"))
}

/// Serializes one record per line. Every text field is escaped so it can contain neither a
/// space nor a newline, which keeps the parser a plain split with no quoting rules.
fn encode(snapshot: &Snapshot) -> Result<String, String> {
    let mut text = String::from(FORMAT_HEADER);
    text.push('\n');
    text.push_str(if snapshot.dnd_enabled {
        "dnd 1\n"
    } else {
        "dnd 0\n"
    });
    for record in retained(&snapshot.records)? {
        text.push_str("record ");
        text.push_str(&record.id.get().to_string());
        text.push(' ');
        text.push_str(urgency_code(record.urgency));
        text.push(' ');
        text.push_str(if record.unread { "1" } else { "0" });
        text.push(' ');
        text.push_str(&record.received_unix.to_string());
        text.push(' ');
        text.push_str(&escape(&record.app_name));
        text.push(' ');
        text.push_str(&escape(&record.app_icon));
        text.push(' ');
        text.push_str(&escape(&record.desktop_entry));
        text.push(' ');
        text.push_str(&escape(&record.summary));
        text.push(' ');
        text.push_str(&escape(&record.body));
        text.push(' ');
        // An empty field is how "no file" is spelled: the column is always there, so the action
        // pairs that follow it always start in the same place.
        text.push_str(&escape(record.file.as_deref().unwrap_or_default()));
        let actions = record.actions.iter().take(MAXIMUM_ACTIONS);
        text.push(' ');
        text.push_str(&actions.len().to_string());
        for action in actions {
            text.push(' ');
            text.push_str(&escape(&action.key));
            text.push(' ');
            text.push_str(&escape(&action.label));
        }
        text.push(' ');
        text.push_str(&record.body_links.len().to_string());
        for link in &record.body_links {
            text.push(' ');
            text.push_str(&link.range.start.to_string());
            text.push(' ');
            text.push_str(&link.range.end.to_string());
            text.push(' ');
            text.push_str(&escape(&link.target));
        }
        text.push('\n');
    }
    Ok(text)
}

#[cfg(test)]
fn encode_legacy(snapshot: &Snapshot, header: &str) -> String {
    let mut text = format!(
        "{header}\n{}",
        if snapshot.dnd_enabled {
            "dnd 1\n"
        } else {
            "dnd 0\n"
        }
    );
    for record in retained(&snapshot.records).expect("legacy fixture records are valid") {
        text.push_str("record ");
        text.push_str(&record.id.get().to_string());
        text.push(' ');
        text.push_str(urgency_code(record.urgency));
        text.push(' ');
        text.push_str(if record.unread { "1" } else { "0" });
        text.push(' ');
        text.push_str(&record.received_unix.to_string());
        for field in [
            record.app_name.as_str(),
            record.app_icon.as_str(),
            record.desktop_entry.as_str(),
            record.summary.as_str(),
            record.body.as_str(),
            record.file.as_deref().unwrap_or_default(),
        ] {
            text.push(' ');
            text.push_str(&escape(field));
        }
        for action in record.actions.iter().take(MAXIMUM_ACTIONS) {
            text.push(' ');
            text.push_str(&escape(&action.key));
            text.push(' ');
            text.push_str(&escape(&action.label));
        }
        text.push('\n');
    }
    text
}

/// Applies both retention bounds. History is newest-first, so keeping a prefix is exactly the
/// deterministic "evict the oldest" rule, and one oversized record cannot starve the newer ones
/// behind it: the scan stops at the first record that does not fit.
fn retained(records: &[HistoryRecord]) -> Result<&[HistoryRecord], String> {
    let mut used = FORMAT_HEADER.len() + "\n".len() + "dnd 0\n".len();
    let mut kept = 0;
    for record in records.iter().take(MAXIMUM_RECORDS) {
        validate_record_links(record)?;
        let line = encoded_record_len(record);
        if used.saturating_add(line) > RETENTION_BYTES {
            break;
        }
        used += line;
        kept += 1;
    }
    Ok(&records[..kept])
}

fn validate_record_links(record: &HistoryRecord) -> Result<(), String> {
    if record.body_links.len() > MAXIMUM_LINKS {
        return Err("notification history record exceeds its link bound".into());
    }
    if record
        .body_links
        .iter()
        .any(|link| !link.is_valid_for(&record.body))
    {
        return Err("notification history record contains an invalid link".into());
    }
    Ok(())
}

/// Measures a record's encoded line without building it, so applying the byte bound costs no
/// allocation. It must stay exactly in step with `encode`.
fn encoded_record_len(record: &HistoryRecord) -> usize {
    let mut length = "record ".len()
        + decimal_len(record.id.get())
        + 1
        + 1
        + 1
        + 1
        + 1
        + record.received_unix.to_string().len()
        + 1
        + escaped_len(&record.app_name)
        + 1
        + escaped_len(&record.app_icon)
        + 1
        + escaped_len(&record.desktop_entry)
        + 1
        + escaped_len(&record.summary)
        + 1
        + escaped_len(&record.body)
        + 1
        + escaped_len(record.file.as_deref().unwrap_or_default())
        + 1
        + decimal_len_usize(record.actions.len().min(MAXIMUM_ACTIONS))
        + 1
        + decimal_len_usize(record.body_links.len())
        + "\n".len();
    for action in record.actions.iter().take(MAXIMUM_ACTIONS) {
        length += 1 + escaped_len(&action.key) + 1 + escaped_len(&action.label);
    }
    for link in &record.body_links {
        length += 1
            + decimal_len_usize(link.range.start)
            + 1
            + decimal_len_usize(link.range.end)
            + 1
            + escaped_len(&link.target);
    }
    length
}

fn decimal_len(value: u32) -> usize {
    value.to_string().len()
}

fn decimal_len_usize(value: usize) -> usize {
    value.to_string().len()
}

fn escaped_len(value: &str) -> usize {
    value
        .chars()
        .map(|character| match character {
            '\\' | ' ' | '\n' | '\r' => 2,
            other => other.len_utf8(),
        })
        .sum()
}

/// Rejects the whole file on any structural problem. Partially trusting a corrupt store would
/// silently resurrect a subset of history with no way to tell which part survived.
fn decode(text: &str) -> Result<Snapshot, String> {
    decode_with(text, FORMAT_HEADER, decode_v6_record)
}

fn decode_with(
    text: &str,
    header: &str,
    decode_record: fn(&str) -> Result<HistoryRecord, String>,
) -> Result<Snapshot, String> {
    let mut lines = text.lines();
    if lines.next() != Some(header) {
        return Err("stored history has an unsupported format".into());
    }
    let dnd_enabled = match lines.next() {
        Some("dnd 0") => false,
        Some("dnd 1") => true,
        _ => return Err("stored history has no do-not-disturb state".into()),
    };
    let mut records = Vec::new();
    for line in lines {
        if records.len() == MAXIMUM_RECORDS {
            return Err("stored history exceeds its record bound".into());
        }
        records.push(decode_record(line)?);
    }
    Ok(Snapshot {
        dnd_enabled,
        records,
    })
}

/// Keeps both legacy formats isolated from the active writer. V4 and v5 share their record shape,
/// but only v4 has untrusted sidecars.
fn decode_for_load(text: &str) -> Result<(Snapshot, Migration), String> {
    match text.lines().next() {
        Some(LEGACY_V4_FORMAT_HEADER) => {
            decode_with(text, LEGACY_V4_FORMAT_HEADER, decode_legacy_record)
                .map(|snapshot| (snapshot, Migration::V4))
        }
        Some(LEGACY_V5_FORMAT_HEADER) => {
            decode_with(text, LEGACY_V5_FORMAT_HEADER, decode_legacy_record)
                .map(|snapshot| (snapshot, Migration::V5))
        }
        _ => decode(text).map(|snapshot| (snapshot, Migration::None)),
    }
}

struct DecodedRecordPrefix {
    image: Option<IconPixels>,
    file: Option<String>,
    id: NotificationId,
    app_name: String,
    app_icon: String,
    desktop_entry: String,
    summary: String,
    body: String,
    urgency: Urgency,
    unread: bool,
    received_unix: u64,
}

fn decode_record_prefix(
    fields: &mut std::str::Split<'_, char>,
) -> Result<DecodedRecordPrefix, String> {
    if fields.next() != Some("record") {
        return Err("stored history has an unknown entry".into());
    }
    let mut next = || fields.next().ok_or("stored history entry is truncated");
    let id = next()?
        .parse::<u32>()
        .ok()
        .and_then(NotificationId::new)
        .ok_or("stored history entry has an invalid identifier")?;
    let urgency = urgency_from_code(next()?)?;
    let unread = match next()? {
        "0" => false,
        "1" => true,
        _ => return Err("stored history entry has an invalid read state".into()),
    };
    let received_unix = next()?
        .parse::<u64>()
        .map_err(|_| "stored history entry has an invalid receipt time")?;
    let app_name = unescape(next()?)?;
    let app_icon = unescape(next()?)?;
    let desktop_entry = unescape(next()?)?;
    let summary = unescape(next()?)?;
    let body = unescape(next()?)?;
    // Re-checked on the way in, not only on the way out. The file it names is a path this shell
    // will hand to an opener, and what is on disk between one run and the next is not something
    // this process wrote.
    let file = unescape(next()?)
        .ok()
        .filter(|path| !path.is_empty() && openable_path(path));
    Ok(DecodedRecordPrefix {
        image: None,
        file,
        id,
        app_name,
        app_icon,
        desktop_entry,
        summary,
        body,
        urgency,
        unread,
        received_unix,
    })
}

fn decode_legacy_record(line: &str) -> Result<HistoryRecord, String> {
    let mut fields = line.split(' ');
    let prefix = decode_record_prefix(&mut fields)?;
    let mut actions = Vec::new();
    while let Some(key) = fields.next() {
        let label = fields
            .next()
            .ok_or("stored history entry has an unpaired action")?;
        if actions.len() == MAXIMUM_ACTIONS {
            return Err("stored history entry exceeds its action bound".into());
        }
        actions.push(NotificationAction {
            key: unescape(key)?,
            label: unescape(label)?,
        });
    }
    Ok(HistoryRecord {
        image: prefix.image,
        file: prefix.file,
        id: prefix.id,
        app_name: prefix.app_name,
        app_icon: prefix.app_icon,
        desktop_entry: prefix.desktop_entry,
        summary: prefix.summary,
        body: prefix.body,
        actions,
        // Legacy records predate durable links. Their text survives and their targets stay empty.
        body_links: Vec::new(),
        urgency: prefix.urgency,
        unread: prefix.unread,
        received_unix: prefix.received_unix,
    })
}

fn decode_v6_record(line: &str) -> Result<HistoryRecord, String> {
    let mut fields = line.split(' ');
    let prefix = decode_record_prefix(&mut fields)?;
    let action_count = decode_count(
        fields
            .next()
            .ok_or("stored history entry has no action count")?,
        MAXIMUM_ACTIONS,
        "action",
    )?;
    let mut actions = Vec::with_capacity(action_count);
    for _ in 0..action_count {
        let key = fields
            .next()
            .ok_or("stored history entry has a truncated action")?;
        let label = fields
            .next()
            .ok_or("stored history entry has an unpaired action")?;
        actions.push(NotificationAction {
            key: unescape(key)?,
            label: unescape(label)?,
        });
    }
    let link_count = decode_count(
        fields
            .next()
            .ok_or("stored history entry has no link count")?,
        MAXIMUM_LINKS,
        "link",
    )?;
    let mut body_links = Vec::with_capacity(link_count);
    for _ in 0..link_count {
        let start = fields
            .next()
            .ok_or("stored history entry has a truncated link")?
            .parse::<usize>()
            .map_err(|_| "stored history entry has an invalid link start")?;
        let end = fields
            .next()
            .ok_or("stored history entry has a truncated link")?
            .parse::<usize>()
            .map_err(|_| "stored history entry has an invalid link end")?;
        let target = unescape(
            fields
                .next()
                .ok_or("stored history entry has a truncated link")?,
        )?;
        let link = BodyLink::new(&prefix.body, start..end, target)
            .ok_or("stored history entry has an invalid link")?;
        body_links.push(link);
    }
    if fields.next().is_some() {
        return Err("stored history entry has trailing fields".into());
    }
    Ok(HistoryRecord {
        image: prefix.image,
        file: prefix.file,
        id: prefix.id,
        app_name: prefix.app_name,
        app_icon: prefix.app_icon,
        desktop_entry: prefix.desktop_entry,
        summary: prefix.summary,
        body: prefix.body,
        actions,
        body_links,
        urgency: prefix.urgency,
        unread: prefix.unread,
        received_unix: prefix.received_unix,
    })
}

fn decode_count(field: &str, maximum: usize, kind: &str) -> Result<usize, String> {
    field
        .parse::<usize>()
        .ok()
        .filter(|&count| count <= maximum)
        .ok_or_else(|| format!("stored history entry has an invalid {kind} count"))
}

const fn urgency_code(urgency: Urgency) -> &'static str {
    match urgency {
        Urgency::Low => "0",
        Urgency::Normal => "1",
        Urgency::Critical => "2",
    }
}

fn urgency_from_code(code: &str) -> Result<Urgency, String> {
    match code {
        "0" => Ok(Urgency::Low),
        "1" => Ok(Urgency::Normal),
        "2" => Ok(Urgency::Critical),
        _ => Err("stored history entry has an invalid urgency".into()),
    }
}

fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            ' ' => escaped.push_str("\\s"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn unescape(value: &str) -> Result<String, String> {
    let mut unescaped = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            unescaped.push(character);
            continue;
        }
        match characters.next() {
            Some('\\') => unescaped.push('\\'),
            Some('s') => unescaped.push(' '),
            Some('n') => unescaped.push('\n'),
            Some('r') => unescaped.push('\r'),
            _ => return Err("stored history entry has an invalid escape".into()),
        }
    }
    Ok(unescaped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::wake::probe::{is_woken, woken_within};
    use std::ffi::{c_int, c_ulong};
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn store_worker_keeps_latest_request_and_flushes_on_shutdown() {
        let entered = Arc::new(std::sync::Barrier::new(2));
        let release = Arc::new(std::sync::Barrier::new(2));
        let saved = Arc::new(Mutex::new(Vec::new()));
        let saver_saved = Arc::clone(&saved);
        let saver_entered = Arc::clone(&entered);
        let saver_release = Arc::clone(&release);
        let mut worker = NotificationStoreWorker::new_with_saver(move |snapshot| {
            let id = snapshot.records[0].id.get();
            saver_saved.lock().unwrap().push(id);
            if id == 1 {
                saver_entered.wait();
                saver_release.wait();
            }
            Ok(snapshot.records.len())
        })
        .expect("test worker starts");
        accept(
            &mut worker,
            1,
            &Snapshot {
                records: vec![record(1, "one", "")],
                ..Snapshot::default()
            },
        );
        entered.wait();
        accept(
            &mut worker,
            2,
            &Snapshot {
                records: vec![record(2, "two", "")],
                ..Snapshot::default()
            },
        );
        accept(
            &mut worker,
            3,
            &Snapshot {
                records: vec![record(3, "three", "")],
                ..Snapshot::default()
            },
        );
        release.wait();
        worker.shutdown();
        assert_eq!(*saved.lock().unwrap(), vec![1, 3]);
    }

    #[test]
    fn store_worker_busy_admission_never_waits() {
        let mut worker =
            NotificationStoreWorker::new_with_saver(|snapshot| Ok(snapshot.records.len())).unwrap();
        let request = Arc::clone(&worker.request);
        let guard = request.lock().unwrap();
        assert_eq!(worker.submit(1, Snapshot::default()), SaveAdmission::Busy);
        drop(guard);
    }

    #[test]
    fn store_worker_failure_is_reported_and_the_worker_stays() {
        // A failed save used to end the worker: the thread left, `drain` marked the worker
        // disabled, and nothing was ever offered again. A disk that filled once was the end of
        // history for the session. Now the failure is reported and the worker is still there for
        // the next request, which is the runtime's to time.
        let calls = Arc::new(Mutex::new(0));
        let saver_calls = Arc::clone(&calls);
        let mut worker = NotificationStoreWorker::new_with_saver(move |_| {
            *saver_calls.lock().unwrap() += 1;
            Err("save failed".to_owned())
        })
        .expect("test worker starts");
        let snapshot = Snapshot {
            records: vec![record(1, "one", "")],
            ..Snapshot::default()
        };

        accept(&mut worker, 1, &snapshot);
        assert!(woken_within(worker.fd(), std::time::Duration::from_secs(2)));
        let first = worker.drain().expect("the failure is reported");
        assert_eq!(first.generation, 1);
        assert_eq!(first.error.as_deref(), Some("save failed"));

        // Still running: the next request is taken and tried, not refused.
        accept(&mut worker, 2, &snapshot);
        assert!(woken_within(worker.fd(), std::time::Duration::from_secs(2)));
        let second = worker.drain().expect("the second failure is reported too");
        assert_eq!(second.generation, 2);
        assert_eq!(*calls.lock().unwrap(), 2);

        // Only shutdown disables it.
        worker.shutdown_with_latest(None);
        assert_eq!(
            worker.submit(3, Snapshot::default()),
            SaveAdmission::Disabled
        );
    }

    /// The half of the contract a returned result cannot show.
    ///
    /// `drain` clears the wake and takes the result in one call, so a test that checks only what
    /// came back passes just as well when the descriptor the loop watches is never touched. A loop
    /// never woken leaves the reading sitting there unread; one never settled spins on a wake that
    /// nothing cleared.
    /// Submits until the worker takes it, which is the contract rather than a workaround.
    ///
    /// `submit` answers `Busy` when the worker thread happens to be holding the request slot, and
    /// it takes that lock every time round its loop — including the pass it makes on startup,
    /// before anything has parked it. The runtime's answer to `Busy` is to come back next cycle.
    /// A test that demanded `Accepted` from a single try was asserting it had won that race, and
    /// under load it lost about a quarter of the time.
    fn accept(worker: &mut NotificationStoreWorker, generation: u64, snapshot: &Snapshot) {
        for _ in 0..10_000 {
            match worker.submit(generation, snapshot.clone()) {
                SaveAdmission::Accepted => return,
                SaveAdmission::Busy => std::thread::yield_now(),
                SaveAdmission::Disabled => {
                    panic!("generation {generation}: the worker is disabled")
                }
            }
        }
        panic!("generation {generation} was never taken");
    }

    #[test]
    fn a_saved_snapshot_wakes_the_loop_and_draining_settles_it() {
        let mut worker =
            NotificationStoreWorker::new_with_saver(|snapshot| Ok(snapshot.records.len()))
                .expect("test worker starts");
        assert!(!is_woken(worker.fd()), "nothing has been saved yet");
        accept(&mut worker, 1, &Snapshot::default());
        assert!(
            woken_within(worker.fd(), std::time::Duration::from_secs(2)),
            "a completed save must wake the loop that polls for it"
        );
        assert_eq!(worker.drain().map(|result| result.generation), Some(1));
        assert!(
            !is_woken(worker.fd()),
            "a drained wake must stop waking the loop"
        );
    }

    #[test]
    fn store_worker_can_cancel_without_joining_the_dispatch_path() {
        let mut worker =
            NotificationStoreWorker::new_with_saver(|snapshot| Ok(snapshot.records.len()))
                .expect("test worker starts");

        worker.cancel_without_join();

        assert!(worker.disabled);
        assert!(
            worker.thread.is_some(),
            "the caller retains custody until completion"
        );
        assert!(worker.stop.load(Ordering::Acquire));
        assert_eq!(
            worker.submit(1, Snapshot::default()),
            SaveAdmission::Disabled
        );
    }

    /// A worker thread the kernel refuses is the constructor's `Err`, never a panic.
    ///
    /// The resident builds this worker on its main thread, at startup and on every rebuild of the
    /// notification service, and keeps history in memory when the constructor answers `Err`.
    /// `thread::spawn` made a refusal a panic instead, with nothing above it to catch one: the
    /// resident exited 101 and the bar, the tray and the lock supervisor went with it. The refusal
    /// is staged in a re-executed copy of this binary, so no limit is ever lowered on the process
    /// running the rest of the suite.
    ///
    /// A host that exempts the suite from the limit — root, or a process holding
    /// `CAP_SYS_RESOURCE` or `CAP_SYS_ADMIN` — refuses nothing, so nothing is tested there, and
    /// that is a failure rather than a pass: set `RHYVEN_STORE_THREAD_REFUSAL_EXEMPT=1` (see
    /// [`THREAD_REFUSAL_EXEMPT`]) to accept it on such a host. An architecture this suite has no
    /// RLIMIT_NPROC number for is known when the test is built, and is ignored there instead.
    #[test]
    #[cfg_attr(
        not(any(target_arch = "x86_64", target_arch = "aarch64")),
        ignore = "no RLIMIT_NPROC number for this architecture"
    )]
    fn a_refused_worker_thread_is_an_error_rather_than_a_panic() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "platform::notification_store::tests::thread_refusal_fixture",
                "--nocapture",
            ])
            .env(THREAD_REFUSAL_FIXTURE, "1");
        // Stderr is where the fixture reports, and where a panic in it says what went wrong.
        let output = crate::platform::process::Helpers::default()
            .stderr_until(
                command,
                std::time::Instant::now() + std::time::Duration::from_secs(30),
                64 * 1024,
            )
            .unwrap()
            .expect("the thread refusal fixture did not exit");
        let report = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "the thread refusal fixture failed with {}:\n{report}",
            output.status
        );
        if let Some(skip) = report
            .lines()
            .find(|line| line.starts_with(THREAD_REFUSAL_SKIPPED))
        {
            // Not a pass: nothing was refused, so nothing was tested. Only a host that said so
            // up front may take it as one.
            assert!(
                std::env::var_os(THREAD_REFUSAL_EXEMPT).is_some(),
                "{skip}; nothing was refused, so nothing was tested — \
                 set {THREAD_REFUSAL_EXEMPT}=1 to accept that on a host exempt from RLIMIT_NPROC"
            );
            eprintln!("{skip} ({THREAD_REFUSAL_EXEMPT} is set)");
            return;
        }
        assert!(
            report.contains(THREAD_REFUSAL_ASSERTED),
            "the thread refusal fixture never reached its assertion:\n{report}"
        );
    }

    /// The child half of `a_refused_worker_thread_is_an_error_rather_than_a_panic`, inert unless
    /// that test started it: its process may create no thread while the constructor runs.
    #[test]
    fn thread_refusal_fixture() {
        if std::env::var_os(THREAD_REFUSAL_FIXTURE).is_none() {
            return;
        }
        let Some(resource) = RLIMIT_NPROC else {
            eprintln!("{THREAD_REFUSAL_SKIPPED}: no RLIMIT_NPROC number for this architecture");
            return;
        };
        let _refusal = ThreadRefusal::lower(resource);
        // Root, CAP_SYS_RESOURCE and CAP_SYS_ADMIN are exempt from the limit. Where nothing is
        // refused there is nothing to observe, and saying so is not the same as passing.
        if let Ok(probe) = std::thread::Builder::new().spawn(|| {}) {
            let _ = probe.join();
            eprintln!("{THREAD_REFUSAL_SKIPPED}: this process may create threads past its limit");
            return;
        }
        let before = open_descriptors();
        let error = NotificationStoreWorker::new_with_saver(|snapshot| Ok(snapshot.records.len()))
            .expect_err("a refused worker thread is reported, not assumed");
        assert!(
            error.starts_with("unable to start notification store worker"),
            "{error}"
        );
        assert_eq!(
            open_descriptors(),
            before,
            "nothing the constructor opened may outlive the thread it could not start"
        );
        eprintln!("{THREAD_REFUSAL_ASSERTED}");
    }

    const THREAD_REFUSAL_FIXTURE: &str = "RHYVEN_STORE_THREAD_REFUSAL_FIXTURE";
    const THREAD_REFUSAL_ASSERTED: &str = "thread refusal fixture: the constructor returned Err";
    const THREAD_REFUSAL_SKIPPED: &str = "thread refusal fixture skipped";
    /// Set by whoever runs the suite on a host exempt from RLIMIT_NPROC, to accept that the
    /// thread refusal could not be staged there. Read by the parent test only.
    const THREAD_REFUSAL_EXEMPT: &str = "RHYVEN_STORE_THREAD_REFUSAL_EXEMPT";

    /// `<asm-generic/resource.h>` numbers RLIMIT_NPROC 6, and x86_64 and aarch64 both use it.
    /// Architectures that number their limits otherwise get no number: the test that stages the
    /// refusal is ignored there, and the fixture reports a skip if it is run anyway.
    const RLIMIT_NPROC: Option<c_int> =
        if cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
            Some(6)
        } else {
            None
        };

    #[repr(C)]
    struct Rlimit {
        current: c_ulong,
        maximum: c_ulong,
    }

    unsafe extern "C" {
        fn getrlimit(resource: c_int, limit: *mut Rlimit) -> c_int;
        fn setrlimit(resource: c_int, limit: *const Rlimit) -> c_int;
    }

    /// This process's soft RLIMIT_NPROC held at zero, put back when dropped. The limit counts
    /// threads as well as processes, so the kernel refuses every thread this process asks for.
    struct ThreadRefusal {
        resource: c_int,
        previous: Rlimit,
    }

    impl ThreadRefusal {
        fn lower(resource: c_int) -> Self {
            let mut previous = Rlimit {
                current: 0,
                maximum: 0,
            };
            // SAFETY: `previous` is a live, writable `struct rlimit` for the whole call.
            let read = unsafe { getrlimit(resource, &mut previous) };
            assert_eq!(read, 0, "getrlimit: {}", std::io::Error::last_os_error());
            let refusing = Rlimit {
                current: 0,
                maximum: previous.maximum,
            };
            // SAFETY: `refusing` is a live `struct rlimit`. Lowering the soft limit alone needs no
            // privilege and leaves the hard limit where it was.
            let lowered = unsafe { setrlimit(resource, &refusing) };
            assert_eq!(lowered, 0, "setrlimit: {}", std::io::Error::last_os_error());
            Self { resource, previous }
        }
    }

    impl Drop for ThreadRefusal {
        fn drop(&mut self) {
            // SAFETY: `previous` is the `struct rlimit` getrlimit filled in. Its hard limit is
            // still the one in force, so restoring the soft limit under it needs no privilege.
            let _ = unsafe { setrlimit(self.resource, &self.previous) };
        }
    }

    /// How many descriptors this process holds, the directory stream listing them included.
    fn open_descriptors() -> usize {
        fs::read_dir("/proc/self/fd")
            .expect("this process's descriptor table")
            .count()
    }

    fn temporary_root(label: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rhyven-store-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test root should be created");
        root
    }

    fn explicit(path: &std::path::Path) -> StateRoot {
        StateRoot::Explicit(path.to_str().expect("utf-8 test path").to_owned())
    }

    fn record(id: u32, summary: &str, body: &str) -> HistoryRecord {
        HistoryRecord {
            image: None,
            id: NotificationId::new(id).expect("nonzero identifier"),
            app_name: "notify-send".to_owned(),
            app_icon: "dialog-information".to_owned(),
            desktop_entry: "notify-send".to_owned(),
            summary: summary.to_owned(),
            body: body.to_owned(),
            actions: Vec::new(),
            body_links: Vec::new(),
            urgency: Urgency::Normal,
            unread: true,
            received_unix: 1_700_000_000 + u64::from(id),
            file: None,
        }
    }

    #[test]
    fn a_snapshot_survives_a_round_trip_with_hostile_text() {
        let mut awkward = record(7, "line\nbreak", "tabs\tand  spaces \\ backslash\r");
        awkward.urgency = Urgency::Critical;
        awkward.unread = false;
        // A capture's directory is the user's, so its name is text nobody promised anything
        // about — spaces and all — and it has to come back as the same path it went in as.
        awkward.file = Some("/home/someone/Pictures/a capture \\ 2.png".to_owned());
        awkward.actions = vec![
            NotificationAction {
                key: "open url".into(),
                label: "Open\nnow".into(),
            },
            NotificationAction {
                key: String::new(),
                label: String::new(),
            },
        ];
        let snapshot = Snapshot {
            dnd_enabled: true,
            records: vec![awkward, record(1, "plain", "body")],
        };

        let encoded = encode(&snapshot).expect("valid snapshot encodes");

        // Escaping must keep every record on exactly one line: header, dnd, two records.
        assert_eq!(encoded.lines().count(), 4);
        assert_eq!(decode(&encoded), Ok(snapshot));
    }

    #[test]
    fn v6_round_trips_exact_links_and_their_click_ranges() {
        let mut linked = record(8, "links", "prefix linked suffix");
        linked.body_links = vec![
            BodyLink::new(
                &linked.body,
                7..13,
                "https://example.com/a b".replace(' ', "%20"),
            )
            .expect("valid HTTPS link"),
            BodyLink::new(&linked.body, 14..20, "mailto:user@example.com".into())
                .expect("valid mail link"),
        ];
        let snapshot = Snapshot {
            dnd_enabled: false,
            records: vec![linked],
        };

        let encoded = encode(&snapshot).expect("linked snapshot encodes");
        let restored = decode(&encoded).expect("linked snapshot decodes");

        assert_eq!(restored, snapshot);
        assert_eq!(
            &restored.records[0].body[restored.records[0].body_links[0].range.clone()],
            "linked"
        );
        assert_eq!(
            &restored.records[0].body[restored.records[0].body_links[1].range.clone()],
            "suffix"
        );
    }

    #[test]
    fn v6_rejects_unsafe_malformed_and_non_boundary_links() {
        for link_fields in [
            "1 0 0 https://example.com",
            "1 1 2 https://example.com",
            "1 0 99 https://example.com",
            "1 0 2 file:///tmp/local",
            "1 0 2 https://exa\\smple.com",
        ] {
            let text = format!(
                "{FORMAT_HEADER}\ndnd 0\nrecord 3 1 1 1700000000 app icon entry summary élink  0 {link_fields}\n"
            );
            assert!(decode(&text).is_err(), "accepted {link_fields}");
        }

        let mut invalid = record(4, "invalid", "body");
        invalid.body_links.push(BodyLink {
            range: 0..99,
            target: "https://example.com".into(),
        });
        assert!(
            encode(&Snapshot {
                dnd_enabled: false,
                records: vec![invalid],
            })
            .is_err()
        );
    }

    #[test]
    fn a_stored_path_that_is_not_one_this_shell_would_open_never_comes_back() {
        // Re-checked on the way in, not only on the way out. What is on disk between one run and
        // the next is not something this process wrote, and the value becomes a button that
        // hands a path to an opener.
        let valid = encode(&Snapshot {
            dnd_enabled: false,
            records: Vec::new(),
        })
        .expect("empty snapshot encodes");
        for path in ["relative/one.png", "file:///etc/passwd", "~/one.png"] {
            let line = format!("{valid}record 3 1 1 1700000000 app icon entry s b {path} 0 0\n");
            let restored = decode(&line).expect("the record itself is well formed");
            assert_eq!(restored.records[0].file, None, "{path} came back");
        }
        // And one that is stays.
        let line = format!("{valid}record 3 1 1 1700000000 app icon entry s b /tmp/one.png 0 0\n");
        assert_eq!(
            decode(&line).expect("well formed").records[0]
                .file
                .as_deref(),
            Some("/tmp/one.png")
        );
    }

    #[test]
    fn an_empty_history_round_trips_and_keeps_its_dnd_state() {
        for dnd_enabled in [false, true] {
            let snapshot = Snapshot {
                dnd_enabled,
                records: Vec::new(),
            };
            assert_eq!(
                decode(&encode(&snapshot).expect("snapshot encodes")),
                Ok(snapshot)
            );
        }
    }

    #[test]
    fn a_corrupt_store_is_rejected_whole_rather_than_partially_trusted() {
        let valid = encode(&Snapshot {
            dnd_enabled: false,
            records: vec![record(1, "kept", "body")],
        })
        .expect("valid snapshot encodes");

        assert!(decode("").is_err());
        // Neither an older nor a newer format is half-trusted: only this exact one is read.
        assert!(decode("rhyven-notifications v3\ndnd 0\n").is_err());
        assert!(decode("rhyven-notifications v7\ndnd 0\n").is_err());
        assert!(decode("rhyven-notifications v5\n").is_err());
        assert!(decode("rhyven-notifications v5\ndnd maybe\n").is_err());
        // One bad entry invalidates the file: a partial restore would silently lose records
        // with no way to tell which ones.
        assert!(
            decode(&format!(
                "{valid}record 0 1 1 1700000000 app icon entry zero body\n"
            ))
            .is_err()
        );
        assert!(
            decode(&format!(
                "{valid}record 2 9 1 1700000000 app icon entry bad urgency\n"
            ))
            .is_err()
        );
        assert!(
            decode(&format!(
                "{valid}record 2 1 2 1700000000 app icon entry bad read\n"
            ))
            .is_err()
        );
        assert!(decode(&format!("{valid}record 2 1 1 1700000000\n")).is_err());
        assert!(
            decode(&format!(
                "{valid}record 2 1 1 1700000000 app icon entry s b file key\n"
            ))
            .is_err()
        );
        assert!(
            decode(&format!(
                "{valid}note 2 1 1 1700000000 app icon entry s b\n"
            ))
            .is_err()
        );
        assert!(
            decode(&format!(
                "{valid}record 2 1 1 1700000000 app icon entry bad\\x b\n"
            ))
            .is_err()
        );
    }

    #[test]
    fn the_measured_line_length_matches_what_encode_writes() {
        let mut awkward = record(4_294_967_295, "a b\nc\\d\r", "body with  spaces");
        awkward.urgency = Urgency::Critical;
        awkward.unread = false;
        awkward.actions = vec![
            NotificationAction {
                key: "k\\1".into(),
                label: "L one".into(),
            },
            NotificationAction {
                key: "ñ".into(),
                label: String::new(),
            },
        ];
        awkward.body_links = vec![
            BodyLink::new(
                &awkward.body,
                0..4,
                "https://example.com/a path".replace(' ', "%20"),
            )
            .expect("valid link"),
        ];

        for sample in [record(1, "", ""), record(42, "plain", "body"), awkward] {
            let encoded = encode(&Snapshot {
                dnd_enabled: false,
                records: vec![sample.clone()],
            })
            .expect("sample encodes");
            let line = encoded
                .strip_prefix(&format!("{FORMAT_HEADER}\ndnd 0\n"))
                .expect("the header is written first");

            // The byte bound is only trustworthy if the measurement is exact.
            assert_eq!(encoded_record_len(&sample), line.len());
        }
    }

    #[test]
    fn the_byte_budget_evicts_the_oldest_records_first() {
        // One record per 1 KiB of summary, so a handful of them exhaust a tiny budget.
        let bulky: Vec<_> = (1..=40_u32)
            .rev()
            .map(|id| record(id, &"x".repeat(1024), "body"))
            .collect();
        let newest = bulky[0].id;
        let oldest = bulky[bulky.len() - 1].id;

        let kept = retained(&bulky).expect("records are valid");

        assert_eq!(kept.len(), bulky.len());
        assert_eq!(kept[0].id, newest);
        assert_eq!(kept[kept.len() - 1].id, oldest);
    }

    #[test]
    fn a_snapshot_never_encodes_past_its_retention_budget() {
        let huge = "x".repeat(RETENTION_BYTES / 4);
        let records: Vec<_> = (1..=8_u32)
            .rev()
            .map(|id| record(id, &huge, &huge))
            .collect();
        let newest = records[0].id;

        let kept = retained(&records).expect("records are valid");
        let encoded = encode(&Snapshot {
            dnd_enabled: false,
            records: records.clone(),
        })
        .expect("snapshot encodes");

        assert!(kept.len() < records.len());
        assert_eq!(kept[0].id, newest);
        assert!(encoded.len() <= RETENTION_BYTES);
        // What the store writes is exactly what it reports keeping.
        assert_eq!(encoded.lines().count(), kept.len() + 2);
    }

    #[test]
    fn link_heavy_history_stays_inside_the_64_mib_retention_budget() {
        let target = format!("https://{}", "x".repeat(2 * 1024 - "https://".len()));
        let mut records: Vec<_> = (1..=300_u32)
            .rev()
            .map(|id| record(id, "summary", &format!("a{}", "b".repeat(200_000))))
            .collect();
        for record in &mut records {
            record.body_links = (0..MAXIMUM_LINKS)
                .map(|_| BodyLink::new(&record.body, 0..1, target.clone()).expect("bounded link"))
                .collect();
        }

        let kept = retained(&records).expect("link-heavy records are valid");
        let encoded = encode(&Snapshot {
            dnd_enabled: false,
            records: records.clone(),
        })
        .expect("link-heavy snapshot encodes");

        assert!(kept.len() < records.len());
        assert!(encoded.len() <= RETENTION_BYTES);
        assert_eq!(encoded.lines().count(), kept.len() + 2);
        let measured = FORMAT_HEADER.len()
            + 1
            + "dnd 0\n".len()
            + kept.iter().map(encoded_record_len).sum::<usize>();
        assert_eq!(encoded.len(), measured);
    }

    #[test]
    fn the_record_bound_is_enforced_on_both_sides() {
        let snapshot = Snapshot {
            dnd_enabled: false,
            records: (1..=MAXIMUM_RECORDS as u32 + 10)
                .map(|id| record(id, "summary", "body"))
                .collect(),
        };

        let encoded = encode(&snapshot).expect("snapshot encodes");

        assert_eq!(encoded.lines().count(), MAXIMUM_RECORDS + 2);
        assert_eq!(
            decode(&encoded)
                .expect("a bounded file decodes")
                .records
                .len(),
            MAXIMUM_RECORDS
        );
        let overflowing =
            format!("{encoded}record 9999 1 1 1700000000 app icon entry extra body 0 0\n");
        assert!(decode(&overflowing).is_err());
    }

    #[test]
    fn saving_replaces_the_previous_snapshot_and_leaves_no_temporary() {
        let root = temporary_root("save");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let directory = root.join(APPLICATION_DIRECTORY).join(STORE_DIRECTORY);

        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![record(1, "first", "body")],
            })
            .expect("the first save succeeds");
        let replacement = Snapshot {
            dnd_enabled: true,
            records: vec![record(2, "second", "body")],
        };
        assert_eq!(
            store.save(&replacement).expect("the second save succeeds"),
            1
        );

        assert_eq!(store.load().expect("the store reloads"), replacement);
        assert!(!directory.join(HISTORY_TEMPORARY).exists());
        let mode = fs::metadata(directory.join(HISTORY_NAME))
            .expect("the stored file exists")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_leftover_temporary_never_blocks_the_next_save() {
        let root = temporary_root("leftover");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let directory = root.join(APPLICATION_DIRECTORY).join(STORE_DIRECTORY);
        fs::write(directory.join(HISTORY_TEMPORARY), b"interrupted save")
            .expect("a leftover temporary should exist");

        let snapshot = Snapshot {
            dnd_enabled: false,
            records: vec![record(3, "after", "crash")],
        };
        assert_eq!(store.save(&snapshot).expect("the save recovers"), 1);

        assert_eq!(store.load().expect("the store reloads"), snapshot);
        assert!(!directory.join(HISTORY_TEMPORARY).exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_store_reads_as_an_empty_history() {
        let root = temporary_root("missing");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");

        assert_eq!(
            store.load().expect("a missing file is not an error"),
            Snapshot::default()
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_world_readable_stored_file_is_refused() {
        let root = temporary_root("exposed");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        store.save(&Snapshot::default()).expect("the save succeeds");
        let stored = root
            .join(APPLICATION_DIRECTORY)
            .join(STORE_DIRECTORY)
            .join(HISTORY_NAME);
        fs::set_permissions(&stored, fs::Permissions::from_mode(0o644))
            .expect("the stored file should be relaxed");

        let error = store.load().expect_err("an exposed file is unusable");

        assert!(error.contains("unable to open stored history"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_oversized_store_is_refused_without_being_parsed() {
        let root = temporary_root("oversized");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let stored = root
            .join(APPLICATION_DIRECTORY)
            .join(STORE_DIRECTORY)
            .join(HISTORY_NAME);
        fs::write(&stored, vec![b'x'; RETENTION_BYTES + 1])
            .expect("an oversized file should be written");
        fs::set_permissions(&stored, fs::Permissions::from_mode(0o600))
            .expect("the stored file should stay private");

        let error = store.load().expect_err("an oversized file is unusable");

        assert!(error.contains("size bound"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_store_creates_private_directories_under_a_shared_state_home() {
        let root = temporary_root("shared");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755))
            .expect("a shared state home should be group readable");

        StoreRoot::open_at(explicit(&root)).expect("a shared state home is usable");

        let application = root.join(APPLICATION_DIRECTORY);
        let directory = application.join(STORE_DIRECTORY);
        for created in [&application, &directory] {
            let metadata = fs::metadata(created).expect("the directory should exist");
            assert!(metadata.is_dir());
            assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_home_fallback_creates_its_missing_state_directories() {
        let home = temporary_root("home");

        StoreRoot::open_at(StateRoot::HomeRelative(
            home.to_str().expect("utf-8 test path").to_owned(),
        ))
        .expect("the fallback root is usable");

        let state = home.join(".local").join("state");
        assert!(
            state
                .join(APPLICATION_DIRECTORY)
                .join(STORE_DIRECTORY)
                .is_dir()
        );

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_world_accessible_rhyven_directory_disables_storage() {
        let root = temporary_root("relaxed");
        let application = root.join(APPLICATION_DIRECTORY);
        fs::create_dir(&application).expect("the application directory should be created");
        fs::set_permissions(&application, fs::Permissions::from_mode(0o777))
            .expect("the application directory should be relaxed");

        let error =
            StoreRoot::open_at(explicit(&root)).expect_err("a world-accessible root is unusable");

        assert!(error.contains("0700"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_symlinked_state_home_is_refused() {
        let root = temporary_root("symlink");
        let real = root.join("real");
        let link = root.join("link");
        fs::create_dir(&real).expect("the real directory should be created");
        std::os::unix::fs::symlink(&real, &link).expect("the symlink should be created");

        let error = StoreRoot::open_at(explicit(&link)).expect_err("a symlinked root is unusable");

        assert!(error.contains("XDG_STATE_HOME"));
        assert!(!real.join(APPLICATION_DIRECTORY).exists());
        let _ = fs::remove_dir_all(&root);
    }

    fn with_image(mut record: HistoryRecord, edge: i32) -> HistoryRecord {
        record.image = Some(IconPixels {
            width: edge,
            height: edge,
            pixels: vec![7; (edge * edge * 4) as usize],
        });
        record
    }

    #[test]
    fn a_picture_survives_being_written_and_read_back() {
        // The whole point of the sidecar: a notification restored after a restart keeps the face
        // it arrived with rather than falling back to its application's icon.
        let root = temporary_root("image-round-trip");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let snapshot = Snapshot {
            dnd_enabled: false,
            records: vec![with_image(record(1, "summary", "body"), 2)],
        };

        store.save(&snapshot).expect("the snapshot saves");
        let restored = store.load().expect("the snapshot loads");

        assert_eq!(restored.records.len(), 1);
        assert_eq!(restored.records[0].image, snapshot.records[0].image);
    }

    #[test]
    fn a_record_with_no_picture_restores_without_one() {
        let root = temporary_root("image-absent");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let snapshot = Snapshot {
            dnd_enabled: false,
            records: vec![record(1, "summary", "body")],
        };

        store.save(&snapshot).expect("the snapshot saves");

        assert!(
            store.load().expect("the snapshot loads").records[0]
                .image
                .is_none()
        );
    }

    #[test]
    fn replacing_an_image_with_the_same_id_without_one_cannot_restore_old_pixels() {
        let root = temporary_root("image-id-reuse");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![with_image(record(1, "first", "body"), 2)],
            })
            .expect("the image snapshot saves");

        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![record(1, "unrelated", "body")],
            })
            .expect("the replacement snapshot saves");

        let restored = store.load().expect("the replacement snapshot loads");
        assert_eq!(restored.records[0].summary, "unrelated");
        assert!(restored.records[0].image.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sidecar_removal_failure_keeps_the_previous_history_authoritative() {
        let root = temporary_root("image-invalidation-removal-failure");
        let mut store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let previous_snapshot = Snapshot {
            dnd_enabled: false,
            records: vec![with_image(record(1, "previous", "body"), 2)],
        };
        store
            .save(&previous_snapshot)
            .expect("the previous snapshot saves");
        let history = root.join("rhyven/notifications/history");
        let previous = encode_legacy(&previous_snapshot, LEGACY_V4_FORMAT_HEADER);
        fs::write(&history, &previous).expect("the legacy history is installed");
        store.images = File::open(&history)
            .expect("the history descriptor opens")
            .into();

        let error = store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![record(1, "replacement", "body")],
            })
            .expect_err("an invalidation failure rejects the replacement");

        assert!(error.contains("unable to invalidate notification image"));
        assert_eq!(
            fs::read_to_string(&history).expect("the previous history remains readable"),
            previous
        );
        drop(store);

        let retry = StoreRoot::open_at(explicit(&root)).expect("the store reopens");
        let restored = retry.load().expect("the legacy migration retries");
        assert_eq!(restored.records[0].summary, "previous");
        assert!(restored.records[0].image.is_none());
        assert_eq!(
            fs::read_to_string(&history)
                .expect("the migrated history is readable")
                .lines()
                .next(),
            Some(FORMAT_HEADER)
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sidecar_directory_sync_failure_keeps_the_previous_history_authoritative() {
        let root = temporary_root("image-invalidation-sync-failure");
        let mut store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![record(1, "previous", "body")],
            })
            .expect("the previous snapshot saves");
        let history = root.join("rhyven/notifications/history");
        let previous = fs::read_to_string(&history).expect("the previous history is readable");
        store.images = File::open("/dev/null")
            .expect("the test failure descriptor opens")
            .into();

        let error = store
            .save(&Snapshot {
                dnd_enabled: true,
                records: Vec::new(),
            })
            .expect_err("an invalidation sync failure rejects the replacement");

        assert!(error.contains("unable to sync notification image invalidation"));
        assert_eq!(
            fs::read_to_string(&history).expect("the previous history remains readable"),
            previous
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn v4_migration_discards_unproven_sidecars_and_rewrites_the_store_once() {
        let root = temporary_root("image-v4-migration");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let snapshot = Snapshot {
            dnd_enabled: false,
            records: vec![with_image(record(7, "legacy", "body"), 2)],
        };
        store.save(&snapshot).expect("the current snapshot saves");
        let history = root.join("rhyven/notifications/history");
        let legacy = encode_legacy(&snapshot, LEGACY_V4_FORMAT_HEADER);
        fs::write(&history, legacy).expect("the legacy header is installed");

        let restored = store.load().expect("the legacy snapshot migrates");

        assert_eq!(restored.records[0].summary, "legacy");
        assert!(restored.records[0].image.is_none());
        assert!(!root.join("rhyven/notifications/images/7").exists());
        assert_eq!(
            fs::read_to_string(&history)
                .expect("the migrated history is readable")
                .lines()
                .next(),
            Some(FORMAT_HEADER)
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn v5_migration_preserves_records_actions_and_image_sidecars() {
        let root = temporary_root("image-v5-migration");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let mut legacy_record = with_image(record(9, "legacy v5", "body"), 2);
        legacy_record.file = Some("/tmp/capture.png".into());
        legacy_record.actions = vec![NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        }];
        let snapshot = Snapshot {
            dnd_enabled: true,
            records: vec![legacy_record],
        };
        store.save(&snapshot).expect("the current snapshot saves");
        let history = root.join("rhyven/notifications/history");
        fs::write(&history, encode_legacy(&snapshot, LEGACY_V5_FORMAT_HEADER))
            .expect("the v5 history is installed");

        let restored = store.load().expect("the v5 snapshot migrates");

        assert_eq!(restored, snapshot);
        assert!(restored.records[0].body_links.is_empty());
        assert!(root.join("rhyven/notifications/images/9").exists());
        assert_eq!(
            fs::read_to_string(&history)
                .expect("the migrated history is readable")
                .lines()
                .next(),
            Some(FORMAT_HEADER)
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// A file's exact identity on disk. A sidecar that was unlinked and written back comes back
    /// under a new inode with a new change time, so an unchanged pair proves nothing touched it.
    fn identity(path: &std::path::Path) -> (u64, i64, i64) {
        let metadata = fs::metadata(path).expect("the sidecar exists");
        (metadata.ino(), metadata.ctime(), metadata.ctime_nsec())
    }

    fn set_mode(path: &std::path::Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .expect("the test mode should be set");
    }

    fn three_pictures() -> Snapshot {
        Snapshot {
            dnd_enabled: false,
            records: vec![
                with_image(record(1, "one", "body"), 2),
                with_image(record(2, "two", "body"), 2),
                with_image(record(3, "three", "body"), 2),
            ],
        }
    }

    #[test]
    fn an_unchanged_record_keeps_the_sidecar_file_it_already_had() {
        // The defect this closes: every save unlinked and rewrote every retained picture, which
        // measured 160 MiB/s of writes for a set of files that had not changed in hours.
        let root = temporary_root("image-unchanged-identity");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let snapshot = three_pictures();
        store.save(&snapshot).expect("the first snapshot saves");
        let images = root.join("rhyven/notifications/images");
        let before: Vec<_> = ["1", "2", "3"]
            .into_iter()
            .map(|name| identity(&images.join(name)))
            .collect();

        store.save(&snapshot).expect("the identical snapshot saves");

        let after: Vec<_> = ["1", "2", "3"]
            .into_iter()
            .map(|name| identity(&images.join(name)))
            .collect();
        assert_eq!(before, after);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_sidecar_no_record_claims_is_swept_up_while_the_retained_ones_are_left_alone() {
        // The walk exists because a shell that died between two saves leaks a file per picture it
        // never got to clean up, and nothing in the history points at those any more. It answers
        // by name against the records kept, so it is worth proving it still sweeps the ones nobody
        // claims and still spares the ones somebody does -- the two halves are one comparison, and
        // a lookup that answered wrongly in either direction would either hoard every dead file
        // forever or delete the pictures of live records.
        let root = temporary_root("image-sweeps-the-unclaimed");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let snapshot = three_pictures();
        store.save(&snapshot).expect("the first snapshot saves");
        let images = root.join("rhyven/notifications/images");
        // What a crash leaves behind: a picture under an ID the history no longer names, and a
        // temporary from a write that never reached its rename.
        fs::write(images.join("9001"), b"orphaned").expect("the leaked sidecar is written");
        fs::write(images.join("2.new"), b"interrupted").expect("the temporary is written");
        let before: Vec<_> = ["1", "2", "3"]
            .into_iter()
            .map(|name| identity(&images.join(name)))
            .collect();

        store.save(&snapshot).expect("the identical snapshot saves");

        assert!(!images.join("9001").exists(), "the unclaimed file is gone");
        assert!(!images.join("2.new").exists(), "so is the temporary");
        // And sweeping them cost the claimed ones nothing: an unchanged record is still neither
        // unlinked nor rewritten, which is the whole point of that save being cheap.
        let after: Vec<_> = ["1", "2", "3"]
            .into_iter()
            .map(|name| identity(&images.join(name)))
            .collect();
        assert_eq!(before, after);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unchanged_save_issues_no_write_and_no_unlink_at_all() {
        // Pins the volume rather than the behaviour: a directory the kernel will not let anything
        // be created in, removed from, or renamed inside. A save that succeeds through that
        // performed exactly zero of those operations.
        let root = temporary_root("image-unchanged-readonly");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let snapshot = three_pictures();
        store.save(&snapshot).expect("the first snapshot saves");
        let images = root.join("rhyven/notifications/images");
        let before: Vec<_> = ["1", "2", "3"]
            .into_iter()
            .map(|name| identity(&images.join(name)))
            .collect();
        set_mode(&images, 0o500);

        let persisted = store
            .save(&snapshot)
            .expect("an unchanged save needs nothing the directory forbids");

        assert_eq!(persisted, 3);
        set_mode(&images, 0o700);
        let after: Vec<_> = ["1", "2", "3"]
            .into_iter()
            .map(|name| identity(&images.join(name)))
            .collect();
        assert_eq!(before, after);
        assert_eq!(
            store.load().expect("the snapshot loads").records,
            snapshot.records
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unchanged_save_plans_no_invalidation_so_the_directory_is_never_emptied() {
        // The window this closes: invalidating every retained ID before publishing the history
        // left the images directory holding nothing at all part-way through every save, and a
        // restart in there came back with a notification center full of missing pictures.
        let root = temporary_root("image-no-empty-window");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let snapshot = three_pictures();
        store.save(&snapshot).expect("the first snapshot saves");

        let plans = store.plan_images(retained(&snapshot.records).expect("records are valid"));

        // No plan asks for an unlink, so the save issues none, so there is no moment during it
        // at which the directory is any emptier than it was before.
        assert_eq!(plans.len(), 3);
        assert!(plans.iter().all(|plan| !plan.invalidate));
        assert!(plans.iter().all(|plan| plan.write.is_none()));
        store.save(&snapshot).expect("the identical snapshot saves");
        assert_eq!(
            fs::read_dir(root.join("rhyven/notifications/images"))
                .expect("the directory exists")
                .count(),
            3
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_changed_picture_is_gone_before_the_history_that_names_it_is_published() {
        // Sealing the store directory makes the history temporary impossible to create, which
        // stops the save at exactly the point the guarantee is about: whatever the sidecar holds
        // here is what a crash between invalidation and publication would leave behind.
        let root = temporary_root("image-changed-ordering");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![with_image(record(1, "first", "body"), 2)],
            })
            .expect("the first snapshot saves");
        let directory = root.join("rhyven/notifications");
        let sidecar = directory.join("images/1");
        let replacement = Snapshot {
            dnd_enabled: false,
            records: vec![with_image(record(1, "second", "body"), 4)],
        };
        set_mode(&directory, 0o500);

        let error = store
            .save(&replacement)
            .expect_err("the history temporary cannot be created");

        assert!(error.contains("unable to create the history temporary"));
        assert!(!sidecar.exists(), "the old pixels are already gone");
        set_mode(&directory, 0o700);
        store.save(&replacement).expect("the retry saves");
        let restored = store.load().expect("the replacement loads");
        assert_eq!(restored.records[0].summary, "second");
        assert_eq!(restored.records[0].image, replacement.records[0].image);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_record_that_loses_its_picture_loses_the_sidecar_before_publication() {
        let root = temporary_root("image-lost-ordering");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![with_image(record(1, "first", "body"), 2)],
            })
            .expect("the first snapshot saves");
        let directory = root.join("rhyven/notifications");
        let sidecar = directory.join("images/1");
        set_mode(&directory, 0o500);

        let error = store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![record(1, "unrelated", "body")],
            })
            .expect_err("the history temporary cannot be created");

        assert!(error.contains("unable to create the history temporary"));
        assert!(!sidecar.exists(), "the old pixels are already gone");
        set_mode(&directory, 0o700);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_restarted_store_rewrites_nothing_on_its_first_save() {
        // A fresh StoreRoot knows nothing about the directory it just opened. What keeps its
        // first save from invalidating everything is that `load` already read every sidecar to
        // attach the pictures, and recorded what it saw on the way past.
        let root = temporary_root("image-restart");
        let first = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        first.save(&three_pictures()).expect("the snapshot saves");
        drop(first);
        let images = root.join("rhyven/notifications/images");
        let before: Vec<_> = ["1", "2", "3"]
            .into_iter()
            .map(|name| identity(&images.join(name)))
            .collect();

        let restarted = StoreRoot::open_at(explicit(&root)).expect("the store reopens");
        let restored = restarted.load().expect("the snapshot loads");
        let plans = restarted.plan_images(retained(&restored.records).expect("records are valid"));
        restarted.save(&restored).expect("the first save succeeds");

        assert!(plans.iter().all(|plan| !plan.invalidate));
        assert!(plans.iter().all(|plan| plan.write.is_none()));
        let after: Vec<_> = ["1", "2", "3"]
            .into_iter()
            .map(|name| identity(&images.join(name)))
            .collect();
        assert_eq!(before, after);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_sidecar_write_that_failed_is_written_again_rather_than_believed() {
        // A picture is a decoration and never fails a save, so the only thing that keeps a failed
        // write from becoming permanent is refusing to record it as done.
        let root = temporary_root("image-write-failure");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        let snapshot = Snapshot {
            dnd_enabled: false,
            records: vec![with_image(record(1, "one", "body"), 2)],
        };
        let images = root.join("rhyven/notifications/images");
        set_mode(&images, 0o500);

        store
            .save(&snapshot)
            .expect("a picture that cannot be written never fails the save");

        assert!(!images.join("1").exists());
        set_mode(&images, 0o700);
        store.save(&snapshot).expect("the retry saves");
        assert_eq!(
            store.load().expect("the snapshot loads").records[0].image,
            snapshot.records[0].image
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_picture_whose_record_is_gone_is_deleted_with_it() {
        // Deleting by walking the directory rather than by remembering: a shell that crashed
        // between two saves would otherwise leak a file per notification it never cleaned up.
        let root = temporary_root("image-cleanup");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![
                    with_image(record(1, "one", "body"), 2),
                    with_image(record(2, "two", "body"), 2),
                ],
            })
            .expect("the snapshot saves");
        let images = root.join("rhyven/notifications/images");
        assert_eq!(
            fs::read_dir(&images).expect("the directory exists").count(),
            2
        );

        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![with_image(record(2, "two", "body"), 2)],
            })
            .expect("the snapshot saves");

        let remaining: Vec<String> = fs::read_dir(&images)
            .expect("the directory exists")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        assert_eq!(remaining, vec!["2".to_owned()]);
    }

    #[test]
    fn a_sidecar_that_lies_about_its_size_is_ignored_rather_than_trusted() {
        // The file is this shell's own but lives on a disk anyone with the account can write to.
        // A header checked against nothing is a crash at startup waiting for somebody's script.
        let root = temporary_root("image-corrupt");
        let store = StoreRoot::open_at(explicit(&root)).expect("the store opens");
        store
            .save(&Snapshot {
                dnd_enabled: false,
                records: vec![record(1, "summary", "body")],
            })
            .expect("the snapshot saves");
        let sidecar = root.join("rhyven/notifications/images/1");
        // Claims 64 by 64 and carries four bytes.
        let mut bytes = 64u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&64u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 2, 3, 4]);
        fs::write(&sidecar, bytes).expect("the sidecar is written");

        let restored = store.load().expect("the snapshot still loads");

        assert_eq!(restored.records.len(), 1);
        assert!(restored.records[0].image.is_none());
    }

    #[test]
    fn a_sidecar_bigger_than_this_shell_would_ever_write_is_refused() {
        let mut oversized = 4096u32.to_le_bytes().to_vec();
        oversized.extend_from_slice(&4096u32.to_le_bytes());
        oversized.extend_from_slice(&vec![0; MAXIMUM_IMAGE_BYTES]);

        assert!(decode_image(&oversized).is_none());
        assert!(decode_image(&[]).is_none());
        assert!(decode_image(&[0; 4]).is_none());
    }

    #[test]
    fn an_empty_picture_is_neither_written_nor_read() {
        // Zero by zero decodes to an image with no pixels, which would draw as an empty slot
        // where the application's icon belongs.
        let mut empty = 0u32.to_le_bytes().to_vec();
        empty.extend_from_slice(&0u32.to_le_bytes());

        assert!(decode_image(&empty).is_none());
        assert!(
            encode_image(&IconPixels {
                width: 0,
                height: 0,
                pixels: Vec::new()
            })
            .is_none()
        );
    }

    #[test]
    fn a_picture_whose_bytes_do_not_match_its_dimensions_is_never_written() {
        // It could only come from a bug here, and writing it would produce a sidecar that fails
        // to decode on the next start — a defect that outlives the process that caused it.
        assert!(
            encode_image(&IconPixels {
                width: 4,
                height: 4,
                pixels: vec![0; 8]
            })
            .is_none()
        );
    }
}
