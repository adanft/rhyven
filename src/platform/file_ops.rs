//! Changing files: making, renaming, copying, moving and putting in the trash, away from the thread
//! that draws and one request at a time.
//!
//! What this module may never do decides its shape. It overwrites nothing, and deletes nothing for
//! good but what is already in the trash, when told to empty it: whatever is in the way goes to the
//! trash first, and every final step is a rename the kernel refuses if the name is taken. A copy is
//! made under a hidden name and only then given its own, so what a folder shows is always whole. An
//! original on another disk goes only once its copy is complete and written down, and only the parts
//! of it that were copied.
//!
//! Each finished request hands back the steps that undo it.

use super::trash::{self, Trashed};
use super::wake::WakeChannel;
use super::{archive, descriptor, gio};
use std::ffi::{CString, OsStr, OsString, c_char, c_int, c_uint};
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const AT_FDCWD: c_int = -100;
const RENAME_NOREPLACE: c_uint = 1;
const EINVAL: i32 = 22;
const ENOSYS: i32 = 38;
/// How much is copied between two looks at whether it was cancelled.
const COPY_CHUNK: u64 = 8 * 1024 * 1024;
/// Progress is for a person to read, not for a thread to publish.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// What an unfinished copy is called. Hidden, and never anything a person would name a file.
const PARTIAL_PREFIX: &str = ".rhyven-partial-";

unsafe extern "C" {
    fn renameat2(
        old_directory: c_int,
        old: *const c_char,
        new_directory: c_int,
        new: *const c_char,
        flags: c_uint,
    ) -> c_int;
    fn syncfs(fd: c_int) -> c_int;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    NewFolder {
        parent: PathBuf,
        name: String,
    },
    Rename {
        path: PathBuf,
        name: String,
    },
    Copy {
        sources: Vec<PathBuf>,
        into: PathBuf,
    },
    Move {
        sources: Vec<PathBuf>,
        into: PathBuf,
    },
    /// Let go over a folder: moved there on the same disk, and copied to another, which is what
    /// every file manager takes it to mean.
    Drop {
        sources: Vec<PathBuf>,
        into: PathBuf,
    },
    /// Takes each archive apart beside the others: as the one thing it holds, or in a folder of its
    /// name. A name that is taken gets a number.
    Extract {
        archives: Vec<PathBuf>,
        into: PathBuf,
    },
    /// Makes a zip called `name` in `into`, of things that are all in one folder.
    Compress {
        sources: Vec<PathBuf>,
        into: PathBuf,
        name: String,
    },
    /// Says who may do what with one file, in the nine bits of `chmod`.
    Permit {
        path: PathBuf,
        permissions: u32,
    },
    Trash {
        paths: Vec<PathBuf>,
    },
    /// Puts things from the trash back where they were.
    Restore {
        items: Vec<Trashed>,
    },
    /// Deletes these for good: what somebody was shown, and not whatever has arrived since.
    EmptyTrash {
        items: Vec<Trashed>,
    },
    Undo(Reversal),
}

/// What undoes a finished request, in the order it was done.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reversal(Vec<Step>);

impl Reversal {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// A folder was made, and goes if nothing has been put in it.
    RemoveEmpty(PathBuf),
    /// Something was moved or renamed, and goes back.
    MoveBack {
        from: PathBuf,
        to: PathBuf,
    },
    /// Something was made here or came out of the trash, and goes there: it may have been worked on
    /// since.
    Discard(PathBuf),
    Restore(Trashed),
    /// A folder was emptied into another and removed, and is there again to be filled.
    Remake {
        path: PathBuf,
        permissions: u32,
    },
    /// Its permissions were changed, and these are the ones it had.
    Permit {
        path: PathBuf,
        permissions: u32,
    },
}

/// Something with the wanted name is already there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Conflict {
    pub(crate) name: String,
    /// Whether one answer could also settle the entries still to come.
    pub(crate) more: bool,
    /// Both are folders, which can be made into one.
    pub(crate) folders: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// What is there goes to the trash.
    Replace,
    /// What is in one folder goes into the other. What both have is asked about in its turn.
    Merge,
    KeepBoth,
    Skip,
    Stop,
}

/// Why something was not done, as far as a person can do something about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reason {
    Denied,
    Missing,
    Exists,
    NoSpace,
    ReadOnly,
    BadName,
    NotEmpty,
    /// A folder cannot go inside itself, nor take the place of the folder it is in.
    IntoItself,
    /// Where it is there is no trash, and nothing here deletes for good.
    NoTrash,
    /// A socket, a pipe or a device.
    Special,
    /// It changed while it was being copied, so the original stays.
    Changed,
    /// It is in the trash with nothing to say where it was.
    Unplaced,
    /// An archive that takes a password.
    Locked,
    NotAnArchive,
    /// There is nothing in it.
    Hollow,
    /// `bsdtar` is not installed.
    NoArchiver,
    /// Anything rarer, in the system's own words.
    Other(String),
}

impl From<ErrorKind> for Reason {
    fn from(kind: ErrorKind) -> Self {
        io::Error::from(kind).into()
    }
}

impl From<io::Error> for Reason {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::PermissionDenied => Self::Denied,
            ErrorKind::NotFound => Self::Missing,
            ErrorKind::AlreadyExists => Self::Exists,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::NoSpace,
            ErrorKind::ReadOnlyFilesystem => Self::ReadOnly,
            ErrorKind::InvalidFilename => Self::BadName,
            ErrorKind::DirectoryNotEmpty => Self::NotEmpty,
            _ => Self::Other(error.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub(crate) name: String,
    pub(crate) reason: Reason,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Progress {
    pub(crate) done: u64,
    pub(crate) total: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// What is there now that was not before, for the window to pick.
    pub(crate) made: Vec<PathBuf>,
    pub(crate) reversal: Reversal,
    pub(crate) problems: Vec<Problem>,
}

pub(crate) enum OpsUpdate {
    Progress(Progress),
    Conflict(Conflict),
    Finished(Outcome),
}

/// What a job needs from outside itself: a person to ask, and a trash. The seam its tests stand at,
/// so that no test ever touches the real trash.
trait Host {
    fn trash(&mut self, path: &Path) -> Result<Option<Trashed>, Reason>;
    /// The answer, and whether it settles every later conflict too.
    fn ask(&mut self, conflict: Conflict) -> (Answer, bool);
    fn progress(&mut self, progress: Progress);
    fn cancelled(&self) -> bool;
}

fn perform(request: Request, host: &mut dyn Host) -> Outcome {
    let mut job = Job {
        host,
        standing: None,
        standing_folders: None,
        progress: Progress::default(),
        stopped: false,
        outcome: Outcome::default(),
    };
    match request {
        Request::NewFolder { parent, name } => job.new_folder(&parent, &name),
        Request::Rename { path, name } => job.rename(&path, &name),
        Request::Copy { sources, into } => {
            job.progress.total = sources.iter().map(|source| size_of(source)).sum();
            job.transfer_all(&sources, &into, Errand::Copy);
        }
        Request::Move { sources, into } => job.transfer_all(&sources, &into, Errand::Move),
        Request::Drop { sources, into } => job.drop_all(&sources, &into),
        Request::Extract { archives, into } => {
            job.progress.total = archives.iter().map(|archive| size_of(archive)).sum();
            job.each(&archives, PathBuf::as_path, |job, archive, more| {
                job.extract(archive, &into, more)
            });
        }
        Request::Compress {
            sources,
            into,
            name,
        } => {
            job.progress.total = sources.iter().map(|source| size_of(source)).sum();
            job.each(&[into.join(name)], PathBuf::as_path, |job, target, more| {
                job.compress(&sources, target, more)
            });
        }
        Request::Permit { path, permissions } => {
            if let Err(reason) = job.permit(&path, permissions) {
                job.problem(&path, reason);
            }
        }
        Request::Trash { paths } => job.trash_all(&paths),
        Request::Restore { items } => job.restore_all(&items),
        Request::EmptyTrash { items } => job.empty_trash(&items),
        Request::Undo(reversal) => job.undo(reversal),
    }
    job.outcome
}

struct Job<'a> {
    host: &'a mut dyn Host,
    /// An answer given for everything still to come.
    standing: Option<Answer>,
    /// The same for two folders, which is another question.
    standing_folders: Option<Answer>,
    progress: Progress,
    stopped: bool,
    outcome: Outcome,
}

/// Why one entry did not go through. Being told to stop is not a problem to report.
enum Halt {
    Stopped,
    /// It cannot simply be renamed there, and has to be copied.
    OtherDisk,
    Failed(Reason),
}

impl<T: Into<Reason>> From<T> for Halt {
    fn from(reason: T) -> Self {
        Self::Failed(reason.into())
    }
}

/// One entry of a copied original, enough to tell later whether it is still what was copied.
struct Copied {
    path: PathBuf,
    directory: bool,
    stamp: Stamp,
}

/// What is being done with something on its way to a new place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Errand {
    Copy,
    Move,
    /// A move out of the trash.
    Restore,
}

type Stamp = (u64, u64, u64, i64, i64);

fn stamp(metadata: &Metadata) -> Stamp {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
    )
}

impl Job<'_> {
    fn problem(&mut self, path: &Path, reason: Reason) {
        let name = path.file_name().unwrap_or(path.as_os_str());
        self.outcome.problems.push(Problem {
            name: name.to_string_lossy().into_owned(),
            reason,
        });
    }

    fn step(&mut self, step: Step) {
        self.outcome.reversal.0.push(step);
    }

    fn new_folder(&mut self, parent: &Path, name: &str) {
        let path = parent.join(name);
        match valid_name(name).and_then(|()| fs::create_dir(&path).map_err(Reason::from)) {
            Ok(()) => {
                self.step(Step::RemoveEmpty(path.clone()));
                self.outcome.made.push(path);
            }
            Err(reason) => self.problem(Path::new(name), reason),
        }
    }

    fn rename(&mut self, path: &Path, name: &str) {
        let to = path.with_file_name(name);
        if to == path {
            return;
        }
        match valid_name(name).and_then(|()| rename_new(path, &to).map_err(Reason::from)) {
            Ok(()) => {
                self.step(Step::MoveBack {
                    from: to.clone(),
                    to: path.to_owned(),
                });
                self.outcome.made.push(to);
            }
            Err(reason) => self.problem(path, reason),
        }
    }

    fn extract(&mut self, archive: &Path, into: &Path, more: bool) -> Result<(), Halt> {
        // Out of sight until it is whole, like every other copy.
        let staged = Staged::beside(&into.join("archive"));
        fs::create_dir(&staged.0)?;
        let before = self.progress.done;
        let whole = archive::extract(archive, &staged.0, |read| self.is_at(before + read))?;
        if !whole {
            return Err(Halt::Stopped);
        }
        self.progress.done = before + size_of(archive);
        let mut inside = fs::read_dir(&staged.0)?;
        let first = inside.next().ok_or(Reason::Hollow)??;
        let (from, name) = if inside.next().is_none() {
            (first.path(), first.file_name())
        } else {
            let name = archive.file_name().ok_or(Reason::BadName)?;
            (staged.0.clone(), split_name(name).0.to_owned())
        };
        self.arrive_beside(&from, into.join(name), more)
    }

    fn compress(&mut self, sources: &[PathBuf], target: &Path, more: bool) -> Result<(), Halt> {
        let folder = sources
            .first()
            .and_then(|source| source.parent())
            .ok_or(Reason::BadName)?;
        let mut names = Vec::new();
        for source in sources {
            if source.parent() != Some(folder) {
                return Err(Reason::BadName.into());
            }
            names.push(source.file_name().ok_or(Reason::BadName)?);
        }
        let staged = Staged::beside(target);
        let total = self.progress.total;
        let whole = archive::compress(folder, &names, &staged.0, |read| {
            self.is_at(read.min(total))
        })?;
        if !whole {
            return Err(Halt::Stopped);
        }
        self.arrive_beside(&staged.0, target.to_owned(), more)
    }

    /// Tells how far along it is, and whether to go on.
    fn is_at(&mut self, done: u64) -> bool {
        self.progress.done = done;
        self.host.progress(self.progress);
        !self.host.cancelled()
    }

    /// Gives something new its name, or the next one that is free.
    fn arrive_beside(&mut self, from: &Path, target: PathBuf, more: bool) -> Result<(), Halt> {
        let mut place = Place {
            target,
            folder: false,
            replace: false,
            keep_both: true,
        };
        if self.settle(&mut place, from, more)? == Settled::Free
            && self.put(from, &mut place, from, more)? == Settled::Free
        {
            self.step(Step::Discard(place.target.clone()));
            self.outcome.made.push(place.target);
        }
        Ok(())
    }

    /// Changes the nine bits and no other: what else a program was given is not anybody's to lose by
    /// letting others read it.
    fn permit(&mut self, path: &Path, permissions: u32) -> Result<(), Reason> {
        let metadata = fs::symlink_metadata(path)?;
        if metadata.is_symlink() {
            return Err(Reason::Special);
        }
        let before = metadata.permissions().mode() & 0o7777;
        let after = (before & !0o777) | (permissions & 0o777);
        fs::set_permissions(path, Permissions::from_mode(after))?;
        self.step(Step::Permit {
            path: path.to_owned(),
            permissions: before,
        });
        Ok(())
    }

    fn trash_all(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if self.host.cancelled() {
                return;
            }
            if let Err(reason) = self.trash(path) {
                self.problem(path, reason);
            }
        }
    }

    fn trash(&mut self, path: &Path) -> Result<(), Reason> {
        if let Some(trashed) = self.host.trash(path)? {
            self.step(Step::Restore(trashed));
        }
        Ok(())
    }

    fn restore_all(&mut self, items: &[Trashed]) {
        self.each(items, Trashed::known_as, |job, item, more| {
            job.restore(item, more)
        });
    }

    fn restore(&mut self, item: &Trashed, more: bool) -> Result<(), Halt> {
        let original = item.original.as_deref().ok_or(Reason::Unplaced)?;
        if !item.is_current() {
            return Err(Reason::Missing.into());
        }
        let folder = original.parent().ok_or(Reason::BadName)?;
        // The folder it was in may be gone, or in the trash itself.
        fs::create_dir_all(folder)?;
        let metadata = fs::symlink_metadata(&item.file)?;
        let place = Place {
            target: original.to_owned(),
            folder: metadata.is_dir(),
            replace: false,
            keep_both: false,
        };
        let real = fs::canonicalize(item.file.parent().ok_or(Reason::BadName)?)?
            .join(item.file.file_name().ok_or(Reason::BadName)?);
        self.deliver(&item.file, &metadata, place, &real, Errand::Restore, more)?;
        // Still there if it was skipped, or changed while it was being copied to another disk.
        if !is_there(&item.file) {
            item.forget();
        }
        Ok(())
    }

    /// The one thing here that deletes. The note goes last, so what could not be deleted can still be
    /// put back.
    fn empty_trash(&mut self, items: &[Trashed]) {
        self.progress.total = items.len() as u64;
        for item in items {
            if self.host.cancelled() {
                return;
            }
            // Gone already, or another thing under its name: either way not what was to be deleted.
            if item.is_current() {
                match remove_tree(&item.file) {
                    Ok(()) => item.forget(),
                    Err(error) => self.problem(item.known_as(), error.into()),
                }
            }
            self.progress.done += 1;
            self.host.progress(self.progress);
        }
    }

    fn transfer_all(&mut self, sources: &[PathBuf], into: &Path, errand: Errand) {
        self.each(sources, PathBuf::as_path, |job, source, more| {
            job.transfer(source, into, errand, more)
        });
    }

    fn drop_all(&mut self, sources: &[PathBuf], into: &Path) {
        self.each(sources, PathBuf::as_path, |job, source, more| {
            let elsewhere = crosses_devices(&fs::symlink_metadata(source)?, into);
            if elsewhere {
                job.progress.total += size_of(source);
            }
            let errand = if elsewhere {
                Errand::Copy
            } else {
                Errand::Move
            };
            job.transfer(source, into, errand, more)
        });
    }

    /// Does one thing after another, until told to stop. Each is told whether there are more.
    fn each<T>(
        &mut self,
        things: &[T],
        path: impl Fn(&T) -> &Path,
        mut act: impl FnMut(&mut Self, &T, bool) -> Result<(), Halt>,
    ) {
        for (index, thing) in things.iter().enumerate() {
            if self.stopped || self.host.cancelled() {
                return;
            }
            match act(self, thing, index + 1 < things.len()) {
                Ok(()) => {}
                Err(Halt::Stopped) => return,
                Err(Halt::Failed(reason)) => self.problem(path(thing), reason),
                Err(Halt::OtherDisk) => {
                    self.problem(path(thing), ErrorKind::CrossesDevices.into());
                }
            }
        }
    }

    fn transfer(
        &mut self,
        source: &Path,
        into: &Path,
        errand: Errand,
        more: bool,
    ) -> Result<(), Halt> {
        let name = source.file_name().ok_or(Reason::BadName)?;
        let metadata = fs::symlink_metadata(source)?;
        let folder = fs::canonicalize(into)?;
        let parent = fs::canonicalize(source.parent().ok_or(Reason::BadName)?)?;
        // By where it really is, its own last link apart: a link is itself and not what it names.
        let real = parent.join(name);
        if metadata.is_dir() && folder.starts_with(&real) {
            return Err(Reason::IntoItself.into());
        }
        let here = parent == folder;
        if here && errand == Errand::Move {
            return Ok(());
        }
        let place = Place {
            target: into.join(name),
            replace: false,
            folder: metadata.is_dir(),
            // A copy beside its original can only mean another one.
            keep_both: here,
        };
        self.deliver(source, &metadata, place, &real, errand, more)
    }

    /// Takes something to its place, by a rename where one will do and by a copy where not. `real` is
    /// where the source really is.
    fn deliver(
        &mut self,
        source: &Path,
        metadata: &Metadata,
        mut place: Place,
        real: &Path,
        errand: Errand,
        more: bool,
    ) -> Result<(), Halt> {
        match self.settle(&mut place, real, more)? {
            Settled::Free => {}
            Settled::Skipped => return Ok(()),
            Settled::Merged => return self.merge(source, metadata, &place.target, errand, more),
        }
        let moving = errand != Errand::Copy;
        let folder = place.target.parent().ok_or(Reason::BadName)?.to_owned();
        if moving {
            // Known before anything in the way is put aside. A mount of the same disk elsewhere is
            // only found out by trying.
            if !crosses_devices(metadata, &folder) {
                match self.put(source, &mut place, real, more) {
                    Err(Halt::OtherDisk) => {}
                    other => {
                        return match other? {
                            Settled::Free => {
                                self.arrived(errand, source, place.target);
                                Ok(())
                            }
                            Settled::Skipped => Ok(()),
                            Settled::Merged => {
                                self.merge(source, metadata, &place.target, errand, more)
                            }
                        };
                    }
                }
            }
            self.progress.total += size_of(source);
        }
        let mut copied = Vec::new();
        let staged = Staged::beside(&place.target);
        self.copy_tree(source, &staged.0, metadata, moving, &mut copied)?;
        match self.put(&staged.0, &mut place, real, more)? {
            Settled::Free => {}
            Settled::Skipped => return Ok(()),
            // A folder of its name turned up while it was being copied.
            Settled::Merged => return self.merge(source, metadata, &place.target, errand, more),
        }
        self.arrived(errand, source, place.target);
        if !moving {
            return Ok(());
        }
        // Written down before the only other copy goes.
        flush(&folder)?;
        if !remove_copied(&copied) {
            self.problem(source, Reason::Changed);
        }
        Ok(())
    }

    /// Puts what is in one folder into another, each thing as if it had been picked itself. What was
    /// moved leaves its folder behind only if something in it did not go.
    fn merge(
        &mut self,
        source: &Path,
        metadata: &Metadata,
        target: &Path,
        errand: Errand,
        more: bool,
    ) -> Result<(), Halt> {
        // Read whole before anything leaves it.
        let mut inside = fs::read_dir(source)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<PathBuf>>>()?;
        inside.sort();
        self.each(&inside, PathBuf::as_path, |job, child, another| {
            job.transfer(child, target, errand, more || another)
        });
        if self.stopped || self.host.cancelled() {
            return Err(Halt::Stopped);
        }
        if errand != Errand::Copy && fs::remove_dir(source).is_ok() && errand == Errand::Move {
            self.step(Step::Remake {
                path: source.to_owned(),
                permissions: metadata.permissions().mode() & 0o7777,
            });
        }
        self.outcome.made.push(target.to_owned());
        Ok(())
    }

    fn arrived(&mut self, errand: Errand, from: &Path, to: PathBuf) {
        self.step(match errand {
            Errand::Copy | Errand::Restore => Step::Discard(to.clone()),
            Errand::Move => Step::MoveBack {
                from: to.clone(),
                to: from.to_owned(),
            },
        });
        self.outcome.made.push(to);
    }

    /// Decides where an entry goes, asking when its name is taken.
    fn settle(&mut self, place: &mut Place, source: &Path, more: bool) -> Result<Settled, Halt> {
        place.replace = false;
        if !is_there(&place.target) {
            return Ok(Settled::Free);
        }
        let folders =
            place.folder && fs::symlink_metadata(&place.target).is_ok_and(|there| there.is_dir());
        let standing = if folders {
            self.standing_folders
        } else {
            self.standing
        };
        let answer = if place.keep_both {
            Answer::KeepBoth
        } else if let Some(answer) = standing {
            answer
        } else {
            let name = place.target.file_name().unwrap_or_default();
            let (answer, always) = self.host.ask(Conflict {
                name: name.to_string_lossy().into_owned(),
                more,
                folders,
            });
            match always {
                true if folders => self.standing_folders = Some(answer),
                true => self.standing = Some(answer),
                false => {}
            }
            answer
        };
        match answer {
            Answer::Skip => Ok(Settled::Skipped),
            Answer::Merge if folders => Ok(Settled::Merged),
            Answer::Stop => {
                self.stopped = true;
                Err(Halt::Stopped)
            }
            Answer::KeepBoth => {
                place.target = free_name(&place.target);
                Ok(Settled::Free)
            }
            // Only two folders are made into one, and nobody is asked for anything else.
            Answer::Merge => Err(Reason::Exists.into()),
            Answer::Replace => {
                // Replacing a folder with something from inside it would take that along.
                let target = fs::canonicalize(place.target.parent().unwrap_or(&place.target))?
                    .join(place.target.file_name().unwrap_or_default());
                if source.starts_with(&target) {
                    return Err(Reason::IntoItself.into());
                }
                place.replace = true;
                Ok(Settled::Free)
            }
        }
    }

    /// Gives something its final name, by a rename that cannot overwrite. If the name was taken since
    /// it was settled, it is settled again.
    fn put(
        &mut self,
        from: &Path,
        place: &mut Place,
        source: &Path,
        more: bool,
    ) -> Result<Settled, Halt> {
        loop {
            if place.replace && is_there(&place.target) {
                self.trash(&place.target.clone())?;
            }
            match rename_new(from, &place.target) {
                Ok(()) => return Ok(Settled::Free),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    match self.settle(place, source, more)? {
                        Settled::Free => {}
                        settled => return Ok(settled),
                    }
                }
                Err(error) if error.kind() == ErrorKind::CrossesDevices => {
                    return Err(Halt::OtherDisk);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Copies one entry and everything in it to a name nobody else uses.
    ///
    /// Something inside that cannot be read is reported and left out of a copy. A move gives up
    /// instead: leaving it out would mean losing it or leaving half a folder behind.
    fn copy_tree(
        &mut self,
        source: &Path,
        target: &Path,
        metadata: &Metadata,
        moving: bool,
        copied: &mut Vec<Copied>,
    ) -> Result<(), Halt> {
        if self.host.cancelled() {
            return Err(Halt::Stopped);
        }
        copied.push(Copied {
            path: source.to_owned(),
            directory: metadata.is_dir(),
            stamp: stamp(metadata),
        });
        if metadata.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(source)?, target)?;
        } else if metadata.is_file() {
            self.copy_file(source, target, metadata, moving)?;
        } else if metadata.is_dir() {
            let entries = fs::read_dir(source)?;
            fs::create_dir(target)?;
            // Writable while it is filled, and nobody else's business until it is done.
            fs::set_permissions(target, Permissions::from_mode(0o700))?;
            for entry in entries {
                let entry = entry?;
                let (from, to) = (entry.path(), target.join(entry.file_name()));
                let result = fs::symlink_metadata(&from)
                    .map_err(Halt::from)
                    .and_then(|inside| self.copy_tree(&from, &to, &inside, moving, copied));
                match result {
                    Err(Halt::Failed(
                        reason @ (Reason::Denied | Reason::Missing | Reason::Special),
                    )) if !moving && !is_there(&to) => {
                        self.problem(&from, reason);
                    }
                    other => other?,
                }
            }
        } else {
            return Err(Reason::Special.into());
        }
        gio::copy_attributes(source, target, moving);
        Ok(())
    }

    fn copy_file(
        &mut self,
        source: &Path,
        target: &Path,
        metadata: &Metadata,
        moving: bool,
    ) -> Result<(), Halt> {
        // Not through a link, and not waiting on a pipe, if it became either since it was looked at.
        let from = OpenOptions::new()
            .read(true)
            .custom_flags(descriptor::NOFOLLOW | descriptor::NONBLOCK)
            .open(source)?;
        if !from.metadata()?.is_file() {
            return Err(Reason::Special.into());
        }
        let mut to = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(target)?;
        let mut done = 0;
        loop {
            if self.host.cancelled() {
                return Err(Halt::Stopped);
            }
            let chunk = io::copy(&mut (&from).take(COPY_CHUNK), &mut to)?;
            if chunk == 0 {
                break;
            }
            done += chunk;
            self.progress.done += chunk;
            self.host.progress(self.progress);
        }
        // A copy of a file somebody is writing to is a copy of what it was. A move has to be exact,
        // because the original is about to go.
        if moving && (done != metadata.len() || stamp(&from.metadata()?) != stamp(metadata)) {
            return Err(Reason::Changed.into());
        }
        Ok(())
    }

    /// Undoes what it can, last thing first. What could not be undone is handed back, so it can be
    /// tried again once whatever was in the way is not. What has left the trash since is let go: there
    /// is nothing to try again with, and it would stand in the way of everything done before it.
    fn undo(&mut self, reversal: Reversal) {
        let mut left = Vec::new();
        for step in reversal.0.into_iter().rev() {
            let result = if self.stopped || self.host.cancelled() {
                Err(Halt::Stopped)
            } else {
                self.undo_step(&step)
            };
            if let Err(halt) = result {
                if let Halt::Failed(reason) = halt {
                    let path = match &step {
                        Step::RemoveEmpty(path)
                        | Step::MoveBack { from: path, .. }
                        | Step::Discard(path)
                        | Step::Remake { path, .. }
                        | Step::Permit { path, .. } => path,
                        Step::Restore(trashed) => trashed.known_as(),
                    };
                    self.problem(path, reason);
                }
                if !matches!(&step, Step::Restore(trashed) if !trashed.is_current()) {
                    left.push(step);
                }
            }
        }
        left.reverse();
        self.outcome.reversal = Reversal(left);
    }

    fn undo_step(&mut self, step: &Step) -> Result<(), Halt> {
        match step {
            Step::RemoveEmpty(path) => Ok(fs::remove_dir(path)?),
            Step::Discard(path) => {
                self.host.trash(path)?;
                Ok(())
            }
            Step::Restore(trashed) => {
                if !trashed.is_current() {
                    return Err(Reason::Missing.into());
                }
                let original = trashed.original.as_deref().ok_or(Reason::Unplaced)?;
                rename_new(&trashed.file, original)?;
                trashed.forget();
                self.outcome.made.push(original.to_owned());
                Ok(())
            }
            Step::Remake { path, permissions } => {
                fs::create_dir(path)?;
                // Its owner has to be able to fill it, whatever it allowed before.
                let mode = permissions | 0o700;
                Ok(fs::set_permissions(path, Permissions::from_mode(mode))?)
            }
            Step::Permit { path, permissions } => {
                let link = fs::symlink_metadata(path)?.is_symlink();
                if link {
                    return Err(Reason::Special.into());
                }
                Ok(fs::set_permissions(
                    path,
                    Permissions::from_mode(*permissions),
                )?)
            }
            Step::MoveBack { from, to } => {
                let metadata = fs::symlink_metadata(from)?;
                let folder = to.parent().ok_or(Reason::BadName)?;
                match rename_new(from, to) {
                    Err(error) if error.kind() == ErrorKind::CrossesDevices => {}
                    other => {
                        other?;
                        self.outcome.made.push(to.clone());
                        return Ok(());
                    }
                }
                self.progress.total += size_of(from);
                let mut copied = Vec::new();
                let staged = Staged::beside(to);
                self.copy_tree(from, &staged.0, &metadata, true, &mut copied)?;
                rename_new(&staged.0, to)?;
                self.outcome.made.push(to.clone());
                flush(folder)?;
                if remove_copied(&copied) {
                    Ok(())
                } else {
                    Err(Reason::Changed.into())
                }
            }
        }
    }
}

struct Place {
    target: PathBuf,
    /// Whether what goes there is a folder.
    folder: bool,
    replace: bool,
    keep_both: bool,
}

/// What became of a name that was wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    Free,
    /// It does not go.
    Skipped,
    /// A folder is there, and takes what is in this one.
    Merged,
}

/// An unfinished copy, under a name of its own. Gone when dropped, unless it was given its real name.
struct Staged(PathBuf);

impl Staged {
    fn beside(target: &Path) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "{PARTIAL_PREFIX}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        Self(target.with_file_name(name))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        remove_staged(&self.0);
    }
}

/// Removes an unfinished copy.
fn remove_staged(path: &Path) {
    let _ = remove_tree(path);
}

/// Deletes something and everything in it. A link is deleted as a link, wherever it is found.
fn remove_tree(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return fs::remove_file(path);
    }
    match fs::remove_dir_all(path) {
        // A folder nobody may write in keeps what it holds, its owner's own included.
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            unlock(path);
            fs::remove_dir_all(path)
        }
        other => other,
    }
}

/// Lets the owner write in a folder and every folder in it.
fn unlock(folder: &Path) {
    let _ = fs::set_permissions(folder, Permissions::from_mode(0o700));
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            unlock(&entry.path());
        }
    }
}

/// Removes a moved original, and only what was copied of it. Whatever changed or appeared since is
/// left where it is, with the folders holding it; then this says false.
fn remove_copied(copied: &[Copied]) -> bool {
    let mut all = true;
    // Backwards, so a folder is empty by the time its turn comes.
    for entry in copied.iter().rev() {
        let removed = if entry.directory {
            fs::remove_dir(&entry.path).is_ok()
        } else {
            fs::symlink_metadata(&entry.path).is_ok_and(|metadata| stamp(&metadata) == entry.stamp)
                && fs::remove_file(&entry.path).is_ok()
        };
        all &= removed;
    }
    all
}

/// Renames only if nothing has the new name, which the kernel decides and the rename in one step.
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let old = CString::new(from.as_os_str().as_bytes())?;
    let new = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that outlive the call.
    let result = unsafe {
        renameat2(
            AT_FDCWD,
            old.as_ptr(),
            AT_FDCWD,
            new.as_ptr(),
            RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    // A file system that cannot make the promise, such as some network ones. Looking first leaves a
    // moment in between, which is the best it can offer.
    if matches!(error.raw_os_error(), Some(EINVAL | ENOSYS)) {
        if is_there(to) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        return fs::rename(from, to);
    }
    Err(error)
}

fn flush(folder: &Path) -> io::Result<()> {
    let folder = File::open(folder)?;
    // SAFETY: the descriptor is open for the length of the call.
    if unsafe { syncfs(folder.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether the name is taken, by a broken link included.
fn is_there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn crosses_devices(source: &Metadata, folder: &Path) -> bool {
    fs::metadata(folder).is_ok_and(|folder| folder.dev() != source.dev())
}

/// How many bytes an entry holds, everything in it included. What cannot be read counts for nothing;
/// this only draws a bar.
fn size_of(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.is_dir() {
        fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| size_of(&entry.path()))
            .sum()
    } else if metadata.is_file() {
        metadata.len()
    } else {
        0
    }
}

pub(crate) fn valid_name(name: &str) -> Result<(), Reason> {
    let usable = !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\0']);
    usable.then_some(()).ok_or(Reason::BadName)
}

/// The first of `name (2).ext`, `name (3).ext` and so on that nothing has.
fn free_name(taken: &Path) -> PathBuf {
    let name = taken.file_name().unwrap_or_default();
    let directory = fs::symlink_metadata(taken).is_ok_and(|metadata| metadata.is_dir());
    let (stem, extension) = if directory {
        (name, None)
    } else {
        split_name(name)
    };
    (2_u32..)
        .map(|number| {
            let mut candidate = OsString::from(stem);
            candidate.push(format!(" ({number})"));
            if let Some(extension) = extension {
                candidate.push(extension);
            }
            taken.with_file_name(candidate)
        })
        .find(|candidate| !is_there(candidate))
        .unwrap_or_else(|| taken.to_owned())
}

/// A name and its extension, dot included. `.tar.gz` and its relatives are one extension.
fn split_name(name: &OsStr) -> (&OsStr, Option<&OsStr>) {
    let bytes = name.as_bytes();
    let Some(mut dot) = bytes
        .iter()
        .rposition(|byte| *byte == b'.')
        .filter(|at| *at > 0)
    else {
        return (name, None);
    };
    if bytes[..dot].ends_with(b".tar") && dot > 4 {
        dot -= 4;
    }
    (
        OsStr::from_bytes(&bytes[..dot]),
        Some(OsStr::from_bytes(&bytes[dot..])),
    )
}

#[derive(Default)]
struct Updates {
    progress: Option<Progress>,
    conflict: Option<Conflict>,
    finished: Vec<Outcome>,
}

struct Shared {
    cancel: AtomicBool,
    answer: Mutex<Option<(Answer, bool)>>,
    answered: Condvar,
    updates: Mutex<Updates>,
    wake: WakeChannel,
}

/// Owns the thread that changes files. It never touches Wayland, UI or renderer state.
pub(crate) struct OpsWorker {
    requests: Sender<Request>,
    shared: Arc<Shared>,
}

impl OpsWorker {
    pub(crate) fn start() -> Result<Self, String> {
        let shared = Arc::new(Shared {
            cancel: AtomicBool::new(false),
            answer: Mutex::default(),
            answered: Condvar::new(),
            updates: Mutex::default(),
            wake: WakeChannel::new().map_err(|error| format!("file operations {error}"))?,
        });
        let (requests, received) = mpsc::channel();
        let worker = Arc::clone(&shared);
        thread::Builder::new()
            .name("rhyven-file-ops".into())
            .spawn(move || run(&received, &worker))
            .map_err(|error| format!("unable to start file operations: {error}"))?;
        Ok(Self { requests, shared })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.shared.wake.as_raw_fd()
    }

    /// The owner sends one request and waits for its outcome before the next.
    pub(crate) fn submit(&self, request: Request) {
        self.shared.cancel.store(false, Ordering::Release);
        let _ = self.requests.send(request);
    }

    pub(crate) fn answer(&self, answer: Answer, always: bool) {
        if let Ok(mut slot) = self.shared.answer.lock() {
            *slot = Some((answer, always));
            self.shared.answered.notify_one();
        }
    }

    /// Stops at the next safe point. The outcome still arrives, with whatever was already done.
    pub(crate) fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Release);
        self.shared.answered.notify_one();
    }

    pub(crate) fn drain(&self) -> Vec<OpsUpdate> {
        self.shared.wake.drain();
        let Ok(mut updates) = self.shared.updates.lock() else {
            return Vec::new();
        };
        let Updates {
            progress,
            conflict,
            finished,
        } = std::mem::take(&mut *updates);
        progress
            .map(OpsUpdate::Progress)
            .into_iter()
            .chain(conflict.map(OpsUpdate::Conflict))
            .chain(finished.into_iter().map(OpsUpdate::Finished))
            .collect()
    }
}

impl Drop for OpsWorker {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn run(requests: &Receiver<Request>, shared: &Arc<Shared>) {
    while let Ok(request) = requests.recv() {
        let outcome = perform(
            request,
            &mut Desktop {
                shared,
                told: Instant::now(),
            },
        );
        publish(shared, |updates| {
            updates.progress = None;
            updates.conflict = None;
            updates.finished.push(outcome);
        });
    }
}

fn publish(shared: &Shared, change: impl FnOnce(&mut Updates)) {
    if let Ok(mut updates) = shared.updates.lock() {
        change(&mut updates);
        shared.wake.signal();
    }
}

/// The real host: the window on the other side of the channel, and the desktop's trash.
struct Desktop<'a> {
    shared: &'a Shared,
    told: Instant,
}

impl Host for Desktop<'_> {
    fn trash(&mut self, path: &Path) -> Result<Option<Trashed>, Reason> {
        // A test build has no trash: the binary runs in its developer's own session, and theirs is
        // not a place to put things. What the trash does is tested against one that is nobody's.
        if cfg!(test) {
            return Err(Reason::NoTrash);
        }
        trash::put(path)
    }

    fn ask(&mut self, conflict: Conflict) -> (Answer, bool) {
        let Ok(mut answer) = self.shared.answer.lock() else {
            return (Answer::Stop, true);
        };
        *answer = None;
        publish(self.shared, |updates| updates.conflict = Some(conflict));
        loop {
            if self.cancelled() {
                return (Answer::Stop, true);
            }
            if let Some(answer) = answer.take() {
                return answer;
            }
            // Bounded, so a cancellation that slips between the check and the wait is still seen.
            answer = match self
                .shared
                .answered
                .wait_timeout(answer, Duration::from_millis(200))
            {
                Ok((answer, _)) => answer,
                Err(_) => return (Answer::Stop, true),
            };
        }
    }

    fn progress(&mut self, progress: Progress) {
        if self.told.elapsed() >= PROGRESS_INTERVAL {
            self.told = Instant::now();
            publish(self.shared, |updates| updates.progress = Some(progress));
        }
    }

    fn cancelled(&self) -> bool {
        self.shared.cancel.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests;
