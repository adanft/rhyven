//! Layer-surface, wl_surface, frame, and fractional-scale listener definitions.

use super::*;

pub(crate) static LAYER_LISTENER: LayerListener = LayerListener {
    configure: layer_configure,
    closed: layer_closed,
};

pub(crate) static SURFACE_LISTENER: SurfaceListener = SurfaceListener {
    enter: surface_enter,
    leave: surface_leave,
};

pub(crate) static FRAME_LISTENER: CallbackListener = CallbackListener { done: frame_done };

pub(crate) static FRACTIONAL_SCALE_LISTENER: FractionalScaleListener = FractionalScaleListener {
    preferred_scale: fractional_scale_preferred_scale,
};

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
unsafe extern "C" fn fractional_scale_preferred_scale(
    data: *mut c_void,
    scale_object: *mut wp_fractional_scale_v1,
    scale: u32,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if scale_object == app.fractional_scale {
        app.preferred_fractional_scale = scale.max(1);
        unsafe { app.apply_buffer_scale() };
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

#[cfg(test)]
mod tests {
    use super::{
        FractionalProxyTransition, SurfaceScale, fractional_proxy_transition, select_surface_scale,
    };

    #[test]
    fn physical_size_rounds_fractional_buffers_up() {
        let scale = SurfaceScale::Fractional(150);

        assert_eq!(scale.physical_size(1), Some(2));
        assert_eq!(scale.physical_size(640), Some(800));
        assert_eq!(scale.physical_size(641), Some(802));
    }

    #[test]
    fn scale_selection_uses_fractional_only_with_active_proxies() {
        assert_eq!(
            select_surface_scale(2, true, 180),
            SurfaceScale::Fractional(180)
        );
        assert_eq!(
            select_surface_scale(2, false, 180),
            SurfaceScale::Integer(2)
        );
    }

    #[test]
    fn fractional_proxy_transitions_cover_availability_churn() {
        assert_eq!(
            fractional_proxy_transition(true, false, false),
            FractionalProxyTransition::Create
        );
        assert_eq!(
            fractional_proxy_transition(true, true, true),
            FractionalProxyTransition::Keep
        );
        assert_eq!(
            fractional_proxy_transition(false, true, true),
            FractionalProxyTransition::Destroy
        );
        assert_eq!(
            fractional_proxy_transition(true, true, false),
            FractionalProxyTransition::Destroy
        );
    }
}
