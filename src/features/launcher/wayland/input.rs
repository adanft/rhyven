//! Seat, pointer, and keyboard protocol listener definitions.

use super::*;

pub(crate) static SEAT_LISTENER: SeatListener = SeatListener {
    capabilities: seat_capabilities,
    name: seat_name,
};

pub(crate) static POINTER_LISTENER: PointerListener = PointerListener {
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

pub(crate) static KEYBOARD_LISTENER: KeyboardListener = KeyboardListener {
    keymap: keyboard_keymap,
    enter: keyboard_enter,
    leave: keyboard_leave,
    key: keyboard_key,
    modifiers: keyboard_modifiers,
    repeat_info: keyboard_repeat_info,
};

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
        } else if capabilities & WL_SEAT_CAPABILITY_POINTER == 0 && !app.pointer.is_null() {
            proxy_destroy(app.cursor_shape_device.cast());
            app.cursor_shape_device = ptr::null_mut();
            if app.clear_pointer_interaction() {
                app.mark_dirty();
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
                    match app.session_input.acquire_keyboard() {
                        Ok(Some(diagnostic)) => eprintln!("wayface: {diagnostic}"),
                        Ok(None) => {}
                        Err(error) => app.fail(error),
                    }
                }
            }
            KeyboardCapabilityTransition::Release => {
                if let Some(event) = app.session_input.release_keyboard() {
                    app.handle_session_input(event);
                }
                proxy_destroy(app.keyboard.cast());
                app.keyboard = ptr::null_mut();
            }
            KeyboardCapabilityTransition::Unchanged => {}
        }
    }
}
unsafe extern "C" fn seat_name(_: *mut c_void, _: *mut wl_seat, _: *const c_char) {}

unsafe extern "C" fn pointer_enter(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    _: *mut wl_surface,
    x: i32,
    y: i32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_enter_serial = Some(serial);
        let event = app.session_input.pointer_enter(x >> 8, y >> 8);
        app.handle_session_input(event);
        unsafe { app.set_default_pointer_cursor() };
    }
}
unsafe extern "C" fn pointer_leave(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        let event = app.session_input.pointer_leave();
        app.handle_session_input(event);
    }
}
unsafe extern "C" fn pointer_motion(data: *mut c_void, _: *mut wl_pointer, _: u32, x: i32, y: i32) {
    if let Some(app) = unsafe { app_from_data(data) } {
        let event = app.session_input.pointer_motion(x >> 8, y >> 8);
        app.handle_session_input(event);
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
    if let Some(app) = unsafe { app_from_data(data) }
        && let Some(event) = app.session_input.pointer_button(
            serial,
            time_millis,
            state == WL_POINTER_BUTTON_STATE_PRESSED,
        )
    {
        app.handle_session_input(event);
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
    {
        app.handle_session_input(app.session_input.pointer_scroll(discrete));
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
        crate::platform::xkb::Keyboard::close_keymap_fd(fd);
        return;
    };
    if let Err(error) = app.session_input.install_keymap(format, fd, size) {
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
        && let Some(event) = app
            .session_input
            .keyboard_enter(surface == app.surface, serial)
    {
        app.handle_session_input(event);
    }
}
unsafe extern "C" fn keyboard_leave(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data(data) }
        && let Some(event) = app.session_input.keyboard_leave()
    {
        app.handle_session_input(event);
    }
}
unsafe extern "C" fn keyboard_key(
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
    if let Some(event) =
        app.session_input
            .keyboard_key(serial, key, state == WL_KEYBOARD_KEY_STATE_PRESSED)
    {
        app.handle_session_input(event);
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
    if let Some(app) = unsafe { app_from_data(data) } {
        app.session_input
            .keyboard_modifiers(depressed, latched, locked, group);
    }
}
unsafe extern "C" fn keyboard_repeat_info(
    data: *mut c_void,
    _: *mut wl_keyboard,
    rate: i32,
    delay: i32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.session_input.keyboard_repeat_info(rate, delay);
    }
}

#[cfg(test)]
mod adapter_tests {
    use super::*;
    use crate::runtime::overlay::SessionInputEvent;

    #[test]
    fn typed_keyboard_focus_keeps_selection_serial_local_to_launcher() {
        let mut app = App::new();
        app.handle_session_input(SessionInputEvent::KeyboardFocused { serial: 17 });

        assert_eq!(app.selection_serial, Some(SelectionSerial::Keyboard(17)));

        app.handle_session_input(SessionInputEvent::KeyboardUnfocused);
        assert_eq!(app.selection_serial, None);
    }

    #[test]
    fn typed_pointer_motion_uses_the_existing_renderer_boundary_adapter() {
        let mut app = App::new();
        app.handle_session_input(SessionInputEvent::PointerMoved { x: 40, y: 50 });

        assert_eq!(app.launcher.pointer_position(), (40, 50));
    }
}
