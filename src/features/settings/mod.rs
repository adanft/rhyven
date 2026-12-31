//! Interactive live configuration panel for `bar.toml` and `rhyven.toml`.
//!
//! Runs as a short-lived overlay process (`rhyven settings`), costing zero memory or CPU once
//! closed. Every change writes atomically to `$XDG_CONFIG_HOME/rhyven/`, where the resident
//! service's existing inotify watcher applies it in real time.

mod app_list;
mod model;
mod runtime;
mod scene;

pub(crate) use runtime::run;
