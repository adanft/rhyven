use super::input;
use super::model::ScreenshotModel;
use super::scene;
use super::ui::layout::Layout;
use crate::platform::preferences;
use crate::platform::screenshot::{self, Completion, Request};
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    FeatureSources, OverlayBackgroundStart, OverlayEffect, OverlayFeature, OverlayScene,
    OverlaySession, PointerButton, PointerCursor, SessionInputEvent,
};
use crate::shared::ui::motion;
use crate::shared::ui::{Motion, Rect};
use crate::theme::Theme;
use std::path::PathBuf;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

struct FailureReport {
    summary: String,
    body: String,
    image: Option<PathBuf>,
}

struct FailureReporter {
    sender: Option<SyncSender<FailureReport>>,
    worker: Option<JoinHandle<()>>,
}

impl FailureReporter {
    fn new() -> Self {
        let (sender, receiver) = mpsc::sync_channel::<FailureReport>(1);
        let worker = thread::Builder::new()
            .name("screenshot-failure-notifier".into())
            .spawn(move || {
                while let Ok(report) = receiver.recv() {
                    screenshot::notify_blocking(
                        &report.summary,
                        &report.body,
                        report.image.as_deref(),
                    );
                }
            });
        match worker {
            Ok(worker) => Self {
                sender: Some(sender),
                worker: Some(worker),
            },
            Err(error) => {
                eprintln!("rhyven: unable to start screenshot failure reporter: {error}");
                Self {
                    sender: None,
                    worker: None,
                }
            }
        }
    }

    fn submit(&self, summary: &str, body: &str, image: Option<&std::path::Path>) {
        let Some(sender) = &self.sender else { return };
        let report = FailureReport {
            summary: summary.into(),
            body: body.into(),
            image: image.map(PathBuf::from),
        };
        if let Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) =
            sender.try_send(report)
        {
            eprintln!("rhyven: screenshot failure notification was not admitted");
        }
    }
}

impl Drop for FailureReporter {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(crate) struct ScreenshotFeature {
    model: ScreenshotModel,
    /// Resolved once, when the overlay starts. An overlay opens, is looked at, and exits.
    theme: Theme,
    language: crate::shared::i18n::Language,
    width: i32,
    height: i32,
    pending_request: Option<Request>,
    failure_reporter: FailureReporter,
    /// This overlay's own clock. Started when it opens, which is also the last moment before
    /// anything on it can move.
    opened: Instant,
    /// The switch being thrown, while it is still travelling.
    ///
    /// Held here rather than on the model so the model stays a value with no clock in it: what
    /// the switch *is* set to is a fact about the capture, and where its knob happens to be is a
    /// fact about this second.
    cursor_motion: Option<Motion>,
}

impl Default for ScreenshotFeature {
    fn default() -> Self {
        Self {
            model: ScreenshotModel::default(),
            theme: preferences::current_theme(),
            language: crate::shared::i18n::Language::En,
            width: 0,
            height: 0,
            pending_request: None,
            failure_reporter: FailureReporter::new(),
            opened: Instant::now(),
            cursor_motion: None,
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
        (self.model.hovered_target.is_some()
            || self.model.hovered_delay.is_some()
            || self.model.hovered_switch)
            .then_some(PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        let before = self.model.include_cursor;
        let effect = self.dispatch_input(event);
        // Noticed here rather than reported by the input handlers: every one of them that can
        // throw the switch would otherwise have to carry a clock it has no other use for.
        if self.model.include_cursor != before {
            self.cursor_motion = Some(Motion::starting(self.now(), motion::SHORT));
        }
        effect
    }

    fn prepare_sources(&mut self) -> FeatureSources {
        FeatureSources {
            fds: Vec::new(),
            // A knob part-way across is a frame owed. Without this the movement finishes on
            // whatever unrelated event happens next, which is a jump with a delay in front of it.
            timeout: self.cursor_frame(),
        }
    }

    fn sources_ready(&mut self, _: &[i16]) -> OverlayEffect {
        if self.cursor_remaining().is_none() {
            return OverlayEffect::None;
        }
        OverlayEffect::Redraw
    }

    fn scene(&self, width: i32, height: i32, _caret_visible: bool) -> OverlayScene {
        scene::scene_in(
            &self.model,
            self.cursor_thrown(),
            &self.theme,
            self.language,
            width,
            height,
        )
    }

    fn start_background(&mut self, output_name: Option<&str>) -> OverlayBackgroundStart {
        if !self.model.capture_requested || self.pending_request.is_some() {
            return OverlayBackgroundStart::None;
        }
        self.model.capture_requested = false;
        let request = Request {
            target: self.model.target,
            include_cursor: self.model.include_cursor,
            delay_seconds: self.model.delay_seconds(),
            output_name: output_name.map(str::to_owned),
        };
        self.pending_request = Some(request);
        OverlayBackgroundStart::Hide
    }

    fn overlay_unmapped(&mut self) -> OverlayEffect {
        let Some(request) = self.pending_request.take() else {
            return OverlayEffect::None;
        };
        // Launched detached and forgotten, then this session leaves. The capture must not be
        // ours to kill: the reference learnt that a capture owned by its panel dies with the
        // panel, and this session's teardown was killing the selection mid-drag the same way.
        // Admission is nonblocking; the reporter outlives dismissal and is joined only when
        // the completed overlay session is torn down.
        if let Err(error) = screenshot::spawn_detached(&request) {
            self.failure_reporter.submit(
                crate::shared::i18n::tr(self.language, "Unavailable"),
                &error,
                None,
            );
        }
        self.model.dismissed = true;
        OverlayEffect::Dismiss
    }
}

impl ScreenshotFeature {
    /// Abandons a staged capture without remapping the hidden overlay.
    fn cancel_capture(&mut self) -> OverlayEffect {
        if self.pending_request.take().is_some() {
            self.model.dismissed = true;
            return OverlayEffect::Dismiss;
        }
        OverlayEffect::None
    }
}

#[cfg(test)]
pub(super) fn completion_notification(completion: &Completion) -> (&'static str, String) {
    completion_notification_in(crate::shared::i18n::Language::En, completion)
}

pub(super) fn completion_notification_in(
    language: crate::shared::i18n::Language,
    completion: &Completion,
) -> (&'static str, String) {
    use crate::shared::i18n::{Language, tr};
    match completion {
        Completion::Saved(path) => (tr(language, "Screenshot captured"), file_name(path)),
        Completion::SavedButNotCopied { path, error } => (
            tr(language, "Screenshot captured"),
            match language {
                Language::En => format!(
                    "{}\nSaved, but could not copy to clipboard: {error}",
                    file_name(path)
                ),
                Language::Es => format!(
                    "{}\nGuardada, pero no se pudo copiar al portapapeles: {error}",
                    file_name(path)
                ),
            },
        ),
        Completion::Cancelled => (
            tr(language, "Cancelled"),
            tr(language, "No screenshot was captured").into(),
        ),
        Completion::Failed(error) => (tr(language, "Failed"), error.clone()),
    }
}

pub(super) fn completion_path(completion: &Completion) -> Option<&std::path::Path> {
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
    let feature = ScreenshotFeature {
        language: preferences::session_config().language(),
        ..Default::default()
    };
    OverlaySession::with_control(feature, control).run()
}

impl ScreenshotFeature {
    fn now(&self) -> Duration {
        self.opened.elapsed()
    }

    /// How much of the way across the knob is, from fully off to fully on.
    fn cursor_thrown(&self) -> f32 {
        let (from, to) = if self.model.include_cursor {
            (0.0, 1.0)
        } else {
            (1.0, 0.0)
        };
        self.cursor_motion
            .map_or(to, |motion| motion.between(from, to, self.now()))
    }

    /// How long until the knob has arrived, or nothing when it already has.
    fn cursor_remaining(&self) -> Option<Duration> {
        self.cursor_motion
            .and_then(|motion| motion.remaining(self.now()))
    }

    /// How long the cycle may wait while the knob is still crossing.
    ///
    /// One frame, never the rest of the movement. What is left says when the knob ARRIVES, and
    /// waiting that long owes the whole crossing two frames — the one that started it and the
    /// one that lands it. Everything between them would depend on unrelated traffic happening
    /// to wake the loop.
    fn cursor_frame(&self) -> Option<Duration> {
        self.cursor_remaining().map(|left| left.min(motion::FRAME))
    }

    fn dispatch_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        // While a capture is staged the overlay is already hiding, and the only input that
        // still means anything is Escape: abandon it. Anything else arriving in that window is
        // a stray, and read as "a press outside the panel" it would dismiss the session with
        // the request still unlaunched.
        if self.pending_request.is_some() {
            if matches!(
                event,
                SessionInputEvent::Key {
                    input: KeyInput::Action(KeyAction::Dismiss),
                    ..
                }
            ) {
                return self.cancel_capture();
            }
            return OverlayEffect::None;
        }
        match event {
            SessionInputEvent::PointerMoved { x, y } => input::pointer_motion(
                &mut self.model,
                Layout::centered(self.width, self.height),
                x,
                y,
            ),
            SessionInputEvent::PointerLeft => input::pointer_leave(&mut self.model),
            SessionInputEvent::PointerPressed {
                x,
                y,
                button: PointerButton::Left,
                ..
            } => input::pointer_press(
                &mut self.model,
                Layout::centered(self.width, self.height),
                x,
                y,
            ),
            SessionInputEvent::Key { input, .. } => input::key_input(&mut self.model, &input),
            _ => OverlayEffect::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::screenshot::model::Target;
    use std::path::Path;

    #[test]
    fn a_stray_press_cannot_kill_a_staged_capture() {
        // A press arriving while the overlay hides would read as "a press outside the panel"
        // and dismiss the session with the request still unlaunched.
        let mut feature = ScreenshotFeature::default();
        feature.resized(1920, 1080);
        feature.pending_request = Some(Request {
            target: Target::Area,
            include_cursor: false,
            delay_seconds: 0,
            output_name: None,
        });

        let effect = feature.handle_input(SessionInputEvent::PointerPressed {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: 0,
            y: 0,
        });

        assert_eq!(effect, OverlayEffect::None);
        assert!(feature.pending_request.is_some(), "the capture survives");
        // Escape remains the one input that still means something: cancel.
        let effect = feature.handle_input(SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(KeyAction::Dismiss),
            reset_caret: false,
        });
        assert_eq!(effect, OverlayEffect::Dismiss);
        assert!(feature.pending_request.is_none());
    }

    #[test]
    fn the_scrim_did_not_change_what_a_press_outside_the_panel_means() {
        // The tool gained a backdrop. A press outside the panel still closes it, exactly as it did
        // when there was nothing drawn there, and the surface still offers the pointer nothing but
        // its own panel.
        let mut feature = ScreenshotFeature::default();
        feature.resized(1920, 1080);
        let modal = Layout::centered(1920, 1080).modal;
        assert_eq!(feature.panel_bounds(1920, 1080), modal);

        let effect = feature.handle_input(SessionInputEvent::PointerPressed {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: modal.x as i32 - 1,
            y: modal.y as i32 + 1,
        });

        assert_eq!(effect, OverlayEffect::Dismiss);
        assert!(feature.model.dismissed);
    }

    #[test]
    fn panel_bounds_matches_the_rect_hit_testing_already_uses() {
        let feature = ScreenshotFeature::default();

        assert_eq!(
            feature.panel_bounds(1920, 1080),
            Layout::centered(1920, 1080).modal
        );
    }

    #[test]
    fn a_crossing_knob_is_given_frames_rather_than_one_wait_the_length_of_itself() {
        let mut feature = ScreenshotFeature::default();
        feature.resized(1920, 1080);
        feature.model.include_cursor = false;
        feature.cursor_motion = Some(Motion::starting(feature.now(), motion::SHORT));

        let left = feature.cursor_remaining().expect("the knob is crossing");
        let wait = feature.cursor_frame().expect("so the cycle has a deadline");

        // Waiting out the whole crossing owes it two frames — the one that starts it and the one
        // that lands it — and leaves everything between them to unrelated traffic.
        assert!(left > motion::FRAME * 2, "{left:?}");
        assert!(wait <= motion::FRAME, "a {left:?} crossing waits {wait:?}");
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
    fn a_chosen_delay_reaches_the_capture_request() {
        let mut feature = ScreenshotFeature::default();
        feature.resized(1920, 1080);

        // Tab moves to the delay row, then a step along it picks the next option.
        assert_eq!(
            feature.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Action(KeyAction::Tab),
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        );
        assert_eq!(
            feature.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Action(KeyAction::Right {
                    extend: false,
                    by_word: false,
                }),
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        );
        let chosen = feature.model.delay_seconds();
        assert_ne!(chosen, 0);

        feature.model.capture_requested = true;
        feature.start_background(None);
        // The number the row shows is the number the capture waits: a panel that displayed one
        // delay and used another would be lying about the only thing it is timing.
        assert_eq!(
            feature
                .pending_request
                .as_ref()
                .expect("a request is staged")
                .delay_seconds,
            chosen
        );
    }

    #[test]
    fn a_capture_is_staged_until_the_overlay_unmap_completes() {
        // The request waits for the compositor to acknowledge the unmap; only then is the
        // detached process launched, from `overlay_unmapped`.
        let mut feature = ScreenshotFeature::default();
        feature.model.capture_requested = true;

        assert_eq!(
            feature.start_background(Some("DP-1")),
            OverlayBackgroundStart::Hide
        );
        assert!(feature.pending_request.is_some());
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
        // Nothing left to launch: the unmap acknowledgement finds no staged request.
        assert_eq!(feature.overlay_unmapped(), OverlayEffect::None);
    }

    fn dismiss_key() -> SessionInputEvent {
        SessionInputEvent::Key {
            serial: 1,
            input: KeyInput::Action(KeyAction::Dismiss),
            reset_caret: false,
        }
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
