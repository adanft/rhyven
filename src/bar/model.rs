//! Value types for what a status bar displays.

/// One workspace as the bar knows it. Identity is the compositor's id, which is also the only
/// thing ever drawn — the name is kept only because it is otherwise-authoritative compositor
/// truth that costs nothing to retain, not because anything reads it today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Workspace {
    pub id: i32,
    pub name: String,
    /// The output this workspace belongs to. A workspace is only ever drawn on its own bar.
    pub output: String,
    pub focused: bool,
    /// How many windows this workspace holds. The only thing that separates "occupied" from
    /// "empty" — see [`WorkspaceState::resolve`].
    pub windows: u32,
}

/// A workspace pill's visual state, derived fresh every render rather than stored: `focused`
/// and `windows` are the only facts that matter, and keeping them as the source of truth means
/// there is never a second place for the two to drift out of sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceState {
    Active,
    Occupied,
    Empty,
}

impl WorkspaceState {
    /// Focus wins over occupancy: a workspace you are looking at reads as active even if it
    /// happens to be empty — you can switch to an empty workspace and stay there.
    pub(crate) const fn resolve(focused: bool, windows: u32) -> Self {
        if focused {
            Self::Active
        } else if windows > 0 {
            Self::Occupied
        } else {
            Self::Empty
        }
    }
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

    #[test]
    fn focus_outranks_occupancy() {
        assert_eq!(WorkspaceState::resolve(false, 0), WorkspaceState::Empty);
        assert_eq!(WorkspaceState::resolve(false, 3), WorkspaceState::Occupied);
        assert_eq!(WorkspaceState::resolve(true, 0), WorkspaceState::Active);
        // Focused and occupied at once still reports active, not occupied.
        assert_eq!(WorkspaceState::resolve(true, 3), WorkspaceState::Active);
    }
}
