//! Independent long-lived authentication client. No overlay control slot or resident state.
#[cfg(test)]
mod fake_conversation;
#[cfg(test)]
mod interaction_tests;
mod presentation;
mod recovery;
mod scaling;
mod wayland;

use super::{
    input_timing::InputTiming,
    layer_surface::{FramePrep, LayerSurface, prepare_frame},
    overlay::pump::{PumpSource, SessionPump},
    surface_scale::SurfaceScale,
};
use crate::features::authentication::{
    Conversation, Identity, Phase, PromptId, Request,
    layout::{Control as Focus, Layout, TextRows},
};
use crate::platform::{
    polkit::{Agent, Command, Event, Response, Status},
    preferences,
    timer::POLLIN,
    wayland::*,
    xkb::{KeyAction, KeyRepeat, Keyboard},
};
use crate::render::{RenderScene, Renderer};
use crate::shared::ui::{
    CornerRadii, FontStack, Rect, RoundedRect, Text, TextAlignment, TextConstraint, TextOverflow,
    TextStyle, control,
    field::{Field, FieldLead, MASK},
    modal, pill, role,
};
#[cfg(test)]
use crate::shared::ui::{FontWeight, field};
use crate::theme::Theme;
use recovery::{Failure, Recovery};
use std::{
    ffi::c_void,
    ptr,
    time::{Duration, Instant},
};

const STARTUP_LIMIT: Duration = Duration::from_secs(5);
const SHUTDOWN_LIMIT: Duration = Duration::from_millis(500);

/// Presentation and initial focus are independent obligations, not an entry timeout.
#[derive(Default)]
enum RequestTiming {
    #[default]
    Idle,
    Opening {
        presentation: Option<Instant>,
        focus: Option<Instant>,
    },
    Cancelling(Instant),
}
impl RequestTiming {
    fn open(now: Instant) -> Self {
        Self::Opening {
            presentation: Some(now + STARTUP_LIMIT),
            focus: Some(now + STARTUP_LIMIT),
        }
    }
    fn presented(&mut self) {
        if let Self::Opening { presentation, .. } = self {
            *presentation = None;
        }
    }
    fn focused(&mut self) {
        if let Self::Opening { focus, .. } = self {
            *focus = None;
        }
    }
    fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Idle => None,
            Self::Opening {
                presentation,
                focus,
            } => presentation.iter().chain(focus).copied().min(),
            Self::Cancelling(deadline) => Some(*deadline),
        }
    }
}

fn usable_surface_size(surface: &LayerSurface) -> bool {
    surface.physical_size().is_some_and(|(width, height)| {
        (1..=16384).contains(&width)
            && (1..=16384).contains(&height)
            && i64::from(width) * i64::from(height) <= 64 * 1024 * 1024
    })
}

/// One-shot process containment, not a render timer. No State or native pointer is captured.
struct ExitDeadline(std::sync::mpsc::SyncSender<()>);
impl ExitDeadline {
    fn start(limit: Duration) -> Self {
        let (stop, stopped) = std::sync::mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("rhyven-auth-deadline".into())
            .spawn(move || {
                if matches!(
                    stopped.recv_timeout(limit),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    crate::platform::polkit::lifecycle_timeout_exit();
                }
            })
            .is_err()
        {
            crate::platform::polkit::lifecycle_timeout_exit();
        }
        Self(stop)
    }
}
impl Drop for ExitDeadline {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

struct Dialog {
    model: Conversation,
    response: Option<(PromptId, Response)>,
    focus: Focus,
    scroll: usize,
    above_scroll: usize,
    error_scroll: usize,
    scroll_limits: TextRows,
    layout: Option<Layout>,
    focused_once: bool,
    focused: bool,
    hovered: Option<Focus>,
}
/// Only echo-enabled responses may be borrowed as text; hidden input yields mask glyphs alone.
fn response_text(response: Option<&Response>) -> std::borrow::Cow<'_, str> {
    match response {
        Some(response) => match response.echo_text() {
            Some(text) => std::borrow::Cow::Borrowed(text),
            None => std::borrow::Cow::Owned(MASK.repeat(response.characters().min(64))),
        },
        None => std::borrow::Cow::Borrowed(""),
    }
}

impl Dialog {
    /// Propose a new generation, admitting its command before committing any UI state.
    /// Callers separately decide whether preparation is automatic or human-requested.
    fn admit_retry(&mut self, agent: Option<&Agent>) {
        let mut proposed = self.model.clone();
        if let Some(session) = proposed.retry()
            && agent.is_some_and(|agent| {
                agent.status() == Status::Ready
                    && agent
                        .command(Command::Select {
                            session,
                            identity: proposed.selected(),
                        })
                        .is_ok()
            })
        {
            self.model = proposed;
            self.hovered = None;
            self.layout = None;
        }
    }

    fn can_authenticate(&self) -> bool {
        self.response.is_some() || self.model.phase() == &Phase::AttemptFailed
    }

    fn identities_enabled(&self) -> bool {
        self.model.request().identities().len() > 1
            && !matches!(self.model.phase(), Phase::Cancelling | Phase::Finished(_))
    }

    fn shapes(&self, layout: Layout, palette: &crate::theme::Palette) -> Vec<RoundedRect> {
        let checking = self.model.phase() == &Phase::Submitted;
        let (cancel_fill, cancel_ink) =
            presentation::cancel_colors(checking, self.hovered == Some(Focus::Cancel), palette);
        let (continue_fill, continue_ink) = presentation::continue_colors(
            self.can_authenticate(),
            self.hovered == Some(Focus::Continue),
            palette,
        );
        let field_focused = self.focus == Focus::Response;
        let mut field = Field::new(layout.response, FieldLead::Plain)
            .focused(field_focused)
            .rounded_rect(palette);
        if self.hovered == Some(Focus::Response) {
            field.fill = if field_focused {
                role::focused_field_hover(palette)
            } else {
                role::neutral_hover(palette)
            };
        }
        let mut shapes = vec![
            RoundedRect::new(
                layout.card,
                CornerRadii::all(modal::RADIUS),
                palette.background,
            ),
            field,
            control::focused(
                pill::capsule(layout.cancel, cancel_fill),
                !checking && self.focus == Focus::Cancel,
                cancel_ink,
            ),
            control::focused(
                pill::capsule(layout.proceed, continue_fill),
                self.can_authenticate() && self.focus == Focus::Continue,
                continue_ink,
            ),
        ];
        if self.model.request().identities().len() > 1 {
            let fill = if self.hovered == Some(Focus::Identity) {
                role::neutral_hover(palette)
            } else {
                palette.surface
            };
            shapes.push(control::focused(
                pill::capsule(layout.identity, fill),
                self.identities_enabled() && self.focus == Focus::Identity,
                palette.primary,
            ));
        }
        for (limit, bounds, offset) in [
            (self.scroll_limits.body, layout.body, self.scroll),
            (self.scroll_limits.above, layout.above, self.above_scroll),
            (self.scroll_limits.error, layout.error, self.error_scroll),
        ] {
            if limit > 0 {
                let thumb = (bounds.height * 0.25).max(4.0);
                let top =
                    bounds.y + (bounds.height - thumb) * offset.min(limit) as f32 / limit as f32;
                shapes.push(RoundedRect::new(
                    Rect::new(bounds.x + bounds.width + 4.0, top, 2.0, thumb),
                    CornerRadii::all(1.0),
                    palette.text_muted,
                ));
            }
        }
        let focused = match self.focus {
            Focus::Body => Some((layout.body, palette.text)),
            Focus::Above => Some((layout.above, palette.info)),
            Focus::Error => Some((layout.error, palette.danger)),
            _ => None,
        };
        if let Some((bounds, color)) = focused {
            shapes.push(RoundedRect::new(
                Rect::new(
                    bounds.x + 16.0,
                    bounds.y + bounds.height - 2.0,
                    (bounds.width - 32.0).max(0.0),
                    2.0,
                ),
                CornerRadii::all(1.0),
                color,
            ));
        }
        shapes
    }

    fn new(request: Request, uid: u32) -> Self {
        Self {
            model: Conversation::new(request, Identity(uid)),
            response: None,
            focus: Focus::Response,
            scroll: 0,
            above_scroll: 0,
            error_scroll: 0,
            scroll_limits: Default::default(),
            layout: None,
            focused_once: false,
            focused: false,
            hovered: None,
        }
    }
    fn lose_focus(&mut self) -> bool {
        let cancel =
            self.focused_once && self.focused && !matches!(self.model.phase(), Phase::Finished(_));
        self.focused = false;
        self.hovered = None;
        if cancel {
            self.response = None;
        }
        cancel
    }
    fn tab(&mut self, backwards: bool) {
        let order: Vec<_> = [
            (Focus::Identity, self.identities_enabled()),
            (Focus::Body, self.scroll_limits.body > 0),
            (Focus::Above, self.scroll_limits.above > 0),
            (Focus::Response, self.response.is_some()),
            (Focus::Error, self.scroll_limits.error > 0),
            (Focus::Cancel, true),
            (Focus::Continue, self.can_authenticate()),
        ]
        .into_iter()
        .filter_map(|(control, enabled)| enabled.then_some(control))
        .collect();
        let index = order
            .iter()
            .position(|focus| *focus == self.focus)
            .unwrap_or(if backwards { 0 } else { order.len() - 1 });
        self.focus = order[(index + if backwards { order.len() - 1 } else { 1 }) % order.len()];
    }

    fn control_at(&self, x: i32, y: i32) -> Option<Focus> {
        if matches!(self.model.phase(), Phase::Cancelling) {
            return None;
        }
        let layout = self.layout?;
        if self.model.phase() == &Phase::AttemptFailed
            && layout.proceed.contains(x as f32, y as f32)
        {
            return Some(Focus::Continue);
        }
        for (limit, bounds, control) in [
            (self.scroll_limits.body, layout.body, Focus::Body),
            (self.scroll_limits.above, layout.above, Focus::Above),
            (self.scroll_limits.error, layout.error, Focus::Error),
        ] {
            if limit > 0 && bounds.contains(x as f32, y as f32) {
                return Some(control);
            }
        }
        layout.control_at(x, y, self.response.is_some(), self.identities_enabled())
    }

    fn scroll_text(&mut self, control: Focus, down: bool, amount: usize) {
        let offset = match control {
            Focus::Above => &mut self.above_scroll,
            Focus::Error => &mut self.error_scroll,
            _ => &mut self.scroll,
        };
        *offset = if down {
            offset.saturating_add(amount)
        } else {
            offset.saturating_sub(amount)
        };
    }
}

struct Output {
    name: u32,
    raw: *mut wl_output,
    scale: i32,
}
struct State {
    display: *mut wl_display,
    egl: crate::render::EglSession,
    registry: *mut wl_registry,
    compositor: *mut wl_compositor,
    compositor_name: Option<u32>,
    shell: *mut zwlr_layer_shell_v1,
    shell_name: Option<u32>,
    shell_version: u32,
    seat: *mut wl_seat,
    seat_name: Option<u32>,
    keyboard: *mut wl_keyboard,
    pointer: *mut wl_pointer,
    cursor_manager: *mut wp_cursor_shape_manager_v1,
    cursor_name: Option<u32>,
    cursor_device: *mut wp_cursor_shape_device_v1,
    xkb: Option<Keyboard>,
    repeat_info: Option<KeyRepeat>,
    repeat: Option<(u32, Instant)>,
    outputs: Vec<Output>,
    selected_output: Option<u32>,
    output_ready: bool,
    surface: LayerSurface,
    scaling: scaling::Scaling,
    pointer_position: Option<(i32, i32)>,
    pointer_serial: Option<u32>,
    cursor_announced: Option<(u32, u32)>,
    started: Instant,
    // Blink only: never call start_repeat with authentication input.
    caret: InputTiming,
    sync: *mut wl_callback,
    sync_done: bool,
    failure: Option<&'static str>,
    log: crate::platform::log::Log,
    local_teardown: bool,
    agent: Option<Agent>,
    dialog: Option<Dialog>,
    // Native request IDs increase for this agent lifetime, independently of retained cards.
    last_terminal: u64,
    theme: Theme,
    language: crate::shared::i18n::Language,
    timing: RequestTiming,
    uid: u32,
}

/// Sanitize only this command's child environment, without a bypass marker or global mutation.
pub(crate) fn run() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    if std::env::var_os("POLKIT_DEBUG").is_some() || std::env::var_os("G_DBUS_DEBUG").is_some() {
        // Reached through `/proc/self/exe` rather than `current_exe()`, which resolves the symlink
        // as a path and fails with `(deleted)` after an in-place upgrade.
        let mut child = clean_command(std::path::Path::new("/proc/self/exe"));
        let _error = child.exec();
        return Err("cannot restart rhyven polkit with a safe diagnostics environment".into());
    }
    let mut recovery = Recovery::default();
    loop {
        match run_once() {
            Ok(()) => return Ok(()),
            Err(failure) => {
                let Some(delay) = recovery.next_delay(&failure) else {
                    return Err(failure.message().into());
                };
                crate::platform::log::line(
                    crate::platform::log::Level::State,
                    "polkit.recovery",
                    &format!(
                        "{}; session cleaned up, retrying in {}s",
                        failure.message(),
                        delay.as_secs()
                    ),
                );
                // This is outside the live event loop: run_once has dropped every native
                // owner, channel and Wayland object. Never replace a still-running worker.
                std::thread::sleep(delay);
            }
        }
    }
}

fn run_once() -> Result<(), Failure> {
    let startup_deadline = ExitDeadline::start(Duration::from_secs(15));
    let mut state = Box::new(State::new(
        preferences::current_theme(),
        crate::platform::polkit::current_uid(),
    ));
    state.language = preferences::session_config().language();
    let result = state.run_session(startup_deadline);
    let shutdown_deadline = ExitDeadline::start(Duration::from_secs(2));
    if result.is_err() {
        state.local_teardown = true;
    }
    state.cancel();
    state.close_surface();
    let cleaned = state
        .agent
        .as_ref()
        .is_none_or(|agent| agent.shutdown(SHUTDOWN_LIMIT));
    drop(state);
    drop(shutdown_deadline);
    if !cleaned {
        Err("authentication backend cleanup timed out; exiting this process".into())
    } else {
        result
    }
}

fn clean_command(executable: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new(executable);
    command.arg("polkit");
    crate::platform::polkit::sanitize_command(&mut command);
    command
}

impl State {
    fn new(theme: Theme, uid: u32) -> Self {
        let mut egl = crate::render::EglSession::default();
        egl.set_ui_font_family(
            crate::platform::preferences::session_config()
                .font_family()
                .map(str::to_owned),
        );
        Self {
            display: ptr::null_mut(),
            egl,
            registry: ptr::null_mut(),
            compositor: ptr::null_mut(),
            compositor_name: None,
            shell: ptr::null_mut(),
            shell_name: None,
            shell_version: 0,
            seat: ptr::null_mut(),
            seat_name: None,
            keyboard: ptr::null_mut(),
            pointer: ptr::null_mut(),
            cursor_manager: ptr::null_mut(),
            cursor_name: None,
            cursor_device: ptr::null_mut(),
            xkb: None,
            repeat_info: None,
            repeat: None,
            outputs: Vec::new(),
            selected_output: None,
            output_ready: false,
            surface: LayerSurface::default(),
            scaling: scaling::Scaling::default(),
            pointer_position: None,
            pointer_serial: None,
            cursor_announced: None,
            started: Instant::now(),
            caret: InputTiming::default(),
            sync: ptr::null_mut(),
            sync_done: false,
            failure: None,
            log: crate::platform::log::Log::default(),
            local_teardown: false,
            agent: None,
            dialog: None,
            last_terminal: 0,
            theme,
            language: crate::shared::i18n::Language::En,
            timing: RequestTiming::Idle,
            uid,
        }
    }
    fn data(&mut self) -> *mut c_void {
        (self as *mut Self).cast()
    }
    fn run_session(&mut self, startup_deadline: ExitDeadline) -> Result<(), Failure> {
        let pump = SessionPump::new()?;
        let deadline = Instant::now() + STARTUP_LIMIT;
        // SAFETY: this thread exclusively owns display/proxies; self is boxed for listener lifetime.
        unsafe {
            self.display = wl_display_connect(ptr::null());
            if self.display.is_null() {
                return Err("rhyven polkit cannot connect to Wayland".into());
            }
            self.registry = display_get_registry(self.display);
            if self.registry.is_null() {
                return Err("cannot allocate authentication registry".into());
            }
            add_listener(self.registry.cast(), &wayland::REGISTRY, self.data())?;
        }
        for _ in 0..2 {
            self.sync_done = false;
            unsafe {
                self.sync = display_sync(self.display);
                if self.sync.is_null() {
                    return Err("cannot allocate authentication startup barrier".into());
                }
                add_listener(self.sync.cast(), &wayland::SYNC, self.data())?;
            }
            loop {
                if self.sync_done {
                    break;
                }
                self.check()?;
                let remaining = deadline
                    .checked_duration_since(Instant::now())
                    .ok_or("rhyven polkit Wayland startup timed out")?;
                pump.arm_after(remaining)?;
                unsafe {
                    pump.wait(self.display, &[])?;
                }
            }
        }
        self.check()?;
        if self.compositor.is_null() || self.shell.is_null() {
            return Err("rhyven polkit requires wl_compositor v3 and zwlr_layer_shell_v1".into());
        }
        if self.keyboard.is_null() || self.outputs.is_empty() {
            return Err("rhyven polkit requires an output and keyboard seat".into());
        }
        // Probe EGL before native registration, without creating or mapping an idle surface.
        drop(unsafe { Renderer::new(&mut self.egl, self.display) }?);
        self.agent = Some(Agent::start().map_err(str::to_owned)?);
        let deadline = Instant::now() + STARTUP_LIMIT;
        loop {
            self.check()?;
            let agent = self
                .agent
                .as_ref()
                .ok_or("authentication backend missing")?;
            match agent.status() {
                Status::Ready => break,
                Status::Starting => {}
                Status::AuthorityLost => {
                    return Err(Failure::AuthorityLost {
                        healthy_for: Duration::ZERO,
                    });
                }
                Status::Failed => return Err(Failure::RegistrationFailed),
                _ => return Err("authentication backend stopped during registration".into()),
            }
            pump.arm_after(
                deadline
                    .checked_duration_since(Instant::now())
                    .ok_or("authentication agent registration timed out")?,
            )?;
            let fd = agent.fd();
            unsafe {
                pump.wait(self.display, &[PumpSource { fd, events: POLLIN }])?;
            }
            if let Some(agent) = &self.agent {
                agent.drain_wake();
            }
        }
        drop(startup_deadline);
        let healthy_since = Instant::now();
        crate::platform::log::line(
            crate::platform::log::Level::State,
            "polkit.ready",
            "authentication agent registered",
        );
        loop {
            self.check()?;
            let status = self.agent.as_ref().map(Agent::status);
            if status != Some(Status::Ready) {
                return Err(match status {
                    Some(Status::AuthorityLost) => Failure::AuthorityLost {
                        healthy_for: healthy_since.elapsed(),
                    },
                    Some(Status::Overloaded) => "authentication event budget exceeded".into(),
                    _ => "authentication backend stopped".into(),
                });
            }
            self.backend_events()?;
            self.check()?;
            let now = Instant::now();
            self.advance_timing(now)?;
            if let Some((key, due)) = self.repeat
                && now >= due
            {
                let repeatable = self.press(key);
                self.repeat = self.repeat_info.filter(|_| repeatable).map(|info| {
                    (
                        key,
                        now + Duration::from_secs_f64(
                            1.0 / f64::from(info.rate_per_second.clamp(1, 120)),
                        ),
                    )
                });
            }
            self.advance_caret(now);
            self.refresh_hover();
            self.draw()?;
            self.update_cursor();
            if let Some(deadline) = self.next_deadline() {
                pump.arm_after(deadline.saturating_duration_since(Instant::now()))?;
            } else {
                pump.disarm();
            }
            let agent = self
                .agent
                .as_ref()
                .ok_or("authentication backend missing")?;
            unsafe {
                pump.wait(
                    self.display,
                    &[PumpSource {
                        fd: agent.fd(),
                        events: POLLIN,
                    }],
                )?;
            }
            if let Some(agent) = &self.agent {
                agent.drain_wake();
            }
        }
    }
    fn check(&self) -> Result<(), String> {
        self.failure.map_or(Ok(()), |error| Err(error.into()))
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.timing
            .deadline()
            .into_iter()
            .chain(self.repeat.map(|(_, due)| due))
            .chain(self.caret.next_deadline().map(|due| self.started + due))
            .min()
    }

    fn sync_caret(&mut self, now: Instant, reset: bool) {
        let editable = self.output_ready
            && self
                .dialog
                .as_ref()
                .is_some_and(|d| d.focused && d.focus == Focus::Response && d.response.is_some());
        let now = now.saturating_duration_since(self.started);
        let changed = if !editable {
            self.caret.focus_lost()
        } else if !self.caret.is_focused() {
            self.caret.focus_gained(now)
        } else {
            reset && self.caret.reset_after_editor_input(now)
        };
        if changed {
            self.surface.pacing.mark_dirty();
        }
    }

    fn advance_caret(&mut self, now: Instant) {
        self.sync_caret(now, false);
        if self
            .caret
            .on_timer(now.saturating_duration_since(self.started))
            .caret_visibility_changed
        {
            self.surface.pacing.mark_dirty();
        }
    }

    fn refresh_hover(&mut self) -> bool {
        let Some(dialog) = &mut self.dialog else {
            return false;
        };
        let hovered = self
            .pointer_position
            .filter(|_| self.output_ready)
            .and_then(|(x, y)| dialog.control_at(x, y));
        if dialog.hovered == hovered {
            return false;
        }
        dialog.hovered = hovered;
        self.surface.pacing.mark_dirty();
        true
    }

    fn clear_pointer(&mut self) {
        self.pointer_position = None;
        self.pointer_serial = None;
        self.cursor_announced = None;
        self.refresh_hover();
    }

    fn cursor_request(&self) -> Option<(u32, u32)> {
        let serial = self.pointer_serial?;
        let shape = match self.dialog.as_ref().and_then(|d| d.hovered) {
            Some(Focus::Response) => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT,
            Some(_) => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER,
            None => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT,
        };
        Some((serial, shape))
    }

    fn update_cursor(&mut self) {
        let Some(request) = self.cursor_request() else {
            return;
        };
        if self.failure.is_some()
            || self.cursor_device.is_null()
            || self.cursor_announced == Some(request)
        {
            return;
        }
        // SAFETY: this live pointer device uses only the current surface's pointer-enter serial.
        unsafe {
            cursor_shape_device_set_shape(self.cursor_device, request.0, request.1);
        }
        self.cursor_announced = Some(request);
    }

    fn begin_output_selection(&mut self) -> Result<(), String> {
        if self.outputs.is_empty() {
            return Err("no authentication output".into());
        }
        // Like OverlaySession::run: null output asks the compositor afresh for each new role.
        // Hyprland selects its focused monitor; other compositors define their own choice.
        self.clear_pointer();
        self.caret.focus_lost();
        self.selected_output = None;
        self.output_ready = false;
        self.surface.scale = SurfaceScale::Integer(1);
        Ok(())
    }

    /// Adopt only the first entered output; never carry credentials onto a different one.
    fn entered_output(&mut self, raw: *mut wl_output) -> Result<i32, &'static str> {
        let output = self
            .outputs
            .iter()
            .find(|output| output.raw == raw)
            .ok_or("authentication surface entered an unknown output")?;
        if self
            .selected_output
            .is_some_and(|selected| selected != output.name)
        {
            return Err("authentication surface changed output during a request");
        }
        self.selected_output = Some(output.name);
        self.output_ready = false;
        self.update_scale()?;
        if self.surface.configured && !usable_surface_size(&self.surface) {
            return Err("authentication buffer size budget exceeded");
        }
        self.surface.pacing.mark_dirty();
        Ok(self.surface.scale.buffer_scale())
    }
    fn fail(&mut self, error: &'static str) {
        self.failure.get_or_insert(error);
        self.cancel();
    }
    fn cancel(&mut self) {
        self.cancel_at(Instant::now());
    }
    /// Losing presentation invalidates this request, not the native listener. Keep the
    /// cancellation deadline and admission fence until native terminal cleanup acknowledges it.
    fn presentation_lost(&mut self, reason: &'static str) {
        self.log.state("polkit.presentation", reason);
        self.cancel();
        self.close_surface();
    }
    fn cancel_at(&mut self, now: Instant) {
        self.repeat = None;
        self.caret.focus_lost();
        self.clear_pointer();
        if let Some(dialog) = &self.dialog
            && matches!(dialog.model.phase(), Phase::Finished(_))
        {
            self.dialog = None;
            self.timing = RequestTiming::Idle;
            self.close_surface();
        }
        if let Some(dialog) = &mut self.dialog {
            if let Some((_, response)) = &mut dialog.response {
                response.clear();
            }
            dialog.response = None;
            dialog.focused = false;
            if let Some(id) = dialog.model.cancel() {
                self.timing = RequestTiming::Cancelling(now + STARTUP_LIMIT);
                if let Some(agent) = &self.agent {
                    agent.cancel(id);
                }
            }
            self.surface.pacing.mark_dirty();
        }
        if let Some(xkb) = &mut self.xkb {
            xkb.reset_composition();
        }
    }
    fn advance_timing(&mut self, now: Instant) -> Result<(), String> {
        match self.timing {
            RequestTiming::Opening {
                presentation: Some(deadline),
                ..
            } if now >= deadline => {
                self.log.state(
                    "polkit.presentation",
                    "request cancelled: presentation timed out",
                );
                self.cancel_at(now);
            }
            RequestTiming::Opening {
                focus: Some(deadline),
                ..
            } if now >= deadline => self.cancel_at(now),
            RequestTiming::Cancelling(deadline) if now >= deadline => {
                return Err("authentication cancellation deadline expired".into());
            }
            _ => {}
        }
        if matches!(self.timing, RequestTiming::Cancelling(_)) {
            self.close_surface();
        }
        Ok(())
    }
    fn enter_focus(&mut self, now: Instant) {
        if self.advance_timing(now).is_err() {
            self.fail("authentication readiness deadline expired");
            return;
        }
        if let Some(dialog) = &mut self.dialog
            && !matches!(dialog.model.phase(), Phase::Cancelling)
        {
            dialog.focused = true;
            dialog.focused_once = true;
            self.timing.focused();
        }
        self.sync_caret(now, true);
        self.keyboard_state_changed();
    }

    fn caps_lock_visible(&self) -> bool {
        self.dialog
            .as_ref()
            .is_some_and(|d| d.focused && matches!(d.model.phase(), Phase::Prompt { .. }))
            && self.xkb.as_ref().is_some_and(Keyboard::caps_lock_active)
    }

    fn keyboard_state_changed(&mut self) {
        if let Some(dialog) = &mut self.dialog {
            dialog.layout = None;
            dialog.above_scroll = 0;
            self.surface.pacing.mark_dirty();
        }
    }

    fn leave_focus(&mut self) {
        if self.dialog.as_mut().is_some_and(Dialog::lose_focus) {
            self.cancel();
        }
    }
    fn backend_events(&mut self) -> Result<(), String> {
        self.backend_events_with(Self::open_surface)
    }
    /// Only surface allocation varies; admission, commands and terminal cleanup stay here.
    fn backend_events_with(
        &mut self,
        mut open_surface: impl FnMut(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some((id, outcome)) = self.agent.as_ref().and_then(Agent::terminal) {
            if id.0 <= self.last_terminal {
                return Err("stale authentication terminal result".into());
            }
            let mut unseen = None;
            let mut was_cancelling = self
                .dialog
                .as_ref()
                .is_some_and(|dialog| matches!(dialog.model.phase(), Phase::Cancelling));
            // The terminal slot has priority, but public notices sent before completion still
            // belong to this result. Reconcile a queued request without selecting an identity
            // or replaying prompts: native completion can precede its first presentation.
            if let Some(agent) = &self.agent {
                while let Some(event) = agent.event() {
                    if let Event::Request(request) = event {
                        if request.id != id
                            || unseen.is_some()
                            || self.dialog.as_ref().is_some_and(|d| {
                                !matches!(d.model.phase(), Phase::Finished(_))
                                    || d.model.request().id == id
                            })
                        {
                            return Err("overlapping authentication request".into());
                        }
                        unseen = Some(Dialog::new(request, self.uid));
                        continue;
                    }
                    if let Event::Notice {
                        session,
                        error: true,
                        text,
                    } = event
                        && session.request == id
                        && !text.as_str().is_empty()
                        && let Some(dialog) = unseen.as_mut().or(self.dialog.as_mut())
                    {
                        dialog.model.inform(session, true, text);
                    }
                }
            }
            if let Some(dialog) = unseen {
                if matches!(
                    outcome,
                    crate::features::authentication::Outcome::Cancelled
                        | crate::features::authentication::Outcome::Authenticated
                ) {
                    // No card for this request ever existed. Its completion cannot dismiss or
                    // change an earlier ended card. Nothing is drained after releasing admission.
                    self.last_terminal = id.0;
                    if let Some(agent) = &self.agent {
                        agent.acknowledge(id);
                    }
                    return Ok(());
                }
                // A terminal error still needs its own request context, never the old card's.
                self.cancel();
                self.dialog = Some(dialog);
                open_surface(self)?;
                was_cancelling |= self
                    .dialog
                    .as_ref()
                    .is_some_and(|dialog| matches!(dialog.model.phase(), Phase::Cancelling));
            }
            if self.dialog.is_none() {
                return Err("stale authentication terminal result".into());
            }
            if let Some(dialog) = &mut self.dialog
                && !dialog.model.finish(id, outcome)
            {
                return Err("stale authentication terminal result".into());
            }
            self.last_terminal = id.0;
            self.repeat = None;
            self.caret.focus_lost();
            if let Some(xkb) = &mut self.xkb {
                xkb.reset_composition();
            }
            if !was_cancelling
                && matches!(
                    outcome,
                    crate::features::authentication::Outcome::Failed
                        | crate::features::authentication::Outcome::ResourceLimit
                )
                && let Some(dialog) = &mut self.dialog
            {
                if let Some((_, response)) = &mut dialog.response {
                    response.clear();
                }
                dialog.response = None;
                dialog.focus = Focus::Cancel;
                dialog.hovered = None;
                dialog.layout = None;
                dialog.above_scroll = 0;
                dialog.error_scroll = 0;
                self.surface.pacing.mark_dirty();
                // Native completion and retained error presentation have separate lifetimes.
                // Admission may publish a new Request immediately: never drain after this ack.
                if let Some(agent) = &self.agent {
                    agent.acknowledge(id);
                }
                return Ok(());
            }
            self.dialog = None;
            self.timing = RequestTiming::Idle;
            self.close_surface();
            if let Some(agent) = &self.agent {
                agent.acknowledge(id);
            }
            return Ok(());
        }
        for _ in 0..16 {
            let Some(event) = self.agent.as_ref().and_then(Agent::event) else {
                break;
            };
            match event {
                Event::AttemptFailed {
                    session,
                    response_submitted,
                } => {
                    if let Some(dialog) = &mut self.dialog
                        && dialog.model.attempt_failed(session)
                    {
                        if let Some((_, response)) = &mut dialog.response {
                            response.clear();
                        }
                        dialog.response = None;
                        dialog.focus = Focus::Continue;
                        dialog.hovered = None;
                        dialog.layout = None;
                        dialog.error_scroll = 0;
                        if response_submitted {
                            dialog.model.prepare();
                        }
                        self.repeat = None;
                        self.caret.focus_lost();
                        if let Some(xkb) = &mut self.xkb {
                            xkb.reset_composition();
                        }
                    }
                }
                Event::Request(request) => {
                    if request.id.0 <= self.last_terminal {
                        return Err("stale authentication request".into());
                    }
                    if let Some(dialog) = &self.dialog {
                        if !matches!(dialog.model.phase(), Phase::Finished(_))
                            || request.id == dialog.model.request().id
                        {
                            return Err("overlapping authentication request".into());
                        }
                        // Retire the ended card before installing a fresh per-request surface.
                        // Its terminal was acknowledged already; this is presentation cleanup only.
                        self.cancel();
                    }
                    let dialog = Dialog::new(request, self.uid);
                    let command = Command::Select {
                        session: dialog.model.session(),
                        identity: dialog.model.selected(),
                    };
                    self.dialog = Some(dialog);
                    open_surface(self)?;
                    if self
                        .dialog
                        .as_ref()
                        .is_some_and(|dialog| matches!(dialog.model.phase(), Phase::Cancelling))
                    {
                        continue;
                    }
                    if self
                        .agent
                        .as_ref()
                        .is_none_or(|agent| agent.command(command).is_err())
                    {
                        self.cancel();
                    }
                }
                Event::Prompt { id, text, echo } => {
                    if let Some(dialog) = &mut self.dialog
                        && dialog.model.prompt(id, text, echo)
                    {
                        self.repeat = None;
                        dialog.response = Some((
                            id,
                            Response::new(echo)
                                .ok_or("cannot protect authentication input memory")?,
                        ));
                        dialog.focus = Focus::Response;
                        dialog.hovered = None;
                        // A new question must not inherit an old actionable hit region.
                        dialog.layout = None;
                        dialog.above_scroll = usize::MAX;
                        if let Some(xkb) = &mut self.xkb {
                            xkb.reset_composition();
                        }
                    }
                }
                Event::Notice {
                    session,
                    error,
                    text,
                } => {
                    if let Some(dialog) = &mut self.dialog
                        && dialog.model.inform(session, error, text)
                    {
                        dialog.above_scroll = 0;
                        dialog.error_scroll = 0;
                    }
                }
            }
            self.surface.pacing.mark_dirty();
            self.sync_caret(Instant::now(), true);
        }
        self.prepare_next_prompt();
        if let Some(extra) = self.agent.as_ref().and_then(Agent::enrichment)
            && let Some(dialog) = &mut self.dialog
            && dialog.model.enrich(extra)
        {
            dialog.layout = None;
            dialog.scroll = 0;
            self.surface.pacing.mark_dirty();
        }
        Ok(())
    }

    /// One admission attempt per event-loop wake; native command consumption wakes a full queue.
    fn prepare_next_prompt(&mut self) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        if dialog.model.phase() != &Phase::Preparing {
            return;
        }
        dialog.admit_retry(self.agent.as_ref());
    }

    fn open_surface(&mut self) -> Result<(), String> {
        if self.keyboard.is_null() || self.outputs.is_empty() {
            self.presentation_lost("request cancelled: keyboard or output unavailable");
            return Ok(());
        }
        self.begin_output_selection()?;
        // SAFETY: globals are live, and this new surface has no role or attached buffer yet.
        unsafe {
            self.surface.surface = compositor_create_surface(self.compositor);
            if self.surface.surface.is_null() {
                return Err("cannot create authentication surface".into());
            }
            add_listener(self.surface.surface.cast(), &wayland::SURFACE, self.data())?;
            self.create_scaling();
            self.surface.layer = layer_shell_get_surface(
                self.shell,
                self.surface.surface,
                ptr::null_mut(),
                LAYER_OVERLAY,
                self.shell_version,
            );
            if self.surface.surface.is_null() || self.surface.layer.is_null() {
                return Err("cannot create authentication surface".into());
            }
            add_listener(self.surface.layer.cast(), &wayland::LAYER, self.data())?;
            layer_set_size(self.surface.layer, 0, 0);
            layer_set_anchor(
                self.surface.layer,
                ANCHOR_TOP | ANCHOR_BOTTOM | ANCHOR_LEFT | ANCHOR_RIGHT,
            );
            layer_set_exclusive_zone(self.surface.layer, -1);
            layer_set_keyboard_interactivity(self.surface.layer, KEYBOARD_EXCLUSIVE);
            surface_set_buffer_scale(self.surface.surface, 1);
            // Default input region covers the entire backdrop, including transparent pixels.
            surface_commit(self.surface.surface);
        }
        self.timing = RequestTiming::open(Instant::now());
        Ok(())
    }
    fn close_surface(&mut self) {
        self.retire_scaling(self.local_teardown);
        self.clear_pointer();
        self.caret.focus_lost();
        self.selected_output = None;
        self.output_ready = false;
        // SAFETY: destroy rendering resources before their Wayland surface. After global or
        // connection loss send no destructor requests; disconnect will remove server resources.
        unsafe {
            if self.local_teardown {
                self.surface.renderer.take();
                proxy_destroy(self.surface.frame.cast());
                proxy_destroy(self.surface.layer.cast());
                proxy_destroy(self.surface.surface.cast());
                self.surface = LayerSurface::default();
            } else {
                self.surface.destroy(false);
            }
        }
    }
    fn action(&mut self, action: KeyAction) {
        self.action_at(action, Instant::now());
    }

    fn action_at(&mut self, action: KeyAction, now: Instant) {
        self.repeat = None;
        if let Some(xkb) = &mut self.xkb {
            xkb.reset_composition();
        }
        if action == KeyAction::Dismiss {
            self.cancel_at(now);
            return;
        }
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        match action {
            KeyAction::Tab => dialog.tab(false),
            KeyAction::Backtab => dialog.tab(true),
            KeyAction::Up | KeyAction::Down if dialog.focus == Focus::Identity => {
                let choices = dialog.model.request().identities();
                let index = choices
                    .iter()
                    .position(|id| *id == dialog.model.selected())
                    .unwrap_or(0);
                let next = if action == KeyAction::Up {
                    (index + choices.len() - 1) % choices.len()
                } else {
                    (index + 1) % choices.len()
                };
                let identity = choices[next];
                let mut proposed = dialog.model.clone();
                if let Some(session) = proposed.select(identity)
                    && self.agent.as_ref().is_some_and(|agent| {
                        agent.command(Command::Select { session, identity }).is_ok()
                    })
                {
                    dialog.model = proposed;
                    dialog.response = None;
                    dialog.hovered = None;
                    dialog.layout = None;
                    if let Some(xkb) = &mut self.xkb {
                        xkb.reset_composition();
                    }
                }
            }
            KeyAction::Up => dialog.scroll_text(dialog.focus, false, 1),
            KeyAction::Down => dialog.scroll_text(dialog.focus, true, 1),
            KeyAction::Backspace { .. } if dialog.focus == Focus::Response => {
                if let Some((_, response)) = &mut dialog.response {
                    response.backspace();
                }
            }
            KeyAction::Activate if dialog.focus == Focus::Cancel => {
                self.dialog = Some(dialog);
                self.cancel_at(now);
                return;
            }
            KeyAction::Activate
                if dialog.focus == Focus::Continue
                    && dialog.model.phase() == &Phase::AttemptFailed =>
            {
                dialog.admit_retry(self.agent.as_ref());
            }
            KeyAction::Activate if matches!(dialog.focus, Focus::Response | Focus::Continue) => {
                if let Some((prompt, response)) = dialog.response.take()
                    && let Some(agent) = &self.agent
                {
                    match agent.command(Command::Respond { prompt, response }) {
                        Ok(()) => {
                            dialog.model.submitted(prompt);
                        }
                        Err(Command::Respond { prompt, response }) => {
                            dialog.response = Some((prompt, response))
                        }
                        Err(Command::Select { .. }) => {}
                    }
                }
            }
            _ => {}
        }
        self.dialog = Some(dialog);
        self.sync_caret(now, matches!(action, KeyAction::Backspace { .. }));
        self.refresh_hover();
        self.surface.pacing.mark_dirty();
    }
    fn click(&mut self, x: i32, y: i32) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let Some(control) = dialog.control_at(x, y) else {
            return;
        };
        let changed = dialog.focus != control;
        dialog.focus = control;
        match control {
            Focus::Cancel | Focus::Continue => self.action(KeyAction::Activate),
            Focus::Identity => self.action(KeyAction::Down),
            Focus::Response => self.sync_caret(Instant::now(), true),
            Focus::Body | Focus::Above | Focus::Error => {}
        }
        if changed {
            self.surface.pacing.mark_dirty();
        }
    }
    fn press(&mut self, key: u32) -> bool {
        if self.failure.is_some()
            || !self.output_ready
            || !self.surface.configured
            || self.surface.renderer.is_none()
            || !self.dialog.as_ref().is_some_and(|dialog| dialog.focused)
        {
            return false;
        }
        let Some(mut xkb) = self.xkb.take() else {
            return false;
        };
        let mut inserted = false;
        let action = xkb.private_input(key, |text| inserted = self.insert_text(text));
        self.xkb = Some(xkb);
        if let Some(action) = action {
            self.action(action);
        }
        self.surface.pacing.mark_dirty();
        inserted
            || matches!(
                action,
                Some(KeyAction::Backspace { .. } | KeyAction::Up | KeyAction::Down)
            )
    }
    /// Consumes a borrowed input-library fragment without an ordinary response string.
    fn insert_text(&mut self, text: &str) -> bool {
        self.insert_text_at(text, Instant::now())
    }

    fn insert_text_at(&mut self, text: &str, now: Instant) -> bool {
        let inserted = self.dialog.as_mut().is_some_and(|dialog| {
            dialog.focus == Focus::Response
                && dialog
                    .response
                    .as_mut()
                    .is_some_and(|(_, response)| response.insert(text))
        });
        if inserted {
            self.sync_caret(now, true);
        }
        inserted
    }
    fn draw(&mut self) -> Result<(), String> {
        if self.dialog.is_none() || !self.surface.can_render() {
            return Ok(());
        }
        let data = self.data();
        // SAFETY: LayerSurface owns configure/frame eligibility and all callback resources.
        let prepared = unsafe {
            prepare_frame(
                &mut self.surface,
                &mut self.egl,
                self.display,
                &wayland::FRAME,
                data,
                Duration::ZERO,
            )
        };
        let FramePrep::Ready { width, height } = prepared else {
            return if matches!(prepared, FramePrep::RendererLost) {
                Err("authentication renderer unavailable".into())
            } else {
                Ok(())
            };
        };
        let column_width = Layout::column_width(self.surface.width);
        if column_width <= 0.0 {
            return Err("authentication output has no room for readable controls".into());
        }
        let caps_lock = self.caps_lock_visible();
        let dialog = self
            .dialog
            .as_mut()
            .ok_or("authentication dialog missing")?;
        let palette = self.theme.palette;
        let scale = self.surface.scale.factor();
        let identities = dialog.model.request().identities().len() > 1;
        let identity = if identities {
            format!("{}  ↑↓", dialog.model.account_label())
        } else {
            String::new()
        };
        let renderer = self
            .surface
            .renderer
            .as_mut()
            .ok_or("authentication renderer missing")?;
        let body_style = presentation::style(scale, palette.text);
        let metrics = renderer.line_metrics(body_style)?;
        let mut ascender = metrics.ascender / scale;
        let mut descender = -metrics.descender / scale;
        let wrapped = |text: &str| -> Result<Vec<String>, String> {
            let request = Text {
                content: text,
                baseline: (0.0, 0.0),
                style: body_style,
                constraint: Some(TextConstraint {
                    maximum_width: column_width * scale,
                    maximum_lines: 4097,
                    alignment: TextAlignment::Start,
                    overflow: TextOverflow::EndEllipsis,
                }),
                tints: &[],
            };
            // Include fallback-script metrics, not only the UI face's Latin sample.
            for span in renderer
                .constrained_text_geometry(request)?
                .range_spans(0..text.len())
            {
                ascender = ascender.max((span.baseline - span.top) / scale);
                descender = descender.max((span.bottom - span.baseline) / scale);
            }
            renderer
                .wrapped_line_ranges(request)?
                .into_iter()
                .map(|range| {
                    text.get(range)
                        .map(str::to_owned)
                        .ok_or("invalid authentication text range".into())
                })
                .collect()
        };
        let presentation::PublicLines {
            body: paragraphs,
            above,
            error: errors,
            message_end,
            prompt_start,
        } = presentation::public_lines_in(&dialog.model, caps_lock, self.language, wrapped)?;
        let line_height = (ascender + descender).ceil().max(18.0);
        let button_style = presentation::style(scale, palette.text);
        let cancel_label = crate::shared::i18n::tr(self.language, "Cancel");
        let authenticate_label = crate::shared::i18n::tr(self.language, "Authenticate");
        let buttons = [cancel_label, authenticate_label].map(|label| {
            renderer
                .text_width(label, button_style)
                .map(|width| modal::ANSWER_PILL.around(width / scale))
        });
        let [cancel_width, continue_width] = buttons;
        let layout = Layout::content(
            self.surface.width,
            self.surface.height,
            line_height,
            [cancel_width?, continue_width?],
            identities,
            TextRows {
                body: paragraphs.len(),
                above: above.len(),
                error: errors.len(),
            },
        )
        .ok_or("authentication output cannot fit the measured 16px text and controls")?;
        let rows = (layout.body.height / line_height).floor().max(1.0) as usize;
        let visible = rows;
        let above_rows = (layout.above.height / line_height).floor().max(1.0) as usize;
        let error_rows = (layout.error.height / line_height).floor().max(1.0) as usize;
        dialog.scroll_limits = TextRows {
            body: paragraphs.len().saturating_sub(visible),
            above: above.len().saturating_sub(above_rows),
            error: errors.len().saturating_sub(error_rows),
        };
        dialog.scroll = dialog.scroll.min(dialog.scroll_limits.body);
        dialog.above_scroll = dialog.above_scroll.min(dialog.scroll_limits.above);
        dialog.error_scroll = dialog.error_scroll.min(dialog.scroll_limits.error);
        if matches!(dialog.focus, Focus::Body) && dialog.scroll_limits.body == 0
            || matches!(dialog.focus, Focus::Above) && dialog.scroll_limits.above == 0
            || matches!(dialog.focus, Focus::Error) && dialog.scroll_limits.error == 0
            || dialog.focus == Focus::Response && dialog.response.is_none()
            || dialog.focus == Focus::Continue && !dialog.can_authenticate()
        {
            dialog.focus = Focus::Cancel;
        }
        let mut shapes = dialog.shapes(layout, &palette);
        shapes.insert(
            0,
            RoundedRect::new(
                Rect::new(
                    0.0,
                    0.0,
                    self.surface.width as f32,
                    self.surface.height as f32,
                ),
                CornerRadii::all(0.0),
                palette.scrim,
            ),
        );
        let shapes: Vec<_> = shapes
            .into_iter()
            .map(|shape| shape.scaled(scale))
            .collect();
        let response = response_text(dialog.response.as_ref().map(|(_, response)| response));
        let response_metrics = renderer
            .line_metrics(presentation::style(scale, palette.text))?
            .scaled(1.0 / scale)
            .ok_or("invalid authentication field metrics")?;
        let response_viewport = layout.response_viewport(response_metrics);
        let make_text = |content, x: f32, y: f32, w: f32| Text {
            content,
            baseline: (x * scale, y * scale),
            style: presentation::style(scale, palette.text),
            constraint: Some(TextConstraint {
                maximum_width: w * scale,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: &[],
        };
        let mut text = vec![
            make_text(
                crate::shared::i18n::tr(self.language, "Authentication"),
                layout.heading.x + 28.0,
                layout.heading.y + ascender,
                layout.heading.width - 28.0,
            ),
            make_text(
                &identity,
                layout.identity.x,
                layout.identity.y + ascender,
                layout.identity.width,
            ),
            make_text(
                &response,
                response_viewport.clip_bounds.x,
                response_viewport.baseline_y,
                response_viewport.clip_bounds.width,
            ),
            make_text(
                cancel_label,
                modal::ANSWER_PILL.label_box(layout.cancel).x,
                layout.cancel.y + (layout.cancel.height - line_height) * 0.5 + ascender,
                modal::ANSWER_PILL.label_box(layout.cancel).width,
            ),
            make_text(
                authenticate_label,
                modal::ANSWER_PILL.label_box(layout.proceed).x,
                layout.proceed.y + (layout.proceed.height - line_height) * 0.5 + ascender,
                modal::ANSWER_PILL.label_box(layout.proceed).width,
            ),
        ];
        text[1].style.color = palette.primary;
        let hidden = dialog
            .response
            .as_ref()
            .is_some_and(|(_, response)| response.echo_text().is_none());
        let ink = if hidden && !response.is_empty() {
            Some(renderer.constrained_ink_center(text[2])? / scale)
        } else {
            None
        };
        text[2].baseline.1 =
            presentation::response_baseline(layout.response, response_viewport.baseline_y, ink)
                * scale;
        let mut carets = Vec::new();
        if self.caret.caret_is_visible() {
            // Shape exactly the public display run, including its ellipsis. Hidden bytes never
            // reach shaping, and neither echo text nor cursor geometry is cached by the dialog.
            let x = renderer.tail_cursor_x(text[2])? / scale;
            let caret = layout.response_caret(x, response_metrics);
            carets.push(RoundedRect::new(caret, CornerRadii::all(0.0), palette.text).scaled(scale));
        }
        for run in &mut text[3..] {
            if let Some(constraint) = &mut run.constraint {
                constraint.alignment = TextAlignment::Center;
            }
        }
        text[4].style.color = presentation::continue_colors(
            dialog.can_authenticate(),
            dialog.hovered == Some(Focus::Continue),
            &palette,
        )
        .1;
        text[3].style.color = presentation::cancel_colors(
            dialog.model.phase() == &Phase::Submitted,
            dialog.hovered == Some(Focus::Cancel),
            &palette,
        )
        .1;
        // The same padlock glyph as the lock screen and power menu, through the UI symbol fallback.
        let mut lock = make_text(
            "\u{f456}",
            layout.heading.x,
            layout.heading.y + ascender,
            22.0,
        );
        lock.style.color = palette.primary;
        text.push(lock);
        for (row, line) in paragraphs
            .iter()
            .skip(dialog.scroll)
            .take(visible)
            .enumerate()
        {
            let mut run = make_text(
                line,
                layout.body.x,
                layout.body.y + ascender + row as f32 * line_height,
                layout.body.width,
            );
            run.style = body_style;
            if row + dialog.scroll >= message_end {
                run.style.color = palette.primary;
            }
            text.push(run);
        }
        for (lines, offset, rows, bounds, error) in [
            (&above, dialog.above_scroll, above_rows, layout.above, false),
            (&errors, dialog.error_scroll, error_rows, layout.error, true),
        ] {
            for (row, line) in lines.iter().skip(offset).take(rows).enumerate() {
                let mut run = make_text(
                    line,
                    bounds.x,
                    bounds.y + ascender + row as f32 * line_height,
                    bounds.width,
                );
                run.style.color = if error {
                    palette.danger
                } else if row + offset < prompt_start {
                    palette.info
                } else {
                    palette.text
                };
                if let Some(constraint) = &mut run.constraint {
                    constraint.alignment = if error || row + offset >= prompt_start {
                        TextAlignment::Start
                    } else {
                        TextAlignment::Center
                    };
                }
                text.push(run);
            }
        }
        let clip = Rect::new(
            layout.card.x * scale,
            layout.card.y * scale,
            layout.card.width * scale,
            layout.card.height * scale,
        );
        let confined: Vec<_> = text.into_iter().map(|run| (clip, run)).collect();
        // SAFETY: surface is configured, one callback is pending, and all primitives are physical.
        unsafe {
            renderer.render_transient(
                self.surface.surface,
                width,
                height,
                RenderScene {
                    shapes: &shapes,
                    text: &[],
                    icon_glyphs: &[],
                    confined_text: &confined,
                    icons: &[],
                    images: &[],
                    overlays: &carets,
                    overlay_icons: &[],
                    editor_clip: None,
                    underlays: &[],
                    clipped_text: &[],
                    scissored_text: &[],
                    editor_overlays: &[],
                },
            )
        }?;
        dialog.layout = Some(layout);
        self.surface.pacing.mark_render_succeeded();
        self.output_ready = self.selected_output.is_some();
        if self.output_ready {
            self.timing.presented();
        }
        self.sync_caret(Instant::now(), false);
        self.refresh_hover();
        Ok(())
    }
}
impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
        self.close_surface();
        // SAFETY: no callbacks dispatch during teardown; local proxies precede display disconnect.
        unsafe {
            proxy_destroy(self.sync.cast());
            proxy_destroy(self.keyboard.cast());
            proxy_destroy(self.cursor_device.cast());
            proxy_destroy(self.pointer.cast());
            for output in &self.outputs {
                proxy_destroy(output.raw.cast());
            }
            proxy_destroy(self.seat.cast());
            proxy_destroy(self.cursor_manager.cast());
            proxy_destroy(self.scaling.viewporter.release_raw());
            proxy_destroy(self.scaling.manager.release_raw());
            proxy_destroy(self.shell.cast());
            proxy_destroy(self.compositor.cast());
            proxy_destroy(self.registry.cast());
            self.egl.shutdown();
            if !self.display.is_null() {
                wl_display_disconnect(self.display);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::authentication::{RequestId, Text as Message};
    pub(super) fn dialog() -> Dialog {
        Dialog::new(
            Request::new(
                RequestId(1),
                Message::new("action").unwrap(),
                Message::new("message").unwrap(),
                vec![Identity(0)],
            )
            .unwrap(),
            1000,
        )
    }
    #[test]
    fn presentation_and_initial_focus_deadlines_are_independent() {
        let now = Instant::now();
        for focus_first in [false, true] {
            let mut state = State::new(Theme::DEFAULT, 1000);
            state.dialog = Some(dialog());
            state.timing = RequestTiming::open(now);
            if focus_first {
                state.enter_focus(now);
            } else {
                state.timing.presented();
            }
            assert_eq!(state.timing.deadline(), Some(now + STARTUP_LIMIT));
            state
                .advance_timing(now + STARTUP_LIMIT - Duration::from_nanos(1))
                .unwrap();
            if focus_first {
                state.timing.presented();
            } else {
                state.enter_focus(now + STARTUP_LIMIT - Duration::from_nanos(1));
            }
            assert_eq!(state.timing.deadline(), None);
            state.advance_timing(now + STARTUP_LIMIT * 100).unwrap();
            assert_ne!(
                state.dialog.as_ref().unwrap().model.phase(),
                &Phase::Cancelling
            );
        }
        let mut state = State::new(Theme::DEFAULT, 1000);
        state.dialog = Some(dialog());
        state.timing = RequestTiming::open(now);
        state.enter_focus(now);
        state.advance_timing(now + STARTUP_LIMIT).unwrap();
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Cancelling,
            "focus does not excuse a missing first frame"
        );
        assert!(state.failure.is_none());
        assert_eq!(state.timing.deadline(), Some(now + STARTUP_LIMIT * 2));
        assert!(state.advance_timing(now + STARTUP_LIMIT * 2).is_err());
    }

    #[test]
    fn missing_initial_focus_cancels_then_waits_for_terminal_without_reopening() {
        let now = Instant::now();
        let fixture = crate::platform::polkit::test_agent();
        let mut state = State::new(Theme::DEFAULT, 1000);
        state.agent = Some(fixture.agent);
        state.dialog = Some(dialog());
        let prompt = PromptId {
            session: state.dialog.as_ref().unwrap().model.session(),
            generation: 1,
        };
        state.timing = RequestTiming::open(now);
        state.timing.presented();
        state.repeat = Some((30, now));
        let response = Response::new(false).unwrap();
        state.dialog.as_mut().unwrap().response = Some((prompt, response));
        state
            .advance_timing(now + STARTUP_LIMIT - Duration::from_nanos(1))
            .unwrap();
        assert!(state.dialog.as_ref().unwrap().response.is_some());
        state.enter_focus(now + STARTUP_LIMIT);
        assert!(state.failure.is_none());
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Cancelling
        );
        assert!(state.repeat.is_none());
        assert!(state.dialog.as_ref().unwrap().response.is_none());
        state.enter_focus(now + STARTUP_LIMIT + Duration::from_secs(1));
        assert!(!state.dialog.as_ref().unwrap().focused);
        fixture
            .events
            .try_send(Event::Prompt {
                id: prompt,
                text: Message::new("late").unwrap(),
                echo: true,
            })
            .ok()
            .unwrap();
        state.backend_events().unwrap();
        assert!(state.dialog.as_ref().unwrap().response.is_none());
        state
            .advance_timing(now + STARTUP_LIMIT * 2 - Duration::from_nanos(1))
            .unwrap();
        assert!(state.advance_timing(now + STARTUP_LIMIT * 2).is_err());
        fixture
            .terminal
            .try_send((
                prompt.session.request,
                crate::features::authentication::Outcome::Cancelled,
            ))
            .unwrap();
        state.backend_events().unwrap();
        assert!(state.dialog.is_none());
        assert_eq!(state.timing.deadline(), None);
        state.advance_timing(now + STARTUP_LIMIT * 3).unwrap();
    }
    #[test]
    fn initial_unfocused_state_is_not_a_focus_loss_and_real_leave_clears_input() {
        let mut d = dialog();
        assert!(!d.lose_focus());
        d.focused = true;
        d.focused_once = true;
        assert!(d.lose_focus());
        assert!(!d.lose_focus());
    }
    #[test]
    fn single_identity_is_not_a_keyboard_picker() {
        let mut d = dialog();
        assert_eq!(d.model.selected(), Identity(0));
        for _ in 0..8 {
            d.tab(false);
            assert!(d.focus != Focus::Identity);
        }
    }

    #[test]
    fn response_scene_borrows_only_echo_text_and_never_hidden_bytes() {
        for echo in [false, true] {
            let mut response = Response::new(echo).unwrap();
            assert!(response.insert("fixture"));
            let shown = response_text(Some(&response));
            assert_eq!(
                shown,
                if echo {
                    "fixture"
                } else {
                    "•••••••"
                }
            );
            assert_eq!(matches!(shown, std::borrow::Cow::Borrowed(_)), echo);
        }
        assert_eq!(response_text(None), "");
    }

    #[test]
    fn long_public_text_wraps_with_pango_and_scrolling_can_reach_every_section() {
        use crate::platform::font::{FontRasterizer, TextRunRequest};
        let mut font = FontRasterizer::new().unwrap();
        for (width, height) in [(320, 360), (640, 480), (1920, 1080)] {
            let initial = Layout::new(width, height).unwrap();
            let public = format!(
                "{}END",
                "Long message 日本語 authentication prompt. ".repeat(70)
            );
            let request = TextRunRequest {
                content: &public,
                font_stack: FontStack::UI,
                pixel_size: presentation::TEXT_SIZE as u32,
                maximum_width: Some(initial.body.width as i32),
                maximum_lines: 4097,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
                weight: FontWeight::Medium,
                color: Theme::DEFAULT.palette.text,
                tints: &[],
            };
            let lines = font.wrapped_line_ranges(request).unwrap();
            assert!(lines.len() > 1);
            assert!(
                public
                    .get(lines.last().unwrap().clone())
                    .unwrap()
                    .ends_with("END")
            );
            let geometry = font.constrained_geometry(request).unwrap();
            let spans = geometry.range_spans(0..public.len());
            let line_height = spans
                .iter()
                .map(|span| span.bottom - span.top)
                .fold(18.0_f32, f32::max)
                .ceil();
            let layout =
                Layout::with_metrics(width, height, line_height, [74.0, 92.0], true).unwrap();
            assert!(layout.body.height >= line_height);
            assert!(layout.body.y + layout.body.height <= layout.response.y);
            assert!(layout.response.y + layout.response.height <= layout.cancel.y);
        }
        // Four bounded public fields can exceed the former three-field scroll limit.
        let mut state = State::new(Theme::DEFAULT, 1000);
        state.dialog = Some(dialog());
        for _ in 0..16388 {
            state.action(KeyAction::Down);
        }
        assert_eq!(state.dialog.as_ref().unwrap().scroll, 16388);
        state.action(KeyAction::Up);
        assert_eq!(state.dialog.as_ref().unwrap().scroll, 16387);
    }

    #[test]
    fn dialog_shapes_use_shared_field_pills_and_inert_single_identity() {
        let mut d = dialog();
        let layout = Layout::new(640, 480).unwrap();
        let palette = Theme::DEFAULT.palette;
        let shapes = d.shapes(layout, &palette);
        assert_eq!(shapes[0].radii, CornerRadii::all(modal::RADIUS));
        assert_eq!(
            shapes[1],
            Field::new(layout.response, FieldLead::Plain)
                .focused(true)
                .rounded_rect(&palette)
        );
        assert!(!shapes.iter().any(|shape| shape.bounds == layout.identity));
        assert_eq!(shapes[2].bounds, layout.cancel);
        assert_eq!(shapes[3].bounds, layout.proceed);
        assert_eq!(shapes[3].fill, palette.background);
        let prompt = PromptId {
            session: d.model.session(),
            generation: 1,
        };
        d.response = Some((prompt, Response::new(false).unwrap()));
        assert_eq!(d.shapes(layout, &palette)[3].fill, palette.primary);
        d.focus = Focus::Continue;
        let focused = d.shapes(layout, &palette)[3];
        assert_eq!(focused.fill, palette.primary);
        assert_ne!(focused.border.unwrap().color, focused.fill);
        d.hovered = Some(Focus::Continue);
        assert_eq!(d.shapes(layout, &palette)[3].border, focused.border);
        assert_eq!(
            d.shapes(layout, &palette).last().unwrap().fill,
            crate::shared::ui::ControlColors::resolve(&palette).hover
        );
    }

    #[test]
    fn multi_identity_has_mouse_and_keyboard_focus_without_changing_offered_choices() {
        let mut state = State::new(Theme::DEFAULT, 1000);
        let mut d = Dialog::new(
            Request::new(
                RequestId(1),
                Message::new("action").unwrap(),
                Message::new("message").unwrap(),
                vec![Identity(0), Identity(1000)],
            )
            .unwrap(),
            1000,
        );
        let layout = Layout::with_metrics(640, 480, 20.0, [80.0, 100.0], true).unwrap();
        d.layout = Some(layout);
        d.focus = Focus::Cancel;
        d.tab(true);
        assert!(d.focus == Focus::Identity);
        assert!(
            d.shapes(layout, &Theme::DEFAULT.palette)
                .iter()
                .any(|shape| shape.bounds == layout.identity)
        );
        state.dialog = Some(d);
        state.click(layout.identity.x as i32 + 1, layout.identity.y as i32 + 1);
        assert!(state.dialog.as_ref().unwrap().focus == Focus::Identity);
        state.click(layout.response.x as i32 + 1, layout.response.y as i32 + 1);
        assert!(
            state.dialog.as_ref().unwrap().focus == Focus::Identity,
            "a waiting field is not editable"
        );
        state.click(0, 0);
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Waiting
        );
    }

    #[test]
    fn clean_reexec_has_no_bypass_marker_or_inherited_diagnostic_overrides() {
        let command = clean_command(std::path::Path::new("/not-executed"));
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["polkit"]);
        assert_eq!(command.get_envs().count(), 2);
        for key in ["POLKIT_DEBUG", "G_DBUS_DEBUG"] {
            assert!(
                command
                    .get_envs()
                    .any(|(name, value)| name == key && value.is_none())
            );
        }
    }

    #[test]
    fn losing_the_dialog_output_cancels_only_the_request() {
        let fixture = crate::platform::polkit::test_agent();
        let mut state = State::new(Theme::DEFAULT, 1000);
        state.agent = Some(fixture.agent);
        state.selected_output = Some(42);
        state.dialog = Some(dialog());
        let id = state.dialog.as_ref().unwrap().model.request().id;
        // SAFETY: this callback sees registry names only; there are no native proxies in this fixture.
        unsafe {
            (wayland::REGISTRY.global_remove)(state.data(), ptr::null_mut(), 42);
        }
        assert!(
            state.failure.is_none(),
            "output loss must not kill the agent"
        );
        assert!(!state.local_teardown);
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Cancelling
        );
        assert!(state.agent.as_ref().unwrap().cancelled_for_test(id));
        fixture
            .terminal
            .try_send((id, crate::features::authentication::Outcome::Cancelled))
            .unwrap();
        state.backend_events().unwrap();
        assert!(state.dialog.is_none());
        assert!(state.agent.as_ref().unwrap().acknowledged_for_test(id));
        assert!(state.check().is_ok());
    }

    #[test]
    fn required_global_removal_is_still_terminal_without_native_dispatch() {
        for name in [1, 2, 3] {
            let mut state = State::new(Theme::DEFAULT, 1000);
            state.compositor_name = Some(1);
            state.shell_name = Some(2);
            state.seat_name = Some(3);
            state.selected_output = Some(42);
            state.dialog = Some(dialog());
            // The callback only consumes the registry name; no proxy is dereferenced or marshalled.
            unsafe {
                (wayland::REGISTRY.global_remove)(state.data(), ptr::null_mut(), name);
            }
            assert!(state.failure.is_some());
            assert!(state.local_teardown);
            assert_eq!(
                state.dialog.as_ref().unwrap().model.phase(),
                &Phase::Cancelling
            );
        }
    }

    #[test]
    fn response_submission_and_terminal_use_real_channel_admission_without_native_registration() {
        let fixture = crate::platform::polkit::test_agent();
        let mut state = State::new(Theme::DEFAULT, 1000);
        state.agent = Some(fixture.agent);
        state.dialog = Some(dialog());
        let prompt = PromptId {
            session: state.dialog.as_ref().unwrap().model.session(),
            generation: 1,
        };
        fixture
            .events
            .try_send(Event::Prompt {
                id: prompt,
                text: Message::new("Password:").unwrap(),
                echo: false,
            })
            .ok()
            .unwrap();
        state.backend_events().unwrap();
        state
            .dialog
            .as_mut()
            .unwrap()
            .response
            .as_mut()
            .unwrap()
            .1
            .insert("fixture");
        // Fill the real command queue: the production action must retain input and its prompt.
        state
            .agent
            .as_ref()
            .unwrap()
            .command(Command::Select {
                session: prompt.session,
                identity: Identity(0),
            })
            .ok()
            .unwrap();
        state.action(KeyAction::Activate);
        assert!(matches!(
            state.dialog.as_ref().unwrap().model.phase(),
            Phase::Prompt { .. }
        ));
        assert!(state.dialog.as_ref().unwrap().response.is_some());
        fixture.commands.try_recv().ok().unwrap();
        state.action(KeyAction::Activate);
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Submitted
        );
        assert!(state.dialog.as_ref().unwrap().response.is_none());
        state.action(KeyAction::Activate);
        assert!(
            matches!(fixture.commands.try_recv().unwrap(),Command::Respond {prompt:id,..} if id==prompt)
        );
        assert!(fixture.commands.try_recv().is_err());
        fixture
            .events
            .try_send(Event::Prompt {
                id: PromptId {
                    generation: 2,
                    ..prompt
                },
                text: Message::new("late").unwrap(),
                echo: true,
            })
            .ok()
            .unwrap();
        fixture
            .terminal
            .try_send((
                prompt.session.request,
                crate::features::authentication::Outcome::Cancelled,
            ))
            .unwrap();
        state.backend_events().unwrap();
        assert!(state.dialog.is_none());
        assert!(state.agent.as_ref().unwrap().event().is_none());
    }

    #[test]
    fn outside_click_is_inert_and_inside_cancel_clears_protected_input() {
        let mut state = State::new(Theme::DEFAULT, 1000);
        state.surface.width = 640;
        state.surface.height = 480;
        state.dialog = Some(dialog());
        state.click(0, 0);
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Waiting
        );
        let l = Layout::new(640, 480).unwrap();
        state.dialog.as_mut().unwrap().layout = Some(l);
        state.click((l.cancel.x + 5.0) as i32, (l.cancel.y + 5.0) as i32);
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Cancelling
        );
        assert!(state.dialog.as_ref().unwrap().response.is_none());
    }

    #[test]
    fn configure_and_frame_gates_reject_early_or_duplicate_frames() {
        let mut surface = LayerSurface {
            surface: std::ptr::NonNull::<wl_surface>::dangling().as_ptr(),
            width: 640,
            height: 480,
            ..LayerSurface::default()
        };
        surface.pacing.mark_dirty();
        assert!(!surface.can_render());
        surface.configured = true;
        assert!(surface.can_render());
        surface.pacing.mark_frame_submitted();
        assert!(!surface.can_render());
        let callback = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        surface.frame = callback;
        assert!(surface.retire_frame(callback));
        surface.pacing.mark_dirty();
        assert!(surface.can_render());
        surface.pacing.mark_render_succeeded();
        assert!(
            !surface.can_render(),
            "a quiet dialog must not render on every callback"
        );
        // No native call is made with these eligibility-only placeholders.
    }
}
