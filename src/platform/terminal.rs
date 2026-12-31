//! Which terminal is the user's.
//!
//! No standard type stands for a terminal, so it is not among the desktop's default applications.
//! What there is instead is a proposal, `xdg-terminals.list`: desktop entries by name, the first
//! one installed being the one. `xdg-terminal-exec` reads it, and so does this shell.

use super::gio::{self, App};
use super::preferences;
use super::secure_dir::atomic_replace_private;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::{env, iter};

/// Runs whatever the lists name, by itself.
pub(super) const LAUNCHER: &str = "xdg-terminal-exec";
const LIST: &str = "xdg-terminals.list";
const CANDIDATES: [&str; 11] = [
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

/// The program to run: what `TERMINAL` names, what the user's lists do, or one that is installed.
pub(super) fn resolve() -> Result<OsString, String> {
    let listed = || Some(gio::program_of(&listed()?.0)?.into_os_string());
    resolve_with(env::var_os("TERMINAL"), listed, executable_on_path)
}

fn resolve_with(
    terminal: Option<OsString>,
    listed: impl FnOnce() -> Option<OsString>,
    executable_on_path: impl Fn(&OsStr) -> bool,
) -> Result<OsString, String> {
    if let Some(terminal) = named(terminal, &executable_on_path) {
        return Ok(terminal);
    }
    if executable_on_path(OsStr::new(LAUNCHER)) {
        return Ok(OsString::from(LAUNCHER));
    }
    if let Some(program) = listed() {
        return Ok(program);
    }
    CANDIDATES
        .iter()
        .map(OsString::from)
        .find(|terminal| executable_on_path(terminal))
        .ok_or_else(|| "no supported terminal found; set TERMINAL to one executable".into())
}

/// What `TERMINAL` says, when that is a program there is.
fn named(
    terminal: Option<OsString>,
    executable_on_path: impl Fn(&OsStr) -> bool,
) -> Option<OsString> {
    terminal.filter(|terminal| is_single_program(terminal) && executable_on_path(terminal))
}

pub(super) fn installed() -> Vec<App> {
    gio::apps_in("TerminalEmulator")
}

/// The application [`resolve`] ends up running.
pub(super) fn current() -> Option<App> {
    let by_program = |program: OsString| {
        let name = Path::new(&program).file_name()?.to_owned();
        installed().into_iter().find(|app| {
            gio::program_of(&app.id).is_some_and(|program| program.file_name() == Some(&name))
        })
    };
    if let Some(program) = named(env::var_os("TERMINAL"), executable_on_path) {
        return by_program(program);
    }
    match listed() {
        Some((id, _)) => gio::app(&id),
        None => by_program(resolve().ok()?),
    }
}

/// Puts a terminal first in the user's list, and says what still comes before it, if anything does.
pub(super) fn choose(config: &Path, id: &str) -> Result<Option<String>, String> {
    let list = config.join(LIST);
    let kept = match fs::read_to_string(&list) {
        Ok(kept) => kept,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("unable to read {LIST}: {error}")),
    };
    replace(&list, &with_first(&kept, id))
        .map_err(|error| format!("unable to write {LIST}: {error}"))?;
    if current().is_some_and(|app| app.id == id) {
        return Ok(None);
    }
    if named(env::var_os("TERMINAL"), executable_on_path).is_some() {
        return Ok(Some("$TERMINAL".into()));
    }
    match listed() {
        Some((_, first)) if first != list => Ok(first
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())),
        _ => Err("the terminal could not be found".into()),
    }
}

/// The first terminal the lists name that is installed, and which list that was.
fn listed() -> Option<(String, PathBuf)> {
    let desktops = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let system = env::var_os("XDG_CONFIG_DIRS").filter(|folders| !folders.is_empty());
    let system = system.unwrap_or_else(|| "/etc/xdg".into());
    let folders = preferences::config_home()
        .into_iter()
        .chain(env::split_paths(&system));
    lists(folders, &desktops).into_iter().find_map(|list| {
        let contents = fs::read_to_string(&list).ok()?;
        let installed = |id: &&str| {
            gio::program_of(id).is_some_and(|program| executable_on_path(program.as_os_str()))
        };
        let id = contents.lines().filter_map(entry).find(installed)?;
        Some((id.to_owned(), list))
    })
}

/// Every place a list may be, a desktop's own before the common one of the same folder.
fn lists(folders: impl Iterator<Item = PathBuf>, desktops: &str) -> Vec<PathBuf> {
    let names: Vec<_> = desktops
        .split(':')
        .filter(|desktop| !desktop.is_empty() && !desktop.contains('/'))
        .map(|desktop| format!("{}-{LIST}", desktop.to_ascii_lowercase()))
        .chain(iter::once(LIST.to_owned()))
        .collect();
    folders
        .flat_map(|folder| {
            names
                .iter()
                .map(move |name| folder.join(name))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The desktop entry a line of a list names. The action it may ask for is left out, and lines that
/// say something else, comments and what to exclude, name none.
fn entry(line: &str) -> Option<&str> {
    let line = line.trim();
    let id = line.split_once(':').map_or(line, |(id, _)| id);
    let names = id.ends_with(".desktop") && !id.starts_with(['#', '+', '-', '/']);
    names.then_some(id)
}

/// A list with one entry moved or added to the front, and everything else as it was.
fn with_first(list: &str, id: &str) -> String {
    let first = list.lines().position(|line| entry(line).is_some());
    let mut lines: Vec<_> = list
        .lines()
        .filter(|line| entry(line) != Some(id))
        .collect();
    lines.insert(first.unwrap_or(lines.len()), id);
    lines.join("\n") + "\n"
}

/// Replaces a file whole, or what it points to when it is a link to where the user keeps it.
fn replace(path: &Path, contents: &str) -> io::Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let (Some(folder), Some(name)) = (path.parent(), path.file_name().and_then(OsStr::to_str))
    else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    fs::create_dir_all(folder)?;
    let folder = File::open(folder)?;
    atomic_replace_private(folder.as_raw_fd(), name, contents.as_bytes())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_environment_beats_xdg_terminal_exec() {
        let terminal = resolve_with(
            Some("custom-terminal".into()),
            || Some("kitty".into()),
            |program| {
                matches!(
                    program.to_str(),
                    Some("custom-terminal" | "xdg-terminal-exec")
                )
            },
        )
        .unwrap();

        assert_eq!(terminal, OsString::from("custom-terminal"));
    }

    #[test]
    fn xdg_terminal_exec_beats_known_terminal_candidates() {
        let terminal = resolve_with(
            None,
            || None,
            |program| matches!(program.to_str(), Some("xdg-terminal-exec" | "foot")),
        )
        .unwrap();

        assert_eq!(terminal, OsString::from("xdg-terminal-exec"));
    }

    #[test]
    fn known_terminal_is_used_when_xdg_terminal_exec_is_unavailable() {
        let terminal = resolve_with(None, || None, |program| program == "foot").unwrap();

        assert_eq!(terminal, OsString::from("foot"));
    }

    #[test]
    fn the_list_beats_what_happens_to_be_installed() {
        let listed = || Some("alacritty".into());
        let terminal = resolve_with(None, listed, |program| program == "ghostty").unwrap();
        assert_eq!(terminal, OsString::from("alacritty"));
    }

    #[test]
    fn a_desktops_own_list_is_read_before_the_common_one() {
        let folders = ["/home/me/.config", "/etc/xdg"].map(PathBuf::from);
        assert_eq!(
            lists(folders.into_iter(), "Hyprland::../x"),
            [
                "/home/me/.config/hyprland-xdg-terminals.list",
                "/home/me/.config/xdg-terminals.list",
                "/etc/xdg/hyprland-xdg-terminals.list",
                "/etc/xdg/xdg-terminals.list",
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn a_terminal_goes_first_and_the_rest_of_the_list_stays() {
        let list = "# mine\nfoot.desktop:new\n-xterm.desktop\nkitty.desktop\n";
        assert_eq!(
            with_first(list, "kitty.desktop"),
            "# mine\nkitty.desktop\nfoot.desktop:new\n-xterm.desktop\n"
        );
        assert_eq!(
            with_first(list, "foot.desktop"),
            "# mine\nfoot.desktop\n-xterm.desktop\nkitty.desktop\n"
        );
        assert_eq!(with_first("", "foot.desktop"), "foot.desktop\n");
        assert_eq!(
            with_first("# mine", "foot.desktop"),
            "# mine\nfoot.desktop\n"
        );
    }

    #[test]
    fn a_list_that_is_a_link_is_written_where_it_is_kept() {
        let folder = env::temp_dir().join(format!("rhyven-terminals-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (kept, link) = (folder.join("kept"), folder.join("link"));
        fs::write(&kept, "a.desktop\n").unwrap();
        std::os::unix::fs::symlink(&kept, &link).unwrap();
        replace(&link, "b.desktop\n").unwrap();
        let (contents, linked) = (fs::read_to_string(&kept), link.is_symlink());
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(contents.unwrap(), "b.desktop\n");
        assert!(linked);
    }
}
