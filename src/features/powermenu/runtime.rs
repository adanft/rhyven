//! The power menu as an overlay feature: input, confirmation, and the session request that ends it.

use super::model::{ConfirmChoice, PowerMenuModel, SessionAction, Step};
use super::scene::{self, Layout};
use crate::platform::hyprland_ipc::{self, SocketPaths};
#[cfg(not(test))]
use crate::platform::logind::{self, PowerAction};
use crate::platform::preferences;
#[cfg(not(test))]
use crate::platform::system_bus::SystemBus;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayBackgroundStart, OverlayEffect, OverlayFeature, OverlayScene, OverlaySession,
    PointerButton, PointerCursor, SessionInputEvent,
};
use crate::shared::ui::Rect;
use crate::theme::Theme;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

const ACTION_TIMEOUT: Duration = Duration::from_secs(10);
/// Logging out goes through Hyprland's Lua dispatcher rather than the plain-text `exit` form,
/// matching how workspace switching addresses this machine's compositor.
const HYPRLAND_EXIT_COMMAND: &str = "dispatch hl.dsp.exit()";

#[derive(Debug, PartialEq, Eq)]
enum ActionPoll {
    Pending,
    Done(Result<(), String>),
}

trait TrackedAction {
    fn label(&self) -> &'static str;
    fn poll(&mut self) -> ActionPoll;
    fn abandon(self: Box<Self>);
}

struct BackgroundAction {
    label: &'static str,
    receiver: Receiver<Result<(), String>>,
}

impl TrackedAction for BackgroundAction {
    fn label(&self) -> &'static str {
        self.label
    }

    fn poll(&mut self) -> ActionPoll {
        match self.receiver.try_recv() {
            Ok(result) => ActionPoll::Done(result),
            Err(TryRecvError::Empty) => ActionPoll::Pending,
            Err(TryRecvError::Disconnected) => {
                ActionPoll::Done(Err(format!("{} ended unexpectedly", self.label)))
            }
        }
    }

    fn abandon(self: Box<Self>) {
        // Dropping the receiver detaches the bounded worker thread without stalling teardown.
        drop(self);
    }
}

struct RunningAction {
    action: Box<dyn TrackedAction>,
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
    language: crate::shared::i18n::Language,
    width: i32,
    height: i32,
    pending_action: Option<SessionAction>,
    unmap_requested: bool,
    running_action: Option<RunningAction>,
}

impl Default for PowerMenuFeature {
    fn default() -> Self {
        Self {
            model: PowerMenuModel::default(),
            theme: preferences::current_theme(),
            language: crate::shared::i18n::Language::En,
            width: 0,
            height: 0,
            pending_action: None,
            unmap_requested: false,
            running_action: None,
        }
    }
}

impl PowerMenuFeature {
    fn layout(&self) -> Layout {
        Layout::centered(self.width, self.height)
    }

    /// Stages one action so the session can unmap before starting it.
    fn perform(&mut self, action: SessionAction) -> OverlayEffect {
        self.pending_action = Some(action);
        OverlayEffect::None
    }

    fn launch_pending_at_with(
        &mut self,
        now: Instant,
        launch: impl FnOnce(SessionAction) -> Result<Box<dyn TrackedAction>, String>,
        report: impl FnOnce(&str),
    ) -> OverlayEffect {
        let Some(action) = self.pending_action.take() else {
            return OverlayEffect::None;
        };
        self.unmap_requested = false;
        match launch(action) {
            Ok(action) => {
                self.running_action = Some(RunningAction {
                    action,
                    deadline: now + ACTION_TIMEOUT,
                });
                OverlayEffect::None
            }
            Err(error) => {
                report(&error);
                OverlayEffect::Dismiss
            }
        }
    }

    fn poll_action_at_with(&mut self, now: Instant, report: impl FnOnce(&str)) -> OverlayEffect {
        let Some(running) = self.running_action.as_ref() else {
            return OverlayEffect::None;
        };
        if now >= running.deadline {
            let label = self.abandon_running().unwrap_or("session action");
            report(&format!("{label} timed out"));
            return OverlayEffect::Dismiss;
        }
        let Some(running) = self.running_action.as_mut() else {
            return OverlayEffect::None;
        };
        match running.action.poll() {
            ActionPoll::Pending => OverlayEffect::None,
            ActionPoll::Done(result) => {
                self.running_action = None;
                self.clear_pending_action();
                if let Err(error) = result {
                    report(&error);
                }
                OverlayEffect::Dismiss
            }
        }
    }

    fn clear_pending_action(&mut self) {
        self.pending_action = None;
        self.unmap_requested = false;
    }

    fn abandon_running(&mut self) -> Option<&'static str> {
        let running = self.running_action.take();
        self.clear_pending_action();
        let running = running?;
        let label = running.action.label();
        running.action.abandon();
        Some(label)
    }

    fn cancel_action(&mut self) {
        self.abandon_running();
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
        if self.pending_action.is_none() || self.unmap_requested {
            return OverlayBackgroundStart::None;
        }
        self.unmap_requested = true;
        OverlayBackgroundStart::Hide
    }

    fn overlay_unmapped(&mut self) -> OverlayEffect {
        let language = self.language;
        self.launch_pending_at_with(Instant::now(), spawn_action, |error| {
            crate::platform::error_notification::notify(
                crate::shared::i18n::tr(language, "Power menu"),
                error,
            );
        })
    }

    fn background_active(&self) -> bool {
        self.pending_action.is_some() || self.running_action.is_some() || self.unmap_requested
    }

    fn poll_background(&mut self) -> OverlayEffect {
        let language = self.language;
        self.poll_action_at_with(Instant::now(), |error| {
            crate::platform::error_notification::notify(
                crate::shared::i18n::tr(language, "Power menu"),
                error,
            );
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

fn spawn_action(action: SessionAction) -> Result<Box<dyn TrackedAction>, String> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("rhyven-power-action".into())
        .spawn(move || {
            let _ = sender.send(execute_action(action));
        })
        .map_err(|error| format!("unable to start {}: {error}", action.label()))?;
    Ok(Box::new(BackgroundAction {
        label: action.label(),
        receiver,
    }))
}

#[cfg(not(test))]
fn execute_action(action: SessionAction) -> Result<(), String> {
    match action {
        SessionAction::LogOut => {
            let paths = hyprland_ipc::socket_paths()
                .ok_or_else(|| "Hyprland IPC socket is unavailable".to_owned())?;
            logout_at(&paths)
        }
        SessionAction::Lock => {
            let bus = SystemBus::connect().ok_or_else(|| "system bus is unavailable".to_owned())?;
            logind::lock_session(&bus)
        }
        SessionAction::Suspend => {
            let bus = SystemBus::connect().ok_or_else(|| "system bus is unavailable".to_owned())?;
            logind::trigger_power(&bus, PowerAction::Suspend)
        }
        SessionAction::Reboot => {
            let bus = SystemBus::connect().ok_or_else(|| "system bus is unavailable".to_owned())?;
            logind::trigger_power(&bus, PowerAction::Reboot)
        }
        SessionAction::PowerOff => {
            let bus = SystemBus::connect().ok_or_else(|| "system bus is unavailable".to_owned())?;
            logind::trigger_power(&bus, PowerAction::PowerOff)
        }
    }
}

#[cfg(test)]
fn execute_action(action: SessionAction) -> Result<(), String> {
    Err(format!("{} is disabled in test builds", action.label()))
}

fn logout_at(paths: &SocketPaths) -> Result<(), String> {
    let reply = hyprland_ipc::request(paths, HYPRLAND_EXIT_COMMAND)
        .ok_or_else(|| "Hyprland exit request failed".to_owned())?;
    if reply.starts_with("Invalid") {
        return Err(format!("Hyprland rejected exit request: {}", reply.trim()));
    }
    Ok(())
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    let mut feature = PowerMenuFeature::default();
    feature.language = preferences::session_config().language();
    OverlaySession::with_control(feature, control).run()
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
    use std::rc::Rc;

    #[derive(Default)]
    struct FakeReaperState {
        abandoned: Cell<usize>,
    }

    struct FakeAction {
        label: &'static str,
        polls: VecDeque<ActionPoll>,
        reaper: Rc<FakeReaperState>,
    }

    impl TrackedAction for FakeAction {
        fn label(&self) -> &'static str {
            self.label
        }

        fn poll(&mut self) -> ActionPoll {
            self.polls.pop_front().unwrap_or(ActionPoll::Pending)
        }

        fn abandon(self: Box<Self>) {
            self.reaper.abandoned.set(self.reaper.abandoned.get() + 1);
        }
    }

    fn fake_action(
        polls: impl IntoIterator<Item = ActionPoll>,
        reaper: Rc<FakeReaperState>,
    ) -> Box<dyn TrackedAction> {
        Box::new(FakeAction {
            label: SessionAction::Lock.label(),
            polls: polls.into_iter().collect(),
            reaper,
        })
    }

    fn running_feature(
        now: Instant,
        polls: impl IntoIterator<Item = ActionPoll>,
        reaper: Rc<FakeReaperState>,
    ) -> PowerMenuFeature {
        let mut feature = sized();
        feature.running_action = Some(RunningAction {
            action: fake_action(polls, reaper),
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
    fn logout_sends_hyprland_lua_exit_over_ipc_socket() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!(
            "rhyven-power-logout-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let request = dir.join(".socket.sock");
        let listener = UnixListener::bind(&request).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 64];
            let read = stream.read(&mut buf).unwrap();
            assert_eq!(&buf[..read], HYPRLAND_EXIT_COMMAND.as_bytes());
            stream.write_all(b"ok").unwrap();
        });
        let paths = SocketPaths {
            request,
            event: dir.join(".socket2.sock"),
        };

        assert_eq!(logout_at(&paths), Ok(()));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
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
            |_| Err("blocked".into()),
            |error| reports.push(error.to_owned()),
        );

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert_eq!(reports, ["blocked"]);
    }

    #[test]
    fn a_failed_action_completion_is_reported_once_after_the_overlay_is_hidden() {
        let now = Instant::now();
        let mut feature = running_feature(
            now,
            [ActionPoll::Done(Err("permission denied".into()))],
            Rc::new(FakeReaperState::default()),
        );
        let mut reports = Vec::new();
        let effect = feature.poll_action_at_with(now, |error| reports.push(error.to_owned()));

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert_eq!(reports, ["permission denied"]);
    }

    #[test]
    fn a_successful_action_completion_dismisses_without_reporting() {
        let now = Instant::now();
        let mut feature = running_feature(
            now,
            [ActionPoll::Done(Ok(()))],
            Rc::new(FakeReaperState::default()),
        );
        let mut reports = Vec::new();
        let effect = feature.poll_action_at_with(now, |error| reports.push(error.to_owned()));

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert!(reports.is_empty());
        assert!(!feature.background_active());
    }

    #[test]
    fn a_timed_out_action_is_handed_off_and_reported_once() {
        let now = Instant::now();
        let reaper = Rc::new(FakeReaperState::default());
        let mut feature = running_feature(now, [ActionPoll::Pending], Rc::clone(&reaper));
        feature.pending_action = Some(SessionAction::Lock);
        feature.unmap_requested = true;
        let mut reports = Vec::new();

        assert_eq!(
            feature.poll_action_at_with(now + ACTION_TIMEOUT, |error| {
                reports.push(error.to_owned());
            }),
            OverlayEffect::Dismiss
        );
        assert_eq!(reaper.abandoned.get(), 1);
        assert_eq!(reports, ["lock session timed out"]);
        assert!(!feature.background_active());
        assert_eq!(
            feature.poll_action_at_with(now + ACTION_TIMEOUT, |error| {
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
        let mut feature = running_feature(now, [ActionPoll::Pending], Rc::clone(&reaper));
        feature.pending_action = Some(SessionAction::Lock);
        feature.unmap_requested = true;

        feature.cancel_background();
        feature.cancel_background();

        assert_eq!(reaper.abandoned.get(), 1);
        assert!(!feature.background_active());
        assert_eq!(feature.start_background(None), OverlayBackgroundStart::None);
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
                        [
                            ActionPoll::Pending,
                            ActionPoll::Pending,
                            ActionPoll::Done(Ok(())),
                        ],
                        Rc::clone(&reaper),
                    ))
                },
                |error| reports.push(error.to_owned()),
            ),
            OverlayEffect::None
        );
        assert_eq!(launches.get(), 1);
        assert_eq!(
            feature.poll_action_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::None
        );
        assert_eq!(
            feature.poll_action_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::None
        );
        assert_eq!(
            feature.poll_action_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::Dismiss
        );
        assert_eq!(
            feature.poll_action_at_with(now, |error| reports.push(error.to_owned())),
            OverlayEffect::None
        );
        assert_eq!(launches.get(), 1);
        assert_eq!(reaper.abandoned.get(), 0);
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
