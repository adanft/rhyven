use super::super::cairo::{
    CairoSurface, cairo_create, cairo_destroy, cairo_image_surface_create,
    cairo_image_surface_get_data, cairo_image_surface_get_stride, cairo_status,
    cairo_surface_destroy, cairo_surface_flush, cairo_surface_status,
};
use super::IconPixels;
use std::ffi::{c_char, c_int, c_void};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ICON_DIMENSION: u32 = 512;
const MAX_TARGET_PIXELS: u32 = 512 * 512;
const MAX_SOURCE_ICON_DIMENSION: u32 = 4096;
const MAX_SOURCE_ICON_PIXELS: u32 = MAX_SOURCE_ICON_DIMENSION * MAX_SOURCE_ICON_DIMENSION;

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);
}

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

const PNG_IMAGE_VERSION: u32 = 1;
const PNG_FORMAT_RGBA: u32 = 0x03;
const CAIRO_FORMAT_ARGB32: c_int = 0;
const CAIRO_STATUS_SUCCESS: c_int = 0;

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

/// Decodes one bounded regular local PNG at its source dimensions.
pub fn decode_local_png(path: &Path) -> Result<IconPixels, String> {
    if !regular_icon_file(path) {
        return Err("image path is not a regular file".into());
    }
    if !path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
    {
        return Err("image format is not PNG".into());
    }
    let bytes = read_bounded(path)?;
    decode_png_source(&bytes)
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

pub(super) fn regular_icon_file(path: &Path) -> bool {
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
pub(super) fn canonical_regular_icon_file(path: &Path) -> Option<PathBuf> {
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

impl PngImage {
    fn new() -> Self {
        Self {
            opaque: std::ptr::null_mut(),
            version: PNG_IMAGE_VERSION,
            width: 0,
            height: 0,
            format: 0,
            flags: 0,
            colormap_entries: 0,
            warning_or_error: 0,
            message: [0; 64],
        }
    }
}

impl Drop for PngImage {
    fn drop(&mut self) {
        // SAFETY: libpng permits freeing an initialized png_image after any simplified API call.
        unsafe { png_image_free(self) };
    }
}

fn decode_png(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    let source = decode_png_source(bytes)?;
    let (width, height) = raster_target_size(
        source.width as u32,
        source.height as u32,
        requested_width,
        requested_height,
    )?;
    if (width, height) == (source.width as u32, source.height as u32) {
        return Ok(source);
    }
    let pixels = downscale_straight_rgba(
        &source.pixels,
        source.width as u32,
        source.height as u32,
        width,
        height,
    )?;
    icon_from_straight_rgba(width, height, pixels)
}

fn decode_png_source(bytes: &[u8]) -> Result<IconPixels, String> {
    let mut image = PngImage::new();
    // SAFETY: `image` has the required initialization and `bytes` remains readable during this synchronous call.
    if unsafe {
        png_image_begin_read_from_memory(&raw mut image, bytes.as_ptr().cast(), bytes.len())
    } == 0
    {
        return Err("libpng could not read the icon header".into());
    }
    let (source_width, source_height) = (image.width, image.height);
    validate_source_size(source_width, source_height)?;
    let mut pixels = allocate_zeroed(rgba_byte_len(source_width, source_height)?)?;
    image.format = PNG_FORMAT_RGBA;
    // SAFETY: `pixels` is an RGBA8 buffer with the exact capacity required by the validated image dimensions.
    if unsafe {
        png_image_finish_read(
            &raw mut image,
            std::ptr::null(),
            pixels.as_mut_ptr().cast(),
            0,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err("libpng could not decode icon image".into());
    }
    icon_from_straight_rgba(source_width, source_height, pixels)
}

fn contain_size(
    source_width: u32,
    source_height: u32,
    maximum_width: u32,
    maximum_height: u32,
) -> Result<(u32, u32), String> {
    if source_width == 0 || source_height == 0 || maximum_width == 0 || maximum_height == 0 {
        return Err("icon dimensions must be positive".into());
    }
    let width_limited = u64::from(maximum_width) * u64::from(source_height)
        <= u64::from(maximum_height) * u64::from(source_width);
    let (width, height) = if width_limited {
        let height = u64::from(source_height) * u64::from(maximum_width) / u64::from(source_width);
        (
            maximum_width,
            u32::try_from(height.max(1)).map_err(|_| "icon height overflows")?,
        )
    } else {
        let width = u64::from(source_width) * u64::from(maximum_height) / u64::from(source_height);
        (
            u32::try_from(width.max(1)).map_err(|_| "icon width overflows")?,
            maximum_height,
        )
    };
    Ok((width, height))
}

fn raster_target_size(
    source_width: u32,
    source_height: u32,
    requested_width: u32,
    requested_height: u32,
) -> Result<(u32, u32), String> {
    if source_width <= requested_width && source_height <= requested_height {
        return Ok((source_width, source_height));
    }
    contain_size(
        source_width,
        source_height,
        requested_width,
        requested_height,
    )
}

fn validate_source_size(width: u32, height: u32) -> Result<(), String> {
    let pixels = width
        .checked_mul(height)
        .ok_or("source icon dimensions overflow")?;
    if width == 0
        || height == 0
        || width > MAX_SOURCE_ICON_DIMENSION
        || height > MAX_SOURCE_ICON_DIMENSION
        || pixels > MAX_SOURCE_ICON_PIXELS
    {
        return Err("source icon dimensions exceed the decoder limit".into());
    }
    Ok(())
}

fn rgba_byte_len(width: u32, height: u32) -> Result<usize, String> {
    usize::try_from(width)
        .map_err(|_| "icon width overflows memory size")?
        .checked_mul(usize::try_from(height).map_err(|_| "icon height overflows memory size")?)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("icon byte length overflows".into())
}

fn allocate_zeroed(length: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| "cannot allocate icon pixel buffer")?;
    bytes.resize(length, 0);
    Ok(bytes)
}

fn icon_from_straight_rgba(width: u32, height: u32, pixels: Vec<u8>) -> Result<IconPixels, String> {
    if pixels.len() != rgba_byte_len(width, height)? {
        return Err("icon pixel data has an unexpected size".into());
    }
    Ok(IconPixels {
        width: i32::try_from(width).map_err(|_| "icon width overflows")?,
        height: i32::try_from(height).map_err(|_| "icon height overflows")?,
        pixels,
    })
}

fn decode_svg(bytes: &[u8], width: u32, height: u32) -> Result<IconPixels, String> {
    let (width, height) = svg_target_size(width, height);
    let width_i32 = i32::try_from(width).map_err(|_| "icon width overflows")?;
    let height_i32 = i32::try_from(height).map_err(|_| "icon height overflows")?;
    // SAFETY: `bytes` remains readable during the synchronous librsvg constructor and no base URI is supplied.
    let handle =
        unsafe { rsvg_handle_new_from_data(bytes.as_ptr(), bytes.len(), std::ptr::null_mut()) };
    if handle.is_null() {
        return Err("librsvg could not load icon image".into());
    }
    // SAFETY: Cairo creates a new surface or error surface for the validated positive dimensions.
    let surface = unsafe { cairo_image_surface_create(CAIRO_FORMAT_ARGB32, width_i32, height_i32) };
    if surface.is_null() {
        // SAFETY: `handle` is an owned GObject returned by librsvg.
        unsafe { g_object_unref(handle) };
        return Err("Cairo could not create icon surface".into());
    }
    // SAFETY: `surface` remains live until the cleanup below.
    if unsafe { cairo_surface_status(surface) } != CAIRO_STATUS_SUCCESS {
        // SAFETY: Both objects are exclusively owned by this function.
        unsafe {
            cairo_surface_destroy(surface);
            g_object_unref(handle)
        };
        return Err("Cairo could not allocate icon surface".into());
    }
    // SAFETY: `surface` is a live Cairo image surface.
    let context = unsafe { cairo_create(surface) };
    if context.is_null() {
        // SAFETY: Both objects are exclusively owned by this function.
        unsafe {
            cairo_surface_destroy(surface);
            g_object_unref(handle)
        };
        return Err("Cairo could not create icon context".into());
    }
    let viewport = RsvgRectangle {
        x: 0.0,
        y: 0.0,
        width: f64::from(width),
        height: f64::from(height),
    };
    // SAFETY: The handle, context, and viewport remain valid for the synchronous render call.
    let rendered = unsafe {
        rsvg_handle_render_document(
            handle,
            context.cast(),
            &raw const viewport,
            std::ptr::null_mut(),
        )
    } != 0;
    // SAFETY: The context and surface remain live while their status is queried.
    let succeeded = rendered
        && unsafe { cairo_status(context) } == CAIRO_STATUS_SUCCESS
        && unsafe { cairo_surface_status(surface) } == CAIRO_STATUS_SUCCESS;
    let result = if succeeded {
        copy_cairo_argb32(surface, width, height)
    } else {
        Err("librsvg could not render icon image".into())
    };
    // SAFETY: The context, surface, and handle are exclusively owned by this function.
    unsafe {
        cairo_destroy(context);
        cairo_surface_destroy(surface);
        g_object_unref(handle)
    };
    result
}

fn svg_target_size(requested_width: u32, requested_height: u32) -> (u32, u32) {
    (requested_width, requested_height)
}

fn copy_cairo_argb32(
    surface: *mut CairoSurface,
    width: u32,
    height: u32,
) -> Result<IconPixels, String> {
    // SAFETY: `surface` is live and flushing makes completed Cairo writes visible to its image data.
    unsafe { cairo_surface_flush(surface) };
    // SAFETY: `surface` remains live during this data copy.
    let stride = unsafe { cairo_image_surface_get_stride(surface) };
    let stride = usize::try_from(stride).map_err(|_| "Cairo icon row stride is invalid")?;
    let row_bytes = usize::try_from(width)
        .map_err(|_| "icon width overflows memory size")?
        .checked_mul(4)
        .ok_or("icon row length overflows")?;
    let source_len = stride
        .checked_mul(usize::try_from(height).map_err(|_| "icon height overflows memory size")?)
        .ok_or("Cairo icon byte length overflows")?;
    if stride < row_bytes {
        return Err("Cairo icon row stride is invalid".into());
    }
    // SAFETY: A live Cairo image surface exposes `stride * height` bytes after flush.
    let data = unsafe { cairo_image_surface_get_data(surface) };
    if data.is_null() {
        return Err("Cairo icon pixels are unavailable".into());
    }
    // SAFETY: `data` points to the readable surface storage described above.
    let source = unsafe { std::slice::from_raw_parts(data, source_len) };
    let mut pixels = allocate_zeroed(rgba_byte_len(width, height)?)?;
    for (source_row, target_row) in source
        .chunks_exact(stride)
        .zip(pixels.chunks_exact_mut(row_bytes))
    {
        for (source_pixel, target_pixel) in source_row[..row_bytes]
            .chunks_exact(4)
            .zip(target_row.chunks_exact_mut(4))
        {
            target_pixel.copy_from_slice(&cairo_argb32_to_straight_rgba(source_pixel));
        }
    }
    Ok(IconPixels {
        width: i32::try_from(width).map_err(|_| "icon width overflows")?,
        height: i32::try_from(height).map_err(|_| "icon height overflows")?,
        pixels,
    })
}

fn cairo_argb32_to_straight_rgba(pixel: &[u8]) -> [u8; 4] {
    #[cfg(target_endian = "little")]
    let &[blue, green, red, alpha] = pixel else {
        unreachable!("Cairo ARGB32 pixels are four bytes")
    };
    #[cfg(target_endian = "big")]
    let &[alpha, red, green, blue] = pixel else {
        unreachable!("Cairo ARGB32 pixels are four bytes")
    };
    [
        unpremultiply_component(red, alpha),
        unpremultiply_component(green, alpha),
        unpremultiply_component(blue, alpha),
        alpha,
    ]
}

fn unpremultiply_component(component: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 0;
    }
    ((u16::from(component) * 255 + u16::from(alpha) / 2) / u16::from(alpha)).min(255) as u8
}

fn downscale_straight_rgba(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
) -> Result<Vec<u8>, String> {
    if source.len() != rgba_byte_len(source_width, source_height)?
        || target_width == 0
        || target_height == 0
        || target_width > source_width
        || target_height > source_height
    {
        return Err("icon downscale dimensions are invalid".into());
    }
    let mut target = allocate_zeroed(rgba_byte_len(target_width, target_height)?)?;
    let x_scale = f64::from(source_width) / f64::from(target_width);
    let y_scale = f64::from(source_height) / f64::from(target_height);
    for target_y in 0..target_height {
        let y_start = f64::from(target_y) * y_scale;
        let y_end = f64::from(target_y + 1) * y_scale;
        for target_x in 0..target_width {
            let x_start = f64::from(target_x) * x_scale;
            let x_end = f64::from(target_x + 1) * x_scale;
            let mut alpha = 0.0;
            let mut rgb = [0.0; 3];
            for source_y in (y_start.floor() as u32)..(y_end.ceil() as u32).min(source_height) {
                let y_weight = (y_end.min(f64::from(source_y + 1))
                    - y_start.max(f64::from(source_y)))
                .max(0.0);
                for source_x in (x_start.floor() as u32)..(x_end.ceil() as u32).min(source_width) {
                    let weight = y_weight
                        * (x_end.min(f64::from(source_x + 1)) - x_start.max(f64::from(source_x)))
                            .max(0.0);
                    let index = rgba_offset(source_x, source_y, source_width)?;
                    let pixel = &source[index..index + 4];
                    let pixel_alpha = f64::from(pixel[3]) / 255.0;
                    alpha += pixel_alpha * weight;
                    for channel in 0..3 {
                        rgb[channel] += srgb_to_linear(pixel[channel]) * pixel_alpha * weight;
                    }
                }
            }
            let area = x_scale * y_scale;
            let alpha = alpha / area;
            let index = rgba_offset(target_x, target_y, target_width)?;
            if alpha > 0.0 {
                for channel in 0..3 {
                    target[index + channel] = linear_to_srgb(rgb[channel] / (area * alpha));
                }
            }
            target[index + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Ok(target)
}

fn rgba_offset(x: u32, y: u32, width: u32) -> Result<usize, String> {
    usize::try_from(
        u64::from(y)
            .checked_mul(u64::from(width))
            .and_then(|offset| offset.checked_add(u64::from(x)))
            .and_then(|offset| offset.checked_mul(4))
            .ok_or("icon offset overflows")?,
    )
    .map_err(|_| "icon offset overflows".into())
}

fn srgb_to_linear(component: u8) -> f64 {
    let component = f64::from(component) / 255.0;
    if component <= 0.04045 {
        component / 12.92
    } else {
        ((component + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(component: f64) -> u8 {
    let component = component.clamp(0.0, 1.0);
    let component = if component <= 0.003_130_8 {
        component * 12.92
    } else {
        1.055 * component.powf(1.0 / 2.4) - 0.055
    };
    (component * 255.0).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn decoder_rejects_invalid_requested_dimensions() {
        assert!(validate_requested_size(0, 1).is_err());
        assert!(validate_requested_size(513, 1).is_err());
        assert!(validate_requested_size(512, 512).is_ok());
    }

    #[test]
    fn png_straight_rgba_pixels_preserve_partial_alpha() {
        let pixels = vec![255, 128, 64, 128, 17, 34, 51, 0, 20, 40, 60, 255];
        let icon = icon_from_straight_rgba(3, 1, pixels.clone()).unwrap();

        assert_eq!(icon.pixels, pixels);
    }

    #[test]
    fn svg_argb32_conversion_unpremultiplies_partial_alpha_and_clears_transparent_rgb() {
        #[cfg(target_endian = "little")]
        let partial_alpha = [32, 64, 128, 128];
        #[cfg(target_endian = "big")]
        let partial_alpha = [128, 128, 64, 32];

        #[cfg(target_endian = "little")]
        let transparent = [17, 34, 51, 0];
        #[cfg(target_endian = "big")]
        let transparent = [0, 51, 34, 17];

        assert_eq!(
            cairo_argb32_to_straight_rgba(&partial_alpha),
            [255, 128, 64, 128]
        );
        assert_eq!(cairo_argb32_to_straight_rgba(&transparent), [0, 0, 0, 0]);
    }

    #[test]
    fn contain_size_preserves_aspect_ratio_in_physical_bounds() {
        assert_eq!(contain_size(200, 100, 48, 48), Ok((48, 24)));
        assert_eq!(contain_size(100, 200, 48, 48), Ok((24, 48)));
        assert_eq!(contain_size(16, 9, 50, 40), Ok((50, 28)));
    }

    #[test]
    fn contain_size_uses_the_requested_hidpi_pixel_bounds() {
        assert_eq!(contain_size(16, 16, 96, 96), Ok((96, 96)));
        assert_eq!(contain_size(16, 9, 96, 96), Ok((96, 54)));
    }

    #[test]
    fn svg_always_rasterizes_at_the_requested_physical_dimensions() {
        assert_eq!(svg_target_size(96, 54), (96, 54));
    }

    #[test]
    fn raster_icons_only_downscale_when_the_source_exceeds_the_target() {
        assert_eq!(raster_target_size(16, 9, 96, 96), Ok((16, 9)));
        assert_eq!(raster_target_size(200, 100, 48, 48), Ok((48, 24)));
        assert_eq!(raster_target_size(100, 200, 48, 48), Ok((24, 48)));
    }

    #[test]
    fn downscale_is_srgb_aware_and_alpha_correct_at_transparent_edges() {
        let grayscale =
            downscale_straight_rgba(&[0, 0, 0, 255, 255, 255, 255, 255], 2, 1, 1, 1).unwrap();
        assert_eq!(grayscale, vec![188, 188, 188, 255]);

        let edge = downscale_straight_rgba(&[255, 0, 0, 255, 0, 0, 255, 0], 2, 1, 1, 1).unwrap();
        let icon = icon_from_straight_rgba(1, 1, edge).unwrap();
        assert_eq!(icon.pixels, vec![255, 0, 0, 128]);
    }

    #[test]
    fn png_decoder_rejects_malformed_and_oversized_sources_before_allocation() {
        assert!(decode_png(b"not a png", 48, 48).is_err());
        assert!(validate_source_size(MAX_SOURCE_ICON_DIMENSION + 1, 1).is_err());
        assert!(validate_source_size(4096, 4096).is_ok());
    }

    #[test]
    fn bounded_input_read_rejects_files_over_the_limit() {
        let root = temporary_directory("bounded-read");
        let file = root.join("oversized.png");
        fs::write(
            &file,
            vec![0_u8; usize::try_from(MAX_FILE_BYTES + 1).unwrap()],
        )
        .unwrap();

        assert!(read_bounded(&file).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
