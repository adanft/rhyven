//! A file manager window: look through folders, find a file, look at it, open it.
//!
//! [`model`] is where the window is and [`selection`] what is picked in it. [`layout`] is where
//! everything sits, [`sidebar`] the rows beside the listing, and [`scene`] what it looks like, with
//! the [`menu`] and the [`dialog`] over it, one of which is [`properties`].
//!
//! [`jobs`] is what has been asked to be done to files and how to take it back; doing it is
//! `platform::file_ops`'s. [`clipboard`] is what has been copied or cut, here or in another
//! application, [`drag`] what is on its way with the pointer, and [`typed_path`] a place asked for by
//! its path.
//!
//! [`runtime`] is the only part that touches the workers, the watchers and the applications a file is
//! opened with. [`service`] opens windows for other applications.

mod clipboard;
mod dialog;
mod drag;
mod jobs;
mod layout;
mod menu;
mod model;
mod properties;
mod runtime;
mod scene;
mod selection;
pub(crate) mod service;
mod sidebar;
mod typed_path;

use crate::runtime::overlay::{OverlaySession, WindowSpec};
use std::ffi::CString;
use std::path::PathBuf;

/// Small enough for half a laptop screen, and the least the toolbar needs to keep its parts apart.
const MIN_SIZE: (i32, i32) = (480, 320);

pub(crate) fn run(folder: Option<PathBuf>) -> Result<(), String> {
    let folder = folder.map_or_else(|| Ok(crate::platform::places::home()), resolve)?;
    open(folder, Vec::new())
}

/// Opens the folder these are in, with them picked. One that is gone is simply not picked.
pub(crate) fn run_selecting(files: Vec<PathBuf>) -> Result<(), String> {
    let mut files = files.into_iter().map(absolute);
    let first = files.next().ok_or("no file was named")??;
    let folder = first
        .parent()
        .ok_or_else(|| format!("{} is in no folder", first.display()))?
        .to_owned();
    let mut picked = vec![first];
    picked.extend(
        files
            .flatten()
            .filter(|file| file.parent() == Some(&folder)),
    );
    open(resolve(folder)?, picked)
}

fn open(folder: PathBuf, picked: Vec<PathBuf>) -> Result<(), String> {
    let language = crate::platform::preferences::session_config().language();
    let title = CString::new(crate::shared::i18n::tr(language, "Files")).unwrap_or_default();
    OverlaySession::window(
        runtime::FilesFeature::new(folder)?.picking(picked),
        WindowSpec {
            title,
            app_id: c"rhyven-files",
            size: (960, 620),
            min_size: MIN_SIZE,
        },
    )
    .run()
}

/// A folder named on the command line.
fn resolve(folder: PathBuf) -> Result<PathBuf, String> {
    let path = absolute(folder)?;
    if path.is_dir() {
        Ok(path)
    } else {
        Err(format!("{} is not a folder", path.display()))
    }
}

/// A path or a `file:` address, made absolute. Its links are kept: the path shown is the one that
/// was asked for.
fn absolute(named: PathBuf) -> Result<PathBuf, String> {
    let path = crate::platform::uri::to_path(named.as_os_str().as_encoded_bytes()).unwrap_or(named);
    std::path::absolute(&path).map_err(|error| format!("cannot open {}: {error}", path.display()))
}
