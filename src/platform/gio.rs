//! Narrow GIO/GObject adapter for desktop application activation.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

#[repr(C)]
struct GError {
    _domain: u32,
    _code: c_int,
    message: *mut c_char,
}

#[link(name = "gio-2.0")]
unsafe extern "C" {
    fn g_desktop_app_info_new_from_filename(filename: *const c_char) -> *mut c_void;
    fn g_app_info_launch(
        app_info: *mut c_void,
        files: *mut c_void,
        context: *mut c_void,
        error: *mut *mut GError,
    ) -> c_int;
    fn g_error_free(error: *mut GError);
}

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);
}

pub(crate) fn activate_desktop_entry(path: &Path) -> Result<(), String> {
    let filename = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| "desktop entry path contains a NUL byte")?;
    // SAFETY: `filename` remains valid for the C call. GIO returns an owned app-info object,
    // which is released before returning. The null lists/context request ordinary activation.
    unsafe {
        let app_info = g_desktop_app_info_new_from_filename(filename.as_ptr());
        if app_info.is_null() {
            return Err("GIO could not load the desktop entry".into());
        }
        let mut error = ptr::null_mut();
        let activated =
            g_app_info_launch(app_info, ptr::null_mut(), ptr::null_mut(), &mut error) != 0;
        g_object_unref(app_info);
        if activated {
            return Ok(());
        }
        let message = if error.is_null() || (*error).message.is_null() {
            "GIO could not activate the desktop entry".into()
        } else {
            CStr::from_ptr((*error).message)
                .to_string_lossy()
                .into_owned()
        };
        if !error.is_null() {
            g_error_free(error);
        }
        Err(message)
    }
}
