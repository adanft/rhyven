//! A file manager window: look through folders, find a file, look at it, open it.
//!
//! [`model`] is where the window is and [`selection`] what is picked in it, [`layout`] is where
//! everything sits, [`scene`] is what it looks like, with the [`menu`] and the [`dialog`] over it.
//! [`jobs`] is what has been asked to be done to files and how to take it back; doing it is
//! `platform::file_ops`'s. [`clipboard`] is what has been copied or cut, here or in another
//! application. [`runtime`] is the only part that touches the workers, the watchers and
//! the applications a file is opened with.

mod clipboard;
mod dialog;
mod jobs;
mod layout;
mod menu;
mod model;
mod runtime;
mod scene;
mod selection;

use crate::runtime::overlay::{OverlaySession, WindowSpec};
use std::ffi::CString;
use std::path::PathBuf;

/// Small enough for half a laptop screen, and the least the toolbar needs to keep its parts apart.
const MIN_SIZE: (i32, i32) = (480, 320);

pub(crate) fn run(folder: Option<PathBuf>) -> Result<(), String> {
    let start = folder.map_or_else(|| Ok(crate::platform::places::home()), resolve)?;
    let language = crate::platform::preferences::session_config().language();
    let title = CString::new(crate::shared::i18n::tr(language, "Files")).unwrap_or_default();
    OverlaySession::window(
        runtime::FilesFeature::new(start)?,
        WindowSpec {
            title,
            app_id: c"rhyven-files",
            size: (960, 620),
            min_size: MIN_SIZE,
        },
    )
    .run()
}

/// A folder named on the command line, made absolute. Its links are kept: the path shown is the one
/// that was asked for.
fn resolve(folder: PathBuf) -> Result<PathBuf, String> {
    let path = std::path::absolute(&folder)
        .map_err(|error| format!("cannot open {}: {error}", folder.display()))?;
    if path.is_dir() {
        Ok(path)
    } else {
        Err(format!("{} is not a folder", folder.display()))
    }
}
