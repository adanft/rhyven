//! Narrow GIO/GObject adapter: starting applications, and what the desktop knows about a file.
//!
//! What a file is, which icon stands for it and which application opens it are the user's own MIME
//! configuration, and GIO is the reader of it every other program on the desktop already trusts.

use super::icon::ThemedIcon;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr;

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *mut c_char,
}

#[repr(C)]
struct GList {
    data: *mut c_void,
    next: *mut GList,
    previous: *mut GList,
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
    fn g_file_query_default_handler(
        file: *mut c_void,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> *mut c_void;
    fn g_desktop_app_info_get_boolean(app_info: *mut c_void, key: *const c_char) -> c_int;
    fn g_desktop_app_info_get_filename(app_info: *mut c_void) -> *const c_char;
    fn g_file_info_get_icon(info: *mut c_void) -> *mut c_void;
    fn g_file_info_get_content_type(info: *mut c_void) -> *const c_char;
    fn g_content_type_get_description(kind: *const c_char) -> *mut c_char;
    fn g_io_error_quark() -> u32;
    fn g_desktop_app_info_new(id: *const c_char) -> *mut c_void;
    fn g_desktop_app_info_get_categories(app_info: *mut c_void) -> *const c_char;
    fn g_app_info_get_all() -> *mut GList;
    fn g_app_info_get_recommended_for_type(kind: *const c_char) -> *mut GList;
    fn g_app_info_get_default_for_type(kind: *const c_char, needs_uris: c_int) -> *mut c_void;
    fn g_app_info_set_as_default_for_type(
        app_info: *mut c_void,
        kind: *const c_char,
        error: *mut *mut GError,
    ) -> c_int;
    fn g_app_info_get_supported_types(app_info: *mut c_void) -> *const *const c_char;
    fn g_app_info_get_id(app_info: *mut c_void) -> *const c_char;
    fn g_app_info_get_display_name(app_info: *mut c_void) -> *const c_char;
    fn g_app_info_get_executable(app_info: *mut c_void) -> *const c_char;
    fn g_app_info_should_show(app_info: *mut c_void) -> c_int;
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
    fn g_list_free(list: *mut GList);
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

/// An application, by the desktop entry every list of them names it with and by its own name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct App {
    pub(crate) id: String,
    pub(crate) name: String,
}

/// What GIO knows about an application, released once done with.
struct AppInfo(*mut c_void);

impl Drop for AppInfo {
    fn drop(&mut self) {
        // SAFETY: owned by this value and released once.
        unsafe { g_object_unref(self.0) };
    }
}

impl AppInfo {
    fn named(id: &str) -> Option<Self> {
        let id = CString::new(id).ok()?;
        // SAFETY: `id` outlives the call, which returns null or an object handed to the caller.
        let info = unsafe { g_desktop_app_info_new(id.as_ptr()) };
        (!info.is_null()).then_some(Self(info))
    }

    /// Takes over a list GIO made for the caller and everything in it.
    ///
    /// # Safety
    /// `list` must be null or an owned list of owned `GAppInfo`, not used again.
    unsafe fn all(list: *mut GList) -> Vec<Self> {
        let mut infos = Vec::new();
        let mut next = list;
        // SAFETY: every node is live until the list is freed, once, after the walk; what each one
        // holds passes to an `AppInfo`.
        unsafe {
            while !next.is_null() {
                infos.push(Self((*next).data));
                next = (*next).next;
            }
            g_list_free(list);
        }
        infos
    }

    /// The application, when it is one of the installed, which have a name to be listed by.
    fn app(&self) -> Option<App> {
        // SAFETY: both strings are borrowed from the live info and copied.
        unsafe {
            Some(App {
                id: text(g_app_info_get_id(self.0))?,
                name: text(g_app_info_get_display_name(self.0))?,
            })
        }
    }

    fn is_shown(&self) -> bool {
        // SAFETY: the info is live.
        unsafe { g_app_info_should_show(self.0) != 0 }
    }
}

/// # Safety
/// `value` must be null or a string that lives through the call.
unsafe fn text(value: *const c_char) -> Option<String> {
    // SAFETY: the caller's contract, once it is known not to be null.
    (!value.is_null()).then(|| {
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned()
    })
}

pub(crate) fn app(id: &str) -> Option<App> {
    AppInfo::named(id)?.app()
}

/// The program an application runs.
pub(crate) fn program_of(id: &str) -> Option<PathBuf> {
    let info = AppInfo::named(id)?;
    // SAFETY: the string is borrowed from the live info and copied.
    unsafe { text(g_app_info_get_executable(info.0)) }.map(PathBuf::from)
}

/// The applications that say they open a type, leaving out the ones that ask not to be shown.
pub(crate) fn apps_for(kind: &CStr) -> Vec<App> {
    // SAFETY: `kind` outlives the call, and the list and all in it are handed over.
    let infos = unsafe { AppInfo::all(g_app_info_get_recommended_for_type(kind.as_ptr())) };
    let shown = infos.iter().filter(|info| info.is_shown());
    shown.filter_map(AppInfo::app).collect()
}

/// The applications of a category of the desktop menu.
pub(crate) fn apps_in(category: &str) -> Vec<App> {
    // SAFETY: the list and all in it are handed over.
    let infos = unsafe { AppInfo::all(g_app_info_get_all()) };
    let belongs = |info: &&AppInfo| {
        // SAFETY: everything GIO lists on Unix is a `GDesktopAppInfo`; the string is borrowed from
        // the live info and copied.
        let categories = unsafe { text(g_desktop_app_info_get_categories(info.0)) };
        info.is_shown() && categories.is_some_and(|all| all.split(';').any(|one| one == category))
    };
    let found = infos.iter().filter(belongs);
    found.filter_map(AppInfo::app).collect()
}

/// The application the user's configuration names for a type.
pub(crate) fn default_for(kind: &CStr) -> Option<App> {
    // SAFETY: `kind` outlives the call, which returns null or an object handed to the caller.
    let info = unsafe { g_app_info_get_default_for_type(kind.as_ptr(), 0) };
    if info.is_null() {
        return None;
    }
    AppInfo(info).app()
}

/// The desktop entry of the application a file opens with, when that one runs in a terminal.
pub(crate) fn terminal_handler(file: &Path) -> Option<PathBuf> {
    let path = CString::new(file.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: the file is owned and released here, and the info handed over, which on Unix is a
    // `GDesktopAppInfo`. A null error pointer asks GIO to report none, and the name is borrowed from
    // the live info and copied.
    unsafe {
        let file = g_file_new_for_path(path.as_ptr());
        let info = g_file_query_default_handler(file, ptr::null_mut(), ptr::null_mut());
        g_object_unref(file);
        if info.is_null() {
            return None;
        }
        let info = AppInfo(info);
        if g_desktop_app_info_get_boolean(info.0, c"Terminal".as_ptr()) == 0 {
            return None;
        }
        text(g_desktop_app_info_get_filename(info.0)).map(PathBuf::from)
    }
}

/// The types an application says it opens.
pub(crate) fn kinds_of(id: &str) -> Vec<CString> {
    let mut kinds = Vec::new();
    if let Some(info) = AppInfo::named(id) {
        // SAFETY: null or a null-terminated array the live info owns, copied here.
        unsafe {
            let mut next = g_app_info_get_supported_types(info.0);
            while !next.is_null() && !(*next).is_null() {
                kinds.push(CStr::from_ptr(*next).to_owned());
                next = next.add(1);
            }
        }
    }
    kinds
}

/// Names an application for each of these types in the user's configuration.
pub(crate) fn set_default(id: &str, kinds: &[CString]) -> Result<(), String> {
    let info = AppInfo::named(id).ok_or("the application is no longer installed")?;
    for kind in kinds {
        let mut error = ptr::null_mut();
        // SAFETY: the info is live and `kind` outlives the call; the error is read and freed once.
        unsafe {
            if g_app_info_set_as_default_for_type(info.0, kind.as_ptr(), &mut error) == 0 {
                return Err(take_error(error, "the default could not be saved"));
            }
        }
    }
    Ok(())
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
