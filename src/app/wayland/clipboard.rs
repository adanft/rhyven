//! Clipboard data-device, offer, and source listener definitions.

use super::*;

pub(crate) static DATA_DEVICE_LISTENER: DataDeviceListener = DataDeviceListener {
    data_offer: data_device_offer,
    enter: data_device_enter,
    leave: data_device_leave,
    motion: data_device_motion,
    drop: data_device_drop,
    selection: data_device_selection,
};

pub(crate) static DATA_OFFER_LISTENER: DataOfferListener = DataOfferListener {
    offer: data_offer_mime,
};

pub(crate) static DATA_SOURCE_LISTENER: DataSourceListener = DataSourceListener {
    target: data_source_target,
    send: data_source_send,
    cancelled: data_source_cancelled,
};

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
