//! Private-local notification storage rooted at `$XDG_STATE_HOME/wayface/notifications`.
//!
//! Storage is feature-local: an unsafe, unreachable, or unusable root disables persistence and
//! leaves notification delivery untouched. There is deliberately no `/tmp` fallback, because a
//! world-writable directory cannot hold private notification content.

use crate::platform::secure_dir::{DirectoryAccess, open_or_create_directory, open_root_path};
use std::env;
use std::os::fd::{AsRawFd, OwnedFd};

const APPLICATION_DIRECTORY: &str = "wayface";
const STORE_DIRECTORY: &str = "notifications";
/// XDG's documented default when `$XDG_STATE_HOME` is unset or empty.
const STATE_HOME_FALLBACK: [&str; 2] = [".local", "state"];

/// Where the state root comes from, resolved before any descriptor is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StateRoot {
    /// An absolute `$XDG_STATE_HOME`.
    Explicit(String),
    /// An absolute `$HOME`, with `.local/state` opened beneath it.
    HomeRelative(String),
}

/// The opened notification store directory. Holding every ancestor descriptor keeps later
/// operations bound to the exact directories that were validated.
#[derive(Debug)]
pub(crate) struct StoreRoot {
    _state: OwnedFd,
    _application: OwnedFd,
    _directory: OwnedFd,
}

impl StoreRoot {
    pub(crate) fn open() -> Result<Self, String> {
        Self::open_at(resolve_state_root()?)
    }

    /// Opens an already-resolved root, so callers and tests never have to mutate the
    /// process environment to choose one.
    fn open_at(root: StateRoot) -> Result<Self, String> {
        let state = open_state_home(root)?;
        let application = open_or_create_directory(
            state.as_raw_fd(),
            APPLICATION_DIRECTORY,
            DirectoryAccess::Private,
        )?;
        let directory = open_or_create_directory(
            application.as_raw_fd(),
            STORE_DIRECTORY,
            DirectoryAccess::Private,
        )?;
        Ok(Self {
            _state: state,
            _application: application,
            _directory: directory,
        })
    }
}

/// The one place that reads the environment.
fn resolve_state_root() -> Result<StateRoot, String> {
    let state_home = env::var_os("XDG_STATE_HOME")
        .map(|value| value.into_string())
        .transpose()
        .map_err(|_| "XDG_STATE_HOME is not valid UTF-8".to_string())?;
    let home = env::var_os("HOME")
        .map(|value| value.into_string())
        .transpose()
        .map_err(|_| "HOME is not valid UTF-8".to_string())?;
    state_root_from(state_home.as_deref(), home.as_deref())
}

/// Pure selection between the two roots. An empty `$XDG_STATE_HOME` counts as unset, which is
/// what the XDG base directory specification requires.
fn state_root_from(state_home: Option<&str>, home: Option<&str>) -> Result<StateRoot, String> {
    if let Some(path) = state_home.filter(|path| !path.is_empty()) {
        return Ok(StateRoot::Explicit(path.to_owned()));
    }
    home.map(|home| StateRoot::HomeRelative(home.to_owned()))
        .ok_or_else(|| "XDG_STATE_HOME or HOME is required for notification history".into())
}

/// Opens the state home, creating `.local/state` beneath `$HOME` when it is missing.
///
/// Shared XDG ancestors only have to be owned by this user. Requiring `0700` of them would
/// disable storage on any ordinary system, where `~/.local` is `0755`.
fn open_state_home(root: StateRoot) -> Result<OwnedFd, String> {
    match root {
        StateRoot::Explicit(path) => {
            open_root_path("XDG_STATE_HOME", &path, DirectoryAccess::Owned)
        }
        StateRoot::HomeRelative(home) => {
            let mut directory = open_root_path("HOME", &home, DirectoryAccess::Owned)?;
            for name in STATE_HOME_FALLBACK {
                directory =
                    open_or_create_directory(directory.as_raw_fd(), name, DirectoryAccess::Owned)?;
            }
            Ok(directory)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn temporary_root(label: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "wayface-store-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test root should be created");
        root
    }

    fn explicit(path: &std::path::Path) -> StateRoot {
        StateRoot::Explicit(path.to_str().expect("utf-8 test path").to_owned())
    }

    #[test]
    fn an_explicit_state_home_wins_over_home() {
        assert_eq!(
            state_root_from(Some("/explicit/state"), Some("/home/tester")),
            Ok(StateRoot::Explicit("/explicit/state".into()))
        );
    }

    #[test]
    fn an_absent_or_empty_state_home_falls_back_to_home() {
        for state_home in [None, Some("")] {
            assert_eq!(
                state_root_from(state_home, Some("/home/tester")),
                Ok(StateRoot::HomeRelative("/home/tester".into()))
            );
        }
        assert!(state_root_from(None, None).is_err());
    }

    #[test]
    fn a_relative_state_home_is_refused_before_any_descriptor_opens() {
        let error = open_state_home(StateRoot::Explicit("relative/state".into()))
            .expect_err("a relative root is unusable");

        assert!(error.contains("XDG_STATE_HOME"));
        assert!(error.contains("absolute"));
    }

    #[test]
    fn the_store_creates_private_directories_under_a_shared_state_home() {
        let root = temporary_root("shared");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755))
            .expect("a shared state home should be group readable");

        StoreRoot::open_at(explicit(&root)).expect("a shared state home is usable");

        let application = root.join(APPLICATION_DIRECTORY);
        let directory = application.join(STORE_DIRECTORY);
        for created in [&application, &directory] {
            let metadata = fs::metadata(created).expect("the directory should exist");
            assert!(metadata.is_dir());
            assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_home_fallback_creates_its_missing_state_directories() {
        let home = temporary_root("home");

        StoreRoot::open_at(StateRoot::HomeRelative(
            home.to_str().expect("utf-8 test path").to_owned(),
        ))
        .expect("the fallback root is usable");

        let state = home.join(".local").join("state");
        assert!(
            state
                .join(APPLICATION_DIRECTORY)
                .join(STORE_DIRECTORY)
                .is_dir()
        );

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_world_accessible_wayface_directory_disables_storage() {
        let root = temporary_root("relaxed");
        let application = root.join(APPLICATION_DIRECTORY);
        fs::create_dir(&application).expect("the application directory should be created");
        fs::set_permissions(&application, fs::Permissions::from_mode(0o777))
            .expect("the application directory should be relaxed");

        let error =
            StoreRoot::open_at(explicit(&root)).expect_err("a world-accessible root is unusable");

        assert!(error.contains("0700"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_symlinked_state_home_is_refused() {
        let root = temporary_root("symlink");
        let real = root.join("real");
        let link = root.join("link");
        fs::create_dir(&real).expect("the real directory should be created");
        std::os::unix::fs::symlink(&real, &link).expect("the symlink should be created");

        let error = StoreRoot::open_at(explicit(&link)).expect_err("a symlinked root is unusable");

        assert!(error.contains("XDG_STATE_HOME"));
        assert!(!real.join(APPLICATION_DIRECTORY).exists());
        let _ = fs::remove_dir_all(&root);
    }
}
