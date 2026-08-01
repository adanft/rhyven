//! Local-only screenshot intent UI. It does not capture or persist anything.

mod input;
mod model;
mod runtime;
mod scene;
pub(crate) mod ui;

pub(crate) use runtime::run;
