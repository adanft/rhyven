//! Narrow GIO/GObject adapter: starting applications, and what the desktop knows about a file.
//!
//! What a file is, which icon stands for it and which application opens it are the user's own MIME
//! configuration, and GIO is the reader of it every other program on the desktop already trusts.

use super::icon::ThemedIcon;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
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
    fn g_themed_icon_get_type() -> usize;
    fn g_themed_icon_get_names(icon: *mut c_void) -> *const *const c_char;
    fn g_file_new_for_path(path: *const c_char) -> *mut c_void;
    fn g_file_query_info(
        file: *mut c_void,
        attributes: *const c_char,
        flags: u32,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> *mut c_void;
    fn g_file_info_get_icon(info: *mut c_void) -> *mut c_void;
    fn g_io_error_quark() -> u32;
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
    fn g_type_check_instance_is_a(instance: *mut c_void, kind: usize) -> c_int;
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

/// `G_IO_ERROR_NOT_SUPPORTED`, which is how GIO says that nothing is registered for a file's type.
const NOT_SUPPORTED: c_int = 15;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OpenError {
    /// The user's configuration names no application for this type.
    NoApplication,
    /// Anything else, in GIO's own words.
    Failed(String),
}

/// Opens a local file with whatever application the user's MIME configuration names for it.
///
/// Never runs the file: a script or a desktop entry goes to the application registered for its
/// type, like any other document.
pub(crate) fn open_with_default(path: &Path) -> Result<(), OpenError> {
    let filename = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| OpenError::Failed("file path contains a NUL byte".into()))?;
    let mut error = ptr::null_mut();
    // SAFETY: `filename` outlives the calls, the returned URI is owned and freed once, and each
    // error GIO sets is read and freed by `take_error`.
    unsafe {
        let uri = g_filename_to_uri(filename.as_ptr(), ptr::null(), &mut error);
        if uri.is_null() {
            return Err(OpenError::Failed(take_error(
                error,
                "the file path cannot be opened",
            )));
        }
        let opened = g_app_info_launch_default_for_uri(uri, ptr::null_mut(), &mut error) != 0;
        g_free(uri.cast());
        if opened {
            return Ok(());
        }
        let unhandled = !error.is_null()
            && (*error).domain == g_io_error_quark()
            && (*error).code == NOT_SUPPORTED;
        let message = take_error(error, "no application opened the file");
        Err(if unhandled {
            OpenError::NoApplication
        } else {
            OpenError::Failed(message)
        })
    }
}

/// The icon the desktop gives whatever is at `path`, which is the question every file manager built
/// on GIO asks of every entry it shows. The user's own folders, a link and a script with no
/// extension are all its business: it reads the start of a file only when the name says too little.
pub(crate) fn icon(path: &Path) -> Option<ThemedIcon> {
    let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: the file and the info are owned and released here, and the icon is borrowed from the
    // info only while the info lives. A null error pointer asks GIO to report none.
    unsafe {
        let file = g_file_new_for_path(path.as_ptr());
        let info = g_file_query_info(
            file,
            c"standard::icon".as_ptr(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        g_object_unref(file);
        if info.is_null() {
            return None;
        }
        let named = themed(g_file_info_get_icon(info));
        g_object_unref(info);
        named
    }
}

/// The names of an icon, most particular first. The symbolic ones GIO adds after them are another
/// drawing of the same thing, in one color, and are left out.
///
/// # Safety
/// `icon` must be null or a live `GIcon`.
unsafe fn themed(icon: *mut c_void) -> Option<ThemedIcon> {
    // SAFETY: the type is checked before the names are read; they are a null-terminated array the
    // icon owns, copied before this returns.
    unsafe {
        if icon.is_null() || g_type_check_instance_is_a(icon, g_themed_icon_get_type()) == 0 {
            return None;
        }
        let mut names = Vec::new();
        let mut next = g_themed_icon_get_names(icon);
        while !next.is_null() && !(*next).is_null() {
            if let Ok(name) = CStr::from_ptr(*next).to_str()
                && !name.ends_with("-symbolic")
            {
                names.push(name.to_owned());
            }
            next = next.add(1);
        }
        let particular = names.first()?;
        let generic = names.get(1).map_or("", String::as_str);
        Some(ThemedIcon::new(particular, generic))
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
    fn an_entry_is_named_for_what_it_is_and_for_what_that_is_in_general() {
        let folder = std::env::temp_dir().join(format!("rhyven-gio-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (file, contents, name, generic) in [
            ("photo.png", "x", "image-png", "image-x-generic"),
            ("notes.txt", "x", "text-plain", "text-x-generic"),
            ("paper.pdf", "x", "application-pdf", "x-office-document"),
            // An empty file is a kind of its own, and no extension leaves it to what is inside.
            (
                "empty.png",
                "",
                "application-x-zerosize",
                "application-x-generic",
            ),
            (
                "paper",
                "%PDF-1.4\n",
                "application-pdf",
                "x-office-document",
            ),
        ] {
            let path = folder.join(file);
            std::fs::write(&path, contents).unwrap();
            assert_eq!(icon(&path), Some(ThemedIcon::new(name, generic)), "{file}");
        }
        assert_eq!(&*icon(&folder).unwrap().generic, "folder");
        assert_eq!(icon(&folder.join("missing")), None);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
