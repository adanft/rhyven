//! Bounded nonblocking pipe reads for Wayland clipboard transfers.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const O_CLOEXEC: i32 = 0o2_000_000;
const O_NONBLOCK: i32 = 0o4_000;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;

unsafe extern "C" {
    fn pipe2(pipefd: *mut i32, flags: i32) -> i32;
    fn fcntl(fd: i32, command: i32, ...) -> i32;
    fn read(fd: i32, buffer: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}

/// A bounded clipboard source transfer advanced from the Wayland poll loop.
pub struct ClipboardWrite {
    write: OwnedFd,
    bytes: Vec<u8>,
    offset: usize,
}

impl ClipboardWrite {
    pub fn new(write: OwnedFd, bytes: Vec<u8>) -> Result<Self, String> {
        // SAFETY: `write` remains live. We only add nonblocking mode to its status flags.
        let flags = unsafe { fcntl(write.as_raw_fd(), F_GETFL) };
        if flags < 0
            // SAFETY: `write` remains live and `flags | O_NONBLOCK` is an fcntl status flag value.
            || unsafe { fcntl(write.as_raw_fd(), F_SETFL, flags | O_NONBLOCK) } < 0
        {
            return Err("unable to configure the clipboard source descriptor".into());
        }
        Ok(Self {
            write,
            bytes,
            offset: 0,
        })
    }

    pub fn fd(&self) -> i32 {
        self.write.as_raw_fd()
    }

    /// Returns true when the transfer is complete or terminally failed.
    pub fn consume(&mut self) -> bool {
        // SAFETY: `write` remains open and the remaining byte slice is valid for this call.
        let written = unsafe {
            write(
                self.write.as_raw_fd(),
                self.bytes[self.offset..].as_ptr(),
                self.bytes.len() - self.offset,
            )
        };
        if written < 0 {
            return !matches!(
                std::io::Error::last_os_error().kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
            );
        }
        let Ok(written) = usize::try_from(written) else {
            return true;
        };
        self.offset = self.offset.saturating_add(written);
        self.offset >= self.bytes.len()
    }
}

/// Result of consuming whatever clipboard bytes are currently available.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadProgress {
    Pending,
    Complete(Vec<u8>),
    TooLarge,
    Failed,
}

/// The read half of one clipboard transfer. The write half is sent to Wayland.
pub struct ClipboardRead {
    read: OwnedFd,
    bytes: Vec<u8>,
    limit: usize,
}

impl ClipboardRead {
    pub fn new(limit: usize) -> Result<(Self, OwnedFd), String> {
        let mut fds = [-1; 2];
        // SAFETY: `fds` has room for two descriptors. CLOEXEC prevents leaking either end.
        if unsafe { pipe2(fds.as_mut_ptr(), O_CLOEXEC) } != 0 {
            return Err("unable to create a clipboard transfer pipe".into());
        }
        // SAFETY: pipe2 returned two owned, valid file descriptors.
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        // SAFETY: pipe2 returned two owned, valid file descriptors.
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        // SAFETY: `read` remains live. We only add nonblocking mode to its status flags.
        let flags = unsafe { fcntl(read.as_raw_fd(), F_GETFL) };
        if flags < 0
            // SAFETY: `read` remains live and `flags | O_NONBLOCK` is an fcntl status flag value.
            || unsafe { fcntl(read.as_raw_fd(), F_SETFL, flags | O_NONBLOCK) } < 0
        {
            return Err("unable to configure the clipboard transfer pipe".into());
        }
        Ok((
            Self {
                read,
                bytes: Vec::new(),
                limit,
            },
            write,
        ))
    }

    pub fn fd(&self) -> i32 {
        self.read.as_raw_fd()
    }

    pub fn consume(&mut self) -> ReadProgress {
        let mut buffer = [0_u8; 8192];
        loop {
            // SAFETY: `buffer` is writable and `read` stays open for this call.
            let count = unsafe { read(self.read.as_raw_fd(), buffer.as_mut_ptr(), buffer.len()) };
            if count == 0 {
                return ReadProgress::Complete(std::mem::take(&mut self.bytes));
            }
            if count < 0 {
                let error = std::io::Error::last_os_error();
                return match error.kind() {
                    std::io::ErrorKind::WouldBlock => ReadProgress::Pending,
                    std::io::ErrorKind::Interrupted => continue,
                    _ => ReadProgress::Failed,
                };
            }
            let Ok(count) = usize::try_from(count) else {
                return ReadProgress::Failed;
            };
            let Some(new_len) = self.bytes.len().checked_add(count) else {
                return ReadProgress::TooLarge;
            };
            if new_len > self.limit {
                return ReadProgress::TooLarge;
            }
            self.bytes.extend_from_slice(&buffer[..count]);
        }
    }
}
