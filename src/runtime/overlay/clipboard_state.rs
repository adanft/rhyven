use std::ffi::CStr;
use std::sync::Arc;

pub(super) const CLIPBOARD_LIMIT: usize = 1_048_576;
/// For what is not text to be typed: the names of every file in a very full folder.
pub(super) const CONTENT_LIMIT: usize = 16 * 1_048_576;
/// Real ones offer a dozen or so. Past this it is not an application being thorough.
const MAX_OFFERED_FORMATS: usize = 64;
const MAX_FORMAT_LENGTH: usize = 128;
const MAX_RETIRED_CLIPBOARD_SOURCES: usize = 8;
const MAX_CLIPBOARD_WRITES: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum ClipboardSerialTransition {
    Authorized(u32),
    FocusLost,
    CapabilityLost,
    SeatLost,
    ManagerRemoved,
}

/// Pure clipboard policy retained independently of Wayland proxy ownership.
pub(super) struct ClipboardState {
    selection_serial: Option<u32>,
}

impl ClipboardState {
    pub(super) const fn new() -> Self {
        Self {
            selection_serial: None,
        }
    }

    pub(super) const fn selection_serial(&self) -> Option<u32> {
        self.selection_serial
    }

    pub(super) fn transition_serial(&mut self, transition: ClipboardSerialTransition) {
        self.selection_serial = transition_selection_serial(self.selection_serial, transition);
    }
}

pub(super) const fn transition_selection_serial(
    current: Option<u32>,
    transition: ClipboardSerialTransition,
) -> Option<u32> {
    match transition {
        ClipboardSerialTransition::Authorized(serial) if serial != 0 => Some(serial),
        ClipboardSerialTransition::Authorized(_) => current,
        ClipboardSerialTransition::FocusLost
        | ClipboardSerialTransition::CapabilityLost
        | ClipboardSerialTransition::SeatLost
        | ClipboardSerialTransition::ManagerRemoved => None,
    }
}

pub(super) fn bounded_clipboard_text(text: &str) -> Option<Vec<u8>> {
    let end = text.floor_char_boundary(text.len().min(CLIPBOARD_LIMIT));
    (end != 0).then(|| text.as_bytes()[..end].to_vec())
}

/// What is put on the clipboard, in every form it can be asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ClipboardContent(Vec<(&'static CStr, Arc<[u8]>)>);

impl ClipboardContent {
    pub(crate) fn with(mut self, format: &'static CStr, bytes: impl Into<Arc<[u8]>>) -> Self {
        self.0.push((format, bytes.into()));
        self
    }

    /// The same text under both of the names text goes by.
    pub(crate) fn with_text(self, text: impl Into<Arc<[u8]>>) -> Self {
        let text = text.into();
        self.with(c"text/plain;charset=utf-8", Arc::clone(&text))
            .with(c"text/plain", text)
    }

    pub(super) fn formats(&self) -> impl Iterator<Item = &'static CStr> {
        self.0.iter().map(|(format, _)| *format)
    }

    pub(crate) fn get(&self, format: &CStr) -> Option<&Arc<[u8]>> {
        let entry = self.0.iter().find(|(offered, _)| *offered == format);
        entry.map(|(_, bytes)| bytes)
    }

    /// Never cut short to fit: part of a list of files is another list of files.
    pub(super) fn fits(&self) -> bool {
        !self.0.is_empty() && self.0.iter().all(|(_, bytes)| bytes.len() <= CONTENT_LIMIT)
    }
}

/// The formats another application says it can hand over.
#[derive(Debug, Default)]
pub(super) struct OfferedFormats(Vec<Box<CStr>>);

impl OfferedFormats {
    pub(super) fn add(&mut self, format: &CStr) {
        if self.0.len() < MAX_OFFERED_FORMATS && format.count_bytes() <= MAX_FORMAT_LENGTH {
            self.0.push(format.into());
        }
    }

    pub(super) fn has(&self, format: &CStr) -> bool {
        self.0.iter().any(|offered| **offered == *format)
    }
}

pub(super) const fn can_replace_clipboard_source(
    has_active_source: bool,
    retired_sources: usize,
) -> bool {
    !has_active_source || retired_sources < MAX_RETIRED_CLIPBOARD_SOURCES
}

pub(super) const fn can_start_clipboard_write(active_writes: usize) -> bool {
    active_writes < MAX_CLIPBOARD_WRITES
}

#[cfg(test)]
mod tests {
    use super::{
        CLIPBOARD_LIMIT, CONTENT_LIMIT, ClipboardContent, ClipboardSerialTransition,
        ClipboardState, MAX_FORMAT_LENGTH, MAX_OFFERED_FORMATS, OfferedFormats,
        bounded_clipboard_text, can_replace_clipboard_source, can_start_clipboard_write,
        transition_selection_serial,
    };
    use std::ffi::CString;

    #[test]
    fn content_answers_for_each_of_its_formats_and_is_whole_or_nothing() {
        let content = ClipboardContent::default()
            .with(c"text/uri-list", *b"file:///a")
            .with_text(*b"/a");
        assert_eq!(content.formats().count(), 3);
        assert_eq!(content.get(c"text/uri-list").unwrap()[..], *b"file:///a");
        assert_eq!(content.get(c"text/plain").unwrap()[..], *b"/a");
        assert!(content.get(c"image/png").is_none());
        assert!(content.fits());
        assert!(!content.with(c"x/y", vec![0; CONTENT_LIMIT + 1]).fits());
        assert!(!ClipboardContent::default().fits(), "nothing to offer");
    }

    #[test]
    fn what_another_application_offers_is_bounded() {
        let mut offered = OfferedFormats::default();
        let long = CString::new("x".repeat(MAX_FORMAT_LENGTH + 1)).unwrap();
        offered.add(&long);
        assert!(!offered.has(&long));
        for _ in 0..MAX_OFFERED_FORMATS {
            offered.add(c"text/plain");
        }
        offered.add(c"text/uri-list");
        assert!(offered.has(c"text/plain") && !offered.has(c"text/uri-list"));
    }

    #[test]
    fn selection_serial_is_discarded_for_every_lifecycle_loss() {
        for transition in [
            ClipboardSerialTransition::FocusLost,
            ClipboardSerialTransition::CapabilityLost,
            ClipboardSerialTransition::SeatLost,
            ClipboardSerialTransition::ManagerRemoved,
        ] {
            assert_eq!(transition_selection_serial(Some(17), transition), None);
        }
        assert_eq!(
            transition_selection_serial(None, ClipboardSerialTransition::Authorized(17)),
            Some(17)
        );
        assert_eq!(
            transition_selection_serial(Some(17), ClipboardSerialTransition::Authorized(0)),
            Some(17)
        );
    }

    #[test]
    fn clipboard_text_and_transfer_admission_stay_bounded() {
        let text = format!("{}é", "x".repeat(CLIPBOARD_LIMIT - 1));
        let clipped = bounded_clipboard_text(&text).expect("non-empty text is accepted");
        assert_eq!(clipped.len(), CLIPBOARD_LIMIT - 1);
        assert!(std::str::from_utf8(&clipped).is_ok());
        assert!(bounded_clipboard_text("").is_none());

        assert!(can_replace_clipboard_source(false, 8));
        assert!(can_replace_clipboard_source(true, 7));
        assert!(!can_replace_clipboard_source(true, 8));
        assert!(can_start_clipboard_write(7));
        assert!(!can_start_clipboard_write(8));
    }

    #[test]
    fn state_retains_authorization_only_until_a_lifecycle_loss() {
        let mut state = ClipboardState::new();
        state.transition_serial(ClipboardSerialTransition::Authorized(17));
        assert_eq!(state.selection_serial(), Some(17));

        state.transition_serial(ClipboardSerialTransition::FocusLost);
        assert_eq!(state.selection_serial(), None);
    }
}
