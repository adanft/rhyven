//! The choices a user makes, remembered across restarts.
//!
//! This is configuration, not state: these are things the user chose, so they live under
//! `$XDG_CONFIG_HOME/rhyven` rather than beside the notification history in the state directory.
//! The distinction matters when someone backs up their dotfiles — a chosen theme belongs in that
//! backup and a list of dismissed notifications does not.
//!
//! One value per file, and the file holds exactly that value. Not a serialization format, because
//! a format would be a parser to keep correct for no benefit, and because two independent
//! preferences that shared a file would make writing one a read-modify-write of the other. An
//! unreadable or unrecognised file is not an error worth reporting — the shell falls back to its
//! default and keeps going.

use super::descriptor::{DIRECTORY, RDONLY};
use super::icon::{InputLimit, readable_length};
use super::log::{self, Level};
use super::secure_dir::{
    DirectoryAccess, atomic_replace_private, effective_uid, open_child, open_or_create_directory,
    open_owned_file, open_root_path, validate_directory_fd,
};
use crate::features::bar::config::{self as bar_config, BarConfig};
use crate::features::lockscreen::config::{self as session_config_file, SessionConfig};
use crate::theme::catalogue_file;
use crate::theme::{Catalogue, CatalogueTheme, Theme};
use std::env;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::path::{Path, PathBuf};

/// XDG's documented default when `$XDG_CONFIG_HOME` is unset or empty.
const CONFIG_HOME_FALLBACK: &str = ".config";
const RHYVEN_DIRECTORY: &str = "rhyven";
const THEME_FILE: &str = "theme";
const BAR_FILE: &str = "bar.toml";
/// Session policy: when the screen locks itself, and whether sleep waits for it.
const SESSION_FILE: &str = "rhyven.toml";
/// The catalogue of selectable themes, in the reference rice's own format. Absent on most
/// machines: the shell ships its own and nobody has to write one.
const THEMES_FILE: &str = "themes.json";
const WALLPAPER_FILE: &str = "wallpaper";
/// How the file manager was last left: `list` or `grid`.
const FILES_VIEW_FILE: &str = "files-view";
const FILES_AS_LIST: &str = "list";
const FILES_AS_GRID: &str = "grid";
/// What the file manager was last sorted by, in its own words.
const FILES_ORDER_FILE: &str = "files-order";
/// A preference is short — a theme key, a path. The cap exists so a file replaced by something
/// enormous cannot be read into memory before being rejected.
const MAX_BYTES: usize = 4096;

/// What a bounded catalogue read found.
pub(crate) enum CatalogueRead {
    Missing,
    Loaded(Catalogue),
    /// A file exists but cannot safely become authoritative.
    Invalid,
}

/// What a bounded `bar.toml` read found.
pub(crate) enum BarConfigRead {
    Missing,
    Loaded(BarConfig),
    /// A file exists but cannot safely become authoritative.
    Invalid,
}

/// What a bounded `rhyven.toml` read found.
pub(crate) enum SessionConfigRead {
    Missing,
    Loaded(SessionConfig),
    /// A file exists but cannot safely become authoritative.
    Invalid,
}

/// The themes this shell can be set to.
///
/// Read here rather than in the theme module because a catalogue is something the machine has,
/// and finding out what a machine has is what this module does. What makes one valid, and what
/// to do when it is not, belongs to the catalogue itself.
///
/// A file that is absent, unreadable, or refused leaves the built-ins standing. That is not a
/// failure state worth interrupting anyone over: a shell with the themes it shipped with is a
/// working shell, and the diagnostic says which file to look at.
pub(crate) fn catalogue() -> Catalogue {
    match read_catalogue() {
        CatalogueRead::Loaded(catalogue) => catalogue,
        CatalogueRead::Missing | CatalogueRead::Invalid => Catalogue::built_in(),
    }
}

/// Reopens and validates the custom catalogue without hiding failure behind the built-ins.
/// Resident callers use that distinction to retain their last known-good palette.
pub(crate) fn read_catalogue() -> CatalogueRead {
    let Some(directory) = open_existing_directory() else {
        return CatalogueRead::Missing;
    };
    read_catalogue_in(&directory)
}

fn read_catalogue_in(directory: &Directory) -> CatalogueRead {
    let file = match open_owned_file(directory.as_raw(), THEMES_FILE) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return CatalogueRead::Missing;
        }
        Err(error) => {
            reject_catalogue(&format!("it could not be opened: {error}"));
            return CatalogueRead::Invalid;
        }
    };
    let mut text = String::new();
    let mut reader = std::fs::File::from(file);
    if let Err(error) = Read::by_ref(&mut reader)
        .take(catalogue_file::MAX_BYTES as u64 + 1)
        .read_to_string(&mut text)
    {
        reject_catalogue(&format!("it could not be read: {error}"));
        return CatalogueRead::Invalid;
    }
    if text.len() > catalogue_file::MAX_BYTES || text.trim().is_empty() {
        reject_catalogue("it is empty or exceeds the size bound");
        return CatalogueRead::Invalid;
    }
    match Catalogue::parse(&text) {
        Ok((catalogue, dropped)) => {
            // Named one by one rather than counted. A user who wrote a theme and cannot find it
            // in the chooser needs to know which one went and why, not that "some" did.
            for defect in dropped {
                log::line(
                    Level::State,
                    "theme.catalogue",
                    &format!("{THEMES_FILE} left out a theme: {defect}"),
                );
            }
            CatalogueRead::Loaded(catalogue)
        }
        Err(error) => {
            reject_catalogue(&error);
            CatalogueRead::Invalid
        }
    }
}

fn reject_catalogue(error: &str) {
    log::line(
        Level::State,
        "theme.catalogue",
        &format!("{THEMES_FILE} was not used: {error}"),
    );
}

/// The name a theme is stored under, exactly as it was written.
///
/// A name, not a theme: what that name resolves to depends on the catalogue in force, and a
/// stored name that is no longer in one is not an error — it is a theme that was removed.
pub(crate) fn theme_key() -> Option<String> {
    theme_in(&open_existing_directory()?)
}

/// Reads the catalogue and selected key from one existing secure directory snapshot.
pub(crate) fn read_theme() -> (CatalogueRead, Option<String>) {
    let Some(directory) = open_existing_directory() else {
        return (CatalogueRead::Missing, None);
    };
    (read_catalogue_in(&directory), theme_in(&directory))
}

/// The bar's arrangement, as the person running this shell wrote it down.
///
/// Absent, unreadable or empty all mean the same thing and are not worth telling anybody about:
/// almost nobody writes this file, and a line in the log for every start of every shell that does
/// not is noise about a choice nobody made. What is worth saying is a file that exists and says
/// something this shell could not use — every one of those complaints is written out, because the
/// person is looking at a bar that is not what they asked for and has nothing else to go on.
pub(crate) fn bar_config() -> BarConfig {
    match read_bar_config() {
        BarConfigRead::Loaded(config) => config,
        BarConfigRead::Missing | BarConfigRead::Invalid => BarConfig::standard(),
    }
}

/// Reopens and validates `bar.toml` without hiding failure behind defaults.
/// Resident callers retain their last known-good arrangement on [`BarConfigRead::Invalid`].
pub(crate) fn read_bar_config() -> BarConfigRead {
    let Some(directory) = open_existing_directory() else {
        return BarConfigRead::Missing;
    };
    read_bar_config_in(&directory)
}

fn read_bar_config_in(directory: &Directory) -> BarConfigRead {
    let file = match open_owned_file(directory.as_raw(), BAR_FILE) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return BarConfigRead::Missing;
        }
        Err(_) => {
            log::line(Level::State, BAR_FILE, "it could not be read");
            return BarConfigRead::Invalid;
        }
    };
    let mut text = String::new();
    let mut reader = std::fs::File::from(file);
    if Read::by_ref(&mut reader)
        .take(bar_config::MAX_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .is_err()
    {
        log::line(Level::State, BAR_FILE, "it could not be read");
        return BarConfigRead::Invalid;
    }
    if text.len() > bar_config::MAX_BYTES {
        log::line(
            Level::State,
            BAR_FILE,
            &format!("bar.toml is larger than {} bytes", bar_config::MAX_BYTES),
        );
        return BarConfigRead::Invalid;
    }
    let (lanes, complaints) = bar_config::parse(&text);
    for complaint in &complaints {
        log::line(Level::State, BAR_FILE, complaint);
    }
    BarConfigRead::Loaded(lanes)
}

/// Atomically saves the bar arrangement to `$XDG_CONFIG_HOME/rhyven/bar.toml`.
pub(crate) fn set_bar_config(config: &BarConfig) -> Result<(), String> {
    let directory = open_writable_directory()
        .ok_or_else(|| "unable to open configuration directory".to_owned())?;
    set_bar_config_in(&directory, config)
}

fn set_bar_config_in(directory: &Directory, config: &BarConfig) -> Result<(), String> {
    let text = bar_config::format(config);
    if text.len() > bar_config::MAX_BYTES {
        return Err(format!(
            "bar.toml exceeds the {} byte limit",
            bar_config::MAX_BYTES
        ));
    }
    atomic_replace_private(directory.as_raw(), BAR_FILE, text.as_bytes())
        .map_err(|error| format!("unable to write {BAR_FILE}: {error}"))
}

/// How the session behaves around the lock screen, as the person running this shell wrote it.
///
/// The same shape as [`bar_config`], and for the same reason: an absent file is this shell's own
/// answer and worth nobody's attention, while a file that exists and says something unusable is
/// worth every line it costs, because the person is looking at a session that does not lock when
/// they asked it to and has nothing else to go on.
pub(crate) fn session_config() -> SessionConfig {
    match read_session_config() {
        SessionConfigRead::Loaded(config) => config,
        SessionConfigRead::Missing | SessionConfigRead::Invalid => SessionConfig::standard(),
    }
}

/// Reopens and validates `rhyven.toml` without hiding failure behind defaults.
/// Resident callers retain their last known-good policy on [`SessionConfigRead::Invalid`].
pub(crate) fn read_session_config() -> SessionConfigRead {
    let Some(directory) = open_existing_directory() else {
        return SessionConfigRead::Missing;
    };
    read_session_config_in(&directory)
}

fn read_session_config_in(directory: &Directory) -> SessionConfigRead {
    let file = match open_owned_file(directory.as_raw(), SESSION_FILE) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SessionConfigRead::Missing;
        }
        Err(_) => {
            log::line(Level::State, SESSION_FILE, "it could not be read");
            return SessionConfigRead::Invalid;
        }
    };
    let mut text = String::new();
    let mut reader = std::fs::File::from(file);
    if Read::by_ref(&mut reader)
        .take(session_config_file::MAX_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .is_err()
    {
        log::line(Level::State, SESSION_FILE, "it could not be read");
        return SessionConfigRead::Invalid;
    }
    if text.len() > session_config_file::MAX_BYTES {
        log::line(
            Level::State,
            SESSION_FILE,
            &format!(
                "{SESSION_FILE} is larger than {} bytes",
                session_config_file::MAX_BYTES
            ),
        );
        return SessionConfigRead::Invalid;
    }
    let (config, complaints) = session_config_file::parse(&text);
    for complaint in &complaints {
        log::line(Level::State, SESSION_FILE, complaint);
    }
    SessionConfigRead::Loaded(config)
}

/// Atomically saves session lock policy to `$XDG_CONFIG_HOME/rhyven/rhyven.toml`.
pub(crate) fn set_session_config(config: &SessionConfig) -> Result<(), String> {
    let directory = open_writable_directory()
        .ok_or_else(|| "unable to open configuration directory".to_owned())?;
    set_session_config_in(&directory, config)
}

fn set_session_config_in(directory: &Directory, config: &SessionConfig) -> Result<(), String> {
    let text = session_config_file::format(config);
    if text.len() > session_config_file::MAX_BYTES {
        return Err(format!(
            "{SESSION_FILE} exceeds the {} byte limit",
            session_config_file::MAX_BYTES
        ));
    }
    atomic_replace_private(directory.as_raw(), SESSION_FILE, text.as_bytes())
        .map_err(|error| format!("unable to write {SESSION_FILE}: {error}"))
}

/// The theme in force: what is stored, resolved against the catalogue.
///
/// One place rather than each surface repeating the fallback for itself. A stored name that
/// names nothing lands on the catalogue's own first entry, which is deterministic — a panel with
/// no colours at all is the alternative.
pub(crate) fn current_theme() -> Theme {
    catalogue().resolve(theme_key().as_deref()).theme()
}

/// Remembers a theme choice, and nothing else.
///
/// Split from [`apply_theme`] because publishing touches the compositor's configuration and
/// restarts its config parse. A test that exercised the round trip through this module would
/// otherwise rewrite the user's Hyprland theme and reload their session once per theme — which
/// is exactly what it did before this split existed.
pub(crate) fn set_theme(theme: &CatalogueTheme) -> Option<()> {
    set_theme_in(&open_writable_directory()?, theme)
}

/// Remembers a theme choice and publishes it to the compositor.
///
/// Both steps always run — persisting the shell preference does not stop because compositor
/// publication fails, nor vice versa — and an error is returned if either write fails so the
/// caller can surface it. Reloading a running Hyprland instance inside [`super::theme_sync`]
/// remains best-effort and does not affect the result.
pub(crate) fn apply_theme(theme: &CatalogueTheme) -> Result<(), String> {
    let stored = set_theme(theme).is_some();
    let published = super::theme_sync::publish(theme);
    match (stored, published) {
        (true, true) => Ok(()),
        (false, true) => Err("unable to write the theme preference".into()),
        (true, false) => Err("unable to publish the theme to Hyprland".into()),
        (false, false) => Err("unable to write or publish the theme".into()),
    }
}

/// The wallpaper last applied, if it is still a file the surfaces' reader would open.
///
/// Checked on the way out rather than on the way in: a wallpaper can be deleted or moved between
/// sessions, and a stored path that no longer resolves is not a preference worth acting on. The
/// check is the reader's own rule, so every surface that asks here is handed a path it can read.
pub(crate) fn wallpaper() -> Option<PathBuf> {
    wallpaper_in(&open_existing_directory()?)
}

/// The wallpaper last applied, as it was stored, without looking at the image.
///
/// For the lock, which reads this before anything is covered: an image on a stalled network or
/// FUSE mount holds whoever looks at it — a `stat` included — for as long as the mount is stuck,
/// and that would be a desktop left in view for as long. The wallpaper's reader opens it off the
/// lock's thread under the same rule [`wallpaper`] checks by name, and a picture it refuses is
/// drawn as no picture. Every other surface asks [`wallpaper`].
pub(crate) fn stored_wallpaper() -> Option<PathBuf> {
    stored_wallpaper_in(&open_existing_directory()?)
}

/// Remembers an applied wallpaper. A path that is not absolute is refused rather than stored,
/// since resolving it later would depend on a working directory nothing here controls.
pub(crate) fn set_wallpaper(path: &Path) -> Option<()> {
    set_wallpaper_in(&open_writable_directory()?, path)
}

/// Whether the file manager was last left as a list. Nobody having chosen is a grid.
pub(crate) fn files_as_list() -> bool {
    open_existing_directory().is_some_and(|directory| files_as_list_in(&directory))
}

/// Remembers how the file manager was left, for the next window.
pub(crate) fn set_files_as_list(list: bool) -> Option<()> {
    set_files_as_list_in(&open_writable_directory()?, list)
}

/// What the file manager was last sorted by. What the words mean is its own to say.
pub(crate) fn files_order() -> Option<String> {
    read(&open_existing_directory()?, FILES_ORDER_FILE)
}

pub(crate) fn set_files_order(order: &str) -> Option<()> {
    write(&open_writable_directory()?, FILES_ORDER_FILE, order)
}

// Each preference is read and written against a directory it is handed, and only the public
// functions above go looking for the user's real one — which a test build never finds, because
// `config_root` resolves nothing there. That is what lets the tests below exercise the atomic
// rename, the descriptor-relative open, and the parse against a scratch directory they own —
// rather than against the config of whoever is running them. They used to use the real one,
// restoring it afterwards, and two of them running at once was enough to leave a machine on a
// theme its owner never picked.

fn theme_in(directory: &Directory) -> Option<String> {
    let stored = read(directory, THEME_FILE)?;
    let trimmed = stored.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn set_theme_in(directory: &Directory, theme: &CatalogueTheme) -> Option<()> {
    write(directory, THEME_FILE, theme.key())
}

fn files_as_list_in(directory: &Directory) -> bool {
    read(directory, FILES_VIEW_FILE).as_deref() == Some(FILES_AS_LIST)
}

fn set_files_as_list_in(directory: &Directory, list: bool) -> Option<()> {
    let view = if list { FILES_AS_LIST } else { FILES_AS_GRID };
    write(directory, FILES_VIEW_FILE, view)
}

fn wallpaper_in(directory: &Directory) -> Option<PathBuf> {
    let path = PathBuf::from(read(directory, WALLPAPER_FILE)?);
    // The rule the surfaces' own reader is held to, so a choice it would refuse on every attempt
    // is no choice rather than a background retried forever. Said once per reading, because it
    // is the user's own choice being set aside: a path stored through a link before choices were
    // stored by their resolved name is mended by choosing that wallpaper again.
    let refusal = match readable_length(&path) {
        Some(bytes) if InputLimit::Wallpaper.admits(bytes) => return Some(path),
        Some(_) => format!(
            "is larger than the {} MiB wallpaper limit",
            InputLimit::Wallpaper.mebibytes()
        ),
        None => "is gone, is not a regular file, or is reached through a symbolic link".into(),
    };
    log::line(
        Level::State,
        WALLPAPER_FILE,
        &format!(
            "the stored wallpaper {} {refusal}; it is ignored until one is chosen again",
            path.display()
        ),
    );
    None
}

fn stored_wallpaper_in(directory: &Directory) -> Option<PathBuf> {
    // Absolute by its spelling alone: a relative path would be resolved by the reader against a
    // working directory nothing here controls, and saying so needs no look at the file.
    Some(PathBuf::from(read(directory, WALLPAPER_FILE)?)).filter(|path| path.is_absolute())
}

fn set_wallpaper_in(directory: &Directory, path: &Path) -> Option<()> {
    let path = path.to_str().filter(|path| path.starts_with('/'))?;
    write(directory, WALLPAPER_FILE, path)
}

/// Reads one preference file's contents, trimmed.
fn read(directory: &Directory, name: &str) -> Option<String> {
    let file = open_owned_file(directory.as_raw(), name).ok()?;
    let mut contents = String::new();
    // SAFETY: the descriptor is owned here and given up exactly once to the reader.
    let mut reader = unsafe { std::fs::File::from_raw_fd(file.into_raw_fd()) };
    Read::by_ref(&mut reader)
        .take(MAX_BYTES as u64)
        .read_to_string(&mut contents)
        .ok()?;
    let trimmed = contents.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Writes one preference.
///
/// Failure is returned as `None` for the feature boundary to handle. Wallpaper application refuses
/// to launch and reports the failure; other preferences retain their own documented policy.
fn write(directory: &Directory, name: &str, value: &str) -> Option<()> {
    let mut contents = Vec::with_capacity(value.len().saturating_add(1));
    contents.extend_from_slice(value.as_bytes());
    contents.push(b'\n');
    atomic_replace_private(directory.as_raw(), name, &contents).ok()
}

/// A validated handle to `$XDG_CONFIG_HOME/rhyven`.
struct Directory(OwnedFd);

impl Directory {
    fn as_raw(&self) -> std::os::fd::RawFd {
        std::os::fd::AsRawFd::as_raw_fd(&self.0)
    }
}

/// Which directory holds the config root, before anything is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConfigRoot {
    /// An absolute `$XDG_CONFIG_HOME`.
    Explicit(String),
    /// `$HOME`, with `.config` created under it if absent.
    HomeRelative(String),
}

/// Pure selection between the two roots. An empty `$XDG_CONFIG_HOME` counts as unset, which is
/// what the XDG base directory specification requires — and what this machine actually has.
fn config_root_from(config_home: Option<&str>, home: Option<&str>) -> Option<ConfigRoot> {
    if let Some(path) = config_home.filter(|path| !path.is_empty()) {
        return Some(ConfigRoot::Explicit(path.to_owned()));
    }
    home.filter(|home| !home.is_empty())
        .map(|home| ConfigRoot::HomeRelative(home.to_owned()))
}

/// Where the preference files live, as a path.
///
/// Separate from [`open_existing_directory`], which hands back a descriptor: a watcher has to give the
/// kernel a name, and deriving it from the same root selection keeps the two answers from
/// drifting apart. Nothing is created or opened here — a directory that does not exist yet is
/// still the right one to watch for, because that is where it will appear.
pub(crate) fn directory_path() -> Option<PathBuf> {
    Some(config_home()?.join(RHYVEN_DIRECTORY))
}

/// The user's configuration directory, where the files every program shares are too.
pub(super) fn config_home() -> Option<PathBuf> {
    Some(match config_root()? {
        ConfigRoot::Explicit(path) => PathBuf::from(path),
        ConfigRoot::HomeRelative(home) => PathBuf::from(home).join(CONFIG_HOME_FALLBACK),
    })
}

/// The config root this process's environment names: the one place every ambient read, write
/// and watch above starts from.
///
/// A test build resolves nothing. Its binary runs inside the developer's own session, where this
/// names their configuration: a test runtime built from it ran against their bar and theme,
/// watched their directory, and wrote into it. Tests exercise selection through
/// [`config_root_from`] and the files through a directory they hand in, and every ambient reader
/// answers with the shell's own default.
fn config_root() -> Option<ConfigRoot> {
    if cfg!(test) {
        return None;
    }
    config_root_from(
        env::var("XDG_CONFIG_HOME").ok().as_deref(),
        env::var("HOME").ok().as_deref(),
    )
}

fn open_existing_directory() -> Option<Directory> {
    open_existing_directory_from(config_root()?)
}

fn open_existing_directory_from(root: ConfigRoot) -> Option<Directory> {
    let config = match root {
        ConfigRoot::Explicit(path) => {
            open_root_path("XDG_CONFIG_HOME", &path, DirectoryAccess::Owned).ok()?
        }
        ConfigRoot::HomeRelative(home) => {
            let home = open_root_path("HOME", &home, DirectoryAccess::Owned).ok()?;
            open_existing_child(&home, CONFIG_HOME_FALLBACK)?
        }
    };
    match open_rhyven_directory(&config) {
        Ok(directory) => directory,
        Err(error) => {
            log::line(
                Level::State,
                RHYVEN_DIRECTORY,
                &format!("the configuration directory is ignored: {error}"),
            );
            None
        }
    }
}

/// Rhyven's own directory under the config root, or `None` when nobody has made one.
///
/// One that is there and cannot be used is an error rather than an absence, because the person
/// looking at a shell that ignores their files has nothing else to go on.
fn open_rhyven_directory(config: &OwnedFd) -> Result<Option<Directory>, String> {
    let directory = match open_child(config.as_raw_fd(), RHYVEN_DIRECTORY, RDONLY | DIRECTORY, 0) {
        Ok(directory) => directory,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "it is not a directory, or is reached through a symbolic link ({error})"
            ));
        }
    };
    validate_directory_fd(&directory, effective_uid(), DirectoryAccess::Owned)?;
    Ok(Some(Directory(directory)))
}

fn open_existing_child(parent: &OwnedFd, name: &str) -> Option<OwnedFd> {
    let directory = open_child(parent.as_raw_fd(), name, RDONLY | DIRECTORY, 0).ok()?;
    validate_directory_fd(&directory, effective_uid(), DirectoryAccess::Owned).ok()?;
    Some(directory)
}

fn open_writable_directory() -> Option<Directory> {
    open_writable_directory_from(config_root()?)
}

fn open_writable_directory_from(root: ConfigRoot) -> Option<Directory> {
    // Every directory on the way is ordinarily group- and world-readable, this shell's own
    // included once somebody makes it by hand or keeps it among their dotfiles. It holds
    // preferences and no secret, so it has to be theirs and nothing more. Made here, it is 0700.
    let config = match root {
        ConfigRoot::Explicit(path) => {
            open_root_path("XDG_CONFIG_HOME", &path, DirectoryAccess::Owned).ok()?
        }
        ConfigRoot::HomeRelative(home) => {
            let home = open_root_path("HOME", &home, DirectoryAccess::Owned).ok()?;
            open_or_create_directory(
                home.as_raw_fd(),
                CONFIG_HOME_FALLBACK,
                DirectoryAccess::Owned,
            )
            .ok()?
        }
    };
    let rhyven =
        open_or_create_directory(config.as_raw_fd(), RHYVEN_DIRECTORY, DirectoryAccess::Owned)
            .ok()?;
    Some(Directory(rhyven))
}

#[cfg(test)]
pub(crate) fn read_theme_at(config_root: &Path) -> (CatalogueRead, Option<String>) {
    let Some(path) = config_root.to_str() else {
        return (CatalogueRead::Invalid, None);
    };
    let Some(directory) = open_existing_directory_from(ConfigRoot::Explicit(path.to_owned()))
    else {
        return (CatalogueRead::Missing, None);
    };
    (read_catalogue_in(&directory), theme_in(&directory))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A config root of one test's own, removed with everything in it when the test is done.
    pub(super) struct ScratchRoot(pub(super) PathBuf);

    impl Drop for ScratchRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A real directory on a real filesystem that belongs to one test and nobody else.
    ///
    /// The preference directory the store itself makes, under a config root named after the test
    /// that asks for it, this process and the moment, so two tests running at once — and two
    /// `cargo test` runs at once — never share one. It used to be a child of `/tmp` opened as
    /// owned by whoever runs the tests, which `/tmp` never is: every test that asked for one was
    /// handed nothing and passed without asserting anything.
    pub(super) fn scratch_directory(label: &str) -> (ScratchRoot, Directory) {
        let root = ScratchRoot(std::env::temp_dir().join(format!(
            "rhyven-preferences-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )));
        std::fs::create_dir(&root.0).expect("a scratch config root");
        let path = root.0.to_str().expect("a UTF-8 temporary directory");
        let directory = open_writable_directory_from(ConfigRoot::Explicit(path.to_owned()))
            .expect("the store makes its directory under a scratch config root");
        (root, directory)
    }

    #[test]
    fn the_stored_form_is_the_key_and_nothing_else() {
        // What `set_theme_in` writes must be exactly what the catalogue resolves, or a round trip
        // silently resets the user's choice on next start. The trailing newline it appends is
        // part of that: it has to survive the read.
        let catalogue = Catalogue::built_in();
        for theme in catalogue.themes() {
            assert_eq!(catalogue.find(theme.key()), Some(theme));
            assert_eq!(catalogue.find(&format!("{}\n", theme.key())), Some(theme));
        }
    }

    #[test]
    fn a_directory_made_by_hand_is_read_and_written_like_one_the_shell_made() {
        // `mkdir` and an editor leave 0755 and 0644, and so does a checkout of somebody's
        // dotfiles. All of it used to be set aside without a word: a bar, a theme, a wallpaper
        // and a language that were there and did nothing.
        use std::os::unix::fs::PermissionsExt;

        let (scratch, _) = scratch_directory("made-by-hand");
        let made = scratch.0.join(RHYVEN_DIRECTORY);
        let theme = Catalogue::built_in().themes()[1].key().to_owned();
        std::fs::write(made.join(THEME_FILE), format!("{theme}\n")).unwrap();
        std::fs::write(made.join(BAR_FILE), "[bar]\nleft = [\"clock\"]\n").unwrap();
        for file in [THEME_FILE, BAR_FILE] {
            let mode = std::fs::Permissions::from_mode(0o644);
            std::fs::set_permissions(made.join(file), mode).unwrap();
        }
        std::fs::set_permissions(&made, std::fs::Permissions::from_mode(0o755)).unwrap();
        let root = || ConfigRoot::Explicit(scratch.0.to_str().unwrap().to_owned());

        let directory = open_existing_directory_from(root()).expect("a directory made by hand");
        assert_eq!(theme_in(&directory), Some(theme));
        assert!(matches!(
            read_bar_config_in(&directory),
            BarConfigRead::Loaded(_)
        ));

        let directory = open_writable_directory_from(root()).expect("and it can be written to");
        assert!(set_files_as_list_in(&directory, true).is_some());
        assert!(files_as_list_in(&directory));
    }

    #[test]
    fn a_directory_reached_through_a_link_is_refused_and_one_that_is_missing_is_not_an_error() {
        let (scratch, _) = scratch_directory("linked");
        let made = scratch.0.join(RHYVEN_DIRECTORY);
        let elsewhere = scratch.0.join("elsewhere");
        let config = open_root_path(
            "XDG_CONFIG_HOME",
            scratch.0.to_str().unwrap(),
            DirectoryAccess::Owned,
        )
        .unwrap();

        std::fs::rename(&made, &elsewhere).unwrap();
        assert!(matches!(open_rhyven_directory(&config), Ok(None)));
        std::os::unix::fs::symlink(&elsewhere, &made).unwrap();
        assert!(open_rhyven_directory(&config).is_err());
    }

    #[test]
    fn the_file_manager_is_a_grid_until_it_is_left_as_a_list() {
        let (_scratch, directory) = scratch_directory("files-view");
        assert!(!files_as_list_in(&directory));
        assert!(set_files_as_list_in(&directory, true).is_some());
        assert!(files_as_list_in(&directory));
        assert!(set_files_as_list_in(&directory, false).is_some());
        assert!(!files_as_list_in(&directory));
        assert!(write(&directory, FILES_VIEW_FILE, "mosaic").is_some());
        assert!(!files_as_list_in(&directory), "anything else is no choice");
    }

    #[test]
    fn catalogue_reload_distinguishes_missing_from_malformed() {
        let (_scratch, directory) = scratch_directory("catalogue-state");

        assert!(matches!(
            read_catalogue_in(&directory),
            CatalogueRead::Missing
        ));
        assert!(write(&directory, THEMES_FILE, "{").is_some());
        assert!(matches!(
            read_catalogue_in(&directory),
            CatalogueRead::Invalid
        ));
    }

    #[test]
    fn storing_a_theme_does_not_reach_outside_this_module() {
        // `set_theme_in` writes one file and nothing else. The moment it also published, the round
        // trip below rewrote the user's compositor theme and reloaded their session thirteen
        // times — so this is the guard that keeps the two apart.
        //
        // It used to weigh the real `hypr/rhyven.lua` of whoever ran it. The compositor's theme
        // here is a stand-in under this test's own config root, beside the preference directory,
        // and a test build's publishing opens nothing at all — so what this sees is the store:
        // its one file in the directory it is handed, and nothing changed beside it.
        let (scratch, directory) = scratch_directory("guard");
        let hypr = scratch.0.join("hypr");
        std::fs::create_dir(&hypr).unwrap();
        std::fs::write(hypr.join("rhyven.lua"), "-- the compositor's own\n").unwrap();

        assert!(set_theme_in(&directory, Catalogue::built_in().first()).is_some());

        assert_eq!(
            std::fs::read_to_string(hypr.join("rhyven.lua")).unwrap(),
            "-- the compositor's own\n"
        );
        assert_eq!(names_in(&scratch.0), ["hypr", RHYVEN_DIRECTORY]);
        assert_eq!(names_in(&hypr), ["rhyven.lua"]);
        assert_eq!(names_in(&scratch.0.join(RHYVEN_DIRECTORY)), [THEME_FILE]);
    }

    /// The names in `directory`, sorted.
    fn names_in(directory: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn each_preference_has_its_own_file() {
        // Two preferences sharing one file would make writing either a read-modify-write of the
        // other, and a crash between the two halves would lose the one nobody was changing.
        assert_ne!(THEME_FILE, WALLPAPER_FILE);
    }

    #[test]
    fn a_wallpaper_path_must_be_absolute_to_be_stored() {
        // Resolving a relative path later would depend on a working directory nothing here
        // controls, and the process that reads it is not the one that wrote it.
        let (_scratch, directory) = scratch_directory("relative-path");

        assert!(set_wallpaper_in(&directory, Path::new("Wallpapers/one.png")).is_none());
        assert!(set_wallpaper_in(&directory, Path::new("")).is_none());
    }

    #[test]
    fn the_read_cap_still_admits_every_real_key() {
        for theme in Catalogue::built_in().themes() {
            assert!(theme.key().len() < MAX_BYTES);
        }
    }

    #[test]
    fn an_unset_config_home_falls_back_to_the_home_directory() {
        // This machine has `XDG_CONFIG_HOME` unset, which the specification says means
        // `$HOME/.config`. Treating unset as "no config directory" would silently stop the theme
        // from ever persisting — which is exactly what happened before this was handled.
        assert_eq!(
            config_root_from(None, Some("/home/example")),
            Some(ConfigRoot::HomeRelative("/home/example".into()))
        );
        // Empty counts as unset, per the specification.
        assert_eq!(
            config_root_from(Some(""), Some("/home/example")),
            Some(ConfigRoot::HomeRelative("/home/example".into()))
        );
        assert_eq!(
            config_root_from(Some("/explicit/config"), Some("/home/example")),
            Some(ConfigRoot::Explicit("/explicit/config".into()))
        );
        // Neither available means nothing can be stored, which is a real environment.
        assert_eq!(config_root_from(None, None), None);
        assert_eq!(config_root_from(Some(""), Some("")), None);
    }

    #[test]
    fn a_test_build_has_no_ambient_configuration_directory() {
        // Whatever this process's environment names is the configuration of whoever is running
        // the tests. Reading it would test their arrangement rather than the shell's, and writing
        // or watching it would reach into their session.
        assert_eq!(config_root(), None);
        assert_eq!(directory_path(), None);
        assert!(open_existing_directory().is_none());
    }

    #[test]
    fn reads_do_not_create_the_preference_directory_but_writes_do() {
        let root = std::env::temp_dir().join(format!(
            "rhyven-preferences-read-write-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let target = root.join(RHYVEN_DIRECTORY);

        let (catalogue, key) = read_theme_at(&root);
        assert!(matches!(catalogue, CatalogueRead::Missing));
        assert_eq!(key, None);
        assert!(!target.exists());

        let directory =
            open_writable_directory_from(ConfigRoot::Explicit(root.to_str().unwrap().to_owned()))
                .expect("the writable preference directory is created");
        assert!(set_theme_in(&directory, Catalogue::built_in().first()).is_some());
        assert!(target.is_dir());

        drop(directory);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Exercises a real directory on a real filesystem — its own, not the user's.
    ///
    /// The descriptor-relative open, the atomic rename, and the parse only meet each other on a
    /// real filesystem, so a synthetic test would prove the parts and not the whole. It used to
    /// use the config directory and restore it afterwards, which was wrong twice over: two tests
    /// writing that one file raced, and the failing assertion that exposed the race skipped the
    /// restore and left the machine on a theme nobody chose.
    #[test]
    fn a_stored_choice_survives_being_read_back() {
        let (_scratch, directory) = scratch_directory("theme-round-trip");

        for candidate in Catalogue::built_in().themes() {
            assert!(set_theme_in(&directory, candidate).is_some());
            assert_eq!(theme_in(&directory).as_deref(), Some(candidate.key()));
        }
    }

    #[test]
    fn a_directory_with_no_stored_choice_reads_as_nothing() {
        // A fresh install, which must fall back to the default rather than fail.
        let (_scratch, directory) = scratch_directory("empty");

        assert_eq!(theme_in(&directory), None);
        assert_eq!(wallpaper_in(&directory), None);
        assert!(matches!(
            read_bar_config_in(&directory),
            BarConfigRead::Missing
        ));
        assert!(matches!(
            read_session_config_in(&directory),
            SessionConfigRead::Missing
        ));
    }

    #[test]
    fn bar_and_session_configs_round_trip_atomically_and_flag_oversized_files() {
        let (_scratch, directory) = scratch_directory("toml-round-trip");
        let mut bar = BarConfig::standard();
        bar.shape.ground = true;
        bar.shape.margin.top = 12.0;
        bar.bare = Some(vec![crate::features::bar::config::Slot::Tray]);
        set_bar_config_in(&directory, &bar).expect("bar.toml write succeeds");
        match read_bar_config_in(&directory) {
            BarConfigRead::Loaded(loaded) => assert_eq!(loaded, bar),
            _ => panic!("expected loaded bar config"),
        }

        let session = SessionConfig::new(25, false);
        set_session_config_in(&directory, &session).expect("rhyven.toml write succeeds");
        match read_session_config_in(&directory) {
            SessionConfigRead::Loaded(loaded) => assert_eq!(loaded, session),
            _ => panic!("expected loaded session config"),
        }

        // Oversized files must be rejected as Invalid so live reload preserves last good config.
        let huge = vec![b' '; bar_config::MAX_BYTES + 1];
        atomic_replace_private(directory.as_raw(), BAR_FILE, &huge).unwrap();
        assert!(matches!(
            read_bar_config_in(&directory),
            BarConfigRead::Invalid
        ));
        let huge_session = vec![b' '; session_config_file::MAX_BYTES + 1];
        atomic_replace_private(directory.as_raw(), SESSION_FILE, &huge_session).unwrap();
        assert!(matches!(
            read_session_config_in(&directory),
            SessionConfigRead::Invalid
        ));
    }
}

#[cfg(test)]
mod wallpaper_probe {
    use super::tests::scratch_directory;
    use super::*;

    /// Round-trips a real path through a real directory of this test's own.
    ///
    /// The absolute-path guard, the trim, and the existence check only meet each other on a real
    /// filesystem.
    #[test]
    fn a_stored_wallpaper_survives_being_read_back() {
        let (scratch, directory) = scratch_directory("wallpaper-round-trip");
        // A file that certainly exists, is certainly absolute and is reached through no link,
        // without depending on this user having any wallpapers at all or on how this machine
        // arranges `/etc`.
        let existing = std::fs::canonicalize(&scratch.0).unwrap().join("one.png");
        std::fs::write(&existing, b"").unwrap();

        assert!(set_wallpaper_in(&directory, &existing).is_some());
        assert_eq!(wallpaper_in(&directory), Some(existing));

        // A path that no longer resolves is not a preference worth acting on, so it reads as
        // nothing even though the file still holds it.
        set_wallpaper_in(&directory, Path::new("/nonexistent/gone.png"));
        assert!(wallpaper_in(&directory).is_none());
    }

    /// A stored choice is one the surfaces can paint or it is no choice at all: a path through a
    /// link is one the bounded reader refuses on every attempt, so reading it back as a choice
    /// would only retry that refusal forever.
    #[test]
    fn a_stored_wallpaper_reached_through_a_link_reads_as_no_choice() {
        let (scratch, directory) = scratch_directory("wallpaper-through-link");
        let base = std::fs::canonicalize(&scratch.0).unwrap();
        let real = base.join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("a.png"), b"").unwrap();
        std::os::unix::fs::symlink(&real, base.join("link")).unwrap();

        assert!(set_wallpaper_in(&directory, &base.join("link/a.png")).is_some());
        assert_eq!(wallpaper_in(&directory), None);

        // The same file by its own name is a choice like any other.
        assert!(set_wallpaper_in(&directory, &real.join("a.png")).is_some());
        assert_eq!(wallpaper_in(&directory), Some(real.join("a.png")));
    }

    /// The lock reads the choice before anything is covered, and an image on a stalled network or
    /// FUSE mount holds whoever looks at it — a `stat` included — for as long as the mount is
    /// stuck. So the stored choice is the stored text and nothing more: a path whose file is gone
    /// comes back unchanged, which is only possible if the file was never looked at. A relative
    /// one is still refused, by its spelling, since the reader would resolve it against a working
    /// directory nothing here controls.
    #[test]
    fn the_stored_wallpaper_is_read_without_looking_at_the_image() {
        let (_scratch, directory) = scratch_directory("wallpaper-unlooked");
        let stalled = PathBuf::from("/nonexistent/stalled-mount/photograph.png");

        assert!(set_wallpaper_in(&directory, &stalled).is_some());
        assert_eq!(stored_wallpaper_in(&directory), Some(stalled));

        write(&directory, WALLPAPER_FILE, "Wallpapers/one.png").unwrap();
        assert_eq!(stored_wallpaper_in(&directory), None);
    }

    #[test]
    fn a_stored_wallpaper_past_the_input_limit_reads_as_no_choice() {
        let (scratch, directory) = scratch_directory("wallpaper-over-limit");
        let base = std::fs::canonicalize(&scratch.0).unwrap();
        let limit = InputLimit::Wallpaper.bytes();
        // Sparse: it costs no disk, and its length is all the read-back looks at.
        let fits = base.join("fits.png");
        std::fs::File::create(&fits)
            .unwrap()
            .set_len(limit)
            .unwrap();
        let huge = base.join("huge.png");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(limit + 1)
            .unwrap();

        assert!(set_wallpaper_in(&directory, &huge).is_some());
        assert_eq!(wallpaper_in(&directory), None);
        assert!(set_wallpaper_in(&directory, &fits).is_some());
        assert_eq!(wallpaper_in(&directory), Some(fits));
    }
}
