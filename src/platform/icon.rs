//! Bounded system icon lookup and raster decoding.
//!
//! Named icons are resolved by GTK4's active display theme. GTK can also return
//! resource-backed or virtual icons; this module deliberately accepts only a
//! local regular file because the existing decoder operates on bounded files.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ICON_DIMENSION: u32 = 512;
const MAX_TARGET_PIXELS: u32 = 512 * 512;
const MAX_SOURCE_PIXELS: u64 = 4 * 1024 * 1024;
const PNG_IMAGE_VERSION: u32 = 1;
const PNG_FORMAT_RGBA: u32 = 0x03;
const CAIRO_FORMAT_ARGB32: c_int = 0;
const GTK_TEXT_DIR_NONE: c_int = 0;
const GTK_ICON_LOOKUP_NONE: c_int = 0;

#[repr(C)]
struct PngImage {
    opaque: *mut c_void,
    version: u32,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
    colormap_entries: u32,
    warning_or_error: u32,
    message: [c_char; 64],
}

#[repr(C)]
struct RsvgRectangle {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "png16")]
unsafe extern "C" {
    fn png_image_begin_read_from_memory(
        image: *mut PngImage,
        memory: *const c_void,
        size: usize,
    ) -> c_int;
    fn png_image_finish_read(
        image: *mut PngImage,
        background: *const c_void,
        buffer: *mut c_void,
        row_stride: i32,
        colormap: *mut c_void,
    ) -> c_int;
    fn png_image_free(image: *mut PngImage);
}

#[link(name = "rsvg-2")]
unsafe extern "C" {
    fn rsvg_handle_new_from_data(
        data: *const u8,
        data_len: usize,
        error: *mut *mut c_void,
    ) -> *mut c_void;
    fn rsvg_handle_render_document(
        handle: *mut c_void,
        context: *mut c_void,
        viewport: *const RsvgRectangle,
        error: *mut *mut c_void,
    ) -> c_int;
}

#[link(name = "cairo")]
unsafe extern "C" {
    fn cairo_image_surface_create_for_data(
        data: *mut u8,
        format: c_int,
        width: c_int,
        height: c_int,
        stride: c_int,
    ) -> *mut c_void;
    fn cairo_surface_status(surface: *mut c_void) -> c_int;
    fn cairo_surface_flush(surface: *mut c_void);
    fn cairo_surface_destroy(surface: *mut c_void);
    fn cairo_create(surface: *mut c_void) -> *mut c_void;
    fn cairo_status(context: *mut c_void) -> c_int;
    fn cairo_destroy(context: *mut c_void);
}

#[link(name = "gtk-4")]
unsafe extern "C" {
    fn gtk_init_check() -> c_int;
    fn gdk_display_get_default() -> *mut c_void;
    fn gtk_icon_theme_get_for_display(display: *mut c_void) -> *mut c_void;
    fn gtk_icon_theme_lookup_icon(
        theme: *mut c_void,
        icon_name: *const c_char,
        fallbacks: *const *const c_char,
        size: c_int,
        scale: c_int,
        direction: c_int,
        flags: c_int,
    ) -> *mut c_void;
    fn gtk_icon_paintable_get_file(paintable: *mut c_void) -> *mut c_void;
}

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);
}

#[link(name = "gio-2.0")]
unsafe extern "C" {
    fn g_file_get_path(file: *mut c_void) -> *mut c_char;
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_free(memory: *mut c_void);
}

/// Pixels ready to upload as premultiplied RGBA8.
pub struct IconPixels {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

/// Resolves an icon path through GTK4's active system icon theme.
///
/// Absolute paths are accepted only for bounded regular files. Named icons
/// which GTK exposes as a resource or other virtual file return no path so the
/// caller can render its existing glyph fallback.
pub fn resolve(name: &str, requested_size: i32) -> Result<Option<PathBuf>, String> {
    if name.is_empty() {
        return Ok(None);
    }
    if name.starts_with('/') {
        return Ok(canonical_regular_icon_file(Path::new(name)));
    }
    Ok(resolve_gtk_icon(name, requested_size))
}

fn resolve_gtk_icon(name: &str, requested_physical_size: i32) -> Option<PathBuf> {
    let icon_name = CString::new(name).ok()?;
    let (size, scale) = gtk_lookup_dimensions(requested_physical_size)?;

    // SAFETY: GTK initialization does not create an application or window. The check reports an
    // unavailable display instead of aborting, and GDK owns the borrowed default display.
    if unsafe { gtk_init_check() } == 0 {
        return None;
    }
    // SAFETY: GTK initialization succeeded, so GDK may provide the current session display.
    let display = unsafe { gdk_display_get_default() };
    if display.is_null() {
        return None;
    }

    // SAFETY: `display` is a live GTK-owned default display. GTK owns the returned theme; the
    // returned paintable has an owned reference. GTK borrows the GFile from that paintable, and
    // GLib allocates the path for g_free.
    let path = unsafe {
        let theme = gtk_icon_theme_get_for_display(display);
        if theme.is_null() {
            None
        } else {
            let paintable = gtk_icon_theme_lookup_icon(
                theme,
                icon_name.as_ptr(),
                std::ptr::null(),
                size,
                scale,
                GTK_TEXT_DIR_NONE,
                GTK_ICON_LOOKUP_NONE,
            );
            if paintable.is_null() {
                None
            } else {
                let file = gtk_icon_paintable_get_file(paintable);
                let raw_path = if file.is_null() {
                    std::ptr::null_mut()
                } else {
                    g_file_get_path(file)
                };
                let path = if raw_path.is_null() {
                    None
                } else {
                    let path = CStr::from_ptr(raw_path).to_str().ok().map(PathBuf::from);
                    g_free(raw_path.cast());
                    path
                };
                g_object_unref(paintable);
                path
            }
        }
    };
    path.and_then(|path| canonical_regular_icon_file(&path))
}

fn gtk_lookup_dimensions(requested_physical_size: i32) -> Option<(i32, i32)> {
    (requested_physical_size > 0).then_some((requested_physical_size, 1))
}

/// Decodes an already-resolved regular PNG or SVG to the requested physical size.
pub fn decode(
    path: &Path,
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    validate_requested_size(requested_width, requested_height)?;
    if !regular_icon_file(path) {
        return Err("icon path is not a regular file".into());
    }
    let bytes = read_bounded(path)?;
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("png") => {
            decode_png(&bytes, requested_width, requested_height)
        }
        Some(extension) if extension.eq_ignore_ascii_case("svg") => {
            decode_svg(&bytes, requested_width, requested_height)
        }
        _ => Err("icon format is not PNG or SVG".into()),
    }
}

fn validate_requested_size(width: u32, height: u32) -> Result<(), String> {
    let pixels = width
        .checked_mul(height)
        .ok_or("requested icon dimensions overflow")?;
    if width == 0
        || height == 0
        || width > MAX_ICON_DIMENSION
        || height > MAX_ICON_DIMENSION
        || pixels > MAX_TARGET_PIXELS
    {
        return Err("requested icon dimensions exceed the decoder limit".into());
    }
    Ok(())
}

fn regular_icon_file(path: &Path) -> bool {
    path.parent().is_some_and(path_without_directory_symlinks)
        && fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.file_type().is_file() && metadata.len() <= MAX_FILE_BYTES
        })
}

/// Resolves theme aliases before admitting a bounded local regular file.
///
/// GTK icon themes commonly use symlinks for individual icons and inherited
/// size directories. The canonical path keeps the decoder's no-symlink input
/// boundary while accepting GTK's local file result.
fn canonical_regular_icon_file(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path)
        .ok()
        .filter(|path| regular_icon_file(path))
}

fn path_without_directory_symlinks(path: &Path) -> bool {
    let ancestors: Vec<_> = path.ancestors().collect();
    ancestors.into_iter().rev().all(|directory| {
        directory.as_os_str().is_empty()
            || fs::symlink_metadata(directory)
                .is_ok_and(|metadata| !metadata.file_type().is_symlink() && metadata.is_dir())
    })
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("cannot inspect icon {}: {error}", path.display()))?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err("icon file exceeds the file limit or is not regular".into());
    }
    let capacity =
        usize::try_from(metadata.len()).map_err(|_| "icon file length overflows memory size")?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| "cannot allocate icon input buffer")?;
    let mut file = File::open(path)
        .map_err(|error| format!("cannot open icon {}: {error}", path.display()))?;
    file.by_ref()
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read icon {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("icon file exceeds the file limit".into());
    }
    Ok(bytes)
}

fn decode_png(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    let mut image = PngImage {
        opaque: std::ptr::null_mut(),
        version: PNG_IMAGE_VERSION,
        width: 0,
        height: 0,
        format: 0,
        flags: 0,
        colormap_entries: 0,
        warning_or_error: 0,
        message: [0; 64],
    };
    // SAFETY: `image` has the exact png_image layout from png.h and `bytes` remains live for the call.
    if unsafe { png_image_begin_read_from_memory(&mut image, bytes.as_ptr().cast(), bytes.len()) }
        == 0
    {
        return Err(png_error(&image));
    }
    let source_pixels = u64::from(image.width) * u64::from(image.height);
    if image.width == 0 || image.height == 0 || source_pixels > MAX_SOURCE_PIXELS {
        // SAFETY: libpng initialized `image`; this releases any internal state.
        unsafe { png_image_free(&mut image) };
        return Err("PNG dimensions exceed the decoder limit".into());
    }
    image.format = PNG_FORMAT_RGBA;
    let source_len = usize::try_from(
        source_pixels
            .checked_mul(4)
            .ok_or("PNG byte length overflows")?,
    )
    .map_err(|_| "PNG byte length overflows memory size")?;
    let mut source = allocate_zeroed(source_len)?;
    // SAFETY: `source` is exactly width*height*4 bytes for PNG_FORMAT_RGBA and `image` is valid.
    let read = unsafe {
        png_image_finish_read(
            &mut image,
            std::ptr::null(),
            source.as_mut_ptr().cast(),
            0,
            std::ptr::null_mut(),
        )
    } != 0;
    // SAFETY: png_image_free is valid after begin_read whether finishing succeeded or failed.
    unsafe { png_image_free(&mut image) };
    if !read {
        return Err(png_error(&image));
    }
    premultiply_rgba(&mut source);
    scale_rgba(
        &source,
        image.width,
        image.height,
        requested_width,
        requested_height,
    )
}

fn decode_svg(bytes: &[u8], width: u32, height: u32) -> Result<IconPixels, String> {
    let width_i32 = i32::try_from(width).map_err(|_| "SVG width overflows Cairo")?;
    let height_i32 = i32::try_from(height).map_err(|_| "SVG height overflows Cairo")?;
    let stride = width_i32.checked_mul(4).ok_or("SVG row stride overflows")?;
    let mut pixels = allocate_zeroed(
        usize::try_from(
            stride
                .checked_mul(height_i32)
                .ok_or("SVG byte length overflows")?,
        )
        .map_err(|_| "SVG byte length overflows memory size")?,
    )?;
    // SAFETY: librsvg reads `bytes` only during construction and the supplied buffer is non-empty.
    let handle =
        unsafe { rsvg_handle_new_from_data(bytes.as_ptr(), bytes.len(), std::ptr::null_mut()) };
    if handle.is_null() {
        return Err("librsvg could not parse icon SVG".into());
    }
    // SAFETY: `pixels` remains allocated and correctly sized/strided for ARGB32 until Cairo is destroyed.
    let surface = unsafe {
        cairo_image_surface_create_for_data(
            pixels.as_mut_ptr(),
            CAIRO_FORMAT_ARGB32,
            width_i32,
            height_i32,
            stride,
        )
    };
    if surface.is_null() {
        // SAFETY: `handle` is the owned GObject created above.
        unsafe { g_object_unref(handle) };
        return Err("Cairo could not create icon surface".into());
    }
    // SAFETY: `surface` is a live Cairo surface returned by the previous call.
    if unsafe { cairo_surface_status(surface) } != 0 {
        // SAFETY: These resources are exclusively owned by this function.
        unsafe {
            cairo_surface_destroy(surface);
            g_object_unref(handle);
        }
        return Err("Cairo icon surface is invalid".into());
    }
    // SAFETY: `surface` is valid and remains live until the context is destroyed.
    let context = unsafe { cairo_create(surface) };
    if context.is_null() || unsafe { cairo_status(context) } != 0 {
        if !context.is_null() {
            // SAFETY: `context` is owned by this function.
            unsafe { cairo_destroy(context) };
        }
        // SAFETY: These resources are exclusively owned by this function.
        unsafe {
            cairo_surface_destroy(surface);
            g_object_unref(handle);
        }
        return Err("Cairo could not create icon context".into());
    }
    let viewport = RsvgRectangle {
        x: 0.0,
        y: 0.0,
        width: f64::from(width),
        height: f64::from(height),
    };
    // SAFETY: all C objects are live and the viewport points to initialized storage for this synchronous call.
    let rendered =
        unsafe { rsvg_handle_render_document(handle, context, &viewport, std::ptr::null_mut()) }
            != 0;
    // SAFETY: rendering has completed synchronously; these objects are no longer needed.
    unsafe {
        cairo_surface_flush(surface);
        cairo_destroy(context);
        cairo_surface_destroy(surface);
        g_object_unref(handle);
    };
    if !rendered {
        return Err("librsvg could not render icon SVG".into());
    }
    cairo_argb32_to_rgba(&mut pixels);
    Ok(IconPixels {
        width: width_i32,
        height: height_i32,
        pixels,
    })
}

fn png_error(image: &PngImage) -> String {
    let bytes: Vec<u8> = image
        .message
        .iter()
        .map(|byte| *byte as u8)
        .take_while(|byte| *byte != 0)
        .collect();
    String::from_utf8(bytes).map_or_else(
        |_| "libpng could not decode icon".into(),
        |message| format!("libpng could not decode icon: {message}"),
    )
}

fn allocate_zeroed(length: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| "cannot allocate icon pixel buffer")?;
    bytes.resize(length, 0);
    Ok(bytes)
}

fn scale_rgba(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
) -> Result<IconPixels, String> {
    if source_width == target_width && source_height == target_height {
        return Ok(IconPixels {
            width: i32::try_from(source_width).map_err(|_| "icon width overflows")?,
            height: i32::try_from(source_height).map_err(|_| "icon height overflows")?,
            pixels: source.to_vec(),
        });
    }
    let target_pixels = usize::try_from(
        target_width
            .checked_mul(target_height)
            .ok_or("target dimensions overflow")?,
    )
    .map_err(|_| "target dimensions overflow memory size")?;
    let mut target = allocate_zeroed(
        target_pixels
            .checked_mul(4)
            .ok_or("target byte length overflows")?,
    )?;
    for y in 0..target_height {
        let source_y = y.saturating_mul(source_height) / target_height;
        for x in 0..target_width {
            let source_x = x.saturating_mul(source_width) / target_width;
            let source_offset = usize::try_from((source_y * source_width + source_x) * 4)
                .map_err(|_| "source pixel offset overflows")?;
            let target_offset = usize::try_from((y * target_width + x) * 4)
                .map_err(|_| "target pixel offset overflows")?;
            target[target_offset..target_offset + 4]
                .copy_from_slice(&source[source_offset..source_offset + 4]);
        }
    }
    Ok(IconPixels {
        width: i32::try_from(target_width).map_err(|_| "icon width overflows")?,
        height: i32::try_from(target_height).map_err(|_| "icon height overflows")?,
        pixels: target,
    })
}

fn premultiply_rgba(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = u16::from(pixel[3]);
        for component in &mut pixel[..3] {
            *component = ((u16::from(*component) * alpha + 127) / 255) as u8;
        }
    }
}

fn cairo_argb32_to_rgba(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        #[cfg(target_endian = "little")]
        pixel.swap(0, 2); // BGRA native bytes -> RGBA
        #[cfg(target_endian = "big")]
        pixel.rotate_left(1); // ARGB native bytes -> RGBA
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "wayface-icon-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn gtk_lookup_uses_the_requested_physical_size_at_scale_one() {
        assert_eq!(gtk_lookup_dimensions(40), Some((40, 1)));
        assert_eq!(gtk_lookup_dimensions(0), None);
        assert_eq!(gtk_lookup_dimensions(-1), None);
    }

    #[test]
    fn only_regular_bounded_files_are_accepted() {
        let root = temporary_directory("regular");
        assert!(!regular_icon_file(&root));
        let file = root.join("icon.png");
        fs::write(&file, []).unwrap();
        assert!(regular_icon_file(&file));
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn canonical_regular_icon_file_accepts_a_theme_style_symlink() {
        use std::os::unix::fs::symlink;

        let root = temporary_directory("symlink");
        let target = root.join("target.svg");
        let alias = root.join("icon.svg");
        let inherited_directory = root.join("Papirus");
        let inherited_alias = root.join("Papirus-Dark");
        let inherited_target = inherited_directory.join("inherited.svg");
        fs::write(&target, []).unwrap();
        fs::create_dir(&inherited_directory).unwrap();
        fs::write(&inherited_target, []).unwrap();
        symlink(&target, &alias).unwrap();
        symlink(&inherited_directory, &inherited_alias).unwrap();

        assert!(!regular_icon_file(&alias));
        assert_eq!(canonical_regular_icon_file(&alias), Some(target));
        assert!(!regular_icon_file(&inherited_alias.join("inherited.svg")));
        assert_eq!(
            canonical_regular_icon_file(&inherited_alias.join("inherited.svg")),
            Some(inherited_target)
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn decoder_rejects_invalid_requested_dimensions() {
        assert!(validate_requested_size(0, 1).is_err());
        assert!(validate_requested_size(513, 1).is_err());
        assert!(validate_requested_size(512, 512).is_ok());
    }

    #[test]
    fn png_pixels_are_premultiplied_before_scaling() {
        let mut pixels = [255, 128, 64, 128, 17, 34, 51, 0, 20, 40, 60, 255];

        premultiply_rgba(&mut pixels);

        assert_eq!(pixels, [128, 64, 32, 128, 0, 0, 0, 0, 20, 40, 60, 255]);
    }
}
