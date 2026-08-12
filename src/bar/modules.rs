//! Per-module presentation policy: what each bar module's glyph is, how its reading is
//! formatted, and at what point that reading stops being ordinary.
//!
//! This is the one place a domain fact becomes something drawable. [`super::layout`] places
//! modules without knowing what any of them mean, and [`super::model`] holds only the value types
//! the two exchange — so a threshold or a glyph choice has exactly one home, here.
//!
//! Every function is pure and takes its reading as an argument. Nothing in this module reads a
//! clock, a socket, or a file.

use super::model::{IndicatorState, ModuleContent, ModuleId, ModuleTint};

/// A bell. The notification indicator has kept this glyph since the bar first existed.
const GLYPH_NOTIFICATIONS: &str = "\u{f0f3}";
/// A calendar page.
const GLYPH_DATE: &str = "\u{f073}";

/// The calendar date, already formatted by the caller's clock.
///
/// Takes the rendered string rather than a timestamp: this module owns how a date *looks* in the
/// bar, and [`crate::platform::local_time`] owns what the date *is*. Neither needs the other's
/// job, and keeping the split means no timezone logic reaches presentation code.
pub(crate) fn date(formatted: &str) -> ModuleContent {
    ModuleContent::valued(ModuleId::Date, GLYPH_DATE, formatted, ModuleTint::Normal)
}

/// The notification indicator.
///
/// Do-not-disturb reads as danger rather than muted: it is a state the user chose and needs to
/// see, not an absence. Only unread carries the badge — do-not-disturb is already distinct by
/// color, and idle has nothing to announce.
pub(crate) fn notifications(state: IndicatorState) -> ModuleContent {
    let tint = match state {
        IndicatorState::Idle => ModuleTint::Muted,
        IndicatorState::Unread => ModuleTint::Accent,
        IndicatorState::DoNotDisturb => ModuleTint::Danger,
    };
    ModuleContent::glyph(ModuleId::Notifications, GLYPH_NOTIFICATIONS, tint)
        .with_badge(state == IndicatorState::Unread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unread_notifications_carry_a_badge() {
        assert!(!notifications(IndicatorState::Idle).badge);
        assert!(notifications(IndicatorState::Unread).badge);
        // Do-not-disturb is loud enough by color; a badge on top would say nothing new.
        assert!(!notifications(IndicatorState::DoNotDisturb).badge);
    }

    #[test]
    fn the_indicator_tints_by_state() {
        assert_eq!(notifications(IndicatorState::Idle).tint, ModuleTint::Muted);
        assert_eq!(
            notifications(IndicatorState::Unread).tint,
            ModuleTint::Accent
        );
        assert_eq!(
            notifications(IndicatorState::DoNotDisturb).tint,
            ModuleTint::Danger
        );
    }
}
