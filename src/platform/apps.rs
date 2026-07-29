//! XDG desktop-entry discovery and direct, shell-free application launching.

use std::collections::HashSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_DESKTOP_FILES: usize = 4096;
const MAX_DESKTOP_FILE_BYTES: u64 = 256 * 1024;
const TERMINAL_CANDIDATES: [&str; 11] = [
    "x-terminal-emulator",
    "foot",
    "kitty",
    "alacritty",
    "wezterm",
    "ghostty",
    "konsole",
    "gnome-terminal",
    "kgx",
    "ptyxis",
    "xterm",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub generic_name: String,
    pub exec: String,
    terminal: bool,
    pub icon: Option<String>,
    pub working_dir: Option<PathBuf>,
    desktop_path: PathBuf,
    keywords: String,
}

impl AppEntry {
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.name.to_lowercase().contains(&query)
            || self.generic_name.to_lowercase().contains(&query)
            || self.keywords.contains(&query)
            || self.id.to_lowercase().contains(&query)
    }
}

pub fn discover() -> Vec<AppEntry> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for root in application_roots() {
        scan_root(&root, &mut seen, &mut apps);
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

pub fn launch(entry: &AppEntry) -> Result<(), String> {
    let argv = parse_exec(
        &entry.exec,
        &entry.name,
        &entry.desktop_path,
        entry.icon.as_deref(),
    )?;
    let (program, args) = argv.split_first().ok_or("desktop entry Exec is empty")?;
    let mut command = if entry.terminal {
        let terminal = resolve_terminal()?;
        let mut command = Command::new(&terminal);
        command.args(terminal_arguments(&terminal, &argv));
        command
    } else {
        let mut command = Command::new(program);
        command.args(args);
        command
    };
    if let Some(directory) = &entry.working_dir {
        command.current_dir(directory);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("unable to launch {}: {error}", entry.name))
}

fn resolve_terminal() -> Result<OsString, String> {
    if let Some(terminal) = env::var_os("TERMINAL")
        && is_single_program(&terminal)
        && executable_on_path(&terminal)
    {
        return Ok(terminal);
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
    if path.components().count() != 1 {
        return false;
    }
    env::var_os("PATH").is_some_and(|paths| {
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
    if terminal_name == "wezterm" {
        arguments.push("start".into());
        arguments.push("--".into());
    } else if matches!(terminal_name, "gnome-terminal" | "kgx" | "ptyxis") {
        arguments.push("--".into());
    } else {
        arguments.push("-e".into());
    }
    arguments.extend(app_argv.iter().map(OsString::from));
    arguments
}

fn application_roots() -> Vec<PathBuf> {
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|value| Path::new(value).is_absolute())
        .map(PathBuf::from);
    let home = env::var_os("HOME").map(PathBuf::from);
    let data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let data_dirs: Vec<_> = env::split_paths(&data_dirs)
        .filter(|path| path.is_absolute())
        .collect();
    application_roots_from(data_home.as_deref(), home.as_deref(), &data_dirs)
}

fn application_roots_from(
    data_home: Option<&Path>,
    home: Option<&Path>,
    data_dirs: &[PathBuf],
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(data_home) = data_home {
        push_application_root(&mut roots, data_home);
    } else if let Some(home) = home {
        push_application_root(&mut roots, &home.join(".local/share"));
    }
    for data_dir in data_dirs {
        push_application_root(&mut roots, data_dir);
    }
    // Match Noctalia's system fallback. It keeps applications discoverable in
    // partial session environments that replace XDG_DATA_DIRS.
    push_application_root(&mut roots, Path::new("/usr/local/share"));
    push_application_root(&mut roots, Path::new("/usr/share"));
    roots
}

fn push_application_root(roots: &mut Vec<PathBuf>, data_dir: &Path) {
    let root = data_dir.join("applications");
    if !roots.contains(&root) {
        roots.push(root);
    }
}

fn scan_root(root: &Path, seen: &mut HashSet<String>, apps: &mut Vec<AppEntry>) {
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                directories.push(path);
                continue;
            }
            if !(kind.is_file() || kind.is_symlink())
                || path
                    .extension()
                    .is_none_or(|extension| extension != "desktop")
            {
                continue;
            }
            if seen.len() >= MAX_DESKTOP_FILES {
                return;
            }
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let id = relative.to_string_lossy().replace('/', "-");
            if !seen.insert(id.clone()) {
                continue;
            }
            // `metadata` follows a desktop-file symlink, as package managers commonly use
            // them for alternatives. Directory symlinks remain non-recursive above.
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() || metadata.len() > MAX_DESKTOP_FILE_BYTES {
                continue;
            }
            let Ok(contents) = fs::read_to_string(&path) else {
                continue;
            };
            if let Some(app) = parse_desktop_entry(&id, &path, &contents) {
                apps.push(app);
            }
        }
    }
}

fn parse_desktop_entry(id: &str, path: &Path, contents: &str) -> Option<AppEntry> {
    let mut in_entry = false;
    let mut values = std::collections::HashMap::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        values.entry(key.trim()).or_insert_with(|| {
            if key.trim() == "Exec" {
                value.trim().to_owned()
            } else {
                unescape(value.trim())
            }
        });
    }
    // The launcher intentionally exposes desktop-specific applications as well. They can be
    // useful under Hyprland even when their metadata targets a different desktop environment.
    if values
        .get("Type")
        .is_none_or(|value| value != "Application")
        || is_true(values.get("Hidden"))
        || is_true(values.get("NoDisplay"))
    {
        return None;
    }
    let name = values.remove("Name")?;
    let exec = values.remove("Exec")?;
    if name.is_empty() || exec.is_empty() {
        return None;
    }
    Some(AppEntry {
        id: id.into(),
        name,
        exec,
        terminal: is_true(values.get("Terminal")),
        generic_name: values.remove("GenericName").unwrap_or_default(),
        icon: values.remove("Icon"),
        working_dir: values
            .remove("Path")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
        desktop_path: path.to_path_buf(),
        keywords: values.remove("Keywords").unwrap_or_default().to_lowercase(),
    })
}

fn is_true(value: Option<&String>) -> bool {
    value.is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

fn unescape(value: &str) -> String {
    let mut output = String::new();
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            output.push(match character {
                's' => ' ',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else {
            output.push(character);
        }
    }
    output
}

fn parse_exec(
    exec: &str,
    name: &str,
    desktop_path: &Path,
    icon: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for character in exec.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if escaped || quoted {
        return Err("desktop entry Exec has invalid quoting".into());
    }
    if !current.is_empty() {
        args.push(current);
    }
    let mut expanded = Vec::new();
    for argument in args {
        if argument == "%i" {
            if let Some(icon) = icon {
                expanded.push("--icon".into());
                expanded.push(icon.into());
            }
            continue;
        }
        let mut value = String::new();
        let mut characters = argument.chars();
        while let Some(character) = characters.next() {
            if character != '%' {
                value.push(character);
                continue;
            }
            let Some(code) = characters.next() else {
                return Err("desktop entry Exec ends in %".into());
            };
            match code {
                '%' => value.push('%'),
                'c' => value.push_str(name),
                'k' => value.push_str(&desktop_path.to_string_lossy()),
                'f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm' => {}
                _ => return Err("desktop entry Exec has an unsupported field code".into()),
            }
        }
        if !value.is_empty() {
            expanded.push(value);
        }
    }
    (!expanded.is_empty())
        .then_some(expanded)
        .ok_or("desktop entry Exec has no executable".into())
}

#[cfg(test)]
mod tests {
    use super::{
        application_roots_from, parse_desktop_entry, parse_exec, scan_root, terminal_arguments,
    };
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    #[test]
    fn parser_rejects_hidden_entries_and_keeps_terminal_entries() {
        assert!(
            parse_desktop_entry(
                "a.desktop",
                Path::new("a"),
                "[Desktop Entry]\nType=Application\nName=A\nExec=a\nHidden=true"
            )
            .is_none()
        );
        let terminal = parse_desktop_entry(
            "a.desktop",
            Path::new("a"),
            "[Desktop Entry]\nType=Application\nName=A\nExec=a\nTerminal=true",
        )
        .unwrap();
        assert!(terminal.terminal);
    }

    #[test]
    fn parser_keeps_desktop_specific_entries() {
        let app = parse_desktop_entry(
            "desktop.desktop",
            Path::new("desktop.desktop"),
            "[Desktop Entry]\nType=Application\nName=Desktop\nExec=desktop-settings\nOnlyShowIn=LXQt;\nNotShowIn=Hyprland;",
        )
        .unwrap();

        assert_eq!(app.name, "Desktop");
    }

    #[test]
    fn application_roots_keep_system_fallback_after_custom_xdg_directories() {
        let roots = application_roots_from(
            Some(Path::new("/home/test/.local/share")),
            None,
            &[
                PathBuf::from("/opt/profile/share"),
                PathBuf::from("/usr/share"),
            ],
        );

        assert_eq!(
            roots,
            [
                PathBuf::from("/home/test/.local/share/applications"),
                PathBuf::from("/opt/profile/share/applications"),
                PathBuf::from("/usr/share/applications"),
                PathBuf::from("/usr/local/share/applications"),
            ]
        );
    }

    #[test]
    fn scanner_follows_desktop_file_symlinks_but_not_directories() {
        let root = std::env::temp_dir().join(format!("wayface-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("target"),
            "[Desktop Entry]\nType=Application\nName=Linked App\nExec=linked-app",
        )
        .unwrap();
        std::os::unix::fs::symlink(root.join("target"), root.join("linked.desktop")).unwrap();

        let mut seen = std::collections::HashSet::new();
        let mut apps = Vec::new();
        scan_root(&root, &mut seen, &mut apps);
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Linked App");
    }
    #[test]
    fn parser_keeps_visible_application_metadata() {
        let app = parse_desktop_entry("org.test.App.desktop", Path::new("a"), "[Desktop Entry]\nType=Application\nName=App\nGenericName=Test\nExec=app --flag\nKeywords=test;demo;\nIcon=app-icon\n").unwrap();
        assert!(app.matches("demo"));
        assert_eq!(app.icon.as_deref(), Some("app-icon"));
    }
    #[test]
    fn exec_parser_unquotes_and_removes_file_codes() {
        assert_eq!(
            parse_exec(
                "runner --title \"My App\" %i %k %U %%",
                "App",
                Path::new("/apps/app.desktop"),
                Some("app-icon")
            )
            .unwrap(),
            [
                "runner",
                "--title",
                "My App",
                "--icon",
                "app-icon",
                "/apps/app.desktop",
                "%"
            ]
        );
    }

    #[test]
    fn terminal_arguments_preserve_the_parsed_application_argv() {
        let app_argv = vec!["runner".into(), "argument with spaces".into()];

        assert_eq!(
            terminal_arguments(OsString::from("foot").as_os_str(), &app_argv),
            ["-e", "runner", "argument with spaces"].map(OsString::from)
        );
        assert_eq!(
            terminal_arguments(OsString::from("gnome-terminal").as_os_str(), &app_argv),
            ["--", "runner", "argument with spaces"].map(OsString::from)
        );
        assert_eq!(
            terminal_arguments(OsString::from("wezterm").as_os_str(), &app_argv),
            ["start", "--", "runner", "argument with spaces"].map(OsString::from)
        );
    }
}
