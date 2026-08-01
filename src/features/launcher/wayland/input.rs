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
        app.launcher_pointer_moved(x >> 8, y >> 8);
        unsafe { app.set_default_pointer_cursor() };
    }
}
unsafe extern "C" fn pointer_leave(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data(data) }
        && app.clear_pointer_interaction()
    {
        app.mark_dirty();
    }
}
unsafe extern "C" fn pointer_motion(data: *mut c_void, _: *mut wl_pointer, _: u32, x: i32, y: i32) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.launcher_pointer_moved(x >> 8, y >> 8);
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
                app.launcher_pointer_pressed(time_millis);
            }
            WL_POINTER_BUTTON_STATE_RELEASED => {
                let output = app.launcher.handle(LauncherInput::PointerReleased);
                app.apply_launcher_output(output);
            }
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
    {
        let output = app
            .launcher
            .handle(LauncherInput::PointerScroll { rows: discrete });
        app.apply_launcher_output(output);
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

#[cfg(any())]
mod tests {
    use super::*;
    use crate::platform::xkb::{KeyAction, KeyInput, KeyRepeat};
    use std::ptr;
    use std::time::Duration;

    #[test]
    fn keyboard_capability_loss_and_regain_request_one_release_then_acquire() {
        assert_eq!(
            keyboard_capability_transition(true, 0),
            KeyboardCapabilityTransition::Release
        );
        assert_eq!(
            keyboard_capability_transition(false, 2),
            KeyboardCapabilityTransition::Acquire
        );
        assert_eq!(
            keyboard_capability_transition(true, 2),
            KeyboardCapabilityTransition::Unchanged
        );
    }

    #[test]
    fn keyboard_key_ignores_foreign_focus_presses_but_stops_their_repeats_on_release() {
        let mut app = App::new();
        app.surface = ptr::dangling_mut();
        app.keyboard_focused = true;
        app.keyboard_focus_surface = ptr::null_mut();
        app.input_timing.focus_gained(Duration::ZERO);
        app.input_timing.start_repeat(
            24,
            &KeyInput::Action(KeyAction::Left {
                extend: false,
                by_word: false,
            }),
            Some(KeyRepeat {
                rate_per_second: 30,
                delay_millis: 1,
            }),
            Duration::ZERO,
        );

        // SAFETY: The callback receives a valid mutable App pointer; no Wayland proxy is used.
        unsafe {
            keyboard_key(
                (&mut app as *mut App).cast(),
                ptr::null_mut(),
                42,
                0,
                24,
                WL_KEYBOARD_KEY_STATE_PRESSED,
            );
        }

        // This is a synthetic non-null proxy identity, not an owned Wayland surface.
        app.surface = ptr::null_mut();
        assert_eq!(app.selection_serial, None);
        // SAFETY: As above; the release must remain able to cancel a pending repeat.
        unsafe { keyboard_key((&mut app as *mut App).cast(), ptr::null_mut(), 0, 0, 24, 0) };
        assert_eq!(
            app.input_timing.on_timer(Duration::from_millis(1)).repeat,
            None
        );
    }

    #[test]
    fn pointer_enter_serial_is_available_only_while_the_pointer_is_focused() {
        let mut app = App::new();
        app.selection_serial = Some(SelectionSerial::Pointer(42));

        // SAFETY: The callbacks receive a valid mutable App pointer and no Wayland proxy is used
        // because the optional cursor-shape device is absent.
        unsafe {
            pointer_enter(
                (&mut app as *mut App).cast(),
                ptr::null_mut(),
                77,
                ptr::null_mut(),
                256,
                512,
            );
        }
        assert_eq!(app.pointer_enter_serial, Some(77));
        assert_eq!((app.pointer_x, app.pointer_y), (1, 2));

        // SAFETY: As above; leaving must invalidate the serial needed for cursor changes.
        unsafe {
            pointer_leave(
                (&mut app as *mut App).cast(),
                ptr::null_mut(),
                77,
                ptr::null_mut(),
            );
        }
        assert_eq!(app.pointer_enter_serial, None);
        assert_eq!(app.selection_serial, None);
    }
}
