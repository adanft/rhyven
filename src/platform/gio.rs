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
    fn g_file_info_get_content_type(info: *mut c_void) -> *const c_char;
    fn g_content_type_get_description(kind: *const c_char) -> *mut c_char;
    fn g_io_error_quark() -> u32;
    fn g_file_trash(file: *mut c_void, cancellable: *mut c_void, error: *mut *mut GError) -> c_int;
    fn g_file_copy_attributes(
        source: *mut c_void,
        destination: *mut c_void,
        flags: u32,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> c_int;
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

/// `GIOErrorEnum`, the few that mean something here. "Not supported" is both how GIO says that
/// nothing is registered for a file's type and that there is no trash where a file is.
const NOT_FOUND: c_int = 1;
const PERMISSION_DENIED: c_int = 14;
const NOT_SUPPORTED: c_int = 15;
/// `G_FILE_COPY_NOFOLLOW_SYMLINKS` and `G_FILE_COPY_ALL_METADATA`.
const NOFOLLOW_SYMLINKS: u32 = 1 << 2;
const ALL_METADATA: u32 = 1 << 3;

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

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TrashError {
    /// There is no trash where this is.
    Unsupported,
    Denied,
    Missing,
    /// Anything else, in GIO's own words.
    Failed(String),
}

/// Puts a file or folder in the user's trash.
pub(crate) fn trash(path: &Path) -> Result<(), TrashError> {
    let path = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| TrashError::Failed("file path contains a NUL byte".into()))?;
    let mut error = ptr::null_mut();
    // SAFETY: the file is owned and released here, and the error GIO sets is read and freed once.
    unsafe {
        let file = g_file_new_for_path(path.as_ptr());
        let trashed = g_file_trash(file, ptr::null_mut(), &mut error) != 0;
        g_object_unref(file);
        if trashed {
            return Ok(());
        }
        let code =
            (!error.is_null() && (*error).domain == g_io_error_quark()).then(|| (*error).code);
        let message = take_error(error, "the file could not be put in the trash");
        Err(match code {
            Some(NOT_SUPPORTED) => TrashError::Unsupported,
            Some(PERMISSION_DENIED) => TrashError::Denied,
            Some(NOT_FOUND) => TrashError::Missing,
            _ => TrashError::Failed(message),
        })
    }
}

/// Gives a copy its original's dates, permissions and the rest, as far as the file system it is on
/// can hold them. `everything` is for a move, where the copy is all that will be left.
pub(crate) fn copy_attributes(source: &Path, target: &Path, everything: bool) {
    let path = |path: &Path| CString::new(path.as_os_str().as_encoded_bytes());
    let (Ok(source), Ok(target)) = (path(source), path(target)) else {
        return;
    };
    let flags = NOFOLLOW_SYMLINKS | if everything { ALL_METADATA } else { 0 };
    // SAFETY: both files are owned and released here. A null error pointer asks GIO to report none:
    // a disk that keeps no permissions is not a reason to refuse the copy.
    unsafe {
        let source = g_file_new_for_path(source.as_ptr());
        let target = g_file_new_for_path(target.as_ptr());
        g_file_copy_attributes(source, target, flags, ptr::null_mut(), ptr::null_mut());
        g_object_unref(source);
        g_object_unref(target);
    }
}

/// What the desktop calls the kind of file at `path`, in the language of the system.
pub(crate) fn kind(path: &Path) -> Option<String> {
    let info = query(path, c"standard::content-type")?;
    // SAFETY: the type is borrowed from the live info, and the description is owned, copied and
    // freed here.
    unsafe {
        let kind = g_file_info_get_content_type(info.0);
        if kind.is_null() {
            return None;
        }
        let described = g_content_type_get_description(kind);
        if described.is_null() {
            return None;
        }
        let text = CStr::from_ptr(described).to_string_lossy().into_owned();
        g_free(described.cast());
        Some(text)
    }
}

/// What GIO knows about a file, released once done with.
struct Info(*mut c_void);

impl Drop for Info {
    fn drop(&mut self) {
        // SAFETY: owned by this value and released once.
        unsafe { g_object_unref(self.0) };
    }
}

fn query(path: &Path, attributes: &CStr) -> Option<Info> {
    let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: the file is owned and released here, and the info handed to the caller. A null error
    // pointer asks GIO to report none.
    unsafe {
        let file = g_file_new_for_path(path.as_ptr());
        let info = g_file_query_info(
            file,
            attributes.as_ptr(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        g_object_unref(file);
        (!info.is_null()).then_some(Info(info))
    }
}

/// The icon the desktop gives whatever is at `path`, which is the question every file manager built
/// on GIO asks of every entry it shows. The user's own folders, a link and a script with no
/// extension are all its business: it reads the start of a file only when the name says too little.
pub(crate) fn icon(path: &Path) -> Option<ThemedIcon> {
    let info = query(path, c"standard::icon")?;
    // SAFETY: the icon is borrowed from the info, which outlives the read.
    unsafe { themed(g_file_info_get_icon(info.0)) }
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
