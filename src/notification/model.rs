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
    /// A theme event name the sender asked for. It is never a path.
    pub(crate) sound_name: Option<String>,
    /// The sender asked for silence.
    pub(crate) suppress_sound: bool,
    /// A picture the sender attached, already bounded and in the renderer's byte order.
    ///
    /// Distinct from the icon: an icon names an application, and this names whatever the
    /// notification is about — usually a person. It is why a message from one contact should not
    /// look like a message from another.
    pub(crate) image: Option<IconPixels>,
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
    /// Not persisted, for the same reason the links are not: the durable format has no room for
    /// bitmaps, and writing one per record would turn a text file into a picture archive. A
    /// restored record shows its application's icon, which is what it showed before this existed.
    pub(crate) image: Option<IconPixels>,
}
