use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

const NOTIFICATION_CAPACITY: usize = 4;
const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(35);
/// The hint that names the capture, which is what makes the buttons outlive this process.
///
/// The buttons used to belong to `notify-send`: it stayed alive holding them, and thirty-five
/// seconds later it exited and took them with it. The shell that receives this hint is the one
/// that is still running an hour later, so the offer to open a capture is still there when
/// somebody scrolls back to it.
const FILE_HINT: &str = "x-wayface-file";

static NOTIFICATIONS: OnceLock<SyncSender<Notification>> = OnceLock::new();

pub(super) fn notify(summary: &str, body: &str, image: Option<&Path>) {
    let notification = Notification {
        summary: summary.into(),
        body: body.into(),
        image: image.map(Path::to_path_buf),
    };
    let sender = NOTIFICATIONS.get_or_init(start_notification_manager);
    let _ = sender.try_send(notification);
}

#[derive(Debug)]
struct Notification {
    summary: String,
    body: String,
    image: Option<PathBuf>,
}

fn start_notification_manager() -> SyncSender<Notification> {
    let (sender, receiver) = mpsc::sync_channel(NOTIFICATION_CAPACITY);
    // The manager owns and reaps every notification and opener child. It is intentionally
    // detached because it must remain available after the overlay closes for an action click.
    let _ = thread::Builder::new()
        .name("wayface-notify".into())
        .spawn(move || {
            while let Ok(notification) = receiver.recv() {
                show_notification(notification);
            }
        });
    sender
}

fn show_notification(notification: Notification) {
    // Nothing waits for an answer any more. What the user presses is answered by the shell that
    // stored the capture's path, so this process has only to announce it and stop.
    if matches!(run_notification(&notification), NotificationResult::Failed)
        && notification.image.is_some()
    {
        // Older notify-send implementations and servers can reject hints. A plain notification
        // still reports capture success without retrying a timed-out request; it loses the
        // buttons, because the server was never told which file they would be about.
        run_notification(&Notification {
            summary: notification.summary.clone(),
            body: notification.body.clone(),
            image: None,
        });
    }
}

/// Whether the notification was delivered.
///
/// It used to carry which action the user pressed, back when this process stayed alive holding
/// them. Nothing here waits for an answer any more, so there is nothing to carry.
enum NotificationResult {
    Completed,
    Failed,
}

fn run_notification(notification: &Notification) -> NotificationResult {
    let Ok(mut child) = notification_command(notification).spawn() else {
        return NotificationResult::Failed;
    };
    wait_notification(&mut child)
}

fn notification_command(notification: &Notification) -> Command {
    let mut command = Command::new("notify-send");
    command
        .arg("-a")
        .arg("Wayface")
        .stdin(Stdio::null())
        // Nothing reads it any more: the answer this used to wait for is now the shell's, and a
        // pipe nobody drains is a child that can block writing to it.
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(path) = notification.image.as_deref().and_then(Path::to_str) {
        // A literal argument, never a shell line: a capture's name comes from a timestamp this
        // shell writes, but the directory it lands in is the user's and nothing here parses it.
        command
            .arg("--icon=image")
            .arg(format!("--hint=string:{FILE_HINT}:{path}"));
    }
    command.arg(&notification.summary).arg(&notification.body);
    command
}

fn wait_notification(child: &mut Child) -> NotificationResult {
    let deadline = Instant::now() + NOTIFICATION_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return NotificationResult::Completed,
            Ok(Some(_)) | Err(_) => return NotificationResult::Failed,
            Ok(None) if Instant::now() >= deadline => {
                terminate_and_wait(child);
                return NotificationResult::Completed;
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn terminate_and_wait(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::{Notification, notification_command};
    use std::ffi::OsString;
    use std::path::Path;

    #[test]
    fn a_saved_capture_names_its_file_as_one_literal_argument() {
        let path = Path::new("/tmp/capture;$(ignored).png");
        let notification = Notification {
            summary: "Saved".into(),
            body: "Saved capture".into(),
            image: Some(path.into()),
        };

        let arguments: Vec<_> = notification_command(&notification)
            .get_args()
            .map(OsString::from)
            .collect();

        assert_eq!(
            arguments,
            [
                OsString::from("-a"),
                OsString::from("Wayface"),
                OsString::from("--icon=image"),
                // The path travels as a hint rather than as two actions this process would have
                // to stay alive to answer. Semicolons and substitutions inside it are characters
                // in an argument, because nothing here builds a shell line.
                OsString::from("--hint=string:x-wayface-file:/tmp/capture;$(ignored).png"),
                OsString::from("Saved"),
                OsString::from("Saved capture"),
            ]
        );
    }

    #[test]
    fn a_capture_with_no_file_offers_nothing_to_open() {
        // Without a path there is nothing for the shell to reconstruct a button from, so none of
        // the hint arguments are sent at all.
        let notification = Notification {
            summary: "Copied".into(),
            body: "Copied to the clipboard".into(),
            image: None,
        };

        let arguments: Vec<_> = notification_command(&notification)
            .get_args()
            .map(OsString::from)
            .collect();

        assert_eq!(
            arguments,
            [
                OsString::from("-a"),
                OsString::from("Wayface"),
                OsString::from("Copied"),
                OsString::from("Copied to the clipboard"),
            ]
        );
    }
}
