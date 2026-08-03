//! Screenshot UI and feature-local capture orchestration.

mod input;
pub(crate) mod model;
mod runtime;
mod scene;
pub(crate) mod ui;

pub(crate) use runtime::run;
