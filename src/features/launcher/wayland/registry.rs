//! Registry and output protocol listener definitions.

use super::*;

pub(crate) static REGISTRY_LISTENER: RegistryListener = RegistryListener {
    global: registry_global,
    global_remove: registry_remove,
};

pub(crate) static OUTPUT_LISTENER: OutputListener = OutputListener {
    geometry: output_geometry,
    mode: output_mode,
    done: output_done,
    scale: output_scale,
    name: output_name,
    description: output_description,
};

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
        } else if interface == b"wp_viewporter" && app.viewporter.is_null() {
            app.viewporter = registry_bind(
                registry,
                name,
                c"wp_viewporter".as_ptr(),
                version.min(1),
                &raw const WP_VIEWPORTER_INTERFACE,
            )
            .cast();
            if !app.viewporter.is_null() {
                app.viewporter_name = Some(name);
            }
        } else if interface == b"wp_fractional_scale_manager_v1"
            && app.fractional_scale_manager.is_null()
        {
            app.fractional_scale_manager = registry_bind(
                registry,
                name,
                c"wp_fractional_scale_manager_v1".as_ptr(),
                version.min(1),
                &raw const WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
            )
            .cast();
            if !app.fractional_scale_manager.is_null() {
                app.fractional_scale_manager_name = Some(name);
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
            if output.is_null() {
                app.fail("unable to register the wl_output listener");
            } else if add_listener(output.cast(), &OUTPUT_LISTENER, data).is_err() {
                proxy_destroy(output.cast());
                app.fail("unable to register the wl_output listener");
            } else {
                app.outputs.push(Output {
                    name,
                    proxy: output,
                    scale: 1,
                });
            }
        }
        if (interface == b"wp_viewporter" || interface == b"wp_fractional_scale_manager_v1")
            && !app.surface.is_null()
        {
            app.sync_fractional_surface(data);
            app.apply_buffer_scale();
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
        } else if app.viewporter_name == Some(name) {
            app.remove_fractional_surface_after_viewporter_removal();
            proxy_destroy(app.viewporter.cast());
            app.viewporter = ptr::null_mut();
            app.viewporter_name = None;
            app.apply_buffer_scale();
        } else if app.fractional_scale_manager_name == Some(name) {
            app.remove_fractional_surface_after_manager_removal();
            proxy_destroy(app.fractional_scale_manager.cast());
            app.fractional_scale_manager = ptr::null_mut();
            app.fractional_scale_manager_name = None;
            app.apply_buffer_scale();
        } else if let Some(output) = app.remove_output(name) {
            proxy_destroy(output.cast());
            app.apply_buffer_scale();
        }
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

#[cfg(any())]
mod tests {
    use super::*;

    #[test]
    fn registry_remove_output_recomputes_scale_and_marks_configured_surface_dirty() {
        let mut app = App::new();
        app.outputs = vec![
            Output {
                name: 10,
                proxy: ptr::null_mut(),
                scale: 1,
            },
            Output {
                name: 20,
                proxy: ptr::null_mut(),
                scale: 2,
            },
        ];
        app.entered_outputs = vec![10, 20];
        app.surface_scale = SurfaceScale::Integer(2);
        app.width = 640;
        app.height = 480;
        app.pacing.mark_frame_submitted();

        // SAFETY: `app` remains live for this direct callback invocation; all proxies are null.
        unsafe { registry_remove((&mut app as *mut App).cast(), ptr::null_mut(), 20) };

        assert_eq!(app.outputs.len(), 1);
        assert_eq!(app.outputs[0].name, 10);
        assert_eq!(app.entered_outputs, vec![10]);
        assert_eq!(app.surface_scale, SurfaceScale::Integer(1));
        assert!(!app.pacing.can_render(app.width, app.height));
    }

    #[test]
    fn registry_remove_seat_clears_input_and_clipboard_authority_then_stops() {
        let mut app = App::new();
        app.seat_name = Some(30);
        app.keyboard_focused = true;
        app.pointer_enter_serial = Some(31);
        app.selection_serial = Some(SelectionSerial::Keyboard(32));

        // SAFETY: `app` remains live for this direct callback invocation; all proxies are null.
        unsafe { registry_remove((&mut app as *mut App).cast(), ptr::null_mut(), 30) };

        assert!(app.seat.is_null());
        assert!(!app.keyboard_focused);
        assert!(app.pointer_enter_serial.is_none());
        assert!(app.selection_serial.is_none());
        assert!(app.data_device.is_null());
        assert!(app.selection_offer.is_null());
        assert!(app.drag_offer.is_null());
        assert!(!app.running);
        assert_eq!(app.failure.as_deref(), Some("wl_seat was removed"));
    }

    #[test]
    fn registry_remove_compositor_removes_surface_state_then_stops() {
        let mut app = App::new();
        app.compositor_name = Some(40);

        // SAFETY: `app` remains live for this direct callback invocation; all proxies are null.
        unsafe { registry_remove((&mut app as *mut App).cast(), ptr::null_mut(), 40) };

        assert!(app.compositor.is_null());
        assert!(app.layer.is_null());
        assert!(app.surface.is_null());
        assert!(app.frame_callback.is_null());
        assert!(!app.running);
        assert_eq!(app.failure.as_deref(), Some("wl_compositor was removed"));
    }

    #[test]
    fn registry_remove_layer_shell_removes_surface_state_then_stops() {
        let mut app = App::new();
        app.layer_shell_name = Some(50);

        // SAFETY: `app` remains live for this direct callback invocation; all proxies are null.
        unsafe { registry_remove((&mut app as *mut App).cast(), ptr::null_mut(), 50) };

        assert!(app.layer_shell.is_null());
        assert!(app.layer.is_null());
        assert!(app.surface.is_null());
        assert!(app.frame_callback.is_null());
        assert!(!app.running);
        assert_eq!(app.failure.as_deref(), Some("wlr-layer-shell was removed"));
    }
}
