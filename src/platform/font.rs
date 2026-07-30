//! Narrow Fontconfig and FreeType adapter used by the GLES text renderer.
//!
//! Fontconfig resolves families from the active user/system configuration; no
//! font path is baked into the application. FreeType owns face loading and
//! grayscale glyph rasterization on the single renderer thread.

use crate::ui::{FontFamily, LineMetrics};
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uchar, c_uint, c_void};
use std::ptr;

type FtError = c_int;
type FtLibrary = *mut c_void;
type FtFace = *mut FtFaceRec;
type FtSize = *mut FtSizeRec;

const FT_LOAD_RENDER: c_int = 0x4;
const FC_RESULT_MATCH: c_int = 0;
const FC_WEIGHT_MEDIUM: c_int = 100;

#[repr(C)]
struct FtVector {
    x: c_long,
    y: c_long,
}

#[repr(C)]
struct FtGeneric {
    data: *mut c_void,
    finalizer: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[repr(C)]
struct FtBbox {
    x_min: c_long,
    y_min: c_long,
    x_max: c_long,
    y_max: c_long,
}

#[repr(C)]
struct FtBitmap {
    rows: c_uint,
    width: c_uint,
    pitch: c_int,
    buffer: *mut c_uchar,
    num_grays: u16,
    pixel_mode: c_uchar,
    palette_mode: c_uchar,
    palette: *mut c_void,
}

#[repr(C)]
struct FtGlyphMetrics {
    width: c_long,
    height: c_long,
    hori_bearing_x: c_long,
    hori_bearing_y: c_long,
    hori_advance: c_long,
    vert_bearing_x: c_long,
    vert_bearing_y: c_long,
    vert_advance: c_long,
}

#[repr(C)]
struct FtGlyphSlotRec {
    library: FtLibrary,
    face: FtFace,
    next: *mut c_void,
    reserved: c_uint,
    generic: FtGeneric,
    metrics: FtGlyphMetrics,
    linear_hori_advance: c_long,
    linear_vert_advance: c_long,
    advance: FtVector,
    format: u32,
    bitmap: FtBitmap,
    bitmap_left: c_int,
    bitmap_top: c_int,
}

#[repr(C)]
struct FtFaceRec {
    num_faces: c_long,
    face_index: c_long,
    face_flags: c_long,
    style_flags: c_long,
    num_glyphs: c_long,
    family_name: *mut c_char,
    style_name: *mut c_char,
    num_fixed_sizes: c_int,
    available_sizes: *mut c_void,
    num_charmaps: c_int,
    charmaps: *mut c_void,
    generic: FtGeneric,
    bbox: FtBbox,
    units_per_em: u16,
    ascender: i16,
    descender: i16,
    height: i16,
    max_advance_width: i16,
    max_advance_height: i16,
    underline_position: i16,
    underline_thickness: i16,
    glyph: *mut FtGlyphSlotRec,
    size: FtSize,
}

#[repr(C)]
struct FtSizeMetrics {
    x_ppem: u16,
    y_ppem: u16,
    x_scale: c_long,
    y_scale: c_long,
    ascender: c_long,
    descender: c_long,
    height: c_long,
    max_advance: c_long,
}

#[repr(C)]
struct FtSizeRec {
    face: FtFace,
    generic: FtGeneric,
    metrics: FtSizeMetrics,
}

unsafe extern "C" {
    fn FcInit() -> c_int;
    fn FcPatternCreate() -> *mut c_void;
    fn FcPatternAddString(
        pattern: *mut c_void,
        object: *const c_char,
        value: *const c_uchar,
    ) -> c_int;
    fn FcPatternAddInteger(pattern: *mut c_void, object: *const c_char, value: c_int) -> c_int;
    fn FcConfigSubstitute(config: *mut c_void, pattern: *mut c_void, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(pattern: *mut c_void);
    fn FcFontMatch(config: *mut c_void, pattern: *mut c_void, result: *mut c_int) -> *mut c_void;
    fn FcPatternGetString(
        pattern: *mut c_void,
        object: *const c_char,
        index: c_int,
        value: *mut *mut c_uchar,
    ) -> c_int;
    fn FcPatternGetInteger(
        pattern: *mut c_void,
        object: *const c_char,
        index: c_int,
        value: *mut c_int,
    ) -> c_int;
    fn FcPatternDestroy(pattern: *mut c_void);

    fn FT_Init_FreeType(library: *mut FtLibrary) -> FtError;
    fn FT_Done_FreeType(library: FtLibrary) -> FtError;
    fn FT_New_Face(
        library: FtLibrary,
        path: *const c_char,
        face_index: c_long,
        face: *mut FtFace,
    ) -> FtError;
    fn FT_Done_Face(face: FtFace) -> FtError;
    fn FT_Set_Pixel_Sizes(face: FtFace, pixel_width: c_uint, pixel_height: c_uint) -> FtError;
    fn FT_Load_Char(face: FtFace, char_code: u64, load_flags: c_int) -> FtError;
}

#[link(name = "fontconfig")]
unsafe extern "C" {}

#[link(name = "freetype")]
unsafe extern "C" {}

/// Grayscale glyph pixels and placement data in physical pixels.
pub struct RasterizedGlyph {
    pub width: i32,
    pub height: i32,
    pub left: i32,
    pub top: i32,
    pub advance_x: i32,
    pub pixels: Vec<u8>,
}

struct Face {
    raw: FtFace,
    _path: CString,
}

impl Drop for Face {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `raw` is exclusively owned by this wrapper and was created by FT_New_Face.
            unsafe { FT_Done_Face(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

/// Renderer-thread font state with one resolved face per UI font role.
pub struct FontRasterizer {
    library: FtLibrary,
    system_ui: Face,
    symbols_nerd: Face,
}

impl FontRasterizer {
    /// Creates font faces from Fontconfig's current configuration.
    pub fn new() -> Result<Self, String> {
        // SAFETY: Fontconfig initialization is process-global and idempotent.
        if unsafe { FcInit() } == 0 {
            return Err("Fontconfig initialization failed".into());
        }
        let mut library = ptr::null_mut();
        // SAFETY: FreeType writes one initialized library pointer on success.
        if unsafe { FT_Init_FreeType(&mut library) } != 0 || library.is_null() {
            return Err("FreeType initialization failed".into());
        }
        let system_ui = match load_face(library, FontFamily::SystemUi) {
            Ok(face) => face,
            Err(error) => {
                // SAFETY: `library` was successfully initialized above and is no longer used.
                unsafe { FT_Done_FreeType(library) };
                return Err(error);
            }
        };
        let symbols_nerd = match load_face(library, FontFamily::SymbolsNerd) {
            Ok(face) => face,
            Err(error) => {
                drop(system_ui);
                // SAFETY: `library` was successfully initialized above and is no longer used.
                unsafe { FT_Done_FreeType(library) };
                return Err(error);
            }
        };
        Ok(Self {
            library,
            system_ui,
            symbols_nerd,
        })
    }

    /// Rasterizes one Unicode scalar using its selected face at `pixel_size`.
    pub fn rasterize(
        &mut self,
        family: FontFamily,
        codepoint: char,
        pixel_size: u32,
    ) -> Result<RasterizedGlyph, String> {
        let face = match family {
            FontFamily::SystemUi => self.system_ui.raw,
            FontFamily::SymbolsNerd => self.symbols_nerd.raw,
        };
        if pixel_size == 0 {
            return Err("font pixel size must be positive".into());
        }
        // SAFETY: Faces are owned by this single-threaded renderer; FreeType permits changing their active size here.
        if unsafe { FT_Set_Pixel_Sizes(face, 0, pixel_size) } != 0 {
            return Err("FreeType could not set the glyph pixel size".into());
        }
        // SAFETY: The selected face is live and `FT_LOAD_RENDER` asks FreeType for a grayscale bitmap in its glyph slot.
        if unsafe { FT_Load_Char(face, u32::from(codepoint).into(), FT_LOAD_RENDER) } != 0 {
            return Err(format!(
                "FreeType could not load glyph U+{:04X}",
                u32::from(codepoint)
            ));
        }
        // SAFETY: FT_Load_Char succeeded, so the face's public `glyph` slot is valid for this face until the next load.
        let slot = unsafe { (*face).glyph };
        if slot.is_null() {
            return Err("FreeType returned no glyph slot".into());
        }
        // SAFETY: The glyph slot remains valid until the next FreeType call using this face.
        let bitmap = unsafe { &(*slot).bitmap };
        if bitmap.pixel_mode != 2 {
            return Err("FreeType did not produce a grayscale glyph bitmap".into());
        }
        let width = i32::try_from(bitmap.width).map_err(|_| "glyph bitmap width overflows i32")?;
        let height = i32::try_from(bitmap.rows).map_err(|_| "glyph bitmap height overflows i32")?;
        let advance_x = unsafe { (*slot).advance.x / 64 };
        let advance_x = i32::try_from(advance_x).map_err(|_| "glyph advance overflows i32")?;
        let left = unsafe { (*slot).bitmap_left };
        let top = unsafe { (*slot).bitmap_top };
        let pixels = copy_bitmap(bitmap, width, height)?;
        Ok(RasterizedGlyph {
            width,
            height,
            left,
            top,
            advance_x,
            pixels,
        })
    }

    /// Measures the horizontal advance of one Unicode scalar in physical pixels.
    pub fn advance(
        &mut self,
        family: FontFamily,
        codepoint: char,
        pixel_size: u32,
    ) -> Result<i32, String> {
        let face = match family {
            FontFamily::SystemUi => self.system_ui.raw,
            FontFamily::SymbolsNerd => self.symbols_nerd.raw,
        };
        if pixel_size == 0 {
            return Err("font pixel size must be positive".into());
        }
        // SAFETY: The selected face is exclusively owned by this renderer thread.
        if unsafe { FT_Set_Pixel_Sizes(face, 0, pixel_size) } != 0 {
            return Err("FreeType could not set the glyph pixel size".into());
        }
        // SAFETY: The face is live; loading without rendering is sufficient for advance metrics.
        if unsafe { FT_Load_Char(face, u32::from(codepoint).into(), 0) } != 0 {
            return Err(format!(
                "FreeType could not load glyph U+{:04X}",
                u32::from(codepoint)
            ));
        }
        // SAFETY: A successful FT_Load_Char provides this face's live glyph slot.
        let slot = unsafe { (*face).glyph };
        if slot.is_null() {
            return Err("FreeType returned no glyph slot".into());
        }
        let advance = unsafe { (*slot).advance.x / 64 };
        i32::try_from(advance).map_err(|_| "glyph advance overflows i32".into())
    }

    /// Returns the active face's scaled vertical metrics in physical pixels.
    pub fn line_metrics(
        &mut self,
        family: FontFamily,
        pixel_size: u32,
    ) -> Result<LineMetrics, String> {
        let face = match family {
            FontFamily::SystemUi => self.system_ui.raw,
            FontFamily::SymbolsNerd => self.symbols_nerd.raw,
        };
        if pixel_size == 0 {
            return Err("font pixel size must be positive".into());
        }
        // SAFETY: The selected face is exclusively owned by this renderer thread.
        if unsafe { FT_Set_Pixel_Sizes(face, 0, pixel_size) } != 0 {
            return Err("FreeType could not set the font metrics size".into());
        }
        // SAFETY: A live FreeType face owns its active size for its complete lifetime.
        let size = unsafe { (*face).size };
        if size.is_null() {
            return Err("FreeType returned no active font size".into());
        }
        // SAFETY: `size` is the live active size owned by `face` above.
        let metrics = unsafe { &(*size).metrics };
        let ascender = fixed_26_6_to_pixels(metrics.ascender);
        let descender = fixed_26_6_to_pixels(metrics.descender);
        let line_height = fixed_26_6_to_pixels(metrics.height);
        if !ascender.is_finite()
            || !descender.is_finite()
            || !line_height.is_finite()
            || line_height <= 0.0
        {
            return Err("FreeType returned invalid font line metrics".into());
        }
        Ok(LineMetrics {
            ascender,
            descender,
            line_height,
        })
    }
}

fn fixed_26_6_to_pixels(value: c_long) -> f32 {
    value as f32 / 64.0
}

impl Drop for FontRasterizer {
    fn drop(&mut self) {
        // Explicitly free faces first: struct fields otherwise drop after `Drop::drop`,
        // which would make their FreeType library lifetime invalid.
        drop(std::mem::replace(
            &mut self.system_ui,
            Face {
                raw: ptr::null_mut(),
                _path: CString::default(),
            },
        ));
        drop(std::mem::replace(
            &mut self.symbols_nerd,
            Face {
                raw: ptr::null_mut(),
                _path: CString::default(),
            },
        ));
        if !self.library.is_null() {
            // SAFETY: This wrapper initialized and exclusively owns the FreeType library.
            unsafe { FT_Done_FreeType(self.library) };
        }
    }
}

fn load_face(library: FtLibrary, family: FontFamily) -> Result<Face, String> {
    let family_name = match family {
        FontFamily::SystemUi => system_ui_family(read_system_ui_font().as_deref()),
        FontFamily::SymbolsNerd => "Symbols Nerd Font".into(),
    };
    let family_name = CString::new(family_name).map_err(|_| "font family contains a NUL byte")?;
    let weight = font_weight(family);
    let (path, index) = match match_font(&family_name, weight) {
        Ok(face) => face,
        Err(_) if family == FontFamily::SystemUi => match_font(c"sans-serif", weight)?,
        Err(error) => return Err(error),
    };
    let mut raw = ptr::null_mut();
    // SAFETY: Fontconfig returned a NUL-terminated font path and face index; `library` is live.
    if unsafe { FT_New_Face(library, path.as_ptr(), c_long::from(index), &mut raw) } != 0
        || raw.is_null()
    {
        return Err(format!(
            "FreeType could not open the {} face",
            family_label(family)
        ));
    }
    Ok(Face { raw, _path: path })
}

fn read_system_ui_font() -> Option<String> {
    super::settings::string(c"org.gnome.desktop.interface", c"font-name")
}

fn system_ui_family(description: Option<&str>) -> String {
    description
        .and_then(font_family_from_description)
        .unwrap_or_else(|| "sans-serif".into())
}

const fn font_weight(family: FontFamily) -> Option<c_int> {
    match family {
        FontFamily::SystemUi => Some(FC_WEIGHT_MEDIUM),
        FontFamily::SymbolsNerd => None,
    }
}

fn font_family_from_description(description: &str) -> Option<String> {
    let mut words = description.split_whitespace().collect::<Vec<_>>();
    let size = words.pop()?.parse::<f32>().ok()?;
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    while words.last().is_some_and(|word| is_style_word(word)) {
        words.pop();
    }
    (!words.is_empty()).then(|| words.join(" "))
}

fn is_style_word(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "thin"
            | "extralight"
            | "ultralight"
            | "light"
            | "book"
            | "regular"
            | "normal"
            | "medium"
            | "demi"
            | "semibold"
            | "demibold"
            | "bold"
            | "extrabold"
            | "ultrabold"
            | "black"
            | "heavy"
            | "italic"
            | "oblique"
            | "condensed"
            | "narrow"
    )
}

fn match_font(family: &CStr, weight: Option<c_int>) -> Result<(CString, c_int), String> {
    // SAFETY: Fontconfig allocates the pattern and all subsequent calls use it only until destruction below.
    let pattern = unsafe { FcPatternCreate() };
    if pattern.is_null() {
        return Err("Fontconfig could not allocate a match pattern".into());
    }
    // SAFETY: The C strings are static and valid; Fontconfig copies the requested family into the pattern.
    if unsafe { FcPatternAddString(pattern, c"family".as_ptr(), family.as_ptr().cast()) } == 0 {
        // SAFETY: This is the sole owner of the pattern.
        unsafe { FcPatternDestroy(pattern) };
        return Err("Fontconfig could not set the requested font family".into());
    }
    if let Some(weight) = weight
        && unsafe { FcPatternAddInteger(pattern, c"weight".as_ptr(), weight) } == 0
    {
        // SAFETY: This is the sole owner of the pattern.
        unsafe { FcPatternDestroy(pattern) };
        return Err("Fontconfig could not set the requested font weight".into());
    }
    // SAFETY: The pattern is mutable and valid for matching.
    unsafe {
        FcConfigSubstitute(ptr::null_mut(), pattern, 0);
        FcDefaultSubstitute(pattern);
    }
    let mut result = -1;
    // SAFETY: Fontconfig returns a new matched pattern which we destroy after extracting copied metadata.
    let matched = unsafe { FcFontMatch(ptr::null_mut(), pattern, &mut result) };
    // SAFETY: This is the sole owner of the request pattern.
    unsafe { FcPatternDestroy(pattern) };
    if matched.is_null() || result != FC_RESULT_MATCH {
        return Err(format!(
            "Fontconfig could not resolve {}",
            family.to_string_lossy()
        ));
    }
    let mut raw_path = ptr::null_mut();
    let mut index = 0;
    // SAFETY: `matched` stays alive while extracting its file path and face index.
    let path_result = unsafe { FcPatternGetString(matched, c"file".as_ptr(), 0, &mut raw_path) };
    // SAFETY: `matched` stays alive while extracting its face index.
    let index_result = unsafe { FcPatternGetInteger(matched, c"index".as_ptr(), 0, &mut index) };
    if path_result != FC_RESULT_MATCH || index_result != FC_RESULT_MATCH || raw_path.is_null() {
        // SAFETY: This is the sole owner of the matched pattern.
        unsafe { FcPatternDestroy(matched) };
        return Err("Fontconfig match did not include a font file and face index".into());
    }
    // FreeType needs the path after the Fontconfig pattern is destroyed, so copy it.
    // SAFETY: Fontconfig guarantees a NUL-terminated file path in a successful match.
    let path = unsafe { CStr::from_ptr(raw_path.cast()) }.to_owned();
    // SAFETY: The copied path no longer references this pattern.
    unsafe { FcPatternDestroy(matched) };
    Ok((path, index))
}

fn copy_bitmap(bitmap: &FtBitmap, width: i32, height: i32) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Ok(Vec::new());
    }
    if bitmap.buffer.is_null() {
        return Err("FreeType returned a glyph bitmap without pixels".into());
    }
    let pitch = usize::try_from(bitmap.pitch.unsigned_abs())
        .map_err(|_| "glyph bitmap pitch overflows usize")?;
    let width_usize = usize::try_from(width).map_err(|_| "glyph width is negative")?;
    if pitch < width_usize {
        return Err("FreeType returned an invalid glyph bitmap pitch".into());
    }
    let height_usize = usize::try_from(height).map_err(|_| "glyph height is negative")?;
    let mut pixels = Vec::with_capacity(
        width_usize
            .checked_mul(height_usize)
            .ok_or("glyph bitmap is too large")?,
    );
    for row in 0..height_usize {
        let source_row = if bitmap.pitch >= 0 {
            row
        } else {
            height_usize - 1 - row
        };
        // SAFETY: FreeType owns at least `rows * abs(pitch)` bytes; each row slice is bounded by validated width.
        let source = unsafe {
            std::slice::from_raw_parts(bitmap.buffer.add(source_row * pitch), width_usize)
        };
        pixels.extend_from_slice(source);
    }
    Ok(pixels)
}

fn family_label(family: FontFamily) -> &'static str {
    match family {
        FontFamily::SystemUi => "the system UI font",
        FontFamily::SymbolsNerd => "Symbols Nerd Font",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FC_WEIGHT_MEDIUM, fixed_26_6_to_pixels, font_family_from_description, font_weight,
        system_ui_family,
    };
    use crate::ui::FontFamily;

    #[test]
    fn converts_freetype_26_6_line_metrics_to_physical_pixels() {
        assert_eq!(fixed_26_6_to_pixels(704), 11.0);
        assert_eq!(fixed_26_6_to_pixels(-192), -3.0);
    }

    #[test]
    fn parses_system_font_names_with_spaces_styles_and_numeric_suffixes() {
        assert_eq!(
            font_family_from_description("Cantarell 11").as_deref(),
            Some("Cantarell")
        );
        assert_eq!(
            font_family_from_description("Source Sans Pro Semibold 10.5").as_deref(),
            Some("Source Sans Pro")
        );
        assert_eq!(
            font_family_from_description("Noto Sans CJK JP 11").as_deref(),
            Some("Noto Sans CJK JP")
        );
        assert_eq!(
            font_family_from_description("Source Sans 3 Bold 12").as_deref(),
            Some("Source Sans 3")
        );
    }

    #[test]
    fn falls_back_for_missing_or_malformed_system_font_descriptions() {
        for description in [
            None,
            Some(""),
            Some("Cantarell"),
            Some("Cantarell 0"),
            Some("Bold 11"),
        ] {
            assert_eq!(system_ui_family(description), "sans-serif");
        }
    }

    #[test]
    fn requests_fontconfig_medium_weight_only_for_system_ui_text() {
        assert_eq!(font_weight(FontFamily::SystemUi), Some(FC_WEIGHT_MEDIUM));
        assert_eq!(FC_WEIGHT_MEDIUM, 100);
        assert_eq!(font_weight(FontFamily::SymbolsNerd), None);
    }
}
