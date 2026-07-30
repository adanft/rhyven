//! Wayland-owned transient metadata and protocol-policy predicates.

use super::*;
use crate::platform::wayland::{wl_output, wl_surface};

pub(super) const WL_SEAT_CAPABILITY_POINTER: u32 = 1;
pub(super) const WL_SEAT_CAPABILITY_KEYBOARD: u32 = 2;
pub(super) const BTN_LEFT: u32 = 0x110;
pub(super) const WL_POINTER_BUTTON_STATE_RELEASED: u32 = 0;
pub(super) const WL_POINTER_BUTTON_STATE_PRESSED: u32 = 1;
pub(super) const WL_KEYBOARD_KEY_STATE_PRESSED: u32 = 1;
pub(super) const WL_POINTER_AXIS_VERTICAL_SCROLL: u32 = 0;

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
        unsafe { proxy_destroy(self.layer.cast()) };
        unsafe { proxy_destroy(self.surface.cast()) };
        self.frame_callback = ptr::null_mut();
        self.layer = ptr::null_mut();
        self.surface = ptr::null_mut();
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
        if !self.update_buffer_scale() {
            return;
        }
        if !self.surface.is_null() {
            // SAFETY: startup requires wl_compositor v3 and scale is guaranteed positive.
            unsafe { surface_set_buffer_scale(self.surface, self.buffer_scale) };
        }
        self.mark_dirty();
    }
}

impl App {
    pub(super) fn update_buffer_scale(&mut self) -> bool {
        let scale = self.preferred_scale();
        if scale != self.buffer_scale {
            self.buffer_scale = scale;
            true
        } else {
            false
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

unsafe extern "C" fn registry_global(
    data: *mut c_void,
    registry: *mut wl_registry,
    name: u32,
    interface: *const c_char,
    version: u32,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if interface.is_null() {
        app.fail("the Wayland registry sent a null interface name");
        return;
    }
    // SAFETY: The protocol supplies a NUL-terminated interface name for this callback.
    let interface = unsafe { CStr::from_ptr(interface) }.to_bytes();
    // SAFETY: Registry and interface metadata are live for the callback's duration.
    unsafe {
        if interface == b"wl_compositor" && app.compositor.is_null() {
            app.compositor = registry_bind(
                registry,
                name,
                c"wl_compositor".as_ptr(),
                version.min(4),
                &raw const wl_compositor_interface,
            )
            .cast();
            app.compositor_name = Some(name);
            app.compositor_version = version.min(4);
        } else if interface == b"zwlr_layer_shell_v1" && app.layer_shell.is_null() {
            app.layer_shell = registry_bind(
                registry,
                name,
                c"zwlr_layer_shell_v1".as_ptr(),
                version.min(4),
                &raw const ZWLR_LAYER_SHELL_V1_INTERFACE,
            )
            .cast();
            app.layer_shell_name = Some(name);
            app.layer_shell_version = version.min(4);
        } else if interface == b"wl_seat" && app.seat.is_null() {
            app.seat = registry_bind(
                registry,
                name,
                c"wl_seat".as_ptr(),
                version.min(5),
                &raw const wl_seat_interface,
            )
            .cast();
            app.seat_name = Some(name);
            if app.seat.is_null() || add_listener(app.seat.cast(), &SEAT_LISTENER, data).is_err() {
                app.fail("unable to register the wl_seat listener");
            } else {
                app.ensure_seat_features(data);
            }
        } else if interface == b"wp_cursor_shape_manager_v1" && app.cursor_shape_manager.is_null() {
            app.cursor_shape_manager = registry_bind(
                registry,
                name,
                c"wp_cursor_shape_manager_v1".as_ptr(),
                version.min(1),
                &raw const WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
            )
            .cast();
            if app.cursor_shape_manager.is_null() {
                // Optional protocol: retain normal pointer behavior without cursor-shape control.
            } else {
                app.cursor_shape_manager_name = Some(name);
                app.ensure_seat_features(data);
            }
        } else if interface == b"wl_data_device_manager" && app.data_device_manager.is_null() {
            app.data_device_manager = registry_bind(
                registry,
                name,
                c"wl_data_device_manager".as_ptr(),
                version.min(1),
                &raw const wl_data_device_manager_interface,
            )
            .cast();
            app.data_device_manager_name = Some(name);
            app.ensure_seat_features(data);
        } else if interface == b"wl_output" {
            let output: *mut wl_output = registry_bind(
                registry,
                name,
                c"wl_output".as_ptr(),
                version.min(2),
                &raw const wl_output_interface,
            )
            .cast();
            if output.is_null() || add_listener(output.cast(), &OUTPUT_LISTENER, data).is_err() {
                app.fail("unable to register the wl_output listener");
            } else {
                app.outputs.push(Output {
                    name,
                    proxy: output,
                    scale: 1,
                });
            }
        }
    }
}

unsafe extern "C" fn registry_remove(data: *mut c_void, _: *mut wl_registry, name: u32) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    // SAFETY: Removed globals permit only local proxy destruction.
    unsafe {
        if app.compositor_name == Some(name) {
            app.destroy_surface();
            proxy_destroy(app.compositor.cast());
            app.compositor = ptr::null_mut();
            app.fail("wl_compositor was removed");
        } else if app.layer_shell_name == Some(name) {
            app.destroy_surface();
            proxy_destroy(app.layer_shell.cast());
            app.layer_shell = ptr::null_mut();
            app.fail("wlr-layer-shell was removed");
        } else if app.seat_name == Some(name) {
            app.destroy_input();
            app.destroy_clipboard();
            proxy_destroy(app.seat.cast());
            app.seat = ptr::null_mut();
            app.fail("wl_seat was removed");
        } else if app.cursor_shape_manager_name == Some(name) {
            proxy_destroy(app.cursor_shape_device.cast());
            proxy_destroy(app.cursor_shape_manager.cast());
            app.cursor_shape_device = ptr::null_mut();
            app.cursor_shape_manager = ptr::null_mut();
            app.cursor_shape_manager_name = None;
        } else if app.data_device_manager_name == Some(name) {
            app.destroy_clipboard();
            proxy_destroy(app.data_device_manager.cast());
            app.data_device_manager = ptr::null_mut();
            app.data_device_manager_name = None;
        } else if let Some(output) = app.remove_output(name) {
            proxy_destroy(output.cast());
            app.apply_buffer_scale();
        }
    }
}

unsafe extern "C" fn layer_configure(
    data: *mut c_void,
    _: *mut zwlr_layer_surface_v1,
    serial: u32,
    width: u32,
    height: u32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        unsafe { app.configure(serial, width, height) };
    }
}
unsafe extern "C" fn layer_closed(data: *mut c_void, _: *mut zwlr_layer_surface_v1) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.input_timing.focus_lost();
        app.running = false;
    }
}

unsafe extern "C" fn surface_enter(data: *mut c_void, _: *mut wl_surface, output: *mut wl_output) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if let Some(entry) = app.outputs.iter().find(|entry| entry.proxy == output)
        && !app.entered_outputs.contains(&entry.name)
    {
        app.entered_outputs.push(entry.name);
    }
    unsafe { app.apply_buffer_scale() };
}
unsafe extern "C" fn surface_leave(data: *mut c_void, _: *mut wl_surface, output: *mut wl_output) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if let Some(entry) = app.outputs.iter().find(|entry| entry.proxy == output) {
        app.entered_outputs.retain(|name| *name != entry.name);
    }
    unsafe { app.apply_buffer_scale() };
}

unsafe extern "C" fn frame_done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    // SAFETY: The callback has delivered its one event and is now only freed locally.
    unsafe { proxy_destroy(callback.cast()) };
    if app.frame_callback == callback {
        app.frame_callback = ptr::null_mut();
        app.frame_ready = true;
        app.try_render();
    }
}

unsafe extern "C" fn seat_capabilities(data: *mut c_void, seat: *mut wl_seat, capabilities: u32) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    // SAFETY: Capability-created proxies belong to the current live seat.
    unsafe {
        if capabilities & WL_SEAT_CAPABILITY_POINTER != 0 && app.pointer.is_null() {
            app.pointer = seat_get_pointer(seat);
            if app.pointer.is_null()
                || add_listener(app.pointer.cast(), &POINTER_LISTENER, data).is_err()
            {
                app.fail("unable to register the wl_pointer listener");
            } else {
                app.ensure_seat_features(data);
            }
        } else if capabilities & WL_SEAT_CAPABILITY_POINTER == 0 {
            proxy_destroy(app.cursor_shape_device.cast());
            app.cursor_shape_device = ptr::null_mut();
            app.pointer_enter_serial = None;
            if matches!(app.selection_serial, Some(SelectionSerial::Pointer(_))) {
                app.selection_serial = None;
            }
            proxy_destroy(app.pointer.cast());
            app.pointer = ptr::null_mut();
        }
        match keyboard_capability_transition(!app.keyboard.is_null(), capabilities) {
            KeyboardCapabilityTransition::Acquire => {
                app.keyboard = seat_get_keyboard(seat);
                if app.keyboard.is_null()
                    || add_listener(app.keyboard.cast(), &KEYBOARD_LISTENER, data).is_err()
                {
                    app.fail("unable to register the wl_keyboard listener");
                } else {
                    match Keyboard::new() {
                        Ok(keyboard) => {
                            if let Some(diagnostic) = keyboard.compose_diagnostic() {
                                eprintln!("wayface: {diagnostic}");
                            }
                            app.keyboard_state = Some(keyboard);
                        }
                        Err(error) => app.fail(error),
                    }
                }
            }
            KeyboardCapabilityTransition::Release => {
                app.clear_keyboard_focus();
                app.keyboard_state = None;
                app.keyboard_repeat = None;
                proxy_destroy(app.keyboard.cast());
                app.keyboard = ptr::null_mut();
            }
            KeyboardCapabilityTransition::Unchanged => {}
        }
    }
}
unsafe extern "C" fn seat_name(_: *mut c_void, _: *mut wl_seat, _: *const c_char) {}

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
unsafe extern "C" fn output_done(_: *mut c_void, _: *mut wl_output) {}
unsafe extern "C" fn output_scale(data: *mut c_void, output: *mut wl_output, scale: i32) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output) {
        entry.scale = scale.max(1);
    }
    unsafe { app.apply_buffer_scale() };
}
unsafe extern "C" fn output_name(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}
unsafe extern "C" fn output_description(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}

pub(super) unsafe extern "C" fn pointer_enter(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    _: *mut wl_surface,
    x: i32,
    y: i32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_x = x >> 8;
        app.pointer_y = y >> 8;
        app.pointer_enter_serial = Some(serial);
        if app.update_hovered_app() {
            app.mark_dirty();
        }
        unsafe { app.set_default_pointer_cursor() };
    }
}
pub(super) unsafe extern "C" fn pointer_leave(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_drag.end();
        app.pointer_enter_serial = None;
        app.previous_pointer_click = None;
        if app.hovered_app.take().is_some() {
            app.mark_dirty();
        }
        if matches!(app.selection_serial, Some(SelectionSerial::Pointer(_))) {
            app.selection_serial = None;
        }
    }
}
unsafe extern "C" fn pointer_motion(data: *mut c_void, _: *mut wl_pointer, _: u32, x: i32, y: i32) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_x = x >> 8;
        app.pointer_y = y >> 8;
        app.pointer_motion();
    }
}
unsafe extern "C" fn pointer_button(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    time_millis: u32,
    button: u32,
    state: u32,
) {
    if button != BTN_LEFT {
        return;
    }
    if let Some(app) = unsafe { app_from_data(data) } {
        match state {
            WL_POINTER_BUTTON_STATE_PRESSED => {
                app.selection_serial = Some(SelectionSerial::Pointer(serial));
                app.pointer_press(time_millis);
            }
            WL_POINTER_BUTTON_STATE_RELEASED => app.pointer_drag.end(),
            _ => {}
        }
    }
}
unsafe extern "C" fn pointer_axis(_: *mut c_void, _: *mut wl_pointer, _: u32, _: u32, _: i32) {}
unsafe extern "C" fn pointer_frame(_: *mut c_void, _: *mut wl_pointer) {}
unsafe extern "C" fn pointer_axis_source(_: *mut c_void, _: *mut wl_pointer, _: u32) {}
unsafe extern "C" fn pointer_axis_stop(_: *mut c_void, _: *mut wl_pointer, _: u32, _: u32) {}
unsafe extern "C" fn pointer_axis_discrete(
    data: *mut c_void,
    _: *mut wl_pointer,
    axis: u32,
    discrete: i32,
) {
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL
        && let Some(app) = unsafe { app_from_data(data) }
        && app.scroll_app_grid(discrete)
    {
        app.mark_dirty();
    }
}

unsafe extern "C" fn keyboard_keymap(
    data: *mut c_void,
    _: *mut wl_keyboard,
    format: u32,
    fd: i32,
    size: u32,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        Keyboard::close_keymap_fd(fd);
        return;
    };
    app.input_timing.stop_repeat();
    let Some(keyboard) = app.keyboard_state.as_mut() else {
        Keyboard::close_keymap_fd(fd);
        app.fail("wl_keyboard.keymap arrived without keyboard state");
        return;
    };
    if let Err(error) = keyboard.install_keymap(format, fd, size) {
        app.fail(error);
    }
}
unsafe extern "C" fn keyboard_enter(
    data: *mut c_void,
    _: *mut wl_keyboard,
    serial: u32,
    surface: *mut wl_surface,
    _: *mut c_void,
) {
    if let Some(app) = unsafe { app_from_data(data) }
        && surface == app.surface
    {
        app.keyboard_focused = true;
        app.keyboard_focus_surface = surface;
        app.selection_serial = Some(SelectionSerial::Keyboard(serial));
        if app.input_timing.focus_gained(app.now()) {
            app.mark_dirty();
        }
    }
}
unsafe extern "C" fn keyboard_leave(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    surface: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data(data) }
        && app.keyboard_focus_surface == surface
    {
        app.clear_keyboard_focus();
    }
}
pub(super) unsafe extern "C" fn keyboard_key(
    data: *mut c_void,
    _: *mut wl_keyboard,
    serial: u32,
    _: u32,
    key: u32,
    state: u32,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if state != WL_KEYBOARD_KEY_STATE_PRESSED {
        app.input_timing.stop_repeat_for(key);
        return;
    }
    if !keyboard_press_targets_app_surface(
        app.keyboard_focused,
        app.keyboard_focus_surface,
        app.surface,
    ) {
        return;
    }
    app.selection_serial = Some(SelectionSerial::Keyboard(serial));
    let input = app
        .keyboard_state
        .as_mut()
        .and_then(|keyboard| keyboard.input_for_key(key));
    if let Some(input) = input {
        let now = app.now();
        if let Some(repeat_input) = app
            .keyboard_state
            .as_ref()
            .and_then(|keyboard| keyboard.repeat_input_for_key(&input, key))
        {
            app.input_timing
                .start_repeat(key, &repeat_input, app.keyboard_repeat, now);
        }
        app.apply_key_input(input, true);
    }
}
unsafe extern "C" fn keyboard_modifiers(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    depressed: u32,
    latched: u32,
    locked: u32,
    group: u32,
) {
    if let Some(app) = unsafe { app_from_data(data) }
        && let Some(keyboard) = app.keyboard_state.as_mut()
    {
        keyboard.update_modifiers(depressed, latched, locked, group);
    }
}
unsafe extern "C" fn keyboard_repeat_info(
    data: *mut c_void,
    _: *mut wl_keyboard,
    rate: i32,
    delay: i32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.keyboard_repeat = KeyRepeat::from_wayland(rate, delay);
        if app.keyboard_repeat.is_none() {
            app.input_timing.stop_repeat();
        }
    }
}

unsafe extern "C" fn data_device_offer(
    data: *mut c_void,
    _: *mut wl_data_device,
    offer: *mut wl_data_offer,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if offer.is_null()
        // SAFETY: The callback-introduced offer is owned by this client if non-null.
        || unsafe { add_listener(offer.cast(), &DATA_OFFER_LISTENER, data) }.is_err()
    {
        // SAFETY: A null proxy is harmless; a listener-less offer must not leak.
        unsafe { proxy_destroy(offer.cast()) };
        return;
    }
    app.clipboard_offers.push(ClipboardOffer {
        proxy: offer,
        utf8: false,
        plain: false,
    });
}

unsafe extern "C" fn data_offer_mime(
    data: *mut c_void,
    offer: *mut wl_data_offer,
    mime: *const c_char,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if mime.is_null() {
        return;
    }
    // SAFETY: Wayland provides a NUL-terminated MIME name for this callback.
    let mime = unsafe { CStr::from_ptr(mime) }.to_bytes();
    if let Some(entry) = app.clipboard_offer_mut(offer) {
        entry.utf8 |= mime == b"text/plain;charset=utf-8";
        entry.plain |= mime == b"text/plain";
    }
}

unsafe extern "C" fn data_device_enter(
    data: *mut c_void,
    _: *mut wl_data_device,
    _: u32,
    _: *mut wl_surface,
    _: i32,
    _: i32,
    offer: *mut wl_data_offer,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.drag_offer = offer;
    }
}
unsafe extern "C" fn data_device_leave(data: *mut c_void, _: *mut wl_data_device) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    let offer = app.drag_offer;
    app.drag_offer = ptr::null_mut();
    if offer == app.selection_offer || offer.is_null() {
        return;
    }
    if let Some(index) = app
        .clipboard_offers
        .iter()
        .position(|entry| entry.proxy == offer)
    {
        let offer = app.clipboard_offers.remove(index);
        // SAFETY: This drag offer is no longer valid after `leave` and is locally owned.
        unsafe { proxy_destroy(offer.proxy.cast()) };
    }
}
unsafe extern "C" fn data_device_motion(
    _: *mut c_void,
    _: *mut wl_data_device,
    _: u32,
    _: i32,
    _: i32,
) {
}
unsafe extern "C" fn data_device_drop(_: *mut c_void, _: *mut wl_data_device) {}
unsafe extern "C" fn data_device_selection(
    data: *mut c_void,
    _: *mut wl_data_device,
    offer: *mut wl_data_offer,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    let old = app.selection_offer;
    app.selection_offer = offer;
    if old.is_null() || old == offer || old == app.drag_offer {
        return;
    }
    if let Some(index) = app
        .clipboard_offers
        .iter()
        .position(|entry| entry.proxy == old)
    {
        let old = app.clipboard_offers.remove(index);
        // SAFETY: The replaced selection offer is locally owned and no longer selected.
        unsafe { proxy_destroy(old.proxy.cast()) };
    }
}

unsafe extern "C" fn data_source_target(_: *mut c_void, _: *mut wl_data_source, _: *const c_char) {}
unsafe extern "C" fn data_source_send(
    data: *mut c_void,
    source: *mut wl_data_source,
    mime: *const c_char,
    fd: i32,
) {
    if fd < 0 {
        return;
    }
    // SAFETY: Wayland transfers ownership of the descriptor to this callback.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if mime.is_null() {
        return;
    }
    // SAFETY: Wayland provides a NUL-terminated MIME name for this callback.
    let mime = unsafe { CStr::from_ptr(mime) }.to_bytes();
    if mime != b"text/plain;charset=utf-8" && mime != b"text/plain" {
        return;
    }
    let Some(text) = app.clipboard_source_text(source).map(ToOwned::to_owned) else {
        return;
    };
    match ClipboardWrite::new(fd, text) {
        Ok(write) => {
            if !app.enqueue_clipboard_write(write) {
                eprintln!("wayface: too many concurrent clipboard transfers");
            }
        }
        Err(error) => eprintln!("wayface: {error}"),
    }
}
unsafe extern "C" fn data_source_cancelled(data: *mut c_void, source: *mut wl_data_source) {
    if let Some(app) = unsafe { app_from_data(data) }
        && let Some(source) = app.take_clipboard_source(source)
    {
        // SAFETY: The compositor cancelled this client-owned source.
        unsafe { proxy_destroy(source.proxy.cast()) };
    }
}

pub(super) static REGISTRY_LISTENER: RegistryListener = RegistryListener {
    global: registry_global,
    global_remove: registry_remove,
};
pub(super) static LAYER_LISTENER: LayerListener = LayerListener {
    configure: layer_configure,
    closed: layer_closed,
};
pub(super) static SURFACE_LISTENER: SurfaceListener = SurfaceListener {
    enter: surface_enter,
    leave: surface_leave,
};
pub(super) static FRAME_LISTENER: CallbackListener = CallbackListener { done: frame_done };
static SEAT_LISTENER: SeatListener = SeatListener {
    capabilities: seat_capabilities,
    name: seat_name,
};
static OUTPUT_LISTENER: OutputListener = OutputListener {
    geometry: output_geometry,
    mode: output_mode,
    done: output_done,
    scale: output_scale,
    name: output_name,
    description: output_description,
};
static POINTER_LISTENER: PointerListener = PointerListener {
    enter: pointer_enter,
    leave: pointer_leave,
    motion: pointer_motion,
    button: pointer_button,
    axis: pointer_axis,
    frame: pointer_frame,
    axis_source: pointer_axis_source,
    axis_stop: pointer_axis_stop,
    axis_discrete: pointer_axis_discrete,
};
static KEYBOARD_LISTENER: KeyboardListener = KeyboardListener {
    keymap: keyboard_keymap,
    enter: keyboard_enter,
    leave: keyboard_leave,
    key: keyboard_key,
    modifiers: keyboard_modifiers,
    repeat_info: keyboard_repeat_info,
};
static DATA_DEVICE_LISTENER: DataDeviceListener = DataDeviceListener {
    data_offer: data_device_offer,
    enter: data_device_enter,
    leave: data_device_leave,
    motion: data_device_motion,
    drop: data_device_drop,
    selection: data_device_selection,
};
static DATA_OFFER_LISTENER: DataOfferListener = DataOfferListener {
    offer: data_offer_mime,
};
pub(super) static DATA_SOURCE_LISTENER: DataSourceListener = DataSourceListener {
    target: data_source_target,
    send: data_source_send,
    cancelled: data_source_cancelled,
};
