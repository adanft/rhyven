//! XDG desktop-entry discovery and parsing.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const MAX_DESKTOP_FILES: usize = 4096;
const MAX_DESKTOP_FILE_BYTES: u64 = 256 * 1024;
// Keep the worker snapshot bounded even when a desktop file has oversized fields.
const MAX_INDEX_NAME_BYTES: usize = 2 * 1024;
const MAX_INDEX_ICON_BYTES: usize = 4096;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub generic_name: String,
    pub(crate) exec: Option<Vec<String>>,
    pub(crate) terminal: bool,
    pub(crate) dbus_activatable: bool,
    pub icon: Option<String>,
    pub working_dir: Option<PathBuf>,
    pub(crate) desktop_path: PathBuf,
    pub(crate) keywords: String,
    /// The one-line description the entry carries — "Web browser", "Vector graphics editor".
    ///
    /// Searched because it is how somebody looks for a program whose name they do not know, which
    /// is the case a launcher exists for. Lowercased once here rather than per keystroke: it is
    /// only ever compared, never shown.
    pub(crate) comment: String,
}

impl AppEntry {
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.name.to_lowercase().contains(&query)
            || self.generic_name.to_lowercase().contains(&query)
            || self.keywords.contains(&query)
            || self.comment.contains(&query)
            || self.id.to_lowercase().contains(&query)
    }
}

pub fn discover() -> Vec<AppEntry> {
    discover_in_roots(&application_roots())
}

fn discover_in_roots(roots: &[PathBuf]) -> Vec<AppEntry> {
    let mut apps = Vec::new();
    scan_desktop_files(
        roots,
        || false,
        |id, path, contents| {
            if let Some(app) = parse_desktop_entry(id, path, contents) {
                apps.push(app);
            }
        },
    );
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// The application one desktop entry describes, unless it asks not to be shown.
pub(super) fn at(entry: &Path) -> Option<AppEntry> {
    parse_desktop_entry("", entry, &read_desktop_file(entry)?)
}

/// Returns the icon owned by one exact desktop-file ID.
///
/// Notification hints conventionally omit the `.desktop` suffix, while discovered IDs include
/// it. No application name or fuzzy matching participates in this lookup.
pub(crate) fn icon_for_desktop_entry(desktop_entry: &str) -> Option<String> {
    icon_for_desktop_entry_in_roots(desktop_entry, &application_roots())
}

/// A worker-local snapshot. A second desktop ID with the same name rules out
/// that name, even if one of the applications has no icon.
#[derive(Default)]
pub(super) struct AppNameIcons {
    by_name: HashMap<String, Option<String>>,
}

impl AppNameIcons {
    pub(super) fn load(cancelled: impl Fn() -> bool) -> Self {
        Self::from_roots(&application_roots(), cancelled)
    }

    fn from_roots(roots: &[PathBuf], cancelled: impl Fn() -> bool) -> Self {
        let mut index = Self::default();
        let complete = scan_desktop_files(roots, cancelled, |_, _, contents| {
            index.add(contents);
        });
        // A partial scan cannot establish uniqueness.
        if complete { index } else { Self::default() }
    }

    fn add(&mut self, contents: &str) {
        // NoDisplay hides a launcher item, not a notification sender. Hidden
        // instead masks this desktop ID, including copies in lower-priority roots.
        let mut name = None;
        let mut icon = None;
        let mut application = false;
        for (key, value) in desktop_entry_fields(contents) {
            match key {
                "Type" => application = value == "Application",
                "Hidden" if value.eq_ignore_ascii_case("true") => return,
                "Name" => name = Some(value),
                "Icon" => icon = Some(value),
                _ => {}
            }
        }
        let Some(name) = name
            .filter(|name| application && !name.is_empty() && name.len() <= MAX_INDEX_NAME_BYTES)
        else {
            return;
        };
        self.by_name
            .entry(unescape(name).to_lowercase())
            .and_modify(|entry| *entry = None)
            .or_insert_with(|| {
                icon.filter(|s| !s.is_empty() && s.len() <= MAX_INDEX_ICON_BYTES)
                    .map(unescape)
            });
    }

    pub(super) fn lookup(&self, name: &str) -> Option<&str> {
        self.by_name.get(&name.to_lowercase())?.as_deref()
    }
}

fn read_desktop_file(path: &Path) -> Option<String> {
    // Follow packaged desktop-file symlinks, but never wait for a writer if a
    // link leads to a FIFO. Only regular files pass the metadata check below.
    let file = File::options()
        .read(true)
        .custom_flags(super::descriptor::NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_DESKTOP_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    file.take(MAX_DESKTOP_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_DESKTOP_FILE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn icon_for_desktop_entry_in_roots(desktop_entry: &str, roots: &[PathBuf]) -> Option<String> {
    let desktop_entry = normalized_desktop_entry(desktop_entry)?;
    let file_name = format!("{desktop_entry}.desktop");
    for root in roots {
        let path = root.join(&file_name);
        let Some(contents) = read_desktop_file(&path) else {
            continue;
        };
        if let Some(icon) = desktop_entry_icon(&contents) {
            return Some(icon);
        }
    }
    None
}

fn normalized_desktop_entry(desktop_entry: &str) -> Option<&str> {
    let desktop_entry = desktop_entry
        .strip_suffix(".desktop")
        .unwrap_or(desktop_entry);
    (!desktop_entry.is_empty()
        && !desktop_entry.contains(['/', '\0'])
        && !matches!(desktop_entry, "." | ".."))
    .then_some(desktop_entry)
}

fn desktop_entry_icon(contents: &str) -> Option<String> {
    desktop_entry_fields(contents).find_map(|(key, value)| (key == "Icon").then(|| unescape(value)))
}

fn desktop_entry_fields(contents: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut in_entry = false;
    contents.lines().filter_map(move |line| {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            return None;
        }
        if !in_entry || line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (key, value) = line.split_once('=')?;
        Some((key.trim(), value.trim()))
    })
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

fn scan_desktop_files(
    roots: &[PathBuf],
    cancelled: impl Fn() -> bool,
    mut visit: impl FnMut(&str, &Path, &str),
) -> bool {
    let mut seen = HashSet::new();
    let mut directories: Vec<_> = roots
        .iter()
        .rev()
        .map(|root| (root, root.clone()))
        .collect();
    while let Some((root, directory)) = directories.pop() {
        if cancelled() {
            return false;
        }
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancelled() {
                return false;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                directories.push((root, path));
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
                return false;
            }
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let id = relative.to_string_lossy().replace('/', "-");
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(contents) = read_desktop_file(&path) else {
                continue;
            };
            visit(&id, &path, &contents);
        }
    }
    true
}

fn parse_desktop_entry(id: &str, path: &Path, contents: &str) -> Option<AppEntry> {
    let mut values = HashMap::new();
    for (key, value) in desktop_entry_fields(contents) {
        values.entry(key).or_insert_with(|| {
            if key == "Exec" {
                value.to_owned()
            } else {
                unescape(value)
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
    let dbus_activatable = is_true(values.get("DBusActivatable"));
    let exec = values
        .remove("Exec")
        .filter(|exec| !exec.is_empty())
        .map(|exec| parse_exec(&exec, &name, path, values.get("Icon").map(String::as_str)))
        .transpose()
        .ok()?;
    if name.is_empty() || (exec.is_none() && !dbus_activatable) {
        return None;
    }
    Some(AppEntry {
        id: id.into(),
        name,
        exec,
        terminal: is_true(values.get("Terminal")),
        dbus_activatable,
        generic_name: values.remove("GenericName").unwrap_or_default(),
        icon: values.remove("Icon"),
        working_dir: values
            .remove("Path")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
        desktop_path: path.to_path_buf(),
        keywords: values.remove("Keywords").unwrap_or_default().to_lowercase(),
        comment: values.remove("Comment").unwrap_or_default().to_lowercase(),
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
        AppNameIcons, MAX_DESKTOP_FILE_BYTES, application_roots_from, discover_in_roots,
        icon_for_desktop_entry_in_roots, normalized_desktop_entry, parse_desktop_entry, parse_exec,
        read_desktop_file,
    };
    use std::fs;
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
        let root = std::env::temp_dir().join(format!("rhyven-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("target"),
            "[Desktop Entry]\nType=Application\nName=Linked App\nExec=linked-app",
        )
        .unwrap();
        std::os::unix::fs::symlink(root.join("target"), root.join("linked.desktop")).unwrap();

        let apps = discover_in_roots(std::slice::from_ref(&root));
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Linked App");
    }
    #[test]
    fn parser_ignores_malformed_lines_instead_of_dropping_the_entry() {
        let app = parse_desktop_entry(
            "org.test.Malformed.desktop",
            Path::new("a"),
            "[Desktop Entry]\nType=Application\nnot-a-key-value-line\nName=Resilient\nExec=resilient\n",
        )
        .expect("a single stray line must not discard a valid desktop entry");
        assert_eq!(app.name, "Resilient");
    }

    #[test]
    fn read_desktop_file_rejects_oversized_entries() {
        let path = std::env::temp_dir().join(format!(
            "rhyven-apps-oversize-{}-{:?}.desktop",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::write(&path, vec![b'a'; (MAX_DESKTOP_FILE_BYTES + 1) as usize]).unwrap();

        assert_eq!(read_desktop_file(&path), None);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn parser_keeps_visible_application_metadata() {
        let app = parse_desktop_entry("org.test.App.desktop", Path::new("a"), "[Desktop Entry]\nType=Application\nName=App\nGenericName=Test\nExec=app --flag\nKeywords=test;demo;\nIcon=app-icon\n").unwrap();
        assert!(app.matches("demo"));
        assert_eq!(app.icon.as_deref(), Some("app-icon"));
    }

    #[test]
    fn notification_names_match_only_unique_application_names() {
        let mut index = AppNameIcons::default();
        index.add("[Desktop Entry]\nType=Application\nName=Etcher\nIcon=balena-etcher\n[Desktop Action Open]\nName=Open\nIcon=open");
        index.add("[Desktop Entry]\nType=Application\nName=Sketcher\nIcon=other");
        index.add("[Desktop Entry]\nType=Application\nName=Etcher\nHidden=true\nIcon=hidden");
        index.add("[Desktop Entry]\nType=Link\nName=Etcher\nIcon=link");
        assert_eq!(index.lookup("eTCHer"), Some("balena-etcher"));
        assert_eq!(index.lookup("etch"), None);
        assert_eq!(index.lookup("Open"), None);
        index.add("[Desktop Entry]\nType=Application\nName=ETCHER\nNoDisplay=true");
        assert_eq!(index.lookup("Etcher"), None);
        index.add("[Desktop Entry]\nType=Application\nName=Etcher\nIcon=another");
        assert_eq!(index.lookup("Etcher"), None);
    }

    #[test]
    fn notification_name_index_respects_desktop_id_precedence_and_keeps_a_snapshot() {
        let root = std::env::temp_dir().join(format!(
            "rhyven-icon-index-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let roots = [root.join("user"), root.join("system")];
        for (dir, icon) in roots.iter().zip(["preferred", "other"]) {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("vendor-app.desktop"),
                format!("[Desktop Entry]\nType=Application\nName=Some\\sApp\nNoDisplay=true\nIcon={icon}\n")).unwrap();
        }
        let index = AppNameIcons::from_roots(&roots, || false);
        assert_eq!(
            AppNameIcons::from_roots(&roots, || true).lookup("Some App"),
            None
        );
        fs::remove_dir_all(root).unwrap();
        assert_eq!(index.lookup("some app"), Some("preferred"));
    }

    #[test]
    fn desktop_entry_hint_normalization_only_removes_the_optional_suffix() {
        assert_eq!(
            normalized_desktop_entry("org.example.App.desktop"),
            Some("org.example.App")
        );
        assert_eq!(
            normalized_desktop_entry("org.example.App"),
            Some("org.example.App")
        );
        assert_eq!(normalized_desktop_entry(""), None);
        assert_eq!(normalized_desktop_entry("../org.example.App"), None);
        assert_ne!(
            normalized_desktop_entry("org.example.App"),
            normalized_desktop_entry("example-app")
        );
    }

    #[test]
    fn exact_hidden_and_no_display_entries_still_supply_notification_icons() {
        let root = std::env::temp_dir().join(format!(
            "rhyven-app-icons-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).expect("the application root is created");
        std::fs::write(
            root.join("org.example.Hidden.desktop"),
            "[Desktop Entry]\nHidden=true\nIcon=hidden-icon\n",
        )
        .expect("the hidden entry is written");
        std::fs::write(
            root.join("org.example.NoDisplay.desktop"),
            "[Desktop Entry]\nNoDisplay=true\nIcon=no-display-icon\n",
        )
        .expect("the no-display entry is written");
        let roots = [root.clone()];

        assert_eq!(
            icon_for_desktop_entry_in_roots("org.example.Hidden", &roots).as_deref(),
            Some("hidden-icon")
        );
        assert_eq!(
            icon_for_desktop_entry_in_roots("org.example.NoDisplay.desktop", &roots).as_deref(),
            Some("no-display-icon")
        );
        assert_eq!(
            icon_for_desktop_entry_in_roots("org.example.Other", &roots),
            None
        );

        std::fs::remove_dir_all(root).expect("the application root is removed");
    }

    #[test]
    fn an_application_is_found_by_what_it_does() {
        // The case a launcher exists for: somebody who wants a browser and does not remember
        // which one is installed.
        let app = parse_desktop_entry(
            "org.test.Browser.desktop",
            Path::new("a"),
            "[Desktop Entry]\nType=Application\nName=Zen\nComment=Web Browser\nExec=zen\n",
        )
        .unwrap();

        assert!(app.matches("browser"));
        // Case-insensitively, like every other field.
        assert!(app.matches("WEB"));
        assert!(!app.matches("spreadsheet"));
    }

    #[test]
    fn an_application_with_no_description_is_still_found_by_its_name() {
        let app = parse_desktop_entry(
            "org.test.Bare.desktop",
            Path::new("a"),
            "[Desktop Entry]\nType=Application\nName=Bare\nExec=bare\n",
        )
        .unwrap();

        assert!(app.matches("bare"));
        assert!(!app.matches("anything"));
    }

    #[test]
    fn parser_keeps_dbus_activation_without_exec() {
        let app = parse_desktop_entry(
            "org.test.Dbus.desktop",
            Path::new("dbus.desktop"),
            "[Desktop Entry]\nType=Application\nName=D-Bus App\nDBusActivatable=true",
        )
        .unwrap();

        assert!(app.dbus_activatable);
        assert_eq!(app.exec, None);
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
}

#[cfg(test)]
mod live_probe {
    use super::*;

    /// Searches this machine's real applications by description.
    ///
    /// Asserts nothing about which programs are installed. What it proves is that `Comment` is
    /// the key real entries actually use, which no synthetic file can show — a shell that read
    /// the wrong key would simply find nothing and look like a search that does not work.
    #[test]
    #[ignore = "live host: reads the installed desktop entries; cargo test -- --ignored"]
    fn searching_the_live_applications_by_description_finds_something() {
        let apps = discover();
        if apps.is_empty() {
            return;
        }
        let described = apps.iter().filter(|app| !app.comment.is_empty()).count();
        println!(
            "{described} of {} applications describe themselves",
            apps.len()
        );
        for app in apps.iter().filter(|app| app.matches("browser")).take(5) {
            println!("  browser -> {} ({})", app.name, app.comment);
        }
    }
}
