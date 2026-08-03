//! Narrow, shell-free adapters for screenshot helpers.

use crate::features::screenshot::model::Target;
use std::env;
use std::ffi::{CString, OsStr, c_char, c_int, c_long};
use std::fs::{self, File};
use std::io::Read;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HELPER_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HELPER_OUTPUT: usize = 16 * 1024;
const MAX_PNG_BYTES: u64 = 64 * 1024 * 1024;
const WRITE_POLL_INTERVAL: Duration = Duration::from_millis(10);
const WRITE_POLL_INTERVAL_MILLIS: i32 = 10;
const O_NONBLOCK: i32 = 0o4_000;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const POLL_OUT: i16 = 0x0004;
const POLL_ERROR: i16 = 0x0008;
const POLL_HANGUP: i16 = 0x0010;
const POLL_INVALID: i16 = 0x0020;
const SIGKILL: i32 = 9;
const O_WRONLY: i32 = 0o1;
const O_CREAT: i32 = 0o100;
const O_EXCL: i32 = 0o200;
const O_DIRECTORY: i32 = 0o200_000;
const O_NOFOLLOW: i32 = 0o400_000;
const O_CLOEXEC: i32 = 0o2_000_000;
const OUTPUT_PATH_ATTEMPTS: u8 = 32;
const NOTIFICATION_CAPACITY: usize = 4;
const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(35);
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

static NOTIFICATIONS: OnceLock<SyncSender<Notification>> = OnceLock::new();

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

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
    fn fcntl(fd: i32, command: i32, ...) -> i32;
    fn kill(process_id: i32, signal: i32) -> i32;
    fn localtime_r(time: *const i64, result: *mut Tm) -> *mut Tm;
    fn mkdirat(directory_fd: i32, path: *const i8, mode: u32) -> i32;
    fn open(path: *const i8, flags: i32, ...) -> i32;
    fn openat(directory_fd: i32, path: *const i8, flags: i32, ...) -> i32;
    fn poll(fds: *mut PollFd, count: usize, timeout: i32) -> i32;
    fn write(fd: i32, buffer: *const u8, count: usize) -> isize;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) generation: u64,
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

pub(crate) struct Worker {
    receiver: Receiver<(u64, Completion)>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub(crate) fn start(request: Request) -> Result<Self, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("wayface-screenshot".into())
            .spawn(move || {
                let generation = request.generation;
                let completion = capture(request, &worker_cancelled);
                let _ = sender.send((generation, completion));
            })
            .map_err(|error| format!("unable to start screenshot worker: {error}"))?;
        Ok(Self {
            receiver,
            cancelled,
            thread: Some(thread),
        })
    }

    pub(crate) fn try_take(&self) -> Option<(u64, Completion)> {
        self.receiver.try_recv().ok()
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) fn notify(summary: &str, body: &str, image: Option<&Path>) {
    let notification = Notification {
        summary: summary.into(),
        body: body.into(),
        image: image.map(Path::to_path_buf),
    };
    let sender = NOTIFICATIONS.get_or_init(start_notification_manager);
    let _ = sender.try_send(notification);
}

#[derive(Debug)]
struct Notification {
    summary: String,
    body: String,
    image: Option<PathBuf>,
}

fn start_notification_manager() -> SyncSender<Notification> {
    let (sender, receiver) = mpsc::sync_channel(NOTIFICATION_CAPACITY);
    // The manager owns and reaps every notification and opener child. It is intentionally
    // detached because it must remain available after the overlay closes for an action click.
    let _ = thread::Builder::new()
        .name("wayface-notify".into())
        .spawn(move || {
            while let Ok(notification) = receiver.recv() {
                show_notification(notification);
            }
        });
    sender
}

fn show_notification(notification: Notification) {
    let action = match run_notification(&notification) {
        NotificationResult::Completed(action) => action,
        // Older notify-send implementations and servers can reject image/action hints. A plain
        // notification still reports capture success without retrying a timed-out request.
        NotificationResult::Failed if notification.image.is_some() => {
            run_notification(&Notification {
                summary: notification.summary.clone(),
                body: notification.body.clone(),
                image: None,
            })
            .into_action()
        }
        NotificationResult::Failed => None,
    };
    if let Some(path) = notification.image {
        match action.as_deref() {
            Some("open") => open_capture(&path),
            Some("folder") => open_capture_location(&path),
            _ => {}
        }
    }
}

enum NotificationResult {
    Completed(Option<String>),
    Failed,
}

impl NotificationResult {
    fn into_action(self) -> Option<String> {
        match self {
            Self::Completed(action) => action,
            Self::Failed => None,
        }
    }
}

fn run_notification(notification: &Notification) -> NotificationResult {
    let Ok(mut child) = notification_command(notification).spawn() else {
        return NotificationResult::Failed;
    };
    wait_notification(&mut child)
}

fn notification_command(notification: &Notification) -> Command {
    let mut command = Command::new("notify-send");
    command
        .arg("-a")
        .arg("Wayface")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if notification.image.is_some() {
        command
            .arg("--icon=image")
            .arg("--action=open=Open image")
            .arg("--action=folder=Show in Files");
    }
    command.arg(&notification.summary).arg(&notification.body);
    command
}

fn wait_notification(child: &mut Child) -> NotificationResult {
    let deadline = Instant::now() + NOTIFICATION_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut output = String::new();
                let _ = child
                    .stdout
                    .take()
                    .and_then(|mut stdout| stdout.read_to_string(&mut output).ok());
                return NotificationResult::Completed(output.lines().next().map(str::to_owned));
            }
            Ok(Some(_)) | Err(_) => return NotificationResult::Failed,
            Ok(None) if Instant::now() >= deadline => {
                terminate_and_wait(child);
                return NotificationResult::Completed(None);
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn open_capture(path: &Path) {
    let Ok(mut child) = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = Instant::now() + OPEN_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if Instant::now() >= deadline => {
                terminate_and_wait(&mut child);
                return;
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn open_capture_location(path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    open_capture(parent);
}

fn capture(request: Request, cancelled: &AtomicBool) -> Completion {
    let output = match output_path(request.target) {
        Ok(path) => path,
        Err(error) => return Completion::Failed(error),
    };
    let mut geometry = None;
    let mut result = Ok(());
    for step in capture_plan(request.target) {
        result = match step {
            CaptureStep::Delay if wait_delay(request.delay_seconds, cancelled) => {
                Err(HelperError::Cancelled)
            }
            CaptureStep::Delay => Ok(()),
            CaptureStep::SelectArea => match helper_output("slurp", &["-f", "%x,%y %wx%h"], cancelled)
            {
                Ok(value) => match area_geometry(&value) {
                    Some(value) => {
                        geometry = Some(value);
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
            CaptureStep::SelectWindow => match helper_output("hyprctl", &["activewindow", "-j"], cancelled)
            {
                Ok(value) => match hyprland_geometry(&value) {
                    Some(value) => {
                        geometry = Some(value);
                        Ok(())
                    }
                    None => return Completion::Cancelled,
                },
                Err(error) => Err(error),
            },
            CaptureStep::Grim => match request.target {
                Target::All => grim(&output, request.include_cursor, None, None, cancelled),
                Target::Monitor => match request.output_name.as_deref() {
                    Some(name) => grim(&output, request.include_cursor, Some(name), None, cancelled),
                    None => Err(HelperError::Failed(
                        "Monitor capture is unavailable because the active wl_output name is not available"
                            .into(),
                    )),
                },
                Target::Window | Target::Area => grim(
                    &output,
                    request.include_cursor,
                    None,
                    geometry.as_deref(),
                    cancelled,
                ),
            },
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
        Target::Area => &[
            CaptureStep::Delay,
            CaptureStep::SelectArea,
            CaptureStep::Grim,
        ],
    }
}

fn grim(
    output: &Path,
    cursor: bool,
    monitor: Option<&str>,
    geometry: Option<&str>,
    cancelled: &AtomicBool,
) -> Result<(), HelperError> {
    let arguments = grim_arguments(output, cursor, monitor, geometry);
    helper("grim", &arguments, Stdio::null(), cancelled).map(|_| ())
}

fn grim_arguments(
    output: &Path,
    cursor: bool,
    monitor: Option<&str>,
    geometry: Option<&str>,
) -> Vec<String> {
    let mut arguments = Vec::new();
    if cursor {
        arguments.push("-c".into());
    }
    if let Some(monitor) = monitor {
        arguments.extend(["-o".into(), monitor.into()]);
    }
    if let Some(geometry) = geometry {
        arguments.extend(["-g".into(), geometry.into()]);
    }
    arguments.push(output.display().to_string());
    arguments
}

fn copy_png(path: &Path, cancelled: &AtomicBool) -> Result<(), HelperError> {
    let metadata = fs::metadata(path).map_err(|error| {
        HelperError::Failed(format!("screenshot output is unavailable: {error}"))
    })?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_PNG_BYTES {
        return Err(HelperError::Failed(
            "screenshot output is not a bounded PNG file".into(),
        ));
    }
    let mut bytes =
        Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(MAX_PNG_BYTES as usize));
    File::open(path)
        .map_err(|error| HelperError::Failed(format!("unable to open screenshot PNG: {error}")))?
        .take(MAX_PNG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| HelperError::Failed(format!("unable to read screenshot PNG: {error}")))?;
    if bytes.len() > MAX_PNG_BYTES as usize || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(HelperError::Failed(
            "screenshot output is not a valid bounded PNG".into(),
        ));
    }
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
    wait_child_until(&mut child, cancelled, deadline).map(|_| ())
}

fn write_png_to_child(
    stdin: &mut ChildStdin,
    bytes: &[u8],
    cancelled: &AtomicBool,
    deadline: Instant,
) -> Result<(), HelperError> {
    let fd = stdin.as_raw_fd();
    // SAFETY: `stdin` owns `fd` for this function's lifetime. We only add O_NONBLOCK.
    let flags = unsafe { fcntl(fd, F_GETFL) };
    if flags < 0
        // SAFETY: `stdin` still owns `fd`, and this only updates its status flags.
        || unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) } < 0
    {
        return Err(HelperError::Failed(
            "unable to configure wl-copy standard input".into(),
        ));
    }

    let mut offset = 0;
    while offset < bytes.len() {
        check_copy_deadline(cancelled, deadline)?;
        // SAFETY: `stdin` owns `fd`; `bytes[offset..]` remains valid for this synchronous call.
        let written = unsafe { write(fd, bytes[offset..].as_ptr(), bytes.len() - offset) };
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
            events: POLL_OUT,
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
            if poll_fd.revents & (POLL_ERROR | POLL_HANGUP | POLL_INVALID) != 0 {
                return Err(HelperError::Failed("wl-copy closed standard input".into()));
            }
            if poll_fd.revents & POLL_OUT != 0 {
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
    program: &str,
    arguments: &[&str],
    cancelled: &AtomicBool,
) -> Result<String, HelperError> {
    let arguments = arguments
        .iter()
        .map(|value| (*value).to_owned())
        .collect::<Vec<_>>();
    let output = helper(program, &arguments, Stdio::null(), cancelled)?;
    String::from_utf8(output)
        .map_err(|_| HelperError::Failed(format!("{program} returned non-UTF-8 output")))
}

fn helper(
    program: &str,
    arguments: &[String],
    stdin: Stdio,
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, HelperError> {
    let mut child = helper_command(program)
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
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        output
            .take((MAX_HELPER_OUTPUT + 1) as u64)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let status = wait_child(&mut child, cancelled)?;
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

fn wait_child(
    child: &mut Child,
    cancelled: &AtomicBool,
) -> Result<std::process::ExitStatus, HelperError> {
    wait_child_until(child, cancelled, Instant::now() + HELPER_TIMEOUT)
}

fn wait_child_until(
    child: &mut Child,
    cancelled: &AtomicBool,
    deadline: Instant,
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
        if Instant::now() >= deadline {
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
    let deadline = Instant::now() + Duration::from_secs(u64::from(seconds));
    while Instant::now() < deadline {
        if cancelled.load(Ordering::Acquire) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

fn output_path(target: Target) -> Result<PathBuf, String> {
    let home = env::var_os("HOME")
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
        // O_EXCL atomically reserves the file while O_NOFOLLOW rejects a swapped final symlink.
        let fd = unsafe {
            openat(
                directory_fd.as_raw_fd(),
                name.as_ptr(),
                O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC,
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
    let fd = unsafe { open(root.as_ptr(), O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) };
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
    // SAFETY: `parent` remains open and `component` is NUL-terminated. O_NOFOLLOW rejects
    // symlinks and O_DIRECTORY ensures each resolved component is a directory.
    let fd = unsafe {
        openat(
            parent.as_raw_fd(),
            component.as_ptr(),
            O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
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
    let seconds =
        i64::try_from(duration.as_secs()).map_err(|_| "system clock exceeds local time range")?;
    let mut local_tm = MaybeUninit::<Tm>::uninit();
    // SAFETY: `seconds` and `local_tm` remain valid for this call. On Linux, `time_t` is a signed
    // 64-bit integer and `localtime_r` initializes the supplied `Tm` on a non-null return.
    let result = unsafe { localtime_r(&seconds, local_tm.as_mut_ptr()) };
    if result.is_null() {
        return Err(format!(
            "unable to convert screenshot timestamp to local time: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: A non-null `localtime_r` return guarantees the `Tm` at `local` was initialized.
    let local = unsafe { local_tm.assume_init() };
    Ok(LocalTimestamp {
        month: local.tm_mon + 1,
        day: local.tm_mday,
        year: local.tm_year + 1900,
        hour: local.tm_hour,
        minute: local.tm_min,
        second: local.tm_sec,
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

fn hyprland_geometry(json: &str) -> Option<String> {
    let at = json_array(json, "at")?;
    let size = json_array(json, "size")?;
    Some(format!("{},{} {}x{}", at.0, at.1, size.0, size.1))
}

fn json_array(json: &str, name: &str) -> Option<(i32, i32)> {
    let value = json
        .split_once(&format!("\"{name}\":"))?
        .1
        .trim_start()
        .strip_prefix('[')?;
    let (left, value) = value.split_once(',')?;
    let (right, _) = value.split_once(']')?;
    Some((left.trim().parse().ok()?, right.trim().parse().ok()?))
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
    use super::{
        CaptureStep, Completion, HelperError, LocalTimestamp, Notification,
        absolute_path_components, area_geometry, capture_plan, check_copy_deadline,
        copy_completion, finish_capture, grim_arguments, helper_process_group, hyprland_geometry,
        notification_command, output_file_name, output_path, poll_timeout_millis,
        reserve_output_path, slurp_error_is_cancellation,
    };
    use crate::features::screenshot::model::Target;
    use std::ffi::OsString;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn grim_arguments_are_literal_and_target_specific() {
        assert_eq!(
            grim_arguments(Path::new("/tmp/capture.png"), true, Some("DP-1"), None),
            ["-c", "-o", "DP-1", "/tmp/capture.png"]
        );
        assert_eq!(
            grim_arguments(Path::new("/tmp/capture.png"), false, None, Some("1,2 3x4")),
            ["-g", "1,2 3x4", "/tmp/capture.png"]
        );
    }

    #[test]
    fn saved_capture_notification_uses_literal_image_and_open_action_arguments() {
        let path = Path::new("/tmp/capture;$(ignored).png");
        let notification = Notification {
            summary: "Saved".into(),
            body: "Saved capture".into(),
            image: Some(path.into()),
        };

        let arguments: Vec<_> = notification_command(&notification)
            .get_args()
            .map(OsString::from)
            .collect();

        assert_eq!(
            arguments,
            [
                OsString::from("-a"),
                OsString::from("Wayface"),
                OsString::from("--icon=image"),
                OsString::from("--action=open=Open image"),
                OsString::from("--action=folder=Show in Files"),
                OsString::from("Saved"),
                OsString::from("Saved capture"),
            ]
        );
    }

    #[test]
    fn area_plan_delays_before_selection_and_capture() {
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
    fn parses_hyprland_window_geometry() {
        assert_eq!(
            hyprland_geometry(r#"{"at":[10,20],"size":[300,400]}"#),
            Some("10,20 300x400".into())
        );
    }
    #[test]
    fn rejects_missing_hyprland_window_geometry() {
        assert_eq!(hyprland_geometry(r#"{"at":[10,20]}"#), None);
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
        let path = output_path(Target::All).unwrap();
        assert_eq!(
            path.extension().and_then(|value| value.to_str()),
            Some("png")
        );
        let _ = std::fs::remove_file(path);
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
            "wayface-screenshot-{name}-{}-{}.png",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ))
    }

    fn temporary_directory(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "wayface-screenshot-{name}-{}-{}",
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
}
