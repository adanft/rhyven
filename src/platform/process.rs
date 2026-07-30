//! Direct, shell-free detached process execution.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

pub(crate) fn command_for(
    argv: &[String],
    terminal: bool,
    working_dir: Option<&Path>,
) -> Result<DirectCommand, String> {
    let terminal = terminal.then(resolve_terminal).transpose()?;
    command_from_argv(argv, terminal.as_deref(), working_dir)
}

pub(crate) fn spawn(command: DirectCommand) -> Result<(), ProcessError> {
    let mut child = Command::new(&command.program);
    child
        .args(&command.arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(working_dir) = command.working_dir {
        child.current_dir(working_dir);
    }
    child.spawn().map(|_| ()).map_err(|source| {
        ProcessError::Spawn(SpawnError {
            program: command.program,
            source,
        })
    })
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
    use super::{command_from_argv, resolve_terminal_with, terminal_arguments};
    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;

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
