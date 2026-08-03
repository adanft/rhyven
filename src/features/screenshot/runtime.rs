use super::input;
use super::model::ScreenshotModel;
use super::scene;
use super::ui::layout::Layout;
use crate::runtime::overlay::{
    OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, SessionInputEvent,
    TextCursorMapFeedback, TextLineMetricsFeedback,
};
use crate::shared::ui::{LineMetrics, TextCursorMap, TextInput};

pub(crate) struct ScreenshotFeature {
    model: ScreenshotModel,
    delay_input: TextInput,
    delay_cursor_map: Option<TextCursorMap>,
    width: i32,
    height: i32,
    delay_value_metrics: Option<LineMetrics>,
}

impl Default for ScreenshotFeature {
    fn default() -> Self {
        let mut delay_input = TextInput::default();
        let _ = delay_input.insert("0");
        Self {
            model: ScreenshotModel::default(),
            delay_input,
            delay_cursor_map: None,
            width: 0,
            height: 0,
            delay_value_metrics: None,
        }
    }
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
            SessionInputEvent::PointerPressed { x, y, .. } => {
                let layout = Layout::centered(self.width, self.height);
                let viewport = layout.delay_input().viewport(
                    self.delay_value_metrics
                        .unwrap_or(scene::FALLBACK_TEXT_METRICS),
                );
                let offset = scene::centered_delay_offset(
                    viewport,
                    &self.delay_input,
                    self.delay_cursor_map.as_ref().filter(|map| {
                        map.valid_for(self.delay_input.text(), self.delay_input.revision())
                    }),
                );
                input::pointer_press_with_delay(
                    &mut self.model,
                    &mut self.delay_input,
                    self.delay_cursor_map.as_ref(),
                    layout,
                    offset,
                    x,
                    y,
                )
            }
            SessionInputEvent::Key { input, .. } => input::key_input(
                &mut self.model,
                &mut self.delay_input,
                self.delay_cursor_map.as_ref(),
                input,
            ),
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, caret_visible: bool) -> OverlayScene {
        scene::scene_with_delay_value_metrics(
            &self.model,
            &self.delay_input,
            self.delay_cursor_map.as_ref(),
            width,
            height,
            self.delay_value_metrics,
            caret_visible,
        )
    }

    fn text_cursor_map_feedback(&mut self, feedback: TextCursorMapFeedback) {
        let cursor_map = feedback.into_cursor_map();
        if cursor_map.valid_for(self.delay_input.text(), self.delay_input.revision()) {
            self.delay_cursor_map = Some(cursor_map);
        }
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
    use crate::platform::xkb::{KeyAction, KeyInput};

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

    #[test]
    fn delay_draft_is_initialized_and_enter_finalizes_without_dismissal() {
        let mut feature = ScreenshotFeature::default();
        feature.resized(1920, 1080);
        assert_eq!(feature.delay_input.text(), "0");
        assert_eq!(
            feature.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Action(KeyAction::Tab),
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        );
        let _ = feature
            .delay_input
            .apply(crate::shared::ui::EditAction::SelectAll);
        assert_eq!(
            feature.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Text("05".into()),
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        );
        assert_eq!(feature.model.delay_seconds, 5);
        assert_eq!(
            feature.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Action(KeyAction::Activate),
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        );
        assert!(!feature.model.dismissed);
        assert_eq!(feature.delay_input.text(), "5");
    }
}
