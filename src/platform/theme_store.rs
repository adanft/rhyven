//! The selected theme, remembered across restarts.
//!
//! This is configuration, not state: it is something the user chose, so it lives under
//! `$XDG_CONFIG_HOME/wayface` rather than beside the notification history in the state directory.
//! The distinction matters when someone backs up their dotfiles — a chosen theme belongs in that
//! backup and a list of dismissed notifications does not.
//!
//! The file holds one line: a theme key. Not a serialization format, because there is exactly one
//! value and a format would be a parser to keep correct for no benefit. An unreadable or unknown
//! file is not an error worth reporting — the shell falls back to its default and keeps drawing.

use super::secure_dir::{
    DirectoryAccess, create_private_file, open_or_create_directory, open_private_file,
    open_root_path, rename_child,
};
use crate::theme::ThemeId;
use std::env;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};

/// XDG's documented default when `$XDG_CONFIG_HOME` is unset or empty.
const CONFIG_HOME_FALLBACK: &str = ".config";
const WAYFACE_DIRECTORY: &str = "wayface";
const THEME_FILE: &str = "theme";
/// Written first, then renamed over the real name, so a crash mid-write cannot leave a truncated
/// file that reads as an unknown theme.
const THEME_TEMPORARY: &str = "theme.new";
/// A theme key is short. The cap exists so a file replaced by something enormous cannot be read
/// into memory before being rejected.
const MAX_BYTES: usize = 128;

/// Reads the stored theme, or `None` when nothing valid is stored.
pub(crate) fn load() -> Option<ThemeId> {
    let directory = open_directory()?;
    let file = open_private_file(directory.as_raw(), THEME_FILE).ok()?;
    let mut contents = String::new();
    // SAFETY: the descriptor is owned here and given up exactly once to the reader.
    let mut reader = unsafe { std::fs::File::from_raw_fd(file.into_raw_fd()) };
    Read::by_ref(&mut reader)
        .take(MAX_BYTES as u64)
        .read_to_string(&mut contents)
        .ok()?;
    ThemeId::parse(&contents)
}

/// Stores a theme choice. Failure is silent and feature-local: a theme that cannot be written is
/// still a theme the user gets to look at until they restart, and a dialog about a config
/// directory would be a worse answer than that.
pub(crate) fn store(theme: ThemeId) -> Option<()> {
    let directory = open_directory()?;
    let file = create_private_file(directory.as_raw(), THEME_TEMPORARY).ok()?;
    // SAFETY: as above — the descriptor is given up exactly once.
    let mut writer = unsafe { std::fs::File::from_raw_fd(file.into_raw_fd()) };
    writer.write_all(theme.key().as_bytes()).ok()?;
    writer.write_all(b"\n").ok()?;
    writer.flush().ok()?;
    // The rename is what makes the write atomic: a reader sees either the old key or the new one,
    // never a half-written name.
    rename_child(directory.as_raw(), THEME_TEMPORARY, THEME_FILE).ok()?;
    Some(())
}

/// Forgets any stored choice, so the shell falls back to its default.
///
/// Test-only, and deliberately so: choosing a theme always names one, so nothing in the product
/// ever needs to un-choose. It exists because a test that exercises the real config directory has
/// to be able to leave a machine that had stored nothing still storing nothing.
#[cfg(test)]
fn clear() -> Option<()> {
    let directory = open_directory()?;
    super::secure_dir::unlink_child(directory.as_raw(), THEME_FILE).ok()?;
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
        assert_ne!(THEME_FILE, THEME_TEMPORARY);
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
        let previous = load();

        for theme in ThemeId::ALL {
            if store(theme).is_none() {
                return;
            }
            assert_eq!(load(), Some(theme));
        }

        // Leave the machine exactly as it was found — including having stored nothing at all,
        // which is what a fresh install looks like and what this test must not silently change.
        match previous {
            Some(previous) => {
                store(previous);
            }
            None => {
                clear();
            }
        }
        assert_eq!(load(), previous);
    }
}
