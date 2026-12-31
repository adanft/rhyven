//! Descriptor-relative directory containment shared by the notification IPC and store.
//!
//! Every resolution goes through `openat2` with `RESOLVE_BENEATH`, `RESOLVE_NO_SYMLINKS`, and
//! `RESOLVE_NO_MAGICLINKS`, so a name can never escape its trusted root through a symlink,
//! `..`, a bind mount, or a `/proc` magic link. Callers hold the root descriptor open for the
//! lifetime of the resource, which also makes the checks immune to path-swap races: the
//! validated object is the one every later syscall uses.

use std::env;
use std::ffi::{CString, c_char, c_int, c_long, c_uint};
use std::fs::{File, Metadata};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const AT_FDCWD: c_int = -100;

use super::descriptor::{CLOEXEC, CREAT, DIRECTORY, EXCL, NONBLOCK, RDONLY, RDWR, WRONLY};

const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
const RESOLVE_NO_SYMLINKS: u64 = 0x04;
const RESOLVE_BENEATH: u64 = 0x08;
const SYS_OPENAT2: c_long = 437;

#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn mkdirat(dirfd: c_int, pathname: *const c_char, mode: c_uint) -> c_int;
    fn unlinkat(dirfd: c_int, pathname: *const c_char, flags: c_int) -> c_int;
    fn renameat(
        olddirfd: c_int,
        oldpath: *const c_char,
        newdirfd: c_int,
        newpath: *const c_char,
    ) -> c_int;
    fn fsync(fd: c_int) -> c_int;
    fn geteuid() -> u32;
}

pub(crate) fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and cannot violate Rust memory safety.
    unsafe { geteuid() }
}

/// How strict a directory's permissions must be.
///
/// Shared XDG roots such as `~/.local/state` are conventionally group- and world-readable, so
/// demanding `0700` of them would disable storage on ordinary systems, and so is a configuration
/// directory somebody made by hand. What Rhyven keeps for itself — state, history, sockets — is
/// required to be private.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectoryAccess {
    /// Owned by the effective UID. Group and other access is tolerated.
    Owned,
    /// Owned by the effective UID with no group or other access at all.
    Private,
}

pub(crate) fn path_is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

/// Rejects anything that is not a single literal component. `openat2` would already refuse to
/// escape, but a rejected name fails with a clear reason instead of an opaque errno.
pub(crate) fn literal_name(name: &str) -> Result<CString, io::Error> {
    if name.is_empty() || name.contains(['/', '\0']) || matches!(name, "." | "..") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid directory child name",
        ));
    }
    CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "child name contains NUL"))
}

/// Opens an absolute trusted root named by `variable`, refusing symlinked components.
pub(crate) fn open_root(variable: &str, access: DirectoryAccess) -> Result<OwnedFd, String> {
    let value = env::var_os(variable).ok_or_else(|| format!("{variable} is required"))?;
    let path = value
        .into_string()
        .map_err(|_| format!("{variable} is not valid UTF-8"))?;
    open_root_path(variable, &path, access)
}

/// Opens an already-resolved absolute root. `label` only names it in diagnostics.
pub(crate) fn open_root_path(
    label: &str,
    path: &str,
    access: DirectoryAccess,
) -> Result<OwnedFd, String> {
    if !path_is_absolute(path) {
        return Err(format!("{label} must be an absolute path"));
    }
    let path = CString::new(path).map_err(|_| format!("{label} contains a NUL byte"))?;
    let fd = openat2(
        AT_FDCWD,
        &path,
        RDONLY | DIRECTORY | CLOEXEC,
        0,
        RESOLVE_NO_MAGICLINKS | RESOLVE_NO_SYMLINKS,
    )
    .map_err(|error| format!("unable to open {label}: {error}"))?;
    validate_directory_fd(&fd, effective_uid(), access)
        .map_err(|error| format!("{label}: {error}"))?;
    Ok(fd)
}

pub(crate) fn open_child(
    dirfd: RawFd,
    name: &str,
    flags: c_int,
    mode: u64,
) -> Result<OwnedFd, io::Error> {
    let name = literal_name(name)?;
    openat2(
        dirfd,
        &name,
        flags | CLOEXEC,
        mode,
        RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS | RESOLVE_NO_SYMLINKS,
    )
}

/// Opens an input without following any symlink or waiting for a FIFO writer.
/// The caller must validate the opened object's type before reading it.
pub(super) fn open_read_no_symlinks(path: &std::path::Path) -> io::Result<File> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    openat2(
        AT_FDCWD,
        &path,
        RDONLY | NONBLOCK | CLOEXEC,
        0,
        RESOLVE_NO_MAGICLINKS | RESOLVE_NO_SYMLINKS,
    )
    .map(File::from)
}

/// Opens a child directory, creating it with mode `0700` when absent.
pub(crate) fn open_or_create_directory(
    dirfd: RawFd,
    name: &str,
    access: DirectoryAccess,
) -> Result<OwnedFd, String> {
    let directory = match open_child(dirfd, name, RDONLY | DIRECTORY, 0) {
        Ok(fd) => fd,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create_directory(dirfd, name)?;
            open_child(dirfd, name, RDONLY | DIRECTORY, 0)
                .map_err(|error| format!("unable to open the {name} directory: {error}"))?
        }
        Err(error) => return Err(format!("unable to open the {name} directory: {error}")),
    };
    validate_directory_fd(&directory, effective_uid(), access)
        .map_err(|error| format!("the {name} directory: {error}"))?;
    Ok(directory)
}

pub(crate) fn create_directory(dirfd: RawFd, name: &str) -> Result<(), String> {
    let name = literal_name(name).map_err(|error| error.to_string())?;
    // SAFETY: dirfd is a retained trusted directory and name is a literal single component.
    let result = unsafe { mkdirat(dirfd, name.as_ptr(), 0o700) };
    if result < 0 && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
        return Err(format!(
            "unable to create directory: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Creates a new private file, failing if the name already exists. `EXCL` keeps a stale or
/// planted temporary file from being written through.
pub(crate) fn create_private_file(dirfd: RawFd, name: &str) -> Result<OwnedFd, io::Error> {
    open_child(dirfd, name, WRONLY | CREAT | EXCL, 0o600)
}

/// Replaces one private file atomically without leaving a reusable fixed temporary behind.
pub(crate) fn atomic_replace_private(
    dirfd: RawFd,
    name: &str,
    contents: &[u8],
) -> Result<(), io::Error> {
    literal_name(name)?;
    static ATTEMPT: AtomicU64 = AtomicU64::new(0);

    for _ in 0..32 {
        let attempt = ATTEMPT.fetch_add(1, Ordering::Relaxed);
        let temporary = format!(".{name}.tmp-{}-{attempt}", std::process::id());
        let file = match create_private_file(dirfd, &temporary) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let mut cleanup = TemporaryFile {
            dirfd,
            name: &temporary,
            armed: true,
        };
        let mut writer = File::from(file);
        writer.write_all(contents)?;
        writer.sync_all()?;
        rename_child(dirfd, &temporary, name)?;
        cleanup.defuse();
        sync_directory(dirfd)?;
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to reserve a unique atomic-write temporary",
    ))
}

struct TemporaryFile<'a> {
    dirfd: RawFd,
    name: &'a str,
    armed: bool,
}

impl TemporaryFile<'_> {
    fn defuse(&mut self) {
        self.armed = false;
    }
}

impl Drop for TemporaryFile<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = unlink_child(self.dirfd, self.name);
        }
    }
}

/// Opens an existing file for reading and refuses anything that is not a private regular file.
pub(crate) fn open_private_file(dirfd: RawFd, name: &str) -> Result<OwnedFd, io::Error> {
    let fd = open_child(dirfd, name, RDONLY, 0)?;
    let metadata = metadata_for(&fd)?;
    if !is_safe_regular_metadata(&metadata, effective_uid()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "stored file must be an effective-UID-owned regular file with mode 0600",
        ));
    }
    Ok(fd)
}

/// Opens a private file for writing, creating it when it is not there yet.
///
/// Unlike [`create_private_file`] an existing file is not an error, because what this opens is a
/// marker whose contents carry nothing: the whole meaning is in the descriptor and what is done
/// with it. The ownership and mode are still checked on the opened fd rather than on the name, so
/// a file somebody else planted at that name is refused instead of being adopted.
pub(crate) fn open_or_create_private_file(dirfd: RawFd, name: &str) -> Result<OwnedFd, io::Error> {
    let fd = open_child(dirfd, name, RDWR | CREAT, 0o600)?;
    let metadata = metadata_for(&fd)?;
    if !is_safe_regular_metadata(&metadata, effective_uid()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "a claimed file must be an effective-UID-owned regular file with mode 0600",
        ));
    }
    Ok(fd)
}

/// Atomically replaces `to` with `from` inside one trusted directory.
pub(crate) fn rename_child(dirfd: RawFd, from: &str, to: &str) -> Result<(), io::Error> {
    let from = literal_name(from)?;
    let to = literal_name(to)?;
    // SAFETY: dirfd is a retained trusted directory and both names are literal components.
    let result = unsafe { renameat(dirfd, from.as_ptr(), dirfd, to.as_ptr()) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn unlink_child(dirfd: RawFd, name: &str) -> Result<(), io::Error> {
    let name = literal_name(name)?;
    // SAFETY: dirfd is a retained trusted directory and name is a literal component.
    if unsafe { unlinkat(dirfd, name.as_ptr(), 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Durably records a rename. Without this a crash can leave the directory entry unwritten even
/// though the replacement file's own contents were already synced.
pub(crate) fn sync_directory(dirfd: RawFd) -> Result<(), io::Error> {
    // SAFETY: dirfd is a retained trusted directory descriptor.
    if unsafe { fsync(dirfd) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A stored file must be a plain regular file owned by this user with no group or other access.
pub(crate) fn is_safe_regular_metadata(metadata: &Metadata, uid: u32) -> bool {
    metadata.is_file() && metadata.uid() == uid && metadata.mode() & 0o077 == 0
}

/// Opens a file this process reads but never wrote, inside a directory it already trusts.
///
/// Ownership is still required — nobody else's file gets to decide what this shell does — but the
/// mode is not. [`open_private_file`] demands 0600 because what it opens is something Rhyven
/// wrote and nothing else has any business reading. A file a person hand-edits or a tool installs
/// arrives with whatever umask made it, and refusing the world-readable 0644 that every editor
/// produces would reject essentially every real one. What is read this way is configuration, which
/// holds no secret for a mode to keep.
pub(crate) fn open_owned_file(dirfd: RawFd, name: &str) -> Result<OwnedFd, io::Error> {
    let fd = open_child(dirfd, name, RDONLY, 0)?;
    let metadata = metadata_for(&fd)?;
    if !metadata.is_file() || metadata.uid() != effective_uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "a read file must be a regular file this user owns",
        ));
    }
    Ok(fd)
}

pub(crate) fn openat2(
    dirfd: RawFd,
    path: &CString,
    flags: c_int,
    mode: u64,
    resolve: u64,
) -> Result<OwnedFd, io::Error> {
    // `open_how` is the one place the wider field is required. Callers name the flags in the width
    // `open(2)` is written in, and the widening happens here rather than at each of their sites.
    let how = OpenHow {
        flags: flags as u64,
        mode,
        resolve,
    };
    let fd = unsafe {
        // SAFETY: `path` and `how` remain valid through the syscall; openat2 returns an owned fd.
        syscall(
            SYS_OPENAT2,
            dirfd,
            path.as_ptr(),
            &how,
            std::mem::size_of::<OpenHow>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat2 returned an exclusively owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

/// Inspects an already-open descriptor, so the validated object is the one callers keep using.
fn metadata_for(fd: &OwnedFd) -> Result<Metadata, io::Error> {
    // SAFETY: wrapping immediately in ManuallyDrop keeps `fd` as the sole owner even on unwind.
    let file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(fd.as_raw_fd()) });
    file.metadata()
}

pub(crate) fn validate_directory_fd(
    fd: &OwnedFd,
    uid: u32,
    access: DirectoryAccess,
) -> Result<(), String> {
    let metadata =
        metadata_for(fd).map_err(|error| format!("unable to inspect directory: {error}"))?;
    if is_safe_directory_metadata(&metadata, uid, access) {
        return Ok(());
    }
    Err(match access {
        DirectoryAccess::Owned => "directory must be effective-UID-owned".into(),
        DirectoryAccess::Private => "directory must be effective-UID-owned and mode 0700".into(),
    })
}

pub(crate) fn is_safe_directory_metadata(
    metadata: &Metadata,
    uid: u32,
    access: DirectoryAccess,
) -> bool {
    metadata.is_dir()
        && metadata.uid() == uid
        && (access == DirectoryAccess::Owned || metadata.mode() & 0o077 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn directory_is_safe(path: &std::path::Path, uid: u32, access: DirectoryAccess) -> bool {
        is_safe_directory_metadata(
            &fs::metadata(path).expect("test metadata should exist"),
            uid,
            access,
        )
    }

    #[test]
    fn every_access_level_requires_ownership_and_a_real_directory() {
        let root = std::env::temp_dir().join(format!("rhyven-secure-dir-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).expect("test directory should be created");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
            .expect("test directory mode should be set");
        let uid = effective_uid();
        let regular = root.join("regular");
        fs::write(&regular, b"not a directory").expect("test file should be created");

        for access in [DirectoryAccess::Owned, DirectoryAccess::Private] {
            assert!(directory_is_safe(&root, uid, access));
            assert!(!directory_is_safe(&root, uid.wrapping_add(1), access));
            assert!(!directory_is_safe(&regular, uid, access));
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_group_readable_directory_is_owned_but_never_private() {
        let root =
            std::env::temp_dir().join(format!("rhyven-secure-dir-shared-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).expect("test directory should be created");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755))
            .expect("test directory mode should be set");
        let uid = effective_uid();

        // A shared XDG root such as ~/.local/state is normally 0755, so demanding 0700 of it
        // would disable storage on ordinary systems.
        assert!(directory_is_safe(&root, uid, DirectoryAccess::Owned));
        assert!(!directory_is_safe(&root, uid, DirectoryAccess::Private));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn literal_names_reject_traversal_and_separators() {
        assert!(literal_name("../socket").is_err());
        assert!(literal_name("socket/name").is_err());
        assert!(literal_name(".").is_err());
        assert!(literal_name("..").is_err());
        assert!(literal_name("").is_err());
        assert!(literal_name("history.v1").is_ok());
    }

    #[test]
    fn malformed_roots_are_rejected_before_opening() {
        assert!(!path_is_absolute("relative/state"));
        assert!(!path_is_absolute(""));
        assert!(path_is_absolute("/run/user/1000"));
    }

    #[test]
    fn atomic_replacement_uses_unique_temporaries_and_cleans_them() {
        let root = std::env::temp_dir().join(format!(
            "rhyven-atomic-write-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir(&root).expect("test directory should be created");
        let directory = File::open(&root).expect("test directory should open");

        atomic_replace_private(directory.as_raw_fd(), "choice", b"first").expect("first write");
        atomic_replace_private(directory.as_raw_fd(), "choice", b"second").expect("replacement");

        assert_eq!(
            fs::read(root.join("choice")).expect("stored value"),
            b"second"
        );
        let names: Vec<_> = fs::read_dir(&root)
            .expect("directory entries")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("choice")]);
        fs::remove_dir_all(root).expect("test cleanup");
    }

    #[test]
    fn a_missing_variable_reports_its_own_name() {
        let error = open_root("RHYVEN_TEST_ABSENT_ROOT", DirectoryAccess::Owned)
            .expect_err("variable is unset");
        assert!(error.contains("RHYVEN_TEST_ABSENT_ROOT"));
    }
}
