use super::markup::BodyLink;
use crate::platform::icon::IconPixels;
use std::num::NonZeroU32;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct NotificationId(NonZeroU32);

impl NotificationId {
    pub(crate) const fn new(value: u32) -> Option<Self> {
        match NonZeroU32::new(value) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    pub(crate) const fn get(self) -> u32 {
        self.0.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LifecycleGeneration(u64);

impl LifecycleGeneration {
    pub(super) const fn new(value: u64) -> Self {
        Self(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LifecycleToken {
    pub(crate) id: NotificationId,
    pub(crate) generation: LifecycleGeneration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Urgency {
    Low,
    Normal,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseReason {
    Expired,
    Dismissed,
    Requested,
    /// Internal eviction has no sender-defined close reason.
    Undefined,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotificationAction {
    pub(crate) key: String,
    pub(crate) label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Timeout {
    SenderDefault,
    /// Zero is persistent; a positive value is the sender's requested lifetime.
    Explicit(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotificationRequest {
    pub(crate) replaces_id: Option<NotificationId>,
    pub(crate) app_name: String,
    /// The themeable icon name the sender supplied, if any.
    pub(crate) app_icon: String,
    /// The sender's desktop-entry basename, which identifies its application icon.
    pub(crate) desktop_entry: String,
    pub(crate) summary: String,
    pub(crate) body: String,
    pub(crate) actions: Vec<NotificationAction>,
    pub(crate) urgency: Urgency,
    pub(crate) timeout: Timeout,
    /// Hyperlinks resolved against the sanitized body, as byte ranges into it.
    pub(crate) body_links: Vec<BodyLink>,
    /// The sender keeps this record alive across its own action invocations.
    pub(crate) resident: bool,
    /// The sender considers this record not worth retaining.
    pub(crate) transient: bool,
    /// A picture the sender attached, already bounded and in the renderer's byte order.
    ///
    /// Distinct from the icon: an icon names an application, and this names whatever the
    /// notification is about — usually a person. It is why a message from one contact should not
    /// look like a message from another.
    pub(crate) image: Option<IconPixels>,
    /// A file on this machine the notification is about, when the sender named one.
    ///
    /// Kept because it outlives the sender. A screenshot tool announces a capture and exits; its
    /// actions die with it, but the file it wrote is still there — and "open it" is the one thing
    /// a person wants from that notification an hour later.
    pub(crate) file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotificationRecord {
    pub(crate) lifecycle: LifecycleToken,
    pub(crate) app_name: String,
    pub(crate) app_icon: String,
    pub(crate) desktop_entry: String,
    pub(crate) summary: String,
    pub(crate) body: String,
    pub(crate) actions: Vec<NotificationAction>,
    pub(crate) urgency: Urgency,
    pub(crate) body_links: Vec<BodyLink>,
    pub(crate) resident: bool,
    /// Monotonic elapsed time, used for expiry. It is immune to clock changes and meaningless
    /// across a restart, which is exactly why it cannot also drive the displayed age.
    pub(crate) received_at: Duration,
    /// Wall-clock seconds since the epoch, used only to display how old a record is.
    pub(crate) received_unix: u64,
    pub(crate) timeout: Option<Duration>,
    pub(crate) deadline: Option<Duration>,
    /// The time left on `deadline` when its toast was last hovered, if it currently is. `None`
    /// deadline already means "does not expire right now"; this is the one extra fact needed to
    /// tell "paused" apart from "persistent" so a resume restores the remaining time rather than
    /// the full timeout.
    pub(crate) paused_remaining: Option<Duration>,
    pub(crate) image: Option<IconPixels>,
    /// A file on this machine the notification is about, when the sender named one.
    ///
    /// Kept because it outlives the sender. A screenshot tool announces a capture and exits; its
    /// actions die with it, but the file it wrote is still there — and "open it" is the one thing
    /// a person wants from that notification an hour later.
    pub(crate) file: Option<String>,
}

impl NotificationRecord {
    /// How much of this record's countdown is left, from one at arrival to zero at expiry, or
    /// nothing when there is no countdown to show.
    ///
    /// Computed from the deadline at the moment of asking, never accumulated per frame, so
    /// sparse frames report the same fraction dense ones would. A paused record reads its frozen
    /// remainder instead, which is what holds a hovered toast's bar still — and what lets a
    /// resume continue from exactly where the bar stopped, because the deadline it restores is
    /// built from the same remainder. A persistent record counts nothing, except a critical one:
    /// the message that never leaves on its own wears a full static bar as an accent.
    pub(crate) fn expiry_fraction(&self, now: Duration) -> Option<f32> {
        let Some(total) = self.timeout.filter(|total| !total.is_zero()) else {
            return (self.urgency == Urgency::Critical).then_some(1.0);
        };
        let remaining = match (self.paused_remaining, self.deadline) {
            (Some(remaining), _) => remaining,
            (None, Some(deadline)) => deadline.saturating_sub(now),
            // A timed record with neither is not expiring right now, so there is nothing to
            // count down — drawing a bar from a clock nobody is running would be a guess.
            (None, None) => return None,
        };
        Some((remaining.as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0))
    }
}

/// Snapshot retained for the notification center independently of active delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HistoryRecord {
    pub(crate) id: NotificationId,
    pub(crate) app_name: String,
    pub(crate) app_icon: String,
    pub(crate) desktop_entry: String,
    pub(crate) summary: String,
    pub(crate) body: String,
    pub(crate) actions: Vec<NotificationAction>,
    /// Not persisted: the durable format has no link section yet, so restored records keep
    /// their text and lose their targets rather than storing a half-trusted range.
    pub(crate) body_links: Vec<BodyLink>,
    pub(crate) urgency: Urgency,
    pub(crate) unread: bool,
    /// Wall-clock seconds since the epoch. Survives a restart, unlike monotonic elapsed time.
    pub(crate) received_unix: u64,
    /// Persisted beside the history rather than inside it — the history is a text file a person
    /// can read, and a bitmap per record would turn it into a picture archive. A record whose
    /// sidecar is missing or unreadable shows its application's icon instead.
    pub(crate) image: Option<IconPixels>,
    /// A file on this machine the notification is about, when the sender named one.
    ///
    /// Kept because it outlives the sender. A screenshot tool announces a capture and exits; its
    /// actions die with it, but the file it wrote is still there — and "open it" is the one thing
    /// a person wants from that notification an hour later.
    pub(crate) file: Option<String>,
}

/// The one thing this shell will do with a file a notification named.
///
/// A closed set, and both of them open something rather than change it. Nothing here deletes,
/// moves, or writes: a button on a notification is pressed by people who are not reading it
/// carefully, and the worst outcome of a mis-press has to be a window they did not want.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileAction {
    Open,
    ShowInFolder,
}

impl FileAction {
    /// Every one of them, in the order a card offers them.
    pub(crate) const ALL: [Self; 2] = [Self::Open, Self::ShowInFolder];

    /// The key this action is carried under.
    ///
    /// Namespaced so it cannot collide with a sender's own. A sender that names an action `open`
    /// means its own `open`, and answering that by opening a file this shell chose would be
    /// doing something nobody asked for.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Open => "wayface.file.open",
            Self::ShowInFolder => "wayface.file.folder",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::ShowInFolder => "Show in Files",
        }
    }

    pub(crate) fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.key() == key)
    }
}

/// Whether a path is one this shell will offer to open.
///
/// Absolute, and nothing else. A relative path resolves against a working directory nothing here
/// controls; anything carrying a scheme is a URL rather than a file. Handing either to an opener
/// is asking it to reach somewhere the notification did not name.
pub(crate) fn openable_path(path: &str) -> bool {
    let path = path.trim();
    path.starts_with('/') && !path.contains("://") && !path.contains('\u{0}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_absolute_local_path_is_ever_offered() {
        // What this becomes is a button that hands the value to an opener. A relative path
        // resolves against a working directory nothing here controls, and anything carrying a
        // scheme is a URL rather than a file — either one reaches somewhere the notification
        // did not name.
        assert!(openable_path("/home/someone/Pictures/capture.png"));
        assert!(openable_path("/tmp/a file; with $(characters).png"));

        assert!(!openable_path("captures/one.png"));
        assert!(!openable_path("~/one.png"));
        assert!(!openable_path(""));
        assert!(!openable_path("file:///etc/passwd"));
        assert!(!openable_path("https://example.invalid/x"));
        assert!(!openable_path("/tmp/ok.png\u{0}/../../etc/passwd"));
    }

    #[test]
    fn a_file_action_cannot_be_mistaken_for_a_senders_own() {
        // A sender that names an action `open` means its own `open`. Answering that by opening a
        // file this shell chose would be doing something nobody asked for.
        for action in FileAction::ALL {
            assert_eq!(FileAction::parse(action.key()), Some(action));
            assert!(action.key().starts_with("wayface."));
            assert!(!action.label().is_empty());
        }
        assert_eq!(FileAction::parse("open"), None);
        assert_eq!(FileAction::parse("folder"), None);
        assert_eq!(FileAction::parse(""), None);
        // And the two are distinct in both what they are stored as and what they say.
        assert_ne!(FileAction::Open.key(), FileAction::ShowInFolder.key());
        assert_ne!(FileAction::Open.label(), FileAction::ShowInFolder.label());
    }
}
