//! Value types for what a status bar displays.

/// One workspace as the bar knows it. Identity is the compositor's id; the name is only ever
/// shown, never matched on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Workspace {
    pub id: i32,
    pub name: String,
    /// The output this workspace belongs to. A workspace is only ever drawn on its own bar.
    pub output: String,
    pub focused: bool,
}

/// What the notification indicator is telling the user.
///
/// The states answer questions that would otherwise require opening the center, which is why
/// there are exactly three and no count: a number invites reading it precisely, and precision
/// here has no use the center does not serve better.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndicatorState {
    Idle,
    Unread,
    DoNotDisturb,
}

impl IndicatorState {
    /// Do-not-disturb wins over unread: a user who silenced notifications needs to see that
    /// first, and unread history is still one click away.
    pub(crate) const fn resolve(dnd_enabled: bool, unread: bool) -> Self {
        if dnd_enabled {
            Self::DoNotDisturb
        } else if unread {
            Self::Unread
        } else {
            Self::Idle
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn do_not_disturb_outranks_unread() {
        assert_eq!(IndicatorState::resolve(false, false), IndicatorState::Idle);
        assert_eq!(IndicatorState::resolve(false, true), IndicatorState::Unread);
        assert_eq!(
            IndicatorState::resolve(true, false),
            IndicatorState::DoNotDisturb
        );
        // Silenced and unread at once still reports silenced.
        assert_eq!(
            IndicatorState::resolve(true, true),
            IndicatorState::DoNotDisturb
        );
    }
}
