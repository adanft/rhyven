//! Opening and making archives, with `bsdtar`.
//!
//! The only module that knows the program. It is libarchive's own, which reads every common kind and
//! comes with the package manager of the systems this shell is for. It is run and not linked: what it
//! reads was made by strangers, and a parser that goes wrong takes its own process with it.
//!
//! By itself it writes nothing outside the folder it is given: not through `..`, an absolute name or
//! a link the archive brought. A test holds it to that. It is never let ask for a password, which it
//! would do on whatever terminal started this shell.

use super::file_ops::Reason;
use super::process::Helpers;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// What it can take apart, by the end of the name.
const KINDS: [&str; 16] = [
    ".zip",
    ".7z",
    ".rar",
    ".tar",
    ".tar.gz",
    ".tgz",
    ".tar.bz2",
    ".tbz2",
    ".tar.xz",
    ".txz",
    ".tar.zst",
    ".tzst",
    ".tar.lz4",
    ".tar.lzma",
    ".tar.lz",
    ".tar.Z",
];
/// The first thing it complains of says why. The rest is every file it happened to.
const MAX_COMPLAINT: usize = 4096;

pub(crate) fn is_archive(name: &str) -> bool {
    KINDS.iter().any(|kind| {
        let start = name.len().checked_sub(kind.len()).filter(|at| *at > 0);
        start
            .and_then(|at| name.get(at..))
            .is_some_and(|end| end.eq_ignore_ascii_case(kind))
    })
}

/// Takes `archive` apart into `folder`, which is there and empty. `go_on` is told how much of the
/// archive has been read and says whether to; false comes back once it said not to.
pub(crate) fn extract(
    archive: &Path,
    folder: &Path,
    mut go_on: impl FnMut(u64) -> bool,
) -> Result<bool, Reason> {
    let mut input = File::open(archive)?;
    if !input.metadata()?.is_file() {
        return Err(Reason::Special);
    }
    let mut command = bsdtar();
    command
        .args(["-x", "-f", "-", "--no-same-owner", "--no-same-permissions"])
        .args(["--no-acls", "--no-xattrs", "--no-fflags"])
        // One that is never right. Without it a protected archive has it ask.
        .args(["--passphrase", "?", "-C"])
        .arg(folder)
        .stdin(input.try_clone()?);
    // The two share one position, so how far it has read is how far this one is.
    run(command, |_| go_on(input.stream_position().unwrap_or(0)))
}

/// Makes a zip at `target`, where nothing is, of the `names` in `folder`.
pub(crate) fn compress(
    folder: &Path,
    names: &[&OsStr],
    target: &Path,
    mut go_on: impl FnMut(u64) -> bool,
) -> Result<bool, Reason> {
    let mut command = bsdtar();
    command
        .args(["-c", "--format", "zip", "-f"])
        .arg(target)
        .arg("-C")
        .arg(folder)
        // As a list, so that no name is taken for an option and there can be any number of them.
        .args(["--null", "-T", "-"])
        .stdin(listed(names)?);
    run(command, |process| go_on(read_by(process)))
}

fn bsdtar() -> Command {
    let mut command = Command::new("bsdtar");
    // Names are bytes in UTF-8 and what it says is in English, whatever the session speaks.
    command.env("LC_ALL", "C.UTF-8");
    command
}

fn run(command: Command, go_on: impl FnMut(u32) -> bool) -> Result<bool, Reason> {
    let finished = Helpers::default()
        .supervise(command, MAX_COMPLAINT, go_on)
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => Reason::NoArchiver,
            _ => error.into(),
        })?;
    match finished {
        None => Ok(false),
        Some((status, _)) if status.success() => Ok(true),
        Some((_, complaint)) => Err(reason(&String::from_utf8_lossy(&complaint))),
    }
}

/// The names in a file nobody else can see, one after a null.
fn listed(names: &[&OsStr]) -> io::Result<Stdio> {
    let mut list = Vec::new();
    for name in names {
        list.extend_from_slice(name.as_encoded_bytes());
        list.push(0);
    }
    let path = std::env::temp_dir().join(unique());
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    fs::remove_file(&path)?;
    file.write_all(&list)?;
    file.rewind()?;
    Ok(file.into())
}

fn unique() -> OsString {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("rhyven-names-{}-{next}", std::process::id()).into()
}

/// How much a process has read since it started, which here is nearly all file contents.
fn read_by(process: u32) -> u64 {
    fs::read_to_string(format!("/proc/{process}/io"))
        .ok()
        .and_then(|text| text.lines().next()?.strip_prefix("rchar: ")?.parse().ok())
        .unwrap_or(0)
}

/// What a person can do about the first thing it complained of.
fn reason(complaint: &str) -> Reason {
    let first = complaint.lines().next().unwrap_or_default();
    let first = first.strip_prefix("bsdtar: ").unwrap_or(first);
    let says = |part: &str| first.contains(part);
    if says("passphrase") || says("encrypted") || says("ncryption") {
        Reason::Locked
    } else if says("No space left") || says("Disk quota") {
        Reason::NoSpace
    } else if says("Unrecognized archive format") {
        Reason::NotAnArchive
    } else {
        Reason::Other(first.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_archive_is_told_by_the_end_of_its_name() {
        for name in ["a.zip", "A.ZIP", "año.tar.gz", "x.tgz", "b.7z", "c.rar"] {
            assert!(is_archive(name), "{name}");
        }
        for name in [".zip", "zip", "a.zip.txt", "a.gz", "ñ", "", "año"] {
            assert!(!is_archive(name), "{name}");
        }
    }

    #[test]
    fn a_complaint_becomes_something_a_person_can_act_on() {
        assert_eq!(
            reason("s.txt: Incorrect passphrase: Unknown error -1\nbsdtar: x"),
            Reason::Locked
        );
        assert_eq!(
            reason("s.txt: The file content is encrypted, but currently not supported"),
            Reason::Locked
        );
        assert_eq!(
            reason("bsdtar: Error opening archive: Unrecognized archive format"),
            Reason::NotAnArchive
        );
        assert_eq!(
            reason("a: Can't write: No space left on device"),
            Reason::NoSpace
        );
        assert_eq!(reason("bsdtar: odd"), Reason::Other("odd".into()));
    }
}
