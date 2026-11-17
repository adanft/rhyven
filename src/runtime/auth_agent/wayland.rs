//! Typed callbacks only; protocol numbers and ABI metadata stay in platform::wayland.
use super::*;
use std::ffi::{CStr, c_char};

// SAFETY for this module's callbacks: data is the boxed State, exclusively dispatched on its
// owning thread. Listener tables are static; all proxies are destroyed before State is freed.
unsafe fn state<'a>(data: *mut c_void) -> &'a mut State {
    unsafe { &mut *data.cast::<State>() }
}
pub(super) static REGISTRY: RegistryListener = RegistryListener {
    global,
    global_remove: removed,
};
pub(super) static SYNC: CallbackListener = CallbackListener { done: sync_done };
pub(super) static FRAME: CallbackListener = CallbackListener { done: frame_done };
pub(super) static LAYER: LayerListener = LayerListener { configure, closed };
pub(super) static SURFACE: SurfaceListener = SurfaceListener {
    enter: surface_enter,
    leave: surface_leave,
};
static SEAT: SeatListener = SeatListener {
    capabilities,
    name: seat_name,
};
static OUTPUT: OutputListener = OutputListener {
    geometry,
    mode,
    done: output_done,
    scale: output_scale,
    name: output_name,
    description: output_name,
};
static KEYBOARD: KeyboardListener = KeyboardListener {
    keymap,
    enter: key_enter,
    leave: key_leave,
    key,
    modifiers,
    repeat_info: repeat,
};
static POINTER: PointerListener = PointerListener {
    enter: pointer_enter,
    leave: pointer_leave,
    motion,
    button,
    axis,
    frame: pointer_frame,
    axis_source,
    axis_stop,
    axis_discrete,
};

unsafe extern "C" fn global(
    data: *mut c_void,
    registry: *mut wl_registry,
    name: u32,
    interface: *const c_char,
    version: u32,
) {
    let s = unsafe { state(data) };
    if s.failure.is_some() || interface.is_null() || version == 0 {
        return;
    }
    // SAFETY: Wayland supplies a NUL-terminated interface identifier for this invocation.
    let interface = unsafe { CStr::from_ptr(interface) };
    unsafe {
        match interface.to_bytes() {
            b"wl_compositor" if s.compositor.is_null() => {
                if version < 3 {
                    s.fail("rhyven polkit requires wl_compositor version 3");
                    return;
                }
                s.compositor = registry_bind(
                    registry,
                    name,
                    interface.as_ptr(),
                    version.min(4),
                    &raw const wl_compositor_interface,
                )
                .cast();
                s.compositor_name = Some(name);
                if s.compositor.is_null() {
                    s.fail("cannot bind authentication compositor");
                }
            }
            b"zwlr_layer_shell_v1" if s.shell.is_null() => {
                s.shell_version = version.min(4);
                s.shell = registry_bind(
                    registry,
                    name,
                    interface.as_ptr(),
                    s.shell_version,
                    &raw const ZWLR_LAYER_SHELL_V1_INTERFACE,
                )
                .cast();
                s.shell_name = Some(name);
                if s.shell.is_null() {
                    s.fail("cannot bind authentication layer shell");
                }
            }
            b"wl_seat" if s.seat.is_null() => {
                s.seat = registry_bind(
                    registry,
                    name,
                    interface.as_ptr(),
                    version.min(5),
                    &raw const wl_seat_interface,
                )
                .cast();
                s.seat_name = Some(name);
                if s.seat.is_null() || add_listener(s.seat.cast(), &SEAT, data).is_err() {
                    s.fail("cannot listen to authentication seat");
                }
            }
            b"wp_cursor_shape_manager_v1" if s.cursor_manager.is_null() => {
                s.cursor_manager = registry_bind(
                    registry,
                    name,
                    interface.as_ptr(),
                    version.min(1),
                    &raw const WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
                )
                .cast();
                s.cursor_name = Some(name);
            }
            b"wp_viewporter" if !s.scaling.viewporter.is_bound() => {
                let raw = registry_bind(
                    registry,
                    name,
                    interface.as_ptr(),
                    1,
                    &raw const WP_VIEWPORTER_INTERFACE,
                )
                .cast();
                s.scaling.viewporter.bind(raw, name);
            }
            b"wp_fractional_scale_manager_v1" if !s.scaling.manager.is_bound() => {
                let raw = registry_bind(
                    registry,
                    name,
                    interface.as_ptr(),
                    1,
                    &raw const WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
                )
                .cast();
                s.scaling.manager.bind(raw, name);
            }
            b"wl_output" if s.outputs.len() < 16 => {
                let raw: *mut wl_output = registry_bind(
                    registry,
                    name,
                    interface.as_ptr(),
                    version.min(2),
                    &raw const wl_output_interface,
                )
                .cast();
                if raw.is_null() {
                    s.fail("cannot bind authentication output");
                    return;
                }
                s.outputs.push(Output {
                    name,
                    raw,
                    scale: 1,
                });
                if add_listener(raw.cast(), &OUTPUT, data).is_err() {
                    s.fail("cannot listen to authentication output");
                }
            }
            b"wl_output" => s.fail("authentication output budget exceeded"),
            _ => {}
        }
    }
}
unsafe extern "C" fn removed(data: *mut c_void, _: *mut wl_registry, name: u32) {
    let s = unsafe { state(data) };
    if let Err(_error) = s.scaling_removed(name) {
        s.fail("cannot restore integer authentication presentation");
    }
    if s.cursor_name == Some(name) {
        unsafe {
            proxy_destroy(s.cursor_device.cast());
            proxy_destroy(s.cursor_manager.cast());
        }
        s.cursor_device = ptr::null_mut();
        s.cursor_manager = ptr::null_mut();
        s.cursor_name = None;
        s.cursor_announced = None;
    }
    if [s.compositor_name, s.shell_name, s.seat_name].contains(&Some(name)) {
        s.local_teardown = true;
        s.fail("required authentication Wayland global was removed");
    } else if s.dialog.is_some() && s.selected_output == Some(name) {
        // Only wl_output is removed. The compositor and layer-shell globals still own
        // live surface objects: destroy those normally, and destroy wl_output locally below.
        s.presentation_lost("request cancelled: active output removed");
    }
    if let Some(index) = s.outputs.iter().position(|output| output.name == name) {
        let output = s.outputs.remove(index);
        unsafe {
            proxy_destroy(output.raw.cast());
        }
    }
}
unsafe extern "C" fn sync_done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
    let s = unsafe { state(data) };
    if callback == s.sync {
        s.sync = ptr::null_mut();
        s.sync_done = true;
    }
    unsafe {
        proxy_destroy(callback.cast());
    }
}
unsafe extern "C" fn frame_done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
    let s = unsafe { state(data) };
    s.surface.retire_frame(callback);
    unsafe {
        proxy_destroy(callback.cast());
    }
}
unsafe extern "C" fn configure(
    data: *mut c_void,
    layer: *mut zwlr_layer_surface_v1,
    serial: u32,
    w: u32,
    h: u32,
) {
    let s = unsafe { state(data) };
    if s.failure.is_none() && s.surface.owns_layer(layer) {
        unsafe {
            s.surface.configure(serial, w, h);
        }
        if let Err(error) = s.apply_scale() {
            s.fail(error);
            return;
        }
        // Physical eligibility stays here; draw validates the actual measured content height.
        if Layout::column_width(s.surface.width) <= 0.0 || !usable_surface_size(&s.surface) {
            s.fail("authentication output is too small");
        }
    }
}
unsafe extern "C" fn closed(data: *mut c_void, layer: *mut zwlr_layer_surface_v1) {
    let s = unsafe { state(data) };
    if s.surface.owns_layer(layer) {
        s.presentation_lost("request cancelled: compositor closed the dialog");
    }
}

unsafe extern "C" fn surface_enter(
    data: *mut c_void,
    surface: *mut wl_surface,
    output: *mut wl_output,
) {
    let s = unsafe { state(data) };
    if surface.is_null() || surface != s.surface.surface || s.failure.is_some() {
        return;
    }
    match s.entered_output(output) {
        Ok(_) => {
            if let Err(error) = s.apply_scale() {
                s.fail(error);
            }
        }
        Err(error) => s.fail(error),
    }
}
unsafe extern "C" fn surface_leave(
    data: *mut c_void,
    surface: *mut wl_surface,
    output: *mut wl_output,
) {
    let s = unsafe { state(data) };
    if surface == s.surface.surface
        && s.outputs
            .iter()
            .any(|known| Some(known.name) == s.selected_output && known.raw == output)
    {
        s.cancel();
    }
}
unsafe extern "C" fn capabilities(data: *mut c_void, _: *mut wl_seat, caps: u32) {
    let s = unsafe { state(data) };
    if s.failure.is_some() {
        return;
    }
    unsafe {
        keyboard_capability(
            s,
            caps & WL_SEAT_CAPABILITY_KEYBOARD != 0,
            |s| {
                match Keyboard::new() {
                    Ok(k) => s.xkb = Some(k),
                    Err(_) => {
                        s.fail("authentication keyboard unavailable");
                        return;
                    }
                }
                s.keyboard = seat_get_keyboard(s.seat);
                if s.keyboard.is_null() || add_listener(s.keyboard.cast(), &KEYBOARD, data).is_err()
                {
                    s.fail("cannot listen to authentication keyboard");
                }
            },
            |keyboard| keyboard_release(keyboard),
        );
        pointer_capability(
            s,
            caps & WL_SEAT_CAPABILITY_POINTER != 0,
            |s| {
                s.pointer = seat_get_pointer(s.seat);
                if s.pointer.is_null() || add_listener(s.pointer.cast(), &POINTER, data).is_err() {
                    s.fail("cannot listen to authentication pointer");
                }
            },
            |object| match object {
                PointerObject::Cursor(cursor) => {
                    cursor_shape_device_destroy(cursor);
                    proxy_destroy(cursor.cast());
                }
                PointerObject::Pointer(pointer) => pointer_release(pointer),
            },
        );
    }
}

/// Creation/retirement effects are substituted by tests; capability transitions are real.
fn keyboard_capability(
    s: &mut State,
    present: bool,
    create: impl FnOnce(&mut State),
    retire: impl FnOnce(*mut wl_keyboard),
) {
    if present && s.keyboard.is_null() {
        create(s);
    } else if !present && !s.keyboard.is_null() {
        let keyboard = std::mem::replace(&mut s.keyboard, ptr::null_mut());
        s.presentation_lost("request cancelled: keyboard removed");
        s.repeat_info = None;
        s.xkb = None;
        retire(keyboard);
    }
}

/// The callback owns policy and ordering; tests substitute only allocation/destruction effects.
enum PointerObject {
    Cursor(*mut wp_cursor_shape_device_v1),
    Pointer(*mut wl_pointer),
}
fn pointer_capability(
    s: &mut State,
    present: bool,
    create: impl FnOnce(&mut State),
    mut retire: impl FnMut(PointerObject),
) {
    if present && s.pointer.is_null() {
        create(s);
    } else if !present && !s.pointer.is_null() {
        let cursor = std::mem::replace(&mut s.cursor_device, ptr::null_mut());
        let pointer = std::mem::replace(&mut s.pointer, ptr::null_mut());
        s.clear_pointer();
        if !cursor.is_null() {
            retire(PointerObject::Cursor(cursor));
        }
        retire(PointerObject::Pointer(pointer));
        s.cancel();
    }
}
unsafe extern "C" fn keymap(
    data: *mut c_void,
    _: *mut wl_keyboard,
    format: u32,
    fd: i32,
    size: u32,
) {
    let s = unsafe { state(data) };
    s.repeat = None;
    if let Some(xkb) = &mut s.xkb {
        if xkb.install_keymap(format, fd, size).is_err() {
            s.fail("authentication keymap failed");
        }
    } else {
        Keyboard::close_keymap_fd(fd);
    }
    s.keyboard_state_changed();
}
unsafe extern "C" fn key_enter(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    surface: *mut wl_surface,
    _: *mut c_void,
) {
    let s = unsafe { state(data) };
    if !surface.is_null() && surface == s.surface.surface {
        s.enter_focus(Instant::now());
    }
}
unsafe extern "C" fn key_leave(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    surface: *mut wl_surface,
) {
    let s = unsafe { state(data) };
    if surface == s.surface.surface {
        s.leave_focus();
    }
}
unsafe extern "C" fn key(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: u32,
    key: u32,
    pressed: u32,
) {
    let s = unsafe { state(data) };
    if pressed != WL_KEYBOARD_KEY_STATE_PRESSED {
        if s.repeat.is_some_and(|(held, _)| held == key) {
            s.repeat = None;
        }
        return;
    }
    let repeatable = s.press(key);
    s.repeat = s.repeat_info.filter(|_| repeatable).map(|info| {
        (
            key,
            Instant::now() + Duration::from_millis(u64::from(info.delay_millis)),
        )
    });
}
unsafe extern "C" fn modifiers(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    depressed: u32,
    latched: u32,
    locked: u32,
    group: u32,
) {
    let s = unsafe { state(data) };
    let was_visible = s.caps_lock_visible();
    if let Some(xkb) = &mut s.xkb {
        xkb.update_modifiers(depressed, latched, locked, group);
    }
    if was_visible != s.caps_lock_visible() {
        s.keyboard_state_changed();
    }
}
unsafe extern "C" fn pointer_enter(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    surface: *mut wl_surface,
    x: i32,
    y: i32,
) {
    let s = unsafe { state(data) };
    if !surface.is_null() && surface == s.surface.surface {
        s.pointer_serial = Some(serial);
        s.cursor_announced = None;
        if !s.cursor_manager.is_null() && s.failure.is_none() {
            // SAFETY: manager and pointer are live; only this pointer-enter serial authorizes shape.
            unsafe {
                if s.cursor_device.is_null() {
                    s.cursor_device = cursor_shape_manager_get_pointer(s.cursor_manager, s.pointer);
                }
            }
        }
        s.pointer_position = Some((x >> WL_FIXED_FRACTION_BITS, y >> WL_FIXED_FRACTION_BITS));
        s.refresh_hover();
        s.update_cursor();
    }
}
unsafe extern "C" fn pointer_leave(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    surface: *mut wl_surface,
) {
    let s = unsafe { state(data) };
    if surface == s.surface.surface {
        s.clear_pointer();
    }
}
unsafe extern "C" fn motion(data: *mut c_void, _: *mut wl_pointer, _: u32, x: i32, y: i32) {
    let s = unsafe { state(data) };
    if s.pointer_serial.is_some() {
        s.pointer_position = Some((x >> WL_FIXED_FRACTION_BITS, y >> WL_FIXED_FRACTION_BITS));
        s.refresh_hover();
        s.update_cursor();
    }
}
unsafe extern "C" fn button(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: u32,
    button: u32,
    pressed: u32,
) {
    let s = unsafe { state(data) };
    if button == BTN_LEFT
        && s.output_ready
        && pressed == WL_POINTER_BUTTON_STATE_PRESSED
        && let Some((x, y)) = s.pointer_position
    {
        s.click(x, y);
    }
}
unsafe extern "C" fn axis(data: *mut c_void, _: *mut wl_pointer, _: u32, axis: u32, value: i32) {
    let s = unsafe { state(data) };
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL && value != 0 {
        if let Some(dialog) = &mut s.dialog {
            let control = s
                .pointer_position
                .and_then(|(x, y)| dialog.control_at(x, y));
            if let Some(control @ (Focus::Body | Focus::Above | Focus::Error)) = control {
                dialog.scroll_text(control, value > 0, 3);
            }
        }
        s.surface.pacing.mark_dirty();
    }
}
unsafe extern "C" fn output_scale(data: *mut c_void, raw: *mut wl_output, scale: i32) {
    let s = unsafe { state(data) };
    if s.failure.is_some() {
        return;
    }
    if !(1..=8).contains(&scale) {
        s.fail("unsupported authentication output scale");
        return;
    }
    if let Some(output) = s.outputs.iter_mut().find(|output| output.raw == raw) {
        output.scale = scale;
        if s.selected_output == Some(output.name)
            && !s.surface.surface.is_null()
            && let Err(error) = s.apply_scale()
        {
            s.fail(error);
        }
    }
}
unsafe extern "C" fn seat_name(_: *mut c_void, _: *mut wl_seat, _: *const c_char) {}
unsafe extern "C" fn geometry(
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
unsafe extern "C" fn mode(_: *mut c_void, _: *mut wl_output, _: u32, _: i32, _: i32, _: i32) {}
unsafe extern "C" fn output_done(_: *mut c_void, _: *mut wl_output) {}
unsafe extern "C" fn output_name(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}
unsafe extern "C" fn repeat(data: *mut c_void, _: *mut wl_keyboard, rate: i32, delay: i32) {
    let s = unsafe { state(data) };
    s.repeat_info = KeyRepeat::from_wayland(rate, delay);
    s.repeat = None;
}
unsafe extern "C" fn pointer_frame(_: *mut c_void, _: *mut wl_pointer) {}
unsafe extern "C" fn axis_source(_: *mut c_void, _: *mut wl_pointer, _: u32) {}
unsafe extern "C" fn axis_stop(_: *mut c_void, _: *mut wl_pointer, _: u32, _: u32) {}
unsafe extern "C" fn axis_discrete(_: *mut c_void, _: *mut wl_pointer, _: u32, _: i32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_loss_cancels_only_active_input_and_can_regain_a_fresh_keyboard() {
        for active in [false, true] {
            let fixture = crate::platform::polkit::test_agent();
            let mut state = State::new(Theme::DEFAULT, 1000);
            state.agent = Some(fixture.agent);
            let mut old_keyboard = 1_u8;
            let mut new_keyboard = 2_u8;
            // Tokens are retired only by the injected closure, never through native FFI.
            state.keyboard = (&mut old_keyboard as *mut u8).cast();
            state.xkb = Some(Keyboard::new().unwrap());
            state.repeat_info = Some(KeyRepeat {
                rate_per_second: 25,
                delay_millis: 200,
            });
            if active {
                let mut dialog = super::super::tests::dialog();
                let prompt = PromptId {
                    session: dialog.model.session(),
                    generation: 1,
                };
                let mut response = Response::new(false).unwrap();
                response.insert("fixture");
                dialog.response = Some((prompt, response));
                state.dialog = Some(dialog);
                state.repeat = Some((30, Instant::now()));
            }
            keyboard_capability(
                &mut state,
                false,
                |_| panic!("loss cannot allocate"),
                |raw| assert_eq!(raw, (&mut old_keyboard as *mut u8).cast()),
            );
            assert!(state.failure.is_none());
            assert!(state.keyboard.is_null() && state.xkb.is_none());
            assert!(state.repeat_info.is_none() && state.repeat.is_none());
            assert!(
                state
                    .dialog
                    .as_ref()
                    .is_none_or(|dialog| dialog.response.is_none())
            );
            assert_eq!(
                state.dialog.as_ref().map(|dialog| dialog.model.phase()),
                active.then_some(&Phase::Cancelling)
            );
            let deadline = state.timing.deadline();
            keyboard_capability(
                &mut state,
                false,
                |_| unreachable!(),
                |_| panic!("double retirement"),
            );
            assert_eq!(state.timing.deadline(), deadline);
            keyboard_capability(
                &mut state,
                true,
                |s| {
                    s.keyboard = (&mut new_keyboard as *mut u8).cast();
                    s.xkb = Some(Keyboard::new().unwrap());
                },
                |_| panic!("regain cannot retire"),
            );
            keyboard_capability(
                &mut state,
                true,
                |_| panic!("duplicate allocation"),
                |_| unreachable!(),
            );
            assert!(state.xkb.is_some());
            assert!(
                state
                    .dialog
                    .as_ref()
                    .is_none_or(|dialog| dialog.response.is_none())
            );
            // Remove the token before any assertion/teardown that uses native destruction.
            state.keyboard = ptr::null_mut();
            if active {
                let id = crate::features::authentication::RequestId(1);
                assert!(state.agent.as_ref().unwrap().cancelled_for_test(id));
                fixture
                    .terminal
                    .try_send((id, crate::features::authentication::Outcome::Cancelled))
                    .unwrap();
                state.backend_events().unwrap();
                assert!(state.dialog.is_none());
                assert!(state.agent.as_ref().unwrap().acknowledged_for_test(id));
            }
            assert!(state.check().is_ok());
        }
    }

    #[test]
    fn caps_lock_follows_modifiers_keymap_replacement_and_focus_without_reading_input() {
        use std::io::Write;
        use std::os::fd::IntoRawFd;
        fn install(s: &mut State) {
            let text = b"xkb_keymap { xkb_keycodes { minimum = 8; maximum = 255; <AD01> = 24; }; xkb_types { type \"ONE_LEVEL\" { modifiers = none; map[none] = Level1; }; }; xkb_compat { }; xkb_symbols { key <AD01> { [ q ] }; }; };\0";
            let path =
                std::env::temp_dir().join(format!("rhyven-auth-caps-{}", std::process::id()));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            file.write_all(text).unwrap();
            let file = std::fs::File::open(&path).unwrap();
            std::fs::remove_file(path).unwrap();
            // SAFETY: ownership of the real file descriptor is transferred to the keymap callback.
            unsafe {
                keymap(
                    s.data(),
                    ptr::null_mut(),
                    1,
                    file.into_raw_fd(),
                    text.len() as u32,
                );
            }
        }
        let mut s = State::new(Theme::DEFAULT, 1000);
        s.xkb = Some(Keyboard::new().unwrap());
        let mut dialog = super::super::tests::dialog();
        let prompt = PromptId {
            session: dialog.model.session(),
            generation: 1,
        };
        dialog.model.prompt(
            prompt,
            crate::features::authentication::Text::new("Password:").unwrap(),
            false,
        );
        let mut response = Response::new(false).unwrap();
        response.insert("fixture");
        dialog.response = Some((prompt, response));
        s.dialog = Some(dialog);
        install(&mut s);
        let now = Instant::now();
        s.enter_focus(now);
        assert!(!s.caps_lock_visible());
        // SAFETY: callbacks update only this State's real XKB object, never a Wayland proxy.
        unsafe {
            modifiers(s.data(), ptr::null_mut(), 0, 2, 0, 0, 0);
        }
        assert!(!s.caps_lock_visible(), "depressed Lock is not locked Lock");
        unsafe {
            modifiers(s.data(), ptr::null_mut(), 0, 0, 0, 2, 0);
        }
        assert!(s.caps_lock_visible());
        assert!(s.surface.pacing.is_dirty());
        let lines = super::super::presentation::public_lines(
            &s.dialog.as_ref().unwrap().model,
            s.caps_lock_visible(),
            |text| Ok(vec![text.to_owned()]),
        )
        .unwrap();
        assert_eq!(lines.above, ["Caps Lock is on"]);
        assert!(lines.error.is_empty());
        assert_eq!(
            s.dialog
                .as_ref()
                .unwrap()
                .response
                .as_ref()
                .unwrap()
                .1
                .characters(),
            7
        );
        install(&mut s);
        assert!(
            !s.caps_lock_visible(),
            "a replacement keymap cannot retain the old lock state"
        );
        unsafe {
            modifiers(s.data(), ptr::null_mut(), 0, 0, 0, 2, 0);
        }
        s.leave_focus();
        assert!(!s.caps_lock_visible());
        assert!(s.dialog.as_ref().unwrap().response.is_none());
        s.enter_focus(now);
        assert!(
            !s.caps_lock_visible(),
            "late focus cannot reopen a cancelling prompt"
        );
    }

    #[test]
    fn pointer_callbacks_clear_serial_and_ignore_motion_after_leave() {
        let mut s = State::new(Theme::DEFAULT, 1000);
        let mut dialog = super::super::tests::dialog();
        let prompt = PromptId {
            session: dialog.model.session(),
            generation: 1,
        };
        dialog.response = Some((prompt, Response::new(false).unwrap()));
        dialog.layout = Layout::new(640, 480);
        s.dialog = Some(dialog);
        s.output_ready = true;
        let raw = std::ptr::NonNull::<wl_surface>::dangling().as_ptr();
        s.surface.surface = raw;
        let layout = s.dialog.as_ref().unwrap().layout.unwrap();
        let x = (layout.response.x as i32 + 1) << WL_FIXED_FRACTION_BITS;
        let y = (layout.response.y as i32 + 1) << WL_FIXED_FRACTION_BITS;
        // SAFETY: no cursor manager is present; callbacks only compare the token and update state.
        unsafe {
            (POINTER.enter)(s.data(), ptr::null_mut(), 31, raw, x, y);
            (POINTER.motion)(s.data(), ptr::null_mut(), 0, x + 1, y);
        }
        assert_eq!(
            s.cursor_request(),
            Some((31, WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT))
        );
        assert_eq!(s.dialog.as_ref().unwrap().focus, Focus::Response);
        // SAFETY: the same token is comparison-only; these callbacks make no native calls.
        unsafe {
            (POINTER.leave)(s.data(), ptr::null_mut(), 32, raw);
            (POINTER.motion)(s.data(), ptr::null_mut(), 0, x, y);
        }
        assert!(s.cursor_request().is_none());
        assert!(s.pointer_position.is_none());
        assert!(s.dialog.as_ref().unwrap().hovered.is_none());
        s.surface.surface = ptr::null_mut();
    }

    #[test]
    fn pointer_loss_retires_dependents_cancels_only_active_and_regains_fresh_state() {
        for active in [false, true] {
            let fixture = crate::platform::polkit::test_agent();
            let mut state = State::new(Theme::DEFAULT, 1000);
            state.agent = Some(fixture.agent);
            let mut old_pointer = 1_u8;
            let mut old_cursor = 2_u8;
            let mut new_pointer = 3_u8;
            // Address tokens are consumed only by the fake ownership effects, never native calls.
            state.pointer = (&mut old_pointer as *mut u8).cast();
            state.cursor_device = (&mut old_cursor as *mut u8).cast();
            state.pointer_position = Some((10, 20));
            state.pointer_serial = Some(17);
            state.cursor_announced = Some((17, WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT));
            if active {
                let mut dialog = super::super::tests::dialog();
                let prompt = PromptId {
                    session: dialog.model.session(),
                    generation: 1,
                };
                let mut response = Response::new(false).unwrap();
                response.insert("fixture");
                dialog.response = Some((prompt, response));
                state.dialog = Some(dialog);
                state.repeat = Some((30, Instant::now()));
            }
            let mut retired = Vec::new();
            pointer_capability(
                &mut state,
                false,
                |_| panic!("loss cannot allocate"),
                |object| match object {
                    PointerObject::Cursor(cursor) => {
                        assert_eq!(cursor, (&mut old_cursor as *mut u8).cast());
                        retired.push("cursor");
                    }
                    PointerObject::Pointer(pointer) => {
                        assert_eq!(pointer, (&mut old_pointer as *mut u8).cast());
                        retired.push("pointer");
                    }
                },
            );
            assert_eq!(retired, ["cursor", "pointer"]);
            assert!(state.pointer.is_null() && state.cursor_device.is_null());
            assert!(state.pointer_position.is_none());
            assert!(state.pointer_serial.is_none() && state.cursor_announced.is_none());
            assert!(state.failure.is_none());
            assert!(state.repeat.is_none());
            assert!(state.dialog.as_ref().is_none_or(|d| d.response.is_none()));
            assert_eq!(
                state.dialog.as_ref().map(|d| d.model.phase()),
                active.then_some(&Phase::Cancelling)
            );
            let deadline = state.timing.deadline();
            pointer_capability(
                &mut state,
                false,
                |_| panic!("loss cannot allocate"),
                |_| panic!("double retirement"),
            );
            assert_eq!(state.timing.deadline(), deadline);
            pointer_capability(
                &mut state,
                true,
                |s| {
                    assert!(s.cursor_device.is_null());
                    s.pointer = (&mut new_pointer as *mut u8).cast();
                },
                |_| panic!("regain cannot retire"),
            );
            assert_eq!(state.pointer, (&mut new_pointer as *mut u8).cast());
            // Retire tokens through the same seam before State's native teardown.
            pointer_capability(&mut state, false, |_| unreachable!(), |_| {});
            if active {
                fixture
                    .terminal
                    .try_send((
                        crate::features::authentication::RequestId(1),
                        crate::features::authentication::Outcome::Cancelled,
                    ))
                    .unwrap();
                state.backend_events().unwrap();
                assert!(state.dialog.is_none());
                assert!(state.timing.deadline().is_none());
                assert!(state.failure.is_none());
            }
        }
    }
}
