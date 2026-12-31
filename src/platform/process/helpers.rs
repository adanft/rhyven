//! Short-lived, shell-owned children. Applications and session locks never enter this pool.

use super::{CHILD_WAIT_STEP, SIGKILL, kill};
use crate::platform::descriptor;
use std::cell::RefCell;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const CAPACITY: usize = 4;
/// Between two looks at a child that may take minutes.
const SUPERVISION_STEP: Duration = Duration::from_millis(20);
const CLEANUP_BUDGET: Duration = Duration::from_millis(25);

#[derive(Default)]
struct Custody {
    active: usize,
    retired: Vec<Child>,
}

/// One owner-thread pool, retained across requests/reconnects. A killed child that the kernel
/// has not released keeps its admission slot: repeated failures cannot grow children or reapers.
/// No reader or reaper threads are created. Construct inside a worker, not before moving it.
#[derive(Clone, Default)]
pub(crate) struct Helpers {
    custody: Rc<RefCell<Custody>>,
    cancelled: Arc<AtomicBool>,
}

pub(crate) struct Helper {
    child: Option<Child>,
    custody: Helpers,
    reaped: bool,
    signalled: bool,
    wait_failed: bool,
}

impl Helpers {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub(crate) fn new(cancelled: Arc<AtomicBool>) -> Self {
        Self {
            cancelled,
            ..Self::default()
        }
    }

    pub(crate) fn spawn(&self, mut command: Command) -> io::Result<Helper> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::other("helper owner is stopping"));
        }
        {
            let mut custody = self.custody.borrow_mut();
            custody
                .retired
                .retain_mut(|child| !matches!(child.try_wait(), Ok(Some(_))));
            if custody.active + custody.retired.len() >= CAPACITY {
                return Err(io::Error::other(
                    "helper custody is full; waiting for killed children",
                ));
            }
        }
        command.process_group(0);
        let parent = std::process::id();
        // SAFETY: only async-signal-safe Linux syscalls run between fork and exec. A helper is
        // tied to its creating thread; a process-containment exit cannot leave it running.
        unsafe {
            command.pre_exec(move || {
                unsafe extern "C" {
                    fn prctl(option: i32, argument: i32) -> i32;
                    fn getppid() -> i32;
                }
                const PR_SET_PDEATHSIG: i32 = 1;
                if prctl(PR_SET_PDEATHSIG, SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if getppid() as u32 != parent {
                    return Err(io::Error::other("helper owner exited before exec"));
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        self.custody.borrow_mut().active += 1;
        Ok(Helper {
            child: Some(child),
            custody: self.clone(),
            reaped: false,
            signalled: false,
            wait_failed: false,
        })
    }

    /// Execution and pipe capture share one deadline. Cleanup adds at most 25 ms; a child still
    /// pending afterwards remains in this owner's bounded custody, never in a detached waiter.
    pub(crate) fn output_until(
        &self,
        command: Command,
        deadline: Instant,
        max_stdout: usize,
    ) -> io::Result<Option<Output>> {
        self.capture_until(command, deadline, max_stdout, false)
    }

    pub(crate) fn stderr_until(
        &self,
        command: Command,
        deadline: Instant,
        limit: usize,
    ) -> io::Result<Option<Output>> {
        self.capture_until(command, deadline, limit, true)
    }

    fn capture_until(
        &self,
        command: Command,
        deadline: Instant,
        max_stdout: usize,
        stderr: bool,
    ) -> io::Result<Option<Output>> {
        self.capture_with_reader(command, deadline, max_stdout, stderr, |pipe, bytes| {
            pipe.read(bytes)
        })
    }

    pub(super) fn capture_with_reader(
        &self,
        mut command: Command,
        deadline: Instant,
        max_stdout: usize,
        stderr: bool,
        mut read: impl FnMut(&mut std::fs::File, &mut [u8]) -> io::Result<usize>,
    ) -> io::Result<Option<Output>> {
        if expired(deadline, &self.cancelled) {
            return Ok(None);
        }
        command.stdin(Stdio::null());
        if stderr {
            command.stdout(Stdio::null()).stderr(Stdio::piped());
        } else {
            command.stdout(Stdio::piped()).stderr(Stdio::null());
        }
        let mut helper = match self.spawn(command) {
            Ok(helper) => helper,
            Err(_) if self.is_cancelled() => return Ok(None),
            Err(error) => return Err(error),
        };
        let result = (|| {
            let pipe: std::os::fd::OwnedFd = if stderr {
                helper
                    .child
                    .as_mut()
                    .and_then(|child| child.stderr.take())
                    .ok_or_else(|| io::Error::other("child stderr was not captured"))?
                    .into()
            } else {
                helper.take_stdout()?.into()
            };
            if !descriptor::set_nonblocking(pipe.as_raw_fd()) {
                return Err(io::Error::last_os_error());
            }
            let mut stdout = std::fs::File::from(pipe);
            let mut bytes = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                if expired(deadline, &self.cancelled) {
                    return Ok(None);
                }
                // One bounded read per turn, including with an endlessly writable producer.
                match read(&mut stdout, &mut chunk) {
                    Ok(0) => break,
                    Ok(count) => {
                        if count > max_stdout.saturating_sub(bytes.len()) {
                            return Err(io::Error::other(if stderr {
                                "child stderr exceeded its limit"
                            } else {
                                "child stdout exceeded its limit"
                            }));
                        }
                        bytes.extend_from_slice(&chunk[..count]);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => pause(deadline),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
            // Do not reap before EOF: a descendant can still hold stdout. Until capture ends,
            // the unreaped leader pins the PGID, so timeout can safely signal the owned group.
            Ok(helper
                .wait_until(deadline, &self.cancelled)?
                .map(|status| Output {
                    status,
                    stdout: if stderr {
                        Vec::new()
                    } else {
                        std::mem::take(&mut bytes)
                    },
                    stderr: if stderr { bytes } else { Vec::new() },
                }))
        })();
        helper.cleanup();
        result
    }

    /// Runs a child for as long as it takes, asking `go_on` with its id at every step. None once it
    /// said not to, or this owner is stopping, with the child killed. What it writes to its standard
    /// error comes back up to `limit` bytes and is read past that, so it never waits to be heard.
    /// Its standard input is the caller's to set.
    pub(crate) fn supervise(
        &self,
        mut command: Command,
        limit: usize,
        mut go_on: impl FnMut(u32) -> bool,
    ) -> io::Result<Option<(ExitStatus, Vec<u8>)>> {
        command.stdout(Stdio::null()).stderr(Stdio::piped());
        let mut helper = self.spawn(command)?;
        let child = helper.child.as_mut();
        let (id, pipe) = child
            .and_then(|child| Some((child.id(), child.stderr.take()?)))
            .ok_or_else(|| io::Error::other("child stderr was not captured"))?;
        if !descriptor::set_nonblocking(pipe.as_raw_fd()) {
            return Err(io::Error::last_os_error());
        }
        let mut pipe = pipe;
        let mut said = Vec::new();
        let mut hear = |said: &mut Vec<u8>| {
            let mut chunk = [0; 4096];
            while let Ok(count @ 1..) = pipe.read(&mut chunk) {
                let room = limit - said.len();
                said.extend_from_slice(&chunk[..count.min(room)]);
            }
        };
        loop {
            let status = helper.try_wait()?;
            hear(&mut said);
            if let Some(status) = status {
                return Ok(Some((status, said)));
            }
            if self.is_cancelled() || !go_on(id) {
                helper.cleanup();
                return Ok(None);
            }
            thread::sleep(SUPERVISION_STEP);
        }
    }

    pub(crate) fn status_until(
        &self,
        mut command: Command,
        deadline: Instant,
    ) -> io::Result<Option<ExitStatus>> {
        if expired(deadline, &self.cancelled) {
            return Ok(None);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut helper = match self.spawn(command) {
            Ok(helper) => helper,
            Err(_) if self.is_cancelled() => return Ok(None),
            Err(error) => return Err(error),
        };
        let result = helper.wait_until(deadline, &self.cancelled);
        helper.cleanup();
        result
    }
}

impl Helper {
    pub(crate) fn take_stdout(&mut self) -> io::Result<ChildStdout> {
        let stdout = self
            .child
            .as_mut()
            .and_then(|child| child.stdout.take())
            .ok_or_else(|| io::Error::other("child stdout was not captured"))?;
        if !descriptor::set_nonblocking(stdout.as_raw_fd()) {
            return Err(io::Error::last_os_error());
        }
        Ok(stdout)
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let child = self
            .child
            .as_mut()
            .ok_or_else(|| io::Error::other("helper was already retired"))?;
        match child.try_wait() {
            Ok(status) => {
                self.reaped |= status.is_some();
                Ok(status)
            }
            Err(error) => {
                // An unexpected wait error cannot be used as proof that a PID is still ours.
                self.wait_failed = true;
                Err(error)
            }
        }
    }

    fn wait_until(
        &mut self,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> io::Result<Option<ExitStatus>> {
        wait_until(
            deadline,
            cancelled,
            || self.try_wait(),
            Instant::now,
            thread::sleep,
        )
    }

    fn terminate(&mut self) {
        if !self.reaped && !self.signalled && !self.wait_failed {
            self.signalled = true;
            if let Some(child) = &self.child
                && let Ok(pid) = i32::try_from(child.id())
            {
                // SAFETY: every helper is its group leader and has not been reaped. No other
                // owner waits on this child. Signal once, never after a successful/error wait.
                let _ = unsafe { kill(-pid, SIGKILL) };
            }
        }
    }

    fn cleanup(&mut self) {
        if self.reaped || self.wait_failed {
            return;
        }
        self.terminate();
        let _ = self.wait_until(Instant::now() + CLEANUP_BUDGET, &AtomicBool::new(false));
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // Also covers pipe-setup errors and live subscriptions. Drop never waits.
        self.terminate();
        let mut custody = self.custody.custody.borrow_mut();
        custody.active -= 1;
        if !self.reaped
            && let Some(mut child) = self.child.take()
            && !matches!(child.try_wait(), Ok(Some(_)))
        {
            custody.retired.push(child);
        }
    }
}

fn expired(deadline: Instant, cancelled: &AtomicBool) -> bool {
    cancelled.load(Ordering::Acquire) || Instant::now() >= deadline
}

fn pause(deadline: Instant) {
    thread::sleep(
        deadline
            .saturating_duration_since(Instant::now())
            .min(CHILD_WAIT_STEP),
    );
}

fn wait_until<T>(
    deadline: Instant,
    cancelled: &AtomicBool,
    mut try_wait: impl FnMut() -> io::Result<Option<T>>,
    now: impl Fn() -> Instant,
    mut sleep: impl FnMut(Duration),
) -> io::Result<Option<T>> {
    loop {
        if let Some(status) = try_wait()? {
            return Ok(Some(status));
        }
        let remaining = deadline.saturating_duration_since(now());
        if cancelled.load(Ordering::Acquire) || remaining.is_zero() {
            return Ok(None);
        }
        sleep(remaining.min(CHILD_WAIT_STEP));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn cancellation_after_spawn_closes_capture_and_reaps_the_child() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let helpers = Helpers::new(Arc::clone(&cancelled));
        let mut command = Command::new("sleep");
        command.arg("60");
        let output = helpers
            .capture_with_reader(
                command,
                Instant::now() + Duration::from_secs(60),
                16,
                false,
                |_, _| {
                    // This hook can only run after spawn and successful pipe setup.
                    cancelled.store(true, Ordering::Release);
                    Err(io::Error::from(io::ErrorKind::Interrupted))
                },
            )
            .unwrap();
        assert!(output.is_none());
        assert_eq!(helpers.custody.borrow().active, 0);
        assert!(helpers.custody.borrow().retired.is_empty());
        assert!(helpers.spawn(Command::new("true")).is_err());
    }

    #[test]
    fn unreaped_retired_children_keep_their_slots_without_reaper_threads() {
        let helpers = Helpers::default();
        // Harmless live children stand in for kernel-pending cleanup. RAII kills/reaps every
        // fixture even if an assertion fails; no D-state, stopped service or external PID.
        struct Fixtures(Helpers);
        impl Drop for Fixtures {
            fn drop(&mut self) {
                for mut child in self.0.custody.borrow_mut().retired.drain(..) {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        let _fixtures = Fixtures(helpers.clone());
        for _ in 0..CAPACITY {
            let mut command = Command::new("sleep");
            command.arg("60");
            let mut helper = helpers.spawn(command).unwrap();
            let child = helper.child.take().unwrap();
            helpers.custody.borrow_mut().retired.push(child);
            drop(helper);
        }
        for _ in 0..CAPACITY * 2 {
            assert!(helpers.spawn(Command::new("true")).is_err());
        }
        assert_eq!(helpers.custody.borrow().active, 0);
        assert_eq!(helpers.custody.borrow().retired.len(), CAPACITY);
    }

    #[test]
    fn a_child_still_pending_after_kill_cannot_extend_cleanup() {
        let start = Instant::now();
        let now = Cell::new(start);
        let polls = Cell::new(0);
        let result: io::Result<Option<ExitStatus>> = wait_until(
            start + CLEANUP_BUDGET,
            &AtomicBool::new(false),
            || {
                polls.set(polls.get() + 1);
                Ok(None) // A controlled unreaped child, never a real kernel D-state task.
            },
            || now.get(),
            |duration| now.set(now.get() + duration),
        );
        assert!(result.unwrap().is_none());
        assert_eq!(now.get(), start + CLEANUP_BUDGET);
        assert_eq!(polls.get(), 6);
    }

    #[test]
    fn cancellation_stops_waiting_without_using_the_execution_deadline() {
        let start = Instant::now();
        let cancelled = AtomicBool::new(true);
        let result: io::Result<Option<ExitStatus>> = wait_until(
            start + Duration::from_secs(60),
            &cancelled,
            || Ok(None),
            || start,
            |_| panic!("cancelled helper slept"),
        );
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn spawn_failure_does_not_consume_admission() {
        let helpers = Helpers::default();
        for _ in 0..CAPACITY * 2 {
            assert!(
                helpers
                    .spawn(Command::new("/nonexistent/rhyven-helper-fixture"))
                    .is_err()
            );
        }
        assert_eq!(helpers.custody.borrow().active, 0);
        assert!(helpers.custody.borrow().retired.is_empty());
    }

    #[test]
    fn active_children_share_one_admission_limit_across_clones() {
        let helpers = Helpers::default();
        let mut children = Vec::new();
        for _ in 0..CAPACITY {
            let mut command = Command::new("sleep");
            command.arg("60").stdout(Stdio::null());
            children.push(helpers.spawn(command).unwrap());
        }
        assert!(helpers.clone().spawn(Command::new("true")).is_err());
        for child in &mut children {
            child.cleanup();
        }
        drop(children);
        assert_eq!(helpers.custody.borrow().active, 0);
        assert!(
            helpers
                .status_until(
                    Command::new("true"),
                    Instant::now() + Duration::from_secs(2)
                )
                .unwrap()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn missing_pipe_is_a_startup_failure_with_owned_cleanup() {
        let helpers = Helpers::default();
        let mut command = Command::new("sleep");
        command.arg("60").stdout(Stdio::null());
        let mut helper = helpers.spawn(command).unwrap();
        assert!(helper.take_stdout().is_err());
        helper.cleanup();
        assert!(helper.reaped);
        let was_signalled = helper.signalled;
        helper.terminate();
        assert_eq!(helper.signalled, was_signalled);
    }

    #[test]
    fn success_reaps_and_never_signals_the_recycled_group() {
        let helpers = Helpers::default();
        let mut child = helpers.spawn(Command::new("true")).unwrap();
        assert!(
            child
                .wait_until(
                    Instant::now() + Duration::from_secs(2),
                    &AtomicBool::new(false)
                )
                .unwrap()
                .unwrap()
                .success()
        );
        child.cleanup();
        child.terminate();
        assert!(child.reaped);
        assert!(!child.signalled);
    }

    #[test]
    fn stderr_is_bounded_and_keeps_the_exit_status() {
        let helpers = Helpers::default();
        let command = || {
            let mut command = Command::new("sh");
            command.args(["-c", "printf secret >&2; exit 2"]);
            command
        };
        let output = helpers
            .stderr_until(command(), Instant::now() + Duration::from_secs(2), 6)
            .unwrap()
            .unwrap();
        assert_eq!(output.stderr, b"secret");
        assert!(output.stdout.is_empty());
        assert_eq!(output.status.code(), Some(2));
        assert!(
            helpers
                .stderr_until(command(), Instant::now() + Duration::from_secs(2), 5)
                .is_err()
        );
    }

    #[test]
    fn an_escaped_stdout_holder_does_not_create_a_blocked_reader() {
        let helpers = Helpers::default();
        let mut command = Command::new("sh");
        // The escaped fixture self-terminates; never signal a recorded, potentially recycled PID.
        command.args(["-c", "setsid sleep 2 & printf ready"]);
        let start = Instant::now();
        assert!(
            helpers
                .output_until(command, start + Duration::from_millis(100), 16)
                .unwrap()
                .is_none()
        );
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_supervised_child_is_heard_to_the_end_or_stopped_at_once() {
        let helpers = Helpers::default();
        let sh = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]).stdin(Stdio::null());
            command
        };
        // More than a pipe holds, and more than is kept.
        let loud = sh("head -c 200000 /dev/zero | tr '\\0' x >&2; exit 3");
        let (status, said) = helpers.supervise(loud, 10, |_| true).unwrap().unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!(said, [b'x'; 10]);

        let started = Instant::now();
        let mut looks = 0;
        let stopped = helpers.supervise(sh("sleep 30"), 10, |_| {
            looks += 1;
            looks < 3
        });
        assert!(stopped.unwrap().is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            helpers
                .supervise(Command::new("/no/such"), 10, |_| true)
                .is_err()
        );
    }
}
