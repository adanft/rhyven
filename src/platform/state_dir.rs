//! Where this shell's own state lives, resolved once and shared.
//!
//! XDG calls this "state": data a program keeps between runs that the user did not type and
//! would not miss if it were lost — history, logs, the record of what has already been seen.
//! Configuration is what the user chose and lives elsewhere; this is what the shell noticed.
//!
//! The resolution is here rather than beside its first caller because every consumer must agree
//! about it. Two places reading `$XDG_STATE_HOME` are two places that can disagree about an
//! empty value, a relative path, or a missing `.local/state`, and the second one to be written
//! is the one that gets it subtly wrong.

use crate::platform::secure_dir::{DirectoryAccess, open_or_create_directory, open_root_path};
use std::env;
use std::os::fd::{AsRawFd, OwnedFd};

/// The one directory this shell owns beneath the state home. Everything it keeps between runs
/// lives under this name, so a person clearing it out has exactly one thing to delete.
pub(crate) const APPLICATION_DIRECTORY: &str = "wayface";

/// XDG's documented default when `$XDG_STATE_HOME` is unset or empty.
const STATE_HOME_FALLBACK: [&str; 2] = [".local", "state"];

/// Where the state root comes from, resolved before any descriptor is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StateRoot {
    /// An absolute `$XDG_STATE_HOME`.
    Explicit(String),
    /// An absolute `$HOME`, with `.local/state` opened beneath it.
    HomeRelative(String),
}

/// The one place that reads the environment.
pub(crate) fn resolve_state_root() -> Result<StateRoot, String> {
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
pub(crate) fn state_root_from(
    state_home: Option<&str>,
    home: Option<&str>,
) -> Result<StateRoot, String> {
    if let Some(path) = state_home.filter(|path| !path.is_empty()) {
        return Ok(StateRoot::Explicit(path.to_owned()));
    }
    home.map(|home| StateRoot::HomeRelative(home.to_owned()))
        .ok_or_else(|| "XDG_STATE_HOME or HOME is required to locate this shell's state".into())
}

/// Opens the state home, creating `.local/state` beneath `$HOME` when it is missing.
///
/// Shared XDG ancestors only have to be owned by this user. Requiring `0700` of them would
/// disable storage on any ordinary system, where `~/.local` is `0755`.
pub(crate) fn open_state_home(root: StateRoot) -> Result<OwnedFd, String> {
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
}
