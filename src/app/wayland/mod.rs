//! Wayland-owned transient metadata and protocol-policy predicates.

use super::*;
use crate::platform::wayland::{wl_output, wl_surface};

mod clipboard;
mod input;
mod registry;
mod surface;

use clipboard::DATA_DEVICE_LISTENER;
pub(super) use clipboard::DATA_SOURCE_LISTENER;
use input::SEAT_LISTENER;
pub(super) use registry::REGISTRY_LISTENER;
use surface::FRACTIONAL_SCALE_LISTENER;
pub(super) use surface::{FRAME_LISTENER, LAYER_LISTENER, SURFACE_LISTENER};

pub(super) const WL_SEAT_CAPABILITY_POINTER: u32 = 1;
pub(super) const WL_SEAT_CAPABILITY_KEYBOARD: u32 = 2;
pub(super) const BTN_LEFT: u32 = 0x110;
pub(super) const WL_POINTER_BUTTON_STATE_RELEASED: u32 = 0;
pub(super) const WL_POINTER_BUTTON_STATE_PRESSED: u32 = 1;
pub(super) const WL_KEYBOARD_KEY_STATE_PRESSED: u32 = 1;
pub(super) const WL_POINTER_AXIS_VERTICAL_SCROLL: u32 = 0;
const FRACTIONAL_SCALE_DENOMINATOR: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SurfaceScale {
    Integer(i32),
    Fractional(u32),
}

impl SurfaceScale {
    pub(super) fn factor(self) -> f32 {
        match self {
            Self::Integer(scale) => scale.max(1) as f32,
            Self::Fractional(numerator) => {
                numerator.max(1) as f32 / FRACTIONAL_SCALE_DENOMINATOR as f32
            }
        }
    }

    pub(super) fn buffer_scale(self) -> i32 {
        match self {
            Self::Integer(scale) => scale.max(1),
            Self::Fractional(_) => 1,
        }
    }

    pub(super) fn physical_size(self, logical_size: i32) -> Option<i32> {
        let logical_size = u64::try_from(logical_size).ok()?;
        let numerator = match self {
            Self::Integer(scale) => u64::try_from(scale.max(1))
                .ok()?
                .checked_mul(FRACTIONAL_SCALE_DENOMINATOR)?,
            Self::Fractional(numerator) => u64::from(numerator.max(1)),
        };
        let physical_size = logical_size
            .checked_mul(numerator)?
            .checked_add(FRACTIONAL_SCALE_DENOMINATOR - 1)?
            / FRACTIONAL_SCALE_DENOMINATOR;
        i32::try_from(physical_size).ok()
    }
}

pub(super) fn select_surface_scale(
    integer_scale: i32,
    fractional_active: bool,
    preferred_fractional_scale: u32,
) -> SurfaceScale {
    if fractional_active {
        SurfaceScale::Fractional(preferred_fractional_scale.max(1))
    } else {
        SurfaceScale::Integer(integer_scale.max(1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FractionalProxyTransition {
    Keep,
    Create,
    Destroy,
}

pub(super) fn fractional_proxy_transition(
    globals_available: bool,
    has_viewport: bool,
    has_fractional_scale: bool,
) -> FractionalProxyTransition {
    match (globals_available, has_viewport, has_fractional_scale) {
        (true, false, false) => FractionalProxyTransition::Create,
        (true, true, true) | (false, false, false) => FractionalProxyTransition::Keep,
        _ => FractionalProxyTransition::Destroy,
    }
}

pub(super) struct Output {
    pub(super) name: u32,
    pub(super) proxy: *mut wl_output,
    pub(super) scale: i32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyboardCapabilityTransition {
    Acquire,
    Release,
    Unchanged,
}
pub(super) fn keyboard_capability_transition(
    has_keyboard: bool,
    capabilities: u32,
) -> KeyboardCapabilityTransition {
    match (
        has_keyboard,
        capabilities & WL_SEAT_CAPABILITY_KEYBOARD != 0,
    ) {
        (false, true) => KeyboardCapabilityTransition::Acquire,
        (true, false) => KeyboardCapabilityTransition::Release,
        _ => KeyboardCapabilityTransition::Unchanged,
    }
}
pub(super) fn keyboard_press_targets_app_surface(
    keyboard_focused: bool,
    focused_surface: *mut wl_surface,
    app_surface: *mut wl_surface,
) -> bool {
    keyboard_focused && !app_surface.is_null() && focused_surface == app_surface
}

impl App {
    pub(super) unsafe fn destroy_surface(&mut self) {
        // SAFETY: Renderer owns the wl_egl_window, so it must be dropped before its wl_surface.
        self.renderer.take();
        self.input_timing.focus_lost();
        unsafe { proxy_destroy(self.frame_callback.cast()) };
        unsafe { self.destroy_fractional_surface() };
        unsafe { proxy_destroy(self.layer.cast()) };
        unsafe { proxy_destroy(self.surface.cast()) };
        self.frame_callback = ptr::null_mut();
        self.layer = ptr::null_mut();
        self.surface = ptr::null_mut();
    }
}

impl App {
    pub(super) unsafe fn destroy_fractional_surface(&mut self) {
        // SAFETY: These are local objects. Avoid requests because either global may be gone.
        unsafe { proxy_destroy(self.fractional_scale.cast()) };
        unsafe { proxy_destroy(self.viewport.cast()) };
        self.fractional_scale = ptr::null_mut();
        self.viewport = ptr::null_mut();
    }

    pub(super) unsafe fn remove_fractional_surface_after_viewporter_removal(&mut self) {
        if !self.fractional_scale.is_null() {
            // SAFETY: The fractional-scale manager remains live while only viewporter is removed.
            unsafe { fractional_scale_destroy(self.fractional_scale) };
        }
        unsafe { self.destroy_fractional_surface() };
    }

    pub(super) unsafe fn remove_fractional_surface_after_manager_removal(&mut self) {
        if !self.viewport.is_null() {
            // SAFETY: The viewporter global remains live while only the fractional manager is removed.
            unsafe { viewport_destroy(self.viewport) };
        }
        unsafe { self.destroy_fractional_surface() };
    }

    pub(super) fn fractional_globals_available(&self) -> bool {
        !self.viewporter.is_null() && !self.fractional_scale_manager.is_null()
    }

    pub(super) fn fractional_surface_active(&self) -> bool {
        !self.viewport.is_null() && !self.fractional_scale.is_null()
    }

    pub(super) unsafe fn sync_fractional_surface(&mut self, data: *mut c_void) {
        if self.surface.is_null() {
            return;
        }
        match fractional_proxy_transition(
            self.fractional_globals_available(),
            !self.viewport.is_null(),
            !self.fractional_scale.is_null(),
        ) {
            FractionalProxyTransition::Keep => {}
            FractionalProxyTransition::Destroy => unsafe { self.destroy_fractional_surface() },
            FractionalProxyTransition::Create => {
                let viewport = unsafe { viewporter_get_viewport(self.viewporter, self.surface) };
                let fractional_scale = unsafe {
                    fractional_scale_manager_get_fractional_scale(
                        self.fractional_scale_manager,
                        self.surface,
                    )
                };
                if viewport.is_null()
                    || fractional_scale.is_null()
                    || unsafe {
                        add_listener(fractional_scale.cast(), &FRACTIONAL_SCALE_LISTENER, data)
                    }
                    .is_err()
                {
                    // Optional protocol setup failed; leave the integer path untouched.
                    unsafe { proxy_destroy(fractional_scale.cast()) };
                    unsafe { proxy_destroy(viewport.cast()) };
                    return;
                }
                self.viewport = viewport;
                self.fractional_scale = fractional_scale;
                self.preferred_fractional_scale = FRACTIONAL_SCALE_DENOMINATOR as u32;
            }
        }
    }
}

impl App {
    pub(super) unsafe fn destroy_input(&mut self) {
        // SAFETY: These are local objects. Avoid release requests because the seat may already be gone.
        self.clear_keyboard_focus();
        self.keyboard_state = None;
        self.keyboard_repeat = None;
        self.pointer_drag.end();
        self.pointer_enter_serial = None;
        self.previous_pointer_click = None;
        self.selection_serial = None;
        unsafe { proxy_destroy(self.cursor_shape_device.cast()) };
        unsafe { proxy_destroy(self.pointer.cast()) };
        unsafe { proxy_destroy(self.keyboard.cast()) };
        self.pointer = ptr::null_mut();
        self.cursor_shape_device = ptr::null_mut();
        self.keyboard = ptr::null_mut();
    }
}

impl App {
    pub(super) unsafe fn apply_buffer_scale(&mut self) {
        let scale = select_surface_scale(
            self.preferred_scale(),
            self.fractional_surface_active(),
            self.preferred_fractional_scale,
        );
        let changed = self.surface_scale != scale;
        self.surface_scale = scale;
        if !self.surface.is_null() {
            // SAFETY: startup requires wl_compositor v3 and the selected scale is positive.
            unsafe { surface_set_buffer_scale(self.surface, scale.buffer_scale()) };
            if let SurfaceScale::Fractional(_) = scale
                && self.width > 0
                && self.height > 0
                && !self.viewport.is_null()
            {
                // SAFETY: The viewport is active for this live surface and preserves configured logical size.
                unsafe { viewport_set_destination(self.viewport, self.width, self.height) };
            }
        }
        if changed {
            // Cursor geometry is physical-pixel shaped data, so output-scale changes
            // must not reuse it before the next renderer pass.
            self.cursor_map = None;
            self.mark_dirty();
        }
    }
}

impl App {
    pub(super) fn remove_output(&mut self, name: u32) -> Option<*mut wl_output> {
        let index = self.outputs.iter().position(|output| output.name == name)?;
        let output = self.outputs.remove(index);
        self.entered_outputs.retain(|entered| *entered != name);
        Some(output.proxy)
    }
}

impl App {
    pub(super) fn preferred_scale(&self) -> i32 {
        self.entered_outputs
            .iter()
            .filter_map(|name| self.outputs.iter().find(|output| output.name == *name))
            .map(|output| output.scale.max(1))
            .max()
            .unwrap_or(1)
    }
}

impl App {
    pub(super) fn mark_dirty(&mut self) {
        self.dirty = true;
        self.try_render();
    }
}

impl App {
    pub(super) fn apply_configure(&mut self, width: u32, height: u32) -> Result<(), &'static str> {
        let width = i32::try_from(width)
            .map_err(|_| "layer configure width exceeds the supported i32 range")?;
        let height = i32::try_from(height)
            .map_err(|_| "layer configure height exceeds the supported i32 range")?;
        if self.width != width || self.height != height {
            self.cursor_map = None;
        }
        self.width = width;
        self.height = height;
        self.dirty = true;
        Ok(())
    }
}

impl App {
    pub(super) unsafe fn configure(&mut self, serial: u32, width: u32, height: u32) {
        // SAFETY: The configure event authorizes acknowledging this serial on the live layer surface.
        unsafe { layer_ack_configure(self.layer, serial) };
        if let Err(error) = self.apply_configure(width, height) {
            self.fail(error);
            return;
        }
        unsafe { self.apply_buffer_scale() };
        self.try_render();
    }
}

impl App {
    pub(super) unsafe fn event_loop(&mut self) {
        while self.running {
            loop {
                if unsafe { wl_display_dispatch_pending(self.display) } < 0 {
                    self.fail(
                        "lost the connection to the Wayland compositor while dispatching events",
                    );
                    break;
                }
                if unsafe { wl_display_prepare_read(self.display) } == 0 {
                    break;
                }
            }
            if !self.running {
                break;
            }
            self.update_timer();
            if !self.running {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                break;
            }

            let flush_blocked = unsafe { wl_display_flush(self.display) } < 0;
            if flush_blocked && std::io::Error::last_os_error().raw_os_error() != Some(11) {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                self.fail("lost the connection to the Wayland compositor while flushing requests");
                break;
            }
            let Some(timer) = &self.timer else {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                self.fail("input timer is unavailable");
                break;
            };
            let clipboard_read_fd = self.clipboard_read.as_ref().map(ClipboardRead::fd);
            let clipboard_write_fds: Vec<_> = self
                .clipboard_writes
                .iter()
                .map(ClipboardWrite::fd)
                .collect();
            let mut fds = vec![
                PollFd {
                    fd: unsafe { wl_display_get_fd(self.display) },
                    events: POLLIN | if flush_blocked { POLLOUT } else { 0 },
                    revents: 0,
                },
                PollFd {
                    fd: timer.fd(),
                    events: POLLIN,
                    revents: 0,
                },
            ];
            let icon_worker_index = self.icon_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let clipboard_read_index = clipboard_read_fd.map(|fd| {
                let index = fds.len();
                fds.push(PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let clipboard_write_indices: Vec<_> = clipboard_write_fds
                .iter()
                .map(|fd| {
                    let index = fds.len();
                    fds.push(PollFd {
                        fd: *fd,
                        events: POLLOUT,
                        revents: 0,
                    });
                    index
                })
                .collect();
            // SAFETY: `fds` is a valid mutable array for the duration of this blocking call.
            let poll_result = unsafe { poll(fds.as_mut_ptr(), fds.len(), -1) };
            if poll_result < 0 {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    self.fail("unable to poll Wayland and input timer file descriptors");
                }
                continue;
            }
            if fds[0].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                self.fail("lost the connection to the Wayland compositor");
                continue;
            }
            if fds[1].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                self.fail("input timer became unavailable");
                continue;
            }
            if fds[0].revents & POLLIN != 0 {
                if unsafe { wl_display_read_events(self.display) } < 0 {
                    self.fail("lost the connection to the Wayland compositor while reading events");
                    continue;
                }
                if unsafe { wl_display_dispatch_pending(self.display) } < 0 {
                    self.fail(
                        "lost the connection to the Wayland compositor while dispatching events",
                    );
                    continue;
                }
            } else {
                // SAFETY: prepare_read succeeded above and poll did not report readable Wayland data.
                unsafe { wl_display_cancel_read(self.display) };
            }
            if self.running && fds[1].revents & POLLIN != 0 {
                if let Err(error) = timer.consume() {
                    self.fail(error);
                    continue;
                }
                let effects = self.input_timing.on_timer(self.now());
                if let Some(input) = effects.repeat {
                    self.apply_key_input(input, false);
                }
                if effects.caret_visibility_changed {
                    self.mark_dirty();
                }
                if self.now() >= self.next_icon_theme_check {
                    self.next_icon_theme_check = self.now() + ICON_THEME_POLL_INTERVAL;
                    if check_theme_changed() {
                        self.invalidate_icon_cache();
                        self.mark_dirty();
                    }
                }
            }
            if self.running
                && let Some(index) = icon_worker_index
                && fds[index].revents & (POLLIN | POLLERR | POLLHUP | POLLNVAL) != 0
            {
                if fds[index].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                    self.fail("icon worker eventfd became unavailable");
                } else {
                    self.drain_icon_results();
                }
            }
            if self.running
                && let Some(index) = clipboard_read_index
                && fds[index].revents & (POLLIN | POLLERR | POLLHUP | POLLNVAL) != 0
            {
                self.finish_clipboard_read();
            }
            if self.running {
                for (write_index, poll_index) in
                    clipboard_write_indices.into_iter().enumerate().rev()
                {
                    let ready =
                        fds[poll_index].revents & (POLLOUT | POLLERR | POLLHUP | POLLNVAL) != 0;
                    let completed = ready
                        && self
                            .clipboard_writes
                            .get_mut(write_index)
                            .is_some_and(|write| {
                                write.fd() == clipboard_write_fds[write_index] && write.consume()
                            });
                    if completed {
                        self.clipboard_writes.swap_remove(write_index);
                    }
                }
            }
        }
    }
}

impl App {
    pub(super) unsafe fn set_default_pointer_cursor(&self) {
        let Some(serial) = self.pointer_enter_serial else {
            return;
        };
        if !self.cursor_shape_device.is_null() {
            unsafe { cursor_shape_device_set_default(self.cursor_shape_device, serial) };
        }
    }
}

impl App {
    pub(super) unsafe fn ensure_seat_features(&mut self, data: *mut c_void) {
        if !self.seat.is_null() && !self.data_device_manager.is_null() && self.data_device.is_null()
        {
            self.data_device =
                unsafe { data_device_manager_get_data_device(self.data_device_manager, self.seat) };
            if self.data_device.is_null()
                || unsafe { add_listener(self.data_device.cast(), &DATA_DEVICE_LISTENER, data) }
                    .is_err()
            {
                self.fail("unable to register the wl_data_device listener");
            }
        }
        if !self.pointer.is_null()
            && !self.cursor_shape_manager.is_null()
            && self.cursor_shape_device.is_null()
        {
            self.cursor_shape_device = unsafe {
                cursor_shape_manager_get_pointer(self.cursor_shape_manager, self.pointer)
            };
            if self.cursor_shape_device.is_null() {
                // Cursor shape is an optional cosmetic feature; keep pointer input usable.
                unsafe { proxy_destroy(self.cursor_shape_manager.cast()) };
                self.cursor_shape_manager = ptr::null_mut();
                self.cursor_shape_manager_name = None;
            } else {
                unsafe { self.set_default_pointer_cursor() };
            }
        }
    }
}

impl App {
    pub(super) fn update_timer(&mut self) {
        let Some(timer) = &self.timer else {
            return;
        };
        let deadline = self
            .input_timing
            .next_deadline()
            .map_or(self.next_icon_theme_check, |input| {
                input.min(self.next_icon_theme_check)
            });
        let delay = deadline.saturating_sub(self.now());
        let result = timer.arm_after(if delay.is_zero() {
            Duration::from_nanos(1)
        } else {
            delay
        });
        if let Err(error) = result {
            self.fail(error);
        }
    }
}

unsafe fn app_from_data<'a>(data: *mut c_void) -> Option<&'a mut App> {
    // SAFETY: Wayland only receives the non-null pointer to the stack-owned App from `run`.
    unsafe { data.cast::<App>().as_mut() }
}
