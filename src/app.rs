//! Application orchestration: Wayland lifecycle, input policy, and render pacing.

use crate::platform::wayland::*;
use crate::render::Renderer;
use crate::ui::Panel;
use std::ffi::{CStr, c_char, c_void};
use std::ptr;

const WL_SEAT_CAPABILITY_POINTER: u32 = 1;
const WL_SEAT_CAPABILITY_KEYBOARD: u32 = 2;
const WL_POINTER_BUTTON_STATE_PRESSED: u32 = 1;
const WL_KEYBOARD_KEY_STATE_PRESSED: u32 = 1;
const KEY_ESC: u32 = 1;

unsafe extern "C" {
    fn close(fd: i32) -> i32;
}

struct Output {
    name: u32,
    proxy: *mut wl_output,
    scale: i32,
}

pub struct App {
    display: *mut wl_display,
    registry: *mut wl_registry,
    compositor: *mut wl_compositor,
    compositor_name: Option<u32>,
    compositor_version: u32,
    layer_shell: *mut zwlr_layer_shell_v1,
    layer_shell_name: Option<u32>,
    layer_shell_version: u32,
    layer: *mut zwlr_layer_surface_v1,
    surface: *mut wl_surface,
    seat: *mut wl_seat,
    seat_name: Option<u32>,
    pointer: *mut wl_pointer,
    keyboard: *mut wl_keyboard,
    outputs: Vec<Output>,
    entered_outputs: Vec<u32>,
    buffer_scale: i32,
    frame_callback: *mut wl_callback,
    frame_ready: bool,
    dirty: bool,
    renderer: Option<Renderer>,
    panel: Panel,
    width: i32,
    height: i32,
    pointer_x: i32,
    pointer_y: i32,
    running: bool,
    failure: Option<String>,
}

impl App {
    pub fn run() -> Result<(), String> {
        let mut app = Self::new();
        // SAFETY: `app` stays pinned on this stack for the complete dispatch loop;
        // Wayland callbacks receive only this pointer and run on this thread.
        unsafe {
            app.display = wl_display_connect(ptr::null());
            if app.display.is_null() {
                return Err("unable to connect to the Wayland compositor".into());
            }
            app.registry = display_get_registry(app.display);
            if app.registry.is_null() {
                return Err("unable to create the Wayland registry".into());
            }
            add_listener(
                app.registry.cast(),
                &REGISTRY_LISTENER,
                (&mut app as *mut Self).cast(),
            )?;
            if wl_display_roundtrip(app.display) < 0 || !app.running {
                return Err(app
                    .failure
                    .take()
                    .unwrap_or_else(|| "Wayland interface discovery failed".into()));
            }
            if app.compositor.is_null()
                || app.compositor_version < 3
                || app.layer_shell.is_null()
                || app.seat.is_null()
            {
                return Err(
                    "the compositor does not offer wl_compositor v3, wlr-layer-shell, or wl_seat"
                        .into(),
                );
            }

            app.surface = compositor_create_surface(app.compositor);
            app.layer =
                layer_shell_get_surface(app.layer_shell, app.surface, app.layer_shell_version);
            if app.surface.is_null() || app.layer.is_null() {
                return Err("unable to create the layer-shell surface".into());
            }
            add_listener(
                app.surface.cast(),
                &SURFACE_LISTENER,
                (&mut app as *mut Self).cast(),
            )?;
            layer_set_size(app.layer, 0, 0);
            layer_set_anchor(app.layer, 1 | 2 | 4 | 8);
            // Center against the physical output rather than the usable area below a bar.
            layer_set_exclusive_zone(app.layer, -1);
            layer_set_keyboard_interactivity(app.layer, 1);
            add_listener(
                app.layer.cast(),
                &LAYER_LISTENER,
                (&mut app as *mut Self).cast(),
            )?;
            app.apply_buffer_scale();
            surface_commit(app.surface);
            while app.running {
                if wl_display_dispatch(app.display) < 0 {
                    app.fail("lost the connection to the Wayland compositor");
                }
            }
        }
        app.failure.take().map_or(Ok(()), Err)
    }

    fn new() -> Self {
        Self {
            display: ptr::null_mut(),
            registry: ptr::null_mut(),
            compositor: ptr::null_mut(),
            compositor_name: None,
            compositor_version: 0,
            layer_shell: ptr::null_mut(),
            layer_shell_name: None,
            layer_shell_version: 0,
            layer: ptr::null_mut(),
            surface: ptr::null_mut(),
            seat: ptr::null_mut(),
            seat_name: None,
            pointer: ptr::null_mut(),
            keyboard: ptr::null_mut(),
            outputs: Vec::new(),
            entered_outputs: Vec::new(),
            buffer_scale: 1,
            frame_callback: ptr::null_mut(),
            frame_ready: true,
            dirty: false,
            renderer: None,
            panel: Panel::launcher(),
            width: 0,
            height: 0,
            pointer_x: -1,
            pointer_y: -1,
            running: true,
            failure: None,
        }
    }

    fn fail(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.failure.is_none() {
            eprintln!("wayface: {message}");
            self.failure = Some(message);
        }
        self.running = false;
    }

    unsafe fn configure(&mut self, serial: u32, width: u32, height: u32) {
        // SAFETY: The configure event authorizes acknowledging this serial on the live layer surface.
        unsafe { layer_ack_configure(self.layer, serial) };
        self.width = width as i32;
        self.height = height as i32;
        self.dirty = true;
        self.try_render();
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.try_render();
    }

    fn try_render(&mut self) {
        if !self.running || !self.dirty || !self.frame_ready || self.width <= 0 || self.height <= 0
        {
            return;
        }
        let Some(physical_width) = self.width.checked_mul(self.buffer_scale) else {
            self.fail("buffer width overflows while applying the output scale");
            return;
        };
        let Some(physical_height) = self.height.checked_mul(self.buffer_scale) else {
            self.fail("buffer height overflows while applying the output scale");
            return;
        };

        if self.renderer.is_none() {
            // SAFETY: Display and surface are live until teardown; Renderer owns only EGL resources.
            match unsafe { Renderer::new(self.display, self.surface) } {
                Ok(renderer) => self.renderer = Some(renderer),
                Err(error) => {
                    self.fail(format!("EGL initialization failed: {error}"));
                    return;
                }
            }
        }

        // Request the callback before eglSwapBuffers commits this frame. Exactly one callback is kept.
        // SAFETY: The surface is live and the callback proxy is retained until `frame_done`.
        let callback = unsafe { surface_frame(self.surface) };
        if callback.is_null() {
            self.fail("unable to request a Wayland frame callback");
            return;
        }
        // SAFETY: Callback and app pointers stay valid through the dispatch loop.
        if let Err(error) =
            unsafe { add_listener(callback.cast(), &FRAME_LISTENER, (self as *mut Self).cast()) }
        {
            // SAFETY: The callback was just allocated and has no future use after listener setup failed.
            unsafe { proxy_destroy(callback.cast()) };
            self.fail(error);
            return;
        }
        self.frame_callback = callback;
        self.frame_ready = false;
        let logical_rect = self.panel.rounded_rect(self.width, self.height);
        // SAFETY: Renderer owns EGL state and receives the live Wayland surface plus validated dimensions.
        let Some(renderer) = self.renderer.as_mut() else {
            self.fail("the renderer could not be initialized");
            return;
        };
        let result = unsafe {
            renderer.render(
                self.surface,
                physical_width,
                physical_height,
                logical_rect.scaled(self.buffer_scale as f32),
            )
        };
        if let Err(error) = result {
            self.fail(format!("wayface renderer: {error}"));
            return;
        }
        self.dirty = false;
    }

    fn preferred_scale(&self) -> i32 {
        self.entered_outputs
            .iter()
            .filter_map(|name| self.outputs.iter().find(|output| output.name == *name))
            .map(|output| output.scale.max(1))
            .max()
            .unwrap_or(1)
    }

    unsafe fn apply_buffer_scale(&mut self) {
        let scale = self.preferred_scale();
        if scale != self.buffer_scale {
            self.buffer_scale = scale;
            if !self.surface.is_null() {
                // SAFETY: startup requires wl_compositor v3 and scale is guaranteed positive.
                unsafe { surface_set_buffer_scale(self.surface, scale) };
            }
            self.mark_dirty();
        }
    }

    unsafe fn destroy_input(&mut self) {
        // SAFETY: These are local objects. Avoid release requests because the seat may already be gone.
        unsafe { proxy_destroy(self.pointer.cast()) };
        unsafe { proxy_destroy(self.keyboard.cast()) };
        self.pointer = ptr::null_mut();
        self.keyboard = ptr::null_mut();
    }

    unsafe fn destroy_surface(&mut self) {
        // SAFETY: Renderer owns the wl_egl_window, so it must be dropped before its wl_surface.
        self.renderer.take();
        unsafe { proxy_destroy(self.frame_callback.cast()) };
        unsafe { proxy_destroy(self.layer.cast()) };
        unsafe { proxy_destroy(self.surface.cast()) };
        self.frame_callback = ptr::null_mut();
        self.layer = ptr::null_mut();
        self.surface = ptr::null_mut();
    }

    fn click(&mut self) {
        if !self
            .panel
            .contains(self.width, self.height, self.pointer_x, self.pointer_y)
        {
            self.running = false;
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // SAFETY: All calls only free local client proxy state; no protocol request is sent during teardown.
        unsafe {
            self.destroy_input();
            self.destroy_surface();
            for output in &self.outputs {
                proxy_destroy(output.proxy.cast());
            }
            proxy_destroy(self.seat.cast());
            proxy_destroy(self.layer_shell.cast());
            proxy_destroy(self.compositor.cast());
            proxy_destroy(self.registry.cast());
            if !self.display.is_null() {
                wl_display_disconnect(self.display);
            }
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
            }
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
            proxy_destroy(app.seat.cast());
            app.seat = ptr::null_mut();
            app.fail("wl_seat was removed");
        } else if let Some(index) = app.outputs.iter().position(|output| output.name == name) {
            let output = app.outputs.remove(index);
            proxy_destroy(output.proxy.cast());
            app.entered_outputs.retain(|entered| *entered != name);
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
            }
        } else if capabilities & WL_SEAT_CAPABILITY_POINTER == 0 {
            proxy_destroy(app.pointer.cast());
            app.pointer = ptr::null_mut();
        }
        if capabilities & WL_SEAT_CAPABILITY_KEYBOARD != 0 && app.keyboard.is_null() {
            app.keyboard = seat_get_keyboard(seat);
            if app.keyboard.is_null()
                || add_listener(app.keyboard.cast(), &KEYBOARD_LISTENER, data).is_err()
            {
                app.fail("unable to register the wl_keyboard listener");
            }
        } else if capabilities & WL_SEAT_CAPABILITY_KEYBOARD == 0 {
            proxy_destroy(app.keyboard.cast());
            app.keyboard = ptr::null_mut();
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

unsafe extern "C" fn pointer_enter(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: *mut wl_surface,
    x: i32,
    y: i32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_x = x >> 8;
        app.pointer_y = y >> 8;
    }
}
unsafe extern "C" fn pointer_leave(_: *mut c_void, _: *mut wl_pointer, _: u32, _: *mut wl_surface) {
}
unsafe extern "C" fn pointer_motion(data: *mut c_void, _: *mut wl_pointer, _: u32, x: i32, y: i32) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_x = x >> 8;
        app.pointer_y = y >> 8;
    }
}
unsafe extern "C" fn pointer_button(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: u32,
    _: u32,
    state: u32,
) {
    if state == WL_POINTER_BUTTON_STATE_PRESSED
        && let Some(app) = unsafe { app_from_data(data) }
    {
        app.click();
    }
}
unsafe extern "C" fn pointer_axis(_: *mut c_void, _: *mut wl_pointer, _: u32, _: u32, _: i32) {}
unsafe extern "C" fn pointer_frame(_: *mut c_void, _: *mut wl_pointer) {}
unsafe extern "C" fn pointer_axis_source(_: *mut c_void, _: *mut wl_pointer, _: u32) {}
unsafe extern "C" fn pointer_axis_stop(_: *mut c_void, _: *mut wl_pointer, _: u32, _: u32) {}
unsafe extern "C" fn pointer_axis_discrete(_: *mut c_void, _: *mut wl_pointer, _: u32, _: i32) {}

unsafe extern "C" fn keyboard_keymap(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    fd: i32,
    _: u32,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if fd < 0 {
        app.fail("wl_keyboard.keymap received an invalid file descriptor");
        return;
    }
    // SAFETY: Wayland transfers ownership of this fd to the client; close it once and never retry on EINTR.
    if unsafe { close(fd) } != 0 {
        app.fail("unable to close the wl_keyboard.keymap file descriptor");
    }
}
unsafe extern "C" fn keyboard_enter(
    _: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: *mut wl_surface,
    _: *mut c_void,
) {
}
unsafe extern "C" fn keyboard_leave(
    _: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: *mut wl_surface,
) {
}
unsafe extern "C" fn keyboard_key(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: u32,
    key: u32,
    state: u32,
) {
    if key == KEY_ESC
        && state == WL_KEYBOARD_KEY_STATE_PRESSED
        && let Some(app) = unsafe { app_from_data(data) }
    {
        app.running = false;
    }
}
unsafe extern "C" fn keyboard_modifiers(
    _: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: u32,
    _: u32,
    _: u32,
    _: u32,
) {
}
unsafe extern "C" fn keyboard_repeat_info(_: *mut c_void, _: *mut wl_keyboard, _: i32, _: i32) {}

static REGISTRY_LISTENER: RegistryListener = RegistryListener {
    global: registry_global,
    global_remove: registry_remove,
};
static LAYER_LISTENER: LayerListener = LayerListener {
    configure: layer_configure,
    closed: layer_closed,
};
static SURFACE_LISTENER: SurfaceListener = SurfaceListener {
    enter: surface_enter,
    leave: surface_leave,
};
static FRAME_LISTENER: CallbackListener = CallbackListener { done: frame_done };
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
