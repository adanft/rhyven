//! Narrow GIO/GObject adapter: starting applications, and what the desktop knows about a file.
//!
//! What a file is, which icon stands for it and which application opens it are the user's own MIME
//! configuration, and GIO is the reader of it every other program on the desktop already trusts.

use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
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
    fn g_app_info_launch_default_for_uri(
        uri: *const c_char,
        context: *mut c_void,
        error: *mut *mut GError,
    ) -> c_int;
    fn g_content_type_guess(
        filename: *const c_char,
        data: *const u8,
        data_size: usize,
        result_uncertain: *mut c_int,
    ) -> *mut c_char;
    fn g_content_type_get_generic_icon_name(content_type: *const c_char) -> *mut c_char;
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_filename_to_uri(
        filename: *const c_char,
        hostname: *const c_char,
        error: *mut *mut GError,
    ) -> *mut c_char;
    fn g_free(memory: *mut c_void);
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
        Err(take_error(
            error,
            "GIO could not activate the desktop entry",
        ))
    }
}

/// Opens a local file with whatever application the user's MIME configuration names for it.
///
/// Never runs the file: a script or a desktop entry goes to the application registered for its
/// type, like any other document.
pub(crate) fn open_with_default(path: &Path) -> Result<(), String> {
    let filename = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| "file path contains a NUL byte")?;
    let mut error = ptr::null_mut();
    // SAFETY: `filename` outlives the calls, the returned URI is owned and freed once, and each
    // error GIO sets is read and freed by `take_error`.
    unsafe {
        let uri = g_filename_to_uri(filename.as_ptr(), ptr::null(), &mut error);
        if uri.is_null() {
            return Err(take_error(error, "the file path cannot be opened"));
        }
        let opened = g_app_info_launch_default_for_uri(uri, ptr::null_mut(), &mut error) != 0;
        g_free(uri.cast());
        if opened {
            Ok(())
        } else {
            Err(take_error(error, "no application opened the file"))
        }
    }
}

/// The icon-theme name for a file's general kind — text, image, archive — judged by its name.
pub(crate) fn generic_icon_name(file_name: &OsStr) -> Option<String> {
    let file_name = CString::new(file_name.as_encoded_bytes()).ok()?;
    // SAFETY: a null buffer of length zero asks for a guess by name alone, and both returned
    // strings are owned, copied and freed here.
    unsafe {
        let kind = g_content_type_guess(file_name.as_ptr(), ptr::null(), 0, ptr::null_mut());
        if kind.is_null() {
            return None;
        }
        let icon = g_content_type_get_generic_icon_name(kind);
        g_free(kind.cast());
        if icon.is_null() {
            return None;
        }
        let name = CStr::from_ptr(icon).to_str().ok().map(str::to_owned);
        g_free(icon.cast());
        name
    }
}

/// Reads and frees an error GIO set, or falls back to `otherwise` when it set none.
///
/// # Safety
/// `error` must be null or an error this caller owns and does not use again.
unsafe fn take_error(error: *mut GError, otherwise: &str) -> String {
    if error.is_null() {
        return otherwise.to_owned();
    }
    // SAFETY: the caller hands over a live, owned error.
    unsafe {
        let message = if (*error).message.is_null() {
            otherwise.to_owned()
        } else {
            CStr::from_ptr((*error).message)
                .to_string_lossy()
                .into_owned()
        };
        g_error_free(error);
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_decides_its_general_icon() {
        assert_eq!(
            generic_icon_name(OsStr::new("photo.png")).as_deref(),
            Some("image-x-generic")
        );
        assert_eq!(
            generic_icon_name(OsStr::new("notes.txt")).as_deref(),
            Some("text-x-generic")
        );
    }
}
