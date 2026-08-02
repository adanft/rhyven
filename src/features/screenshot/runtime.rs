use super::input;
use super::model::ScreenshotModel;
use super::scene;
use super::ui::layout::Layout;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, SessionInputEvent,
};

#[derive(Default)]
pub(crate) struct ScreenshotFeature {
    model: ScreenshotModel,
    width: i32,
    height: i32,
}

impl OverlayFeature for ScreenshotFeature {
    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::PointerPressed { x, y, .. } => input::pointer_press(
                &mut self.model,
                Layout::centered(self.width, self.height),
                x,
                y,
            ),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            } => input::escape(&mut self.model),
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, _: bool) -> OverlayScene {
        scene::scene(self.model, width, height)
    }
}

pub(crate) fn run() -> Result<(), String> {
    OverlaySession::new(ScreenshotFeature::default()).run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_only_handles_left_press_and_escape() {
        let mut feature = ScreenshotFeature::default();
        feature.resized(1920, 1080);
        assert_eq!(
            feature.handle_input(SessionInputEvent::PointerMoved { x: 1, y: 1 }),
            OverlayEffect::None
        );
        assert_eq!(
            feature.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Action(KeyAction::Dismiss),
                reset_caret: false,
            }),
            OverlayEffect::Dismiss
        );
    }
}
