//! What a session action is, and the two-step state that keeps one from happening by accident.
//!
//! Every action here ends the user's session or the machine's uptime. None of them can be undone,
//! and several destroy unsaved work — so the model has no single-press path to any of them. A
//! press selects and asks; only a second, deliberate confirmation runs anything.

/// One thing the power menu can do to the session or the machine.
///
/// Ordered by how much they cost to get wrong, gentlest first. That ordering is also the drawn
/// order, so the pointer never lands on "power off" while reaching for "lock".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionAction {
    Lock,
    Suspend,
    LogOut,
    Reboot,
    PowerOff,
}

impl SessionAction {
    /// Every action, in the order they are drawn.
    pub(crate) const ALL: [Self; 5] = [
        Self::Lock,
        Self::Suspend,
        Self::LogOut,
        Self::Reboot,
        Self::PowerOff,
    ];

    /// The literal argument vector this action runs. No shell, and nothing interpolated.
    ///
    /// Logging out goes through Hyprland's Lua dispatcher rather than the plain-text `exit` form,
    /// matching how workspace switching already has to address this machine's compositor.
    pub(crate) const fn command(self) -> &'static [&'static str] {
        match self {
            Self::Lock => &["loginctl", "lock-session"],
            Self::Suspend => &["systemctl", "suspend"],
            Self::LogOut => &["hyprctl", "dispatch", "hl.dsp.exit()"],
            Self::Reboot => &["systemctl", "reboot"],
            Self::PowerOff => &["systemctl", "poweroff"],
        }
    }

    /// Whether this action destroys work that has not been saved.
    ///
    /// Locking and suspending both leave everything running and are recoverable by typing a
    /// password. The other three end processes, which is the difference the confirmation step
    /// exists to protect — and which the prompt says out loud.
    pub(crate) const fn discards_work(self) -> bool {
        match self {
            Self::Lock | Self::Suspend => false,
            Self::LogOut | Self::Reboot | Self::PowerOff => true,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Lock => "Lock",
            Self::Suspend => "Suspend",
            Self::LogOut => "Log out",
            Self::Reboot => "Restart",
            Self::PowerOff => "Power off",
        }
    }
}

/// Which step the menu is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Picking an action. Nothing has happened yet.
    Choosing,
    /// One action has been picked and is waiting to be confirmed or abandoned.
    Confirming(SessionAction),
}

/// Which button a confirmation prompt has focus on.
///
/// Cancel is the default, and deliberately so: a confirmation whose highlighted answer is "yes"
/// turns the second press into the same reflex as the first, which defeats the point of asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmChoice {
    Cancel,
    Proceed,
}

/// The whole menu's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PowerMenuModel {
    pub step: Step,
    /// Which action the keyboard is on while choosing.
    pub selected: usize,
    pub confirm_choice: ConfirmChoice,
    /// Which action the pointer sits over, if any.
    pub hovered: Option<usize>,
    pub hovered_confirm: Option<ConfirmChoice>,
}

impl Default for PowerMenuModel {
    fn default() -> Self {
        Self {
            step: Step::Choosing,
            selected: 0,
            confirm_choice: ConfirmChoice::Cancel,
            hovered: None,
            hovered_confirm: None,
        }
    }
}

impl PowerMenuModel {
    pub(crate) fn selected_action(&self) -> SessionAction {
        SessionAction::ALL[self.selected.min(SessionAction::ALL.len() - 1)]
    }

    /// Moves the keyboard selection, clamping at both ends.
    ///
    /// Clamped rather than wrapping. The list is short and ordered by severity, so wrapping from
    /// "lock" straight onto "power off" would put the most destructive action one key press from
    /// the least — exactly the adjacency the ordering exists to avoid.
    pub(crate) fn move_selection(&mut self, delta: i32) -> bool {
        let last = SessionAction::ALL.len() - 1;
        let next = (self.selected as i32 + delta).clamp(0, last as i32) as usize;
        if next == self.selected {
            return false;
        }
        self.selected = next;
        true
    }

    /// Moves between the two confirmation buttons.
    pub(crate) fn move_confirm(&mut self, delta: i32) -> bool {
        let next = match (self.confirm_choice, delta) {
            (ConfirmChoice::Cancel, d) if d > 0 => ConfirmChoice::Proceed,
            (ConfirmChoice::Proceed, d) if d < 0 => ConfirmChoice::Cancel,
            (current, _) => current,
        };
        if next == self.confirm_choice {
            return false;
        }
        self.confirm_choice = next;
        true
    }

    /// Asks about an action. Always lands on Cancel, whatever the previous prompt ended on.
    pub(crate) fn ask(&mut self, action: SessionAction) {
        self.step = Step::Confirming(action);
        self.confirm_choice = ConfirmChoice::Cancel;
        self.hovered_confirm = None;
    }

    /// Abandons a confirmation and returns to the list, leaving the selection where it was.
    pub(crate) fn abandon(&mut self) -> bool {
        if matches!(self.step, Step::Choosing) {
            return false;
        }
        self.step = Step::Choosing;
        self.hovered_confirm = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_ordered_gentlest_first() {
        // The order is also the drawn order, so the pointer never lands on "power off" while
        // reaching for "lock".
        assert_eq!(SessionAction::ALL[0], SessionAction::Lock);
        assert_eq!(SessionAction::ALL[4], SessionAction::PowerOff);
        // Everything that discards work sits after everything that does not.
        let first_destructive = SessionAction::ALL
            .iter()
            .position(|action| action.discards_work())
            .expect("some actions discard work");
        assert!(
            SessionAction::ALL[first_destructive..]
                .iter()
                .all(|action| action.discards_work())
        );
    }

    #[test]
    fn recoverable_actions_are_not_treated_as_destructive() {
        // Both leave every process running and are undone by typing a password.
        assert!(!SessionAction::Lock.discards_work());
        assert!(!SessionAction::Suspend.discards_work());
        assert!(SessionAction::LogOut.discards_work());
        assert!(SessionAction::Reboot.discards_work());
        assert!(SessionAction::PowerOff.discards_work());
    }

    #[test]
    fn every_command_is_a_literal_argument_vector() {
        for action in SessionAction::ALL {
            let command = action.command();
            assert!(!command.is_empty());
            // No shell metacharacters anywhere: these are executed directly, and nothing here is
            // built from input, so there is nothing to quote and nothing that should need it.
            for argument in command {
                assert!(!argument.contains(';'));
                assert!(!argument.contains('|'));
                assert!(!argument.contains('&'));
                assert!(!argument.contains('$'));
            }
        }
    }

    #[test]
    fn selection_clamps_rather_than_wrapping() {
        let mut model = PowerMenuModel::default();

        assert!(!model.move_selection(-1));
        assert_eq!(model.selected_action(), SessionAction::Lock);

        // Wrapping would put the most destructive action one key press from the least.
        for _ in 0..10 {
            model.move_selection(1);
        }
        assert_eq!(model.selected_action(), SessionAction::PowerOff);
        assert!(!model.move_selection(1));
    }

    #[test]
    fn a_prompt_always_opens_on_cancel() {
        let mut model = PowerMenuModel::default();
        model.ask(SessionAction::PowerOff);
        model.move_confirm(1);
        assert_eq!(model.confirm_choice, ConfirmChoice::Proceed);

        // A second prompt must not inherit the first one's answer: a highlighted "yes" turns the
        // confirmation into the same reflex as the press that opened it.
        model.abandon();
        model.ask(SessionAction::Reboot);

        assert_eq!(model.confirm_choice, ConfirmChoice::Cancel);
    }

    #[test]
    fn abandoning_returns_to_the_list_without_losing_the_place() {
        let mut model = PowerMenuModel::default();
        model.move_selection(3);
        model.ask(SessionAction::Reboot);

        assert!(model.abandon());
        assert_eq!(model.step, Step::Choosing);
        assert_eq!(model.selected_action(), SessionAction::Reboot);
        // Abandoning again is a no-op rather than an error.
        assert!(!model.abandon());
    }

    #[test]
    fn confirmation_moves_between_exactly_two_buttons() {
        let mut model = PowerMenuModel::default();
        model.ask(SessionAction::PowerOff);

        assert!(!model.move_confirm(-1));
        assert!(model.move_confirm(1));
        assert_eq!(model.confirm_choice, ConfirmChoice::Proceed);
        assert!(!model.move_confirm(1));
        assert!(model.move_confirm(-1));
        assert_eq!(model.confirm_choice, ConfirmChoice::Cancel);
    }
}
