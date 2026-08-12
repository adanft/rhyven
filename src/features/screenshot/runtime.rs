use super::input;
use super::model::ScreenshotModel;
use super::scene;
use super::ui::layout::Layout;
use crate::platform::preferences;
use crate::platform::screenshot::{self, Completion, Request, Worker};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayBackgroundStart, OverlayEffect, OverlayFeature, OverlayScene, OverlaySession,
    PointerCursor, SessionInputEvent, TextCursorMapFeedback, TextLineMetricsFeedback,
};
use crate::shared::ui::{LineMetrics, Rect, TextCursorMap, TextInput};
use crate::theme::{Theme, ThemeId};

pub(crate) struct ScreenshotFeature {
    model: ScreenshotModel,
    /// Resolved once, when the overlay starts. An overlay opens, is looked at, and exits.
    theme: Theme,
    delay_input: TextInput,
    delay_cursor_map: Option<TextCursorMap>,
    width: i32,
    height: i32,
    delay_value_metrics: Option<LineMetrics>,
    pending_request: Option<Request>,
    worker: Option<Worker>,
    cancellation_requested: bool,
    generation: u64,
}

impl Default for ScreenshotFeature {
    fn default() -> Self {
        let mut delay_input = TextInput::default();
        let _ = delay_input.insert("0");
        Self {
            model: ScreenshotModel::default(),
            theme: preferences::theme().map_or(Theme::DEFAULT, ThemeId::theme),
            delay_input,
            delay_cursor_map: None,
            width: 0,
            height: 0,
            delay_value_metrics: None,
            pending_request: None,
            worker: None,
            cancellation_requested: false,
            generation: 0,
        }
    }
}

impl OverlayFeature for ScreenshotFeature {
    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Layout::centered(width, height).modal
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        (self.model.hovered_target.is_some() || self.model.hovered_delay_action.is_some())
            .then_some(PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        if matches!(
            event,
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            }
        ) && (self.pending_request.is_some() || self.worker.is_some())
        {
            return self.cancel_capture();
        }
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
            &self.theme,
            scene::DelayField {
                input: Some(&self.delay_input),
                cursor_map: self.delay_cursor_map.as_ref(),
                value_metrics: self.delay_value_metrics,
                caret_visible,
            },
            width,
            height,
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

    fn start_background(&mut self, output_name: Option<&str>) -> OverlayBackgroundStart {
        if !self.model.capture_requested || self.pending_request.is_some() || self.worker.is_some()
        {
            return OverlayBackgroundStart::None;
        }
        self.model.capture_requested = false;
        self.generation = self.generation.saturating_add(1);
        let request = Request {
            generation: self.generation,
            target: self.model.target,
            include_cursor: self.model.include_cursor,
            delay_seconds: self.model.delay_seconds,
            output_name: output_name.map(str::to_owned),
        };
        self.pending_request = Some(request);
        OverlayBackgroundStart::Hide
    }

    fn overlay_unmapped(&mut self) -> OverlayEffect {
        let Some(request) = self.pending_request.take() else {
            return OverlayEffect::None;
        };
        match Worker::start(request) {
            Ok(worker) => {
                self.worker = Some(worker);
                OverlayEffect::None
            }
            Err(error) => {
                screenshot::notify("Unavailable", &error, None);
                self.model.dismissed = true;
                OverlayEffect::Dismiss
            }
        }
    }

    fn background_active(&self) -> bool {
        self.worker.is_some()
    }

    fn poll_background(&mut self) -> OverlayEffect {
        let Some(worker) = &self.worker else {
            return OverlayEffect::None;
        };
        let Some((generation, completion)) = worker.try_take() else {
            return OverlayEffect::None;
        };
        self.worker = None;
        if self.cancellation_requested {
            screenshot::notify("Cancelled", "No screenshot was captured", None);
            self.model.dismissed = true;
            return OverlayEffect::Dismiss;
        }
        if !completion_is_current(generation, self.generation, self.model.dismissed) {
            return OverlayEffect::None;
        }
        let (summary, body) = completion_notification(&completion);
        screenshot::notify(summary, &body, completion_path(&completion));
        self.model.dismissed = true;
        OverlayEffect::Dismiss
    }

    fn cancel_background(&mut self) {
        if self.pending_request.take().is_some() {
            self.model.dismissed = true;
        }
        if let Some(worker) = &self.worker {
            worker.cancel();
            self.cancellation_requested = true;
        }
    }
}

impl ScreenshotFeature {
    /// Cancels staged or running capture without remapping the hidden overlay.
    fn cancel_capture(&mut self) -> OverlayEffect {
        if self.pending_request.take().is_some() {
            self.model.dismissed = true;
            return OverlayEffect::Dismiss;
        }
        if let Some(worker) = &self.worker {
            worker.cancel();
            self.cancellation_requested = true;
        }
        OverlayEffect::None
    }
}

fn completion_is_current(generation: u64, current_generation: u64, dismissed: bool) -> bool {
    generation == current_generation && !dismissed
}

fn completion_notification(completion: &Completion) -> (&'static str, String) {
    match completion {
        Completion::Saved(path) => ("Screenshot captured", file_name(path)),
        Completion::SavedButNotCopied { path, error } => (
            "Screenshot captured",
            format!(
                "{}\nSaved, but could not copy to clipboard: {error}",
                file_name(path)
            ),
        ),
        Completion::Cancelled => ("Cancelled", "No screenshot was captured".into()),
        Completion::Failed(error) => ("Failed", error.clone()),
    }
}

fn completion_path(completion: &Completion) -> Option<&std::path::Path> {
    match completion {
        Completion::Saved(path) | Completion::SavedButNotCopied { path, .. } => Some(path),
        Completion::Cancelled | Completion::Failed(_) => None,
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("screenshot.png"))
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    OverlaySession::with_control(ScreenshotFeature::default(), control).run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::screenshot::model::Target;
    use std::path::Path;

    #[test]
    fn panel_bounds_matches_the_rect_hit_testing_already_uses() {
        let feature = ScreenshotFeature::default();

        assert_eq!(
            feature.panel_bounds(1920, 1080),
            Layout::centered(1920, 1080).modal
        );
    }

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

    #[test]
    fn capture_worker_is_staged_until_the_overlay_unmap_completes() {
        let mut feature = ScreenshotFeature::default();
        feature.model.capture_requested = true;

        assert_eq!(
            feature.start_background(Some("DP-1")),
            OverlayBackgroundStart::Hide
        );
        assert!(feature.pending_request.is_some());
        assert!(feature.worker.is_none());
    }

    #[test]
    fn escape_cancels_a_staged_capture_before_the_unmap_acknowledgement() {
        let mut feature = ScreenshotFeature::default();
        feature.model.capture_requested = true;
        assert_eq!(
            feature.start_background(Some("DP-1")),
            OverlayBackgroundStart::Hide
        );

        assert_eq!(feature.handle_input(dismiss_key()), OverlayEffect::Dismiss);
        assert!(feature.pending_request.is_none());
        assert!(feature.worker.is_none());
        assert_eq!(feature.overlay_unmapped(), OverlayEffect::None);
    }

    #[test]
    fn escape_signals_a_running_worker_without_dismissing_the_session() {
        let mut feature = ScreenshotFeature {
            worker: Some(
                Worker::start(Request {
                    generation: 1,
                    target: Target::All,
                    include_cursor: false,
                    delay_seconds: 99,
                    output_name: None,
                })
                .unwrap(),
            ),
            ..Default::default()
        };

        assert_eq!(feature.handle_input(dismiss_key()), OverlayEffect::None);
        assert!(feature.cancellation_requested);
        assert!(feature.worker.as_ref().is_some_and(Worker::is_cancelled));
    }

    fn dismiss_key() -> SessionInputEvent {
        SessionInputEvent::Key {
            serial: 1,
            input: KeyInput::Action(KeyAction::Dismiss),
            reset_caret: false,
        }
    }

    #[test]
    fn stale_or_dismissed_completion_is_discarded() {
        assert!(completion_is_current(3, 3, false));
        assert!(!completion_is_current(2, 3, false));
        assert!(!completion_is_current(3, 3, true));
    }

    #[test]
    fn completion_notification_reports_clipboard_failure_without_a_path() {
        let (summary, body) = completion_notification(&Completion::SavedButNotCopied {
            path: Path::new("/tmp/screenshots/capture.png").to_owned(),
            error: "wl-copy failed".into(),
        });

        assert_eq!(summary, "Screenshot captured");
        assert_eq!(
            body,
            "capture.png\nSaved, but could not copy to clipboard: wl-copy failed"
        );
    }

    #[test]
    fn completion_notification_reports_only_the_filename_for_saved_captures() {
        assert_eq!(
            completion_notification(&Completion::Saved(
                Path::new("/tmp/screenshots/all_8-3-2026_01-02-03-004.png").to_owned()
            )),
            (
                "Screenshot captured",
                "all_8-3-2026_01-02-03-004.png".into()
            )
        );
    }

    #[test]
    fn completion_notification_preserves_cancelled_semantics() {
        assert_eq!(
            completion_notification(&Completion::Cancelled),
            ("Cancelled", "No screenshot was captured".into())
        );
    }
}
