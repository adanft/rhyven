//! Best-effort desktop error notifications over the freedesktop D-Bus interface.

#[cfg(not(test))]
use super::system_bus::SystemBus;
use super::system_bus::{DesktopNotification, NotificationHint};

const MAX_DETAIL_CHARS: usize = 1024;
const CRITICAL_URGENCY: u8 = 2;

const ERROR_HINTS: [(&str, NotificationHint<'static>); 2] = [
    ("urgency", NotificationHint::Byte(CRITICAL_URGENCY)),
    ("transient", NotificationHint::Bool(true)),
];

pub(crate) fn notify(summary: &str, detail: &str) {
    #[cfg(not(test))]
    {
        let body = bounded(detail);
        let notification = build_notification(summary, &body);
        if let Some(bus) = SystemBus::connect_session_private() {
            let _ = bus.send_notification(&notification);
        }
    }
    #[cfg(test)]
    {
        let _ = (summary, detail);
    }
}

fn build_notification<'a>(summary: &'a str, body: &'a str) -> DesktopNotification<'a> {
    DesktopNotification {
        app_name: "Rhyven",
        app_icon: "dialog-error",
        summary,
        body,
        hints: &ERROR_HINTS,
        expire_timeout: -1,
    }
}

fn bounded(detail: &str) -> String {
    detail.chars().take(MAX_DETAIL_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::system_bus::SystemBus;

    #[test]
    fn notification_text_is_bounded_without_splitting_unicode() {
        let detail = "é".repeat(MAX_DETAIL_CHARS + 3);
        let bounded = bounded(&detail);

        assert_eq!(bounded.chars().count(), MAX_DETAIL_CHARS);
        assert!(bounded.is_char_boundary(bounded.len()));
    }

    #[test]
    fn error_notification_encodes_critical_transient_dbus_payload() {
        let body = bounded("could not run `a; b`");
        let encoded = SystemBus::encode_notification(&build_notification("Launcher", &body))
            .expect("error notification encodes as GVariant");

        assert!(encoded.is("(susssasa{sv}i)"));
        assert_eq!(
            encoded
                .child(0)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("Rhyven")
        );
        assert_eq!(encoded.child(1).and_then(|value| value.as_u32()), Some(0));
        assert_eq!(
            encoded
                .child(2)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("dialog-error")
        );
        assert_eq!(
            encoded
                .child(3)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("Launcher")
        );
        assert_eq!(
            encoded
                .child(4)
                .and_then(|value| value.as_string())
                .as_deref(),
            Some("could not run `a; b`")
        );
        assert_eq!(encoded.child(5).map(|actions| actions.count()), Some(0));
        let hints = encoded.child(6).expect("hints dictionary");
        assert_eq!(
            hints.lookup("urgency").and_then(|value| value.as_u8()),
            Some(CRITICAL_URGENCY)
        );
        assert_eq!(
            hints.lookup("transient").and_then(|value| value.as_bool()),
            Some(true)
        );
        assert_eq!(encoded.child(7).and_then(|value| value.as_i32()), Some(-1));
    }
}
