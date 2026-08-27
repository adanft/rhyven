//! Best-effort desktop error notifications independent of the resident service.

use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DETAIL_CHARS: usize = 1024;

pub(crate) fn notify(summary: &str, detail: &str) {
    let Ok(child) = command(summary, detail).spawn() else {
        return;
    };
    handoff_to_waiter(
        child,
        |child| {
            thread::Builder::new()
                .name("wayface-error-notification".into())
                .spawn(move || {
                    if let Some(child) = take_resource(&child) {
                        wait(child);
                    }
                })
                .map(|_| ())
        },
        |mut child| {
            let _ = terminate_and_wait(&mut child);
        },
    );
}

/// Delivers before returning, for an internal worker process that is about to exit.
pub(crate) fn notify_blocking(summary: &str, detail: &str) {
    if let Ok(child) = command(summary, detail).spawn() {
        wait(child);
    }
}

fn command(summary: &str, detail: &str) -> Command {
    let mut command = Command::new("notify-send");
    command
        .arg("--app-name")
        .arg("Wayface")
        .arg("--icon")
        .arg("dialog-error")
        .arg("--urgency")
        .arg("critical")
        .arg("--transient")
        .arg(summary)
        .arg(bounded(detail))
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn bounded(detail: &str) -> String {
    detail.chars().take(MAX_DETAIL_CHARS).collect()
}

fn handoff_to_waiter<T: Send + 'static>(
    resource: T,
    spawn: impl FnOnce(Arc<Mutex<Option<T>>>) -> std::io::Result<()>,
    cleanup: impl FnOnce(T),
) {
    let resource = Arc::new(Mutex::new(Some(resource)));
    if spawn(Arc::clone(&resource)).is_err()
        && let Some(resource) = take_resource(&resource)
    {
        cleanup(resource);
    }
}

fn take_resource<T>(resource: &Mutex<Option<T>>) -> Option<T> {
    resource
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitDecision {
    Complete,
    Retry,
    Terminate,
}

fn wait_decision(
    result: &std::io::Result<Option<std::process::ExitStatus>>,
    timed_out: bool,
) -> WaitDecision {
    match result {
        Ok(Some(_)) => WaitDecision::Complete,
        Ok(None) if timed_out => WaitDecision::Terminate,
        Ok(None) => WaitDecision::Retry,
        Err(_) => WaitDecision::Terminate,
    }
}

fn wait(mut child: Child) {
    let deadline = Instant::now() + NOTIFICATION_TIMEOUT;
    loop {
        let result = child.try_wait();
        match wait_decision(&result, Instant::now() >= deadline) {
            WaitDecision::Complete => return,
            WaitDecision::Retry => thread::sleep(Duration::from_millis(10)),
            WaitDecision::Terminate => {
                let _ = terminate_and_wait(&mut child);
                return;
            }
        }
    }
}

fn terminate_and_wait(child: &mut Child) -> std::io::Result<std::process::ExitStatus> {
    let _ = child.kill();
    child.wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_text_is_bounded_without_splitting_unicode() {
        let detail = "é".repeat(MAX_DETAIL_CHARS + 3);
        let bounded = bounded(&detail);

        assert_eq!(bounded.chars().count(), MAX_DETAIL_CHARS);
        assert!(bounded.is_char_boundary(bounded.len()));
    }

    #[test]
    fn notification_uses_literal_arguments_and_null_streams() {
        let command = command("Launcher", "could not run `a; b`");
        let arguments: Vec<_> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();

        assert_eq!(command.get_program(), "notify-send");
        assert_eq!(
            arguments.last().map(String::as_str),
            Some("could not run `a; b`")
        );
        assert!(
            !arguments
                .iter()
                .any(|argument| argument == "sh" || argument == "-c")
        );
    }

    #[test]
    fn failed_waiter_creation_terminates_and_reaps_the_started_child() {
        let child = Command::new("true")
            .spawn()
            .expect("the controlled child starts");
        let mut reaped = false;

        handoff_to_waiter(
            child,
            |_| Err(std::io::Error::other("thread unavailable")),
            |mut child| reaped = terminate_and_wait(&mut child).is_ok(),
        );

        assert!(reaped);
    }

    #[test]
    fn a_try_wait_error_requires_termination_and_reaping() {
        let result = Err(std::io::Error::other("wait failed"));

        assert_eq!(wait_decision(&result, false), WaitDecision::Terminate);
    }
}
