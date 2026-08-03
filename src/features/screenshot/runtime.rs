use super::input;
use super::model::ScreenshotModel;
use super::scene;
use super::ui::layout::Layout;
use crate::platform::xkb::KeyInput;
use crate::runtime::overlay::{
    OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, SessionInputEvent,
    TextLineMetricsFeedback,
};
use crate::shared::ui::LineMetrics;

#[derive(Default)]
pub(crate) struct ScreenshotFeature {
    model: ScreenshotModel,
    width: i32,
    height: i32,
    delay_value_metrics: Option<LineMetrics>,
}

impl OverlayFeature for ScreenshotFeature {
    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::PointerMoved { x, y } => input::pointer_motion(
                &mut self.model,
                Layout::centered(self.width, self.height),
                x,
                y,
            ),
            SessionInputEvent::PointerLeft => input::pointer_leave(&mut self.model),
            SessionInputEvent::PointerPressed { x, y, .. } => input::pointer_press(
                &mut self.model,
                Layout::centered(self.width, self.height),
                x,
                y,
            ),
            SessionInputEvent::Key {
                input: KeyInput::Action(action),
                ..
            } => input::key_action(&mut self.model, action),
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, _: bool) -> OverlayScene {
        scene::scene_with_delay_value_metrics(self.model, width, height, self.delay_value_metrics)
    }

    fn text_line_metrics_feedback(&mut self, feedback: TextLineMetricsFeedback) {
        self.delay_value_metrics = feedback.metrics.is_valid().then_some(feedback.metrics);
    }
}

pub(crate) fn run() -> Result<(), String> {
    OverlaySession::new(ScreenshotFeature::default()).run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::xkb::KeyAction;

    #[test]
    fn screenshot_handles_hover_and_escape() {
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
