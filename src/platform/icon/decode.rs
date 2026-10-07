use super::super::cairo::{Context, ImageSurface};
use super::IconPixels;
use std::ffi::{c_char, c_int, c_uchar, c_void};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const MIB: u64 = 1024 * 1024;
const MAX_ICON_DIMENSION: u32 = 512;
const MAX_TARGET_PIXELS: u32 = 512 * 512;
const MAX_SOURCE_ICON_DIMENSION: u32 = 4096;
const MAX_SOURCE_ICON_PIXELS: u32 = MAX_SOURCE_ICON_DIMENSION * MAX_SOURCE_ICON_DIMENSION;
const MAX_PNG_THUMBNAIL_ROW_BYTES: usize = 16 * 1024 * 1024;
/// Wallpapers are camera-sized: an 8K frame or a plain photograph runs well past the icon
/// decoder's own ceiling, and rejecting one leaves a silent empty card in the gallery. The
/// budget can afford this because none of these decoders materialize the source at full size —
/// JPEG and WebP scale while decoding, and PNG streams row by row into accumulators no larger
/// than its target: a couple of its rows, or the whole of it for an interlaced file.
const MAX_WALLPAPER_THUMBNAIL_SOURCE_PIXELS: u64 = 8192 * 8192;
/// The GIF decoder is the exception: it materializes the whole first frame before anything
/// scales, so its budget stays at the icon ceiling rather than the wallpaper one.
const MAX_GIF_THUMBNAIL_SOURCE_PIXELS: u64 = MAX_SOURCE_ICON_PIXELS as u64;
const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const JPEG_SIGNATURE: [u8; 3] = [255, 216, 255];
/// The two bytes every BMP starts with. Sniffed like the rest: a wallpaper directory is the
/// user's, and a file named for one format holding another is a mislabelled file rather than a
/// reason to refuse a picture that is plainly there.
const BMP_SIGNATURE: [u8; 2] = *b"BM";
const GIF87A_SIGNATURE: [u8; 6] = *b"GIF87a";
const GIF89A_SIGNATURE: [u8; 6] = *b"GIF89a";
const GIF_MAX_COLOR_MAP_ENTRIES: usize = 256;
const GIF_MAX_LZW_CODE: u16 = 4095;

type PngRowCallback =
    unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32, u32, *const u8) -> c_int;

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

unsafe extern "C" {
    fn rhyven_png_read_rows(
        bytes: *const u8,
        length: usize,
        max_row_bytes: usize,
        max_pixels: u64,
        callback: PngRowCallback,
        context: *mut c_void,
    ) -> c_int;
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

#[link(name = "turbojpeg")]
unsafe extern "C" {
    #[link_name = "tjInitDecompress"]
    fn tj_init_decompress() -> *mut c_void;
    #[link_name = "tjDestroy"]
    fn tj_destroy(handle: *mut c_void) -> c_int;
    #[link_name = "tjDecompressHeader2"]
    fn tj_decompress_header2(
        handle: *mut c_void,
        jpeg: *const c_uchar,
        jpeg_size: u64,
        width: *mut c_int,
        height: *mut c_int,
        subsampling: *mut c_int,
    ) -> c_int;
    #[link_name = "tjDecompress2"]
    fn tj_decompress2(
        handle: *mut c_void,
        jpeg: *const c_uchar,
        jpeg_size: u64,
        destination: *mut c_uchar,
        width: c_int,
        pitch: c_int,
        height: c_int,
        pixel_format: c_int,
        flags: c_int,
    ) -> c_int;
    #[link_name = "tjGetScalingFactors"]
    fn tj_get_scaling_factors(count: *mut c_int) -> *const TurboJpegScalingFactor;
}

#[link(name = "webp")]
unsafe extern "C" {
    #[link_name = "WebPGetInfo"]
    fn webp_get_info(
        data: *const c_uchar,
        data_size: usize,
        width: *mut c_int,
        height: *mut c_int,
    ) -> c_int;
    #[link_name = "WebPInitDecoderConfigInternal"]
    fn webp_init_decoder_config(config: *mut WebPDecoderConfig, abi_version: c_int) -> c_int;
    #[link_name = "WebPDecode"]
    fn webp_decode(data: *const c_uchar, data_size: usize, config: *mut WebPDecoderConfig)
    -> c_int;
}

const TJPF_RGBA: c_int = 7;

#[repr(C)]
#[derive(Clone, Copy)]
struct TurboJpegScalingFactor {
    numerator: c_int,
    denominator: c_int,
}

#[repr(C)]
struct WebPBitstreamFeatures {
    width: c_int,
    height: c_int,
    has_alpha: c_int,
    has_animation: c_int,
    format: c_int,
    padding: [u32; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WebPRgbaBuffer {
    rgba: *mut c_uchar,
    stride: c_int,
    size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WebPYuvaBuffer {
    y: *mut c_uchar,
    u: *mut c_uchar,
    v: *mut c_uchar,
    a: *mut c_uchar,
    y_stride: c_int,
    u_stride: c_int,
    v_stride: c_int,
    a_stride: c_int,
    y_size: usize,
    u_size: usize,
    v_size: usize,
    a_size: usize,
}

#[repr(C)]
union WebPBufferData {
    rgba: WebPRgbaBuffer,
    yuva: WebPYuvaBuffer,
}

#[repr(C)]
struct WebPDecBuffer {
    colorspace: c_int,
    width: c_int,
    height: c_int,
    is_external_memory: c_int,
    data: WebPBufferData,
    padding: [u32; 4],
    private_memory: *mut c_uchar,
}

#[repr(C)]
struct WebPDecoderOptions {
    bypass_filtering: c_int,
    no_fancy_upsampling: c_int,
    use_cropping: c_int,
    crop_left: c_int,
    crop_top: c_int,
    crop_width: c_int,
    crop_height: c_int,
    use_scaling: c_int,
    scaled_width: c_int,
    scaled_height: c_int,
    use_threads: c_int,
    dithering_strength: c_int,
    flip: c_int,
    alpha_dithering_strength: c_int,
    padding: [u32; 5],
}

#[repr(C)]
struct WebPDecoderConfig {
    input: WebPBitstreamFeatures,
    output: WebPDecBuffer,
    options: WebPDecoderOptions,
}

const WEBP_DECODER_ABI_VERSION: c_int = 0x0210;
const WEBP_MODE_RGBA: c_int = 1;
const WEBP_STATUS_OK: c_int = 0;

/// What a bounded read admits a file as, and so how large that file may be.
///
/// The decoders bound what they produce by pixels; this bounds the one snapshot each of them
/// holds whole while it decodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputLimit {
    /// Application icons and the small local images decoded beside them, at most 512 pixels a
    /// side: nothing an icon theme ships comes near 8 MiB.
    Icon,
    /// Wallpapers are photographs, and a camera's own file or an 8K frame runs well past an
    /// icon's limit. What they decode to is already bounded by the wallpaper pixel caps.
    Wallpaper,
}

impl InputLimit {
    /// The largest file admitted, in bytes.
    pub(crate) const fn bytes(self) -> u64 {
        match self {
            Self::Icon => 8 * MIB,
            Self::Wallpaper => 64 * MIB,
        }
    }

    /// The same limit in whole mebibytes, which is how it is said to a person.
    pub(crate) const fn mebibytes(self) -> u64 {
        self.bytes() / MIB
    }

    /// Whether a file this long is read whole rather than refused for its length.
    pub(crate) const fn admits(self, bytes: u64) -> bool {
        bytes <= self.bytes()
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Icon => "icon",
            Self::Wallpaper => "wallpaper",
        }
    }

    /// Says which limit a file exceeded, rather than calling it something other than a file.
    fn exceeded(self) -> String {
        format!(
            "{} file exceeds the {} MiB limit",
            self.noun(),
            self.mebibytes()
        )
    }
}

/// Decodes an already-resolved regular application icon to the requested physical size.
pub fn decode(
    path: &Path,
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    validate_requested_size(requested_width, requested_height)?;
    if regular_file(path).is_none() {
        return Err("icon path is not a regular file".into());
    }
    let bytes = read_bounded(path, InputLimit::Icon)?;
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("png") => {
            decode_png(&bytes, requested_width, requested_height)
        }
        Some(extension) if extension.eq_ignore_ascii_case("svg") => {
            decode_svg(&bytes, requested_width, requested_height)
        }
        Some(extension) if extension.eq_ignore_ascii_case("bmp") => decode_raster_preview(
            super::bmp::decode_bmp_source(&bytes)?,
            requested_width,
            requested_height,
        ),
        _ => Err("icon format is not PNG, SVG, or BMP".into()),
    }
}

/// Decodes one bounded regular local image into a preview no larger than the requested size.
pub fn decode_local_image(
    path: &Path,
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    validate_requested_size(requested_width, requested_height)?;
    if regular_file(path).is_none() {
        return Err("image path is not a regular file".into());
    }
    let bytes = read_bounded(path, InputLimit::Icon)?;
    decode_local_image_bytes(path, &bytes, requested_width, requested_height)
}

fn decode_local_image_bytes(
    path: &Path,
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("png") => {
            decode_raster_preview(decode_png_source(bytes)?, requested_width, requested_height)
        }
        Some(extension)
            if extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg") =>
        {
            decode_jpeg_preview(bytes, requested_width, requested_height)
        }
        Some(extension) if extension.eq_ignore_ascii_case("webp") => {
            decode_webp_preview(bytes, requested_width, requested_height)
        }
        Some(extension) if extension.eq_ignore_ascii_case("svg") => {
            decode_svg(bytes, requested_width, requested_height)
        }
        Some(extension) if extension.eq_ignore_ascii_case("bmp") => decode_raster_preview(
            super::bmp::decode_bmp_source(bytes)?,
            requested_width,
            requested_height,
        ),
        Some(extension) if extension.eq_ignore_ascii_case("gif") => {
            Err("GIF previews are not supported".into())
        }
        // A file with no extension still has a format — it is in the bytes, exactly where the
        // wallpaper decoder already reads it. AccountsService hands out `~/.face`, which is how
        // most machines name their avatar, and refusing it by its name kept every avatar blank.
        _ if bytes.starts_with(&JPEG_SIGNATURE) => {
            decode_jpeg_preview(bytes, requested_width, requested_height)
        }
        _ if bytes.starts_with(&PNG_SIGNATURE) => {
            decode_raster_preview(decode_png_source(bytes)?, requested_width, requested_height)
        }
        _ if is_webp(bytes) => decode_webp_preview(bytes, requested_width, requested_height),
        _ => Err("image format is unsupported".into()),
    }
}

/// The size an image says it is, read from its header without decoding it.
///
/// A wallpaper has to be decoded at the size that covers its output, and that size cannot be
/// worked out until the proportions of the file are known. Decoding twice to learn them would
/// pay for the whole image to find out how wide it is.
///
/// `None` for anything whose header this cannot read — vector sources have no pixel size to
/// report, and a caller that cannot learn one falls back to fitting, which is worse but not
/// wrong.
pub fn probe_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        return probe_png(bytes);
    }
    if bytes.starts_with(&JPEG_SIGNATURE) {
        return probe_jpeg(bytes);
    }
    if is_webp(bytes) {
        return probe_webp(bytes);
    }
    if is_gif(bytes) {
        return probe_gif(bytes);
    }
    if bytes.starts_with(&BMP_SIGNATURE) {
        return probe_bmp(bytes);
    }
    None
}

/// IHDR is the first chunk and its position is fixed by the specification.
fn probe_png(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    Some((
        u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?),
        u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?),
    ))
}

/// JPEG keeps its size in a start-of-frame marker, which sits after however many other segments
/// the encoder chose to write first, so the segment chain is walked rather than indexed into.
fn probe_jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        // Padding between segments is legal and is written as repeated 0xFF.
        while bytes.get(at) == Some(&0xFF) && bytes.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        if *bytes.get(at)? != 0xFF {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        // Start of scan: the entropy-coded data begins and no header follows it.
        if marker == 0xDA {
            return None;
        }
        let length = usize::from(u16::from_be_bytes(
            bytes.get(at + 2..at + 4)?.try_into().ok()?,
        ));
        // Every start-of-frame carries the size. The three that do not are restart-interval,
        // Huffman-table and arithmetic-coding markers sharing the 0xC prefix.
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            return Some((
                u32::from(u16::from_be_bytes(
                    bytes.get(at + 7..at + 9)?.try_into().ok()?,
                )),
                u32::from(u16::from_be_bytes(
                    bytes.get(at + 5..at + 7)?.try_into().ok()?,
                )),
            ));
        }
        at = at.checked_add(2)?.checked_add(length)?;
    }
}

/// WebP has three container shapes and each keeps its size somewhere different.
fn probe_webp(bytes: &[u8]) -> Option<(u32, u32)> {
    match bytes.get(12..16)? {
        // Extended: a 24-bit width and height, each stored one less than it is.
        b"VP8X" => {
            let width = u32::from(*bytes.get(24)?)
                | u32::from(*bytes.get(25)?) << 8
                | u32::from(*bytes.get(26)?) << 16;
            let height = u32::from(*bytes.get(27)?)
                | u32::from(*bytes.get(28)?) << 8
                | u32::from(*bytes.get(29)?) << 16;
            Some((width + 1, height + 1))
        }
        // Lossy: fourteen bits of each, after the frame's start code.
        b"VP8 " => {
            let width = u32::from(u16::from_le_bytes(bytes.get(26..28)?.try_into().ok()?)) & 0x3FFF;
            let height =
                u32::from(u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?)) & 0x3FFF;
            Some((width, height))
        }
        // Lossless: fourteen bits each again, packed across a little-endian run.
        b"VP8L" => {
            let packed = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
            Some(((packed & 0x3FFF) + 1, ((packed >> 14) & 0x3FFF) + 1))
        }
        _ => None,
    }
}

/// The logical screen descriptor, immediately after the six-byte signature.
fn probe_gif(bytes: &[u8]) -> Option<(u32, u32)> {
    Some((
        u32::from(u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?)),
        u32::from(u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?)),
    ))
}

/// The info header's width and height are signed, and a negative height means the rows are
/// stored top-down rather than bottom-up — the same picture either way.
fn probe_bmp(bytes: &[u8]) -> Option<(u32, u32)> {
    let width = i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
    let height = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
    Some((u32::try_from(width).ok()?, height.unsigned_abs()))
}

/// Decodes a wallpaper at the size a whole output needs, rather than a preview's.
///
/// The same readers as the thumbnail below — the difference is only what target size is
/// admitted. A preview is bounded by what a card can show; a wallpaper is bounded by the
/// monitor it has to cover, which is an order of magnitude more pixels and still one texture.
#[cfg(test)]
fn decode_wallpaper(
    path: &Path,
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    validate_wallpaper_size(requested_width, requested_height)?;
    let bytes = read_bounded(path, InputLimit::Wallpaper)?;
    decode_wallpaper_bytes(&bytes, requested_width, requested_height)
}

/// Decodes the same admitted snapshot used to choose the wallpaper's target size.
pub(crate) fn decode_wallpaper_bytes(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    validate_wallpaper_size(requested_width, requested_height)?;
    // JPEG reaches a size by scaling while it decompresses, and only at the fractions libjpeg
    // knows. Demanding an exact one means it gets close and a gamma-correct box filter finishes
    // the job over every pixel it produced: measured at 2290ms for a 6600x3600 photograph, where
    // any size that reader reaches on its own costs between twenty and fifty.
    //
    // A background does not need an exact size. `cover` frames whatever arrives, so the nearest
    // size at or above the target is the same picture with none of that work.
    if bytes.starts_with(&JPEG_SIGNATURE) {
        return decode_jpeg_unresampled(bytes, requested_width, requested_height);
    }
    // Everything else reaches exactly one size on its own: the one the file is. A PNG cannot
    // scale while it inflates, so asking it for anything smaller runs the same box filter over
    // every pixel it produced — measured at 2700ms for a 5120x2880 source, where the file's own
    // size takes the copy-through path instead.
    //
    // Only while the file's own size is one a wallpaper may be. The request is capped to the
    // source, but the source only to the readers' work limit, which an 8192-pixel square meets,
    // and a PNG that compresses well holds one in a few hundred kilobytes: decoded whole, a
    // texture almost twice the cap. Past the cap the request is decoded instead, through each
    // reader's own scaling — slower, and no more than covers the outputs.
    if let Some((width, height)) = probe_dimensions(bytes) {
        let (width, height) = if within_wallpaper_cap(width, height) {
            (width, height)
        } else {
            (requested_width, requested_height)
        };
        return decode_wallpaper_at_bytes(bytes, width, height);
    }
    // A vector has no size of its own to reach; it draws at whichever one it is given. Handed to
    // the reader directly because the shared path below validates against the icon limit, and a
    // wallpaper asks for five times it — which is why an SVG chosen as a background used to be
    // refused outright rather than drawn.
    decode_svg(bytes, requested_width, requested_height)
}

/// Decodes a wallpaper preview, streaming PNG rows into the requested thumbnail.
pub fn decode_wallpaper_thumbnail(
    path: &Path,
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    validate_requested_size(requested_width, requested_height)?;
    decode_wallpaper_at(path, requested_width, requested_height)
}

/// The readers themselves, with the target size already admitted by whichever caller asked.
fn decode_wallpaper_at(
    path: &Path,
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    if regular_file(path).is_none() {
        return Err("image path is not a regular file".into());
    }
    let bytes = read_bounded(path, InputLimit::Wallpaper)?;
    if bytes.starts_with(&PNG_SIGNATURE)
        || bytes.starts_with(&JPEG_SIGNATURE)
        || is_webp(&bytes)
        || is_gif(&bytes)
        || bytes.starts_with(&BMP_SIGNATURE)
    {
        return decode_wallpaper_at_bytes(&bytes, requested_width, requested_height);
    }
    validate_requested_size(requested_width, requested_height)?;
    decode_local_image_bytes(path, &bytes, requested_width, requested_height)
}

fn decode_wallpaper_at_bytes(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        return decode_png_thumbnail(bytes, requested_width, requested_height);
    }
    if bytes.starts_with(&JPEG_SIGNATURE) {
        return decode_jpeg_thumbnail(bytes, requested_width, requested_height);
    }
    if is_webp(bytes) {
        return decode_webp_thumbnail(bytes, requested_width, requested_height);
    }
    if is_gif(bytes) {
        return decode_gif_thumbnail(bytes, requested_width, requested_height);
    }
    if bytes.starts_with(&BMP_SIGNATURE) {
        return decode_raster_preview(
            super::bmp::decode_bmp_source(bytes)?,
            requested_width,
            requested_height,
        );
    }
    Err("image format is unsupported".into())
}

/// The largest edge and pixel count a wallpaper may be decoded at, whoever asked for it.
///
/// Wide enough for an eight-thousand-pixel output plus the overflow a crop leaves when the
/// image and the monitor disagree about their proportions, and no wider: this bounds one
/// texture, and a texture that cannot be bounded is a monitor's worth of memory per surprise.
const MAX_WALLPAPER_DIMENSION: u32 = 8192;
const MAX_WALLPAPER_TARGET_PIXELS: u32 = 8192 * 4320;

/// Whether a picture this size fits in one wallpaper texture.
fn within_wallpaper_cap(width: u32, height: u32) -> bool {
    width <= MAX_WALLPAPER_DIMENSION
        && height <= MAX_WALLPAPER_DIMENSION
        && u64::from(width) * u64::from(height) <= u64::from(MAX_WALLPAPER_TARGET_PIXELS)
}

fn validate_wallpaper_size(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 || !within_wallpaper_cap(width, height) {
        return Err("requested wallpaper dimensions exceed the decoder limit".into());
    }
    Ok(())
}

/// The size a picture scales down to so that it fits one wallpaper texture, in the same
/// proportions; unchanged when it already fits.
///
/// Readers allocate whatever their target asks for, and a target is worked out from the
/// source as much as from the request, so it is bounded where it is decided rather than
/// trusted to whoever asked.
fn fit_wallpaper_cap(width: u32, height: u32) -> Result<(u32, u32), String> {
    let (width, height) = if width > MAX_WALLPAPER_DIMENSION || height > MAX_WALLPAPER_DIMENSION {
        contain_size(
            width,
            height,
            MAX_WALLPAPER_DIMENSION,
            MAX_WALLPAPER_DIMENSION,
        )?
    } else {
        (width, height)
    };
    if within_wallpaper_cap(width, height) {
        return Ok((width, height));
    }
    // Inside the edge, past the area. The widest width whose proportional height keeps the
    // product within the cap: w * (w * height / width) <= cap, so w <= sqrt(cap * width / height).
    let cap = u64::from(MAX_WALLPAPER_TARGET_PIXELS);
    let fitted_width = (cap * u64::from(width) / u64::from(height)).isqrt();
    let fitted_height = (u64::from(height) * fitted_width / u64::from(width)).max(1);
    Ok((
        u32::try_from(fitted_width).map_err(|_| "wallpaper width overflows")?,
        u32::try_from(fitted_height).map_err(|_| "wallpaper height overflows")?,
    ))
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

/// A regular file reached through no symbolic link, judged by its pathname.
///
/// Only an early refusal by name: the bounded read checks the descriptor it opens again, and it
/// is the one that says which size limit a file exceeded.
fn regular_file(path: &Path) -> Option<fs::Metadata> {
    if !path.parent().is_some_and(path_without_directory_symlinks) {
        return None;
    }
    fs::symlink_metadata(path)
        .ok()
        .filter(|metadata| metadata.file_type().is_file())
}

/// A regular file an icon may be read from, so theme lookup passes over one too large to use.
pub(super) fn regular_icon_file(path: &Path) -> bool {
    regular_file(path).is_some_and(|metadata| InputLimit::Icon.admits(metadata.len()))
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

/// The length of a file [`read_bounded`] could open, judged by its name, or `None` for one it
/// could not: a relative path, anything that is not a regular file, and anything reached through
/// a symbolic link in any component, its own name included.
///
/// The one rule every stored or listed wallpaper and every portrait is admitted by, so nothing is
/// accepted as a choice that the reader would then refuse on every attempt. A path that reaches a
/// file through a link is resolved once by whoever accepts it, and stored or listed by the name
/// that resolution found. Still only a refusal by name: the read checks the descriptor it opens.
pub(crate) fn readable_length(path: &Path) -> Option<u64> {
    if !path.is_absolute() {
        return None;
    }
    regular_file(path).map(|metadata| metadata.len())
}

/// Whether [`read_bounded`] would read `path` whole under `limit`, judged by its name.
pub(crate) fn admissible(path: &Path, limit: InputLimit) -> bool {
    readable_length(path).is_some_and(|bytes| limit.admits(bytes))
}

fn path_without_directory_symlinks(path: &Path) -> bool {
    let ancestors: Vec<_> = path.ancestors().collect();
    ancestors.into_iter().rev().all(|directory| {
        directory.as_os_str().is_empty()
            || fs::symlink_metadata(directory)
                .is_ok_and(|metadata| !metadata.file_type().is_symlink() && metadata.is_dir())
    })
}

/// Reads one no-symlink, descriptor-validated snapshot of a regular file within `limit`.
///
/// The buffer is reserved at the file's own length, never at the limit, so the limit bounds
/// what one file may cost rather than what every file does.
pub(crate) fn read_bounded(path: &Path, limit: InputLimit) -> Result<Vec<u8>, String> {
    let noun = limit.noun();
    let mut file = super::super::secure_dir::open_read_no_symlinks(path)
        .map_err(|error| format!("cannot open {noun} {}: {error}", path.display()))?;
    // Inspect the descriptor, not a pathname that may have been replaced since admission.
    let metadata = file
        .metadata()
        .map_err(|error| format!("cannot inspect {noun} {}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("{noun} file is not regular"));
    }
    if !limit.admits(metadata.len()) {
        return Err(limit.exceeded());
    }
    let capacity = usize::try_from(metadata.len())
        .map_err(|_| format!("{noun} file length overflows memory size"))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| format!("cannot allocate {noun} input buffer"))?;
    file.by_ref()
        .take(limit.bytes() + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {noun} {}: {error}", path.display()))?;
    // A file that grew after its descriptor was inspected.
    if !limit.admits(bytes.len() as u64) {
        return Err(format!("{} while it was read", limit.exceeded()));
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

fn decode_png_thumbnail(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    stream_png_rows(bytes, PngThumbnail::new(requested_width, requested_height))?.finish()
}

/// Feeds every row libpng decodes from `bytes` into `thumbnail`, in the order it delivers them.
fn stream_png_rows(bytes: &[u8], mut thumbnail: PngThumbnail) -> Result<PngThumbnail, String> {
    // SAFETY: the callback only borrows `thumbnail` for this synchronous call; the C shim validates
    // libpng dimensions before allocating a row and never retains either pointer.
    if unsafe {
        rhyven_png_read_rows(
            bytes.as_ptr(),
            bytes.len(),
            MAX_PNG_THUMBNAIL_ROW_BYTES,
            MAX_WALLPAPER_THUMBNAIL_SOURCE_PIXELS,
            accumulate_png_thumbnail_row,
            (&raw mut thumbnail).cast(),
        )
    } == 0
    {
        return Err("libpng could not decode icon image".into());
    }
    Ok(thumbnail)
}

struct PngThumbnail {
    requested_width: u32,
    requested_height: u32,
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
    samples: PngSamples,
}

/// Where a PNG's samples go, chosen when its first row arrives.
///
/// Nothing here stages the source: for T target pixels and W source columns, the C shim holds
/// one 4*W-byte row, and this holds the 4*T-byte output plus whichever accumulators the order
/// the rows arrive in requires. Input bytes and libpng's internal allocations are additional and
/// unchanged.
enum PngSamples {
    /// No row has arrived, so nothing is sized yet.
    Unsized,
    /// Samples copied straight through, when the target is the source's own size.
    ///
    /// The filter below is a gamma-correct box: every source pixel is converted out of sRGB,
    /// summed into a 32-byte accumulator per target pixel, divided by the area it covers, and
    /// converted back. At a scale of one that whole round trip is the identity, and it is not
    /// cheap — a wallpaper-sized target spends two `pow` per channel each way and asks for a
    /// hundred and thirty megabytes of accumulators to do it.
    Direct(Vec<u8>),
    /// A PNG that is not interlaced, whose rows libpng hands over once each, top to bottom: the
    /// accumulators held are the target rows the next source row can still reach.
    InOrder(OpenRows),
    /// An Adam7 PNG. Its seven passes each sweep the frame from the top again, and the last one
    /// alone carries the odd source rows: until it begins, every target row covering one of them
    /// is still open, so however they were held the accumulators would peak at the whole target.
    /// These cover it, 32*T bytes, and finishing needs another 4*T for the output beside them.
    Interlaced(Vec<RgbaAccumulator>),
}

#[derive(Clone, Copy, Default)]
struct RgbaAccumulator {
    alpha: f64,
    rgb: [f64; 3],
}

/// The target rows a non-interlaced PNG's coming source rows can still reach.
///
/// Source row `y` overlaps the target rows from `floor(y / scale)` up to `ceil((y + 1) / scale)`,
/// and both ends only grow with `y`. Every target row above the first one a source row reaches
/// is therefore finished and resolved into the output there and then, and what is held is the
/// rows that one source row overlaps — at most two while the picture shrinks vertically. Held
/// for the whole target instead, the accumulators cost 281 MB for an 8193x1090 picture covering
/// 1080p, where these cost half a megabyte.
struct OpenRows {
    filter: BoxFilter,
    /// The output, written one target row at a time as each is finished.
    pixels: Vec<u8>,
    /// The target row `accumulators` starts at.
    first: u32,
    /// Accumulators for the open target rows from `first` on, a target width each.
    accumulators: Vec<RgbaAccumulator>,
}

impl OpenRows {
    fn new(filter: BoxFilter) -> Result<Self, String> {
        Ok(Self {
            filter,
            pixels: allocate_zeroed(rgba_byte_len(filter.target_width, filter.target_height)?)?,
            first: 0,
            accumulators: Vec::new(),
        })
    }

    /// Makes the target rows from `start` to `end` the ones held, returning them: every row
    /// above `start` is finished, since rows arrive in order and no later one starts above it.
    fn reach(&mut self, start: u32, end: u32) -> Result<&mut [RgbaAccumulator], String> {
        if start < self.first {
            return Err("PNG rows arrived out of order".into());
        }
        self.finish_rows_above(start)?;
        let length = usize::try_from(
            u64::from(end.saturating_sub(self.first)) * u64::from(self.filter.target_width),
        )
        .map_err(|_| "icon accumulator length overflows")?;
        if let Some(additional) = length.checked_sub(self.accumulators.len()) {
            self.accumulators
                .try_reserve_exact(additional)
                .map_err(|_| "cannot allocate PNG thumbnail accumulator")?;
            self.accumulators.resize(length, RgbaAccumulator::default());
        }
        Ok(&mut self.accumulators)
    }

    /// Resolves every open target row above `row` into the output and lets its accumulators go.
    /// A row nothing reached stays transparent black, which is what an untouched accumulator
    /// resolves to.
    fn finish_rows_above(&mut self, row: u32) -> Result<(), String> {
        let width = self.filter.target_width;
        let open = u32::try_from(self.accumulators.len() / width as usize)
            .map_err(|_| "icon accumulator length overflows")?;
        let finished = row.saturating_sub(self.first).min(open);
        let finished_end = self.first + finished;
        let pixels = self
            .pixels
            .get_mut(rgba_offset(0, self.first, width)?..rgba_offset(0, finished_end, width)?)
            .ok_or("PNG target row falls outside its image")?;
        let finished_accumulators = finished as usize * width as usize;
        resolve_accumulators(
            &self.accumulators[..finished_accumulators],
            self.filter.area(),
            pixels,
        );
        self.accumulators.drain(..finished_accumulators);
        self.first = self.first.max(row);
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<u8>, String> {
        self.finish_rows_above(self.filter.target_height)?;
        Ok(self.pixels)
    }
}

/// The gamma-correct box filter's geometry: a source scaled to a target no larger in either
/// direction.
#[derive(Clone, Copy)]
struct BoxFilter {
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
}

impl BoxFilter {
    fn x_scale(self) -> f64 {
        f64::from(self.source_width) / f64::from(self.target_width)
    }

    fn y_scale(self) -> f64 {
        f64::from(self.source_height) / f64::from(self.target_height)
    }

    /// The source area one target pixel covers.
    fn area(self) -> f64 {
        f64::from(self.source_width) / f64::from(self.target_width) * f64::from(self.source_height)
            / f64::from(self.target_height)
    }

    /// The target rows source row `y` overlaps, from the first up to the last.
    fn target_rows(self, y: u32) -> (u32, u32) {
        let y_scale = self.y_scale();
        let source_y_start = f64::from(y);
        let source_y_end = source_y_start + 1.0;
        (
            (source_y_start / y_scale).floor() as u32,
            ((source_y_end / y_scale).ceil() as u32).min(self.target_height),
        )
    }

    /// Adds source row `y` — its samples from column `first_x`, one every `x_step` — to the
    /// target rows it overlaps, which `rows` holds from target row `first_row` on.
    fn accumulate(
        self,
        rows: &mut [RgbaAccumulator],
        first_row: u32,
        y: u32,
        (first_x, x_step): (u32, u32),
        row: &[u8],
    ) -> Result<(), String> {
        let (x_scale, y_scale) = (self.x_scale(), self.y_scale());
        let source_y_start = f64::from(y);
        let source_y_end = source_y_start + 1.0;
        let (target_y_start, target_y_end) = self.target_rows(y);
        let width = self.target_width as usize;
        for target_y in target_y_start..target_y_end {
            let y_start = f64::from(target_y) * y_scale;
            let y_end = f64::from(target_y + 1) * y_scale;
            let y_weight = (y_end.min(source_y_end) - y_start.max(source_y_start)).max(0.0);
            let offset = target_y
                .checked_sub(first_row)
                .and_then(|row| usize::try_from(u64::from(row) * u64::from(self.target_width)).ok())
                .ok_or("PNG row reaches a target row no longer held")?;
            let accumulators = rows
                .get_mut(offset..offset + width)
                .ok_or("PNG row reaches a target row no longer held")?;
            for (target_x, accumulator) in (0_u32..).zip(accumulators) {
                let x_start = f64::from(target_x) * x_scale;
                let x_end = f64::from(target_x + 1) * x_scale;
                for source_x in
                    (x_start.floor() as u32)..(x_end.ceil() as u32).min(self.source_width)
                {
                    // Adam7 passes partition the source pixels. Ignore stale/expanded
                    // neighbours; each real sample contributes its usual box-filter weight.
                    if source_x < first_x || !(source_x - first_x).is_multiple_of(x_step) {
                        continue;
                    }
                    let weight = y_weight
                        * (x_end.min(f64::from(source_x + 1)) - x_start.max(f64::from(source_x)))
                            .max(0.0);
                    let index = usize::try_from(u64::from(source_x) * 4)
                        .map_err(|_| "PNG row offset overflows")?;
                    let pixel = &row[index..index + 4];
                    let alpha = f64::from(pixel[3]) / 255.0;
                    accumulator.alpha += alpha * weight;
                    for (channel, component) in accumulator.rgb.iter_mut().enumerate() {
                        *component += srgb_to_linear(pixel[channel]) * alpha * weight;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Resolves accumulated boxes into straight sRGB pixels, one pixel per accumulator: each sum is
/// divided by the `area` its box covers, and its color by the coverage it carries.
fn resolve_accumulators(accumulators: &[RgbaAccumulator], area: f64, pixels: &mut [u8]) {
    for (accumulator, pixel) in accumulators.iter().zip(pixels.as_chunks_mut::<4>().0) {
        let alpha = accumulator.alpha / area;
        if alpha > 0.0 {
            for (component, sum) in pixel.iter_mut().zip(accumulator.rgb) {
                *component = linear_to_srgb(sum / (area * alpha));
            }
        }
        pixel[3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

impl PngThumbnail {
    fn new(requested_width: u32, requested_height: u32) -> Self {
        Self {
            requested_width,
            requested_height,
            source_width: 0,
            source_height: 0,
            target_width: 0,
            target_height: 0,
            samples: PngSamples::Unsized,
        }
    }

    fn filter(&self) -> BoxFilter {
        BoxFilter {
            source_width: self.source_width,
            source_height: self.source_height,
            target_width: self.target_width,
            target_height: self.target_height,
        }
    }

    /// Sizes the target from the first row's image and chooses where samples go.
    fn size(
        &mut self,
        source_width: u32,
        source_height: u32,
        columns: (u32, u32),
    ) -> Result<(), String> {
        validate_png_thumbnail_source_size(source_width, source_height)?;
        let (target_width, target_height) = thumbnail_target_size(
            source_width,
            source_height,
            self.requested_width,
            self.requested_height,
        )?;
        let filter = BoxFilter {
            source_width,
            source_height,
            target_width,
            target_height,
        };
        let samples = if (target_width, target_height) == (source_width, source_height) {
            PngSamples::Direct(allocate_zeroed(rgba_byte_len(
                target_width,
                target_height,
            )?)?)
        } else if columns == (0, 1) {
            // Only a PNG that is not interlaced begins with a whole row: Adam7's first pass is
            // one column in eight, and the shim hands that pass over before any other.
            PngSamples::InOrder(OpenRows::new(filter)?)
        } else {
            let pixel_count = usize::try_from(u64::from(target_width) * u64::from(target_height))
                .map_err(|_| "icon pixel buffer length overflows")?;
            let mut accumulators = Vec::new();
            accumulators
                .try_reserve_exact(pixel_count)
                .map_err(|_| "cannot allocate PNG thumbnail accumulator")?;
            accumulators.resize(pixel_count, RgbaAccumulator::default());
            PngSamples::Interlaced(accumulators)
        };
        self.source_width = source_width;
        self.source_height = source_height;
        self.target_width = target_width;
        self.target_height = target_height;
        self.samples = samples;
        Ok(())
    }

    fn add_row(
        &mut self,
        source_width: u32,
        source_height: u32,
        y: u32,
        columns: (u32, u32),
        row: &[u8],
    ) -> Result<(), String> {
        if matches!(self.samples, PngSamples::Unsized) {
            self.size(source_width, source_height, columns)?;
        }
        let (first_x, x_step) = columns;
        if (source_width, source_height) != (self.source_width, self.source_height)
            || first_x >= source_width
            || !matches!(x_step, 1 | 2 | 4 | 8)
            || y >= source_height
            || row.len() != rgba_byte_len(source_width, 1)?
        {
            return Err("PNG row dimensions are invalid".into());
        }

        let filter = self.filter();
        match &mut self.samples {
            PngSamples::Unsized => Err("PNG row arrived before its image was sized".into()),
            PngSamples::Direct(pixels) => {
                let offset = usize::try_from(u64::from(y) * u64::from(self.target_width) * 4)
                    .map_err(|_| "icon row offset overflows")?;
                let end = offset
                    .checked_add(row.len())
                    .ok_or("icon row offset overflows")?;
                let destination = pixels
                    .get_mut(offset..end)
                    .ok_or("PNG row falls outside its image")?;
                if columns == (0, 1) {
                    destination.copy_from_slice(row);
                } else {
                    for x in (first_x as usize..source_width as usize).step_by(x_step as usize) {
                        destination[x * 4..x * 4 + 4].copy_from_slice(&row[x * 4..x * 4 + 4]);
                    }
                }
                Ok(())
            }
            PngSamples::InOrder(open) => {
                let (start, end) = filter.target_rows(y);
                let rows = open.reach(start, end)?;
                filter.accumulate(rows, start, y, columns, row)
            }
            PngSamples::Interlaced(accumulators) => {
                filter.accumulate(accumulators, 0, y, columns, row)
            }
        }
    }

    /// The accumulators allocated, which never shrink: the most this held at once.
    #[cfg(test)]
    fn peak_accumulators(&self) -> usize {
        match &self.samples {
            PngSamples::Unsized | PngSamples::Direct(_) => 0,
            PngSamples::InOrder(open) => open.accumulators.capacity(),
            PngSamples::Interlaced(accumulators) => accumulators.capacity(),
        }
    }

    fn finish(self) -> Result<IconPixels, String> {
        let filter = self.filter();
        let pixels = match self.samples {
            PngSamples::Unsized => return Err("PNG did not contain image rows".into()),
            PngSamples::Direct(pixels) => pixels,
            PngSamples::InOrder(open) => open.finish()?,
            PngSamples::Interlaced(accumulators) => {
                let mut pixels =
                    allocate_zeroed(rgba_byte_len(self.target_width, self.target_height)?)?;
                resolve_accumulators(&accumulators, filter.area(), &mut pixels);
                pixels
            }
        };
        icon_from_straight_rgba(self.target_width, self.target_height, pixels)
    }
}

unsafe extern "C" fn accumulate_png_thumbnail_row(
    context: *mut c_void,
    width: u32,
    height: u32,
    y: u32,
    x_start: u32,
    x_step: u32,
    pixels: *const u8,
) -> c_int {
    let Ok(row_length) = rgba_byte_len(width, 1) else {
        return 1;
    };
    if context.is_null() || pixels.is_null() {
        return 1;
    }
    // SAFETY: the C shim provides a live `PngThumbnail` context and a row with exactly `row_length` bytes.
    let thumbnail = unsafe { &mut *context.cast::<PngThumbnail>() };
    // SAFETY: the C shim owns a row allocation of the supplied RGBA row length for the duration of this call.
    let row = unsafe { std::slice::from_raw_parts(pixels, row_length) };
    if thumbnail
        .add_row(width, height, y, (x_start, x_step), row)
        .is_err()
    {
        return 1;
    }
    0
}

fn decode_raster_preview(
    source: IconPixels,
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    let (width, height) = raster_target_size(
        source.width as u32,
        source.height as u32,
        requested_width,
        requested_height,
    )?;
    if (width, height) == (source.width as u32, source.height as u32) {
        return Ok(source);
    }
    icon_from_straight_rgba(
        width,
        height,
        downscale_straight_rgba(
            &source.pixels,
            source.width as u32,
            source.height as u32,
            width,
            height,
        )?,
    )
}

fn decode_gif_thumbnail(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    let source = decode_gif_first_frame(bytes)?;
    // Sized to cover the card before the shared downscale, which then hits it exactly.
    let (width, height) = thumbnail_target_size(
        source.width as u32,
        source.height as u32,
        requested_width,
        requested_height,
    )?;
    decode_raster_preview(source, width, height)
}

fn decode_gif_first_frame(bytes: &[u8]) -> Result<IconPixels, String> {
    let mut input = GifInput::new(bytes);
    let signature = input.take(6)?;
    if signature != GIF87A_SIGNATURE && signature != GIF89A_SIGNATURE {
        return Err("GIF signature is invalid".into());
    }
    let canvas_width = u32::from(input.u16()?);
    let canvas_height = u32::from(input.u16()?);
    validate_gif_thumbnail_source_size(canvas_width, canvas_height)?;
    let packed = input.byte()?;
    let has_global_color_map = packed & 0x80 != 0;
    let global_color_map_size = color_map_entries(packed)?;
    let _background_color = input.byte()?;
    let _pixel_aspect_ratio = input.byte()?;
    let global_color_map = has_global_color_map
        .then(|| read_gif_color_map(&mut input, global_color_map_size))
        .transpose()?;
    let mut transparency = None;

    loop {
        match input.byte()? {
            0x21 => match input.byte()? {
                0xf9 => {
                    if input.byte()? != 4 {
                        return Err("GIF graphic control extension has an invalid size".into());
                    }
                    let packed = input.byte()?;
                    input.take(2)?;
                    let transparent_index = input.byte()?;
                    if input.byte()? != 0 {
                        return Err("GIF graphic control extension is unterminated".into());
                    }
                    transparency = (packed & 1 != 0).then_some(transparent_index);
                }
                _ => skip_gif_sub_blocks(&mut input)?,
            },
            0x2c => {
                let left = u32::from(input.u16()?);
                let top = u32::from(input.u16()?);
                let width = u32::from(input.u16()?);
                let height = u32::from(input.u16()?);
                let packed = input.byte()?;
                if width == 0
                    || height == 0
                    || left
                        .checked_add(width)
                        .is_none_or(|right| right > canvas_width)
                    || top
                        .checked_add(height)
                        .is_none_or(|bottom| bottom > canvas_height)
                {
                    return Err("GIF image descriptor exceeds its canvas".into());
                }
                let local_color_map = (packed & 0x80 != 0)
                    .then(|| read_gif_color_map(&mut input, color_map_entries(packed)?))
                    .transpose()?;
                let color_map = local_color_map
                    .as_ref()
                    .or(global_color_map.as_ref())
                    .ok_or("GIF image has no color map")?;
                let minimum_code_size = input.byte()?;
                let indices = decode_gif_lzw(
                    &mut input,
                    minimum_code_size,
                    gif_pixel_count(width, height)?,
                )?;
                let mut pixels = allocate_zeroed(rgba_byte_len(canvas_width, canvas_height)?)?;
                let image_width =
                    usize::try_from(width).map_err(|_| "GIF image width overflows")?;
                for (position, index) in indices.into_iter().enumerate() {
                    let source_x = u32::try_from(position % image_width)
                        .map_err(|_| "GIF image column overflows")?;
                    let source_row = u32::try_from(position / image_width)
                        .map_err(|_| "GIF image row overflows")?;
                    let target_row = if packed & 0x40 != 0 {
                        gif_interlaced_row(source_row, height)?
                    } else {
                        source_row
                    };
                    let destination = gif_pixel_offset(
                        canvas_width,
                        left.checked_add(source_x)
                            .ok_or("GIF image column offset overflows")?,
                        top.checked_add(target_row)
                            .ok_or("GIF image row offset overflows")?,
                    )?;
                    let color = color_map
                        .get(usize::from(index))
                        .ok_or("GIF pixel references a missing color map entry")?;
                    if transparency != Some(index) {
                        pixels[destination..destination + 3].copy_from_slice(color);
                        pixels[destination + 3] = 255;
                    }
                }
                return icon_from_straight_rgba(canvas_width, canvas_height, pixels);
            }
            0x3b => return Err("GIF contains no image frame".into()),
            _ => return Err("GIF block introducer is invalid".into()),
        }
    }
}

fn color_map_entries(packed: u8) -> Result<usize, String> {
    let entries = 1_usize
        .checked_shl(u32::from((packed & 7) + 1))
        .ok_or("GIF color map size overflows")?;
    (entries <= GIF_MAX_COLOR_MAP_ENTRIES)
        .then_some(entries)
        .ok_or_else(|| "GIF color map exceeds the decoder limit".into())
}

fn read_gif_color_map(input: &mut GifInput<'_>, entries: usize) -> Result<Vec<[u8; 3]>, String> {
    let byte_len = entries
        .checked_mul(3)
        .ok_or("GIF color map byte length overflows")?;
    let bytes = input.take(byte_len)?;
    let mut color_map = Vec::new();
    color_map
        .try_reserve_exact(entries)
        .map_err(|_| "cannot allocate GIF color map")?;
    for color in bytes.as_chunks::<3>().0 {
        color_map.push([color[0], color[1], color[2]]);
    }
    Ok(color_map)
}

fn skip_gif_sub_blocks(input: &mut GifInput<'_>) -> Result<(), String> {
    loop {
        let length = usize::from(input.byte()?);
        if length == 0 {
            return Ok(());
        }
        input.take(length)?;
    }
}

fn decode_gif_lzw(
    input: &mut GifInput<'_>,
    minimum_code_size: u8,
    output_length: usize,
) -> Result<Vec<u8>, String> {
    if !(2..=8).contains(&minimum_code_size) {
        return Err("GIF LZW minimum code size is invalid".into());
    }
    let clear_code = 1_u16 << minimum_code_size;
    let end_code = clear_code + 1;
    let mut prefixes = [0_u16; GIF_MAX_LZW_CODE as usize + 1];
    let mut suffixes = [0_u8; GIF_MAX_LZW_CODE as usize + 1];
    let mut stack = [0_u8; GIF_MAX_LZW_CODE as usize + 1];
    let mut reader = GifLzwReader::new(input);
    let mut output = Vec::new();
    output
        .try_reserve_exact(output_length)
        .map_err(|_| "cannot allocate GIF index buffer")?;
    let mut code_size = minimum_code_size + 1;
    let mut next_code = end_code + 1;
    let mut previous = None;
    let mut first = 0;
    let mut saw_clear = false;

    loop {
        let code = reader.code(code_size)?;
        if code == clear_code {
            code_size = minimum_code_size + 1;
            next_code = end_code + 1;
            previous = None;
            saw_clear = true;
            continue;
        }
        if code == end_code {
            reader.finish()?;
            return (output.len() == output_length)
                .then_some(output)
                .ok_or_else(|| "GIF LZW output is truncated".into());
        }
        if !saw_clear {
            return Err("GIF LZW stream is missing its clear code".into());
        }
        if code > next_code || (code == next_code && previous.is_none()) || code > GIF_MAX_LZW_CODE
        {
            return Err("GIF LZW code is invalid".into());
        }
        let input_code = code;
        let mut code = code;
        let mut stack_length = 0;
        if code == next_code {
            stack[stack_length] = first;
            stack_length += 1;
            code = previous.ok_or("GIF LZW code has no prefix")?;
        }
        while code >= clear_code {
            if code >= next_code || stack_length == stack.len() {
                return Err("GIF LZW dictionary is invalid".into());
            }
            stack[stack_length] = suffixes[usize::from(code)];
            stack_length += 1;
            code = prefixes[usize::from(code)];
        }
        if code >= clear_code {
            return Err("GIF LZW literal is invalid".into());
        }
        first = u8::try_from(code).map_err(|_| "GIF LZW literal overflows")?;
        if stack_length == stack.len() {
            return Err("GIF LZW stack exceeds the decoder limit".into());
        }
        stack[stack_length] = first;
        stack_length += 1;
        if output
            .len()
            .checked_add(stack_length)
            .is_none_or(|length| length > output_length)
        {
            return Err("GIF LZW output exceeds the image bounds".into());
        }
        output.extend(stack[..stack_length].iter().rev());
        if let Some(previous) = previous
            && next_code <= GIF_MAX_LZW_CODE
        {
            prefixes[usize::from(next_code)] = previous;
            suffixes[usize::from(next_code)] = first;
            next_code += 1;
            if next_code == (1_u16 << code_size) && code_size < 12 {
                code_size += 1;
            }
        }
        previous = Some(input_code);
    }
}

fn gif_pixel_count(width: u32, height: u32) -> Result<usize, String> {
    usize::try_from(
        u64::from(width)
            .checked_mul(u64::from(height))
            .ok_or("GIF image dimensions overflow")?,
    )
    .map_err(|_| "GIF image dimensions exceed memory size".into())
}

fn gif_interlaced_row(row: u32, height: u32) -> Result<u32, String> {
    let mut remaining = row;
    for (start, stride) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
        let rows = if height > start {
            (height - start).div_ceil(stride)
        } else {
            0
        };
        if remaining < rows {
            return Ok(start + remaining * stride);
        }
        remaining -= rows;
    }
    Err("GIF interlace row exceeds image bounds".into())
}

fn gif_pixel_offset(canvas_width: u32, x: u32, y: u32) -> Result<usize, String> {
    usize::try_from(
        (u64::from(y)
            .checked_mul(u64::from(canvas_width))
            .and_then(|offset| offset.checked_add(u64::from(x)))
            .ok_or("GIF pixel offset overflows")?)
        .checked_mul(4)
        .ok_or("GIF pixel byte offset overflows")?,
    )
    .map_err(|_| "GIF pixel byte offset exceeds memory size".into())
}

struct GifInput<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> GifInput<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn byte(&mut self) -> Result<u8, String> {
        let byte = *self
            .bytes
            .get(self.position)
            .ok_or("GIF input is truncated")?;
        self.position += 1;
        Ok(byte)
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from(self.byte()?) | (u16::from(self.byte()?) << 8))
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        let end = self
            .position
            .checked_add(length)
            .ok_or("GIF input offset overflows")?;
        let bytes = self
            .bytes
            .get(self.position..end)
            .ok_or("GIF input is truncated")?;
        self.position = end;
        Ok(bytes)
    }
}

struct GifLzwReader<'a, 'b> {
    input: &'a mut GifInput<'b>,
    block_remaining: usize,
    bits: u32,
    bit_count: u8,
}

impl<'a, 'b> GifLzwReader<'a, 'b> {
    fn new(input: &'a mut GifInput<'b>) -> Self {
        Self {
            input,
            block_remaining: 0,
            bits: 0,
            bit_count: 0,
        }
    }

    fn code(&mut self, width: u8) -> Result<u16, String> {
        while self.bit_count < width {
            self.bits |= u32::from(self.data_byte()?) << self.bit_count;
            self.bit_count += 8;
        }
        let mask = (1_u32 << width) - 1;
        let code = (self.bits & mask) as u16;
        self.bits >>= width;
        self.bit_count -= width;
        Ok(code)
    }

    fn data_byte(&mut self) -> Result<u8, String> {
        if self.block_remaining == 0 {
            self.block_remaining = usize::from(self.input.byte()?);
            if self.block_remaining == 0 {
                return Err("GIF LZW data is truncated".into());
            }
        }
        self.block_remaining -= 1;
        self.input.byte()
    }

    fn finish(&mut self) -> Result<(), String> {
        if self.block_remaining > 0 {
            self.input.take(self.block_remaining)?;
            self.block_remaining = 0;
        }
        skip_gif_sub_blocks(self.input)
    }
}

struct TurboJpeg(*mut c_void);

impl Drop for TurboJpeg {
    fn drop(&mut self) {
        // SAFETY: A non-null handle is exclusively owned by this wrapper.
        if !self.0.is_null() {
            unsafe { tj_destroy(self.0) };
        }
    }
}

fn decode_jpeg_preview(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    decode_jpeg(
        bytes,
        requested_width,
        requested_height,
        validate_source_size,
        raster_target_size,
        true,
    )
}

fn decode_jpeg_thumbnail(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    decode_jpeg(
        bytes,
        requested_width,
        requested_height,
        validate_wallpaper_thumbnail_source_size,
        thumbnail_target_size,
        true,
    )
}

fn decode_jpeg(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
    validate_source: fn(u32, u32) -> Result<(), String>,
    target_size: TargetSize,
    // Whether to finish at the exact target. An icon needs its exact size for layout; a
    // background is framed from whatever it gets.
    resample: bool,
) -> Result<IconPixels, String> {
    // SAFETY: TurboJPEG creates an opaque decompressor handle owned by this function.
    let decoder = TurboJpeg(unsafe { tj_init_decompress() });
    if decoder.0.is_null() {
        return Err("libjpeg could not create a decoder".into());
    }
    let mut width = 0;
    let mut height = 0;
    let mut subsampling = 0;
    // SAFETY: The decoder is live and `bytes` remains readable for this synchronous call.
    if unsafe {
        tj_decompress_header2(
            decoder.0,
            bytes.as_ptr(),
            u64::try_from(bytes.len()).map_err(|_| "JPEG input is too large")?,
            &raw mut width,
            &raw mut height,
            &raw mut subsampling,
        )
    } != 0
    {
        return Err("libjpeg could not read the image header".into());
    }
    let (width, height) = (
        u32::try_from(width).map_err(|_| "JPEG image width is invalid")?,
        u32::try_from(height).map_err(|_| "JPEG image height is invalid")?,
    );
    validate_source(width, height)?;
    let (target_width, target_height) =
        target_size(width, height, requested_width, requested_height)?;
    let (decode_width, decode_height) =
        jpeg_decode_size(width, height, target_width, target_height)?;
    let mut pixels = allocate_zeroed(rgba_byte_len(decode_width, decode_height)?)?;
    let pitch = decode_width
        .checked_mul(4)
        .ok_or("JPEG row length overflows")?;
    // SAFETY: `pixels` has exactly `height` rows of `pitch` RGBA bytes and the validated decoder handle is live.
    if unsafe {
        tj_decompress2(
            decoder.0,
            bytes.as_ptr(),
            u64::try_from(bytes.len()).map_err(|_| "JPEG input is too large")?,
            pixels.as_mut_ptr(),
            c_int::try_from(decode_width).map_err(|_| "JPEG image width overflows")?,
            c_int::try_from(pitch).map_err(|_| "JPEG row length overflows")?,
            c_int::try_from(decode_height).map_err(|_| "JPEG image height overflows")?,
            TJPF_RGBA,
            0,
        )
    } != 0
    {
        return Err("libjpeg could not decode image".into());
    }
    let decoded = icon_from_straight_rgba(decode_width, decode_height, pixels)?;
    if resample {
        return decode_raster_preview(decoded, target_width, target_height);
    }
    Ok(decoded)
}

/// Decodes a JPEG to the nearest size libjpeg reaches at or above the request, and stops there.
fn decode_jpeg_unresampled(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    decode_jpeg(
        bytes,
        requested_width,
        requested_height,
        validate_wallpaper_thumbnail_source_size,
        thumbnail_target_size,
        false,
    )
}

fn jpeg_decode_size(
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
) -> Result<(u32, u32), String> {
    let mut count = 0;
    // SAFETY: TurboJPEG owns the immutable scaling-factor array for the process lifetime.
    let factors = unsafe { tj_get_scaling_factors(&raw mut count) };
    let count = usize::try_from(count).map_err(|_| "JPEG scaling factor count is invalid")?;
    if factors.is_null() || count == 0 {
        return Err("libjpeg has no scaling factors".into());
    }
    // SAFETY: TurboJPEG returned `count` contiguous scaling factors as documented.
    let factors = unsafe { std::slice::from_raw_parts(factors, count) };
    // Only the sizes one wallpaper texture holds. A target near the cap can sit just past one
    // eighth of its source and short of the next, and the next can be the whole file: a
    // 9000-pixel photograph asked to cover an 8K output reaches 8100 columns only at full size.
    let reachable = factors
        .iter()
        .filter_map(|factor| {
            let numerator = u32::try_from(factor.numerator).ok()?;
            let denominator = u32::try_from(factor.denominator).ok()?;
            (numerator > 0 && denominator > 0).then_some((numerator, denominator))
        })
        .filter_map(|(numerator, denominator)| {
            let width = source_width.checked_mul(numerator)?.div_ceil(denominator);
            let height = source_height.checked_mul(numerator)?.div_ceil(denominator);
            within_wallpaper_cap(width, height).then_some((width, height))
        });
    let area = |&(width, height): &(u32, u32)| u64::from(width) * u64::from(height);
    // The smallest that covers the target; failing that, the largest the cap allows, a step
    // short of the target, which whoever frames it scales up the rest of the way.
    reachable
        .clone()
        .filter(|&(width, height)| width >= target_width && height >= target_height)
        .min_by_key(area)
        .or_else(|| reachable.max_by_key(area))
        .ok_or_else(|| "libjpeg has no usable scaling factor".into())
}

fn decode_webp_preview(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    decode_webp(
        bytes,
        requested_width,
        requested_height,
        validate_source_size,
        raster_target_size,
    )
}

fn decode_webp_thumbnail(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    decode_webp(
        bytes,
        requested_width,
        requested_height,
        validate_wallpaper_thumbnail_source_size,
        thumbnail_target_size,
    )
}

fn decode_webp(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
    validate_source: fn(u32, u32) -> Result<(), String>,
    target_size: TargetSize,
) -> Result<IconPixels, String> {
    let mut width = 0;
    let mut height = 0;
    // SAFETY: `bytes` remains readable for this synchronous header inspection.
    if unsafe { webp_get_info(bytes.as_ptr(), bytes.len(), &raw mut width, &raw mut height) } == 0 {
        return Err("libwebp could not read the image header".into());
    }
    let (width, height) = (
        u32::try_from(width).map_err(|_| "WebP image width is invalid")?,
        u32::try_from(height).map_err(|_| "WebP image height is invalid")?,
    );
    validate_source(width, height)?;
    let (width, height) = target_size(width, height, requested_width, requested_height)?;
    let mut pixels = allocate_zeroed(rgba_byte_len(width, height)?)?;
    let stride = width.checked_mul(4).ok_or("WebP row length overflows")?;
    // SAFETY: Zeroed C fields are valid before the versioned initializer fills this ABI struct.
    let mut config: WebPDecoderConfig = unsafe { std::mem::zeroed() };
    // SAFETY: `config` is writable and the ABI version matches the installed decoder headers.
    if unsafe { webp_init_decoder_config(&raw mut config, WEBP_DECODER_ABI_VERSION) } == 0 {
        return Err("libwebp decoder ABI is incompatible".into());
    }
    config.output.colorspace = WEBP_MODE_RGBA;
    config.output.width = c_int::try_from(width).map_err(|_| "WebP image width overflows")?;
    config.output.height = c_int::try_from(height).map_err(|_| "WebP image height overflows")?;
    config.output.is_external_memory = 1;
    config.output.data = WebPBufferData {
        rgba: WebPRgbaBuffer {
            rgba: pixels.as_mut_ptr(),
            stride: c_int::try_from(stride).map_err(|_| "WebP row length overflows")?,
            size: pixels.len(),
        },
    };
    config.options.use_scaling = 1;
    config.options.scaled_width = config.output.width;
    config.options.scaled_height = config.output.height;
    // SAFETY: `pixels` supplies the validated RGBA output capacity and `bytes` remains readable.
    if unsafe { webp_decode(bytes.as_ptr(), bytes.len(), &raw mut config) } != WEBP_STATUS_OK {
        return Err("libwebp could not decode image".into());
    }
    icon_from_straight_rgba(width, height, pixels)
}

/// How a decoder sizes its output against a requested box: source, then requested, both as
/// width and height. Previews fit inside the box; wallpaper thumbnails cover it.
type TargetSize = fn(u32, u32, u32, u32) -> Result<(u32, u32), String>;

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

/// The smallest size that fills the requested box while keeping the source's aspect ratio.
fn cover_size(
    source_width: u32,
    source_height: u32,
    minimum_width: u32,
    minimum_height: u32,
) -> Result<(u32, u32), String> {
    if source_width == 0 || source_height == 0 || minimum_width == 0 || minimum_height == 0 {
        return Err("icon dimensions must be positive".into());
    }
    // The opposite choice from `contain_size`: whichever side needs the larger scale to reach
    // its minimum is the one pinned, and the other side grows past its own.
    let width_bound = u64::from(minimum_width) * u64::from(source_height)
        >= u64::from(minimum_height) * u64::from(source_width);
    let (width, height) = if width_bound {
        let height =
            (u64::from(source_height) * u64::from(minimum_width)).div_ceil(u64::from(source_width));
        (
            minimum_width,
            u32::try_from(height.max(1)).map_err(|_| "icon height overflows")?,
        )
    } else {
        let width = (u64::from(source_width) * u64::from(minimum_height))
            .div_ceil(u64::from(source_height));
        (
            u32::try_from(width.max(1)).map_err(|_| "icon width overflows")?,
            minimum_height,
        )
    };
    Ok((width, height))
}

/// Wallpaper thumbnails scale to *cover* their card, never to fit inside it.
///
/// The renderer places these with a cover crop. A thumbnail decoded to fit inside the card —
/// which is what every other preview wants — arrives smaller than the card in one direction and
/// is scaled back up at draw time, which is how a portrait wallpaper turned into a blur. Capped
/// at the source's own size, because upscaling in the decode buys no sharpness either, and
/// fitted to one wallpaper texture, because every reader allocates what this answers and a
/// panorama covering a narrow box is otherwise bounded by nothing but its file.
fn thumbnail_target_size(
    source_width: u32,
    source_height: u32,
    requested_width: u32,
    requested_height: u32,
) -> Result<(u32, u32), String> {
    let (width, height) = cover_size(
        source_width,
        source_height,
        requested_width,
        requested_height,
    )?;
    fit_wallpaper_cap(width.min(source_width), height.min(source_height))
}

pub(super) fn validate_source_size(width: u32, height: u32) -> Result<(), String> {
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

fn validate_wallpaper_thumbnail_source_size(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("wallpaper dimensions must be positive".into());
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or("wallpaper thumbnail dimensions overflow")?;
    if pixels > MAX_WALLPAPER_THUMBNAIL_SOURCE_PIXELS {
        return Err("wallpaper thumbnail exceeds the source work limit".into());
    }
    Ok(())
}

fn validate_png_thumbnail_source_size(width: u32, height: u32) -> Result<(), String> {
    validate_wallpaper_thumbnail_source_size(width, height)?;
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or("PNG thumbnail dimensions overflow")?;
    if pixels > MAX_WALLPAPER_THUMBNAIL_SOURCE_PIXELS {
        return Err("PNG thumbnail exceeds the streaming work limit".into());
    }
    Ok(())
}

fn validate_gif_thumbnail_source_size(width: u32, height: u32) -> Result<(), String> {
    validate_wallpaper_thumbnail_source_size(width, height)?;
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or("GIF thumbnail dimensions overflow")?;
    if pixels > MAX_GIF_THUMBNAIL_SOURCE_PIXELS {
        return Err("GIF thumbnail exceeds the decoding work limit".into());
    }
    Ok(())
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && bytes.starts_with(b"RIFF") && bytes[8..].starts_with(b"WEBP")
}

fn is_gif(bytes: &[u8]) -> bool {
    bytes.starts_with(&GIF87A_SIGNATURE) || bytes.starts_with(&GIF89A_SIGNATURE)
}

fn rgba_byte_len(width: u32, height: u32) -> Result<usize, String> {
    usize::try_from(width)
        .map_err(|_| "icon width overflows memory size")?
        .checked_mul(usize::try_from(height).map_err(|_| "icon height overflows memory size")?)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("icon byte length overflows".into())
}

pub(super) fn allocate_zeroed(length: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| "cannot allocate icon pixel buffer")?;
    bytes.resize(length, 0);
    Ok(bytes)
}

pub(super) fn icon_from_straight_rgba(
    width: u32,
    height: u32,
    pixels: Vec<u8>,
) -> Result<IconPixels, String> {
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
    // SAFETY: `handle` is an owned GObject returned by librsvg above, released exactly once.
    let handle = scopeguard(handle);
    let surface = ImageSurface::new(CAIRO_FORMAT_ARGB32, width_i32, height_i32)?;
    let context = Context::new(&surface)?;
    let viewport = RsvgRectangle {
        x: 0.0,
        y: 0.0,
        width: f64::from(width),
        height: f64::from(height),
    };
    // SAFETY: The handle, context, and viewport remain valid for the synchronous render call.
    let rendered = unsafe {
        rsvg_handle_render_document(
            handle.raw,
            context.as_raw().cast(),
            &raw const viewport,
            std::ptr::null_mut(),
        )
    } != 0;
    // Asked after drawing: Cairo reports a failed render by entering an error state rather than
    // by saying so, and either object can be the one that entered it.
    if !rendered || !context.is_ok() || !surface.is_ok() {
        return Err("librsvg could not render icon image".into());
    }
    copy_cairo_argb32(&surface, width, height)
}

/// An owned librsvg handle, released when it goes out of scope.
///
/// The one resource in this render that is not Cairo's, and the reason the cleanup here used to
/// be a ladder: every early return had to remember it on top of whatever else was open.
struct RsvgHandle {
    raw: *mut c_void,
}

/// # Safety
/// `raw` must be a non-null handle librsvg has transferred ownership of.
fn scopeguard(raw: *mut c_void) -> RsvgHandle {
    RsvgHandle { raw }
}

impl Drop for RsvgHandle {
    fn drop(&mut self) {
        // SAFETY: this value is the sole owner of the handle, released exactly once.
        unsafe { g_object_unref(self.raw) };
    }
}

fn svg_target_size(requested_width: u32, requested_height: u32) -> (u32, u32) {
    (requested_width, requested_height)
}

fn copy_cairo_argb32(
    surface: &ImageSurface,
    width: u32,
    height: u32,
) -> Result<IconPixels, String> {
    let height_i32 = i32::try_from(height).map_err(|_| "icon height overflows")?;
    let (source, stride) = surface.rows(height_i32)?;
    let row_bytes = usize::try_from(width)
        .map_err(|_| "icon width overflows memory size")?
        .checked_mul(4)
        .ok_or("icon row length overflows")?;
    if stride < row_bytes {
        return Err("Cairo icon row stride is invalid".into());
    }
    let mut pixels = allocate_zeroed(rgba_byte_len(width, height)?)?;
    for (source_row, target_row) in source
        .chunks_exact(stride)
        .zip(pixels.chunks_exact_mut(row_bytes))
    {
        for (source_pixel, target_pixel) in source_row[..row_bytes]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(target_row.as_chunks_mut::<4>().0.iter_mut())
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

/// Fits straight RGBA pixels inside a square of `max_edge`, keeping their proportions.
///
/// Returns them unchanged when they already fit. Exists because an image that arrives from
/// somewhere other than an icon file — a notification's attached avatar — still has to be bounded
/// before it is retained, and the sender chose its size, not this shell.
pub fn fit_rgba(width: u32, height: u32, rgba: Vec<u8>, max_edge: u32) -> Option<IconPixels> {
    if width == 0 || height == 0 || max_edge == 0 {
        return None;
    }
    if rgba.len() != rgba_byte_len(width, height).ok()? {
        return None;
    }
    let (width, height, rgba) = if width <= max_edge && height <= max_edge {
        (width, height, rgba)
    } else {
        // The longer edge lands on the budget and the shorter one follows, so a wide avatar is
        // not squared into something its sender never drew.
        let scale = f64::from(max_edge) / f64::from(width.max(height));
        let target_width = ((f64::from(width) * scale).round() as u32).clamp(1, max_edge);
        let target_height = ((f64::from(height) * scale).round() as u32).clamp(1, max_edge);
        let scaled =
            downscale_straight_rgba(&rgba, width, height, target_width, target_height).ok()?;
        (target_width, target_height, scaled)
    };
    Some(IconPixels {
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
        pixels: rgba,
    })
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
    #[test]
    fn icon_pixel_copy_rejects_rows_outside_its_cairo_surface() {
        let surface = super::ImageSurface::new(super::CAIRO_FORMAT_ARGB32, 2, 2).unwrap();
        assert!(super::copy_cairo_argb32(&surface, 2, 2).is_ok());
        assert!(super::copy_cairo_argb32(&surface, 2, 3).is_err());
    }
    use super::*;
    use std::fs::File;

    struct InputDirectory(PathBuf);

    impl InputDirectory {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("rhyven-icon-input-{label}-{}", std::process::id()));
            fs::create_dir(&path).expect("isolated input directory");
            Self(path)
        }
    }

    impl Drop for InputDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn bounded_input_rejects_leaf_symlink_replacement() {
        let root = InputDirectory::new("leaf");
        let path = root.0.join("icon");
        let target = root.0.join("target");
        fs::write(&path, b"admitted").unwrap();
        fs::write(&target, b"replacement").unwrap();
        assert!(regular_icon_file(&path));
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        for limit in [InputLimit::Icon, InputLimit::Wallpaper] {
            assert!(read_bounded(&path, limit).is_err(), "{limit:?}");
        }
    }

    #[test]
    fn bounded_input_rejects_ancestor_symlink_replacement() {
        let root = InputDirectory::new("ancestor");
        let directory = root.0.join("icons");
        let moved = root.0.join("moved");
        fs::create_dir(&directory).unwrap();
        let path = directory.join("icon");
        fs::write(&path, b"admitted").unwrap();
        assert!(regular_icon_file(&path));
        fs::rename(&directory, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &directory).unwrap();
        for limit in [InputLimit::Icon, InputLimit::Wallpaper] {
            assert!(read_bounded(&path, limit).is_err(), "{limit:?}");
        }
    }

    #[test]
    fn bounded_input_reads_regular_files_and_enforces_size() {
        let root = InputDirectory::new("regular");
        let path = root.0.join("icon");
        let limit = InputLimit::Icon.bytes();
        fs::write(&path, b"image bytes").unwrap();
        assert_eq!(
            read_bounded(&path, InputLimit::Icon).unwrap(),
            b"image bytes"
        );
        let file = File::create(&path).unwrap();
        file.set_len(limit).unwrap();
        assert_eq!(
            read_bounded(&path, InputLimit::Icon).unwrap().len() as u64,
            limit
        );
        file.set_len(limit + 1).unwrap();
        assert_eq!(
            read_bounded(&path, InputLimit::Icon).unwrap_err(),
            "icon file exceeds the 8 MiB limit"
        );
        assert!(read_bounded(&root.0, InputLimit::Icon).is_err());
    }

    /// The buffer is the file's own length whichever limit admitted it: a 64 MiB ceiling must
    /// not make every wallpaper cost 64 MiB.
    #[test]
    fn a_bounded_read_reserves_the_file_and_not_its_limit() {
        let root = InputDirectory::new("reservation");
        let path = root.0.join("image");
        fs::write(&path, b"image bytes").unwrap();
        for limit in [InputLimit::Icon, InputLimit::Wallpaper] {
            let bytes = read_bounded(&path, limit).unwrap();
            assert_eq!(bytes, b"image bytes", "{limit:?}");
            // The property, not the allocator's arithmetic: how `read_to_end` grows a buffer is
            // std's to change, so this allows it slack over the file and none toward the limit.
            let capacity = bytes.capacity() as u64;
            assert!(
                capacity <= bytes.len().max(64) as u64 * 2,
                "{limit:?} reserved {capacity} bytes for an {}-byte file",
                bytes.len()
            );
            assert!(capacity < limit.bytes(), "{limit:?}");
        }
    }

    /// Sparse, so the file is past the limit without a byte of it written. The message is the
    /// descriptor check's own, which refuses before any buffer is reserved or byte read.
    #[test]
    fn a_wallpaper_past_its_own_file_limit_is_refused_before_it_is_read() {
        let root = InputDirectory::new("wallpaper-limit");
        let path = root.0.join("photograph.png");
        File::create(&path)
            .unwrap()
            .set_len(InputLimit::Wallpaper.bytes() + 1)
            .unwrap();
        let refused = "wallpaper file exceeds the 64 MiB limit";

        assert_eq!(
            read_bounded(&path, InputLimit::Wallpaper).unwrap_err(),
            refused
        );
        assert_eq!(decode_wallpaper(&path, 16, 9).unwrap_err(), refused);
        assert_eq!(
            decode_wallpaper_thumbnail(&path, 16, 9).unwrap_err(),
            refused
        );
    }

    /// The same picture a wallpaper may be is still too large to be an icon: the wallpaper
    /// limit is the wallpaper's alone, and theme lookup still passes such a file over.
    #[test]
    fn an_icon_past_its_file_limit_is_still_refused() {
        let root = InputDirectory::new("icon-past-limit");
        let path = root.0.join("photograph.png");
        write_padded_png(&path, &varied_png(3, 2, false, 4).0, 9);
        let refused = "icon file exceeds the 8 MiB limit";

        assert_eq!(decode(&path, 3, 2).unwrap_err(), refused);
        assert_eq!(decode_local_image(&path, 3, 2).unwrap_err(), refused);
        assert!(!regular_icon_file(&path));
        assert!(decode_wallpaper(&path, 3, 2).is_ok());
    }

    #[test]
    fn bounded_input_fifo_replacement_opens_without_a_writer_and_is_rejected() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::FileTypeExt;
        unsafe extern "C" {
            fn mkfifo(path: *const c_char, mode: std::ffi::c_uint) -> c_int;
        }
        let root = InputDirectory::new("fifo");
        let path = root.0.join("icon");
        fs::write(&path, b"admitted").unwrap();
        assert!(regular_icon_file(&path));
        fs::remove_file(&path).unwrap();
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is NUL-terminated and lives through this call; mode is a valid mode_t.
        assert_eq!(unsafe { mkfifo(name.as_ptr(), 0o600) }, 0);
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            // Exercise the actual open even though a pathname precheck could reject this FIFO.
            let file = super::super::super::secure_dir::open_read_no_symlinks(&path).unwrap();
            assert!(file.metadata().unwrap().file_type().is_fifo());
            let result = read_bounded(&path, InputLimit::Icon);
            sender.send(result).unwrap();
        });
        let result = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("opening a substituted FIFO must not wait for a writer");
        worker.join().unwrap();
        assert!(result.unwrap_err().contains("not regular"));
    }

    /// The first bytes a real encoder wrote for a 37 by 19 image.
    const PNG_HEAD: [u8; 48] = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 37, 0, 0, 0, 19, 1,
        3, 0, 0, 0, 45, 115, 86, 240, 0, 0, 0, 32, 99, 72, 82, 77, 0, 0, 122, 38, 0, 0, 128,
    ];
    /// The first bytes a real encoder wrote for a 37 by 19 image. Longer than the others
    /// because a JPEG's size sits behind however many segments the encoder chose to write
    /// first — here, a JFIF header and two quantisation tables.
    const JPEG_HEAD: [u8; 180] = [
        255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 255, 219, 0, 67,
        0, 3, 2, 2, 2, 2, 2, 3, 2, 2, 2, 3, 3, 3, 3, 4, 6, 4, 4, 4, 4, 4, 8, 6, 6, 5, 6, 9, 8, 10,
        10, 9, 8, 9, 9, 10, 12, 15, 12, 10, 11, 14, 11, 9, 9, 13, 17, 13, 14, 15, 16, 16, 17, 16,
        10, 12, 18, 19, 18, 16, 19, 15, 16, 16, 16, 255, 219, 0, 67, 1, 3, 3, 3, 4, 3, 4, 8, 4, 4,
        8, 16, 11, 9, 11, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16,
        16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16,
        16, 16, 16, 16, 16, 16, 16, 16, 16, 255, 192, 0, 17, 8, 0, 19, 0, 37, 3, 1, 17, 0, 2, 17,
        1, 3, 17, 1, 255, 196, 0,
    ];
    /// The first bytes a real encoder wrote for a 37 by 19 image.
    const BMP_HEAD: [u8; 48] = [
        66, 77, 218, 8, 0, 0, 0, 0, 0, 0, 138, 0, 0, 0, 124, 0, 0, 0, 37, 0, 0, 0, 19, 0, 0, 0, 1,
        0, 24, 0, 0, 0, 0, 0, 80, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    /// The first bytes a real encoder wrote for a 37 by 19 image.
    const GIF_HEAD: [u8; 48] = [
        71, 73, 70, 56, 57, 97, 37, 0, 19, 0, 240, 0, 0, 255, 0, 0, 0, 0, 0, 33, 249, 4, 0, 0, 0,
        0, 0, 44, 0, 0, 0, 0, 37, 0, 19, 0, 0, 2, 24, 132, 143, 169, 203, 237, 15, 163, 156, 180,
    ];
    /// The first bytes a real encoder wrote for a 37 by 19 image.
    const WEBP_LOSSY_HEAD: [u8; 48] = [
        82, 73, 70, 70, 78, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 32, 66, 0, 0, 0, 80, 3, 0, 157, 1,
        42, 37, 0, 19, 0, 62, 145, 70, 158, 75, 37, 163, 162, 161, 165, 104, 0, 176, 18, 9, 103, 0,
        206,
    ];
    /// The first bytes a real encoder wrote for a 37 by 19 image.
    const WEBP_LOSSLESS_HEAD: [u8; 36] = [
        82, 73, 70, 70, 28, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 76, 15, 0, 0, 0, 47, 36, 128, 4,
        0, 7, 16, 253, 143, 254, 7, 34, 162, 255, 1, 0,
    ];

    /// Every raster format this shell reads, sized so no field could be mistaken for another:
    /// 37 by 19 is prime in both axes, asymmetric, and small enough that reading the wrong
    /// offset would show up as a number nothing in the file is.
    ///
    /// Real encoder output rather than bytes assembled here, because a header this hand-wrote
    /// would only prove the probe agrees with whoever wrote the test.
    #[test]
    fn a_header_reports_the_size_its_file_actually_is() {
        for (name, head) in [
            ("png", PNG_HEAD.as_slice()),
            ("jpeg", JPEG_HEAD.as_slice()),
            ("bmp", BMP_HEAD.as_slice()),
            ("gif", GIF_HEAD.as_slice()),
            ("webp lossy", WEBP_LOSSY_HEAD.as_slice()),
            ("webp lossless", WEBP_LOSSLESS_HEAD.as_slice()),
        ] {
            assert_eq!(
                probe_dimensions(head),
                Some((37, 19)),
                "{name} was not read at its own size"
            );
        }
    }

    #[test]
    fn a_vector_background_is_drawn_at_the_size_it_is_asked_for() {
        // The picker accepts `.svg`, and choosing one used to be refused: vectors fall through
        // to the shared reader, which validates against the icon limit of 512 while a background
        // asks for five times it. Nothing was drawn and nothing said why.
        //
        // A vector has no size of its own, so unlike every other format there is no natural one
        // to fall back to — it draws at whichever it is given.
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 9"><rect width="16" height="9" fill="navy"/></svg>"#;
        let root = InputDirectory::new("vector-background");
        let path = root.0.join("wallpaper.svg");
        fs::write(&path, svg).expect("writable");

        let pixels = decode_wallpaper(&path, 2560, 1440).expect("a vector background decodes");

        assert_eq!((pixels.width, pixels.height), (2560, 1440));
    }

    #[test]
    fn a_reader_that_cannot_scale_is_asked_for_the_only_size_it_has() {
        // PNG inflates whole; it reaches exactly one size, the file's own. Asking it for
        // anything smaller ran a gamma-correct box filter over every pixel it produced, which is
        // the 2700ms this test exists to keep out. The JPEG rule above missed this because JPEG
        // can scale and PNG cannot, and the two were fixed as one thing.
        let root = InputDirectory::new("unscaled-png");
        let source = root.0.join("wallpaper.png");
        let (png, expected) = varied_png(96, 54, false, 4);
        fs::write(&source, png).expect("writable");
        let (width, height) = (96, 54);

        let pixels = decode_wallpaper(&source, width / 2, height / 2).expect("decodes");

        assert_eq!(
            (pixels.width as u32, pixels.height as u32),
            (width, height),
            "a half-size request came back resampled rather than at the file's own size"
        );
        assert_eq!(
            pixels.pixels, expected,
            "the file's own pixels, copied through"
        );
    }

    #[test]
    #[ignore = "timing corpus: set RHYVEN_TIMING_IMAGE to a large JPEG; cargo test -- --ignored"]
    fn a_wallpaper_takes_the_size_its_reader_reaches_rather_than_an_exact_one() {
        // A JPEG scales while it decompresses, and only at the fractions libjpeg knows.
        // Demanding an exact size means it gets close and a gamma-correct box filter finishes
        // over every pixel it produced — 2290ms for a 6600x3600 photograph against 56 for the
        // three-quarter size that reader reaches on its own.
        //
        // What comes back is therefore at or above the request, never below it: `cover` frames
        // whatever arrives, but it cannot invent pixels that are not there.
        //
        // Opt-in rather than a silent pass: without the image there is nothing to assert.
        let corpus = std::path::PathBuf::from(
            std::env::var("RHYVEN_TIMING_IMAGE")
                .expect("RHYVEN_TIMING_IMAGE names the photograph this measures"),
        );
        let bytes = std::fs::read(&corpus).expect("readable");
        let (source_width, source_height) = probe_dimensions(&bytes).expect("a size");
        // Seventy per cent, which is deliberately not one of libjpeg's eighths: asking for a
        // fraction it supports would let both paths answer identically and prove nothing.
        let (asked_width, asked_height) = (source_width * 7 / 10, source_height * 7 / 10);

        let pixels = decode_wallpaper(&corpus, asked_width, asked_height).expect("decodes");

        assert!(
            pixels.width as u32 >= asked_width && pixels.height as u32 >= asked_height,
            "came back smaller than asked: {}x{} for {asked_width}x{asked_height}",
            pixels.width,
            pixels.height
        );
        assert!(
            pixels.width as u32 <= source_width && pixels.height as u32 <= source_height,
            "came back larger than the file"
        );
        // And it is the reader's own size rather than the exact request, which is the whole
        // point: producing the request exactly is the resample this path exists to skip.
        assert_ne!(
            (pixels.width as u32, pixels.height as u32),
            (asked_width, asked_height),
            "the exact size came back, so the resample still ran"
        );
    }

    #[test]
    #[ignore = "timing corpus: set RHYVEN_TIMING_IMAGE to an image; cargo test -- --ignored --nocapture"]
    fn wallpaper_decode_timings() {
        let path = std::env::var("RHYVEN_TIMING_IMAGE")
            .expect("RHYVEN_TIMING_IMAGE names the image whose decode is timed");
        let path = std::path::Path::new(&path);
        let started = std::time::Instant::now();
        let bytes = std::fs::read(path).expect("readable");
        let read = started.elapsed();
        let started = std::time::Instant::now();
        let source = probe_dimensions(&bytes).expect("a size");
        let probed = started.elapsed();
        println!(
            "  archivo   {} bytes, {}x{}",
            bytes.len(),
            source.0,
            source.1
        );
        println!("  leer      {:?}", read);
        println!("  sondear   {:?}", probed);
        for (label, (width, height)) in [
            ("lo que se le pide", (4694, 2560)),
            ("a su propio tamano", source),
            ("a la mitad", (source.0 / 2, source.1 / 2)),
            ("a un cuarto", (source.0 / 4, source.1 / 4)),
        ] {
            let started = std::time::Instant::now();
            let pixels = decode_wallpaper(path, width, height).expect("decodes");
            println!(
                "  {label:<20} {:?}  -> {}x{}",
                started.elapsed(),
                pixels.width,
                pixels.height
            );
        }
    }

    #[test]
    fn a_header_that_says_nothing_is_admitted_as_nothing() {
        // Vector sources have no pixel size to report, and neither does a truncated file. The
        // caller falls back to fitting, which is worse than covering but is not wrong.
        assert_eq!(probe_dimensions(b"<svg viewBox=\"0 0 37 19\"/>"), None);
        assert_eq!(probe_dimensions(&[]), None);
        assert_eq!(probe_dimensions(&PNG_SIGNATURE), None);
    }
    use std::time::{SystemTime, UNIX_EPOCH};

    const GENERATED_JPEG: &str = concat!(
        "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/",
        "2wBDAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/wAARCAABAAIDAREAAhEBAxEB/",
        "8QAFAABAAAAAAAAAAAAAAAAAAAAB//EABoQAAEFAQAAAAAAAAAAAAAAAAcABQY3d7b/xAAUAQEAAAAAAAAAAAAAAAAAAAAK/8QAHxEAAAMJAAAAAAAA",
        "AAAAAAAAAAYJBAcINjl2eLW3/9oADAMBAAIRAxEAPwBmDFPCjNYLy7UjEHmdjhdJg2zWDIqi1MlE86ouO/vBH//Z"
    );

    fn base64_fixture(encoded: &str) -> Vec<u8> {
        fn value(byte: u8) -> u8 {
            match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => 0,
                _ => panic!("invalid base64 fixture"),
            }
        }

        let bytes = encoded.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len() / 4 * 3);
        for chunk in bytes.as_chunks::<4>().0 {
            let group = (u32::from(value(chunk[0])) << 18)
                | (u32::from(value(chunk[1])) << 12)
                | (u32::from(value(chunk[2])) << 6)
                | u32::from(value(chunk[3]));
            decoded.push((group >> 16) as u8);
            if chunk[2] != b'=' {
                decoded.push((group >> 8) as u8);
            }
            if chunk[3] != b'=' {
                decoded.push(group as u8);
            }
        }
        decoded
    }

    fn temporary_directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rhyven-icon-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn wallpaper_snapshot_keeps_raster_dimensions_and_pixels_after_replacement() {
        let root = temporary_directory("wallpaper-snapshot");
        let path = root.join("source.png");
        let (original, expected) = varied_png(3, 2, true, 4);
        fs::write(&path, original).unwrap();
        let bytes = read_bounded(&path, InputLimit::Wallpaper).unwrap();
        let replacement = root.join("replacement.png");
        fs::write(&replacement, varied_png(7, 5, false, 4).0).unwrap();
        fs::rename(replacement, &path).unwrap();
        assert_eq!(probe_dimensions(&bytes), Some((3, 2)));
        let pixels = decode_wallpaper_bytes(&bytes, 1, 1).unwrap();
        assert_eq!((pixels.width, pixels.height), (3, 2));
        assert_eq!(pixels.pixels, expected);
        assert_eq!(
            probe_dimensions(&read_bounded(&path, InputLimit::Wallpaper).unwrap()),
            Some((7, 5))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wallpaper_snapshot_preserves_supported_raster_formats_and_natural_sizes() {
        let mut bmp = vec![0_u8; 54];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[2..6].copy_from_slice(&58_u32.to_le_bytes());
        bmp[10..14].copy_from_slice(&54_u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40_u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&1_i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&1_i32.to_le_bytes());
        bmp[26..28].copy_from_slice(&1_u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&24_u16.to_le_bytes());
        bmp.extend([0x30, 0x20, 0x10, 0]);
        let gif = gif_fixture(
            2,
            1,
            &[[255, 0, 0], [0, 255, 0]],
            &[0, 1],
            None,
            false,
            true,
        );
        let root = temporary_directory("wallpaper-formats");
        let path = root.join("mislabelled.png");
        for (name, bytes, expected_size) in [
            ("PNG", varied_png(3, 2, false, 4).0, (3, 2)),
            ("WebP", WEBP_LOSSLESS_HEAD.to_vec(), (37, 19)),
            ("BMP", bmp, (1, 1)),
            ("GIF", gif, (2, 1)),
        ] {
            fs::write(&path, &bytes).unwrap();
            let pixels = decode_wallpaper_bytes(&bytes, 1, 1).unwrap();
            assert_eq!((pixels.width, pixels.height), expected_size, "{name}");
            assert_eq!(pixels, decode_wallpaper(&path, 1, 1).unwrap(), "{name}");
        }
        let jpeg = base64_fixture(GENERATED_JPEG);
        fs::write(&path, &jpeg).unwrap();
        let pixels = decode_wallpaper_bytes(&jpeg, 2, 1).unwrap();
        assert_eq!((pixels.width, pixels.height), (2, 1));
        assert_eq!(pixels, decode_wallpaper(&path, 2, 1).unwrap());
        assert!(decode_wallpaper_bytes(&jpeg, 0, 1).is_err());
        assert!(decode_wallpaper_bytes(&jpeg, 8193, 1).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    /// The lossless WebP above with its size rewritten. Every pixel of it is one colour, which
    /// lossless coding spends no bits on, so its ten bytes of image data describe a picture of
    /// whatever size its header says.
    fn uniform_webp(width: u32, height: u32) -> Vec<u8> {
        let mut webp = WEBP_LOSSLESS_HEAD.to_vec();
        // Fourteen bits each of width and height less one, then the alpha hint and the version.
        let packed = u32::from_le_bytes(webp[21..25].try_into().unwrap());
        let packed = packed & !0x0fff_ffff | (width - 1) | (height - 1) << 14;
        webp[21..25].copy_from_slice(&packed.to_le_bytes());
        webp
    }

    // libjpeg-turbo's compressor, which only these tests use: the shell reads JPEGs and never
    // writes one. The same library the decoder links, so no other dependency comes with it.
    #[link(name = "turbojpeg")]
    unsafe extern "C" {
        #[link_name = "tjInitCompress"]
        fn tj_init_compress() -> *mut c_void;
        #[link_name = "tjCompress2"]
        fn tj_compress2(
            handle: *mut c_void,
            source: *const c_uchar,
            width: c_int,
            pitch: c_int,
            height: c_int,
            pixel_format: c_int,
            jpeg: *mut *mut c_uchar,
            jpeg_size: *mut std::ffi::c_ulong,
            subsampling: c_int,
            quality: c_int,
            flags: c_int,
        ) -> c_int;
        #[link_name = "tjFree"]
        fn tj_free(buffer: *mut c_uchar);
    }

    /// `TJPF_GRAY` and `TJSAMP_GRAY` in `turbojpeg.h`'s enums.
    const TJPF_GRAY: c_int = 6;
    const TJSAMP_GRAY: c_int = 3;

    /// A grayscale JPEG of any size, compressed by libjpeg-turbo: real encoder output, and a few
    /// kilobytes even past the wallpaper cap, where a stored fixture would be a file in the tree.
    fn grayscale_jpeg(width: u32, height: u32) -> Vec<u8> {
        let pixels: Vec<u8> = (0..width * height)
            .map(|index| (index % 251) as u8)
            .collect();
        let (width, height) = (
            c_int::try_from(width).unwrap(),
            c_int::try_from(height).unwrap(),
        );
        // SAFETY: TurboJPEG creates an opaque compressor handle; `TurboJpeg` destroys it.
        let compressor = TurboJpeg(unsafe { tj_init_compress() });
        assert!(
            !compressor.0.is_null(),
            "libjpeg could not create a compressor"
        );
        let mut jpeg = std::ptr::null_mut();
        let mut size: std::ffi::c_ulong = 0;
        // SAFETY: `pixels` holds `height` rows of `width` one-byte gray samples, the handle is
        // live, and a null `jpeg` asks TurboJPEG to allocate the output it reports in `size`.
        let status = unsafe {
            tj_compress2(
                compressor.0,
                pixels.as_ptr(),
                width,
                width,
                height,
                TJPF_GRAY,
                &raw mut jpeg,
                &raw mut size,
                TJSAMP_GRAY,
                90,
                0,
            )
        };
        let bytes = (status == 0 && !jpeg.is_null()).then(|| {
            // SAFETY: on success TurboJPEG wrote `size` bytes to the buffer it allocated.
            unsafe { std::slice::from_raw_parts(jpeg, usize::try_from(size).unwrap()) }.to_vec()
        });
        if !jpeg.is_null() {
            // SAFETY: `jpeg` was allocated by TurboJPEG and is freed once, by TurboJPEG.
            unsafe { tj_free(jpeg) };
        }
        bytes.expect("libjpeg compresses the fixture")
    }

    fn bilevel_gif(width: u16, height: u16) -> Vec<u8> {
        let indices: Vec<u8> = (0..usize::from(width) * usize::from(height))
            .map(|index| (index % 2) as u8)
            .collect();
        gif_fixture(
            width,
            height,
            &[[0, 0, 0], [255, 255, 255]],
            &indices,
            None,
            false,
            true,
        )
    }

    /// What the wallpaper worker asks for: the size covering `output`, from the file's header.
    fn wallpaper_request(bytes: &[u8], output: (i32, i32)) -> (u32, u32) {
        crate::platform::wallpaper_worker::request_size(probe_dimensions(bytes), &[output])
            .expect("an output to cover")
    }

    fn dimensions(pixels: &IconPixels) -> (u32, u32) {
        (pixels.width as u32, pixels.height as u32)
    }

    /// One wallpaper texture: the edge and the area together, spelled out here rather than asked
    /// of the decoder, so the decoder cannot agree with itself.
    fn assert_within_wallpaper_cap((width, height): (u32, u32), what: &str) {
        assert!(
            width <= MAX_WALLPAPER_DIMENSION
                && height <= MAX_WALLPAPER_DIMENSION
                && u64::from(width) * u64::from(height) <= u64::from(MAX_WALLPAPER_TARGET_PIXELS),
            "{what} came back at {width}x{height}, past what one wallpaper texture may hold"
        );
    }

    #[test]
    fn a_png_past_the_wallpaper_cap_is_decoded_at_the_size_its_outputs_need() {
        // One column past the cap's edge. The file's own size used to be the size it was decoded
        // at, whatever that was, so a source the input limit admits came back past the texture
        // the cap exists to bound. Ten rows covering a small output rather than a photograph's
        // thousand covering a monitor: the same path, for a fraction of the filter's work.
        let png = bilevel_png(8193, 10);
        let request = wallpaper_request(&png, (16, 9));

        let pixels = decode_wallpaper_bytes(&png, request.0, request.1)
            .expect("a source past the cap is scaled, not refused");

        assert_within_wallpaper_cap(dimensions(&pixels), "an 8193x10 PNG");
        // Scaled to what covers the output rather than merely shrunk: `cover` frames whatever
        // arrives, but it cannot invent pixels that are not there.
        let (width, height) = dimensions(&pixels);
        assert!(
            width >= request.0 && height >= request.1,
            "{width}x{height} does not cover {request:?}"
        );
        // And no more than that, give or take the pixel `cover` rounds up: past the cap it is the
        // request that is decoded, not the file squeezed into the cap, whose extra columns the
        // outputs never show.
        assert!(
            width <= request.0 + 1 && height <= request.1 + 1,
            "{width}x{height} is more than covering {request:?} needs"
        );
    }

    #[test]
    fn a_webp_past_the_wallpaper_area_is_decoded_at_the_size_its_outputs_need() {
        // Inside the edge and past the area: six thousand square is thirty-six million pixels.
        let webp = uniform_webp(6000, 6000);
        let request = wallpaper_request(&webp, (1920, 1080));

        let pixels = decode_wallpaper_bytes(&webp, request.0, request.1)
            .expect("a source past the cap is scaled, not refused");

        assert_within_wallpaper_cap(dimensions(&pixels), "a 6000x6000 WebP");
        let (width, height) = dimensions(&pixels);
        assert!(
            width >= request.0 && height >= request.1,
            "{width}x{height} does not cover {request:?}"
        );
    }

    #[test]
    fn a_gif_past_the_wallpaper_cap_is_decoded_at_the_size_its_outputs_need() {
        // The GIF reader builds its whole frame before anything scales, a buffer only its own
        // work limit bounds; what it hands on is held to the cap like every other reader's.
        let gif = bilevel_gif(8193, 10);
        let request = wallpaper_request(&gif, (16, 9));

        let pixels = decode_wallpaper_bytes(&gif, request.0, request.1)
            .expect("a source past the cap is scaled, not refused");

        assert_within_wallpaper_cap(dimensions(&pixels), "an 8193x10 GIF");
    }

    #[test]
    fn a_jpeg_never_takes_a_scale_past_the_wallpaper_cap() {
        // libjpeg reaches only eighths of its source. A 9000x4800 photograph asked to cover an 8K
        // output needs 8100 columns, and the smallest eighth reaching that is the whole file.
        let size = jpeg_decode_size(9000, 4800, 8100, 4320).expect("a scale libjpeg reaches");

        assert_within_wallpaper_cap(size, "a 9000x4800 JPEG asked for 8100x4320");
    }

    #[test]
    fn a_jpeg_past_the_wallpaper_cap_is_decoded_at_the_largest_scale_the_cap_holds() {
        // One column past the cap's edge, through the whole wallpaper path rather than the scale
        // choice alone. The one scale covering the request is the file's own size, which is past
        // the cap, so the reader takes the largest the cap holds — seven eighths — a step short
        // of the request, which `cover` scales up the rest of the way.
        let jpeg = grayscale_jpeg(8193, 10);
        assert_eq!(probe_dimensions(&jpeg), Some((8193, 10)));
        let request = wallpaper_request(&jpeg, (16, 9));

        let pixels = decode_wallpaper_bytes(&jpeg, request.0, request.1)
            .expect("a source past the cap is scaled, not refused");

        let (width, height) = dimensions(&pixels);
        assert_within_wallpaper_cap((width, height), "an 8193x10 JPEG");
        assert!(
            u64::from(width) * 8 >= u64::from(request.0) * 7
                && u64::from(height) * 8 >= u64::from(request.1) * 7,
            "{width}x{height} is more than one eighth short of {request:?}"
        );
        assert_eq!(
            (width, height),
            ((8193_u32 * 7).div_ceil(8), (10_u32 * 7).div_ceil(8)),
            "not seven eighths, the largest of libjpeg's scales inside the cap"
        );
        assert_eq!(pixels.pixels.len(), width as usize * height as usize * 4);
    }

    #[test]
    fn each_reader_bounds_what_it_allocates_whatever_size_it_is_asked_for() {
        // The probe is a header read; the reader is what allocates. Handed a size past the cap —
        // by a header the probe and the decoder read differently, or by any other caller — a
        // reader still must not size its buffer to it.
        let png = bilevel_png(8193, 10);
        let webp = uniform_webp(8193, 10);
        let gif = bilevel_gif(8193, 10);
        for (name, decoded) in [
            ("PNG", decode_png_thumbnail(&png, 8193, 10)),
            ("WebP", decode_webp_thumbnail(&webp, 8193, 10)),
            ("GIF", decode_gif_thumbnail(&gif, 8193, 10)),
        ] {
            let pixels = decoded.unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_within_wallpaper_cap(dimensions(&pixels), name);
        }
    }

    #[test]
    fn a_wallpaper_thumbnail_stays_within_one_texture() {
        // A thumbnail covers its card and was capped only at its source, so a panorama covering a
        // 512x288 card came back at its whole width: a texture past the cap, for a card that
        // shows a sliver of it.
        let root = temporary_directory("thumbnail-panorama");
        let path = root.join("panorama.png");
        fs::write(&path, bilevel_png(16384, 128)).unwrap();

        let thumbnail = decode_wallpaper_thumbnail(&path, 512, 288);

        fs::remove_dir_all(root).unwrap();
        let thumbnail = thumbnail.expect("a panorama's thumbnail is bounded, not refused");
        assert_within_wallpaper_cap(dimensions(&thumbnail), "a 16384x128 panorama's thumbnail");
    }

    #[test]
    fn a_wallpaper_at_the_cap_keeps_its_natural_size() {
        // The cap's own edge is inside it: such a source is still decoded at its own size, which
        // every reader reaches without resampling.
        let png = bilevel_png(8192, 10);
        let request = wallpaper_request(&png, (16, 9));

        let pixels = decode_wallpaper_bytes(&png, request.0, request.1).unwrap();

        assert_eq!(dimensions(&pixels), (8192, 10));
    }

    #[test]
    fn a_target_past_the_cap_is_fitted_to_one_texture_in_its_own_proportions() {
        // Within the cap, its edge and its area included, nothing moves.
        assert_eq!(fit_wallpaper_cap(8192, 4320), Ok((8192, 4320)));
        assert_eq!(fit_wallpaper_cap(4320, 8192), Ok((4320, 8192)));
        assert_eq!(fit_wallpaper_cap(37, 19), Ok((37, 19)));
        // Past the edge, the long side lands on it and the short one follows.
        assert_eq!(fit_wallpaper_cap(16384, 4096), Ok((8192, 2048)));
        assert_eq!(fit_wallpaper_cap(1090, 8193), Ok((1089, 8192)));
        // Past the area alone, both sides give way together until the product fits.
        assert_eq!(fit_wallpaper_cap(6000, 6000), Ok((5948, 5948)));
        assert_eq!(fit_wallpaper_cap(8192, 4321), Ok((8191, 4320)));
    }

    #[test]
    fn a_jpeg_takes_the_smallest_eighth_that_covers_or_else_the_largest_the_cap_allows() {
        // Within the cap, as it always was: seventy per cent of 6600x3600 is six eighths.
        assert_eq!(jpeg_decode_size(6600, 3600, 4620, 2520), Ok((4950, 2700)));
        // Past it, the eighth below, a little short of the target: the renderer's `cover` scales
        // what it frames the rest of the way, which costs some sharpness rather than a texture.
        assert_eq!(jpeg_decode_size(9000, 4800, 8100, 4320), Ok((7875, 4200)));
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
    fn a_wallpaper_thumbnail_covers_its_card_instead_of_fitting_inside_it() {
        // A portrait source fills the card's width AND height: the renderer crops the excess,
        // and nothing has to be scaled back up. Contain would have answered (60, 90).
        assert_eq!(thumbnail_target_size(1472, 2208, 148, 90), Ok((148, 222)));
        // A panorama fills the height and lets the width run past the card.
        assert_eq!(thumbnail_target_size(10000, 1000, 148, 90), Ok((900, 90)));
        // A source too small to cover is delivered as it is — upscaling buys no sharpness.
        assert_eq!(thumbnail_target_size(100, 60, 148, 90), Ok((100, 60)));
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
    fn wallpaper_jpeg_and_webp_source_work_limit_allows_large_valid_sources() {
        assert!(validate_wallpaper_thumbnail_source_size(4800, 2450).is_ok());
        // A plain camera photograph — this exact rejection once left one wallpaper's card
        // silently empty in a directory where every neighbour drew fine.
        assert!(validate_wallpaper_thumbnail_source_size(5746, 3820).is_ok());
        // An 8K frame is an ordinary wallpaper, not an attack.
        assert!(validate_wallpaper_thumbnail_source_size(7680, 4320).is_ok());
        assert_eq!(raster_target_size(4800, 2450, 512, 512), Ok((512, 261)));
    }

    #[test]
    fn wallpaper_jpeg_and_webp_source_work_limit_rejects_before_decoding() {
        assert!(validate_wallpaper_thumbnail_source_size(8193, 8192).is_err());
    }

    #[test]
    fn a_gif_keeps_the_tighter_budget_its_whole_frame_decode_requires() {
        assert!(validate_gif_thumbnail_source_size(4096, 4096).is_ok());
        // Fine for a JPEG, too much for a decoder that materializes the frame whole.
        assert!(validate_gif_thumbnail_source_size(5746, 3820).is_err());
    }

    #[test]
    fn png_thumbnail_rejects_only_unsafe_streaming_work_or_buffer_sizes() {
        assert!(validate_png_thumbnail_source_size(4800, 2450).is_ok());
        assert!(validate_png_thumbnail_source_size(u32::MAX, 1).is_err());
        assert!(rgba_byte_len(u32::MAX, u32::MAX).is_err());
    }

    /// The PNG specification's seven Adam7 subimages, in the order they are stored: first
    /// column, first row, column step, row step.
    const ADAM7_PASSES: [(u32, u32, usize, usize); 7] = [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];

    // Small PNG fixtures: filter None, uncompressed DEFLATE blocks, no encoder dependency.
    // Pass coordinates are the PNG specification's seven Adam7 subimages.
    fn varied_png(
        width: u32,
        height: u32,
        interlaced: bool,
        channels: usize,
    ) -> (Vec<u8>, Vec<u8>) {
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let gray = ((x * 37 + y * 19) % 256) as u8;
                pixels.extend_from_slice(&[
                    gray,
                    if channels == 1 { gray } else { (y * 29) as u8 },
                    if channels == 1 {
                        gray
                    } else {
                        (x * 11 + y * 7) as u8
                    },
                    if channels == 4 {
                        ((x + y) * 51 % 256) as u8
                    } else {
                        255
                    },
                ]);
            }
        }
        let passes = if interlaced {
            &ADAM7_PASSES[..]
        } else {
            &[(0, 0, 1, 1)][..]
        };
        let mut raw = Vec::new();
        for &(x0, y0, dx, dy) in passes {
            if x0 >= width {
                continue;
            }
            for y in (y0..height).step_by(dy) {
                raw.push(0);
                for x in (x0..width).step_by(dx) {
                    let offset = ((y * width + x) * 4) as usize;
                    raw.extend_from_slice(&pixels[offset..offset + channels]);
                }
            }
        }
        let color_type = match channels {
            1 => 0,
            3 => 2,
            4 => 6,
            _ => unreachable!(),
        };
        (
            png_file(width, height, 8, color_type, interlaced, &raw),
            pixels,
        )
    }

    /// A one-bit greyscale PNG: the cheapest a large fixture can be stored uncompressed. A row
    /// 8193 pixels wide is 1025 bytes, so a source past the wallpaper cap still fits the input
    /// limit in about a megabyte, as a well-compressed photograph would.
    fn bilevel_png(width: u32, height: u32) -> Vec<u8> {
        let row_bytes = width.div_ceil(8);
        let mut raw = Vec::new();
        for y in 0..height {
            raw.push(0);
            raw.extend((0..row_bytes).map(|x| (x ^ y) as u8));
        }
        png_file(width, height, 1, 0, false, &raw)
    }

    fn png_file(
        width: u32,
        height: u32,
        bit_depth: u8,
        color_type: u8,
        interlaced: bool,
        raw: &[u8],
    ) -> Vec<u8> {
        let mut header = width.to_be_bytes().to_vec();
        header.extend_from_slice(&height.to_be_bytes());
        header.extend_from_slice(&[bit_depth, color_type, 0, 0, u8::from(interlaced)]);
        let mut png = PNG_SIGNATURE.to_vec();
        png_chunk(&mut png, b"IHDR", &header);
        png_chunk(&mut png, b"IDAT", &stored_zlib(raw));
        png_chunk(&mut png, b"IEND", &[]);
        png
    }

    fn png_chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let mut crc = !0_u32;
        for byte in kind.iter().chain(data) {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb88320 & 0_u32.wrapping_sub(crc & 1));
            }
        }
        png.extend_from_slice(&(!crc).to_be_bytes());
    }

    /// Writes `png` with `megabytes` private ancillary chunks after its header, each a zeroed
    /// megabyte: the metadata a camera or an editor leaves in a photograph, which makes the file
    /// large while the picture stays a few pixels. One chunk stays well under the eight million
    /// bytes libpng admits for one, and every chunk is the same, so its checksum is worked once.
    fn write_padded_png(path: &Path, png: &[u8], megabytes: usize) {
        use std::io::Write;
        // The signature, then the header chunk that has to come first: thirteen bytes of data
        // between a length, a type and a checksum.
        let (head, rest) = png.split_at(PNG_SIGNATURE.len() + 4 + 4 + 13 + 4);
        let mut padding = Vec::new();
        png_chunk(&mut padding, b"paDd", &vec![0; 1024 * 1024]);
        let mut file = File::create(path).unwrap();
        file.write_all(head).unwrap();
        for _ in 0..megabytes {
            file.write_all(&padding).unwrap();
        }
        file.write_all(rest).unwrap();
    }

    /// A stored DEFLATE block holds at most 65,535 bytes, so a larger fixture takes several,
    /// only the last of them marked final.
    fn stored_zlib(raw: &[u8]) -> Vec<u8> {
        let mut zlib = vec![0x78, 0x01];
        let blocks = raw.chunks(usize::from(u16::MAX));
        let last = blocks.len() - 1;
        for (index, block) in blocks.enumerate() {
            let length = u16::try_from(block.len()).unwrap();
            zlib.push(u8::from(index == last));
            zlib.extend_from_slice(&length.to_le_bytes());
            zlib.extend_from_slice(&(!length).to_le_bytes());
            zlib.extend_from_slice(block);
        }
        let (mut a, mut b) = (1_u32, 0_u32);
        for byte in raw {
            a = (a + u32::from(*byte)) % 65521;
            b = (b + a) % 65521;
        }
        zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
        zlib
    }

    #[test]
    fn png_adam7_preserves_varied_pixels() {
        for interlaced in [false, true] {
            let (png, expected) = varied_png(8, 8, interlaced, 4);
            let decoded = decode_png_thumbnail(&png, 8, 8).unwrap();
            let wrong = decoded
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(expected.as_chunks::<4>().0)
                .filter(|(actual, expected)| actual != expected)
                .count();
            assert_eq!(wrong, 0, "interlaced={interlaced}: wrong pixels out of 64");
        }
    }

    #[test]
    fn png_adam7_small_odd_and_downscaled_images_match_normal_encoding() {
        for (width, height) in [(1, 1), (1, 9), (9, 1), (2, 3), (3, 2), (5, 7), (9, 11)] {
            for channels in [1, 3, 4] {
                let (normal, expected) = varied_png(width, height, false, channels);
                let (adam7, _) = varied_png(width, height, true, channels);
                for bytes in [&normal, &adam7] {
                    let full = decode_png_thumbnail(bytes, width, height).unwrap();
                    assert_eq!(
                        full.pixels, expected,
                        "{width}x{height}, channels={channels}"
                    );
                }
                let normal = decode_png_thumbnail(&normal, 2, 2).unwrap();
                let interlaced = decode_png_thumbnail(&adam7, 2, 2).unwrap();
                assert_eq!(
                    (normal.width, normal.height),
                    (interlaced.width, interlaced.height)
                );
                // Accumulation order differs across passes; allow one quantization unit.
                assert!(
                    normal
                        .pixels
                        .iter()
                        .zip(&interlaced.pixels)
                        .all(|(a, b)| a.abs_diff(*b) <= 1)
                );
            }
        }
    }

    /// Every row the shim hands over for `png`, in order: `(y, first column, column step, row)`.
    fn shim_rows(png: &[u8]) -> Vec<(u32, u32, u32, Vec<u8>)> {
        unsafe extern "C" fn record(
            context: *mut c_void,
            width: u32,
            _: u32,
            y: u32,
            x_start: u32,
            x_step: u32,
            pixels: *const u8,
        ) -> c_int {
            // SAFETY: `context` is the vector below, borrowed for this synchronous call only.
            let rows = unsafe { &mut *context.cast::<Vec<(u32, u32, u32, Vec<u8>)>>() };
            // SAFETY: the shim hands over one RGBA row of `width` pixels for this call.
            let row = unsafe { std::slice::from_raw_parts(pixels, width as usize * 4) };
            rows.push((y, x_start, x_step, row.to_vec()));
            0
        }
        let mut rows = Vec::new();
        // SAFETY: `png` and `rows` stay live through the call, and `record` retains neither.
        let decoded = unsafe {
            rhyven_png_read_rows(
                png.as_ptr(),
                png.len(),
                MAX_PNG_THUMBNAIL_ROW_BYTES,
                MAX_WALLPAPER_THUMBNAIL_SOURCE_PIXELS,
                record,
                (&raw mut rows).cast(),
            )
        };
        assert_eq!(decoded, 1, "the shim decodes the fixture");
        rows
    }

    #[test]
    fn the_narrowest_adam7_png_still_begins_with_one_column_in_eight() {
        // How a thumbnail holds its samples is chosen from the first row's columns, and only a
        // file that is not interlaced begins with a whole row. One pixel wide, Adam7's first
        // pass is that whole row too — so it must still say it is one column in eight, or the
        // passes after it would arrive at a reader expecting rows top to bottom.
        for (width, height) in [(1, 1), (1, 9)] {
            let (adam7, expected) = varied_png(width, height, true, 4);
            let rows = shim_rows(&adam7);

            let (y, first_column, column_step, _) = &rows[0];
            assert_eq!(
                (*y, *first_column, *column_step),
                (0, 0, 8),
                "{width}x{height}"
            );
            // And every pixel arrives exactly once, as it was written.
            let mut arrivals = vec![0; (width * height) as usize];
            for (y, first_column, column_step, row) in &rows {
                for x in (*first_column..width).step_by(*column_step as usize) {
                    let index = (y * width + x) as usize;
                    arrivals[index] += 1;
                    assert_eq!(
                        row[x as usize * 4..][..4],
                        expected[index * 4..][..4],
                        "{width}x{height} at ({x}, {y})"
                    );
                }
            }
            assert!(
                arrivals.iter().all(|count| *count == 1),
                "{width}x{height}: {arrivals:?}"
            );

            let (normal, _) = varied_png(width, height, false, 4);
            let (_, first_column, column_step, _) = &shim_rows(&normal)[0];
            assert_eq!((*first_column, *column_step), (0, 1), "{width}x{height}");
        }
    }

    #[test]
    fn a_one_pixel_wide_adam7_png_is_resampled_as_interlaced() {
        // One pixel wide and a row past the wallpaper cap's edge: the target is a row shorter
        // than the source, so this is resampled rather than copied — the one path where the first
        // row's columns decide how the rest are held. Held as rows top to bottom, the passes
        // after the first would arrive out of order and be refused.
        let (width, height) = (1, MAX_WALLPAPER_DIMENSION + 1);
        let (adam7, _) = varied_png(width, height, true, 4);
        let (normal, _) = varied_png(width, height, false, 4);

        let interlaced = stream_png_rows(&adam7, PngThumbnail::new(width, height))
            .expect("an Adam7 column streams");
        let in_order = stream_png_rows(&normal, PngThumbnail::new(width, height))
            .expect("a column that is not interlaced streams");

        assert!(matches!(interlaced.samples, PngSamples::Interlaced(_)));
        assert!(matches!(in_order.samples, PngSamples::InOrder(_)));
        assert_eq!(
            (interlaced.target_width, interlaced.target_height),
            (1, MAX_WALLPAPER_DIMENSION)
        );
        let interlaced = interlaced.finish().unwrap();
        let in_order = in_order.finish().unwrap();
        assert_eq!(interlaced.pixels.len(), in_order.pixels.len());
        // Accumulation order differs across passes; allow one quantization unit.
        assert!(
            interlaced
                .pixels
                .iter()
                .zip(&in_order.pixels)
                .all(|(a, b)| a.abs_diff(*b) <= 1)
        );
    }

    #[test]
    fn png_adam7_errors_and_callback_rejection_do_not_poison_the_next_decode() {
        unsafe extern "C" fn reject(
            _: *mut c_void,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: *const u8,
        ) -> c_int {
            1
        }
        let (png, expected) = varied_png(9, 11, true, 4);
        for _ in 0..3 {
            // An incomplete IDAT and a missing IEND exercise longjmp before and after rows.
            for length in [png.len() / 2, png.len() - 12] {
                assert!(decode_png_thumbnail(&png[..length], 2, 2).is_err());
            }
            for (row_limit, pixel_limit) in [(35, 99), (36, 98), (36, 99)] {
                // SAFETY: bytes stay live; reject neither reads nor retains any pointer.
                // The first two cases fail admission, the last aborts at the first callback.
                assert_eq!(
                    unsafe {
                        rhyven_png_read_rows(
                            png.as_ptr(),
                            png.len(),
                            row_limit,
                            pixel_limit,
                            reject,
                            std::ptr::null_mut(),
                        )
                    },
                    0
                );
            }
            assert_eq!(decode_png_thumbnail(&png, 9, 11).unwrap().pixels, expected);
        }
    }

    #[test]
    fn png_thumbnail_rows_accumulate_into_contained_dimensions() {
        let source = vec![
            0, 0, 0, 255, 64, 64, 64, 255, 128, 128, 128, 255, 255, 255, 255, 255, 255, 0, 0, 255,
            0, 255, 0, 128, 0, 0, 255, 128, 0, 0, 0, 0,
        ];
        let mut thumbnail = PngThumbnail::new(2, 1);
        thumbnail.add_row(4, 2, 0, (0, 1), &source[..16]).unwrap();
        thumbnail.add_row(4, 2, 1, (0, 1), &source[16..]).unwrap();

        assert_eq!((thumbnail.target_width, thumbnail.target_height), (2, 1));
        let icon = thumbnail.finish().unwrap();
        assert_eq!(
            icon.pixels,
            downscale_straight_rgba(&source, 4, 2, 2, 1).unwrap()
        );
    }

    #[test]
    fn png_thumbnail_covers_the_requested_box() {
        // Cover, not contain: the renderer crops these into the card, and a thumbnail smaller
        // than the card would be scaled back up into a blur.
        let mut thumbnail = PngThumbnail::new(48, 48);
        thumbnail
            .add_row(200, 100, 0, (0, 1), &vec![0; 200 * 4])
            .unwrap();

        assert_eq!((thumbnail.target_width, thumbnail.target_height), (96, 48));
    }

    #[test]
    fn a_png_read_top_to_bottom_holds_only_the_target_rows_its_next_row_can_reach() {
        // Past the wallpaper cap and not interlaced, the path an oversized wallpaper takes. Held
        // for the whole frame, the accumulators cost thirty-two bytes a target pixel: 281 MB for
        // an 8193x1090 picture covering 1080p, for rows libpng hands over top to bottom and that
        // each finish the moment the source row below them reaches no further.
        let png = bilevel_png(8193, 64);
        // One target row a source row (scale one), an exact divisor, a fractional scale.
        for request in [(8192, 63), (4096, 32), (16, 9)] {
            let thumbnail = stream_png_rows(&png, PngThumbnail::new(request.0, request.1))
                .expect("a non-interlaced PNG streams");
            let (width, height) = (
                thumbnail.target_width as usize,
                thumbnail.target_height as usize,
            );
            assert!(
                height > 2,
                "{request:?}: a {width}x{height} target proves nothing"
            );
            let held = thumbnail.peak_accumulators();
            assert!(
                held <= 2 * width,
                "{request:?}: {held} accumulators held for a {width}x{height} target"
            );
        }
    }

    /// Rows as libpng hands over a file that is not interlaced: each once, top to bottom, whole.
    fn rows_in_order(height: u32) -> Vec<(u32, u32, usize)> {
        (0..height).map(|y| (y, 0, 1)).collect()
    }

    /// Rows as the shim hands over an Adam7 file: pass by pass, each pass's rows top to bottom,
    /// with the column its samples start at and the step between them.
    fn rows_in_adam7_order(width: u32, height: u32) -> Vec<(u32, u32, usize)> {
        ADAM7_PASSES
            .iter()
            .filter(|(first_x, ..)| *first_x < width)
            .flat_map(|&(first_x, first_y, x_step, y_step)| {
                (first_y..height)
                    .step_by(y_step)
                    .map(move |y| (y, first_x, x_step))
            })
            .collect()
    }

    /// Straight RGBA that varies everywhere, with transparent, opaque and partial coverage.
    fn noise_rgba((width, height): (u32, u32), seed: u64) -> Vec<u8> {
        let mut state = seed;
        (0..width * height * 4)
            .map(|index| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let value = (state >> 33) as u8;
                match (index % 4, value % 4) {
                    (3, 0) => 0,
                    (3, 1) => 255,
                    _ => value,
                }
            })
            .collect()
    }

    fn thumbnail_from_rows(
        source: &[u8],
        (width, height): (u32, u32),
        request: (u32, u32),
        rows: &[(u32, u32, usize)],
    ) -> PngThumbnail {
        let mut thumbnail = PngThumbnail::new(request.0, request.1);
        let row_length = width as usize * 4;
        for &(y, first_x, x_step) in rows {
            let start = y as usize * row_length;
            thumbnail
                .add_row(
                    width,
                    height,
                    y,
                    (first_x, x_step as u32),
                    &source[start..start + row_length],
                )
                .unwrap();
        }
        thumbnail
    }

    /// The box filter as it was before rows streamed: every delivered sample summed into
    /// accumulators for the whole target, in the order the rows came, and resolved at the end.
    /// Transcribed rather than shared, so the filter cannot agree with itself.
    fn whole_frame_box_filter(
        source: &[u8],
        (source_width, source_height): (u32, u32),
        (target_width, target_height): (u32, u32),
        rows: &[(u32, u32, usize)],
    ) -> Vec<u8> {
        let mut accumulators =
            vec![RgbaAccumulator::default(); target_width as usize * target_height as usize];
        let x_scale = f64::from(source_width) / f64::from(target_width);
        let y_scale = f64::from(source_height) / f64::from(target_height);
        for &(y, first_x, x_step) in rows {
            let row = &source[y as usize * source_width as usize * 4..];
            let source_y_start = f64::from(y);
            let source_y_end = source_y_start + 1.0;
            let target_y_start = (source_y_start / y_scale).floor() as u32;
            let target_y_end = (source_y_end / y_scale).ceil() as u32;
            for target_y in target_y_start..target_y_end.min(target_height) {
                let y_start = f64::from(target_y) * y_scale;
                let y_end = f64::from(target_y + 1) * y_scale;
                let y_weight = (y_end.min(source_y_end) - y_start.max(source_y_start)).max(0.0);
                for target_x in 0..target_width {
                    let x_start = f64::from(target_x) * x_scale;
                    let x_end = f64::from(target_x + 1) * x_scale;
                    let accumulator = &mut accumulators
                        [target_y as usize * target_width as usize + target_x as usize];
                    for source_x in
                        (x_start.floor() as u32)..(x_end.ceil() as u32).min(source_width)
                    {
                        if source_x < first_x
                            || !((source_x - first_x) as usize).is_multiple_of(x_step)
                        {
                            continue;
                        }
                        let weight = y_weight
                            * (x_end.min(f64::from(source_x + 1))
                                - x_start.max(f64::from(source_x)))
                            .max(0.0);
                        let pixel = &row[source_x as usize * 4..source_x as usize * 4 + 4];
                        let alpha = f64::from(pixel[3]) / 255.0;
                        accumulator.alpha += alpha * weight;
                        for (channel, component) in accumulator.rgb.iter_mut().enumerate() {
                            *component += srgb_to_linear(pixel[channel]) * alpha * weight;
                        }
                    }
                }
            }
        }
        let area = f64::from(source_width) / f64::from(target_width) * f64::from(source_height)
            / f64::from(target_height);
        let mut pixels = vec![0; accumulators.len() * 4];
        for (accumulator, pixel) in accumulators.iter().zip(pixels.as_chunks_mut::<4>().0) {
            let alpha = accumulator.alpha / area;
            if alpha > 0.0 {
                for (channel, component) in pixel.iter_mut().take(3).enumerate() {
                    *component = linear_to_srgb(accumulator.rgb[channel] / (area * alpha));
                }
            }
            pixel[3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        pixels
    }

    #[test]
    fn rows_read_in_order_resolve_to_the_pixels_the_whole_frame_did() {
        // Source, request, and the target the request covers it at.
        let geometries = [
            // An exact divisor: every source row reaches one target row.
            ((8, 8), (4, 4), (4, 4)),
            // Fractional both ways: a source row straddles two target rows.
            ((9, 11), (2, 2), (2, 3)),
            ((333, 517), (64, 48), (64, 100)),
            ((640, 480), (511, 383), (511, 384)),
            // One target row, and one column.
            ((100, 3), (10, 1), (34, 1)),
            ((3, 50), (1, 7), (1, 17)),
            // One scale kept: the height, then the width.
            ((101, 10), (100, 9), (100, 10)),
            ((10, 101), (9, 100), (10, 100)),
            // Thin extremes, and a one-row panorama fitted to the wallpaper cap.
            ((64, 3), (2, 2), (43, 2)),
            ((3, 64), (2, 2), (2, 43)),
            ((16384, 1), (16, 1), (8192, 1)),
        ];
        for (seed, (source, request, target)) in (1..).zip(geometries) {
            let pixels = noise_rgba(source, seed);
            let rows = rows_in_order(source.1);

            let thumbnail = thumbnail_from_rows(&pixels, source, request, &rows);

            assert_eq!(
                (thumbnail.target_width, thumbnail.target_height),
                target,
                "{source:?} asked for {request:?}"
            );
            assert_eq!(
                thumbnail.finish().unwrap().pixels,
                whole_frame_box_filter(&pixels, source, target, &rows),
                "{source:?} -> {target:?}"
            );
        }
        // And through libpng and the shim, which hand over the rows themselves.
        for ((width, height), request) in
            [((9, 11), (2, 2)), ((33, 17), (5, 3)), ((17, 129), (3, 20))]
        {
            let (png, source) = varied_png(width, height, false, 4);
            let decoded = decode_png_thumbnail(&png, request.0, request.1).unwrap();
            assert_eq!(
                decoded.pixels,
                whole_frame_box_filter(
                    &source,
                    (width, height),
                    dimensions(&decoded),
                    &rows_in_order(height)
                ),
                "{width}x{height} asked for {request:?}"
            );
        }
    }

    #[test]
    fn interlaced_rows_still_resolve_over_the_whole_frame() {
        // Adam7 revisits every target row on each pass, so its accumulators span the frame and
        // its samples are summed pass by pass: the order the shim hands them over in.
        for (seed, (source, request)) in (1..).zip([
            ((9, 11), (2, 2)),
            ((333, 517), (64, 48)),
            ((100, 3), (10, 1)),
            ((3, 50), (1, 7)),
            ((101, 10), (100, 9)),
        ]) {
            let pixels = noise_rgba(source, seed);
            let rows = rows_in_adam7_order(source.0, source.1);

            let thumbnail = thumbnail_from_rows(&pixels, source, request, &rows);

            let target = (thumbnail.target_width, thumbnail.target_height);
            assert_ne!(target, source, "{source:?} is copied, not filtered");
            assert_eq!(
                thumbnail.finish().unwrap().pixels,
                whole_frame_box_filter(&pixels, source, target, &rows),
                "{source:?} -> {target:?}"
            );
        }
        for ((width, height), request) in
            [((9, 11), (2, 2)), ((33, 17), (5, 3)), ((17, 129), (3, 20))]
        {
            let (png, source) = varied_png(width, height, true, 4);
            let decoded = decode_png_thumbnail(&png, request.0, request.1).unwrap();
            assert_eq!(
                decoded.pixels,
                whole_frame_box_filter(
                    &source,
                    (width, height),
                    dimensions(&decoded),
                    &rows_in_adam7_order(width, height)
                ),
                "{width}x{height} asked for {request:?}"
            );
        }
    }

    #[test]
    fn a_row_reaching_back_above_a_finished_target_row_is_refused() {
        // A target row is resolved once a source row starts below it. A row arriving after that
        // and reaching back up would lose its samples, so it is refused instead.
        let (width, height) = (9, 11);
        let pixels = noise_rgba((width, height), 7);
        let row = |y: u32| &pixels[y as usize * 36..(y as usize + 1) * 36];
        let mut thumbnail = PngThumbnail::new(2, 2);
        for y in 0..6 {
            thumbnail.add_row(width, height, y, (0, 1), row(y)).unwrap();
        }

        assert!(thumbnail.add_row(width, height, 0, (0, 1), row(0)).is_err());
    }

    #[test]
    fn bounded_input_read_rejects_files_over_the_limit() {
        let root = temporary_directory("bounded-read");
        let file = root.join("oversized.png");
        // Sparse: past the icon limit without a byte of it written.
        File::create(&file)
            .unwrap()
            .set_len(InputLimit::Icon.bytes() + 1)
            .unwrap();

        assert!(read_bounded(&file, InputLimit::Icon).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    /// A photograph is routinely larger than any icon, and a wallpaper's memory is bounded by
    /// the pixel caps rather than by its file. Held to an icon's 8 MiB, a picture past it was
    /// listed by the picker and never became a background.
    #[test]
    fn a_wallpaper_past_the_icon_file_limit_is_decoded() {
        let root = InputDirectory::new("wallpaper-past-icon-limit");
        let path = root.0.join("photograph.png");
        let (png, expected) = varied_png(3, 2, false, 4);
        write_padded_png(&path, &png, 9);
        assert!(fs::metadata(&path).unwrap().len() > 8 * 1024 * 1024);

        let pixels =
            decode_wallpaper(&path, 3, 2).expect("a wallpaper past the icon limit decodes");

        assert_eq!((pixels.width, pixels.height), (3, 2));
        assert_eq!(pixels.pixels, expected);
    }

    /// The picker's card is the same picture: refusing it there left an empty card for a file
    /// the background would show.
    #[test]
    fn a_wallpaper_thumbnail_past_the_icon_file_limit_is_decoded() {
        let root = InputDirectory::new("thumbnail-past-icon-limit");
        let path = root.0.join("photograph.png");
        write_padded_png(&path, &varied_png(3, 2, false, 4).0, 9);
        assert!(fs::metadata(&path).unwrap().len() > 8 * 1024 * 1024);

        let thumbnail = decode_wallpaper_thumbnail(&path, 3, 2)
            .expect("a wallpaper thumbnail past the icon limit decodes");

        assert_eq!((thumbnail.width, thumbnail.height), (3, 2));
    }

    #[test]
    fn application_icon_decoder_accepts_a_bmp_path() {
        let root = temporary_directory("bmp-application-icon");
        let file = root.join("game-icon.bmp");
        let mut bmp = vec![0_u8; 54];
        bmp[..2].copy_from_slice(b"BM");
        bmp[2..6].copy_from_slice(&58_u32.to_le_bytes());
        bmp[10..14].copy_from_slice(&54_u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40_u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&1_i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&1_i32.to_le_bytes());
        bmp[26..28].copy_from_slice(&1_u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&32_u16.to_le_bytes());
        bmp[34..38].copy_from_slice(&4_u32.to_le_bytes());
        bmp.extend_from_slice(&[0x30, 0x20, 0x10, 0xff]);
        fs::write(&file, bmp).unwrap();

        let icon = decode(&file, 48, 48).expect("a BMP application icon should decode");

        assert_eq!((icon.width, icon.height), (1, 1));
        assert_eq!(icon.pixels, [0x10, 0x20, 0x30, 0xff]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wallpaper_thumbnail_decodes_generated_jpeg_as_opaque_rgba() {
        let root = temporary_directory("jpeg-thumbnail");
        let file = root.join("fixture.jpg");
        fs::write(&file, base64_fixture(GENERATED_JPEG)).unwrap();

        let thumbnail = decode_wallpaper_thumbnail(&file, 2, 1).unwrap();

        assert_eq!((thumbnail.width, thumbnail.height), (2, 1));
        assert_eq!(thumbnail.pixels.len(), 8);
        assert!(
            thumbnail
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
        assert!(thumbnail.pixels[0] > thumbnail.pixels[2]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wallpaper_thumbnail_uses_jpeg_signature_despite_png_extension() {
        let root = temporary_directory("jpeg-with-png-extension");
        let file = root.join("fixture.png");
        fs::write(&file, base64_fixture(GENERATED_JPEG)).unwrap();

        let thumbnail = decode_wallpaper_thumbnail(&file, 2, 1).unwrap();

        assert_eq!((thumbnail.width, thumbnail.height), (2, 1));
        assert!(
            thumbnail
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn gif_lzw_literals(indices: &[u8], end: bool) -> Vec<u8> {
        let mut bits = 0_u32;
        let mut bit_count = 0_u8;
        let mut bytes = Vec::new();
        for code in indices.iter().flat_map(|index| [4_u8, *index]) {
            bits |= u32::from(code) << bit_count;
            bit_count += 3;
            while bit_count >= 8 {
                bytes.push(bits as u8);
                bits >>= 8;
                bit_count -= 8;
            }
        }
        if end {
            bits |= 5_u32 << bit_count;
            bit_count += 3;
        }
        if bit_count > 0 {
            bytes.push(bits as u8);
        }
        bytes
    }

    fn gif_fixture(
        width: u16,
        height: u16,
        palette: &[[u8; 3]],
        indices: &[u8],
        transparent_index: Option<u8>,
        interlaced: bool,
        lzw_end: bool,
    ) -> Vec<u8> {
        assert!(palette.len().is_power_of_two());
        let size_bits = palette.len().trailing_zeros() - 1;
        let mut bytes = Vec::from(&b"GIF89a"[..]);
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.extend([0x80 | u8::try_from(size_bits).unwrap(), 0, 0]);
        for color in palette {
            bytes.extend(color);
        }
        if let Some(index) = transparent_index {
            bytes.extend([0x21, 0xf9, 4, 1, 0, 0, index, 0]);
        }
        bytes.push(0x2c);
        bytes.extend([0, 0, 0, 0]);
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.push(if interlaced { 0x40 } else { 0 });
        bytes.push(2);
        // A data sub-block holds at most 255 bytes; a frame wider than a few hundred pixels
        // takes several.
        for block in gif_lzw_literals(indices, lzw_end).chunks(255) {
            bytes.push(u8::try_from(block.len()).unwrap());
            bytes.extend_from_slice(block);
        }
        bytes.extend([0, 0x3b]);
        bytes
    }

    #[test]
    fn gif_first_frame_decodes_global_palette_pixels() {
        let gif = gif_fixture(
            2,
            1,
            &[[255, 0, 0], [0, 255, 0]],
            &[0, 1],
            None,
            false,
            true,
        );

        let image = decode_gif_first_frame(&gif).unwrap();

        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.pixels, vec![255, 0, 0, 255, 0, 255, 0, 255]);
    }

    #[test]
    fn gif_first_frame_applies_graphic_control_transparency() {
        let gif = gif_fixture(
            2,
            1,
            &[[255, 0, 0], [0, 0, 255]],
            &[0, 1],
            Some(0),
            false,
            true,
        );

        let image = decode_gif_first_frame(&gif).unwrap();

        assert_eq!(image.pixels, vec![0, 0, 0, 0, 0, 0, 255, 255]);
    }

    #[test]
    fn gif_first_frame_maps_interlaced_rows() {
        let gif = gif_fixture(
            1,
            4,
            &[[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]],
            &[0, 2, 1, 3],
            None,
            true,
            true,
        );

        let image = decode_gif_first_frame(&gif).unwrap();

        assert_eq!(
            image.pixels,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ]
        );
    }

    #[test]
    fn gif_first_frame_rejects_truncated_lzw_data_and_oversized_canvas() {
        let truncated = gif_fixture(
            1,
            1,
            &[[0, 0, 0], [255, 255, 255]],
            &[0],
            None,
            false,
            false,
        );
        let mut oversized = Vec::from(&b"GIF89a"[..]);
        oversized.extend_from_slice(&u16::MAX.to_le_bytes());
        oversized.extend_from_slice(&u16::MAX.to_le_bytes());
        oversized.extend([0, 0, 0]);

        assert!(decode_gif_first_frame(&truncated).is_err());
        assert!(decode_gif_first_frame(&oversized).is_err());
    }
}
