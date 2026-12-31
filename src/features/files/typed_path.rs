//! Going somewhere by its path, typed or pasted where the path is shown.

use crate::platform::uri;
use crate::runtime::overlay::editor::Interaction;
use crate::shared::ui::{EditAction, TextInput};
use std::path::{Component, Path, PathBuf};

/// The path being typed, from when it is asked for until it is gone to or given up.
pub(super) struct TypedPath {
    pub(super) input: TextInput,
    pub(super) editor: Interaction,
}

impl TypedPath {
    /// Starts from where the window is, picked, so typing replaces it and an arrow keeps it.
    pub(super) fn from(folder: Option<&Path>) -> Self {
        let mut input = TextInput::default();
        // One too long for a field is not shown cut short: it would be another path.
        if let Some(path) = folder.and_then(Path::to_str) {
            input.insert(path);
            input.apply(EditAction::SelectAll);
        }
        Self {
            input,
            editor: Interaction::default(),
        }
    }
}

/// What was typed as a path: absolute, from `~`, from `here`, or a `file:` address. None for nothing.
pub(super) fn meant(typed: &str, here: Option<&Path>, home: &Path) -> Option<PathBuf> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    let path = if let Some(path) = uri::to_path(typed.as_bytes()) {
        path
    } else if typed == "~" {
        home.to_owned()
    } else if let Some(below) = typed.strip_prefix("~/") {
        home.join(below)
    } else {
        here.unwrap_or(home).join(typed)
    };
    Some(plain(&path))
}

/// Without `.` and `..`, which are steps to take and not places to show in a path.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_meant_from_the_root_from_home_or_from_here() {
        let (here, home) = (Path::new("/srv/data"), Path::new("/home/me"));
        let meant = |typed: &str| meant(typed, Some(here), home).unwrap();
        for (typed, path) in [
            ("/etc", "/etc"),
            ("  /etc/  ", "/etc"),
            ("~", "/home/me"),
            ("~/Música/a b", "/home/me/Música/a b"),
            ("sub/deep", "/srv/data/sub/deep"),
            ("..", "/srv"),
            ("./x/../y", "/srv/data/y"),
            ("/../..", "/"),
            ("file:///a%20b", "/a b"),
            ("~x", "/srv/data/~x"),
        ] {
            assert_eq!(meant(typed), Path::new(path), "{typed:?}");
        }
        assert_eq!(super::meant("   ", Some(here), home), None);
        let from_trash = super::meant("x", None, home).unwrap();
        assert_eq!(from_trash, Path::new("/home/me/x"));
    }

    #[test]
    fn it_starts_with_where_the_window_is_ready_to_be_replaced() {
        let typed = TypedPath::from(Some(Path::new("/home/me")));
        assert_eq!(typed.input.selected_text(), Some("/home/me"));
        let long = PathBuf::from(format!("/{}", "x".repeat(300)));
        assert_eq!(TypedPath::from(Some(&long)).input.text(), "");
        assert_eq!(TypedPath::from(None).input.text(), "");
    }
}
