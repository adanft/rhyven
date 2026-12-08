//! Checking a password against PAM, from a child forked before this process became a shell.
//!
//! PAM is a stack of modules loaded into whichever process asks the question, and what those
//! modules do is the distribution's business: read the shadow file through a helper, talk to a
//! fingerprint daemon, count failures on disk. None of that belongs in the process that holds a
//! Wayland connection, an EGL context and every key the user types. swaylock settled the shape
//! years ago: fork a checker before connecting to anything, keep it on two pipes, and let the
//! rendering process know only that a password was accepted or was not. A lock that instead runs
//! PAM on a thread of its own process loses the lock surface to any module that hangs or
//! crashes; here that takes a child nothing else depends on.
//!
//! The child answers one question at a time. A request is a length and the bytes of a password;
//! a reply is one byte of outcome, a length, and a message the user may see. The password never
//! goes through an allocator the parent shares with anything else: on this side it lives in a
//! [`Secret`], one locked page that is zeroed by hand before it is given back, and is written to
//! the pipe from that page behind a header framed on the stack; on the child's side it lives in
//! a stack buffer zeroed after every attempt. Both processes are undumpable with no core file
//! allowed, so neither copy can be read out of a crash. PAM owns the copy it is handed in the
//! conversation and frees it itself, which is why that one is `calloc`'d rather than boxed.
//!
//! Each question is asked from a grandchild forked for it alone, so a module that crashes or is
//! killed mid-answer takes one process the checker was already waiting on, and the checker
//! answers for it. A checker that is itself gone cannot be replaced, because forking after this
//! process holds a Wayland connection is unsound; the lock reports the loss and the process
//! exiting is the recovery.
//!
//! This module is the only one that knows the libpam C ABI. Every number here is checked against
//! the header the library ships, because a wrong `PAM_PROMPT_ECHO_OFF` is a conversation that
//! hands the password to a prompt asking for something else.

use super::descriptor::{CLOEXEC, set_nonblocking};
use super::secret::wipe;
pub(crate) use super::secret::{PASSWORD_LIMIT, Secret};
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

/// The most bytes of a PAM message the child relays. A module that talks more than this is cut,
/// not trusted to size a frame.
const MESSAGE_LIMIT: usize = 512;

/// One request frame: a little-endian length and at most [`PASSWORD_LIMIT`] bytes after it.
const REQUEST_HEADER: usize = 4;
/// One reply frame: an outcome byte, a little-endian length, and at most [`MESSAGE_LIMIT`] bytes.
const REPLY_HEADER: usize = 5;
const REPLY_LIMIT: usize = REPLY_HEADER + MESSAGE_LIMIT;

/// Where the distribution would install this shell's own PAM service.
const SERVICE_FILE: &str = "/etc/pam.d/rhyven";

/// How long `Drop` gives the child to leave on its own before it is killed. The child exits on
/// the request pipe's EOF as soon as it is not inside `pam_authenticate`; a module's failure
/// delay is the one thing that keeps it longer, and that is a thing the loop must not wait for.
const CHILD_EXIT_GRACE: Duration = Duration::from_millis(100);
const CHILD_WAIT_STEP: Duration = Duration::from_millis(5);

// Linux-PAM's `_pam_types.h`, held against the installed header by a test below.
const PAM_SUCCESS: c_int = 0;
const PAM_PERM_DENIED: c_int = 6;
const PAM_AUTH_ERR: c_int = 7;
const PAM_CRED_INSUFFICIENT: c_int = 8;
const PAM_AUTHINFO_UNAVAIL: c_int = 9;
const PAM_USER_UNKNOWN: c_int = 10;
const PAM_MAXTRIES: c_int = 11;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
/// The prompt that shows what is typed, which is why the conversation refuses to answer it with
/// the password. Named here because the refusal has to recognise it, and because the test below
/// pins every number in this block against the header libpam installs.
#[allow(
    dead_code,
    reason = "the value the conversation refuses, pinned by the ABI test"
)]
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_REFRESH_CRED: c_int = 0x0010;

// Kernel ABI, the same numbers `mman-common.h`, `prctl.h`, `resource.h` and `waitflags.h` give.
const PR_SET_DUMPABLE: c_int = 4;
const RLIMIT_CORE: c_int = 4;
const RLIMIT_NOFILE: c_int = 7;
/// `close_range(2)`'s syscall number, unified across Linux architectures since Linux 5.9.
const SYS_CLOSE_RANGE: c_long = 436;
const WNOHANG: c_int = 1;
const SIGKILL: c_int = 9;
const PR_SET_PDEATHSIG: c_int = 1;
const EINTR: i32 = 4;
const EAGAIN: i32 = 11;

#[repr(C)]
struct PamMessage {
    style: c_int,
    text: *const c_char,
}

#[repr(C)]
struct PamResponse {
    text: *mut c_char,
    return_code: c_int,
}

type PamConversation = unsafe extern "C" fn(
    c_int,
    *const *const PamMessage,
    *mut *mut PamResponse,
    *mut c_void,
) -> c_int;

#[repr(C)]
struct PamConv {
    conversation: Option<PamConversation>,
    appdata: *mut c_void,
}

/// `pam_handle_t`, never dereferenced from this side.
enum PamHandle {}

#[repr(C)]
struct Passwd {
    name: *mut c_char,
    password: *mut c_char,
    uid: u32,
    gid: u32,
    gecos: *mut c_char,
    directory: *mut c_char,
    shell: *mut c_char,
}

#[repr(C)]
struct Rlimit {
    current: c_ulong,
    maximum: c_ulong,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conversation: *const PamConv,
        handle: *mut *mut PamHandle,
    ) -> c_int;
    fn pam_authenticate(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_setcred(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_end(handle: *mut PamHandle, status: c_int) -> c_int;
    fn pam_strerror(handle: *mut PamHandle, error: c_int) -> *const c_char;
}

#[link(name = "c")]
unsafe extern "C" {
    fn pipe2(descriptors: *mut c_int, flags: c_int) -> c_int;
    fn fork() -> c_int;
    fn read(fd: c_int, buffer: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buffer: *const c_void, count: usize) -> isize;
    fn waitpid(process: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn kill(process: c_int, signal: c_int) -> c_int;
    fn _exit(status: c_int) -> !;
    fn close(fd: c_int) -> c_int;
    fn getpid() -> c_int;
    fn getppid() -> c_int;
    fn prctl(option: c_int, argument: c_int) -> c_int;
    fn getrlimit(resource: c_int, limit: *mut Rlimit) -> c_int;
    fn setrlimit(resource: c_int, limit: *const Rlimit) -> c_int;
    fn syscall(number: c_long, ...) -> c_long;
    fn geteuid() -> u32;
    fn getpwuid_r(
        uid: u32,
        entry: *mut Passwd,
        buffer: *mut c_char,
        length: usize,
        result: *mut *mut Passwd,
    ) -> c_int;
    fn calloc(count: usize, size: usize) -> *mut c_void;
    fn free(pointer: *mut c_void);
}

/// Which `/etc/pam.d` stack the child asks.
///
/// This shell ships its own, one line that includes `login`, so a distribution can shape what a
/// screen unlock requires without touching what a console login does. Where nobody installed it,
/// `login` itself is the stack every user on the machine already authenticates through — never
/// `su`, whose stack is shaped for a different question and skips the failure counting a lock
/// screen exists to be under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServiceName {
    Rhyven,
    Login,
}

impl ServiceName {
    /// The stack to use on this machine.
    pub(crate) fn detect() -> Self {
        Self::detect_with(|path| Path::new(path).is_file())
    }

    fn detect_with(installed: impl Fn(&str) -> bool) -> Self {
        if installed(SERVICE_FILE) {
            Self::Rhyven
        } else {
            Self::Login
        }
    }

    /// The name `pam_start` is given.
    pub(crate) fn as_cstr(self) -> &'static CStr {
        match self {
            Self::Rhyven => c"rhyven",
            Self::Login => c"login",
        }
    }

    /// Whether this is the stand-in rather than the stack this shell ships, so the caller can say
    /// so once in the log and the operator knows which file to install.
    pub(crate) fn fell_back(self) -> bool {
        self == Self::Login
    }
}

/// What the child said about one password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The stack accepted it.
    Accepted,
    /// The stack refused it, with what it said — wrong password, too many attempts, an account
    /// it does not know.
    Rejected(String),
    /// The question could not be asked: the stack is misconfigured, a module failed, or the
    /// child is gone.
    Failed(String),
}

const OUTCOME_ACCEPTED: u8 = 0;
const OUTCOME_REJECTED: u8 = 1;
const OUTCOME_FAILED: u8 = 2;

impl Outcome {
    fn code(&self) -> u8 {
        match self {
            Self::Accepted => OUTCOME_ACCEPTED,
            Self::Rejected(_) => OUTCOME_REJECTED,
            Self::Failed(_) => OUTCOME_FAILED,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Accepted => "",
            Self::Rejected(message) | Self::Failed(message) => message,
        }
    }

    fn from_frame(code: u8, message: &[u8]) -> Option<Self> {
        let message = String::from_utf8_lossy(message).into_owned();
        match code {
            OUTCOME_ACCEPTED => Some(Self::Accepted),
            OUTCOME_REJECTED => Some(Self::Rejected(message)),
            OUTCOME_FAILED => Some(Self::Failed(message)),
            _ => None,
        }
    }
}

/// Numbers one submission so a reply that arrives after the field was cleared and typed into
/// again is recognised as the old question's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Generation(u32);

impl Generation {
    /// A number for a question no checker asked, so a model can be told an answer in a test.
    #[cfg(test)]
    pub(crate) const fn nth(value: u32) -> Self {
        Self(value)
    }
}

/// The header announcing a password of `len` bytes, or `None` when that is over the limit. The
/// bytes themselves are never framed into a buffer: they are written from the locked page.
fn request_header(len: usize) -> Option<[u8; REQUEST_HEADER]> {
    if len > PASSWORD_LIMIT {
        return None;
    }
    Some(u32::try_from(len).ok()?.to_le_bytes())
}

/// The password length a request header announces, or `None` when it is over the limit.
fn decode_request_length(header: [u8; REQUEST_HEADER]) -> Option<usize> {
    let length = usize::try_from(u32::from_le_bytes(header)).ok()?;
    (length <= PASSWORD_LIMIT).then_some(length)
}

/// Frames an outcome for the reply pipe, cutting the message at the limit.
fn encode_reply(outcome: &Outcome) -> Vec<u8> {
    let message = truncated(outcome.message().as_bytes(), MESSAGE_LIMIT);
    let length = u32::try_from(message.len()).unwrap_or(0);
    let mut frame = Vec::with_capacity(REPLY_HEADER + message.len());
    frame.push(outcome.code());
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(message);
    frame
}

/// One complete reply at the front of `bytes`, with how many bytes it took, or `None` while more
/// are needed. A header announcing more than the limit is a broken child, answered as a failure
/// that consumes everything so the stream does not wait forever on bytes that will not come.
fn decode_reply(bytes: &[u8]) -> Option<(Outcome, usize)> {
    if bytes.len() < REPLY_HEADER {
        return None;
    }
    let mut header = [0_u8; 4];
    header.copy_from_slice(&bytes[1..REPLY_HEADER]);
    let length = usize::try_from(u32::from_le_bytes(header)).unwrap_or(usize::MAX);
    if length > MESSAGE_LIMIT {
        return Some((
            Outcome::Failed("authentication helper sent a malformed reply".to_owned()),
            bytes.len(),
        ));
    }
    let end = REPLY_HEADER + length;
    if bytes.len() < end {
        return None;
    }
    let outcome = Outcome::from_frame(bytes[0], &bytes[REPLY_HEADER..end]).unwrap_or_else(|| {
        Outcome::Failed("authentication helper sent an unknown outcome".to_owned())
    });
    Some((outcome, end))
}

/// The longest prefix of `bytes` within `limit` that ends on a character boundary.
fn truncated(bytes: &[u8], limit: usize) -> &[u8] {
    if bytes.len() <= limit {
        return bytes;
    }
    let mut end = limit;
    while end > 0 && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
        end -= 1;
    }
    &bytes[..end]
}

/// The checker child and the two pipes to it.
///
/// Spawned before this process connects to anything, so the child inherits no display, no GPU
/// context and no thread — only the descriptors it needs, which is why forking it is sound at
/// that moment and would not be later. That is also why a checker that has [`exited`] is not
/// replaced: the caller logs it, tells the user the unlock path is gone, and the process ending
/// is what brings a working one back.
///
/// [`exited`]: Self::exited
pub(crate) struct Authenticator {
    request: Option<OwnedFd>,
    reply: OwnedFd,
    child: c_int,
    next: u32,
    pending: VecDeque<Generation>,
    buffered: Vec<u8>,
    exited: bool,
}

impl Authenticator {
    /// Forks the checker for the current user against `service`.
    ///
    /// `None` when the user has no passwd entry, a pipe cannot be made, or the fork is refused.
    /// A lock that cannot ask its question has no way to be opened, so a caller that gets `None`
    /// must not lock.
    pub(crate) fn spawn(service: ServiceName) -> Option<Self> {
        Self::spawn_for(service.as_cstr())
    }

    fn spawn_for(service: &CStr) -> Option<Self> {
        let user = current_user()?;
        let (request_read, request_write) = pipe()?;
        let (reply_read, reply_write) = pipe()?;
        // Before the fork so both sides carry it: the parent holds the typed password too.
        harden();
        // The checker must know the owner's PID even if the owner exits before the child gets to
        // install its parent-death signal; reading getppid() only in the child would race reparenting.
        let owner = unsafe { getpid() };
        // SAFETY: fork itself is a single call; what makes it sound is the caller's contract that
        // no thread exists yet, so the child has no lock left held by a thread it did not get.
        let child = unsafe { fork() };
        if child < 0 {
            return None;
        }
        if child == 0 {
            drop(request_write);
            drop(reply_read);
            child_main(service, &user, &request_read, &reply_write, owner);
        }
        drop(request_read);
        drop(reply_write);
        if !set_nonblocking(reply_read.as_raw_fd()) {
            // The child is already running; dropping the request end sends it home.
            drop(request_write);
            reap(child, CHILD_EXIT_GRACE);
            return None;
        }
        Some(Self {
            request: Some(request_write),
            reply: reply_read,
            child,
            next: 0,
            pending: VecDeque::new(),
            buffered: Vec::with_capacity(REPLY_LIMIT),
            exited: false,
        })
    }

    /// A checker that is already gone, made without a fork: no child to reap, no request pipe to
    /// write to, and a reply pipe whose writer is closed. `submit` refuses it as it refuses any
    /// checker that has exited, so a test can hold a session that cannot be opened.
    #[cfg(test)]
    pub(crate) fn gone() -> Option<Self> {
        let (reply, _writer) = pipe()?;
        Some(Self {
            request: None,
            reply,
            child: 0,
            next: 0,
            pending: VecDeque::new(),
            buffered: Vec::new(),
            exited: true,
        })
    }

    /// Asks the child about `password`, numbering the question.
    ///
    /// `None` when the child is gone or the pipe refuses the frame; the caller then has no
    /// answer coming and should say so. The header goes first from the stack, then the bytes
    /// straight from the locked page: no copy of the password is made on this side.
    pub(crate) fn submit(&mut self, password: &Secret) -> Option<Generation> {
        if self.exited {
            return None;
        }
        let request = self.request.as_ref()?;
        let header = request_header(password.len())?;
        write_all(request.as_raw_fd(), &header)?;
        write_all(request.as_raw_fd(), password.as_bytes())?;
        let generation = Generation(self.next);
        self.next = self.next.wrapping_add(1);
        self.pending.push_back(generation);
        Some(generation)
    }

    /// The descriptor to poll for a reply.
    pub(crate) fn fd(&self) -> RawFd {
        self.reply.as_raw_fd()
    }

    /// Whether the checker is gone for good: it closed its pipe, or stopped speaking the protocol.
    /// No further question will be answered, and `submit` refuses them.
    pub(crate) fn exited(&self) -> bool {
        self.exited
    }

    /// Dispatches readiness from the session's poll without waiting for a reply.
    pub(crate) fn drain_ready(&mut self, revents: i16) -> Option<(Generation, Outcome)> {
        use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL};

        if revents & (POLLIN | POLLHUP | POLLERR | POLLNVAL) == 0 {
            return None;
        }
        // An invalid descriptor must never be read. Already buffered replies still precede
        // failures for unanswered questions, just as they do after EOF.
        if revents & POLLNVAL != 0 {
            self.exited = true;
        }
        let answer = self.drain();
        if answer.is_some() || revents & (POLLHUP | POLLERR | POLLNVAL) == 0 {
            return answer;
        }
        // Drain readable bytes before retiring a terminal source. Even if a terminal error
        // read returns EAGAIN, it cannot leave this source in the session's next poll set.
        self.exited = true;
        self.drain()
    }

    /// The next reply, if a whole one has arrived. A child that closed its end without answering
    /// fails every question still pending, once each, and never blocks.
    ///
    /// The pipe is read only while no whole frame sits at the front of the buffer, and
    /// `decode_reply` swallows a header announcing more than a frame may hold, so the buffer
    /// never carries more than one incomplete frame plus one read; replies the pipe coalesced
    /// are handed out one call at a time.
    fn drain(&mut self) -> Option<(Generation, Outcome)> {
        loop {
            if let Some((outcome, used)) = decode_reply(&self.buffered) {
                self.buffered.drain(..used);
                let generation = self.pending.pop_front()?;
                return Some((generation, outcome));
            }
            if self.exited {
                let generation = self.pending.pop_front()?;
                return Some((
                    generation,
                    Outcome::Failed("authentication helper exited".to_owned()),
                ));
            }
            let mut chunk = [0_u8; REPLY_LIMIT];
            // SAFETY: `chunk` is writable for its whole length and the descriptor is this
            // value's own non-blocking pipe end.
            let received = unsafe {
                read(
                    self.reply.as_raw_fd(),
                    chunk.as_mut_ptr().cast(),
                    chunk.len(),
                )
            };
            match received {
                0 => self.exited = true,
                received if received > 0 => {
                    let received = usize::try_from(received).unwrap_or(0);
                    self.buffered.extend_from_slice(&chunk[..received]);
                }
                _ => {
                    let error = std::io::Error::last_os_error().raw_os_error();
                    if error == Some(EINTR) {
                        continue;
                    }
                    if error != Some(EAGAIN) {
                        self.exited = true;
                    }
                    if !self.exited {
                        return None;
                    }
                }
            }
        }
    }
}

impl Drop for Authenticator {
    fn drop(&mut self) {
        // Closing the request pipe is the child's signal to leave; the reply end follows with the
        // struct. The wait is bounded because the child may be mid-conversation with a module
        // that sleeps on failure, and the loop this drop runs on has a screen to keep.
        self.request.take();
        if self.child > 0 {
            reap(self.child, CHILD_EXIT_GRACE);
        }
    }
}

/// Waits for `child` up to `grace`, then kills it and waits for that, so nothing is left a zombie.
fn reap(child: c_int, grace: Duration) {
    let deadline = Instant::now() + grace;
    loop {
        let mut status = 0;
        // SAFETY: `child` is a pid this process forked and has not yet waited on.
        let waited = unsafe { waitpid(child, &mut status, WNOHANG) };
        if waited == child || (waited < 0 && errno() != EINTR) {
            return;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(CHILD_WAIT_STEP);
    }
    // The checker owns any PAM grandchild. Its PDEATHSIG kills that process when this final
    // signal kills the checker, without a handler or shared PID state in the checker. The
    // checker PID is still our unreaped child, so it cannot have been reused here. The outer
    // parent cannot waitpid a grandchild reparented after checker death; init or a subreaper owns
    // that final zombie cleanup.
    // SAFETY: still this process's unreaped child, so the pid cannot be reused; a blocking wait
    // after SIGKILL returns as soon as the kernel has torn the checker down.
    unsafe {
        let _ = kill(child, SIGKILL);
        let mut status = 0;
        while waitpid(child, &mut status, 0) < 0 && errno() == EINTR {}
    }
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Both ends of a close-on-exec pipe, read end first.
fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut descriptors = [-1_i32; 2];
    // SAFETY: `descriptors` is writable for the two ints pipe2 fills.
    if unsafe { pipe2(descriptors.as_mut_ptr(), CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: both descriptors were just created by pipe2 and are handed to an owner once each.
    let (read_end, write_end) = unsafe {
        (
            OwnedFd::from_raw_fd(descriptors[0]),
            OwnedFd::from_raw_fd(descriptors[1]),
        )
    };
    Some((read_end, write_end))
}

/// The login name of the effective user, from the passwd database.
fn current_user() -> Option<CString> {
    let mut entry = Passwd {
        name: ptr::null_mut(),
        password: ptr::null_mut(),
        uid: 0,
        gid: 0,
        gecos: ptr::null_mut(),
        directory: ptr::null_mut(),
        shell: ptr::null_mut(),
    };
    let mut buffer = vec![0_u8; 4096];
    let mut result: *mut Passwd = ptr::null_mut();
    // SAFETY: geteuid takes nothing; getpwuid_r writes only into `entry`, into `buffer` for its
    // declared length, and into `result`, all of which outlive the call.
    let status = unsafe {
        getpwuid_r(
            geteuid(),
            &mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() || entry.name.is_null() {
        return None;
    }
    // SAFETY: `name` points into `buffer`, which is still alive, at a NUL-terminated string.
    let name = unsafe { CStr::from_ptr(entry.name) };
    (!name.is_empty()).then(|| name.to_owned())
}

/// Writes the whole frame, retrying short writes and interruptions; `None` on any other error.
fn write_all(fd: RawFd, mut bytes: &[u8]) -> Option<()> {
    while !bytes.is_empty() {
        // SAFETY: `bytes` is readable for its length and `fd` is an open descriptor of the caller.
        let written = unsafe { write(fd, bytes.as_ptr().cast(), bytes.len()) };
        if written < 0 {
            if errno() == EINTR {
                continue;
            }
            return None;
        }
        let written = usize::try_from(written).ok()?;
        bytes = &bytes[written..];
    }
    Some(())
}

/// Fills `buffer` from a blocking descriptor; `None` on EOF or error before it is full.
fn read_exact(fd: RawFd, buffer: &mut [u8]) -> Option<()> {
    let mut filled = 0;
    while filled < buffer.len() {
        // SAFETY: the slice past `filled` is writable for the remaining length.
        let received = unsafe {
            read(
                fd,
                buffer.as_mut_ptr().add(filled).cast(),
                buffer.len() - filled,
            )
        };
        if received < 0 {
            if errno() == EINTR {
                continue;
            }
            return None;
        }
        if received == 0 {
            return None;
        }
        filled += usize::try_from(received).ok()?;
    }
    Some(())
}

// ---- the child ----------------------------------------------------------------------------

/// Arms a parent-death signal, then says whether the parent captured before the fork is still
/// this process's parent. The order closes the race where the parent dies before this process
/// gets scheduled: either the signal was armed while the parent was alive and will fire, or the
/// changed parent PID says it is already gone and the child can leave without doing work.
///
/// A `prctl` that fails is not the parent's death and is not fatal here. The signal is a second
/// line behind `reap`'s own SIGKILL, and one the kernel drops by itself the moment a PAM module
/// changes this process's uid, so nothing may depend on its being armed. A checker that refused
/// to start over it would not make `spawn` answer `None` — the fork has already succeeded — so
/// the lock would go up with nobody to ask, which is the failure `spawn`'s `None` exists to
/// prevent.
fn arm_parent_death_signal(parent: c_int, signal: c_int) -> bool {
    // SAFETY: prctl reads two scalar arguments and changes only this process's death notification.
    let _ = unsafe { prctl(PR_SET_PDEATHSIG, signal) };
    // SAFETY: getppid takes no arguments and returns this process's current parent PID.
    unsafe { getppid() == parent }
}

/// What the conversation callback is handed: where the password is, and where to keep the last
/// thing a module said was wrong.
struct Conversation {
    password: *const u8,
    len: usize,
    error: [u8; MESSAGE_LIMIT],
    error_len: usize,
}

/// Closes everything this child inherited except the two pipes it answers on.
///
/// A fork copies every open descriptor, and a checker has no business holding any of them: not
/// the display it must never touch, not the log it must never write, and not the guard file whose
/// whole meaning is that it is released when the lock ends. `run()` forks before it opens any of
/// those, so in this shell the set is nearly empty — but "nearly" is a property of a call order
/// somebody could change, and an inherited claim outliving its holder is the exact failure the
/// guard's ordering rule exists to prevent.
///
/// PAM modules run in this process afterwards, which is the other half of the reason: whatever
/// they do, they do it holding nothing of the shell's.
/// Inclusive descriptor ranges above stderr that exclude `request` and `reply`.
fn close_ranges(request: RawFd, reply: RawFd) -> [(c_uint, c_uint); 3] {
    const FIRST: c_uint = 3;
    let first_keep = c_uint::try_from(request.min(reply))
        .ok()
        .filter(|fd| *fd >= FIRST);
    let second_keep = c_uint::try_from(request.max(reply))
        .ok()
        .filter(|fd| *fd >= FIRST);
    match (first_keep, second_keep) {
        (Some(lo), Some(hi)) if lo == hi => [(FIRST, lo - 1), (lo + 1, c_uint::MAX), (1, 0)],
        (Some(lo), Some(hi)) => [(FIRST, lo - 1), (lo + 1, hi - 1), (hi + 1, c_uint::MAX)],
        (None, Some(hi)) => [(FIRST, hi - 1), (hi + 1, c_uint::MAX), (1, 0)],
        (Some(lo), None) => [(FIRST, lo - 1), (lo + 1, c_uint::MAX), (1, 0)],
        (None, None) => [(FIRST, c_uint::MAX), (1, 0), (1, 0)],
    }
}

fn close_between(first: c_uint, last: c_uint) {
    const NO_FLAGS: c_uint = 0;
    // SAFETY: `close_range(2)` closes open descriptors in `[first, last]` and skips unused slots.
    if unsafe { syscall(SYS_CLOSE_RANGE, first, last, NO_FLAGS) } == 0 {
        return;
    }
    let mut limit = Rlimit {
        current: 0,
        maximum: 0,
    };
    // SAFETY: `limit` is a live `struct rlimit` for the duration of the call.
    if unsafe { getrlimit(RLIMIT_NOFILE, &mut limit) } != 0 {
        limit.current = MAX_INHERITED_FD as c_ulong;
    }
    let end = c_uint::try_from(limit.current).unwrap_or(c_uint::MAX);
    for fd in first..end.min(last.saturating_add(1)) {
        if let Ok(fd) = RawFd::try_from(fd) {
            // SAFETY: closing a descriptor that was never open answers EBADF and changes nothing.
            unsafe { close(fd) };
        }
    }
}

fn shed_inherited(request: RawFd, reply: RawFd) {
    for (first, last) in close_ranges(request, reply) {
        if first <= last {
            close_between(first, last);
        }
    }
}

/// Fallback ceiling when both `close_range(2)` and `getrlimit(RLIMIT_NOFILE)` are unavailable.
const MAX_INHERITED_FD: RawFd = 1024;

/// The child's whole life: answer requests until the request pipe closes, then leave without
/// running anything the parent set up.
fn child_main(service: &CStr, user: &CStr, request: &OwnedFd, reply: &OwnedFd, owner: c_int) -> ! {
    // A parent that is already gone has nobody to answer; leave before touching PAM.
    if !arm_parent_death_signal(owner, SIGKILL) {
        // SAFETY: _exit ends the child without atexit handlers or destructors, which belong to
        // the parent.
        unsafe { _exit(1) }
    }
    shed_inherited(request.as_raw_fd(), reply.as_raw_fd());
    // A panic must not unwind into the parent's frames in a process that is not the parent.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut password = [0_u8; PASSWORD_LIMIT];
        loop {
            let mut header = [0_u8; REQUEST_HEADER];
            if read_exact(request.as_raw_fd(), &mut header).is_none() {
                break;
            }
            let Some(len) = decode_request_length(header) else {
                break;
            };
            if read_exact(request.as_raw_fd(), &mut password[..len]).is_none() {
                break;
            }
            let answered = ask_contained(service, user, &password[..len], reply);
            wipe(password.as_mut_ptr(), len);
            if !answered {
                break;
            }
        }
        wipe(password.as_mut_ptr(), PASSWORD_LIMIT);
    }));
    // SAFETY: _exit ends the child without atexit handlers or destructors, which belong to the
    // parent whose memory this process is a copy of.
    unsafe { _exit(0) }
}

/// No core file and no ptrace from a same-user process, for the parent and every process it
/// forks: a password in either memory is not to be read by anything but PAM.
fn harden() {
    let none = Rlimit {
        current: 0,
        maximum: 0,
    };
    // SAFETY: PR_SET_DUMPABLE reads one integer argument, the same shape audio's declaration
    // gives the call; setrlimit reads `none` for the duration of the call.
    unsafe {
        let _ = prctl(PR_SET_DUMPABLE, 0);
        let _ = setrlimit(RLIMIT_CORE, &none);
    }
}

/// Asks one question from a grandchild, so a module that crashes takes only that process, and
/// answers on its behalf when it did not. `true` when a reply reached the pipe from either.
fn ask_contained(service: &CStr, user: &CStr, password: &[u8], reply: &OwnedFd) -> bool {
    let fd = reply.as_raw_fd();
    let failed = |message: &str| write_all(fd, &encode_reply(&Outcome::Failed(message.to_owned())));
    // SAFETY: the checker has no thread, so the grandchild inherits nothing half-held.
    let checker = unsafe { getpid() };
    let grandchild = unsafe { fork() };
    if grandchild < 0 {
        return failed("cannot start an authentication checker").is_some();
    }
    if grandchild == 0 {
        // A checker that is already gone has nobody to answer; leave before touching PAM.
        if !arm_parent_death_signal(checker, SIGKILL) {
            // SAFETY: _exit ends the child without atexit handlers or destructors, which belong
            // to the checker.
            unsafe { _exit(1) }
        }
        // A panic here must become a nonzero exit, never the checker's own clean one below.
        let written = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            write_all(fd, &encode_reply(&authenticate(service, user, password))).is_some()
        }))
        .unwrap_or(false);
        // SAFETY: the grandchild ends here without destructors, which belong to the checker.
        unsafe { _exit(if written { 0 } else { 1 }) }
    }
    let mut status = 0;
    // SAFETY: `grandchild` is this process's unreaped child. Its PDEATHSIG makes it terminate
    // if the checker is killed before this wait completes.
    while unsafe { waitpid(grandchild, &mut status, 0) } < 0 {
        if errno() != EINTR {
            return failed("authentication checker crashed").is_some();
        }
    }
    exited_cleanly(status) || failed("authentication checker crashed").is_some()
}

/// `WIFEXITED` with a zero `WEXITSTATUS`: the grandchild wrote its reply and said so.
fn exited_cleanly(status: c_int) -> bool {
    status & 0x7f == 0 && (status >> 8) & 0xff == 0
}

/// One `pam_start`/`pam_authenticate`/`pam_end` round.
fn authenticate(service: &CStr, user: &CStr, password: &[u8]) -> Outcome {
    let mut conversation = Conversation {
        password: password.as_ptr(),
        len: password.len(),
        error: [0; MESSAGE_LIMIT],
        error_len: 0,
    };
    let conv = PamConv {
        conversation: Some(converse),
        appdata: (&raw mut conversation).cast(),
    };
    let mut handle: *mut PamHandle = ptr::null_mut();
    // SAFETY: the strings are NUL-terminated and outlive the call; `conv` and `conversation`
    // live until pam_end below, which is the last call that may reach the callback.
    let started = unsafe { pam_start(service.as_ptr(), user.as_ptr(), &conv, &mut handle) };
    if started != PAM_SUCCESS || handle.is_null() {
        return Outcome::Failed(pam_message(ptr::null_mut(), started));
    }
    // SAFETY: `handle` was just produced by a successful pam_start.
    let status = unsafe { pam_authenticate(handle, 0) };
    if status == PAM_SUCCESS {
        // Best-effort credential refresh (matching swaylock): keeps Kerberos/keyring credentials
        // fresh after unlock without failing unlock when a module has no credentials to refresh,
        // and without invoking `pam_acct_mgmt` against minimal `auth`-only `/etc/pam.d/rhyven`
        // stacks that would fall through to `/etc/pam.d/other`'s `pam_deny.so`.
        // SAFETY: `handle` is live and authentication just succeeded.
        let _ = unsafe { pam_setcred(handle, PAM_REFRESH_CRED) };
    }
    let message = if conversation.error_len > 0 {
        String::from_utf8_lossy(&conversation.error[..conversation.error_len]).into_owned()
    } else {
        pam_message(handle, status)
    };
    // SAFETY: the same handle, ended exactly once with the status the stack produced.
    let _ = unsafe { pam_end(handle, status) };
    match status {
        PAM_SUCCESS => Outcome::Accepted,
        PAM_AUTH_ERR
        | PAM_MAXTRIES
        | PAM_PERM_DENIED
        | PAM_CRED_INSUFFICIENT
        | PAM_USER_UNKNOWN
        | PAM_AUTHINFO_UNAVAIL => Outcome::Rejected(message),
        _ => Outcome::Failed(message),
    }
}

/// libpam's own words for a status.
fn pam_message(handle: *mut PamHandle, status: c_int) -> String {
    // SAFETY: pam_strerror accepts a null handle and returns a static string for any status.
    let text = unsafe { pam_strerror(handle, status) };
    if text.is_null() {
        return format!("PAM error {status}");
    }
    // SAFETY: a non-null return is a NUL-terminated static string.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

/// The conversation: the password for the no-echo prompt only, the last error kept, information
/// ignored. An echo-on prompt asks for something that is not a secret — a user name, a token
/// serial — and modules log or forward what they are told there, so it is refused rather than
/// answered with the password.
///
/// Linux-PAM hands the messages as an array of pointers and expects one `calloc`'d array of
/// responses it will free, each answer `malloc`'d and freed the same way. Nothing here may
/// panic: this is called from C on the child's only thread.
unsafe extern "C" fn converse(
    count: c_int,
    messages: *const *const PamMessage,
    responses: *mut *mut PamResponse,
    appdata: *mut c_void,
) -> c_int {
    let Ok(count) = usize::try_from(count) else {
        return PAM_CONV_ERR;
    };
    if count == 0 || messages.is_null() || responses.is_null() || appdata.is_null() {
        return PAM_CONV_ERR;
    }
    // SAFETY: `appdata` is the `Conversation` `authenticate` registered, alive until pam_end.
    let conversation = unsafe { &mut *appdata.cast::<Conversation>() };
    // SAFETY: calloc returns either null or `count` zeroed responses.
    let replies = unsafe { calloc(count, size_of::<PamResponse>()) }.cast::<PamResponse>();
    if replies.is_null() {
        return PAM_CONV_ERR;
    }
    for index in 0..count {
        // SAFETY: PAM promises `count` message pointers; each is checked before it is read.
        let message = unsafe { *messages.add(index) };
        if message.is_null() {
            release(replies, count);
            return PAM_CONV_ERR;
        }
        // SAFETY: a non-null message is a PamMessage PAM owns for the duration of the call.
        let (style, text) = unsafe { ((*message).style, (*message).text) };
        match style {
            PAM_PROMPT_ECHO_OFF => {
                // SAFETY: one more than the length for the terminator; a null is handled.
                let copy = unsafe { calloc(conversation.len + 1, 1) }.cast::<u8>();
                if copy.is_null() {
                    release(replies, count);
                    return PAM_CONV_ERR;
                }
                // SAFETY: `password` is readable for `len` bytes and `copy` writable for one more;
                // the reply slot at `index` is inside the array calloc sized.
                unsafe {
                    ptr::copy_nonoverlapping(conversation.password, copy, conversation.len);
                    (*replies.add(index)).text = copy.cast();
                }
            }
            PAM_ERROR_MSG => {
                if !text.is_null() {
                    // SAFETY: a non-null message text is NUL-terminated for the call.
                    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
                    let kept = truncated(bytes, MESSAGE_LIMIT);
                    conversation.error[..kept.len()].copy_from_slice(kept);
                    conversation.error_len = kept.len();
                }
            }
            PAM_TEXT_INFO => {}
            // PAM_PROMPT_ECHO_ON among them, deliberately.
            _ => {
                release(replies, count);
                return PAM_CONV_ERR;
            }
        }
    }
    // SAFETY: `responses` is the out-pointer PAM gave for the array it now owns.
    unsafe { *responses = replies };
    PAM_SUCCESS
}

/// Frees a half-built response array on the way out of a failed conversation, wiping any
/// password copies before returning them to the allocator.
fn release(replies: *mut PamResponse, count: usize) {
    for index in 0..count {
        // SAFETY: each slot is inside the array; a text is either null or NUL-terminated and
        // `calloc`'d above.
        unsafe {
            let text = (*replies.add(index)).text;
            if !text.is_null() {
                let len = CStr::from_ptr(text).to_bytes().len();
                wipe(text.cast(), len);
                free(text.cast());
            }
        }
    }
    // SAFETY: `replies` was calloc'd above and nothing else holds it.
    unsafe { free(replies.cast()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL, PollFd, poll};

    fn reply_fixture() -> (Authenticator, OwnedFd) {
        let (reply, writer) = pipe().unwrap();
        assert!(set_nonblocking(reply.as_raw_fd()));
        (
            Authenticator {
                request: None,
                reply,
                child: 0,
                next: 2,
                pending: VecDeque::from([Generation(0), Generation(1)]),
                buffered: Vec::new(),
                exited: false,
            },
            writer,
        )
    }

    fn reply_readiness(authenticator: &Authenticator) -> i16 {
        let mut fd = PollFd {
            fd: authenticator.fd(),
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: one writable PollFd, with a zero timeout; no process or service is involved.
        assert!(unsafe { poll(&mut fd, 1, 0) } >= 0);
        fd.revents
    }

    /// How long a test waits for a dropped writer's hangup to reach the reply end.
    const HANGUP_DEADLINE: Duration = Duration::from_secs(10);

    /// The reply end's readiness once its hangup has arrived; panics if it never does.
    ///
    /// Dropping the fixture's writer closes this process's copy, not every copy. A descriptor
    /// belongs to the process, and the harness runs the other tests of this binary on threads
    /// beside this one — some of which fork children that pause, wait on a pipe, or have not
    /// reached `exec` yet. Each such fork copies the writer if it is open at that instant, and the
    /// pipe hangs up only when the last copy is gone: read at once, it says `0`, or `POLLIN` alone
    /// over a reply, about one run in fifteen at thirty-two threads. Those children end on their
    /// own, so waiting for the hangup is bounded; and a poll asking for no event wakes only on
    /// `POLLHUP`, `POLLERR` or `POLLNVAL`, so bytes already in the pipe do not end the wait early.
    fn hung_up_readiness(authenticator: &Authenticator) -> i16 {
        let deadline = Instant::now() + HANGUP_DEADLINE;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "the reply pipe never hung up");
            let millis = i32::try_from(remaining.as_millis())
                .unwrap_or(i32::MAX)
                .max(1);
            let mut fd = PollFd {
                fd: authenticator.fd(),
                events: 0,
                revents: 0,
            };
            // SAFETY: one writable PollFd, with a bounded timeout; no service is involved.
            let result = unsafe { poll(&mut fd, 1, millis) };
            assert!(result >= 0 || errno() == EINTR);
            if fd.revents & POLLHUP != 0 {
                return reply_readiness(authenticator);
            }
        }
    }

    #[test]
    fn checker_readiness_empty_hangup_fails_pending_once_and_retires() {
        use crate::features::lockscreen::model::{Effect, Event, Lockscreen, Phase};

        let (mut authenticator, writer) = reply_fixture();
        let mut model = Lockscreen::new("fixture", None, None).unwrap();
        model.handle(Event::Locked);
        model.submitted(Generation(0));
        assert_eq!(model.phase(), Phase::Checking(Generation(0)));
        drop(writer);
        let ready = hung_up_readiness(&authenticator);
        assert_eq!(ready, POLLHUP, "an empty closed pipe has no POLLIN");
        for generation in [Generation(0), Generation(1)] {
            let answer = authenticator.drain_ready(ready);
            assert!(matches!(answer, Some((id, Outcome::Failed(_))) if id == generation));
            let (id, outcome) = answer.unwrap();
            assert_ne!(model.handle(Event::Outcome(id, outcome)), Effect::Unlock);
        }
        assert_eq!(model.phase(), Phase::Locked);
        assert!(
            authenticator.exited(),
            "the session must stop polling this checker"
        );
        assert_eq!(authenticator.drain_ready(ready), None);
        assert!(authenticator.submit(&Secret::new().unwrap()).is_none());
    }

    #[test]
    fn checker_readiness_idle_hangup_retires_without_an_outstanding_question() {
        let (mut authenticator, writer) = reply_fixture();
        authenticator.pending.clear();
        drop(writer);
        assert_eq!(
            authenticator.drain_ready(hung_up_readiness(&authenticator)),
            None
        );
        assert!(authenticator.exited());
    }

    #[test]
    fn checker_readiness_delivers_reply_before_hangup_failure() {
        let (mut authenticator, writer) = reply_fixture();
        write_all(writer.as_raw_fd(), &encode_reply(&Outcome::Accepted)).unwrap();
        drop(writer);
        let ready = hung_up_readiness(&authenticator);
        assert_eq!(ready, POLLIN | POLLHUP);
        assert_eq!(
            authenticator.drain_ready(ready),
            Some((Generation(0), Outcome::Accepted))
        );
        assert!(matches!(
            authenticator.drain_ready(ready),
            Some((Generation(1), Outcome::Failed(_)))
        ));
        assert_eq!(authenticator.drain_ready(ready), None);
        assert!(authenticator.exited());
    }

    #[test]
    fn checker_readiness_terminal_flags_retire_even_without_readable_bytes() {
        // Synthetic terminal flags keep descriptor ownership valid; never close a borrowed FD
        // to manufacture POLLNVAL, which could race another test reusing its number.
        for ready in [POLLERR, POLLNVAL, POLLIN | POLLNVAL] {
            let (mut authenticator, _writer) = reply_fixture();
            for generation in [Generation(0), Generation(1)] {
                assert!(
                    matches!(authenticator.drain_ready(ready), Some((id, Outcome::Failed(_))) if id == generation)
                );
            }
            assert!(authenticator.exited());
            assert_eq!(authenticator.drain_ready(ready), None);
        }
    }

    #[test]
    fn checker_readiness_invalid_descriptor_does_not_read_pipe_bytes() {
        let (mut authenticator, writer) = reply_fixture();
        write_all(writer.as_raw_fd(), &encode_reply(&Outcome::Accepted)).unwrap();
        assert!(matches!(
            authenticator.drain_ready(POLLIN | POLLNVAL),
            Some((Generation(0), Outcome::Failed(_)))
        ));
        assert!(authenticator.exited());
    }

    #[test]
    fn checker_readiness_quiet_live_pipe_remains_available() {
        let (mut authenticator, writer) = reply_fixture();
        assert_eq!(reply_readiness(&authenticator), 0);
        assert_eq!(authenticator.drain_ready(0), None);
        assert!(!authenticator.exited());
        write_all(
            writer.as_raw_fd(),
            &encode_reply(&Outcome::Rejected(String::new())),
        )
        .unwrap();
        let ready = reply_readiness(&authenticator);
        assert_eq!(ready, POLLIN);
        assert_eq!(
            authenticator.drain_ready(ready),
            Some((Generation(0), Outcome::Rejected(String::new())))
        );
        assert_eq!(authenticator.drain_ready(ready), None);
        assert!(!authenticator.exited());
    }

    const HEADER: &str = "/usr/include/security/_pam_types.h";

    /// The header itself, vendored, so that the check runs everywhere rather than only where
    /// the PAM development files happen to be installed. The same answer as the protocol XML
    /// under `protocols/`: a copy hand-typed into this file would only ever agree with itself.
    const VENDORED: &str = include_str!("../../vendor/_pam_types.h");

    fn declared() -> [(&'static str, c_int); 13] {
        [
            ("PAM_SUCCESS", PAM_SUCCESS),
            ("PAM_PERM_DENIED", PAM_PERM_DENIED),
            ("PAM_AUTH_ERR", PAM_AUTH_ERR),
            ("PAM_CRED_INSUFFICIENT", PAM_CRED_INSUFFICIENT),
            ("PAM_AUTHINFO_UNAVAIL", PAM_AUTHINFO_UNAVAIL),
            ("PAM_USER_UNKNOWN", PAM_USER_UNKNOWN),
            ("PAM_MAXTRIES", PAM_MAXTRIES),
            ("PAM_CONV_ERR", PAM_CONV_ERR),
            ("PAM_PROMPT_ECHO_OFF", PAM_PROMPT_ECHO_OFF),
            ("PAM_PROMPT_ECHO_ON", PAM_PROMPT_ECHO_ON),
            ("PAM_ERROR_MSG", PAM_ERROR_MSG),
            ("PAM_TEXT_INFO", PAM_TEXT_INFO),
            ("PAM_REFRESH_CRED", PAM_REFRESH_CRED),
        ]
    }

    /// `#define NAME NUMBER` lines (decimal or `0x...U` hex), matching `_pam_types.h`.
    fn defines(header: &str) -> Vec<(String, c_int)> {
        header
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                (words.next()? == "#define").then_some(())?;
                let name = words.next()?.to_owned();
                let raw = words.next()?.trim_end_matches(['U', 'u']);
                let value = match raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                    Some(hex) => c_int::from_str_radix(hex, 16).ok()?,
                    None => raw.parse().ok()?,
                };
                Some((name, value))
            })
            .collect()
    }

    #[test]
    fn close_ranges_exclude_kept_descriptors_at_every_boundary() {
        let kept = |a: RawFd, b: RawFd, fd: c_uint| {
            !close_ranges(a, b)
                .into_iter()
                .any(|(first, last)| first <= last && (first..=last).contains(&fd))
        };
        for (a, b) in [(3, 4), (4, 3), (5, 5), (3, 3), (10, 20), (-1, -1), (2, 7)] {
            for fd in 3..=25_u32 {
                let should_keep = fd as RawFd == a || fd as RawFd == b;
                assert_eq!(kept(a, b, fd), should_keep, "({a}, {b}) fd={fd}");
            }
            assert!(!kept(a, b, 2000), "descriptors above 1024 must be closed");
        }
    }

    /// Every number the module hard-codes, against the header that defines it.
    ///
    /// The vendored copy is parsed on every machine and a disagreement fails there — including
    /// a name the excerpt does not carry, which is what a constant added here without being
    /// checked would look like. The installed header is compared too wherever it exists, so a
    /// distribution that shipped different numbers is caught on the machine it would break.
    #[test]
    fn the_pam_numbers_are_the_headers() {
        let vendored = defines(VENDORED);
        for (name, value) in declared() {
            let excerpt = vendored.iter().find(|(known, _)| known == name);
            assert_eq!(
                excerpt.map(|(_, value)| *value),
                Some(value),
                "{name} disagrees with the vendored header excerpt"
            );
        }
        if let Ok(header) = std::fs::read_to_string(HEADER) {
            let defines = defines(&header);
            for (name, value) in declared() {
                let installed = defines.iter().find(|(known, _)| known == name);
                assert_eq!(
                    installed.map(|(_, value)| *value),
                    Some(value),
                    "{name} disagrees with {HEADER}"
                );
            }
        }
    }

    #[test]
    fn a_request_header_is_the_length_the_child_reads_back() {
        let header = request_header(7).unwrap();
        assert_eq!(header, 7_u32.to_le_bytes());
        assert_eq!(decode_request_length(header), Some(7));
    }

    #[test]
    fn a_request_over_the_limit_is_refused_on_both_sides() {
        assert!(request_header(PASSWORD_LIMIT + 1).is_none());
        assert!(request_header(PASSWORD_LIMIT).is_some());
        let over = u32::try_from(PASSWORD_LIMIT + 1).unwrap().to_le_bytes();
        assert_eq!(decode_request_length(over), None);
    }

    #[test]
    fn a_grandchild_exits_cleanly_only_after_writing_its_reply() {
        assert!(exited_cleanly(0));
        assert!(!exited_cleanly(1 << 8), "exit status 1: no reply written");
        assert!(!exited_cleanly(11), "killed by SIGSEGV");
    }

    /// Two replies the pipe handed over together, longer than one frame can be, are both
    /// answers; neither is a reason to give the checker up.
    #[test]
    fn replies_coalesced_past_one_frame_are_all_delivered() {
        let (_request_read, request_write) = pipe().unwrap();
        let (reply_read, reply_write) = pipe().unwrap();
        assert!(set_nonblocking(reply_read.as_raw_fd()));
        let mut authenticator = Authenticator {
            request: Some(request_write),
            reply: reply_read,
            child: 0,
            next: 0,
            pending: VecDeque::new(),
            buffered: Vec::new(),
            exited: false,
        };
        let secret = Secret::new().unwrap();
        let first = authenticator.submit(&secret).unwrap();
        let second = authenticator.submit(&secret).unwrap();
        let mut frames = encode_reply(&Outcome::Rejected("x".repeat(300)));
        frames.extend(encode_reply(&Outcome::Rejected("y".repeat(300))));
        assert!(frames.len() > REPLY_LIMIT);
        write_all(reply_write.as_raw_fd(), &frames).unwrap();
        let answers = [
            authenticator.drain().unwrap(),
            authenticator.drain().unwrap(),
        ];
        assert_eq!(answers[0], (first, Outcome::Rejected("x".repeat(300))));
        assert_eq!(answers[1], (second, Outcome::Rejected("y".repeat(300))));
        assert_eq!(authenticator.drain(), None);
        assert!(!authenticator.exited());
    }

    #[test]
    fn a_reply_frame_round_trips_every_outcome() {
        for outcome in [
            Outcome::Accepted,
            Outcome::Rejected("Authentication failure".to_owned()),
            Outcome::Failed("no stack".to_owned()),
        ] {
            let frame = encode_reply(&outcome);
            assert_eq!(decode_reply(&frame), Some((outcome.clone(), frame.len())));
            assert_eq!(decode_reply(&frame[..frame.len() - 1]), None, "{outcome:?}");
        }
    }

    #[test]
    fn a_reply_message_is_cut_at_the_limit_on_a_character_boundary() {
        let long = "é".repeat(MESSAGE_LIMIT);
        let frame = encode_reply(&Outcome::Rejected(long));
        let (outcome, used) = decode_reply(&frame).unwrap();
        assert_eq!(used, frame.len());
        let Outcome::Rejected(message) = outcome else {
            panic!("outcome changed");
        };
        assert!(message.len() <= MESSAGE_LIMIT);
        assert!(message.chars().all(|character| character == 'é'));
    }

    #[test]
    fn a_reply_announcing_more_than_the_limit_fails_and_consumes_the_stream() {
        let mut frame = vec![OUTCOME_REJECTED];
        frame.extend_from_slice(&u32::try_from(MESSAGE_LIMIT + 1).unwrap().to_le_bytes());
        frame.extend_from_slice(b"junk");
        let (outcome, used) = decode_reply(&frame).unwrap();
        assert!(matches!(outcome, Outcome::Failed(_)));
        assert_eq!(used, frame.len());
    }

    #[test]
    fn an_unknown_outcome_code_is_a_failure_not_an_acceptance() {
        let mut frame = vec![9_u8];
        frame.extend_from_slice(&0_u32.to_le_bytes());
        let (outcome, _) = decode_reply(&frame).unwrap();
        assert!(matches!(outcome, Outcome::Failed(_)));
    }

    #[test]
    fn the_service_is_this_shells_own_when_installed_and_login_otherwise() {
        assert_eq!(
            ServiceName::detect_with(|path| path == SERVICE_FILE),
            ServiceName::Rhyven
        );
        assert_eq!(ServiceName::detect_with(|_| false), ServiceName::Login);
        assert_eq!(ServiceName::Rhyven.as_cstr(), c"rhyven");
        assert_eq!(ServiceName::Login.as_cstr(), c"login");
        assert!(ServiceName::Login.fell_back());
        assert!(!ServiceName::Rhyven.fell_back());
    }

    #[test]
    fn a_secret_holds_what_was_typed_and_pops_whole_characters() {
        let mut secret = Secret::new().unwrap();
        assert!(secret.is_empty());
        assert!(secret.push_char('a'));
        assert!(secret.push_char('ñ'));
        assert!(secret.push_char('🔒'));
        assert_eq!(secret.as_bytes(), "añ🔒".as_bytes());
        assert_eq!(secret.len(), 7);
        secret.pop_char();
        assert_eq!(secret.as_bytes(), "añ".as_bytes());
        secret.pop_char();
        assert_eq!(secret.as_bytes(), b"a");
        secret.pop_char();
        secret.pop_char();
        assert!(secret.is_empty());
    }

    #[test]
    fn a_secret_refuses_a_character_past_the_limit() {
        let mut secret = Secret::new().unwrap();
        for _ in 0..PASSWORD_LIMIT - 1 {
            assert!(secret.push_char('x'));
        }
        assert!(!secret.push_char('é'), "two bytes do not fit in one");
        assert!(secret.push_char('x'));
        assert!(!secret.push_char('x'));
        assert_eq!(secret.len(), PASSWORD_LIMIT);
    }

    #[test]
    fn a_cleared_secret_reads_back_as_zeroes() {
        let mut secret = Secret::new().unwrap();
        for character in "correct horse".chars() {
            secret.push_char(character);
        }
        secret.clear();
        assert!(secret.is_empty());
        assert!(secret.allocation_is_zeroed());
    }

    /// The real child, asked through a service no `/etc/pam.d` names. Linux-PAM answers an
    /// unknown service through `other`, which every distribution ships as a denial, so this
    /// proves the fork, both pipes, the conversation and the frame without touching the
    /// user's own stack — and without a failure counted against their account.
    #[test]
    #[ignore = "live host: real PAM `other` stack logs to the journal; cargo test -- --ignored"]
    fn the_child_answers_a_bogus_password_without_hanging() {
        let mut authenticator = Authenticator::spawn_for(c"rhyven-no-such-service").unwrap();
        let mut secret = Secret::new().unwrap();
        for character in "not-the-password".chars() {
            secret.push_char(character);
        }
        let generation = authenticator.submit(&secret).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let answer = loop {
            if let Some(answer) = authenticator.drain() {
                break answer;
            }
            assert!(Instant::now() < deadline, "the checker never answered");
            let mut fds = [PollFd {
                fd: authenticator.fd(),
                events: POLLIN,
                revents: 0,
            }];
            // SAFETY: one PollFd, for its declared count, with a bounded timeout.
            let _ = unsafe { poll(fds.as_mut_ptr(), 1, 100) };
        };
        assert_eq!(answer.0, generation);
        assert!(
            matches!(answer.1, Outcome::Rejected(_) | Outcome::Failed(_)),
            "{:?}",
            answer.1
        );
        drop(authenticator);
    }

    #[test]
    #[ignore = "live host: real PAM `other` stack logs to the journal; cargo test -- --ignored"]
    fn a_child_that_left_fails_every_pending_question_once() {
        let mut authenticator = Authenticator::spawn_for(c"rhyven-no-such-service").unwrap();
        let secret = Secret::new().unwrap();
        let first = authenticator.submit(&secret).unwrap();
        let second = authenticator.submit(&secret).unwrap();
        // Closing the request end sends the child home; whatever it answers before leaving is
        // an answer, and whatever it did not is a failure, one per question.
        authenticator.request.take();
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut answers = Vec::new();
        while answers.len() < 2 {
            if let Some(answer) = authenticator.drain() {
                answers.push(answer.0);
            } else {
                assert!(Instant::now() < deadline, "the checker never left");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        assert_eq!(answers, [first, second]);
        assert_eq!(authenticator.drain(), None);
    }

    unsafe extern "C" {
        fn pause() -> c_int;
    }

    /// Waits for a child-held pipe end to close without an unbounded yield loop.
    fn wait_for_pipe_eof(fd: RawFd, timeout: Duration) -> bool {
        assert!(set_nonblocking(fd));
        let deadline = Instant::now() + timeout;
        loop {
            let mut probe = [0_u8; 1];
            // SAFETY: `probe` is writable for one byte and `fd` is this test's pipe end.
            let received = unsafe { read(fd, probe.as_mut_ptr().cast(), probe.len()) };
            if received == 0 {
                return true;
            }
            if received >= 0 || errno() != EAGAIN {
                return false;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let millis = i32::try_from(remaining.as_millis())
                .unwrap_or(i32::MAX)
                .max(1);
            let mut fds = [PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            }];
            // SAFETY: one PollFd, for its declared count, with a bounded timeout.
            let result = unsafe { poll(fds.as_mut_ptr(), 1, millis) };
            if result < 0 && errno() != EINTR {
                return false;
            }
        }
    }

    /// Forks a checker and a grandchild using only async-signal-safe child operations. The pipe
    /// remains open in the grandchild, so its EOF proves that PDEATHSIG terminated it.
    fn spawn_synthetic_checker() -> (c_int, OwnedFd) {
        let (grandchild_read, grandchild_write) = pipe().unwrap();
        let checker = unsafe { fork() };
        assert!(checker >= 0);
        if checker == 0 {
            // Hold nothing but the pipe it reports on: a copy of another test's descriptor kept
            // here until `reap` would keep that test's pipe from hanging up. The read end goes
            // with the rest. The child does not return to Rust after this; every later operation
            // is a direct process syscall followed by `_exit` or an intentional `pause`.
            shed_inherited(grandchild_write.as_raw_fd(), grandchild_write.as_raw_fd());
            let checker_pid = unsafe { getpid() };
            let grandchild = unsafe { fork() };
            if grandchild == 0 {
                if !arm_parent_death_signal(checker_pid, SIGKILL) {
                    // SAFETY: an unsupervised synthetic grandchild must not continue.
                    unsafe { _exit(1) }
                }
                loop {
                    // SAFETY: the fixture waits for PDEATHSIG.
                    unsafe { pause() };
                }
            }
            if grandchild < 0 {
                // SAFETY: the synthetic checker cannot be supervised without its child.
                unsafe { _exit(1) }
            }
            let pid = (grandchild as u32).to_ne_bytes();
            // SAFETY: `pid` is a four-byte stack buffer and the pipe write is async-signal-safe.
            if unsafe { write(grandchild_write.as_raw_fd(), pid.as_ptr().cast(), pid.len()) }
                != 4_isize
            {
                // SAFETY: a failed fixture setup must not leave a process behind.
                unsafe { _exit(1) }
            }
            loop {
                // SAFETY: the synthetic checker intentionally waits for reap to kill it.
                unsafe { pause() };
            }
        }
        drop(grandchild_write);
        let mut pid = [0_u8; 4];
        read_exact(grandchild_read.as_raw_fd(), &mut pid).unwrap();
        (checker, grandchild_read)
    }

    #[test]
    fn dropping_a_checker_terminates_its_hanging_synthetic_descendant() {
        let (checker, grandchild_read) = spawn_synthetic_checker();
        reap(checker, Duration::from_millis(10));
        assert!(
            wait_for_pipe_eof(grandchild_read.as_raw_fd(), Duration::from_secs(2)),
            "the checker descendant outlived its owner"
        );
    }

    #[test]
    fn a_synthetic_descendant_dies_when_its_owner_exits() {
        let (pid_read, pid_write) = pipe().unwrap();
        let owner = unsafe { fork() };
        assert!(owner >= 0);
        if owner == 0 {
            // Hold nothing but the pipe it reports on, as `spawn_synthetic_checker` does; the read
            // end goes with the rest. The owner exits through `_exit`; no Rust code runs after it.
            shed_inherited(pid_write.as_raw_fd(), pid_write.as_raw_fd());
            let owner_pid = unsafe { getpid() };
            let descendant = unsafe { fork() };
            if descendant == 0 {
                if !arm_parent_death_signal(owner_pid, SIGKILL) {
                    // SAFETY: the fixture cannot be supervised if its race check failed.
                    unsafe { _exit(1) }
                }
                loop {
                    // SAFETY: the fixture waits until the owner-death signal arrives.
                    unsafe { pause() };
                }
            }
            if descendant < 0 {
                // SAFETY: the fixture cannot report a supervised descendant.
                unsafe { _exit(1) }
            }
            let pid = (descendant as u32).to_ne_bytes();
            // SAFETY: `pid` is a four-byte stack buffer and this write is async-signal-safe.
            if unsafe { write(pid_write.as_raw_fd(), pid.as_ptr().cast(), pid.len()) } != 4_isize {
                // SAFETY: the fixture cannot report its descendant.
                unsafe { _exit(1) }
            }
            // SAFETY: this owner intentionally exits without cleaning up its descendant.
            unsafe { _exit(0) }
        }
        drop(pid_write);
        let mut pid = [0_u8; 4];
        read_exact(pid_read.as_raw_fd(), &mut pid).unwrap();
        let mut status = 0;
        // SAFETY: `owner` is the synthetic owner forked above.
        assert_eq!(unsafe { waitpid(owner, &mut status, 0) }, owner);
        assert!(
            wait_for_pipe_eof(pid_read.as_raw_fd(), Duration::from_secs(2)),
            "the owner-death signal did not terminate the descendant"
        );
    }

    /// What decides whether a child goes on is whether its parent is still there, not whether
    /// the kernel took the signal. Signal `0` clears the death signal, which for a process that
    /// never armed one changes nothing; `65` is past `_NSIG`, so the kernel refuses it with
    /// `EINVAL` and arms nothing either — and a refused arm is not the parent's death.
    #[test]
    fn a_child_goes_on_under_its_own_parent_and_leaves_under_another() {
        // SAFETY: getppid takes no arguments and returns this process's current parent PID.
        let parent = unsafe { getppid() };
        assert!(arm_parent_death_signal(parent, 0));
        assert!(arm_parent_death_signal(parent, 65));
        assert!(!arm_parent_death_signal(parent.wrapping_add(1), 0));
    }
}
