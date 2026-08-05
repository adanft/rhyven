//! System sound-theme playback for notifications.
//!
//! A sender may **name** a sound and never **point at** one, so the only untrusted input here is
//! an event name, validated as a single literal component. Wayface builds the path itself from
//! the XDG data directories, which is why no sender-supplied path can ever reach a player.
//!
//! Playback is feature-local: a missing theme entry, an absent player, or a failed launch is
//! silent degradation. Notification delivery never depends on any of it.

use crate::platform::log::{self, Level};
use crate::platform::process::{self, DirectCommand};
use crate::platform::secure_dir::literal_name;
use std::env;
use std::path::{Path, PathBuf};

/// The specification's notification sound. Senders may name another through `sound-name`.
pub(crate) const DEFAULT_SOUND: &str = "message-new-instant";
/// The theme every desktop ships. Choosing one deliberately avoids a configuration surface.
const THEME: &str = "freedesktop";
/// Themes carry one directory per output profile; stereo is the universally present one.
const PROFILE: &str = "stereo";
const EXTENSIONS: [&str; 3] = ["oga", "ogg", "wav"];
/// Players that take a file path as their only argument. `aplay` is excluded on purpose: it
/// cannot decode the Ogg files every theme actually ships.
const PLAYER_CANDIDATES: [&str; 2] = ["pw-play", "paplay"];

/// Plays the named theme sound, or nothing at all when anything is missing.
pub(crate) fn play(name: &str) {
    let Some(path) = resolve(name, &data_directories()) else {
        log::line(
            Level::State,
            "notifications.sound",
            &format!("no theme entry named {name}; this notification is silent"),
        );
        return;
    };
    let Some(command) = player_command(&path) else {
        log::line(
            Level::State,
            "notifications.sound",
            "no system audio player is installed; notifications are silent",
        );
        return;
    };
    // A detached process can neither block the event loop nor fail the notification.
    if let Err(error) = process::spawn(command) {
        log::line(
            Level::Error,
            "notifications.sound",
            &format!("unable to play a notification sound: {error}"),
        );
    }
}

/// Finds a theme entry for `name`. The name is rejected unless it is one literal component, so
/// a sender can never walk out of the theme directory.
pub(crate) fn resolve(name: &str, data_directories: &[PathBuf]) -> Option<PathBuf> {
    literal_name(name).ok()?;
    data_directories
        .iter()
        .map(|base| base.join("sounds").join(THEME).join(PROFILE))
        .flat_map(|directory| {
            EXTENSIONS
                .iter()
                .map(move |extension| directory.join(format!("{name}.{extension}")))
        })
        .find(|candidate| is_playable(candidate))
}

/// A theme entry is a plain readable file. Symlinks are followed on purpose here, unlike in
/// private storage: system themes alias entries routinely, and this tree is root-owned.
fn is_playable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// XDG data directories in precedence order, using the specification's documented defaults.
pub(crate) fn data_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    if let Some(home) = env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        directories.push(PathBuf::from(home));
    } else if let Some(home) = env::var_os("HOME") {
        directories.push(PathBuf::from(home).join(".local").join("share"));
    }
    let dirs = env::var_os("XDG_DATA_DIRS").filter(|value| !value.is_empty());
    match dirs {
        Some(value) => {
            directories.extend(env::split_paths(&value).filter(|path| !path.as_os_str().is_empty()))
        }
        None => directories.extend([
            PathBuf::from("/usr/local/share"),
            PathBuf::from("/usr/share"),
        ]),
    }
    directories
}

fn player_command(path: &Path) -> Option<DirectCommand> {
    let path = path.to_str()?;
    PLAYER_CANDIDATES.iter().find_map(|player| {
        process::command_for(&[(*player).to_owned(), path.to_owned()], false, None).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn theme_root(label: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "wayface-sound-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("sounds").join(THEME).join(PROFILE))
            .expect("test theme should be created");
        base
    }

    fn entry(base: &Path, name: &str) -> PathBuf {
        base.join("sounds").join(THEME).join(PROFILE).join(name)
    }

    #[test]
    fn a_named_entry_resolves_through_the_theme_layout() {
        let base = theme_root("layout");
        let expected = entry(&base, "message-new-instant.oga");
        fs::write(&expected, b"sound").expect("test entry should be written");

        assert_eq!(
            resolve(DEFAULT_SOUND, std::slice::from_ref(&base)),
            Some(expected.clone())
        );
        assert_eq!(resolve("absent-sound", std::slice::from_ref(&base)), None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extensions_are_tried_in_order_and_directories_by_precedence() {
        let first = theme_root("first");
        let second = theme_root("second");
        fs::write(entry(&second, "bell.wav"), b"sound").expect("test entry should be written");

        // Only the later directory has it, so precedence must fall through rather than stop.
        assert_eq!(
            resolve("bell", &[first.clone(), second.clone()]),
            Some(entry(&second, "bell.wav"))
        );

        // An earlier directory wins, and within one directory the first extension wins.
        fs::write(entry(&first, "bell.ogg"), b"sound").expect("test entry should be written");
        fs::write(entry(&first, "bell.oga"), b"sound").expect("test entry should be written");
        assert_eq!(
            resolve("bell", &[first.clone(), second.clone()]),
            Some(entry(&first, "bell.oga"))
        );

        let _ = fs::remove_dir_all(&first);
        let _ = fs::remove_dir_all(&second);
    }

    #[test]
    fn a_sender_cannot_escape_the_theme_directory() {
        let base = theme_root("escape");
        let outside = base.join("outside.oga");
        fs::write(&outside, b"sound").expect("test file should be written");

        // Every one of these is a path attempt, not a name, and none may resolve.
        for name in [
            "../outside",
            "../../etc/passwd",
            "sub/entry",
            "/etc/passwd",
            ".",
            "..",
            "",
        ] {
            assert_eq!(
                resolve(name, std::slice::from_ref(&base)),
                None,
                "{name} resolved"
            );
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_directory_is_never_mistaken_for_a_theme_entry() {
        let base = theme_root("directory");
        fs::create_dir(entry(&base, "message-new-instant.oga"))
            .expect("test directory should be created");

        assert_eq!(resolve(DEFAULT_SOUND, std::slice::from_ref(&base)), None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn an_aliased_theme_entry_still_resolves() {
        let base = theme_root("alias");
        let target = entry(&base, "dialog-warning.oga");
        fs::write(&target, b"sound").expect("test entry should be written");
        std::os::unix::fs::symlink(&target, entry(&base, "dialog-error.oga"))
            .expect("test alias should be created");

        // System themes alias entries routinely, so unlike private storage this path follows
        // symlinks. Refusing them would silently drop sounds every desktop ships.
        assert_eq!(
            resolve("dialog-error", std::slice::from_ref(&base)),
            Some(entry(&base, "dialog-error.oga"))
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_documented_xdg_defaults_apply_when_the_variable_is_unset() {
        // The lookup must still find system themes on a session that exports no XDG_DATA_DIRS,
        // which is exactly how this machine is configured.
        let directories = data_directories();

        assert!(
            directories
                .iter()
                .any(|path| path == Path::new("/usr/share"))
        );
    }
}
