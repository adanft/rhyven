//! Quick controls for the things a shell is asked about most.

pub(crate) mod model;
mod prompt;
mod runtime;
mod scan;
pub(crate) mod scene;
mod worker;

pub(crate) use runtime::run;
