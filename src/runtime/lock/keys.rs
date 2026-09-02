//! What a key press means to the lock screen.
//!
//! Kept apart from the session so the mapping can be read and tested without a compositor. The
//! whole of it is a narrowing: the shell's editor vocabulary is rich — words, selections,
//! clipboard — and a password field understands almost none of it. Everything unnamed here is
//! dropped rather than guessed at, because a field that answered Ctrl+A would be answering
//! something the person cannot see the result of.

use crate::features::lockscreen::model::Event;
use crate::platform::xkb::{KeyAction, KeyInput};

/// Every event one press becomes, in order: none for a press the lock screen has no use for,
/// one for a key that acts, and one per character for a key that types — a completed Compose
/// sequence can arrive as more than one.
pub(super) fn events_for(input: &KeyInput) -> Vec<Event> {
    match input {
        KeyInput::Action(KeyAction::Backspace { .. }) => vec![Event::Backspace],
        KeyInput::Action(KeyAction::Activate) => vec![Event::Submit],
        KeyInput::Action(KeyAction::Dismiss) => vec![Event::Escape],
        // Every other action moves a caret, extends a selection or works a clipboard, in a field
        // that shows none of the three.
        KeyInput::Action(_) => Vec::new(),
        // A control character is what a key with no printable meaning produces; typed, it would
        // be counted by the mask without being anything a person could see or erase deliberately.
        KeyInput::Text(text) | KeyInput::ComposedText(text) => text
            .chars()
            .filter(|character| !character.is_control())
            .map(Event::Text)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::events_for;
    use crate::features::lockscreen::model::Event;
    use crate::platform::xkb::{KeyAction, KeyInput};

    #[test]
    fn the_four_presses_a_password_field_answers_to() {
        assert_eq!(
            events_for(&KeyInput::Action(KeyAction::Backspace { by_word: false })),
            vec![Event::Backspace]
        );
        // By word or not: there are no words behind a mask, so both erase one character.
        assert_eq!(
            events_for(&KeyInput::Action(KeyAction::Backspace { by_word: true })),
            vec![Event::Backspace]
        );
        assert_eq!(
            events_for(&KeyInput::Action(KeyAction::Activate)),
            vec![Event::Submit]
        );
        assert_eq!(
            events_for(&KeyInput::Action(KeyAction::Dismiss)),
            vec![Event::Escape]
        );
        assert_eq!(
            events_for(&KeyInput::Text("a".into())),
            vec![Event::Text('a')]
        );
    }

    #[test]
    fn movement_and_clipboard_presses_are_dropped() {
        for action in [
            KeyAction::Tab,
            KeyAction::Backtab,
            KeyAction::Delete { by_word: false },
            KeyAction::Left {
                extend: false,
                by_word: false,
            },
            KeyAction::Right {
                extend: true,
                by_word: true,
            },
            KeyAction::Up,
            KeyAction::Down,
            KeyAction::Home { extend: false },
            KeyAction::End { extend: false },
            KeyAction::SelectAll,
            KeyAction::Copy,
            KeyAction::Cut,
            KeyAction::Paste,
        ] {
            assert!(
                events_for(&KeyInput::Action(action)).is_empty(),
                "{action:?}"
            );
        }
    }

    #[test]
    fn a_control_character_types_nothing() {
        assert!(events_for(&KeyInput::Text("\u{1}".into())).is_empty());
    }

    #[test]
    fn a_composed_sequence_types_every_character_it_produced() {
        assert_eq!(
            events_for(&KeyInput::ComposedText("ñ".into())),
            vec![Event::Text('ñ')]
        );
        assert_eq!(
            events_for(&KeyInput::Text("ab".into())),
            vec![Event::Text('a'), Event::Text('b')]
        );
    }
}
