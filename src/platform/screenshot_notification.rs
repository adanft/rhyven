#[cfg(not(test))]
use super::system_bus::SystemBus;
use super::system_bus::{DesktopNotification, NotificationHint};
use std::path::{Path, PathBuf};

/// The hint that names the capture, which is what makes the buttons outlive this process.
///
/// The buttons used to belong to `notify-send`: it stayed alive holding them, and thirty-five
/// seconds later it exited and took them with it. The shell that receives this hint is the one
/// that is still running an hour later, so the offer to open a capture is still there when
/// somebody scrolls back to it.
const FILE_HINT: &str = "x-rhyven-file";

/// Shows the notification before returning.
///
/// The overlay calls this only from its owned failure-reporter worker. The detached capture process
/// also waits here deliberately so its final notification cannot die with the process.
pub(super) fn notify_blocking(summary: &str, body: &str, image: Option<&Path>) {
    let delivered = deliver(
        &Notification {
            summary: summary.into(),
            body: body.into(),
            image: image.map(Path::to_path_buf),
        },
        send_over_session_bus,
    );
    if !delivered {
        eprintln!("rhyven: screenshot notification could not be delivered");
    }
}

#[derive(Debug)]
struct Notification {
    summary: String,
    body: String,
    image: Option<PathBuf>,
}

fn deliver(
    notification: &Notification,
    mut send: impl FnMut(&DesktopNotification<'_>) -> bool,
) -> bool {
    if with_payload(notification, &mut send) {
        return true;
    }
    if notification.image.is_some() {
        // Minimal servers can reject custom hints. A plain notification still reports capture
        // success without retrying a timed-out request; it loses the buttons, because the server
        // was never told which file they would be about.
        let plain = Notification {
            summary: notification.summary.clone(),
            body: notification.body.clone(),
            image: None,
        };
        return with_payload(&plain, &mut send);
    }
    false
}

fn with_payload<T>(
    notification: &Notification,
    f: impl FnOnce(&DesktopNotification<'_>) -> T,
) -> T {
    if let Some(path) = notification.image.as_deref().and_then(Path::to_str) {
        let hints = [(FILE_HINT, NotificationHint::String(path))];
        f(&DesktopNotification {
            app_name: "Rhyven",
            app_icon: "image",
            summary: &notification.summary,
            body: &notification.body,
            hints: &hints,
            expire_timeout: -1,
        })
    } else {
        f(&DesktopNotification {
            app_name: "Rhyven",
            app_icon: "",
            summary: &notification.summary,
            body: &notification.body,
            hints: &[],
            expire_timeout: -1,
        })
    }
}

#[cfg(not(test))]
fn send_over_session_bus(notification: &DesktopNotification<'_>) -> bool {
    SystemBus::connect_session_private().is_some_and(|bus| bus.send_notification(notification))
}

#[cfg(test)]
fn send_over_session_bus(_notification: &DesktopNotification<'_>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::system_bus::SystemBus;
    use std::path::Path;

    #[test]
    fn a_saved_capture_carries_its_file_verbatim_in_the_dbus_hint() {
        let path = Path::new("/tmp/capture;$(ignored).png");
        let notification = Notification {
            summary: "Saved".into(),
            body: "Saved capture".into(),
            image: Some(path.into()),
        };

        let encoded = with_payload(&notification, SystemBus::encode_notification)
            .expect("screenshot notification encodes as GVariant");

        assert!(encoded.is("(susssasa{sv}i)"));
        assert_eq!(
            encoded
                .child(0)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("Rhyven")
        );
        assert_eq!(
            encoded
                .child(2)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("image")
        );
        assert_eq!(
            encoded
                .child(3)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("Saved")
        );
        assert_eq!(
            encoded
                .child(4)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("Saved capture")
        );
        let hints = encoded.child(6).expect("hints dictionary");
        assert_eq!(
            hints
                .lookup(FILE_HINT)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("/tmp/capture;$(ignored).png")
        );
    }

    #[test]
    fn a_capture_with_no_file_sends_no_icon_or_file_hint() {
        let notification = Notification {
            summary: "Copied".into(),
            body: "Copied to the clipboard".into(),
            image: None,
        };

        let encoded = with_payload(&notification, SystemBus::encode_notification)
            .expect("plain screenshot notification encodes as GVariant");

        assert_eq!(
            encoded
                .child(2)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("")
        );
        let hints = encoded.child(6).expect("hints dictionary");
        assert_eq!(hints.count(), 0);
    }

    #[test]
    fn a_hint_rejection_falls_back_once_to_a_plain_notification() {
        let notification = Notification {
            summary: "Saved".into(),
            body: "Saved capture".into(),
            image: Some(Path::new("/tmp/capture.png").into()),
        };
        let mut seen = Vec::new();
        let delivered = deliver(&notification, |payload| {
            seen.push((payload.app_icon.to_owned(), payload.hints.len()));
            payload.hints.is_empty()
        });

        assert!(delivered);
        assert_eq!(seen, vec![("image".to_owned(), 1), (String::new(), 0)]);
    }
}
