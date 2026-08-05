//! Resident notification runtime: one bounded GLib/Wayland/timerfd poll loop.

use crate::notification::dbus::{DbusRequest, NotificationDbus};
use crate::notification::model::{CloseReason, LifecycleToken};
use crate::notification::state::{NotificationEffect, NotificationState};
use crate::platform::notification_ipc::{
    Action as NotificationIpcAction, Server as NotificationIpc,
};
use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL, PollFd, TimerFd, poll};
use crate::platform::wayland::*;
use crate::render::{RenderScene, Renderer};
use crate::runtime::overlay::pacing::RenderPacing;
use crate::runtime::surface_scale::SurfaceScale;
use crate::shared::ui::{
    Color, CornerRadii, FontStack, RoundedRect, Text, TextAlignment, TextConstraint, TextOverflow,
    TextStyle,
};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::ptr;
use std::time::{Duration, Instant};

const TOAST_WIDTH: u32 = 420;
const TOAST_HEIGHT: u32 = 600;
const TOP_MARGIN: i32 = 24;
const LAYER_TOP: u32 = 2;
const ANCHOR_TOP: u32 = 1;
const HYPR_QUERY_TIMEOUT: Duration = Duration::from_secs(1);
const HYPR_QUERY_INTERVAL: Duration = Duration::from_secs(2);
const HYPR_REAP_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq, Eq)]
struct NamedOutput {
    global: u32,
    proxy: *mut wl_output,
    name: String,
    scale: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetResolution {
    Focused(String),
    Fallback(String),
    Unavailable,
}

fn focused_connector_name(json: &str) -> Option<String> {
    let names: Vec<_> = json
        .split('{')
        .filter(|object| object.contains("\"focused\":true"))
        .filter_map(|object| object.split("\"name\":\"").nth(1))
        .filter_map(|tail| tail.split('"').next())
        .filter(|name| connector_name(name))
        .collect();
    (names.len() == 1).then(|| names[0].to_owned())
}

fn connector_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && name.contains('-')
}

fn resolve_target(outputs: &[NamedOutput], hypr_json: Option<&str>) -> TargetResolution {
    if let Some(name) = hypr_json.and_then(focused_connector_name)
        && outputs.iter().any(|output| output.name == name)
    {
        return TargetResolution::Focused(name);
    }
    outputs
        .iter()
        .map(|output| output.name.as_str())
        .min()
        .map(|name| TargetResolution::Fallback(name.to_owned()))
        .unwrap_or(TargetResolution::Unavailable)
}

fn target_changed(current: Option<&str>, next: Option<&str>) -> bool {
    current != next
}

fn bounded_poll_timeout(timeout: i32, now: Instant, deadline: Instant) -> i32 {
    let remaining = deadline.saturating_duration_since(now).as_millis();
    let deadline_timeout = i32::try_from(remaining).unwrap_or(i32::MAX);
    if timeout < 0 {
        deadline_timeout
    } else {
        timeout.min(deadline_timeout)
    }
}

struct HyprQuery {
    child: Child,
    stdout: ChildStdout,
    bytes: Vec<u8>,
    deadline: Instant,
    terminated: bool,
}

enum HyprQueryStatus {
    Pending,
    Finished(Option<String>),
}

impl HyprQuery {
    fn start(now: Instant) -> Result<Self, String> {
        let mut child = Command::new("/usr/bin/hyprctl")
            .args(["-j", "monitors"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("unable to start Hyprland monitor query: {error}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or("Hyprland monitor query has no stdout")?;
        set_nonblocking(stdout.as_raw_fd())?;
        Ok(Self {
            child,
            stdout,
            bytes: Vec::with_capacity(4096),
            deadline: now + HYPR_QUERY_TIMEOUT,
            terminated: false,
        })
    }

    fn fd(&self) -> RawFd {
        self.stdout.as_raw_fd()
    }

    fn read_ready(&mut self, now: Instant) -> HyprQueryStatus {
        if now >= self.deadline {
            self.discard_output(now);
        }
        if self.terminated {
            return self.reap(now);
        }
        let mut chunk = [0_u8; 4096];
        loop {
            match self.stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    if self.bytes.len().saturating_add(count) > 64 * 1024 {
                        self.discard_output(now);
                        return self.reap(now);
                    }
                    self.bytes.extend_from_slice(&chunk[..count]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.discard_output(now);
                    return self.reap(now);
                }
            }
        }
        match self.child.try_wait() {
            Ok(Some(_)) => {
                HyprQueryStatus::Finished(std::str::from_utf8(&self.bytes).ok().map(str::to_owned))
            }
            Ok(None) => HyprQueryStatus::Pending,
            Err(_) => {
                self.discard_output(now);
                self.reap(now)
            }
        }
    }

    fn discard_output(&mut self, now: Instant) {
        if !self.terminated {
            let _ = self.child.kill();
            self.terminated = true;
        }
        // SIGKILL is asynchronous. Keep this query in the poll loop until try_wait reaps it.
        self.deadline = now + HYPR_REAP_INTERVAL;
    }

    fn reap(&mut self, now: Instant) -> HyprQueryStatus {
        match self.child.try_wait() {
            Ok(Some(_)) => HyprQueryStatus::Finished(None),
            Ok(None) | Err(_) => {
                self.deadline = now + HYPR_REAP_INTERVAL;
                HyprQueryStatus::Pending
            }
        }
    }
}

impl Drop for HyprQuery {
    fn drop(&mut self) {
        if !self.terminated {
            let _ = self.child.kill();
        }
        let _ = self.child.try_wait();
    }
}

unsafe extern "C" {
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
}
fn set_nonblocking(fd: RawFd) -> Result<(), String> {
    const F_GETFL: c_int = 3;
    const F_SETFL: c_int = 4;
    const O_NONBLOCK: c_int = 0o4000;
    // SAFETY: `fd` is a live child stdout descriptor owned by HyprQuery.
    let flags = unsafe { fcntl(fd, F_GETFL, 0) };
    if flags < 0 || unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) } < 0 {
        return Err(format!(
            "unable to make Hyprland monitor stdout nonblocking: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// One layer-shell surface with its renderer, configure gate, and frame pacing.
/// The runtime owns every surface; listener callbacks match them by proxy identity.
struct LayerSurface {
    surface: *mut wl_surface,
    layer: *mut zwlr_layer_surface_v1,
    renderer: Option<Renderer>,
    width: i32,
    height: i32,
    scale: SurfaceScale,
    configured: bool,
    pacing: RenderPacing,
    frame: *mut wl_callback,
}

impl Default for LayerSurface {
    fn default() -> Self {
        Self {
            surface: ptr::null_mut(),
            layer: ptr::null_mut(),
            renderer: None,
            width: 0,
            height: 0,
            scale: SurfaceScale::Integer(1),
            configured: false,
            pacing: RenderPacing::default(),
            frame: ptr::null_mut(),
        }
    }
}

impl LayerSurface {
    fn can_render(&self) -> bool {
        !self.surface.is_null()
            && self.configured
            && self.pacing.can_render(self.width, self.height)
    }

    fn physical_size(&self) -> Option<(i32, i32)> {
        Some((
            self.scale.physical_size(self.width)?,
            self.scale.physical_size(self.height)?,
        ))
    }

    fn owns_layer(&self, layer: *mut zwlr_layer_surface_v1) -> bool {
        !self.layer.is_null() && self.layer == layer
    }

    /// # Safety
    /// `self.layer` must be a live layer-surface proxy owned by this client.
    unsafe fn configure(&mut self, serial: u32, width: u32, height: u32) {
        unsafe { layer_ack_configure(self.layer, serial) };
        self.width = i32::try_from(width).unwrap_or(0);
        self.height = i32::try_from(height).unwrap_or(0);
        self.configured = true;
        self.pacing.mark_dirty();
    }

    /// Retires this surface's own frame callback. A foreign callback leaves pacing untouched.
    fn retire_frame(&mut self, callback: *mut wl_callback) -> bool {
        if callback.is_null() || self.frame != callback {
            return false;
        }
        self.frame = ptr::null_mut();
        self.pacing.accept_frame_completion();
        true
    }

    /// # Safety
    /// Every owned proxy must be live unless `synthetic` marks them as test placeholders.
    unsafe fn destroy(&mut self, synthetic: bool) {
        self.renderer.take();
        let frame = std::mem::replace(&mut self.frame, ptr::null_mut());
        let layer = std::mem::replace(&mut self.layer, ptr::null_mut());
        let surface = std::mem::replace(&mut self.surface, ptr::null_mut());
        self.configured = false;
        self.pacing.reset();
        if synthetic {
            return;
        }
        unsafe {
            proxy_destroy(frame.cast());
            proxy_destroy(layer.cast());
            proxy_destroy(surface.cast());
        }
    }
}

struct ToastRuntime {
    state: NotificationState,
    dbus: NotificationDbus,
    notification_ipc: Option<NotificationIpc>,
    timer: TimerFd,
    started: Instant,
    display: *mut wl_display,
    registry: *mut wl_registry,
    compositor: *mut wl_compositor,
    compositor_version: u32,
    compositor_global: Option<u32>,
    layer_shell: *mut zwlr_layer_shell_v1,
    layer_shell_version: u32,
    layer_shell_global: Option<u32>,
    outputs: Vec<NamedOutput>,
    toast: LayerSurface,
    target: Option<String>,
    hypr: Option<HyprQuery>,
    hypr_json: Option<String>,
    next_hypr_query: Instant,
    diagnostic_emitted: bool,
    presentation_disabled: bool,
    registry_listener: RegistryListener,
    output_listener: OutputListener,
    layer_listener: LayerListener,
    frame_listener: CallbackListener,
    #[cfg(test)]
    synthetic_proxies: bool,
}

pub(crate) fn run() -> Result<(), String> {
    ToastRuntime::new()?.run()
}

impl ToastRuntime {
    fn new() -> Result<Self, String> {
        Ok(Self {
            state: NotificationState::default(),
            dbus: NotificationDbus::new()?,
            notification_ipc: None,
            timer: TimerFd::new()?,
            started: Instant::now(),
            display: ptr::null_mut(),
            registry: ptr::null_mut(),
            compositor: ptr::null_mut(),
            compositor_version: 0,
            compositor_global: None,
            layer_shell: ptr::null_mut(),
            layer_shell_version: 0,
            layer_shell_global: None,
            outputs: Vec::new(),
            toast: LayerSurface::default(),
            target: None,
            hypr: None,
            hypr_json: None,
            next_hypr_query: Instant::now(),
            diagnostic_emitted: false,
            presentation_disabled: false,
            registry_listener: RegistryListener {
                global: registry_global,
                global_remove: registry_remove,
            },
            output_listener: OutputListener {
                geometry: output_geometry,
                mode: output_mode,
                done: output_done,
                scale: output_scale,
                name: output_name,
                description: output_description,
            },
            layer_listener: LayerListener {
                configure: layer_configure,
                closed: layer_closed,
            },
            frame_listener: CallbackListener { done: frame_done },
            #[cfg(test)]
            synthetic_proxies: false,
        })
    }

    fn run(&mut self) -> Result<(), String> {
        self.connect_wayland();
        loop {
            self.rearm_expiry()?;
            let plan = self.dbus.prepare_poll()?;
            let mut fds = Vec::with_capacity(28);
            let wayland_index = if self.display.is_null() {
                None
            } else {
                Some(fds.len())
            };
            if wayland_index.is_some() {
                self.prepare_wayland()?;
                fds.push(PollFd {
                    fd: unsafe { wl_display_get_fd(self.display) },
                    events: POLLIN,
                    revents: 0,
                });
            }
            let timer_index = fds.len();
            fds.push(PollFd {
                fd: self.timer.fd(),
                events: POLLIN,
                revents: 0,
            });
            let glib_start = fds.len();
            fds.extend(
                NotificationDbus::poll_fds(&plan).map(|(fd, events)| PollFd {
                    fd,
                    events,
                    revents: 0,
                }),
            );
            let ipc_start = self.notification_ipc.as_ref().map(|server| {
                let start = server.append_poll_fds(&mut fds);
                (start, server.poll_fd_count())
            });
            if let Some(query) = self.hypr.as_ref() {
                fds.push(PollFd {
                    fd: query.fd(),
                    events: POLLIN,
                    revents: 0,
                });
            }
            let timeout = self.hypr_deadline().map_or_else(
                || NotificationDbus::poll_timeout(&plan),
                |deadline| {
                    bounded_poll_timeout(
                        NotificationDbus::poll_timeout(&plan),
                        Instant::now(),
                        deadline,
                    )
                },
            );
            // SAFETY: all descriptors are live for this one poll transaction.
            let result = unsafe { poll(fds.as_mut_ptr(), fds.len(), timeout) };
            if result < 0 {
                self.dbus.abort_poll();
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err("unable to poll notification runtime file descriptors".into());
            }
            self.finish_wayland(wayland_index.map(|index| fds[index].revents))?;
            let glib_revents: Vec<_> = fds
                [glib_start..glib_start + NotificationDbus::poll_fds(&plan).count()]
                .iter()
                .map(|fd| fd.revents)
                .collect();
            self.dbus.complete_poll(plan, &glib_revents)?;
            self.ensure_notification_ipc()?;
            let ipc_revents: Option<Vec<_>> = ipc_start.map(|(start, count)| {
                fds[start..start + count]
                    .iter()
                    .map(|fd| fd.revents)
                    .collect()
            });
            if let (Some(revents), Some(server)) = (ipc_revents, self.notification_ipc.as_mut())
                && let Some(NotificationIpcAction::OpenCenter) =
                    server.process_poll(&revents, Instant::now())
            {
                self.state.open_center();
            }
            if fds[timer_index].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                return Err("notification expiry timer became unavailable".into());
            }
            if fds[timer_index].revents & POLLIN != 0 {
                self.timer.consume()?;
                self.expire_due()?;
            }
            self.finish_hypr()?;
            self.reduce_mailbox()?;
            self.resolve_presentation();
        }
    }

    fn ensure_notification_ipc(&mut self) -> Result<(), String> {
        if self.notification_ipc.is_none() && self.dbus.owns_name() {
            self.notification_ipc = Some(NotificationIpc::start()?);
        }
        Ok(())
    }

    fn connect_wayland(&mut self) {
        // SAFETY: the display is exclusively owned by this runtime thread.
        self.display = unsafe { wl_display_connect(ptr::null()) };
        if self.display.is_null() {
            return;
        }
        // SAFETY: the display is live while this runtime runs.
        unsafe {
            self.registry = display_get_registry(self.display);
            let data = (self as *mut Self).cast();
            let listener = &self.registry_listener;
            if self.registry.is_null()
                || add_listener(self.registry.cast(), listener, data).is_err()
                || wl_display_roundtrip(self.display) < 0
            {
                self.disable_presentation();
                return;
            }
        }
        self.next_hypr_query = Instant::now() + HYPR_QUERY_INTERVAL;
        self.hypr = HyprQuery::start(Instant::now()).ok();
        if self.hypr.is_none() {
            self.resolve_presentation();
        }
    }

    fn prepare_wayland(&mut self) -> Result<(), String> {
        loop {
            // SAFETY: display is live and exclusively owned by this runtime.
            if unsafe { wl_display_dispatch_pending(self.display) } < 0 {
                return Err(
                    "lost the connection to the Wayland compositor while dispatching events".into(),
                );
            }
            if unsafe { wl_display_prepare_read(self.display) } == 0 {
                break;
            }
        }
        // SAFETY: prepare_read succeeded and this transaction finishes it.
        if unsafe { wl_display_flush(self.display) } < 0
            && std::io::Error::last_os_error().raw_os_error() != Some(11)
        {
            unsafe { wl_display_cancel_read(self.display) };
            return Err(
                "lost the connection to the Wayland compositor while flushing requests".into(),
            );
        }
        Ok(())
    }

    fn finish_wayland(&mut self, revents: Option<i16>) -> Result<(), String> {
        let Some(revents) = revents else {
            return Ok(());
        };
        if revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
            unsafe { wl_display_cancel_read(self.display) };
            return Err("lost the connection to the Wayland compositor".into());
        }
        if revents & POLLIN != 0 {
            // SAFETY: poll reported readable data after prepare_read.
            if unsafe { wl_display_read_events(self.display) } < 0
                || unsafe { wl_display_dispatch_pending(self.display) } < 0
            {
                return Err(
                    "lost the connection to the Wayland compositor while reading events".into(),
                );
            }
            self.try_render();
        } else {
            unsafe { wl_display_cancel_read(self.display) };
        }
        Ok(())
    }

    fn finish_hypr(&mut self) -> Result<(), String> {
        let now = Instant::now();
        if let Some(query) = self.hypr.as_mut() {
            match query.read_ready(now) {
                HyprQueryStatus::Pending => {}
                HyprQueryStatus::Finished(json) => {
                    self.hypr_json = json;
                    self.hypr = None;
                    self.resolve_presentation();
                }
            }
        }
        if self.hypr.is_none() && now >= self.next_hypr_query {
            self.hypr = HyprQuery::start(now).ok();
            self.next_hypr_query = now + HYPR_QUERY_INTERVAL;
        }
        Ok(())
    }

    fn hypr_deadline(&self) -> Option<Instant> {
        self.hypr
            .as_ref()
            .map(|query| query.deadline)
            .or((!self.display.is_null()).then_some(self.next_hypr_query))
    }

    fn reduce_mailbox(&mut self) -> Result<(), String> {
        for request in self.dbus.take_requests() {
            match request {
                DbusRequest::Notify {
                    invocation,
                    request,
                } => {
                    let outcome = self.state.receive(request, self.now());
                    let Some(lifecycle) = outcome.accepted else {
                        self.dbus.return_error(
                            invocation,
                            c"org.freedesktop.DBus.Error.Failed",
                            c"",
                        );
                        continue;
                    };
                    self.dbus
                        .return_notification_id(invocation, lifecycle.id.get());
                    self.emit_effects(outcome.effects)?;
                    self.toast.pacing.mark_dirty();
                }
                DbusRequest::Close { invocation, id } => {
                    let Some(lifecycle) = self.lifecycle_for(id) else {
                        self.dbus.return_error(
                            invocation,
                            c"org.freedesktop.DBus.Error.Failed",
                            c"",
                        );
                        continue;
                    };
                    let outcome = self
                        .state
                        .close(lifecycle, CloseReason::Requested, self.now());
                    self.dbus.return_empty(invocation);
                    self.emit_effects(outcome.effects)?;
                    self.toast.pacing.mark_dirty();
                }
                DbusRequest::Capabilities { invocation } => {
                    self.dbus.return_capabilities(invocation)
                }
                DbusRequest::ServerInformation { invocation } => {
                    self.dbus.return_server_information(invocation)
                }
                DbusRequest::FeatureLost => {
                    return Err("notification service lost its session-bus name".into());
                }
            }
        }
        Ok(())
    }

    fn resolve_presentation(&mut self) {
        if self.presentation_disabled
            || self.hypr.is_some()
            || self.display.is_null()
            || self.compositor.is_null()
            || self.compositor_version < 3
            || self.layer_shell.is_null()
        {
            return;
        }
        let target = match resolve_target(&self.outputs, self.hypr_json.as_deref()) {
            TargetResolution::Focused(name) => Some(name),
            TargetResolution::Fallback(name) => {
                if !self.diagnostic_emitted {
                    eprintln!("wayface: notification toasts falling back to named Wayland output");
                    self.diagnostic_emitted = true;
                }
                Some(name)
            }
            TargetResolution::Unavailable => None,
        };
        if !target_changed(self.target.as_deref(), target.as_deref()) {
            if let Some(target) = target.as_deref()
                && let Some(output) = self.outputs.iter().find(|output| output.name == target)
            {
                let scale = SurfaceScale::Integer(output.scale.max(1));
                if scale != self.toast.scale {
                    self.toast.scale = scale;
                    // SAFETY: the target surface is live and uses compositor v3.
                    unsafe {
                        surface_set_buffer_scale(
                            self.toast.surface,
                            self.toast.scale.buffer_scale(),
                        )
                    };
                    self.toast.pacing.mark_dirty();
                }
            }
            self.try_render();
            return;
        }
        self.destroy_surface();
        self.target = target;
        let Some(target) = self.target.as_deref() else {
            return;
        };
        let Some(output) = self.outputs.iter().find(|output| output.name == target) else {
            return;
        };
        self.toast.scale = SurfaceScale::Integer(output.scale.max(1));
        // SAFETY: compositor, layer shell and target output are live proxies.
        unsafe {
            self.toast.surface = compositor_create_surface(self.compositor);
            if self.toast.surface.is_null() {
                self.disable_presentation();
                return;
            }
            self.toast.layer = layer_shell_get_surface(
                self.layer_shell,
                self.toast.surface,
                self.output_proxy(output.global),
                LAYER_TOP,
                self.layer_shell_version,
            );
            let data = (self as *mut Self).cast();
            let listener = &self.layer_listener;
            if self.toast.layer.is_null()
                || add_listener(self.toast.layer.cast(), listener, data).is_err()
            {
                self.destroy_surface();
                return;
            }
            layer_set_size(self.toast.layer, TOAST_WIDTH, TOAST_HEIGHT);
            layer_set_anchor(self.toast.layer, ANCHOR_TOP);
            layer_set_margin(self.toast.layer, TOP_MARGIN, 0, 0, 0);
            layer_set_exclusive_zone(self.toast.layer, 0);
            layer_set_keyboard_interactivity(self.toast.layer, 0);
            surface_set_buffer_scale(self.toast.surface, self.toast.scale.buffer_scale());
            surface_commit(self.toast.surface);
        }
    }

    fn output_proxy(&self, global: u32) -> *mut wl_output {
        self.outputs
            .iter()
            .find(|output| output.global == global)
            .map(|output| output.proxy)
            .unwrap_or(ptr::null_mut())
    }

    fn try_render(&mut self) {
        if !self.toast.can_render() {
            return;
        }
        if self.toast.renderer.is_none() {
            self.toast.renderer = unsafe { Renderer::new(self.display, self.toast.surface) }.ok();
            if self.toast.renderer.is_none() {
                self.destroy_surface();
                return;
            }
        }
        let Some((width, height)) = self.toast.physical_size() else {
            return;
        };
        let callback = unsafe { surface_frame(self.toast.surface) };
        let data = (self as *mut Self).cast();
        let listener = &self.frame_listener;
        if callback.is_null() || unsafe { add_listener(callback.cast(), listener, data) }.is_err() {
            unsafe { proxy_destroy(callback.cast()) };
            return;
        }
        self.toast.frame = callback;
        self.toast.pacing.mark_frame_submitted();
        let shapes: Vec<_> = self
            .state
            .visible_toasts()
            .iter()
            .enumerate()
            .map(|(index, _)| {
                RoundedRect::new(
                    crate::shared::ui::Rect::new(12.0, 12.0 + index as f32 * 106.0, 396.0, 94.0),
                    CornerRadii::all(14.0),
                    Color::srgb8(30, 30, 38),
                )
                .scaled(self.toast.scale.factor())
            })
            .collect();
        let records: Vec<_> = self
            .state
            .visible_toasts()
            .iter()
            .filter_map(|token| {
                self.state
                    .records()
                    .iter()
                    .find(|record| record.lifecycle == *token)
            })
            .collect();
        let text: Vec<_> = records
            .iter()
            .enumerate()
            .map(|(index, record)| Text {
                content: record.summary.as_str(),
                baseline: (
                    28.0 * self.toast.scale.factor(),
                    (45.0 + index as f32 * 106.0) * self.toast.scale.factor(),
                ),
                style: TextStyle::new(
                    FontStack::UI,
                    16.0 * self.toast.scale.factor(),
                    Color::srgb8(245, 245, 250),
                ),
                constraint: Some(TextConstraint {
                    maximum_width: 360.0 * self.toast.scale.factor(),
                    alignment: TextAlignment::Start,
                    overflow: TextOverflow::EndEllipsis,
                }),
            })
            .collect();
        let scene = RenderScene {
            shapes: &shapes,
            text: &text,
            icon_glyphs: &[],
            icons: &[],
            images: &[],
            editor_clip: None,
            underlays: &[],
            clipped_text: &[],
            editor_overlays: &[],
            overlays: &[],
        };
        let result = unsafe {
            self.toast
                .renderer
                .as_mut()
                .expect("renderer exists")
                .render(self.toast.surface, width, height, scene)
        };
        self.finish_render(result);
    }

    fn finish_render(&mut self, result: Result<(), String>) {
        if result.is_ok() {
            self.toast.pacing.mark_render_succeeded();
        } else {
            self.presentation_disabled = true;
            self.disable_presentation();
        }
    }

    fn expire_due(&mut self) -> Result<(), String> {
        let now = self.now();
        let due: Vec<_> = self
            .state
            .records()
            .iter()
            .filter(|record| record.deadline.is_some_and(|deadline| deadline <= now))
            .map(|record| record.lifecycle)
            .collect();
        for lifecycle in due {
            let effects = self.state.expire(lifecycle, now).effects;
            self.emit_effects(effects)?;
        }
        self.toast.pacing.mark_dirty();
        Ok(())
    }
    fn emit_effects(&self, effects: Vec<NotificationEffect>) -> Result<(), String> {
        for NotificationEffect::Close { lifecycle, reason } in effects {
            self.dbus
                .emit_closed(lifecycle.id.get(), close_reason_code(reason))?;
        }
        Ok(())
    }
    fn rearm_expiry(&self) -> Result<(), String> {
        self.state.next_deadline().map_or_else(
            || self.timer.disarm(),
            |deadline| {
                self.timer.arm_after(
                    deadline
                        .saturating_sub(self.now())
                        .max(Duration::from_nanos(1)),
                )
            },
        )
    }
    fn lifecycle_for(&self, id: u32) -> Option<LifecycleToken> {
        self.state
            .records()
            .iter()
            .find(|record| record.lifecycle.id.get() == id)
            .map(|record| record.lifecycle)
    }
    fn now(&self) -> Duration {
        self.started.elapsed()
    }
    fn destroy_surface(&mut self) {
        #[cfg(test)]
        let synthetic = self.synthetic_proxies;
        #[cfg(not(test))]
        let synthetic = false;
        // SAFETY: the toast surface owns every proxy it destroys here.
        unsafe { self.toast.destroy(synthetic) };
    }
    fn disable_presentation(&mut self) {
        self.destroy_surface();
        self.target = None;
        self.layer_shell = ptr::null_mut();
    }
}

fn close_reason_code(reason: CloseReason) -> u32 {
    match reason {
        CloseReason::Expired => 1,
        CloseReason::Dismissed => 2,
        CloseReason::Requested => 3,
        CloseReason::Undefined => 4,
    }
}

unsafe fn app(data: *mut c_void) -> Option<&'static mut ToastRuntime> {
    unsafe { data.cast::<ToastRuntime>().as_mut() }
}
unsafe extern "C" fn registry_global(
    data: *mut c_void,
    registry: *mut wl_registry,
    global: u32,
    interface: *const c_char,
    version: u32,
) {
    let Some(app) = (unsafe { app(data) }) else {
        return;
    };
    let Ok(interface) = (unsafe { CStr::from_ptr(interface) }).to_str() else {
        return;
    };
    unsafe {
        match interface {
            "wl_compositor" => {
                let bound = version.min(3);
                app.compositor = registry_bind(
                    registry,
                    global,
                    c"wl_compositor".as_ptr(),
                    bound,
                    &raw const wl_compositor_interface,
                )
                .cast();
                app.compositor_version = bound;
                app.compositor_global = Some(global);
            }
            "zwlr_layer_shell_v1" => {
                app.layer_shell_version = version.min(4);
                app.layer_shell = registry_bind(
                    registry,
                    global,
                    c"zwlr_layer_shell_v1".as_ptr(),
                    app.layer_shell_version,
                    &raw const ZWLR_LAYER_SHELL_V1_INTERFACE,
                )
                .cast();
                app.layer_shell_global = Some(global);
            }
            "wl_output" if version >= 4 => {
                let proxy: *mut wl_output = registry_bind(
                    registry,
                    global,
                    c"wl_output".as_ptr(),
                    4,
                    &raw const wl_output_interface,
                )
                .cast();
                let listener = &app.output_listener;
                if !proxy.is_null() && add_listener(proxy.cast(), listener, data).is_ok() {
                    app.outputs.push(NamedOutput {
                        global,
                        proxy,
                        name: String::new(),
                        scale: 1,
                    });
                }
            }
            _ => {}
        }
    }
}
unsafe extern "C" fn registry_remove(data: *mut c_void, _: *mut wl_registry, global: u32) {
    if let Some(app) = unsafe { app(data) } {
        if app.compositor_global == Some(global) || app.layer_shell_global == Some(global) {
            if app.compositor_global == Some(global) {
                unsafe { proxy_destroy(app.compositor.cast()) };
                app.compositor = ptr::null_mut();
            }
            if app.layer_shell_global == Some(global) {
                unsafe { proxy_destroy(app.layer_shell.cast()) };
                app.layer_shell = ptr::null_mut();
            }
            app.presentation_disabled = true;
            app.disable_presentation();
            return;
        }
        if let Some(index) = app
            .outputs
            .iter()
            .position(|output| output.global == global)
        {
            let output = app.outputs.remove(index);
            unsafe { proxy_destroy(output.proxy.cast()) };
        }
        if app
            .target
            .as_ref()
            .is_some_and(|target| !app.outputs.iter().any(|output| &output.name == target))
        {
            app.destroy_surface();
            app.target = None;
        }
        app.resolve_presentation();
    }
}
unsafe extern "C" fn output_geometry(
    _: *mut c_void,
    _: *mut wl_output,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: *const c_char,
    _: *const c_char,
    _: i32,
) {
}
unsafe extern "C" fn output_mode(
    _: *mut c_void,
    _: *mut wl_output,
    _: u32,
    _: i32,
    _: i32,
    _: i32,
) {
}
unsafe extern "C" fn output_done(data: *mut c_void, _: *mut wl_output) {
    if let Some(app) = unsafe { app(data) } {
        app.resolve_presentation();
    }
}
unsafe extern "C" fn output_scale(data: *mut c_void, output: *mut wl_output, scale: i32) {
    if let Some(app) = unsafe { app(data) } {
        if let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output) {
            entry.scale = scale.max(1);
        }
        app.resolve_presentation();
    }
}
unsafe extern "C" fn output_name(data: *mut c_void, output: *mut wl_output, name: *const c_char) {
    if let Some(app) = unsafe { app(data) }
        && !name.is_null()
        && let Ok(name) = unsafe { CStr::from_ptr(name) }.to_str()
        && let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output)
    {
        entry.name = name.to_owned();
    }
}
unsafe extern "C" fn output_description(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}
unsafe extern "C" fn layer_configure(
    data: *mut c_void,
    layer: *mut zwlr_layer_surface_v1,
    serial: u32,
    width: u32,
    height: u32,
) {
    if let Some(app) = unsafe { app(data) }
        && app.toast.owns_layer(layer)
    {
        // SAFETY: the acknowledged proxy is the live layer surface that sent this configure.
        unsafe { app.toast.configure(serial, width, height) };
    }
}
unsafe extern "C" fn layer_closed(data: *mut c_void, _: *mut zwlr_layer_surface_v1) {
    if let Some(app) = unsafe { app(data) } {
        app.destroy_surface();
        app.target = None;
        app.presentation_disabled = true;
    }
}
unsafe extern "C" fn frame_done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
    if let Some(app) = unsafe { app(data) } {
        unsafe { proxy_destroy(callback.cast()) };
        if app.toast.retire_frame(callback) {
            app.try_render();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notification::model::{NotificationRequest, Timeout, Urgency};

    fn runtime_with_notification() -> ToastRuntime {
        let mut runtime = ToastRuntime::new().expect("test runtime should initialize");
        runtime.synthetic_proxies = true;
        runtime.toast.surface = std::ptr::NonNull::<wl_surface>::dangling().as_ptr();
        runtime.toast.layer = std::ptr::NonNull::<zwlr_layer_surface_v1>::dangling().as_ptr();
        runtime.toast.frame = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        runtime.toast.configured = true;
        let outcome = runtime.state.receive(
            NotificationRequest {
                replaces_id: None,
                summary: "summary".into(),
                body: "body".into(),
                actions: Vec::new(),
                urgency: Urgency::Normal,
                timeout: Timeout::SenderDefault,
            },
            Duration::ZERO,
        );
        assert!(outcome.accepted.is_some());
        runtime
    }

    fn assert_presentation_torn_down(runtime: &ToastRuntime) {
        assert!(runtime.toast.surface.is_null());
        assert!(runtime.toast.layer.is_null());
        assert!(runtime.toast.frame.is_null());
        assert!(runtime.toast.renderer.is_none());
        assert!(!runtime.toast.configured);
    }

    fn assert_notification_runtime_remains_alive(runtime: &mut ToastRuntime) {
        assert_eq!(runtime.state.records().len(), 1);
        let plan = runtime
            .dbus
            .prepare_poll()
            .expect("presentation teardown must not stop D-Bus polling");
        assert!(NotificationDbus::poll_timeout(&plan) >= -1);
        runtime.dbus.abort_poll();
    }

    fn outputs() -> Vec<NamedOutput> {
        vec![
            NamedOutput {
                global: 1,
                proxy: ptr::null_mut(),
                name: "DP-1".into(),
                scale: 1,
            },
            NamedOutput {
                global: 2,
                proxy: ptr::null_mut(),
                name: "HDMI-A-1".into(),
                scale: 2,
            },
        ]
    }
    #[test]
    fn resolver_uses_one_focused_matching_connector() {
        assert_eq!(
            resolve_target(&outputs(), Some(r#"[{"name":"DP-1","focused":true}]"#)),
            TargetResolution::Focused("DP-1".into())
        );
    }
    #[test]
    fn resolver_falls_back_for_missing_or_multiple_focus() {
        assert_eq!(
            resolve_target(&outputs(), None),
            TargetResolution::Fallback("DP-1".into())
        );
        assert_eq!(
            resolve_target(
                &outputs(),
                Some(r#"[{"name":"DP-1","focused":true},{"name":"HDMI-A-1","focused":true}]"#)
            ),
            TargetResolution::Fallback("DP-1".into())
        );
    }
    #[test]
    fn resolver_is_unavailable_without_named_outputs() {
        assert_eq!(
            resolve_target(&[], Some("[]")),
            TargetResolution::Unavailable
        );
    }
    #[test]
    fn resolver_falls_back_for_malformed_or_unmatched_focus() {
        assert_eq!(
            resolve_target(
                &outputs(),
                Some(r#"[{"name":"not a connector","focused":true}]"#)
            ),
            TargetResolution::Fallback("DP-1".into())
        );
        assert_eq!(
            resolve_target(&outputs(), Some(r#"[{"name":"eDP-2","focused":true}]"#)),
            TargetResolution::Fallback("DP-1".into())
        );
    }
    #[test]
    fn configure_gate_and_scale_are_explicit_state() {
        let mut pacing = RenderPacing::default();
        pacing.mark_dirty();
        assert!(!pacing.can_render(0, 0));
        assert_eq!(SurfaceScale::Integer(2).buffer_scale(), 2);
    }

    #[test]
    fn focused_monitor_deadline_bounds_poll_and_requery_schedule() {
        let now = Instant::now();
        assert_eq!(
            bounded_poll_timeout(-1, now, now + Duration::from_millis(7)),
            7
        );
        assert_eq!(
            bounded_poll_timeout(3, now, now + Duration::from_millis(7)),
            3
        );
        assert_eq!(
            bounded_poll_timeout(9, now, now + Duration::from_millis(7)),
            7
        );
    }

    #[test]
    fn output_limit_keeps_the_child_until_the_poll_loop_reaps_it() {
        let now = Instant::now();
        let mut child = Command::new("sh")
            .args(["-c", "printf x; exec sleep 30"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("test child should start");
        let stdout = child.stdout.take().expect("test child should have stdout");
        set_nonblocking(stdout.as_raw_fd()).expect("test stdout should become nonblocking");
        let mut query = HyprQuery {
            child,
            stdout,
            bytes: vec![0; 64 * 1024],
            deadline: now + Duration::from_secs(30),
            terminated: false,
        };

        let mut fds = [PollFd {
            fd: query.fd(),
            events: POLLIN,
            revents: 0,
        }];
        // SAFETY: the query owns its stdout descriptor for this bounded test poll.
        assert_eq!(unsafe { poll(fds.as_mut_ptr(), fds.len(), 1_000) }, 1);
        assert!(matches!(
            query.read_ready(now),
            HyprQueryStatus::Pending | HyprQueryStatus::Finished(None)
        ));

        assert!(query.terminated);
        assert_eq!(query.deadline, now + HYPR_REAP_INTERVAL);
        for _ in 0..100 {
            let timeout = bounded_poll_timeout(1_000, Instant::now(), query.deadline);
            let mut fds = [PollFd {
                fd: query.fd(),
                events: POLLIN,
                revents: 0,
            }];
            // SAFETY: the query owns its stdout descriptor for this bounded test poll.
            assert!(unsafe { poll(fds.as_mut_ptr(), fds.len(), timeout) } >= 0);
            if matches!(
                query.read_ready(Instant::now()),
                HyprQueryStatus::Finished(None)
            ) {
                return;
            }
            assert!(query.deadline > Instant::now());
        }
        panic!("poll-driven reap did not observe the killed test child");
    }

    #[test]
    fn target_output_removal_tears_down_only_toast_presentation() {
        let mut runtime = runtime_with_notification();
        runtime.outputs = outputs();
        runtime.target = Some("DP-1".into());

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime. All proxy
        // fields are null, so the lifecycle path performs no Wayland request or destruction.
        unsafe {
            registry_remove(
                (&mut runtime as *mut ToastRuntime).cast(),
                ptr::null_mut(),
                1,
            );
        }

        assert_eq!(runtime.outputs.len(), 1);
        assert_eq!(runtime.outputs[0].name, "HDMI-A-1");
        assert!(runtime.target.is_none());
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn layer_closed_tears_down_only_toast_presentation() {
        let mut runtime = runtime_with_notification();
        runtime.target = Some("DP-1".into());

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime with no
        // live Wayland proxies, exercising the terminal layer-surface transition only.
        unsafe {
            layer_closed((&mut runtime as *mut ToastRuntime).cast(), ptr::null_mut());
        }

        assert!(runtime.presentation_disabled);
        assert!(runtime.target.is_none());
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn presentation_unavailable_does_not_stop_notification_service() {
        let mut runtime = runtime_with_notification();
        runtime.target = Some("DP-1".into());
        runtime.layer_shell_global = Some(8);

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime with no
        // live Wayland proxies, exercising layer-shell global removal only.
        unsafe {
            registry_remove(
                (&mut runtime as *mut ToastRuntime).cast(),
                ptr::null_mut(),
                8,
            );
        }

        assert!(runtime.presentation_disabled);
        assert!(runtime.layer_shell.is_null());
        assert!(runtime.target.is_none());
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn render_failure_retires_frame_and_keeps_notification_service_alive() {
        let mut runtime = runtime_with_notification();
        runtime.target = Some("DP-1".into());

        runtime.finish_render(Err("synthetic EGL failure".into()));

        assert!(runtime.presentation_disabled);
        assert!(runtime.target.is_none());
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn a_surface_claims_only_its_own_layer_and_frame_proxies() {
        let mut surface = LayerSurface::default();
        let layer = std::ptr::NonNull::<zwlr_layer_surface_v1>::dangling().as_ptr();
        let owned_frame = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        let mut foreign = 0_u8;
        let foreign_frame = (&raw mut foreign).cast::<wl_callback>();

        assert!(!surface.owns_layer(ptr::null_mut()));
        surface.layer = layer;
        surface.frame = owned_frame;

        assert!(surface.owns_layer(layer));
        assert!(!surface.owns_layer(ptr::null_mut()));
        assert!(!surface.retire_frame(foreign_frame));
        assert_eq!(surface.frame, owned_frame);
        assert!(surface.retire_frame(owned_frame));
        assert!(surface.frame.is_null());
        assert!(!surface.retire_frame(ptr::null_mut()));
    }

    #[test]
    fn unchanged_target_does_not_recreate_the_toast_surface() {
        assert!(!target_changed(Some("DP-1"), Some("DP-1")));
        assert!(target_changed(Some("DP-1"), Some("HDMI-A-1")));
        assert!(target_changed(Some("DP-1"), None));
    }
}
