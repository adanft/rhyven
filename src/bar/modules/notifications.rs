//! The bell: whether the center holds anything, and whether arrivals are silenced.
use super::super::model::{IndicatorState, ModuleContent, ModuleId, ModuleTint};

/// A bell.
const GLYPH_NOTIFICATIONS: &str = "\u{f009a}";
/// The bell with a line through it: do-not-disturb wears its own mark, not just a tint.
const GLYPH_NOTIFICATIONS_DND: &str = "\u{f009b}";
/// The notification indicator.
///
/// The badge answers "is there anything in the center" — held history, not unread — and it
/// stays under do-not-disturb, because silencing arrivals does not erase what already arrived.
/// Do-not-disturb dims the bell and crosses it out: a state the user chose reads as quiet, not
/// as an alarm.
pub(crate) fn notifications(state: IndicatorState) -> ModuleContent {
    let (glyph, tint, badge) = match state {
        IndicatorState::Empty => (GLYPH_NOTIFICATIONS, ModuleTint::Muted, false),
        IndicatorState::Holding => (GLYPH_NOTIFICATIONS, ModuleTint::Normal, true),
        IndicatorState::Silenced { holding } => {
            (GLYPH_NOTIFICATIONS_DND, ModuleTint::Muted, holding)
        }
    };
    ModuleContent::glyph(ModuleId::Notifications, glyph, tint).with_badge(badge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unread_notifications_carry_a_badge() {
        assert!(!notifications(IndicatorState::Empty).badge);
        assert!(notifications(IndicatorState::Holding).badge);
        // Do-not-disturb is loud enough by color; a badge on top would say nothing new.
        assert!(!notifications(IndicatorState::Silenced { holding: false }).badge);
    }

    #[test]
    fn the_bell_answers_what_the_center_holds() {
        // Empty rests dim; holding wears ordinary ink and the badge.
        assert_eq!(notifications(IndicatorState::Empty).tint, ModuleTint::Muted);
        assert!(!notifications(IndicatorState::Empty).badge);
        assert_eq!(
            notifications(IndicatorState::Holding).tint,
            ModuleTint::Normal
        );
        assert!(notifications(IndicatorState::Holding).badge);
        // Silencing dims the bell and swaps its mark, but held history keeps its badge:
        // silencing arrivals does not erase what already arrived.
        let silenced_holding = notifications(IndicatorState::Silenced { holding: true });
        assert_eq!(silenced_holding.tint, ModuleTint::Muted);
        assert_eq!(silenced_holding.glyph, GLYPH_NOTIFICATIONS_DND);
        assert!(silenced_holding.badge);
        assert!(!notifications(IndicatorState::Silenced { holding: false }).badge);
    }
}
