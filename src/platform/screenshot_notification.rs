use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

const NOTIFICATION_CAPACITY: usize = 4;
const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(35);
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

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
    let action = match run_notification(&notification) {
        NotificationResult::Completed(action) => action,
        // Older notify-send implementations and servers can reject image/action hints. A plain
        // notification still reports capture success without retrying a timed-out request.
        NotificationResult::Failed if notification.image.is_some() => {
            run_notification(&Notification {
                summary: notification.summary.clone(),
                body: notification.body.clone(),
                image: None,
            })
            .into_action()
        }
        NotificationResult::Failed => None,
    };
    if let Some(path) = notification.image {
        match action.as_deref() {
            Some("open") => open_capture(&path),
            Some("folder") => open_capture_location(&path),
            _ => {}
        }
    }
}

enum NotificationResult {
    Completed(Option<String>),
    Failed,
}

impl NotificationResult {
    fn into_action(self) -> Option<String> {
        match self {
            Self::Completed(action) => action,
            Self::Failed => None,
        }
    }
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
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if notification.image.is_some() {
        command
            .arg("--icon=image")
            .arg("--action=open=Open image")
            .arg("--action=folder=Show in Files");
    }
    command.arg(&notification.summary).arg(&notification.body);
    command
}

fn wait_notification(child: &mut Child) -> NotificationResult {
    let deadline = Instant::now() + NOTIFICATION_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut output = String::new();
                let _ = child
                    .stdout
                    .take()
                    .and_then(|mut stdout| stdout.read_to_string(&mut output).ok());
                return NotificationResult::Completed(output.lines().next().map(str::to_owned));
            }
            Ok(Some(_)) | Err(_) => return NotificationResult::Failed,
            Ok(None) if Instant::now() >= deadline => {
                terminate_and_wait(child);
                return NotificationResult::Completed(None);
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn open_capture(path: &Path) {
    let Ok(mut child) = open_capture_command(path).spawn() else {
        return;
    };
    let deadline = Instant::now() + OPEN_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if Instant::now() >= deadline => {
                terminate_and_wait(&mut child);
                return;
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn open_capture_command(path: &Path) -> Command {
    let mut command = Command::new("xdg-open");
    command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn open_capture_location(path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    open_capture(parent);
}

fn terminate_and_wait(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::{Notification, notification_command, open_capture_command};
    use std::ffi::OsString;
    use std::path::Path;

    #[test]
    fn saved_capture_notification_uses_literal_image_and_open_action_arguments() {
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
                OsString::from("--action=open=Open image"),
                OsString::from("--action=folder=Show in Files"),
                OsString::from("Saved"),
                OsString::from("Saved capture"),
            ]
        );
    }

    #[test]
    fn capture_opener_receives_the_image_path_as_a_literal_argument() {
        let path = Path::new("/tmp/capture;$(ignored).png");
        let command = open_capture_command(path);

        assert_eq!(
            OsString::from(command.get_program()),
            OsString::from("xdg-open")
        );
        assert_eq!(
            command.get_args().map(OsString::from).collect::<Vec<_>>(),
            [OsString::from("/tmp/capture;$(ignored).png")]
        );
    }
}
