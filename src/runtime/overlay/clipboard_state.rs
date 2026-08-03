pub(super) const CLIPBOARD_LIMIT: usize = 1_048_576;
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
        CLIPBOARD_LIMIT, ClipboardSerialTransition, ClipboardState, bounded_clipboard_text,
        can_replace_clipboard_source, can_start_clipboard_write, transition_selection_serial,
    };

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
