//! The choices a user makes, remembered across restarts.
//!
//! This is configuration, not state: these are things the user chose, so they live under
//! `$XDG_CONFIG_HOME/wayface` rather than beside the notification history in the state directory.
//! The distinction matters when someone backs up their dotfiles — a chosen theme belongs in that
//! backup and a list of dismissed notifications does not.
//!
//! One value per file, and the file holds exactly that value. Not a serialization format, because
//! a format would be a parser to keep correct for no benefit, and because two independent
//! preferences that shared a file would make writing one a read-modify-write of the other. An
//! unreadable or unrecognised file is not an error worth reporting — the shell falls back to its
//! default and keeps going.

use super::secure_dir::{
    DirectoryAccess, create_private_file, open_or_create_directory, open_private_file,
    open_root_path, rename_child,
};
use crate::theme::ThemeId;
use std::env;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::path::{Path, PathBuf};

/// XDG's documented default when `$XDG_CONFIG_HOME` is unset or empty.
const CONFIG_HOME_FALLBACK: &str = ".config";
const WAYFACE_DIRECTORY: &str = "wayface";
const THEME_FILE: &str = "theme";
const WALLPAPER_FILE: &str = "wallpaper";
/// A preference is short — a theme key, a path. The cap exists so a file replaced by something
/// enormous cannot be read into memory before being rejected.
const MAX_BYTES: usize = 4096;

/// Reads the stored theme, or `None` when nothing valid is stored.
pub(crate) fn theme() -> Option<ThemeId> {
    ThemeId::parse(&read(THEME_FILE)?)
}

/// Remembers a theme choice, and nothing else.
///
/// Split from [`apply_theme`] because publishing touches the compositor's configuration and
/// restarts its config parse. A test that exercised the round trip through this module would
/// otherwise rewrite the user's Hyprland theme and reload their session once per theme — which
/// is exactly what it did before this split existed.
pub(crate) fn set_theme(theme: ThemeId) -> Option<()> {
    write(THEME_FILE, theme.key())
}

/// Remembers a theme choice and publishes it to the compositor.
///
/// Both, because a theme that changed Wayface's panels and left the window borders behind would
/// look like a bug rather than a choice. Publishing is best-effort and does not decide the
/// answer: the preference is what persists, and a machine without Hyprland still gets its shell
/// recoloured.
pub(crate) fn apply_theme(theme: ThemeId) -> Option<()> {
    let stored = set_theme(theme);
    super::theme_sync::publish(theme);
    stored
}

/// The wallpaper last applied, if it is still a file that exists.
///
/// Checked on the way out rather than on the way in: a wallpaper can be deleted or moved between
/// sessions, and a stored path that no longer resolves is not a preference worth acting on.
pub(crate) fn wallpaper() -> Option<PathBuf> {
    let path = PathBuf::from(read(WALLPAPER_FILE)?);
    (path.is_absolute() && path.is_file()).then_some(path)
}

/// Remembers an applied wallpaper. A path that is not absolute is refused rather than stored,
/// since resolving it later would depend on a working directory nothing here controls.
pub(crate) fn set_wallpaper(path: &Path) -> Option<()> {
    let path = path.to_str().filter(|path| path.starts_with('/'))?;
    write(WALLPAPER_FILE, path)
}

/// Reads one preference file's contents, trimmed.
fn read(name: &str) -> Option<String> {
    let directory = open_directory()?;
    let file = open_private_file(directory.as_raw(), name).ok()?;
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
/// Failure is silent and feature-local: a choice that cannot be written is still one the user
/// gets to see until they restart, and a dialog about a config directory would be a worse answer.
fn write(name: &str, value: &str) -> Option<()> {
    // Written under a sibling name and renamed over the real one, so a crash mid-write cannot
    // leave a truncated file that reads as some other value.
    let temporary = format!("{name}.new");
    let directory = open_directory()?;
    let file = create_private_file(directory.as_raw(), &temporary).ok()?;
    // SAFETY: as above — the descriptor is given up exactly once.
    let mut writer = unsafe { std::fs::File::from_raw_fd(file.into_raw_fd()) };
    writer.write_all(value.as_bytes()).ok()?;
    writer.write_all(b"\n").ok()?;
    writer.flush().ok()?;
    // The rename is what makes the write atomic: a reader sees either the old value or the new
    // one, never a half-written name.
    rename_child(directory.as_raw(), &temporary, name).ok()?;
    Some(())
}

/// Forgets any stored choice, so the shell falls back to its default.
///
/// Test-only, and deliberately so: choosing a theme always names one, so nothing in the product
/// ever needs to un-choose. It exists because a test that exercises the real config directory has
/// to be able to leave a machine that had stored nothing still storing nothing.
#[cfg(test)]
fn clear(name: &str) -> Option<()> {
    let directory = open_directory()?;
    super::secure_dir::unlink_child(directory.as_raw(), name).ok()?;
    Some(())
}

/// A handle to `$XDG_CONFIG_HOME/wayface`, created if absent.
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

fn open_directory() -> Option<Directory> {
    let root = config_root_from(
        env::var("XDG_CONFIG_HOME").ok().as_deref(),
        env::var("HOME").ok().as_deref(),
    )?;
    // The user's own home and config directories are ordinarily group- and world-readable, so
    // they are opened as `Owned`. Only Wayface's own directory below them is required to be
    // `Private` — demanding it of `~/.config` would fail on essentially every machine.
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
    let wayface = open_or_create_directory(
        config.as_raw_fd(),
        WAYFACE_DIRECTORY,
        DirectoryAccess::Private,
    )
    .ok()?;
    Some(Directory(wayface))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_form_is_the_key_and_nothing_else() {
        // What `store` writes must be exactly what `ThemeId::parse` accepts, or a round trip
        // silently resets the user's choice on next start.
        for theme in ThemeId::ALL {
            assert_eq!(ThemeId::parse(theme.key()), Some(theme));
            // The trailing newline `store` appends must survive parsing.
            assert_eq!(ThemeId::parse(&format!("{}\n", theme.key())), Some(theme));
        }
    }

    #[test]
    fn a_temporary_name_is_never_the_real_one() {
        // Renaming the temporary over itself would make an interrupted write permanent.
        for name in [THEME_FILE, WALLPAPER_FILE] {
            assert_ne!(name, format!("{name}.new"));
        }
    }

    #[test]
    fn storing_a_theme_does_not_reach_outside_this_module() {
        // `set_theme` writes one file and nothing else. The moment it also published, the round
        // trip below rewrote the user's compositor theme and reloaded their session thirteen
        // times — so this is the guard that keeps the two apart.
        let before = std::fs::metadata(hypr_theme_path()).ok().map(|m| m.len());

        set_theme(ThemeId::CatppuccinLatte);

        let after = std::fs::metadata(hypr_theme_path()).ok().map(|m| m.len());
        assert_eq!(before, after);
    }

    /// Where the compositor's managed theme file lives, for the guard above.
    fn hypr_theme_path() -> std::path::PathBuf {
        let home = env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| format!("{}/.config", env::var("HOME").unwrap_or_default()));
        std::path::PathBuf::from(home).join("hypr/wayface-theme.conf")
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
        assert!(set_wallpaper(Path::new("Wallpapers/one.png")).is_none());
        assert!(set_wallpaper(Path::new("")).is_none());
    }

    #[test]
    fn the_read_cap_still_admits_every_real_key() {
        for theme in ThemeId::ALL {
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

    /// Exercises the real config directory, then puts back whatever was there.
    ///
    /// The descriptor-relative open, the atomic rename, and the parse only meet each other on a
    /// real filesystem, so a synthetic test would prove the parts and not the whole. A machine
    /// with no writable `$XDG_CONFIG_HOME` skips rather than fails — that is a valid environment,
    /// and the store already degrades silently there by design.
    #[test]
    fn a_stored_choice_survives_being_read_back() {
        let previous = theme();

        for candidate in ThemeId::ALL {
            if set_theme(candidate).is_none() {
                return;
            }
            assert_eq!(theme(), Some(candidate));
        }

        // Leave the machine exactly as it was found — including having stored nothing at all,
        // which is what a fresh install looks like and what this test must not silently change.
        match previous {
            Some(previous) => {
                set_theme(previous);
            }
            None => {
                clear(THEME_FILE);
            }
        }
        assert_eq!(theme(), previous);
    }
}

#[cfg(test)]
mod wallpaper_probe {
    use super::*;

    /// Round-trips a real path through the real config directory, then restores what was there.
    ///
    /// The absolute-path guard, the trim, and the existence check only meet each other on a real
    /// filesystem. A machine with no writable config directory skips rather than fails.
    #[test]
    fn a_stored_wallpaper_survives_being_read_back() {
        let previous = wallpaper();
        // A file that certainly exists and is certainly absolute, without depending on this
        // user having any wallpapers at all.
        let existing = Path::new("/etc/hostname");
        if !existing.is_file() || set_wallpaper(existing).is_none() {
            return;
        }

        assert_eq!(wallpaper().as_deref(), Some(existing));

        // A path that no longer resolves is not a preference worth acting on, so it reads as
        // nothing even though the file still holds it.
        set_wallpaper(Path::new("/nonexistent/gone.png"));
        assert!(wallpaper().is_none());

        match previous.as_deref() {
            Some(path) => {
                set_wallpaper(path);
            }
            None => {
                clear(WALLPAPER_FILE);
            }
        }
        assert_eq!(wallpaper(), previous);
    }
}
