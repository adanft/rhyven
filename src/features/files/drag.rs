//! Dragging entries: from a press to a drag, and where what is dragged could be let go.
//!
//! Pure policy. What is under the pointer is asked of the layout, and doing it is asked of the
//! operations.

use super::layout::Target;
use crate::platform::file_ops::Request;
use std::path::{Path, PathBuf};

/// How far the pointer goes before a press is taken for a drag.
const THRESHOLD: f32 = 8.0;

/// An entry being pressed, which may become a drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Grab {
    pub(super) at: (f32, f32),
    pub(super) index: usize,
    /// One of several picked. Letting it go where it is picks it alone; dragging it takes them all.
    pub(super) one_of_many: bool,
}

impl Grab {
    pub(super) fn is_drag(&self, now: (f32, f32)) -> bool {
        (now.0 - self.at.0).hypot(now.1 - self.at.1) >= THRESHOLD
    }
}

/// Where something let go would end up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Into {
    Folder(PathBuf),
    Trash,
}

/// What is lit up to say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    On(Target),
    /// The folder the window is in.
    Listing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Spot {
    pub(super) mark: Mark,
    pub(super) into: Into,
}

/// Something over the window, this window's or another application's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Over {
    pub(super) point: (f32, f32),
    /// Whether it may be moved, and not only copied.
    pub(super) may_move: bool,
}

impl Into {
    /// Whether `dragged`, as far as it is known, could go there. Another application says what it
    /// drags only once it is let go, and the operation checks it all again.
    pub(super) fn takes(&self, dragged: &[PathBuf], over: Over, copying: bool) -> bool {
        let folder = match self {
            Self::Trash => return over.may_move && !copying,
            Self::Folder(folder) => folder,
        };
        let inside = dragged.iter().any(|path| folder.starts_with(path));
        // Letting go of something in the folder it is in means nothing, unless it is to be doubled.
        let there = !dragged.is_empty()
            && dragged
                .iter()
                .all(|path| path.parent() == Some(folder.as_path()));
        !inside && (copying || !there)
    }

    pub(super) fn request(self, paths: Vec<PathBuf>, over: Over, copying: bool) -> Request {
        match self {
            Self::Trash => Request::Trash { paths },
            Self::Folder(into) if copying || !over.may_move => Request::Copy {
                sources: paths,
                into,
            },
            Self::Folder(into) => Request::Drop {
                sources: paths,
                into,
            },
        }
    }
}

/// What is said beside the pointer: the one name, or how many.
pub(super) fn label(dragged: &[PathBuf], items: &str) -> String {
    match dragged {
        [one] => {
            let name = one.file_name().unwrap_or(one.as_os_str());
            Path::new(name).to_string_lossy().into_owned()
        }
        many => format!("{} {items}", many.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OVER: Over = Over {
        point: (0.0, 0.0),
        may_move: true,
    };

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn a_shaky_press_is_not_a_drag() {
        let grab = Grab {
            at: (100.0, 100.0),
            index: 0,
            one_of_many: false,
        };
        assert!(!grab.is_drag((104.0, 104.0)));
        assert!(grab.is_drag((108.0, 100.0)) && grab.is_drag((100.0, 90.0)));
    }

    #[test]
    fn nothing_goes_into_itself_or_to_where_it_is() {
        let into = |folder: &str| Into::Folder(folder.into());
        let dragged = paths(&["/a/x", "/a/y"]);
        assert!(into("/b").takes(&dragged, OVER, false));
        assert!(!into("/a").takes(&dragged, OVER, false));
        assert!(
            into("/a").takes(&dragged, OVER, true),
            "another one of each"
        );
        for copying in [false, true] {
            assert!(!into("/a/x").takes(&dragged, OVER, copying));
            assert!(!into("/a/x/deep").takes(&dragged, OVER, copying));
        }
        assert!(into("/a/xy").takes(&dragged, OVER, false));
        assert!(into("/a").takes(&[], OVER, false), "not known yet");
    }

    #[test]
    fn what_may_only_be_copied_is_never_moved_or_thrown_away() {
        let only_copied = Over {
            may_move: false,
            ..OVER
        };
        let dragged = paths(&["/a/x"]);
        assert!(!Into::Trash.takes(&dragged, only_copied, false));
        assert!(!Into::Trash.takes(&dragged, OVER, true));
        assert!(Into::Trash.takes(&dragged, OVER, false));
        let request =
            |over, copying| Into::Folder("/b".into()).request(dragged.clone(), over, copying);
        let copy = Request::Copy {
            sources: dragged.clone(),
            into: "/b".into(),
        };
        assert_eq!(request(only_copied, false), copy);
        assert_eq!(request(OVER, true), copy);
        assert!(matches!(request(OVER, false), Request::Drop { .. }));
    }

    #[test]
    fn the_label_is_the_name_or_the_count() {
        assert_eq!(label(&paths(&["/a/ñ.txt"]), "items"), "ñ.txt");
        assert_eq!(label(&paths(&["/a/x", "/a/y"]), "items"), "2 items");
    }
}
