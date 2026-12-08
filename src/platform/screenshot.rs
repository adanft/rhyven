//! Narrow, shell-free adapters for screenshot helpers.

use super::descriptor::{self, CLOEXEC, CREAT, DIRECTORY, EXCL, NOFOLLOW, RDONLY, WRONLY};
use super::timer::{POLLERR, POLLHUP, POLLNVAL, POLLOUT, PollFd, poll};
use std::env;
use std::ffi::{CString, OsStr, OsString, c_int, c_void};
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What a capture aims at. Lives on the platform side because it is the wire contract between
/// the overlay and its detached capture process: both ends speak it, so neither owns the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    All,
    Monitor,
    Window,
    Area,
}

impl Target {
    /// The name a target travels under between the overlay and its detached capture process.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Monitor => "monitor",
            Self::Window => "window",
            Self::Area => "area",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        [Self::All, Self::Monitor, Self::Window, Self::Area]
            .into_iter()
            .find(|target| target.key() == value)
    }
}

const HELPER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the reference waits between resolving the active window and capturing it: focus has
/// just returned from the closed overlay, and the compositor animates that return.
const WINDOW_SETTLE: Duration = Duration::from_millis(500);
/// How long the overlay takes to be off the screen after its unmap is accepted — the layer
/// fades out on the compositor's clock, and every capture fired inside that fade holds the
/// tool itself. The same 220ms the shell's own motion uses, which is also the reference's.
const OVERLAY_SETTLE: Duration = crate::shared::ui::motion::NORMAL;
const MAX_HELPER_OUTPUT: usize = 16 * 1024;
const MAX_PNG_BYTES: u64 = 64 * 1024 * 1024;
const WRITE_POLL_INTERVAL: Duration = Duration::from_millis(10);
const WRITE_POLL_INTERVAL_MILLIS: i32 = 10;
const SIGKILL: i32 = 9;
const OUTPUT_PATH_ATTEMPTS: u8 = 32;

#[derive(Debug, Clone, Copy)]
struct LocalTimestamp {
    month: c_int,
    day: c_int,
    year: c_int,
    hour: c_int,
    minute: c_int,
    second: c_int,
    millisecond: u32,
}

unsafe extern "C" {
    fn kill(process_id: i32, signal: i32) -> i32;
    fn mkdirat(directory_fd: i32, path: *const i8, mode: u32) -> i32;
    fn open(path: *const i8, flags: i32, ...) -> i32;
    fn openat(directory_fd: i32, path: *const i8, flags: i32, ...) -> i32;
    fn write(fd: i32, buffer: *const c_void, count: usize) -> isize;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) target: Target,
    pub(crate) include_cursor: bool,
    pub(crate) delay_seconds: u8,
    pub(crate) output_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Completion {
    Saved(PathBuf),
    SavedButNotCopied { path: PathBuf, error: String },
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureStep {
    Delay,
    SelectArea,
    SelectWindow,
    Grim,
}

/// Launches the capture as its own detached process and returns at once.
///
/// The reference learnt this placement the hard way and wrote it down: the overlay that asks
/// for a capture closes to get out of the shot, and anything the capture still needs from that
/// side dies with it — a timer that never fires there, a worker thread here. A process with
/// its own group outlives the session, the seat's stray events, and whatever else ends the
/// panel, which is everything a selection someone is still dragging needs.
pub(crate) fn spawn_detached(request: &Request) -> Result<(), String> {
    // Reached through `/proc/self/exe` rather than `current_exe()`, which resolves the symlink
    // as a path and fails with `(deleted)` after an in-place upgrade.
    let mut command = Command::new("/proc/self/exe");
    command
        .arg("screenshot-capture")
        .arg(request.target.key())
        .arg(if request.include_cursor { "1" } else { "0" })
        .arg(request.delay_seconds.to_string());
    if let Some(name) = &request.output_name {
        command.arg(name);
    }
    command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("unable to start the screenshot capture: {error}"))?;
    Ok(())
}

/// Runs one capture to completion in this process. The detached half of [`spawn_detached`].
pub(crate) fn capture_blocking(request: Request) -> Completion {
    // Nothing can cancel a detached capture from outside; slurp's own Escape still can.
    let never = AtomicBool::new(false);
    capture(request, &never)
}

/// Delivers the notification before returning. Every announcer of a capture is a process about
/// to exit — the detached capture itself, or the session leaving after a failed launch — so a
/// notification handed to a background thread would die unspoken.
pub(crate) fn notify_blocking(summary: &str, body: &str, image: Option<&Path>) {
    super::screenshot_notification::notify_blocking(summary, body, image);
}

fn capture(request: Request, cancelled: &AtomicBool) -> Completion {
    // The unmap this worker was started on is the compositor ACCEPTING the close, not a frame
    // drawn without the overlay: the pixels stay while the layer animates out. The reference
    // measured it — reported gone ~30ms in, actually gone ~240ms — so no signal that reports
    // the close is the thing to wait for. What has a duration is the animation, so the wait is
    // a duration: the shell's own motion token, not a number invented here. The deterministic
    // fix is a Hyprland layerrule turning the animation off for the `rhyven` namespace, which
    // is the user's config to change, never this shell's.
    if wait(OVERLAY_SETTLE, cancelled) {
        return Completion::Cancelled;
    }
    let output = match output_path(request.target) {
        Ok(path) => path,
        Err(error) => return Completion::Failed(error),
    };
    let mut selection = None;
    let mut result = Ok(());
    for step in capture_plan(request.target) {
        result = match step {
            CaptureStep::Delay if wait_delay(request.delay_seconds, cancelled) => {
                Err(HelperError::Cancelled)
            }
            CaptureStep::Delay => Ok(()),
            // No deadline: slurp is waiting for a human to drag a region, and killing it on a
            // machine's clock is a selection that vanishes mid-thought. Escape inside slurp and
            // this worker's own cancellation both still end it.
            CaptureStep::SelectArea => match helper_output(
                helper_command("slurp"),
                "slurp",
                &["-f", "%x,%y %wx%h"],
                cancelled,
                None,
            ) {
                Ok(value) => match area_geometry(&value) {
                    Some(value) => {
                        selection = Some(value);
                        Ok(())
                    }
                    None => Err(HelperError::Cancelled),
                },
                Err(HelperError::Cancelled) => Err(HelperError::Cancelled),
                // slurp uses a non-zero status when the user presses Escape.
                Err(HelperError::Failed(error)) if slurp_error_is_cancellation(&error) => {
                    Err(HelperError::Cancelled)
                }
                Err(HelperError::Failed(error)) => Err(HelperError::Failed(error)),
            },
            CaptureStep::SelectWindow => match helper_output(
                hyprctl_command(),
                "hyprctl",
                &["activewindow", "-j"],
                cancelled,
                Some(Instant::now() + HELPER_TIMEOUT),
            ) {
                Ok(value) => match hyprland_toplevel(&value) {
                    Some(value) => {
                        selection = Some(value);
                        // The reference waits this long between resolving the window and firing:
                        // closing the overlay hands focus back, and the compositor animates that
                        // return — capture at once and the shot holds the window mid-transition.
                        if wait(WINDOW_SETTLE, cancelled) {
                            Err(HelperError::Cancelled)
                        } else {
                            Ok(())
                        }
                    }
                    None => return Completion::Cancelled,
                },
                Err(error) => Err(error),
            },
            CaptureStep::Grim => {
                let scope = match request.target {
                    Target::All => Ok(GrimScope::Everything),
                    Target::Monitor => match request.output_name.as_deref() {
                        Some(name) => Ok(GrimScope::Output(name)),
                        None => Err(HelperError::Failed(
                            "Monitor capture is unavailable because the active wl_output name is not available"
                                .into(),
                        )),
                    },
                    Target::Area => Ok(GrimScope::Region(selection.as_deref().unwrap_or_default())),
                    Target::Window => {
                        Ok(GrimScope::Toplevel(selection.as_deref().unwrap_or_default()))
                    }
                };
                scope.and_then(|scope| grim(&output, request.include_cursor, scope, cancelled))
            }
        };
        if result.is_err() {
            break;
        }
    }
    let completion = match result {
        Ok(()) if cancelled.load(Ordering::Acquire) => Completion::Cancelled,
        Ok(()) => {
            let copy_result = copy_png(&output, cancelled);
            copy_completion(output.clone(), copy_result)
        }
        Err(HelperError::Cancelled) => Completion::Cancelled,
        Err(HelperError::Failed(error)) => Completion::Failed(error),
    };
    finish_capture(&output, completion)
}

fn finish_capture(output: &Path, completion: Completion) -> Completion {
    if !matches!(
        &completion,
        Completion::Saved(_) | Completion::SavedButNotCopied { .. }
    ) {
        let _ = fs::remove_file(output);
    }
    completion
}

fn copy_completion(output: PathBuf, result: Result<(), HelperError>) -> Completion {
    match result {
        Ok(()) => Completion::Saved(output),
        Err(HelperError::Cancelled) => Completion::Cancelled,
        Err(HelperError::Failed(error)) => Completion::SavedButNotCopied {
            path: output,
            error,
        },
    }
}

fn capture_plan(target: Target) -> &'static [CaptureStep] {
    match target {
        Target::All | Target::Monitor => &[CaptureStep::Delay, CaptureStep::Grim],
        Target::Window => &[
            CaptureStep::Delay,
            CaptureStep::SelectWindow,
            CaptureStep::Grim,
        ],
        // The delay runs first for every target, the picker included — the reference's order,
        // and the one the user asked for by name: a three-second timer means the crosshair
        // appears in three seconds, over whatever the wait was for, and the capture fires the
        // moment the selection is let go.
        Target::Area => &[
            CaptureStep::Delay,
            CaptureStep::SelectArea,
            CaptureStep::Grim,
        ],
    }
}

/// What one grim run is aimed at. An enum rather than optional arguments, because a capture
/// aimed at both a monitor and a region is not a screenshot anybody asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrimScope<'a> {
    /// Every output, stitched — what the tool means by "All".
    Everything,
    /// One named output, whole.
    Output(&'a str),
    /// A region in layout coordinates, as slurp reports one.
    Region(&'a str),
    /// One window's own content, by the foreign-toplevel identifier Hyprland calls `stableId`.
    /// The identifier rather than the window's rectangle: a rectangle also captures whatever
    /// happens to overlap it, and that is never what "this window" means.
    Toplevel(&'a str),
}

fn grim(
    output: &Path,
    cursor: bool,
    scope: GrimScope<'_>,
    cancelled: &AtomicBool,
) -> Result<(), HelperError> {
    let arguments = grim_arguments(output, cursor, scope);
    helper("grim", &arguments, Stdio::null(), cancelled).map(|_| ())
}

fn grim_arguments(output: &Path, cursor: bool, scope: GrimScope<'_>) -> Vec<String> {
    let mut arguments = Vec::new();
    if cursor {
        arguments.push("-c".into());
    }
    match scope {
        GrimScope::Everything => {}
        GrimScope::Output(name) => arguments.extend(["-o".into(), name.into()]),
        GrimScope::Region(geometry) => arguments.extend(["-g".into(), geometry.into()]),
        GrimScope::Toplevel(identifier) => arguments.extend(["-T".into(), identifier.into()]),
    }
    arguments.push(output.display().to_string());
    arguments
}

fn read_bounded_png(path: &Path) -> Result<Vec<u8>, HelperError> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| HelperError::Failed("screenshot output path contains NUL".into()))?;
    // SAFETY: `c_path` is NUL-terminated. `NOFOLLOW` refuses symlinks at the final component so
    // `fstat` and reading operate on the exact regular file opened here.
    let fd = unsafe { open(c_path.as_ptr(), RDONLY | NOFOLLOW | CLOEXEC) };
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        return Err(HelperError::Failed(format!(
            "unable to open screenshot PNG: {error}"
        )));
    }
    // SAFETY: `open` returned a newly owned descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    let metadata = file.metadata().map_err(|error| {
        HelperError::Failed(format!("screenshot output is unavailable: {error}"))
    })?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_PNG_BYTES {
        return Err(HelperError::Failed(
            "screenshot output is not a bounded PNG file".into(),
        ));
    }
    let mut bytes =
        Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(MAX_PNG_BYTES as usize));
    file.take(MAX_PNG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| HelperError::Failed(format!("unable to read screenshot PNG: {error}")))?;
    if bytes.len() > MAX_PNG_BYTES as usize || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(HelperError::Failed(
            "screenshot output is not a valid bounded PNG".into(),
        ));
    }
    Ok(bytes)
}

fn copy_png(path: &Path, cancelled: &AtomicBool) -> Result<(), HelperError> {
    let bytes = read_bounded_png(path)?;
    let mut child = helper_command("wl-copy")
        .args(["--type", "image/png"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            HelperError::Failed(format!("clipboard helper wl-copy is unavailable: {error}"))
        })?;
    let deadline = Instant::now() + HELPER_TIMEOUT;
    let write_result = match child.stdin.take() {
        Some(mut stdin) => write_png_to_child(&mut stdin, &bytes, cancelled, deadline),
        None => Err(HelperError::Failed(
            "unable to open wl-copy standard input".into(),
        )),
    };
    if let Err(error) = write_result {
        terminate_and_wait(&mut child);
        return Err(error);
    }
    wait_child_until(&mut child, cancelled, Some(deadline)).map(|_| ())
}

fn write_png_to_child(
    stdin: &mut ChildStdin,
    bytes: &[u8],
    cancelled: &AtomicBool,
    deadline: Instant,
) -> Result<(), HelperError> {
    let fd = stdin.as_raw_fd();
    // SAFETY: `stdin` owns `fd` for this function's lifetime. We only add O_NONBLOCK.
    if !descriptor::set_nonblocking(fd) {
        return Err(HelperError::Failed(
            "unable to configure wl-copy standard input".into(),
        ));
    }

    let mut offset = 0;
    while offset < bytes.len() {
        check_copy_deadline(cancelled, deadline)?;
        // SAFETY: `stdin` owns `fd`; `bytes[offset..]` remains valid for this synchronous call.
        let written = unsafe { write(fd, bytes[offset..].as_ptr().cast(), bytes.len() - offset) };
        if written > 0 {
            let written = usize::try_from(written).map_err(|_| {
                HelperError::Failed("wl-copy reported an invalid write size".into())
            })?;
            offset = offset.saturating_add(written);
            continue;
        }
        if written == 0 {
            return Err(HelperError::Failed("wl-copy closed standard input".into()));
        }
        match std::io::Error::last_os_error().kind() {
            std::io::ErrorKind::Interrupted => continue,
            std::io::ErrorKind::WouldBlock => wait_for_writable_stdin(fd, cancelled, deadline)?,
            _ => return Err(HelperError::Failed("unable to send PNG to wl-copy".into())),
        }
    }
    Ok(())
}

fn wait_for_writable_stdin(
    fd: i32,
    cancelled: &AtomicBool,
    deadline: Instant,
) -> Result<(), HelperError> {
    loop {
        check_copy_deadline(cancelled, deadline)?;
        let mut poll_fd = PollFd {
            fd,
            events: POLLOUT,
            revents: 0,
        };
        // SAFETY: `poll_fd` is initialized and remains valid for this synchronous call.
        let ready = unsafe {
            poll(
                &mut poll_fd,
                1,
                poll_timeout_millis(Instant::now(), deadline),
            )
        };
        if ready > 0 {
            if poll_fd.revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                return Err(HelperError::Failed("wl-copy closed standard input".into()));
            }
            if poll_fd.revents & POLLOUT != 0 {
                return Ok(());
            }
            continue;
        }
        if ready == 0 || std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(HelperError::Failed(
            "unable to poll wl-copy standard input".into(),
        ));
    }
}

fn check_copy_deadline(cancelled: &AtomicBool, deadline: Instant) -> Result<(), HelperError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(HelperError::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(HelperError::Failed("screenshot helper timed out".into()));
    }
    Ok(())
}

fn poll_timeout_millis(now: Instant, deadline: Instant) -> i32 {
    let remaining = deadline.saturating_duration_since(now);
    if remaining.is_zero() {
        return 0;
    }
    i32::try_from(remaining.min(WRITE_POLL_INTERVAL).as_millis().max(1))
        .unwrap_or(WRITE_POLL_INTERVAL_MILLIS)
}

fn helper_output(
    command: Command,
    program: &str,
    arguments: &[&str],
    cancelled: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<String, HelperError> {
    let arguments = arguments
        .iter()
        .map(|value| (*value).to_owned())
        .collect::<Vec<_>>();
    let output = helper_with(
        command,
        program,
        &arguments,
        Stdio::null(),
        cancelled,
        deadline,
    )?;
    String::from_utf8(output)
        .map_err(|_| HelperError::Failed(format!("{program} returned non-UTF-8 output")))
}

fn helper(
    program: &str,
    arguments: &[String],
    stdin: Stdio,
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, HelperError> {
    helper_with(
        helper_command(program),
        program,
        arguments,
        stdin,
        cancelled,
        Some(Instant::now() + HELPER_TIMEOUT),
    )
}

fn helper_with(
    command: Command,
    program: &str,
    arguments: &[String],
    stdin: Stdio,
    cancelled: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<Vec<u8>, HelperError> {
    helper_with_reader(
        command,
        program,
        arguments,
        stdin,
        cancelled,
        deadline,
        spawn_output_reader,
    )
}

/// The thread draining a helper's standard output while the helper runs, so a full pipe never
/// stalls it; joined for what it read.
type OutputReader = thread::JoinHandle<std::io::Result<Vec<u8>>>;

fn spawn_output_reader(output: ChildStdout) -> std::io::Result<OutputReader> {
    thread::Builder::new()
        .name("rhyven-screenshot-reader".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            output
                .take((MAX_HELPER_OUTPUT + 1) as u64)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        })
}

/// [`helper_with`] with the reader's thread started by `spawn_reader`, which is
/// [`spawn_output_reader`] everywhere but the test that has it refused.
fn helper_with_reader(
    mut command: Command,
    program: &str,
    arguments: &[String],
    stdin: Stdio,
    cancelled: &AtomicBool,
    deadline: Option<Instant>,
    spawn_reader: impl FnOnce(ChildStdout) -> std::io::Result<OutputReader>,
) -> Result<Vec<u8>, HelperError> {
    let mut child = command
        .args(arguments)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            HelperError::Failed(format!("required helper {program} is unavailable: {error}"))
        })?;
    let output = child
        .stdout
        .take()
        .ok_or_else(|| HelperError::Failed(format!("unable to capture {program} output")))?;
    let reader = match spawn_reader(output) {
        Ok(reader) => reader,
        Err(error) => {
            // The refused reader took the pipe's read end with it, but the helper is already
            // running and nothing else would ever wait for it.
            terminate_and_wait(&mut child);
            return Err(HelperError::Failed(format!(
                "unable to start {program} output reader: {error}"
            )));
        }
    };
    let status = wait_child_until(&mut child, cancelled, deadline)?;
    let bytes = reader
        .join()
        .map_err(|_| HelperError::Failed(format!("{program} output reader failed")))?
        .map_err(|error| {
            HelperError::Failed(format!("unable to read {program} output: {error}"))
        })?;
    if bytes.len() > MAX_HELPER_OUTPUT {
        return Err(HelperError::Failed(format!(
            "{program} output exceeded its limit"
        )));
    }
    if !status.success() {
        return Err(HelperError::Failed(format!(
            "{program} failed with status {status}"
        )));
    }
    Ok(bytes)
}

/// Waits a helper out. No deadline means only cancellation ends the wait — the shape a helper
/// that is waiting for a human takes, because no machine deadline says how long a human thinks.
fn wait_child_until(
    child: &mut Child,
    cancelled: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<std::process::ExitStatus, HelperError> {
    loop {
        if cancelled.load(Ordering::Acquire) {
            terminate_and_wait(child);
            return Err(HelperError::Cancelled);
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|error| HelperError::Failed(format!("unable to wait for helper: {error}")))?
        {
            return Ok(status);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            terminate_and_wait(child);
            return Err(HelperError::Failed("screenshot helper timed out".into()));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn helper_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.process_group(0);
    command
}

/// A hyprctl aimed at the instance that is actually alive.
///
/// The inherited signature names the instance this process's ancestors were started under.
/// After a compositor restart the desktop carries on — the display socket is recreated under
/// the same name — but the dead instance's directory is not, so every inherited hyprctl points
/// at a socket nothing answers while the rest of the session works. The live instance is the
/// one whose directory still holds a socket.
fn hyprctl_command() -> Command {
    let mut command = helper_command("hyprctl");
    if let Some(signature) = live_hyprland_instance() {
        command.env("HYPRLAND_INSTANCE_SIGNATURE", signature);
    }
    command
}

fn live_hyprland_instance() -> Option<String> {
    let root = PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?).join("hypr");
    let inherited = env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    instance_with_live_socket(&root, inherited.as_deref())
}

/// The inherited instance while its socket still exists, else the newest instance that has one.
fn instance_with_live_socket(root: &Path, inherited: Option<&str>) -> Option<String> {
    let lives = |signature: &str| root.join(signature).join(".socket.sock").exists();
    if let Some(signature) = inherited
        && lives(signature)
    {
        return Some(signature.to_owned());
    }
    let mut newest: Option<(SystemTime, String)> = None;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !lives(&name) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(UNIX_EPOCH);
        if newest
            .as_ref()
            .is_none_or(|(newest_at, _)| modified > *newest_at)
        {
            newest = Some((modified, name));
        }
    }
    newest.map(|(_, name)| name)
}

fn terminate_and_wait(child: &mut Child) {
    if let Some(process_group) = helper_process_group(child.id()) {
        // SAFETY: a negative PID targets the helper's dedicated process group. The result is
        // intentionally ignored because the group may have exited between polling and cleanup.
        let _ = unsafe { kill(process_group, SIGKILL) };
    }
    let _ = child.wait();
}

fn helper_process_group(process_id: u32) -> Option<i32> {
    i32::try_from(process_id)
        .ok()
        .filter(|process_id| *process_id > 0)
        .map(|process_id| -process_id)
}

fn wait_delay(seconds: u8, cancelled: &AtomicBool) -> bool {
    wait(Duration::from_secs(u64::from(seconds)), cancelled)
}

/// Sleeps the duration out in small steps, reporting whether cancellation cut it short.
fn wait(duration: Duration, cancelled: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if cancelled.load(Ordering::Acquire) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

fn output_path(target: Target) -> Result<PathBuf, String> {
    output_path_under(env::var_os("HOME"), target)
}

/// [`output_path`] beneath `home`, which is `$HOME` everywhere but the tests.
fn output_path_under(home: Option<OsString>, target: Target) -> Result<PathBuf, String> {
    let home = home
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("HOME is not an absolute path")?;
    reserve_output_path(&home, target, local_timestamp(SystemTime::now())?)
}

fn reserve_output_path(
    home: &Path,
    target: Target,
    timestamp: LocalTimestamp,
) -> Result<PathBuf, String> {
    let directory = home.join("Pictures").join("Screenshots");
    let directory_fd = open_screenshot_directory(home)?;
    for attempt in 0..OUTPUT_PATH_ATTEMPTS {
        let file_name = output_file_name(target, timestamp, attempt);
        let name = c_path_component(OsStr::new(&file_name))?;
        // SAFETY: `directory_fd` is a live directory descriptor and `name` is NUL-terminated.
        // EXCL atomically reserves the file while NOFOLLOW rejects a swapped final symlink.
        let fd = unsafe {
            openat(
                directory_fd.as_raw_fd(),
                name.as_ptr(),
                WRONLY | CREAT | EXCL | NOFOLLOW | CLOEXEC,
                0o600_u32,
            )
        };
        if fd >= 0 {
            // SAFETY: `openat` returned a newly owned descriptor which is immediately closed.
            drop(unsafe { File::from_raw_fd(fd) });
            return Ok(directory.join(file_name));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(format!("unable to reserve screenshot output path: {error}"));
        }
    }
    Err(format!(
        "unable to reserve screenshot output path after {OUTPUT_PATH_ATTEMPTS} collisions"
    ))
}

fn open_screenshot_directory(home: &Path) -> Result<File, String> {
    let mut directory = open_root_directory()?;
    for component in absolute_path_components(home)? {
        directory = open_existing_directory(&directory, component)?;
    }
    for component in ["Pictures", "Screenshots"] {
        directory = open_or_create_directory(&directory, component)?;
    }
    Ok(directory)
}

fn open_root_directory() -> Result<File, String> {
    let root = c"/";
    // SAFETY: `root` is a static NUL-terminated path and successful calls return an owned fd.
    let fd = unsafe { open(root.as_ptr(), DIRECTORY | NOFOLLOW | CLOEXEC) };
    if fd < 0 {
        return Err(format!(
            "unable to open filesystem root for screenshot output: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `open` returned an owned descriptor for a directory.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn open_existing_directory(parent: &File, component: &OsStr) -> Result<File, String> {
    open_directory(parent, c_path_component(component)?, "HOME")
}

fn open_or_create_directory(parent: &File, component: &str) -> Result<File, String> {
    let component = c_path_component(OsStr::new(component))?;
    // SAFETY: `parent` remains open and `component` is NUL-terminated.
    if unsafe { mkdirat(parent.as_raw_fd(), component.as_ptr(), 0o700_u32) } != 0
        && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(format!(
            "unable to create screenshot directory: {}",
            std::io::Error::last_os_error()
        ));
    }
    open_directory(parent, component, "screenshot")
}

fn open_directory(parent: &File, component: CString, label: &str) -> Result<File, String> {
    // SAFETY: `parent` remains open and `component` is NUL-terminated. NOFOLLOW rejects
    // symlinks and DIRECTORY ensures each resolved component is a directory.
    let fd = unsafe {
        openat(
            parent.as_raw_fd(),
            component.as_ptr(),
            DIRECTORY | NOFOLLOW | CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(format!(
            "unable to open {label} directory safely: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `openat` returned an owned descriptor for a directory.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn absolute_path_components(path: &Path) -> Result<Vec<&OsStr>, String> {
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return Err("HOME is not an absolute path".into());
    }
    let mut names = Vec::new();
    for component in components {
        let Component::Normal(name) = component else {
            return Err("HOME contains an unsafe path component".into());
        };
        if name.as_bytes().is_empty() || name.as_bytes().contains(&0) {
            return Err("HOME contains an unsafe path component".into());
        }
        names.push(name);
    }
    if names.is_empty() {
        return Err("HOME must not be the filesystem root".into());
    }
    Ok(names)
}

fn c_path_component(component: &OsStr) -> Result<CString, String> {
    CString::new(component.as_bytes()).map_err(|_| "screenshot path component contains NUL".into())
}

fn local_timestamp(time: SystemTime) -> Result<LocalTimestamp, String> {
    let duration = time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock precedes the Unix epoch")?;
    let local = super::local_time::local_time(duration.as_secs())
        .ok_or("unable to convert screenshot timestamp to local time")?;
    Ok(LocalTimestamp {
        month: c_int::from(local.month),
        day: c_int::from(local.day),
        year: local.year,
        hour: c_int::from(local.hour),
        minute: c_int::from(local.minute),
        second: c_int::from(local.second),
        millisecond: duration.subsec_millis(),
    })
}

fn output_file_name(target: Target, timestamp: LocalTimestamp, attempt: u8) -> String {
    let file_name = format!(
        "{}_{}-{}-{}_{:02}-{:02}-{:02}-{:03}",
        target_name(target),
        timestamp.month,
        timestamp.day,
        timestamp.year,
        timestamp.hour,
        timestamp.minute,
        timestamp.second,
        timestamp.millisecond,
    );
    match attempt {
        0 => format!("{file_name}.png"),
        _ => format!("{file_name}_{attempt}.png"),
    }
}

fn target_name(target: Target) -> &'static str {
    match target {
        Target::All => "all",
        Target::Monitor => "monitor",
        Target::Window => "window",
        Target::Area => "area",
    }
}

/// The active window's foreign-toplevel identifier, or nothing when no window is focused.
///
/// A field split rather than a JSON parser, exactly as the geometry read before it: the value is
/// hexadecimal digits Hyprland minted itself, so no escape can appear inside the quotes.
fn hyprland_toplevel(json: &str) -> Option<String> {
    let value = json
        .split_once("\"stableId\":")?
        .1
        .trim_start()
        .strip_prefix('"')?;
    let (value, _) = value.split_once('"')?;
    (!value.is_empty()).then(|| value.to_owned())
}

fn area_geometry(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then_some(value.to_owned())
}

fn slurp_error_is_cancellation(error: &str) -> bool {
    error.starts_with("slurp failed with status")
}

#[derive(Debug)]
enum HelperError {
    Cancelled,
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::Target;
    use super::{
        CaptureStep, Completion, GrimScope, HelperError, LocalTimestamp, absolute_path_components,
        area_geometry, capture_plan, check_copy_deadline, copy_completion, finish_capture,
        grim_arguments, helper_command, helper_process_group, helper_with_reader,
        hyprland_toplevel, instance_with_live_socket, output_file_name, output_path_under,
        poll_timeout_millis, read_bounded_png, reserve_output_path, slurp_error_is_cancellation,
    };
    use std::ffi::{c_int, c_long};
    use std::fs;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Stdio;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn grim_arguments_are_literal_and_target_specific() {
        assert_eq!(
            grim_arguments(
                Path::new("/tmp/capture.png"),
                true,
                GrimScope::Output("DP-1")
            ),
            ["-c", "-o", "DP-1", "/tmp/capture.png"]
        );
        assert_eq!(
            grim_arguments(
                Path::new("/tmp/capture.png"),
                false,
                GrimScope::Region("1,2 3x4")
            ),
            ["-g", "1,2 3x4", "/tmp/capture.png"]
        );
        // A window is captured by its own identity, never by the rectangle under it — the
        // rectangle also holds whatever happens to overlap it.
        assert_eq!(
            grim_arguments(
                Path::new("/tmp/capture.png"),
                false,
                GrimScope::Toplevel("18000003")
            ),
            ["-T", "18000003", "/tmp/capture.png"]
        );
        assert_eq!(
            grim_arguments(Path::new("/tmp/capture.png"), false, GrimScope::Everything),
            ["/tmp/capture.png"]
        );
    }

    #[test]
    fn the_delay_runs_before_the_area_picker() {
        // A three-second timer means the crosshair appears in three seconds — over whatever
        // the wait was for — and the capture fires the moment the selection is let go.
        assert_eq!(
            capture_plan(Target::Area),
            [
                CaptureStep::Delay,
                CaptureStep::SelectArea,
                CaptureStep::Grim,
            ]
        );
    }

    #[test]
    fn non_area_capture_plans_keep_their_existing_order() {
        assert_eq!(
            capture_plan(Target::All),
            [CaptureStep::Delay, CaptureStep::Grim]
        );
        assert_eq!(
            capture_plan(Target::Monitor),
            [CaptureStep::Delay, CaptureStep::Grim]
        );
        assert_eq!(
            capture_plan(Target::Window),
            [
                CaptureStep::Delay,
                CaptureStep::SelectWindow,
                CaptureStep::Grim,
            ]
        );
    }
    #[test]
    fn a_dead_inherited_instance_falls_back_to_the_one_with_a_socket() {
        // After a compositor restart the environment still names the dead instance; hyprctl
        // must be aimed at whichever instance actually has a socket, or window capture fails
        // in every process started before the restart.
        let root = std::env::temp_dir().join(format!("rhyven-hypr-{}", std::process::id()));
        fs::create_dir_all(root.join("dead")).unwrap();
        fs::create_dir_all(root.join("live")).unwrap();
        fs::write(root.join("live").join(".socket.sock"), b"").unwrap();

        assert_eq!(
            instance_with_live_socket(&root, Some("dead")),
            Some("live".into())
        );
        // An inherited signature that still lives is kept: it is the instance that started us.
        assert_eq!(
            instance_with_live_socket(&root, Some("live")),
            Some("live".into())
        );
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(instance_with_live_socket(&root, None), None);
    }

    #[test]
    fn parses_the_active_window_identity() {
        assert_eq!(
            hyprland_toplevel(r#"{"class":"ghostty","stableId": "18000003","at":[10,20]}"#),
            Some("18000003".into())
        );
    }
    #[test]
    fn no_focused_window_reads_as_nothing_to_capture() {
        assert_eq!(hyprland_toplevel(r#"{"at":[10,20]}"#), None);
        assert_eq!(hyprland_toplevel(r#"{"stableId": ""}"#), None);
    }
    #[test]
    fn empty_area_selection_is_cancellation() {
        assert_eq!(area_geometry(" \n"), None);
        assert!(slurp_error_is_cancellation(
            "slurp failed with status exit status: 1"
        ));
    }
    #[test]
    fn output_path_rejects_relative_home_directory() {
        assert!(absolute_path_components(Path::new("Pictures/Screenshots")).is_err());
    }
    #[test]
    fn output_path_has_png_file_name() {
        // A private home: the real one would gain a `Pictures/Screenshots` every test run.
        let home = temporary_directory("home");
        let path = output_path_under(Some(home.clone().into_os_string()), Target::All).unwrap();
        assert_eq!(
            path.extension().and_then(|value| value.to_str()),
            Some("png")
        );
        assert_eq!(
            path.parent(),
            Some(home.join("Pictures").join("Screenshots").as_path())
        );
        assert!(
            path.is_file(),
            "the output path is reserved, not merely named"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn output_path_needs_an_absolute_home() {
        assert!(output_path_under(None, Target::All).is_err());
        assert!(output_path_under(Some("Pictures".into()), Target::All).is_err());
    }

    /// A reader thread the kernel refuses leaves the helper already running and nothing else that
    /// would ever wait for it: it is killed and reaped before the error, which names it, returns.
    #[test]
    fn a_refused_output_reader_kills_and_reaps_its_helper() {
        // Coreutils ships `sleep`, so its absence is a broken machine rather than a reason to
        // pass this test without asserting anything.
        let sleep = installed_program("sleep")
            .expect("an executable `sleep` on PATH, in /usr/bin or in /bin");
        // A duration nothing else on the machine is sleeping for, so the helper is found by its
        // command line and no other process is mistaken for it.
        let duration = format!(
            "30.{:09}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
        );
        let mut helper = None;

        let result = helper_with_reader(
            helper_command(&sleep),
            &sleep,
            std::slice::from_ref(&duration),
            Stdio::null(),
            &AtomicBool::new(false),
            Some(Instant::now() + Duration::from_secs(10)),
            |output| {
                // `spawn` has returned, so the helper has already been executed — and nothing has
                // waited for it yet, so its id still names it and no other process: a pidfd opened
                // now keeps naming it after the id itself is free to be handed out again.
                helper = process_running(&[&sleep, &duration]).map(|id| {
                    let pidfd = pidfd_open(id).expect("a pidfd for the running helper");
                    let state = child_state(&pidfd);
                    (pidfd, state)
                });
                drop(output);
                Err(std::io::Error::other("reader refused"))
            },
        );

        let (helper, state_when_refused) =
            helper.expect("the helper was running when its reader was refused");
        assert_eq!(
            state_when_refused,
            ChildState::Running,
            "the helper found is this process's own child, still running"
        );
        match result {
            Err(HelperError::Failed(error)) => assert!(
                error.contains(&sleep) && error.contains("reader refused"),
                "{error}"
            ),
            other => panic!("expected the refusal to be reported, got {other:?}"),
        }
        // Reaped and not merely killed: an exited child stays waitable until its parent waits.
        assert_eq!(child_state(&helper), ChildState::Reaped);
    }

    /// Where this machine keeps `name`: the first executable of that name on `PATH`, then the two
    /// directories coreutils lives in on one layout or the other.
    fn installed_program(name: &str) -> Option<String> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .chain(["/usr/bin", "/bin"].map(std::path::PathBuf::from))
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(name))
            .filter(|candidate| {
                candidate.metadata().is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
            .find_map(|candidate| candidate.into_os_string().into_string().ok())
    }

    const SYS_PIDFD_OPEN: c_long = 434;
    const P_PIDFD: c_int = 3;
    const WNOHANG: c_int = 1;
    const WEXITED: c_int = 4;
    const WNOWAIT: c_int = 0x0100_0000;
    const ECHILD: i32 = 10;

    /// `siginfo_t`: 128 bytes, of which only the signal number is read here.
    #[repr(C, align(8))]
    struct SigInfo {
        signal: c_int,
        _rest: [u8; 124],
    }

    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
        fn waitid(id_type: c_int, id: u32, info: *mut SigInfo, options: c_int) -> c_int;
    }

    /// What became of a child, asked through its pidfd rather than its reusable id.
    #[derive(Debug, PartialEq, Eq)]
    enum ChildState {
        Running,
        /// Exited, and still waiting for its parent to collect it.
        Unreaped,
        /// Collected — or never this process's child to begin with.
        Reaped,
    }

    fn pidfd_open(id: u32) -> std::io::Result<OwnedFd> {
        let id = c_int::try_from(id).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        let flags: c_int = 0;
        // SAFETY: pidfd_open takes a process id and flags by value and returns a new descriptor.
        let fd = unsafe { syscall(SYS_PIDFD_OPEN, id, flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the syscall returned a descriptor nothing else owns.
        Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
    }

    /// Asks without collecting: `WNOWAIT` leaves an exited child for whoever reaps it.
    fn child_state(pidfd: &OwnedFd) -> ChildState {
        let mut info = SigInfo {
            signal: 0,
            _rest: [0; 124],
        };
        let descriptor = u32::try_from(pidfd.as_raw_fd()).expect("an open descriptor");
        // SAFETY: `info` is a writable siginfo_t-sized buffer for the duration of the call, and
        // the pidfd stays open across it.
        let result = unsafe { waitid(P_PIDFD, descriptor, &mut info, WEXITED | WNOHANG | WNOWAIT) };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(ECHILD), "waitid: {error}");
            return ChildState::Reaped;
        }
        // Linux writes a signal number of zero when nothing has exited yet.
        if info.signal == 0 {
            ChildState::Running
        } else {
            ChildState::Unreaped
        }
    }

    /// The process whose command line is exactly `arguments`, by its id.
    fn process_running(arguments: &[&str]) -> Option<u32> {
        fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
            let id = entry.file_name().to_str()?.parse().ok()?;
            let command_line = fs::read(entry.path().join("cmdline")).ok()?;
            command_line
                .strip_suffix(b"\0")?
                .split(|byte| *byte == 0)
                .eq(arguments.iter().map(|argument| argument.as_bytes()))
                .then_some(id)
        })
    }

    #[test]
    fn output_file_names_use_target_and_local_timestamp_format() {
        let timestamp = LocalTimestamp {
            month: 8,
            day: 3,
            year: 2026,
            hour: 1,
            minute: 2,
            second: 3,
            millisecond: 4,
        };

        assert_eq!(
            output_file_name(Target::All, timestamp, 0),
            "all_8-3-2026_01-02-03-004.png"
        );
        assert_eq!(
            output_file_name(Target::Monitor, timestamp, 0),
            "monitor_8-3-2026_01-02-03-004.png"
        );
        assert_eq!(
            output_file_name(Target::Window, timestamp, 0),
            "window_8-3-2026_01-02-03-004.png"
        );
        assert_eq!(
            output_file_name(Target::Area, timestamp, 0),
            "area_8-3-2026_01-02-03-004.png"
        );
    }

    #[test]
    fn output_path_adds_a_bounded_suffix_only_after_a_collision() {
        let home = temporary_directory("collision");
        let timestamp = LocalTimestamp {
            month: 8,
            day: 3,
            year: 2026,
            hour: 1,
            minute: 2,
            second: 3,
            millisecond: 4,
        };
        let first = reserve_output_path(&home, Target::All, timestamp).unwrap();
        let second = reserve_output_path(&home, Target::All, timestamp).unwrap();

        assert_eq!(
            first.file_name().and_then(|name| name.to_str()),
            Some("all_8-3-2026_01-02-03-004.png")
        );
        assert_eq!(
            second.file_name().and_then(|name| name.to_str()),
            Some("all_8-3-2026_01-02-03-004_1.png")
        );

        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn output_path_rejects_unsafe_home_components() {
        for path in [
            Path::new("/tmp/../home"),
            Path::new("/"),
            Path::new("relative"),
        ] {
            assert!(absolute_path_components(path).is_err(), "{path:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn output_path_rejects_symlinked_directory_components() {
        use std::os::unix::fs::symlink;

        let home = temporary_directory("symlink");
        fs::create_dir(home.join("Pictures")).unwrap();
        symlink("/tmp", home.join("Pictures").join("Screenshots")).unwrap();

        assert!(
            reserve_output_path(
                &home,
                Target::All,
                LocalTimestamp {
                    month: 8,
                    day: 3,
                    year: 2026,
                    hour: 1,
                    minute: 2,
                    second: 3,
                    millisecond: 4,
                }
            )
            .is_err()
        );

        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn clipboard_copy_failure_preserves_the_saved_output_path() {
        let path = Path::new("/tmp/capture.png").to_owned();
        assert_eq!(
            copy_completion(
                path.clone(),
                Err(HelperError::Failed("wl-copy failed".into()))
            ),
            Completion::SavedButNotCopied {
                path,
                error: "wl-copy failed".into(),
            }
        );
    }

    #[test]
    fn successful_clipboard_copy_remains_a_saved_completion() {
        let path = Path::new("/tmp/capture.png").to_owned();
        assert_eq!(
            copy_completion(path.clone(), Ok(())),
            Completion::Saved(path)
        );
    }

    #[test]
    fn clipboard_copy_cancellation_remains_a_cancelled_capture() {
        assert_eq!(
            copy_completion(
                Path::new("/tmp/capture.png").to_owned(),
                Err(HelperError::Cancelled)
            ),
            Completion::Cancelled
        );
    }

    #[test]
    fn cancelled_capture_removes_its_reserved_output() {
        let path = test_output_path("cancelled");
        fs::write(&path, b"partial screenshot").unwrap();

        assert_eq!(
            finish_capture(&path, Completion::Cancelled),
            Completion::Cancelled
        );
        assert!(!path.exists());
    }

    #[test]
    fn failed_capture_removes_its_reserved_output() {
        let path = test_output_path("failed");
        fs::write(&path, b"partial screenshot").unwrap();
        let completion = Completion::Failed("grim failed".into());

        assert_eq!(finish_capture(&path, completion.clone()), completion);
        assert!(!path.exists());
    }

    #[test]
    fn cleanup_failure_preserves_the_capture_diagnosis() {
        let path = test_output_path("cleanup-failure");
        fs::create_dir(&path).unwrap();
        let completion = Completion::Failed("grim failed".into());

        assert_eq!(finish_capture(&path, completion.clone()), completion);
        assert!(path.is_dir());
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn clipboard_copy_failure_keeps_the_saved_output() {
        let path = test_output_path("clipboard-failure");
        fs::write(&path, b"complete screenshot").unwrap();
        let completion = Completion::SavedButNotCopied {
            path: path.clone(),
            error: "wl-copy failed".into(),
        };

        assert_eq!(finish_capture(&path, completion.clone()), completion);
        assert!(path.exists());
        fs::remove_file(path).unwrap();
    }

    fn test_output_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "rhyven-screenshot-{name}-{}-{}.png",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ))
    }

    fn temporary_directory(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rhyven-screenshot-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn wl_copy_write_poll_never_waits_longer_than_its_cancellation_interval() {
        let now = Instant::now();

        assert_eq!(poll_timeout_millis(now, now), 0);
        assert_eq!(poll_timeout_millis(now, now + Duration::from_secs(30)), 10);
    }

    #[test]
    fn cancelled_wl_copy_write_stops_before_its_deadline() {
        let cancelled = AtomicBool::new(true);

        assert!(matches!(
            check_copy_deadline(&cancelled, Instant::now() + Duration::from_secs(30)),
            Err(HelperError::Cancelled)
        ));
    }

    #[test]
    fn helper_cleanup_targets_the_entire_process_group() {
        assert_eq!(helper_process_group(42), Some(-42));
    }

    #[test]
    fn helper_cleanup_rejects_invalid_process_group_ids() {
        assert_eq!(helper_process_group(0), None);
        assert_eq!(helper_process_group(u32::MAX), None);
    }

    #[test]
    fn read_bounded_png_accepts_regular_png_and_rejects_symlink() {
        use std::os::unix::fs::symlink;

        let dir = temporary_directory("png-read");
        let real = dir.join("capture.png");
        let link = dir.join("link.png");
        let png = b"\x89PNG\r\n\x1a\npayload";
        fs::write(&real, png).unwrap();
        symlink(&real, &link).unwrap();

        assert_eq!(read_bounded_png(&real).unwrap(), png);
        assert!(read_bounded_png(&link).is_err());

        fs::remove_dir_all(dir).unwrap();
    }
}
