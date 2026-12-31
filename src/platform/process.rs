//! Direct, shell-free detached process execution.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
#[cfg(test)]
use std::time::Instant;

use super::log::{self, Level};

mod helpers;
pub(crate) use helpers::{Helper, Helpers};

const TERMINAL_CANDIDATES: [&str; 11] = [
    "x-terminal-emulator",
    "ghostty",
    "kitty",
    "alacritty",
    "wezterm",
    "foot",
    "konsole",
    "gnome-terminal",
    "ptyxis",
    "kgx",
    "xterm",
];
const CHILD_WAIT_STEP: Duration = Duration::from_millis(5);
const SIGKILL: i32 = 9;

/// Where a child spawned by [`spawn_tracked_reporting_ready`] finds its reporting pipe.
///
/// Standard input, output and error are settled before it, so three is the first free number.
/// Named here rather than chosen at the call site because two places have to agree on it: the
/// parent placing the descriptor, and the argument telling the child where to look.
pub(crate) const READY_FD: RawFd = 3;

unsafe extern "C" {
    fn kill(process_id: i32, signal: i32) -> i32;
    fn pipe2(fds: *mut RawFd, flags: std::ffi::c_int) -> std::ffi::c_int;
    fn dup2(old: RawFd, new: RawFd) -> std::ffi::c_int;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectCommand {
    program: OsString,
    arguments: Vec<OsString>,
    working_dir: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct SpawnError {
    pub(crate) program: OsString,
    pub(crate) source: io::Error,
}

#[derive(Debug)]
pub(crate) enum ProcessError {
    Command(String),
    Spawn(SpawnError),
}

impl fmt::Display for SpawnError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "unable to launch {}: {}",
            self.program.to_string_lossy(),
            self.source
        )
    }
}

impl std::error::Error for SpawnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

impl fmt::Display for ProcessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(error) => formatter.write_str(error),
            Self::Spawn(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for ProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Command(_) => None,
            Self::Spawn(error) => Some(error),
        }
    }
}

impl DirectCommand {
    /// Names an executable by its own path, with literal arguments.
    ///
    /// The other way into this type parses a desktop entry's `Exec`, which is a string somebody
    /// else wrote. This one is for the case where the program is known absolutely — this
    /// executable relaunching itself — and there is nothing to parse or resolve: resolving it
    /// through `PATH` would let the environment decide what covers the screen.
    pub(crate) fn direct(program: PathBuf, arguments: Vec<OsString>) -> Self {
        Self {
            program: program.into_os_string(),
            arguments,
            working_dir: None,
        }
    }
}

pub(crate) fn command_for(
    argv: &[String],
    terminal: bool,
    working_dir: Option<&Path>,
) -> Result<DirectCommand, String> {
    let terminal = terminal.then(resolve_terminal).transpose()?;
    command_from_argv(argv, terminal.as_deref(), working_dir)
}

/// Opens the user's terminal with nothing but their shell in it, standing in `directory`.
pub(crate) fn open_terminal(directory: &Path) -> Result<(), ProcessError> {
    let terminal = resolve_terminal().map_err(ProcessError::Command)?;
    let command = |arguments| DirectCommand {
        program: terminal.clone(),
        arguments,
        working_dir: Some(directory.to_owned()),
    };
    let (first, fallback) = folder_arguments(&terminal, directory);
    match fallback {
        Some(fallback) => spawn_or(command(first), command(fallback)).map(drop),
        None => spawn(command(first)),
    }
}

/// What tells a terminal the folder, for the ones that do not take it from where they are started,
/// and what to try if that is refused.
fn folder_arguments(terminal: &OsStr, directory: &Path) -> (Vec<OsString>, Option<Vec<OsString>>) {
    let naming = |option: &str| {
        let mut argument = OsString::from(option);
        argument.push(directory);
        argument
    };
    match Path::new(terminal).file_name().and_then(OsStr::to_str) {
        // Asking the one already running is some seven times faster than starting another, and it is
        // the only way to tell that one the folder. A Ghostty that cannot be asked gets a process of
        // its own.
        Some("ghostty") => (
            vec!["+new-window".into(), naming("--working-directory=")],
            Some(vec![
                naming("--working-directory="),
                "--gtk-single-instance=false".into(),
            ]),
        ),
        Some("xdg-terminal-exec") => (vec![naming("--dir=")], None),
        _ => (Vec::new(), None),
    }
}

/// Runs a command that only delivers a request, and another in its place if it says it could not.
/// Waited for on a thread of its own, which is handed back for whoever wants to know when.
fn spawn_or(
    first: DirectCommand,
    fallback: DirectCommand,
) -> Result<std::thread::JoinHandle<()>, ProcessError> {
    let mut asked = spawn_tracked(first)?;
    std::thread::Builder::new()
        .name("rhyven-terminal".into())
        .spawn(move || {
            if asked.child.wait().is_ok_and(|status| status.success()) {
                return;
            }
            if let Err(error) = spawn(fallback) {
                log::line(Level::State, "process.spawn", &error.to_string());
            }
        })
        .map_err(|error| ProcessError::Command(error.to_string()))
}

/// One child this process launched and has not waited on yet.
pub(crate) struct RunningProcess {
    program: OsString,
    child: Child,
}

impl RunningProcess {
    pub(crate) fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }
}

/// The children launched and not waited for.
///
/// Launching is deliberately not waiting: an overlay outlives the press that opened it, and the
/// shell has other things to do meanwhile. But a child nobody ever reaps stays in the process
/// table as a zombie for as long as its parent lives, and the shell launches one per press — a
/// session's worth of pressing left a row of them behind. They are collected here instead, and
/// [`reap`] clears out whichever have since exited.
fn launched() -> &'static Mutex<Vec<RunningProcess>> {
    static LAUNCHED: OnceLock<Mutex<Vec<RunningProcess>>> = OnceLock::new();
    LAUNCHED.get_or_init(|| Mutex::new(Vec::new()))
}

pub(crate) fn spawn(command: DirectCommand) -> Result<(), ProcessError> {
    // Every surface this shell opens leaves through here, and until now none of them said so.
    // A measured sweep could open eight of them in eighty seconds and leave a log holding two
    // startup lines — nothing broke, so nothing spoke, and a failure arriving into that silence
    // has nothing around it to be read against.
    if crate::platform::log::debug_enabled() {
        let arguments: Vec<_> = command
            .arguments
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect();
        crate::platform::log::line(
            crate::platform::log::Level::Debug,
            "process.spawn",
            &format!(
                "{} {}",
                command.program.to_string_lossy(),
                arguments.join(" ")
            ),
        );
    }
    let process = spawn_tracked(command)?;
    if let Ok(mut launched) = launched().lock() {
        launched.push(process);
    }
    Ok(())
}

pub(crate) fn spawn_tracked(command: DirectCommand) -> Result<RunningProcess, ProcessError> {
    let mut child = Command::new(&command.program);
    child
        .args(&command.arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Inherited rather than discarded. A launched overlay that fails has exactly one way to
        // say so, and sending it to the null device meant a window that never appeared left no
        // trace anywhere — which is a bug that cannot be found rather than one that does not
        // happen. Inherited rather than piped, so nothing here has to drain it and a talkative
        // child can never fill a buffer and block on it.
        .stderr(Stdio::inherit());
    if let Some(working_dir) = command.working_dir {
        child.current_dir(working_dir);
    }
    match child.spawn() {
        Ok(child) => Ok(RunningProcess {
            program: command.program,
            child,
        }),
        Err(source) => Err(ProcessError::Spawn(SpawnError {
            program: command.program,
            source,
        })),
    }
}

/// Spawns a tracked child holding one end of a pipe back to this process.
///
/// For the one case where launching is not enough and the parent has to know *when*: a lock
/// screen started because the machine is going to sleep, with logind holding the suspend off on
/// this shell's word. The child reports through [`READY_FD`], which it is told about by an
/// argument the caller has already put on the command.
///
/// The read end returned is non-blocking, so a runtime loop can drain it without stalling, and
/// the write end exists only inside the child — this process drops its own copy before returning,
/// because a writer that never writes would keep the reader from ever seeing end-of-file, and a
/// child that died without speaking would then cost the caller its whole deadline instead of
/// ending the wait at once.
pub(crate) fn spawn_tracked_reporting_ready(
    command: DirectCommand,
) -> Result<(RunningProcess, OwnedFd), ProcessError> {
    let (read, write) = ready_pipe().map_err(ProcessError::Command)?;
    let mut child = Command::new(&command.program);
    // The lock outlives the resident; terminal group signals must not terminate it or its checker.
    child.process_group(0);
    child
        .args(&command.arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    if let Some(working_dir) = command.working_dir {
        child.current_dir(working_dir);
    }
    let raw = write.as_raw_fd();
    // SAFETY: `dup2` is async-signal-safe, which is the entire requirement for what runs between
    // the fork and the exec. It is also what carries the descriptor across that exec: the pipe
    // was created close-on-exec, and a duplicate does not inherit that flag — so this one number
    // survives and every other descriptor this process holds does not.
    unsafe {
        child.pre_exec(move || {
            if raw == READY_FD {
                // Already at the number, so there is no duplicate to make — and `dup2` onto the
                // same number does nothing at all, close-on-exec included. Left alone this would
                // be the one case where the flag survives and the child finds it closed.
                if !super::descriptor::clear_close_on_exec(READY_FD) {
                    return Err(io::Error::last_os_error());
                }
                return Ok(());
            }
            if dup2(raw, READY_FD) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    match child.spawn() {
        Ok(child) => {
            // Here, before the caller waits on anything: see the note above.
            drop(write);
            Ok((
                RunningProcess {
                    program: command.program,
                    child,
                },
                read,
            ))
        }
        Err(source) => Err(ProcessError::Spawn(SpawnError {
            program: command.program,
            source,
        })),
    }
}

/// A close-on-exec pipe whose read end does not block: read end first.
fn ready_pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [-1_i32; 2];
    // SAFETY: the array is the two descriptors `pipe2` writes into.
    if unsafe { pipe2(fds.as_mut_ptr(), super::descriptor::CLOEXEC) } != 0 {
        return Err(format!(
            "unable to open a readiness pipe: {}",
            io::Error::last_os_error()
        ));
    }
    // SAFETY: both were just created by `pipe2` and are owned by nothing else.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    if !super::descriptor::set_nonblocking(read.as_raw_fd()) {
        return Err("unable to make the readiness pipe non-blocking".into());
    }
    Ok((read, write))
}

// Convenience only for isolated fixtures; production owners retain Helpers across requests.
#[cfg(test)]
pub(crate) fn output_until(
    command: Command,
    deadline: Instant,
    max_stdout: usize,
) -> io::Result<Option<std::process::Output>> {
    Helpers::default().output_until(command, deadline, max_stdout)
}

#[cfg(test)]
pub(crate) fn status_until(
    command: Command,
    deadline: Instant,
) -> io::Result<Option<std::process::ExitStatus>> {
    Helpers::default().status_until(command, deadline)
}

/// Clears out the launched children that have since exited, reporting any that failed.
///
/// Called from the runtime's own loop rather than on a thread or a signal: reaping is bookkeeping
/// and can wait for the next turn, and a handler for it would race every other place in this
/// shell that waits on a child of its own.
pub(crate) fn reap() {
    let Ok(mut launched) = launched().lock() else {
        return;
    };
    launched.retain_mut(|entry| match entry.child.try_wait() {
        Ok(None) => true,
        Ok(Some(status)) => {
            if !status.success() {
                log::line(
                    Level::Error,
                    "process.launch",
                    &format!("{} exited with {status}", entry.program.to_string_lossy()),
                );
            }
            false
        }
        // Nothing left to wait for, whatever the reason. Holding it would leak the entry.
        Err(_) => false,
    });
}

fn command_from_argv(
    argv: &[String],
    terminal: Option<&OsStr>,
    working_dir: Option<&Path>,
) -> Result<DirectCommand, String> {
    let (program, arguments) = argv.split_first().ok_or("desktop entry Exec is empty")?;
    let (program, arguments) = match terminal {
        Some(terminal) => (terminal.into(), terminal_arguments(terminal, argv)),
        None => (
            program.into(),
            arguments.iter().map(OsString::from).collect(),
        ),
    };
    Ok(DirectCommand {
        program,
        arguments,
        working_dir: working_dir.map(Path::to_path_buf),
    })
}

fn resolve_terminal() -> Result<OsString, String> {
    resolve_terminal_with(env::var_os("TERMINAL"), executable_on_path)
}

fn resolve_terminal_with(
    terminal: Option<OsString>,
    executable_on_path: impl Fn(&OsStr) -> bool,
) -> Result<OsString, String> {
    if let Some(terminal) = terminal
        && is_single_program(&terminal)
        && executable_on_path(&terminal)
    {
        return Ok(terminal);
    }
    if executable_on_path(OsStr::new("xdg-terminal-exec")) {
        return Ok(OsString::from("xdg-terminal-exec"));
    }
    TERMINAL_CANDIDATES
        .iter()
        .map(OsString::from)
        .find(|terminal| executable_on_path(terminal))
        .ok_or_else(|| "no supported terminal found; set TERMINAL to one executable".into())
}

fn is_single_program(program: &OsStr) -> bool {
    program
        .to_str()
        .is_some_and(|program| !program.is_empty() && !program.chars().any(char::is_whitespace))
}

fn executable_on_path(program: &OsStr) -> bool {
    let path = Path::new(program);
    if path.is_absolute() {
        return is_executable_file(path);
    }
    path.components().count() == 1
        && env::var_os("PATH").is_some_and(|paths| {
            env::split_paths(&paths).any(|directory| is_executable_file(&directory.join(path)))
        })
}

fn is_executable_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn terminal_arguments(terminal: &OsStr, app_argv: &[String]) -> Vec<OsString> {
    let terminal_name = Path::new(terminal)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default();
    let mut arguments = Vec::with_capacity(app_argv.len() + 2);
    if terminal_name == "xdg-terminal-exec" {
        arguments.push("--".into());
    } else if terminal_name == "wezterm" {
        arguments.extend([OsString::from("start"), OsString::from("--")]);
    } else if matches!(terminal_name, "gnome-terminal" | "kgx" | "ptyxis") {
        arguments.push("--".into());
    } else {
        arguments.push("-e".into());
    }
    arguments.extend(app_argv.iter().map(OsString::from));
    arguments
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_terminal_is_told_the_folder_where_starting_it_there_is_not_enough() {
        use std::ffi::{OsStr, OsString};
        let told = |terminal: &str| {
            super::folder_arguments(OsStr::new(terminal), std::path::Path::new("/a b/ñ"))
        };
        let (asked, apart) = told("/usr/bin/ghostty");
        assert_eq!(asked, ["+new-window", "--working-directory=/a b/ñ"]);
        let apart = apart.expect("a way that needs none running");
        assert_eq!(
            apart,
            ["--working-directory=/a b/ñ", "--gtk-single-instance=false"]
        );
        assert_eq!(
            told("xdg-terminal-exec"),
            (vec![OsString::from("--dir=/a b/ñ")], None)
        );
        assert_eq!(told("kitty"), (Vec::new(), None));
    }

    #[test]
    fn what_stands_in_for_a_request_runs_only_when_it_is_refused() {
        use super::{DirectCommand, spawn_or};
        let marks = std::env::temp_dir().join(format!("rhyven-spawn-or-{}", std::process::id()));
        std::fs::create_dir_all(&marks).unwrap();
        for (request, refused) in [("true", false), ("false", true)] {
            let mark = marks.join(request);
            let request = DirectCommand::direct(request.into(), Vec::new());
            let instead = DirectCommand::direct("mkdir".into(), vec![mark.clone().into()]);
            spawn_or(request, instead).unwrap().join().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while refused && !mark.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(mark.exists(), refused);
        }
        std::fs::remove_dir_all(marks).unwrap();
    }

    #[test]
    fn resident_signals_preserve_child_signal_semantics() {
        for signal in ["2", "15"] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "platform::process::tests::resident_signal_fixture",
                    "--nocapture",
                ])
                .env("RHYVEN_SIGNAL_FIXTURE", signal);
            let status = super::status_until(
                command,
                std::time::Instant::now() + std::time::Duration::from_secs(8),
            )
            .unwrap()
            .expect("isolated signal fixture timed out");
            assert!(status.success(), "signal {signal}: {status}");
        }
    }

    #[test]
    fn resident_signal_fixture() {
        use crate::platform::{
            shutdown::Shutdown,
            timer::{PollFd, poll},
        };
        use std::os::unix::process::ExitStatusExt;
        let Ok(signal) = std::env::var("RHYVEN_SIGNAL_FIXTURE") else {
            return;
        };
        let signal: i32 = signal.parse().unwrap();
        // Each fixture is a new process group. Never signal the test runner's group.
        unsafe extern "C" {
            fn getpgrp() -> i32;
        }
        // SAFETY: getpgrp only reads this fixture's process group.
        let group = unsafe { getpgrp() };
        assert_eq!(group as u32, std::process::id());
        let shutdown = Shutdown::new().unwrap();
        struct Fixture(super::RunningProcess);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = self.0.child.kill();
                let _ = self.0.child.wait();
            }
        }
        let sleeping = || super::DirectCommand::direct("/bin/sleep".into(), vec!["60".into()]);
        let mut ordinary = Fixture(super::spawn_tracked(sleeping()).unwrap());
        let (lock, _ready) = super::spawn_tracked_reporting_ready(sleeping()).unwrap();
        let mut lock = Fixture(lock);
        let plan = shutdown.context().prepare_poll().unwrap();
        let mut fds: Vec<_> = plan
            .fds()
            .map(|(fd, events)| PollFd {
                fd,
                events,
                revents: 0,
            })
            .collect();
        let sender = std::thread::spawn(move || {
            // SAFETY: the unreaped fixture leads this isolated group, never the host group.
            assert_eq!(unsafe { super::kill(-group, signal) }, 0);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut plan = Some(plan);
        while !shutdown.requested() {
            assert!(
                std::time::Instant::now() < deadline,
                "signal did not wake GLib poll"
            );
            // SAFETY: this fixture owns every descriptor throughout this bounded poll.
            let result = unsafe { poll(fds.as_mut_ptr(), fds.len(), 3_000) };
            if result < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            assert!(result > 0, "signal must wake poll, not rely on a timer");
            let revents: Vec<_> = fds.iter().map(|fd| fd.revents).collect();
            shutdown
                .context()
                .complete_poll(plan.take().unwrap(), &revents)
                .unwrap();
            if !shutdown.requested() {
                let next = shutdown.context().prepare_poll().unwrap();
                fds = next
                    .fds()
                    .map(|(fd, events)| PollFd {
                        fd,
                        events,
                        revents: 0,
                    })
                    .collect();
                plan = Some(next);
            }
        }
        sender.join().unwrap();
        let status = loop {
            if let Some(status) = ordinary.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "exec child inherited signal suppression"
            );
            std::thread::yield_now();
        };
        assert_eq!(status.signal(), Some(signal));
        assert!(
            lock.0.try_wait().unwrap().is_none(),
            "lock followed foreground group termination"
        );
        drop(shutdown);
        assert!(
            lock.0.try_wait().unwrap().is_none(),
            "resident cleanup terminated the lock"
        );
    }

    use super::{
        Helpers, SIGKILL, command_from_argv, kill, launched, output_until, reap,
        resolve_terminal_with, spawn, status_until, terminal_arguments,
    };
    use std::ffi::{OsStr, OsString};
    use std::io::Read;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// A launched child is waited for eventually, even though nobody waits for it at the time.
    ///
    /// The shell launches one process per press and returns to its loop immediately. Dropping the
    /// handle there is what left a zombie behind for every overlay ever opened, so what this
    /// holds is that the handle outlives the launch and the loop clears it.
    #[test]
    fn a_launched_child_is_held_until_it_has_been_reaped() {
        let before = launched().lock().expect("the launch list").len();
        let command = command_from_argv(&[String::from("true")], None, None).expect("true exists");
        spawn(command).expect("true should launch");

        assert_eq!(
            launched().lock().expect("the launch list").len(),
            before + 1,
            "the child is held, not dropped on the floor"
        );

        // `true` exits at once, but "at once" is still the scheduler's business: reaping is
        // retried rather than assumed to succeed on the first turn, exactly as the loop would.
        for _ in 0..10_000 {
            reap();
            if launched().lock().expect("the launch list").len() == before {
                return;
            }
            std::thread::yield_now();
        }
        panic!("a child that has exited was never reaped");
    }

    #[test]
    fn bounded_output_kills_and_reaps_a_stuck_child() {
        let started = Instant::now();
        let mut command = std::process::Command::new("sleep");
        command.arg("60");
        let result = output_until(command, started + Duration::from_millis(20), 16);
        assert!(matches!(result, Ok(None)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn bounded_status_kills_and_reaps_a_stuck_child() {
        let started = Instant::now();
        let mut command = std::process::Command::new("sleep");
        command.arg("60");
        let result = status_until(command, started + Duration::from_millis(20));
        assert!(matches!(result, Ok(None)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// The deadlines `inherited_stdout_cannot_outlive_the_deadline` gives its attempts, in turn.
    const INHERITED_STDOUT_BUDGETS: [Duration; 7] = [
        Duration::from_millis(20),
        Duration::from_millis(40),
        Duration::from_millis(80),
        Duration::from_millis(160),
        Duration::from_millis(320),
        Duration::from_millis(640),
        Duration::from_millis(1280),
    ];

    /// A descendant still holding stdout does not keep the capture past its deadline.
    ///
    /// An attempt proves that only once the shell has put `sleep` in the background and reported
    /// so before the deadline: the descendant then holds stdout and the leader has no more to do.
    /// A shell the scheduler had not reached by then was killed holding stdout itself, which says
    /// nothing about a descendant — the marker is missing, or created by the redirection and still
    /// empty. Twenty milliseconds is plenty on a quiet machine and not under sixty-four test
    /// threads, about one full run in four, so an attempt that proved nothing is tried again with
    /// twice the time rather than failed. Every attempt must still end within its own deadline.
    #[test]
    fn inherited_stdout_cannot_outlive_the_deadline() {
        let path = std::env::temp_dir().join(format!("wf-out-{}", std::process::id()));
        for budget in INHERITED_STDOUT_BUDGETS {
            let _ = std::fs::remove_file(&path);
            let mut command = std::process::Command::new("sh");
            command
                .args(["-c", "sleep 60 & printf ready > \"$1\"", "sh"])
                .arg(&path);
            let started = Instant::now();
            assert!(matches!(
                output_until(command, started + budget, 16),
                Ok(None)
            ));
            assert!(started.elapsed() < budget + Duration::from_secs(1));
            if std::fs::read_to_string(&path).is_ok_and(|marker| marker == "ready") {
                let _ = std::fs::remove_file(path);
                return;
            }
        }
        let _ = std::fs::remove_file(path);
        panic!("the shell never backgrounded its descendant within any deadline");
    }

    #[test]
    fn stdout_overflow_terminates_the_child_process_group() {
        let path = std::env::temp_dir().join(format!("wf-overflow-{}", std::process::id()));
        let mut command = std::process::Command::new("sh");
        command
            .args([
                "-c",
                "sleep 60 & printf '%s %s' \"$$\" \"$!\" > \"$1\"; printf 12345",
                "sh",
            ])
            .arg(&path);

        let result = output_until(command, Instant::now() + Duration::from_secs(2), 4);
        let identifiers = std::fs::read_to_string(&path).expect("process identifiers");
        let mut identifiers = identifiers.split_whitespace();
        let group_id = identifiers
            .next()
            .expect("group id")
            .parse::<i32>()
            .expect("numeric group id");
        let descendant_id = identifiers
            .next()
            .expect("descendant id")
            .parse::<i32>()
            .expect("numeric descendant id");
        let descendant_stopped = wait_for_process_group_member_to_stop(descendant_id, group_id);
        if !descendant_stopped {
            // SAFETY: the /proc check immediately above confirmed this recorded child is still
            // running in the expected group, and the positive id targets only that process.
            let _ = unsafe { kill(descendant_id, SIGKILL) };
        }
        let _ = std::fs::remove_file(path);

        assert_eq!(
            result.expect_err("overflow must fail").to_string(),
            "child stdout exceeded its limit"
        );
        assert!(
            descendant_stopped,
            "the overflow descendant survived in the dedicated process group"
        );
    }

    #[test]
    fn reader_failure_terminates_and_reaps_the_running_process_group() {
        let identifiers = Arc::new(Mutex::new(None));
        let captured_identifiers = Arc::clone(&identifiers);
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 60 & printf '%s %s\n' \"$$\" \"$!\"; sleep 60"]);
        let started = Instant::now();

        let mut line = Vec::new();
        let result = Helpers::default().capture_with_reader(
            command,
            started + Duration::from_secs(2),
            64,
            false,
            move |stdout, chunk| {
                let count = stdout.read(chunk)?;
                line.extend_from_slice(&chunk[..count]);
                if !line.contains(&b'\n') {
                    return Ok(count);
                }
                let text = std::str::from_utf8(&line).unwrap();
                let mut fields = text.split_whitespace();
                let group_id = fields
                    .next()
                    .expect("group id")
                    .parse::<i32>()
                    .expect("numeric group id");
                let descendant_id = fields
                    .next()
                    .expect("descendant id")
                    .parse::<i32>()
                    .expect("numeric descendant id");
                *captured_identifiers.lock().expect("identifier lock") =
                    Some((group_id, descendant_id));
                Err(std::io::Error::other("injected reader failure"))
            },
        );
        let (group_id, descendant_id) = identifiers
            .lock()
            .expect("identifier lock")
            .expect("process identifiers");
        let direct_child_reaped = !std::path::Path::new(&format!("/proc/{group_id}")).exists();
        let descendant_stopped = wait_for_process_group_member_to_stop(descendant_id, group_id);
        if !descendant_stopped {
            // SAFETY: the /proc check immediately above confirmed this recorded child is still
            // running in the expected group, and the positive id targets only that process.
            let _ = unsafe { kill(descendant_id, SIGKILL) };
        }

        assert_eq!(
            result.expect_err("reader failure must win").to_string(),
            "injected reader failure"
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(direct_child_reaped, "the direct child was not reaped");
        assert!(descendant_stopped, "the process-group descendant survived");
    }

    fn wait_for_process_group_member_to_stop(process_id: i32, group_id: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let Some(stat) = std::fs::read_to_string(format!("/proc/{process_id}/stat")).ok()
            else {
                return true;
            };
            let Some((_, fields)) = stat.rsplit_once(") ") else {
                return false;
            };
            let mut fields = fields.split_whitespace();
            let state = fields.next();
            let process_group = fields.nth(1).and_then(|field| field.parse::<i32>().ok());
            if state == Some("Z") || process_group != Some(group_id) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn direct_command_preserves_literal_argv_and_working_directory() {
        let command = command_from_argv(
            &[
                "runner".into(),
                "argument with spaces".into(),
                "--flag".into(),
            ],
            None,
            Some(PathBuf::from("/work").as_path()),
        )
        .unwrap();

        assert_eq!(command.program, OsString::from("runner"));
        assert_eq!(
            command.arguments,
            ["argument with spaces", "--flag"].map(OsString::from)
        );
        assert_eq!(command.working_dir, Some(PathBuf::from("/work")));
    }

    #[test]
    fn terminal_arguments_preserve_literal_application_argv() {
        let app_argv = vec!["runner".into(), "argument with spaces".into()];

        assert_eq!(
            terminal_arguments(OsString::from("foot").as_os_str(), &app_argv),
            ["-e", "runner", "argument with spaces"].map(OsString::from)
        );
        assert_eq!(
            terminal_arguments(OsString::from("wezterm").as_os_str(), &app_argv),
            ["start", "--", "runner", "argument with spaces"].map(OsString::from)
        );
    }

    #[test]
    fn terminal_environment_beats_xdg_terminal_exec() {
        let terminal = resolve_terminal_with(Some("custom-terminal".into()), |program| {
            matches!(
                program.to_str(),
                Some("custom-terminal" | "xdg-terminal-exec")
            )
        })
        .unwrap();

        assert_eq!(terminal, OsString::from("custom-terminal"));
    }

    #[test]
    fn xdg_terminal_exec_beats_known_terminal_candidates() {
        let terminal = resolve_terminal_with(None, |program| {
            matches!(program.to_str(), Some("xdg-terminal-exec" | "foot"))
        })
        .unwrap();

        assert_eq!(terminal, OsString::from("xdg-terminal-exec"));
    }

    #[test]
    fn known_terminal_is_used_when_xdg_terminal_exec_is_unavailable() {
        let terminal = resolve_terminal_with(None, |program| program == "foot").unwrap();

        assert_eq!(terminal, OsString::from("foot"));
    }

    #[test]
    fn xdg_terminal_exec_command_preserves_literal_application_argv() {
        let command = command_from_argv(
            &[
                "runner".into(),
                "argument with spaces".into(),
                "--not-an-option".into(),
            ],
            Some(OsStr::new("xdg-terminal-exec")),
            None,
        )
        .unwrap();

        assert_eq!(command.program, OsString::from("xdg-terminal-exec"));
        assert_eq!(
            command.arguments,
            ["--", "runner", "argument with spaces", "--not-an-option"].map(OsString::from)
        );
    }
}
