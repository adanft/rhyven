//! Screenshot UI and feature-local capture orchestration.

mod input;
pub(crate) mod model;
mod runtime;
mod scene;
pub(crate) mod ui;

pub(crate) use runtime::run;

use crate::platform::screenshot::{self, Request};

/// The detached half of a capture: runs it to completion and announces how it ended.
///
/// This is a whole process rather than a thread in the overlay because the overlay dismisses
/// itself to get out of the shot, and a capture owned by the panel dies with the panel — along
/// with the selection the user was still dragging.
pub(crate) fn run_capture(
    target: &str,
    include_cursor: bool,
    delay_seconds: u8,
    output_name: Option<String>,
) {
    let Some(target) = model::Target::parse(target) else {
        eprintln!("rhyven: unknown capture target `{target}`");
        std::process::exit(1);
    };
    let completion = screenshot::capture_blocking(Request {
        target,
        include_cursor,
        delay_seconds,
        output_name,
    });
    let language = crate::platform::preferences::session_config().language();
    let (summary, body) = runtime::completion_notification_in(language, &completion);
    screenshot::notify_blocking(summary, &body, runtime::completion_path(&completion));
}
