//! The power menu as an overlay feature: input, confirmation, and the one spawn that ends it.

use super::model::{ConfirmChoice, PowerMenuModel, SessionAction, Step};
use super::scene::{self, Layout};
use crate::platform::preferences;
use crate::platform::process::{self, DirectCommand};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayBackgroundStart, OverlayEffect, OverlayFeature, OverlayScene, OverlaySession,
    PointerButton, PointerCursor, SessionInputEvent,
};
use crate::shared::ui::Rect;
use crate::theme::Theme;
use std::ffi::OsStr;
use std::io;
use std::process::ExitStatus;
use std::time::{Duration, Instant};

const ACTION_TIMEOUT: Duration = Duration::from_secs(10);

trait TrackedAction {
    fn program(&self) -> &OsStr;
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
    fn terminate_and_handoff(self: Box<Self>);
}

impl TrackedAction for process::RunningProcess {
    fn program(&self) -> &OsStr {
        self.program()
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.try_wait()
    }

    fn terminate_and_handoff(self: Box<Self>) {
        process::RunningProcess::terminate_and_handoff(*self);
    }
}

struct RunningAction {
    process: Box<dyn TrackedAction>,
    deadline: Instant,
}

pub(crate) struct PowerMenuFeature {
    model: PowerMenuModel,
    /// Resolved once, when the overlay starts.
    ///
    /// An overlay is a short-lived process: it opens, is looked at, and exits. Re-reading the
    /// stored choice per frame would let the appearance change halfway through a confirmation,
    /// which is the one moment nothing on screen should move.
    theme: Theme,
    width: i32,
    height: i32,
    pending_command: Option<DirectCommand>,
    unmap_requested: bool,
    running_command: Option<RunningAction>,
}

impl Default for PowerMenuFeature {
    fn default() -> Self {
        Self {
            model: PowerMenuModel::default(),
            theme: preferences::current_theme(),
            width: 0,
            height: 0,
            pending_command: None,
            unmap_requested: false,
            running_command: None,
        }
    }
}

impl PowerMenuFeature {
    fn layout(&self) -> Layout {
        Layout::centered(self.width, self.height)
    }

    /// Stages one action so the session can unmap before starting it.
    fn perform(&mut self, action: SessionAction) -> OverlayEffect {
        let Some(command) = build(action) else {
            crate::platform::error_notification::notify(
                "Power menu",
                "unable to build the requested session action",
            );
            return OverlayEffect::Dismiss;
        };
        self.pending_command = Some(command);
        OverlayEffect::None
    }

    fn launch_pending_at_with(
        &mut self,
        now: Instant,
        launch: impl FnOnce(DirectCommand) -> Result<Box<dyn TrackedAction>, process::ProcessError>,
        report: impl FnOnce(&str),
    ) -> OverlayEffect {
        let Some(command) = self.pending_command.take() else {
            return OverlayEffect::None;
        };
        self.unmap_requested = false;
        match launch(command) {
            Ok(process) => {
                self.running_command = Some(RunningAction {
                    process,
                    deadline: now + ACTION_TIMEOUT,
                });
                OverlayEffect::None
            }
            Err(error) => {
                report(&error.to_string());
                OverlayEffect::Dismiss
            }
        }
    }

    fn poll_command_at_with(&mut self, now: Instant, report: impl FnOnce(&str)) -> OverlayEffect {
        let Some(action) = self.running_command.as_ref() else {
            return OverlayEffect::None;
        };
        if now >= action.deadline {
            let program = self
                .handoff_running()
                .map(|program| program.to_string_lossy().into_owned())
                .unwrap_or_else(|| "session action".into());
            report(&format!("{program} timed out"));
            return OverlayEffect::Dismiss;
        }
        let Some(action) = self.running_command.as_mut() else {
            return OverlayEffect::None;
        };
        let program = action.process.program().to_owned();
        match action.process.try_wait() {
            Ok(None) => OverlayEffect::None,
            Ok(Some(status)) => {
                self.running_command = None;
                self.clear_pending_action();
                finish_command(&program, Ok(status), report)
            }
            Err(error) => {
                self.handoff_running();
                finish_command(&program, Err(error), report)
            }
        }
    }

    fn clear_pending_action(&mut self) {
        self.pending_command = None;
        self.unmap_requested = false;
    }

    fn handoff_running(&mut self) -> Option<std::ffi::OsString> {
        let action = self.running_command.take();
        self.clear_pending_action();
        let action = action?;
        let program = action.process.program().to_owned();
        action.process.terminate_and_handoff();
        Some(program)
    }

    fn cancel_action(&mut self) {
        self.handoff_running();
    }

    fn on_key(&mut self, input: KeyInput) -> OverlayEffect {
        let action = match input {
            KeyInput::Action(action) => action,
            KeyInput::Text(text) | KeyInput::ComposedText(text) if text == " " => {
                KeyAction::Activate
            }
            // The menu has no text entry, so other typed characters are not for it.
            KeyInput::Text(_) | KeyInput::ComposedText(_) => return OverlayEffect::None,
        };
        match (self.model.step, action) {
            // Escape backs out one step at a time: out of a confirmation first, and only then out
            // of the menu. Collapsing both into one press would make the key that means "I did
            // not mean that" also close the thing you were still using.
            (Step::Confirming(_), KeyAction::Dismiss) => {
                self.model.abandon();
                OverlayEffect::Redraw
            }
            (Step::Choosing, KeyAction::Dismiss) => OverlayEffect::Dismiss,

            (Step::Choosing, KeyAction::Left { .. } | KeyAction::Backtab) => {
                redraw_if(self.model.move_selection(-1))
            }
            (Step::Choosing, KeyAction::Right { .. } | KeyAction::Tab) => {
                redraw_if(self.model.move_selection(1))
            }
            (Step::Choosing, KeyAction::Up) => {
                let step = self.layout().vertical_step();
                redraw_if(self.model.selected >= step && self.model.move_selection(-(step as i32)))
            }
            (Step::Choosing, KeyAction::Down) => {
                let step = self.layout().vertical_step();
                redraw_if(
                    self.model.selected + step < SessionAction::ALL.len()
                        && self.model.move_selection(step as i32),
                )
            }
            (Step::Choosing, KeyAction::Activate) => {
                self.model.ask(self.model.selected_action());
                OverlayEffect::Redraw
            }

            (Step::Confirming(_), KeyAction::Left { .. } | KeyAction::Backtab) => {
                redraw_if(self.model.move_confirm(-1))
            }
            (Step::Confirming(_), KeyAction::Right { .. } | KeyAction::Tab) => {
                redraw_if(self.model.move_confirm(1))
            }
            (Step::Confirming(_), KeyAction::Up) => redraw_if(self.model.move_confirm(-1)),
            (Step::Confirming(_), KeyAction::Down) => redraw_if(self.model.move_confirm(1)),
            (Step::Confirming(pending), KeyAction::Activate) => match self.model.confirm_choice {
                ConfirmChoice::Proceed => self.perform(pending),
                ConfirmChoice::Cancel => {
                    self.model.abandon();
                    OverlayEffect::Redraw
                }
            },
            _ => OverlayEffect::None,
        }
    }

    fn on_pointer_moved(&mut self, x: i32, y: i32) -> OverlayEffect {
        let layout = self.layout();
        let (x, y) = (x as f32, y as f32);
        match self.model.step {
            Step::Choosing => {
                let hovered = layout.tile_at(x, y);
                redraw_if(std::mem::replace(&mut self.model.hovered, hovered) != hovered)
            }
            Step::Confirming(_) => {
                let hovered = layout.confirm_button_at(x, y);
                redraw_if(std::mem::replace(&mut self.model.hovered_confirm, hovered) != hovered)
            }
        }
    }

    /// A release, not a press, commits. Pressing inside a control and releasing outside it is how
    /// a user takes back a click they did not mean — which matters more here than anywhere else
    /// in the shell.
    fn on_pointer_released(&mut self, x: i32, y: i32) -> OverlayEffect {
        let layout = self.layout();
        let (x, y) = (x as f32, y as f32);
        match self.model.step {
            Step::Choosing => match layout.tile_at(x, y) {
                Some(index) => {
                    self.model.selected = index;
                    self.model.ask(SessionAction::ALL[index]);
                    OverlayEffect::Redraw
                }
                // The scrim covers the whole screen, so a release anywhere off the tiles is the
                // closing gesture.
                None => OverlayEffect::Dismiss,
            },
            Step::Confirming(pending) => match layout.confirm_button_at(x, y) {
                Some(ConfirmChoice::Proceed) => self.perform(pending),
                Some(ConfirmChoice::Cancel) => {
                    self.model.abandon();
                    OverlayEffect::Redraw
                }
                // While a confirmation is open, the scrim cancels the question rather than the
                // menu: nobody dismisses a "are you sure?" meaning "yes, and also go away".
                None => {
                    self.model.abandon();
                    OverlayEffect::Redraw
                }
            },
        }
    }
}

impl OverlayFeature for PowerMenuFeature {
    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn panel_bounds(&self, _width: i32, _height: i32) -> Rect {
        // The scrim is the panel: input lands everywhere, so the closing click is absorbed here
        // rather than falling through to whatever window sits underneath.
        Rect::new(0.0, 0.0, _width as f32, _height as f32)
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        (self.model.hovered.is_some() || self.model.hovered_confirm.is_some())
            .then_some(PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::Key { input, .. } => self.on_key(input),
            SessionInputEvent::PointerMoved { x, y } => self.on_pointer_moved(x, y),
            SessionInputEvent::PointerReleased {
                x,
                y,
                button: PointerButton::Left,
                ..
            } => self.on_pointer_released(x, y),
            SessionInputEvent::PointerLeft => {
                let had_hover = self.model.hovered.take().is_some()
                    | self.model.hovered_confirm.take().is_some();
                redraw_if(had_hover)
            }
            _ => OverlayEffect::None,
        }
    }

    fn start_background(&mut self, _: Option<&str>) -> OverlayBackgroundStart {
        if self.pending_command.is_none() || self.unmap_requested {
            return OverlayBackgroundStart::None;
        }
        self.unmap_requested = true;
        OverlayBackgroundStart::Hide
    }

    fn overlay_unmapped(&mut self) -> OverlayEffect {
        self.launch_pending_at_with(
            Instant::now(),
            |command| {
                process::spawn_tracked(command)
                    .map(|process| Box::new(process) as Box<dyn TrackedAction>)
            },
            |error| {
                crate::platform::error_notification::notify("Power menu", error);
            },
        )
    }

    fn background_active(&self) -> bool {
        self.pending_command.is_some() || self.running_command.is_some() || self.unmap_requested
    }

    fn poll_background(&mut self) -> OverlayEffect {
        self.poll_command_at_with(Instant::now(), |error| {
            crate::platform::error_notification::notify("Power menu", error);
        })
    }

    fn cancel_background(&mut self) {
        self.cancel_action();
    }

    fn scene(&self, width: i32, height: i32, _caret_visible: bool) -> OverlayScene {
        scene::compose(&self.model, &self.theme, width, height)
    }
}

impl Drop for PowerMenuFeature {
    fn drop(&mut self) {
        self.cancel_action();
    }
}

/// Builds one action's command from its literal argument vector.
fn build(action: SessionAction) -> Option<DirectCommand> {
    let argv: Vec<String> = action
        .command()
        .iter()
        .map(|part| (*part).to_owned())
        .collect();
    process::command_for(&argv, false, None).ok()
}

fn finish_command(
    program: &OsStr,
    completion: io::Result<ExitStatus>,
    report: impl FnOnce(&str),
) -> OverlayEffect {
    let error = match completion {
        Ok(status) if status.success() => None,
        Ok(status) => Some(format!(
            "{} exited with {status}",
            program.to_string_lossy()
        )),
        Err(error) => Some(format!(
            "unable to wait for {}: {error}",
            program.to_string_lossy()
        )),
    };
    if let Some(error) = error {
        report(&error);
    }
    OverlayEffect::Dismiss
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    OverlaySession::with_control(PowerMenuFeature::default(), control).run()
}

const fn redraw_if(changed: bool) -> OverlayEffect {
    if changed {
        OverlayEffect::Redraw
    } else {
        OverlayEffect::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::os::unix::process::ExitStatusExt;
    use std::rc::Rc;

    #[derive(Default)]
    struct FakeReaperState {
        pending: Cell<usize>,
        completions: Cell<usize>,
    }

    struct FakeAction {
        program: OsString,
        completions: VecDeque<io::Result<Option<ExitStatus>>>,
        reaper: Rc<FakeReaperState>,
    }

    impl TrackedAction for FakeAction {
        fn program(&self) -> &OsStr {
            &self.program
        }

        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            self.completions.pop_front().unwrap_or(Ok(None))
        }

        fn terminate_and_handoff(self: Box<Self>) {
            self.reaper.pending.set(self.reaper.pending.get() + 1);
        }
    }

    fn fake_action(
        completions: impl IntoIterator<Item = io::Result<Option<ExitStatus>>>,
        reaper: Rc<FakeReaperState>,
    ) -> Box<dyn TrackedAction> {
        Box::new(FakeAction {
            program: OsString::from("loginctl"),
            completions: completions.into_iter().collect(),
            reaper,
        })
    }

    fn running_feature(
        now: Instant,
        completions: impl IntoIterator<Item = io::Result<Option<ExitStatus>>>,
        reaper: Rc<FakeReaperState>,
    ) -> PowerMenuFeature {
        let mut feature = sized();
        feature.running_command = Some(RunningAction {
            process: fake_action(completions, reaper),
            deadline: now + ACTION_TIMEOUT,
        });
        feature
    }

    fn sized_to(width: i32, height: i32) -> PowerMenuFeature {
        let mut feature = PowerMenuFeature::default();
        feature.resized(width, height);
        feature
    }

    fn sized() -> PowerMenuFeature {
        sized_to(1920, 1080)
    }

    fn key(action: KeyAction) -> SessionInputEvent {
        SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(action),
            reset_caret: false,
        }
    }

    #[test]
    fn no_single_press_reaches_a_command() {
        let mut feature = sized();

        // Activating from the list only ever opens the question.
        let effect = feature.handle_input(key(KeyAction::Activate));

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.model.step, Step::Confirming(SessionAction::Lock));
    }

    #[test]
    fn confirming_defaults_to_cancel_so_a_repeated_press_does_nothing() {
        let mut feature = sized();
        feature.handle_input(key(KeyAction::Activate));

        // The same key again lands on Cancel, not on the action. Someone hammering Enter gets
        // back to the list rather than powering the machine off.
        let effect = feature.handle_input(key(KeyAction::Activate));

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.model.step, Step::Choosing);
    }

    #[test]
    fn escape_backs_out_one_step_at_a_time() {
        let mut feature = sized();
        feature.handle_input(key(KeyAction::Activate));

        // Out of the confirmation first...
        assert_eq!(
            feature.handle_input(key(KeyAction::Dismiss)),
            OverlayEffect::Redraw
        );
        assert_eq!(feature.model.step, Step::Choosing);

        // ...and only then out of the menu.
        assert_eq!(
            feature.handle_input(key(KeyAction::Dismiss)),
            OverlayEffect::Dismiss
        );
    }

    #[test]
    fn a_pointer_press_also_only_asks() {
        let mut feature = sized();
        let tile = feature.layout().tile(4);

        let effect = feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: tile.x as i32 + 1,
            y: tile.y as i32 + 1,
        });

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(
            feature.model.step,
            Step::Confirming(SessionAction::PowerOff)
        );
    }

    #[test]
    fn releasing_on_the_scrim_cancels_the_confirmation_not_the_menu() {
        let mut feature = sized();
        feature.handle_input(key(KeyAction::Activate));

        // Releasing on the scrim while a confirmation is open cancels the question, never the
        // menu: nobody dismisses "are you sure?" meaning "yes, and also go away".
        let effect = feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: 0,
            y: 0,
        });

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.model.step, Step::Choosing);
    }

    #[test]
    fn every_action_builds_a_runnable_command() {
        // A typo in an argument vector would otherwise only surface when someone tried to
        // shut the machine down.
        for action in SessionAction::ALL {
            assert!(build(action).is_some(), "{action:?} builds");
        }
    }

    #[test]
    fn tab_and_backtab_walk_both_steps_symmetrically() {
        let mut feature = sized();
        feature.handle_input(key(KeyAction::Tab));
        assert_eq!(feature.model.selected, 1);
        feature.handle_input(key(KeyAction::Backtab));
        assert_eq!(feature.model.selected, 0);

        feature.handle_input(key(KeyAction::Activate));
        feature.handle_input(key(KeyAction::Tab));
        assert_eq!(feature.model.confirm_choice, ConfirmChoice::Proceed);
        feature.handle_input(key(KeyAction::Backtab));
        assert_eq!(feature.model.confirm_choice, ConfirmChoice::Cancel);
    }

    #[test]
    fn up_and_down_walk_a_single_row_like_left_and_right() {
        let mut feature = sized();
        feature.model.selected = 2;

        feature.handle_input(key(KeyAction::Up));
        assert_eq!(feature.model.selected, 1);
        feature.handle_input(key(KeyAction::Down));
        assert_eq!(feature.model.selected, 2);
    }

    #[test]
    fn up_and_down_follow_columns_in_a_responsive_layout() {
        let mut feature = sized_to(320, 200);
        assert_eq!(feature.layout().vertical_step(), 3);

        feature.handle_input(key(KeyAction::Down));
        assert_eq!(feature.model.selected, 3);
        feature.handle_input(key(KeyAction::Up));
        assert_eq!(feature.model.selected, 0);

        feature.model.selected = 1;
        feature.handle_input(key(KeyAction::Down));
        assert_eq!(feature.model.selected, 4);
        feature.handle_input(key(KeyAction::Up));
        assert_eq!(feature.model.selected, 1);
    }

    #[test]
    fn vertical_navigation_stops_at_grid_edges_and_partial_rows() {
        let mut feature = sized_to(320, 200);

        assert_eq!(
            feature.handle_input(key(KeyAction::Up)),
            OverlayEffect::None
        );
        feature.model.selected = 2;
        assert_eq!(
            feature.handle_input(key(KeyAction::Down)),
            OverlayEffect::None
        );
        assert_eq!(feature.model.selected, 2);
    }

    #[test]
    fn up_and_down_choose_the_safe_confirmation_sides() {
        let mut feature = sized();
        feature.handle_input(key(KeyAction::Activate));

        feature.handle_input(key(KeyAction::Down));
        assert_eq!(feature.model.confirm_choice, ConfirmChoice::Proceed);
        feature.handle_input(key(KeyAction::Up));
        assert_eq!(feature.model.confirm_choice, ConfirmChoice::Cancel);
    }

    #[test]
    fn space_activates_the_focused_glyph() {
        let mut feature = sized();
        let effect = feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Text(" ".into()),
            reset_caret: false,
        });

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.model.step, Step::Confirming(SessionAction::Lock));
    }

    #[test]
    fn a_spawn_failure_after_unmap_is_reported_once_and_still_dismisses() {
        let mut feature = sized();
        let mut reports = Vec::new();
        let now = Instant::now();
        assert_eq!(feature.perform(SessionAction::Lock), OverlayEffect::None);
        assert_eq!(feature.start_background(None), OverlayBackgroundStart::Hide);

        let effect = feature.launch_pending_at_with(
            now,
            |_| Err(process::ProcessError::Command("blocked".into())),
            |error| reports.push(error.to_owned()),
        );

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert_eq!(reports, ["blocked"]);
    }

    #[test]
    fn a_nonzero_action_completion_is_reported_once_after_the_overlay_is_hidden() {
        let now = Instant::now();
        let mut feature = running_feature(
            now,
            [Ok(Some(ExitStatus::from_raw(1 << 8)))],
            Rc::new(FakeReaperState::default()),
        );
        let mut reports = Vec::new();
        let effect = feature.poll_command_at_with(now, |error| reports.push(error.to_owned()));

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].starts_with("loginctl exited with "));
    }

    #[test]
    fn a_successful_action_completion_dismisses_without_reporting() {
        let now = Instant::now();
        let mut feature = running_feature(
            now,
            [Ok(Some(ExitStatus::from_raw(0)))],
            Rc::new(FakeReaperState::default()),
        );
        let mut reports = Vec::new();
        let effect = feature.poll_command_at_with(now, |error| reports.push(error.to_owned()));

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert!(reports.is_empty());
        assert!(!feature.background_active());
    }

    #[test]
    fn a_timed_out_action_is_handed_off_and_reported_once() {
        let now = Instant::now();
        let reaper = Rc::new(FakeReaperState::default());
        let mut feature = running_feature(now, [Ok(None)], Rc::clone(&reaper));
        feature.pending_command = build(SessionAction::Lock);
        feature.unmap_requested = true;
        let mut reports = Vec::new();

        assert_eq!(
            feature.poll_command_at_with(now + ACTION_TIMEOUT, |error| {
                reports.push(error.to_owned());
            }),
            OverlayEffect::Dismiss
        );
        assert_eq!(reaper.pending.get(), 1);
        assert_eq!(reaper.completions.get(), 0);
        assert_eq!(reports, ["loginctl timed out"]);
        assert!(!feature.background_active());
        assert_eq!(
            feature.poll_command_at_with(now + ACTION_TIMEOUT, |error| {
                reports.push(error.to_owned());
            }),
            OverlayEffect::None
        );
        assert_eq!(reports.len(), 1);
        let launches = Cell::new(0);
        assert_eq!(
            feature.launch_pending_at_with(
                now,
                |_| {
                    launches.set(launches.get() + 1);
                    Ok(fake_action([], Rc::clone(&reaper)))
                },
                |error| reports.push(error.to_owned()),
            ),
            OverlayEffect::None
        );
        assert_eq!(launches.get(), 0);
    }

    #[test]
    fn control_cancellation_clears_every_action_state_without_repeating() {
        let now = Instant::now();
        let reaper = Rc::new(FakeReaperState::default());
        let mut feature = running_feature(now, [Ok(None)], Rc::clone(&reaper));
        feature.pending_command = build(SessionAction::Lock);
        feature.unmap_requested = true;

        feature.cancel_background();
        feature.cancel_background();

        assert_eq!(reaper.pending.get(), 1);
        assert_eq!(reaper.completions.get(), 0);
        assert!(!feature.background_active());
        assert_eq!(feature.start_background(None), OverlayBackgroundStart::None);
    }

    #[test]
    fn a_wait_failure_is_handed_off_and_reported_once() {
        let now = Instant::now();
        let reaper = Rc::new(FakeReaperState::default());
        let mut feature = running_feature(
            now,
            [Err(io::Error::other("wait failed"))],
            Rc::clone(&reaper),
        );
        let mut reports = Vec::new();

        let effect = feature.poll_command_at_with(now, |error| reports.push(error.to_owned()));

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert_eq!(reaper.pending.get(), 1);
        assert_eq!(reaper.completions.get(), 0);
        assert_eq!(reports, ["unable to wait for loginctl: wait failed"]);
        assert!(!feature.background_active());
        assert_eq!(
            feature.poll_command_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::None
        );
        assert_eq!(reports.len(), 1);
    }

    #[test]
    fn unmap_handoff_launches_once_and_repeated_polls_only_finish_once() {
        let now = Instant::now();
        let reaper = Rc::new(FakeReaperState::default());
        let mut feature = sized();
        let launches = Cell::new(0);
        let mut reports = Vec::new();
        feature.perform(SessionAction::Lock);

        assert_eq!(feature.start_background(None), OverlayBackgroundStart::Hide);
        assert_eq!(feature.start_background(None), OverlayBackgroundStart::None);
        assert_eq!(
            feature.launch_pending_at_with(
                now,
                |_| {
                    launches.set(launches.get() + 1);
                    Ok(fake_action(
                        [Ok(None), Ok(None), Ok(Some(ExitStatus::from_raw(0)))],
                        Rc::clone(&reaper),
                    ))
                },
                |error| reports.push(error.to_owned()),
            ),
            OverlayEffect::None
        );
        assert_eq!(launches.get(), 1);
        assert_eq!(
            feature.poll_command_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::None
        );
        assert_eq!(
            feature.poll_command_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::None
        );
        assert_eq!(
            feature.poll_command_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::Dismiss
        );
        assert_eq!(
            feature.poll_command_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::None
        );
        assert_eq!(launches.get(), 1);
        assert_eq!(reaper.pending.get(), 0);
        assert!(reports.is_empty());
        assert!(!feature.background_active());
    }

    #[test]
    fn the_session_clips_to_the_whole_screen_so_the_scrim_takes_the_click() {
        let feature = sized();

        assert_eq!(
            feature.panel_bounds(1920, 1080),
            Rect::new(0.0, 0.0, 1920.0, 1080.0)
        );
    }

    #[test]
    fn the_pointer_only_becomes_a_hand_over_a_real_control() {
        let mut feature = sized();
        assert_eq!(feature.hovered_cursor(), None);

        let tile = feature.layout().tile(0);
        feature.handle_input(SessionInputEvent::PointerMoved {
            x: tile.x as i32 + 1,
            y: tile.y as i32 + 1,
        });
        assert_eq!(feature.hovered_cursor(), Some(PointerCursor::Pointer));

        feature.handle_input(SessionInputEvent::PointerMoved { x: 0, y: 0 });
        assert_eq!(feature.hovered_cursor(), None);
    }
}
