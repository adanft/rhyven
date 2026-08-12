//! The power menu as an overlay feature: input, confirmation, and the one spawn that ends it.

use super::model::{ConfirmChoice, PowerMenuModel, SessionAction, Step};
use super::scene::{self, Layout};
use crate::platform::preferences;
use crate::platform::process::{self, DirectCommand};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, PointerCursor, SessionInputEvent,
};
use crate::shared::ui::Rect;
use crate::theme::{Theme, ThemeId};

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
}

impl Default for PowerMenuFeature {
    fn default() -> Self {
        Self {
            model: PowerMenuModel::default(),
            theme: preferences::theme().map_or(Theme::DEFAULT, ThemeId::theme),
            width: 0,
            height: 0,
        }
    }
}

impl PowerMenuFeature {
    fn layout(&self) -> Layout {
        Layout::centered(self.width, self.height)
    }

    /// Runs an action and dismisses.
    ///
    /// The spawn is deliberately fire-and-forget. Several of these commands end this very
    /// process, so there is nothing meaningful to wait for and nobody left to report a failure
    /// to — and a menu that lingered to collect an exit status from `poweroff` would just be
    /// holding a surface open while the machine goes down.
    fn perform(&mut self, action: SessionAction) -> OverlayEffect {
        if let Some(command) = build(action) {
            let _ = process::spawn(command);
        }
        OverlayEffect::Dismiss
    }

    fn on_key(&mut self, input: KeyInput) -> OverlayEffect {
        let KeyInput::Action(action) = input else {
            // The menu has no text entry, so typed characters are simply not for it.
            return OverlayEffect::None;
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

            (Step::Choosing, KeyAction::Left { .. }) => redraw_if(self.model.move_selection(-1)),
            (Step::Choosing, KeyAction::Right { .. } | KeyAction::Tab) => {
                redraw_if(self.model.move_selection(1))
            }
            (Step::Choosing, KeyAction::Activate) => {
                self.model.ask(self.model.selected_action());
                OverlayEffect::Redraw
            }

            (Step::Confirming(_), KeyAction::Left { .. }) => redraw_if(self.model.move_confirm(-1)),
            (Step::Confirming(_), KeyAction::Right { .. } | KeyAction::Tab) => {
                redraw_if(self.model.move_confirm(1))
            }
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
                // A press on the panel's own background is inert; the session handles a press
                // outside the panel as a dismissal.
                None => OverlayEffect::None,
            },
            Step::Confirming(pending) => match layout.confirm_button_at(x, y) {
                Some(ConfirmChoice::Proceed) => self.perform(pending),
                Some(ConfirmChoice::Cancel) => {
                    self.model.abandon();
                    OverlayEffect::Redraw
                }
                None => OverlayEffect::None,
            },
        }
    }
}

impl OverlayFeature for PowerMenuFeature {
    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Layout::centered(width, height).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        (self.model.hovered.is_some() || self.model.hovered_confirm.is_some())
            .then_some(PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::Key { input, .. } => self.on_key(input),
            SessionInputEvent::PointerMoved { x, y } => self.on_pointer_moved(x, y),
            SessionInputEvent::PointerReleased { x, y, .. } => self.on_pointer_released(x, y),
            SessionInputEvent::PointerLeft => {
                let had_hover = self.model.hovered.take().is_some()
                    | self.model.hovered_confirm.take().is_some();
                redraw_if(had_hover)
            }
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, _caret_visible: bool) -> OverlayScene {
        scene::compose(&self.model, &self.theme, width, height)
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

    fn sized() -> PowerMenuFeature {
        let mut feature = PowerMenuFeature::default();
        feature.resized(1920, 1080);
        feature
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
    fn releasing_outside_a_control_commits_nothing() {
        let mut feature = sized();
        feature.handle_input(key(KeyAction::Activate));

        // Pressing a button and releasing off it is how a user takes back a click.
        let effect = feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            time_millis: 0,
            x: 0,
            y: 0,
        });

        assert_eq!(effect, OverlayEffect::None);
        assert_eq!(feature.model.step, Step::Confirming(SessionAction::Lock));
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
    fn the_panel_the_session_clips_to_is_the_one_hit_testing_uses() {
        let feature = sized();

        assert_eq!(feature.panel_bounds(1920, 1080), feature.layout().panel);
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
