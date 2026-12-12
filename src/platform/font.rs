//! Narrow Pango/PangoCairo text adapter used by the GLES renderer.
//!
//! This module owns text shaping, text-specific Cairo operations, and font fallback
//! policy. Shared Cairo image-surface and context ABI lives in `platform::cairo`.
//! Pango resolves the requested family and its system fallback chain, while Cairo
//! produces bounded grayscale-alpha bitmaps on the renderer thread.

use super::cairo::{CairoContext, Context, ImageSurface};
use crate::shared::ui::{
    Color, ConstrainedTextGeometry, CursorStop, FontStack, FontWeight, LineCursorStop, LineMetrics,
    TextAlignment, TextCursorMap, TextLineGeometry, TextOverflow, Tint, VisibleTextSegment,
};
use std::ffi::{c_char, c_double, c_int, c_uint, c_void};
use std::ops::Range;

const PANGO_SCALE: i32 = 1024;
const PANGO_ALIGN_LEFT: c_int = 0;
const PANGO_ALIGN_CENTER: c_int = 1;
const PANGO_ALIGN_RIGHT: c_int = 2;
const PANGO_ELLIPSIZE_NONE: c_int = 0;
const PANGO_ELLIPSIZE_MIDDLE: c_int = 2;
const PANGO_ELLIPSIZE_END: c_int = 3;
const PANGO_ANALYSIS_FLAG_IS_ELLIPSIS: u8 = 1 << 1;
#[cfg(test)]
const PANGO_ANALYSIS_FLAG_NEED_HYPHEN: u8 = 1 << 2;
const CAIRO_FORMAT_ARGB32: c_int = 0;
const CAIRO_FORMAT_A8: c_int = 2;
const CAIRO_OPERATOR_CLEAR: c_int = 0;
const CAIRO_OPERATOR_OVER: c_int = 2;
const MAX_TEXT_TEXTURE_DIMENSION: i32 = 4096;
const MAX_TEXT_TEXTURE_BYTES: usize = 16 * 1024 * 1024;

#[repr(C)]
struct PangoRectangle {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
}

#[repr(C)]
struct PangoLayout {
    _private: [u8; 0],
}

#[repr(C)]
struct PangoAttrList {
    _private: [u8; 0],
}

/// The head of every `PangoAttribute`, which is the part callers are meant to fill in.
///
/// Pango documents these three as the public prefix of the struct — a class pointer it owns and
/// the byte range the attribute covers — and every constructor returns one with the range set to
/// the whole text. Declared as a prefix rather than the whole struct because the tail differs per
/// attribute kind and nothing here reads it.
#[repr(C)]
struct PangoAttribute {
    klass: *const c_void,
    start_index: c_uint,
    end_index: c_uint,
}

#[repr(C)]
struct PangoFontDescription {
    _private: [u8; 0],
}

#[repr(C)]
struct PangoFontMap {
    _private: [u8; 0],
}

#[repr(C)]
struct PangoFontFamily {
    _private: [u8; 0],
}

#[repr(C)]
struct PangoLayoutLine {
    _private: [u8; 0],
}

#[repr(C)]
struct PangoLayoutIter {
    _private: [u8; 0],
}

#[repr(C)]
struct PangoAnalysis {
    shape_engine: *mut c_void,
    lang_engine: *mut c_void,
    font: *mut c_void,
    level: u8,
    gravity: u8,
    flags: u8,
    script: u8,
    language: *mut c_void,
    extra_attrs: *mut c_void,
}

#[repr(C)]
struct PangoItem {
    offset: c_int,
    length: c_int,
    num_chars: c_int,
    analysis: PangoAnalysis,
}

#[repr(C)]
struct PangoGlyphItem {
    item: *mut PangoItem,
    glyphs: *mut c_void,
    y_offset: c_int,
    start_x_offset: c_int,
    end_x_offset: c_int,
}

#[repr(transparent)]
struct PangoLogAttr(u32);

impl PangoLogAttr {
    // Linux Pango exposes these guint bitfields in pango-break.h.
    const CURSOR_POSITION: u32 = 1 << 4;
    const WORD_START: u32 = 1 << 5;
    const WORD_END: u32 = 1 << 6;

    fn cursor_position(&self) -> bool {
        self.0 & Self::CURSOR_POSITION != 0
    }

    fn word_boundary(&self) -> bool {
        self.0 & (Self::WORD_START | Self::WORD_END) != 0
    }
}

const fn analysis_run_is_visible(flags: u8) -> bool {
    flags & PANGO_ANALYSIS_FLAG_IS_ELLIPSIS == 0
}

unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);

    fn pango_cairo_create_layout(context: *mut CairoContext) -> *mut PangoLayout;
    fn pango_cairo_update_layout(context: *mut CairoContext, layout: *mut PangoLayout);
    fn pango_cairo_show_layout(context: *mut CairoContext, layout: *mut PangoLayout);
    fn pango_attr_list_new() -> *mut PangoAttrList;
    fn pango_attr_list_unref(list: *mut PangoAttrList);
    fn pango_attr_list_insert(list: *mut PangoAttrList, attribute: *mut PangoAttribute);
    fn pango_attr_foreground_new(red: u16, green: u16, blue: u16) -> *mut PangoAttribute;
    fn pango_layout_set_attributes(layout: *mut PangoLayout, attributes: *mut PangoAttrList);
    fn pango_layout_set_text(layout: *mut PangoLayout, text: *const c_char, length: c_int);
    fn pango_layout_set_font_description(
        layout: *mut PangoLayout,
        description: *const PangoFontDescription,
    );
    fn pango_layout_set_width(layout: *mut PangoLayout, width: c_int);
    fn pango_layout_set_alignment(layout: *mut PangoLayout, alignment: c_int);
    fn pango_layout_set_ellipsize(layout: *mut PangoLayout, ellipsize: c_int);
    fn pango_layout_set_single_paragraph_mode(layout: *mut PangoLayout, setting: c_int);
    fn pango_layout_set_height(layout: *mut PangoLayout, height: c_int);
    fn pango_layout_get_pixel_extents(
        layout: *mut PangoLayout,
        ink_rect: *mut PangoRectangle,
        logical_rect: *mut PangoRectangle,
    );
    fn pango_layout_get_baseline(layout: *mut PangoLayout) -> c_int;
    fn pango_layout_get_line_count(layout: *mut PangoLayout) -> c_int;
    fn pango_layout_get_log_attrs_readonly(
        layout: *mut PangoLayout,
        n_attrs: *mut c_int,
    ) -> *const PangoLogAttr;
    fn pango_layout_get_cursor_pos(
        layout: *mut PangoLayout,
        index: c_int,
        strong_pos: *mut PangoRectangle,
        weak_pos: *mut PangoRectangle,
    );
    fn pango_layout_move_cursor_visually(
        layout: *mut PangoLayout,
        strong: c_int,
        old_index: c_int,
        old_trailing: c_int,
        direction: c_int,
        new_index: *mut c_int,
        new_trailing: *mut c_int,
    );
    fn pango_layout_get_line_readonly(
        layout: *mut PangoLayout,
        line: c_int,
    ) -> *mut PangoLayoutLine;
    fn pango_layout_get_iter(layout: *mut PangoLayout) -> *mut PangoLayoutIter;
    fn pango_layout_iter_free(iter: *mut PangoLayoutIter);
    fn pango_layout_iter_get_line_readonly(iter: *mut PangoLayoutIter) -> *mut PangoLayoutLine;
    fn pango_layout_iter_get_line_extents(
        iter: *mut PangoLayoutIter,
        ink_rect: *mut PangoRectangle,
        logical_rect: *mut PangoRectangle,
    );
    fn pango_layout_iter_get_baseline(iter: *mut PangoLayoutIter) -> c_int;
    fn pango_layout_iter_next_line(iter: *mut PangoLayoutIter) -> c_int;
    fn pango_layout_iter_get_run_readonly(iter: *mut PangoLayoutIter) -> *mut PangoGlyphItem;
    fn pango_layout_iter_next_run(iter: *mut PangoLayoutIter) -> c_int;
    fn pango_layout_line_get_start_index(line: *mut PangoLayoutLine) -> c_int;
    fn pango_layout_line_get_length(line: *mut PangoLayoutLine) -> c_int;
    fn pango_layout_line_index_to_x(
        line: *mut PangoLayoutLine,
        index: c_int,
        trailing: c_int,
        x_pos: *mut c_int,
    );
    fn pango_layout_line_get_x_ranges(
        line: *mut PangoLayoutLine,
        start_index: c_int,
        end_index: c_int,
        ranges: *mut *mut c_int,
        n_ranges: *mut c_int,
    );
    fn g_free(memory: *mut c_void);

    fn pango_font_description_from_string(description: *const c_char) -> *mut PangoFontDescription;
    fn pango_font_description_free(description: *mut PangoFontDescription);
    fn pango_font_description_set_weight(description: *mut PangoFontDescription, weight: c_int);
    fn pango_font_description_set_absolute_size(
        description: *mut PangoFontDescription,
        size: c_double,
    );
    fn pango_cairo_font_map_get_default() -> *mut PangoFontMap;
    fn pango_font_map_list_families(
        fontmap: *mut PangoFontMap,
        families: *mut *mut *mut PangoFontFamily,
        n_families: *mut c_int,
    );
    fn pango_font_family_get_name(family: *mut PangoFontFamily) -> *const c_char;

    fn cairo_set_operator(context: *mut CairoContext, operator: c_int);
    fn cairo_paint(context: *mut CairoContext);
    fn cairo_set_source_rgba(
        context: *mut CairoContext,
        red: c_double,
        green: c_double,
        blue: c_double,
        alpha: c_double,
    );
    fn cairo_move_to(context: *mut CairoContext, x: c_double, y: c_double);
}

#[link(name = "pangocairo-1.0")]
unsafe extern "C" {}

#[link(name = "pango-1.0")]
unsafe extern "C" {}

#[link(name = "gobject-2.0")]
unsafe extern "C" {}

#[link(name = "glib-2.0")]
unsafe extern "C" {}

/// A Pango attribute list owned for as long as the layout is being built.
///
/// `pango_layout_set_attributes` takes its own reference rather than the caller's, so the list
/// still has to be released here — and inserting an attribute hands it to the list, which is why
/// nothing below frees an attribute itself.
struct AttrListOwner {
    raw: *mut PangoAttrList,
}

impl AttrListOwner {
    fn new() -> Option<Self> {
        // SAFETY: Pango returns a list owned by this caller, or null if it could not allocate.
        let raw = unsafe { pango_attr_list_new() };
        (!raw.is_null()).then_some(Self { raw })
    }

    /// Colours one byte range of the layout's text.
    ///
    /// Skips the range rather than narrowing it. Pango carries a byte index in a `guint`, and a
    /// `usize` that does not fit does not become a smaller range — it becomes a *different* one,
    /// pointing at bytes nobody asked about. Losing the colour draws a link in the body's own ink,
    /// which still opens; keeping a truncated one paints the wrong words in the right colour.
    ///
    /// Checked before anything is allocated, because an attribute is owned by this caller until
    /// `insert` takes it: returning after allocating one would leak it.
    ///
    /// An attribute Pango could not allocate is skipped for the same reason. Refusing to draw the
    /// notification at all would be a worse answer to being out of memory than one word in the
    /// wrong colour.
    fn tint(&self, tint: Tint) {
        let (Ok(start), Ok(end)) = (c_uint::try_from(tint.start), c_uint::try_from(tint.end))
        else {
            return;
        };
        let component = |value: f32| (value.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
        // SAFETY: Pango returns an attribute owned by this caller; its first three fields are the
        // documented public prefix, and `insert` takes ownership of what it is given.
        unsafe {
            let attribute = pango_attr_foreground_new(
                component(tint.color.red),
                component(tint.color.green),
                component(tint.color.blue),
            );
            if attribute.is_null() {
                return;
            }
            (*attribute).start_index = start;
            (*attribute).end_index = end;
            pango_attr_list_insert(self.raw, attribute);
        }
    }
}

impl Drop for AttrListOwner {
    fn drop(&mut self) {
        // SAFETY: `raw` is a live list this owner allocated and hands to nobody else.
        unsafe { pango_attr_list_unref(self.raw) };
    }
}

/// Complete physical-pixel text-run inputs used for Pango shaping.
#[derive(Debug, Clone, Copy)]
pub struct TextRunRequest<'a> {
    pub content: &'a str,
    pub font_stack: FontStack,
    pub pixel_size: u32,
    pub maximum_width: Option<i32>,
    /// How many lines the run may occupy. One is the historical single-line behaviour.
    pub maximum_lines: u16,
    pub alignment: TextAlignment,
    pub overflow: TextOverflow,
    pub weight: FontWeight,
    /// The run's text color. Only a color-promoted run reads it: its opaque rgb is baked into
    /// the bitmap for the glyphs no color font paints itself. Alpha is never baked — the
    /// renderer applies it at draw time — and shaping never reads any of it, so measurement
    /// stays color-independent.
    pub color: Color,
    /// Byte ranges of `content` drawn in ink of their own. A run with any of these bakes its
    /// colours into the bitmap, because a coverage mask carries one colour and these are several.
    pub tints: &'a [Tint],
}

/// How `RasterizedText::pixels` are encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextPixelFormat {
    /// One coverage byte per pixel, tinted with the run color at draw time.
    Alpha,
    /// Four premultiplied RGBA bytes per pixel, carrying the glyphs' own colors.
    Rgba,
}

impl TextPixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Alpha => 1,
            Self::Rgba => 4,
        }
    }
}

/// How much a shaped run paints, and where it paints it relative to its own baseline.
///
/// Only the tests that hold the shell's marks to their boxes ask for this — the renderer gets
/// the same numbers back from the bitmap it was going to draw anyway.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InkExtents {
    pub width: i32,
    pub height: i32,
    /// The ink's top, measured from the baseline — negative for everything that sits above it.
    pub offset_y: i32,
}

/// A cropped text bitmap and its placement relative to its baseline.
pub struct RasterizedText {
    pub width: i32,
    pub height: i32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub format: TextPixelFormat,
    pub pixels: Vec<u8>,
}

/// Whether Pango plausibly resolves part of this run to a color emoji font.
///
/// The ranges are deliberately broad, because a false positive is harmless by construction: a
/// promoted glyph no color font paints is painted by Cairo with the source color, which the
/// rasterizer sets to the exact run color, so the drawn pixels match the tinted alpha path —
/// only the cache keying and texture format differ. A false negative, by contrast, tints an
/// emoji into a flat silhouette, so uncertainty resolves toward promotion.
pub fn is_color_promoted(content: &str) -> bool {
    content.chars().any(|character| {
        matches!(
            character,
            // Mahjong tiles through symbols, pictographs, and Symbols Extended-A.
            '\u{1F000}'..='\u{1FAFF}'
            // Miscellaneous symbols and dingbats: hearts, weather, hands, scissors.
            | '\u{2600}'..='\u{27BF}'
            // Miscellaneous symbols and arrows: the emoji-presentation stars and circles.
            | '\u{2B00}'..='\u{2BFF}'
            // Miscellaneous technical: watch, hourglass, media controls.
            | '\u{2300}'..='\u{23FF}'
            // Variation selector-16 requests emoji presentation for its base character.
            | '\u{FE0F}'
        )
    })
}

/// Upper bound on font families returned to UI selectors.
const MAX_INSTALLED_FAMILIES: usize = 2048;

/// Enumerates installed Pango font families suitable as a UI text family, sorted alphabetically.
pub(crate) fn installed_families() -> Vec<String> {
    // SAFETY: `pango_cairo_font_map_get_default` returns a borrowed singleton owned by Pango.
    let font_map = unsafe { pango_cairo_font_map_get_default() };
    if font_map.is_null() {
        return Vec::new();
    }
    let mut raw_families: *mut *mut PangoFontFamily = std::ptr::null_mut();
    let mut count: c_int = 0;
    // SAFETY: `font_map` is live and both output pointers reference initialized stack locals.
    // Pango allocates the pointer array (container transfer); caller frees only the array via
    // `g_free`, never the individual `PangoFontFamily` elements.
    unsafe {
        pango_font_map_list_families(font_map, &mut raw_families, &mut count);
    }
    if raw_families.is_null() || count <= 0 {
        if !raw_families.is_null() {
            // SAFETY: Pango allocated `raw_families` with GLib's allocator.
            unsafe { g_free(raw_families.cast()) };
        }
        return Vec::new();
    }

    let len = usize::try_from(count)
        .unwrap_or(0)
        .min(MAX_INSTALLED_FAMILIES);
    let mut seen = std::collections::HashSet::with_capacity(len);
    let mut out = Vec::with_capacity(len);
    for index in 0..len {
        // SAFETY: `index < len <= count` within the array Pango returned.
        let family = unsafe { *raw_families.add(index) };
        if family.is_null() {
            continue;
        }
        // SAFETY: `family` is a valid borrowed `PangoFontFamily` returning a NUL-terminated name.
        let name_ptr = unsafe { pango_font_family_get_name(family) };
        if name_ptr.is_null() {
            continue;
        }
        // SAFETY: `name_ptr` is non-null and NUL-terminated for the lifetime of `family`.
        let Ok(raw_name) = unsafe { std::ffi::CStr::from_ptr(name_ptr) }.to_str() else {
            continue;
        };
        let Ok(Some(clean)) = crate::features::lockscreen::config::sanitize_font_family(raw_name)
        else {
            continue;
        };
        if is_symbol_only_family(&clean) {
            continue;
        }
        let key = clean.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(clean);
        }
    }
    // SAFETY: frees only the container array allocated by `pango_font_map_list_families`.
    unsafe { g_free(raw_families.cast()) };

    out.sort_by(|left, right| {
        left.to_ascii_lowercase()
            .cmp(&right.to_ascii_lowercase())
            .then_with(|| left.cmp(right))
    });
    out
}

fn is_symbol_only_family(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("symbols nerd font") || lower == "noto color emoji"
}

/// Renderer-thread Pango text state.
pub struct FontRasterizer {
    ui_desc: std::ffi::CString,
    symbols_desc: std::ffi::CString,
}

impl FontRasterizer {
    /// Creates the renderer-local Pango adapter using Rhyven's default font stack.
    #[cfg(test)]
    pub fn new() -> Result<Self, String> {
        Self::with_ui_font_family(None)
    }

    /// Creates the renderer-local Pango adapter with an optional custom UI font family.
    pub(crate) fn with_ui_font_family(ui_font_family: Option<String>) -> Result<Self, String> {
        let ui_desc = build_font_description_cstr(FontStack::UI, ui_font_family.as_deref())?;
        let symbols_desc =
            build_font_description_cstr(FontStack::SYMBOLS, ui_font_family.as_deref())?;
        Ok(Self {
            ui_desc,
            symbols_desc,
        })
    }

    /// Replaces the custom UI font family (`None` restores Rhyven's default stack).
    pub(crate) fn set_ui_font_family(&mut self, ui_font_family: Option<String>) {
        if let (Ok(ui_desc), Ok(symbols_desc)) = (
            build_font_description_cstr(FontStack::UI, ui_font_family.as_deref()),
            build_font_description_cstr(FontStack::SYMBOLS, ui_font_family.as_deref()),
        ) {
            self.ui_desc = ui_desc;
            self.symbols_desc = symbols_desc;
        }
    }

    fn description_cstr(
        &self,
        font_stack: FontStack,
    ) -> Result<std::borrow::Cow<'_, std::ffi::CStr>, String> {
        if font_stack == FontStack::UI {
            Ok(std::borrow::Cow::Borrowed(self.ui_desc.as_c_str()))
        } else if font_stack == FontStack::SYMBOLS {
            Ok(std::borrow::Cow::Borrowed(self.symbols_desc.as_c_str()))
        } else {
            build_font_description_cstr(font_stack, None).map(std::borrow::Cow::Owned)
        }
    }

    /// Shapes and rasterizes a complete UTF-8 run into a bounded bitmap. A run without a
    /// plausible color glyph keeps the historical grayscale-alpha path byte for byte; a
    /// color-promoted run is painted in full color so emoji keep their native palette.
    pub fn rasterize(&mut self, request: TextRunRequest<'_>) -> Result<RasterizedText, String> {
        let layout = self.create_layout(request)?;
        let (ink, _) = layout.pixel_extents();
        let baseline = layout.baseline_pixels()?;
        // Tints force the same choice a color font does, and for the same reason: one coverage
        // byte per pixel can be tinted with one color at draw time, and a run with a link in it
        // is two.
        let format = if is_color_promoted(request.content) || !request.tints.is_empty() {
            TextPixelFormat::Rgba
        } else {
            TextPixelFormat::Alpha
        };
        if ink.width <= 0 || ink.height <= 0 {
            return Ok(RasterizedText {
                width: 0,
                height: 0,
                offset_x: ink.x,
                offset_y: ink.y - baseline,
                format,
                pixels: Vec::new(),
            });
        }
        validate_bitmap_bounds(ink.width, ink.height, format.bytes_per_pixel())?;
        let surface = ImageSurface::new(cairo_format(format), ink.width, ink.height)?;
        let context = Context::new(&surface)?;
        // SAFETY: The context and layout are live; translating by the ink origin crops the layout exactly.
        unsafe {
            cairo_set_operator(context.as_raw(), CAIRO_OPERATOR_CLEAR);
            cairo_paint(context.as_raw());
            cairo_set_operator(context.as_raw(), CAIRO_OPERATOR_OVER);
            // A promoted run bakes its opaque rgb so the glyphs no color font paints match
            // the tinted alpha path exactly. The run alpha stays with the renderer, which
            // applies it at draw time for both formats — baking it too would apply it twice.
            match format {
                TextPixelFormat::Alpha => {
                    cairo_set_source_rgba(context.as_raw(), 1.0, 1.0, 1.0, 1.0)
                }
                TextPixelFormat::Rgba => cairo_set_source_rgba(
                    context.as_raw(),
                    f64::from(request.color.red),
                    f64::from(request.color.green),
                    f64::from(request.color.blue),
                    1.0,
                ),
            }
            cairo_move_to(context.as_raw(), -f64::from(ink.x), -f64::from(ink.y));
            pango_cairo_update_layout(context.as_raw(), layout.raw);
            pango_cairo_show_layout(context.as_raw(), layout.raw);
        }
        context.check_status()?;
        let pixels = match format {
            TextPixelFormat::Alpha => surface.copy_alpha_pixels(ink.width, ink.height)?,
            TextPixelFormat::Rgba => surface.copy_rgba_pixels(ink.width, ink.height)?,
        };
        Ok(RasterizedText {
            width: ink.width,
            height: ink.height,
            offset_x: ink.x,
            offset_y: ink.y - baseline,
            format,
            pixels,
        })
    }

    /// Actual UTF-8 byte ranges for Pango's wrapped lines, without retaining the native layout.
    pub(crate) fn wrapped_line_ranges(
        &mut self,
        request: TextRunRequest<'_>,
    ) -> Result<Vec<std::ops::Range<usize>>, String> {
        let text = request.content;
        let layout = self.create_layout(request)?;
        let iter = LayoutIterOwner::new(layout.raw)?;
        let mut ranges = Vec::new();
        loop {
            // SAFETY: iter and its layout remain live; Pango owns the borrowed current line.
            let line = unsafe { pango_layout_iter_get_line_readonly(iter.raw) };
            if line.is_null() {
                break;
            }
            let start = usize::try_from(unsafe { pango_layout_line_get_start_index(line) })
                .map_err(|_| "invalid wrapped line start")?;
            let length = usize::try_from(unsafe { pango_layout_line_get_length(line) })
                .map_err(|_| "invalid wrapped line length")?;
            let end = start
                .checked_add(length)
                .filter(|end| *end <= text.len())
                .ok_or("invalid wrapped line range")?;
            if !text.is_char_boundary(start)
                || !text.is_char_boundary(end)
                || ranges.len() > text.len()
            {
                return Err("invalid wrapped line boundaries".into());
            }
            ranges.push(start..end);
            // SAFETY: advancing this owned iterator neither frees the layout nor its text.
            if unsafe { pango_layout_iter_next_line(iter.raw) } == 0 {
                break;
            }
        }
        Ok(ranges)
    }

    /// How many lines the run wraps onto, never more than its own line budget.
    ///
    /// The budget is what makes this answerable: asking an unbounded layout how tall a hostile
    /// body would be invites an arbitrarily large answer, so the caller asks "up to how many"
    /// and a run that fills the budget is simply reported as full.
    pub fn line_count(&mut self, request: TextRunRequest<'_>) -> Result<u16, String> {
        let layout = self.create_layout(request)?;
        // SAFETY: the layout is live and Pango only reads it.
        let lines = unsafe { pango_layout_get_line_count(layout.raw) };
        u16::try_from(lines.max(1)).map_err(|_| "Pango returned an unusable line count".into())
    }

    /// Produces renderer-owned shaped cursor data for one unconstrained editable line.
    pub fn cursor_map(
        &mut self,
        request: TextRunRequest<'_>,
        revision: u64,
        selection: Option<Range<usize>>,
    ) -> Result<TextCursorMap, String> {
        let layout = self.create_layout(request)?;
        layout.cursor_map(request.content, revision, selection)
    }

    /// Tail-only editing needs one shaped stop, not visual navigation for every character.
    pub(crate) fn tail_cursor_x(&mut self, request: TextRunRequest<'_>) -> Result<f32, String> {
        self.create_layout(request)?
            .strong_cursor_x(request.content.len())
    }

    /// Produces visible, byte-indexed line geometry for the exact constrained layout rasterized
    /// by [`Self::rasterize`].
    pub fn constrained_geometry(
        &mut self,
        request: TextRunRequest<'_>,
    ) -> Result<ConstrainedTextGeometry, String> {
        let layout = self.create_layout(request)?;
        layout.constrained_geometry(request.content)
    }

    /// Returns Pango's logical single-line metrics for the requested font.
    pub fn line_metrics(&mut self, request: TextRunRequest<'_>) -> Result<LineMetrics, String> {
        let layout = self.create_layout(request)?;
        let (_, logical) = layout.pixel_extents();
        let baseline = layout.baseline_pixels()?;
        let logical_bottom = logical
            .y
            .checked_add(logical.height)
            .ok_or("Pango returned overflowing line metrics")?;
        let metrics = LineMetrics {
            ascender: (baseline - logical.y) as f32,
            descender: (baseline - logical_bottom) as f32,
            line_height: logical.height as f32,
        };
        metrics
            .is_valid()
            .then_some(metrics)
            .ok_or("Pango returned invalid line metrics".into())
    }

    /// Returns the logical width of one shaped run, in pixels.
    pub fn run_width(&mut self, request: TextRunRequest<'_>) -> Result<f32, String> {
        let layout = self.create_layout(request)?;
        let (_, logical) = layout.pixel_extents();
        Ok(logical.width as f32)
    }

    /// How far above the baseline this run's ink is centered.
    ///
    /// The anchor that puts a run's actual pixels on a box's center line — the same center the
    /// shell's marks are composed to, since a mark is cropped to its ink and centered. Centering
    /// the font's declared line instead leaves text and marks on two different centers whenever
    /// the font's metrics and its ink disagree, which is the misalignment every icon-font bar
    /// ends up hand-tuning; centering declared metrics that lie is only as good as the lie.
    ///
    /// Ask it about a run whose ink is stable across what will actually be drawn — the digits,
    /// for a row of readings — and it is also an anchor nothing jumps on.
    pub fn run_ink_center(&mut self, request: TextRunRequest<'_>) -> Result<f32, String> {
        let layout = self.create_layout(request)?;
        let (ink, _) = layout.pixel_extents();
        let baseline = layout.baseline_pixels()?;
        // Ink y runs downward from the layout origin; the baseline sits below the ink of
        // anything that stands on it, so this is positive for digits.
        Ok(baseline as f32 - (ink.y as f32 + ink.height as f32 * 0.5))
    }

    /// The ink one shaped run actually paints, without painting it.
    ///
    /// The same numbers [`rasterize`](Self::rasterize) reports alongside its bitmap, for a caller
    /// that only needs to know how large a mark is and where it sits: a surface, a paint and a
    /// pixel copy are most of that call's cost and none of this answer.
    #[cfg(test)]
    pub fn ink_extents(&mut self, request: TextRunRequest<'_>) -> Result<InkExtents, String> {
        let layout = self.create_layout(request)?;
        let (ink, _) = layout.pixel_extents();
        let baseline = layout.baseline_pixels()?;
        Ok(InkExtents {
            width: ink.width,
            height: ink.height,
            offset_y: ink.y - baseline,
        })
    }

    fn create_layout(&self, request: TextRunRequest<'_>) -> Result<LayoutOwner, String> {
        if request.pixel_size == 0 {
            return Err("font pixel size must be positive".into());
        }
        let text = std::ffi::CString::new(request.content)
            .map_err(|_| "text runs cannot contain NUL bytes")?;
        let surface = ImageSurface::new(CAIRO_FORMAT_A8, 1, 1)?;
        let context = Context::new(&surface)?;
        // SAFETY: The Cairo context is live and Pango returns a GObject owned by the caller.
        let raw = unsafe { pango_cairo_create_layout(context.as_raw()) };
        if raw.is_null() {
            return Err("Pango could not create a text layout".into());
        }
        let layout = LayoutOwner { raw };
        let families = self.description_cstr(request.font_stack)?;
        let description =
            FontDescription::from_cstr(&families, request.pixel_size, request.weight)?;
        // SAFETY: All pointers remain valid for these calls; Pango copies text and font description values.
        unsafe {
            pango_layout_set_text(layout.raw, text.as_ptr(), -1);
            pango_layout_set_font_description(layout.raw, description.raw);
            pango_layout_set_single_paragraph_mode(
                layout.raw,
                single_paragraph(request.maximum_lines),
            );
            pango_layout_set_alignment(layout.raw, pango_alignment(request.alignment));
            pango_layout_set_ellipsize(layout.raw, pango_ellipsize(request.overflow));
            pango_layout_set_width(layout.raw, pango_width(request.maximum_width)?);
            // A negative height is a line count to Pango: the run wraps onto at most that many
            // lines and the overflow policy applies to the last one.
            //
            // The budget is only honoured while ellipsization is on. With PANGO_ELLIPSIZE_NONE
            // Pango silently ignores it and lays out every line the text needs, which overflows
            // whatever the caller reserved. A multi-line run therefore has to accept an
            // ellipsis; a caller that wants none must shorten the text itself.
            pango_layout_set_height(layout.raw, -pango_lines(request.maximum_lines));
        }
        // Colour attributes carry no metrics, so every measurement path shares this one layout
        // builder unchanged: a link is the same width as the words it is made of.
        if !request.tints.is_empty()
            && let Some(attributes) = AttrListOwner::new()
        {
            for tint in request.tints {
                attributes.tint(*tint);
            }
            // SAFETY: both pointers are live, and Pango takes its own reference to the list —
            // which `attributes` releases when it goes out of scope at the end of this block.
            unsafe { pango_layout_set_attributes(layout.raw, attributes.raw) };
        }
        Ok(layout)
    }
}

trait TextPixels {
    fn copy_alpha_pixels(&self, width: i32, height: i32) -> Result<Vec<u8>, String>;
    fn copy_rgba_pixels(&self, width: i32, height: i32) -> Result<Vec<u8>, String>;
}

impl TextPixels for ImageSurface {
    fn copy_alpha_pixels(&self, width: i32, height: i32) -> Result<Vec<u8>, String> {
        let (source, stride) = self.rows(height)?;
        let width = usize::try_from(width).map_err(|_| "text bitmap width is negative")?;
        let height = usize::try_from(height).map_err(|_| "text bitmap height is negative")?;
        if stride < width {
            return Err("Cairo returned an invalid alpha image surface".into());
        }
        let mut pixels = Vec::with_capacity(
            width
                .checked_mul(height)
                .ok_or("text bitmap is too large")?,
        );
        for row in source.chunks_exact(stride) {
            pixels.extend_from_slice(&row[..width]);
        }
        Ok(pixels)
    }

    fn copy_rgba_pixels(&self, width: i32, height: i32) -> Result<Vec<u8>, String> {
        let (source, stride) = self.rows(height)?;
        let width = usize::try_from(width).map_err(|_| "text bitmap width is negative")?;
        let height = usize::try_from(height).map_err(|_| "text bitmap height is negative")?;
        convert_argb32_rows_to_rgba(source, width, height, stride)
    }
}

/// Repacks Cairo's premultiplied ARGB32 rows into tightly packed premultiplied RGBA bytes.
///
/// Cairo stores each pixel as one native-endian 32-bit word with alpha in the top byte, so
/// reading through `u32::from_ne_bytes` extracts the channels correctly on either endianness;
/// on little-endian machines this is the documented B, G, R, A byte order with R and B swapped.
fn convert_argb32_rows_to_rgba(
    source: &[u8],
    width: usize,
    height: usize,
    stride: usize,
) -> Result<Vec<u8>, String> {
    let row_bytes = width.checked_mul(4).ok_or("text bitmap is too large")?;
    let source_len = stride
        .checked_mul(height)
        .ok_or("text bitmap is too large")?;
    if stride < row_bytes || source.len() < source_len {
        return Err("Cairo returned an invalid color image surface".into());
    }
    let mut pixels = Vec::with_capacity(
        row_bytes
            .checked_mul(height)
            .ok_or("text bitmap is too large")?,
    );
    for row in source.chunks_exact(stride).take(height) {
        for pixel in row[..row_bytes].as_chunks::<4>().0 {
            let word = u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
            pixels.push((word >> 16) as u8);
            pixels.push((word >> 8) as u8);
            pixels.push(word as u8);
            pixels.push((word >> 24) as u8);
        }
    }
    Ok(pixels)
}

/// What a text rasterization owes on top of the shared context: a failure that names this
/// module's job rather than Cairo's, since a status checked after drawing is a render that went
/// wrong and not a context that could not be made.
trait RasterStatus {
    fn check_status(&self) -> Result<(), String>;
}

impl RasterStatus for Context {
    fn check_status(&self) -> Result<(), String> {
        self.is_ok()
            .then_some(())
            .ok_or_else(|| "Cairo failed while rasterizing text".into())
    }
}

struct LayoutOwner {
    raw: *mut PangoLayout,
}

impl LayoutOwner {
    fn constrained_geometry(&self, text: &str) -> Result<ConstrainedTextGeometry, String> {
        let mut byte_offsets: Vec<usize> = text.char_indices().map(|(index, _)| index).collect();
        byte_offsets.push(text.len());
        let mut attr_count = 0;
        // SAFETY: `raw` is live; Pango retains ownership of the readonly attributes.
        let attrs = unsafe { pango_layout_get_log_attrs_readonly(self.raw, &mut attr_count) };
        let attr_count =
            usize::try_from(attr_count).map_err(|_| "Pango returned invalid log attributes")?;
        if attrs.is_null() || attr_count < byte_offsets.len() {
            return Err("Pango returned incomplete log attributes".into());
        }
        // SAFETY: Pango reports `attr_count` live entries for this unchanged layout.
        let attrs = unsafe { std::slice::from_raw_parts(attrs, attr_count) };
        let visible_ranges = self.visible_ranges(text.len())?;
        let iter = LayoutIterOwner::new(self.raw)?;
        let mut lines = Vec::new();
        loop {
            // SAFETY: `iter.raw` is live and points at the current line.
            let line = unsafe { pango_layout_iter_get_line_readonly(iter.raw) };
            if line.is_null() {
                break;
            }
            // SAFETY: the line belongs to this unchanged layout.
            let start = unsafe { pango_layout_line_get_start_index(line) };
            let length = unsafe { pango_layout_line_get_length(line) };
            let start =
                usize::try_from(start).map_err(|_| "Pango returned an invalid line start")?;
            let length =
                usize::try_from(length).map_err(|_| "Pango returned an invalid line length")?;
            let end = start
                .checked_add(length)
                .filter(|&end| end <= text.len())
                .ok_or("Pango returned an invalid line range")?;
            if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                return Err("Pango returned a line outside UTF-8 boundaries".into());
            }
            let mut logical = PangoRectangle {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            };
            // SAFETY: `iter.raw` is live and `logical` is writable.
            unsafe {
                pango_layout_iter_get_line_extents(iter.raw, std::ptr::null_mut(), &mut logical)
            };
            // SAFETY: `iter.raw` is live and names the same current line.
            let baseline = unsafe { pango_layout_iter_get_baseline(iter.raw) };
            let mut stops = Vec::new();
            for (character, &byte) in byte_offsets.iter().enumerate() {
                if byte < start || byte > end {
                    continue;
                }
                if !visible_ranges
                    .iter()
                    .any(|range| range.start <= byte && byte <= range.end)
                {
                    continue;
                }
                let attr = &attrs[character];
                if byte != start && byte != end && !attr.cursor_position() {
                    continue;
                }
                let index = c_int::try_from(byte).map_err(|_| "text index exceeds Pango limits")?;
                let mut x = 0;
                // SAFETY: the line is live, `index` lies on it, and `x` is writable.
                unsafe { pango_layout_line_index_to_x(line, index, 0, &mut x) };
                let stop = LineCursorStop {
                    byte,
                    x: x as f32 / PANGO_SCALE as f32,
                };
                // Ellipsized bytes collapse to one cursor position. Keeping only the first makes
                // the collapsed tail non-visible while retaining the ellipsis boundary itself.
                if stops
                    .last()
                    .is_none_or(|previous: &LineCursorStop| previous.x != stop.x)
                {
                    stops.push(stop);
                }
            }
            let segments = stops
                .windows(2)
                .filter_map(|pair| {
                    let left = pair[0];
                    let right = pair[1];
                    (left.byte < right.byte
                        && left.x != right.x
                        && visible_ranges
                            .iter()
                            .any(|range| range.start <= left.byte && right.byte <= range.end))
                    .then_some(VisibleTextSegment {
                        bytes: left.byte..right.byte,
                        x: left.x.min(right.x)..left.x.max(right.x),
                    })
                })
                .collect();
            if !stops.is_empty() {
                lines.push(TextLineGeometry {
                    top: logical.y as f32 / PANGO_SCALE as f32,
                    bottom: logical.y.saturating_add(logical.height) as f32 / PANGO_SCALE as f32,
                    baseline: baseline as f32 / PANGO_SCALE as f32,
                    stops,
                    segments,
                });
            }
            // SAFETY: `iter.raw` is live; zero means the current line was the last one.
            if unsafe { pango_layout_iter_next_line(iter.raw) } == 0 {
                break;
            }
        }
        Ok(ConstrainedTextGeometry::from_shaped(text.len(), lines))
    }

    fn visible_ranges(&self, text_len: usize) -> Result<Vec<Range<usize>>, String> {
        let iter = LayoutIterOwner::new(self.raw)?;
        let mut ranges = Vec::new();
        loop {
            // SAFETY: `iter.raw` is live. A null run is the visual end of a line.
            let run = unsafe { pango_layout_iter_get_run_readonly(iter.raw) };
            if let Some(run) = unsafe { run.as_ref() }
                && let Some(item) = unsafe { run.item.as_ref() }
                && analysis_run_is_visible(item.analysis.flags)
            {
                let start = usize::try_from(item.offset)
                    .map_err(|_| "Pango returned an invalid visible run start")?;
                let length = usize::try_from(item.length)
                    .map_err(|_| "Pango returned an invalid visible run length")?;
                let end = start
                    .checked_add(length)
                    .filter(|&end| end <= text_len)
                    .ok_or("Pango returned an invalid visible run range")?;
                ranges.push(start..end);
            }
            // SAFETY: `iter.raw` is live; zero means there is no later run.
            if unsafe { pango_layout_iter_next_run(iter.raw) } == 0 {
                break;
            }
        }
        Ok(ranges)
    }

    fn cursor_map(
        &self,
        text: &str,
        revision: u64,
        selection: Option<Range<usize>>,
    ) -> Result<TextCursorMap, String> {
        let mut byte_offsets: Vec<usize> = text.char_indices().map(|(index, _)| index).collect();
        byte_offsets.push(text.len());
        let mut attr_count = 0;
        // SAFETY: `raw` is live; Pango retains ownership of the readonly attributes.
        let attrs = unsafe { pango_layout_get_log_attrs_readonly(self.raw, &mut attr_count) };
        let attr_count =
            usize::try_from(attr_count).map_err(|_| "Pango returned invalid log attributes")?;
        if attrs.is_null() || attr_count < byte_offsets.len() {
            return Err("Pango returned incomplete log attributes".into());
        }
        // SAFETY: Pango reports `attr_count` live entries for this unchanged layout.
        let attrs = unsafe { std::slice::from_raw_parts(attrs, attr_count) };
        let mut stops = Vec::with_capacity(byte_offsets.len());
        let mut words = Vec::with_capacity(byte_offsets.len());
        for (character, &byte) in byte_offsets.iter().enumerate() {
            let attr = &attrs[character];
            if character == 0 || byte == text.len() || attr.cursor_position() {
                let x = self.strong_cursor_x(byte)?;
                let (visual_left, visual_right) = self.visual_moves(text, byte)?;
                stops.push(CursorStop {
                    byte,
                    strong_x: x,
                    visual_left,
                    visual_right,
                });
            }
            if character == 0 || byte == text.len() || attr.word_boundary() {
                words.push(byte);
            }
        }
        stops.sort_by_key(|stop| stop.byte);
        stops.dedup_by_key(|stop| stop.byte);
        words.sort_unstable();
        words.dedup();
        let selection_intervals = selection
            .as_ref()
            .map(|range| self.selection_intervals(range.clone()))
            .transpose()?
            .unwrap_or_default();
        Ok(TextCursorMap::from_shaped(
            revision,
            text.len(),
            stops,
            words,
            selection,
            selection_intervals,
        ))
    }

    fn strong_cursor_x(&self, byte: usize) -> Result<f32, String> {
        let mut strong = PangoRectangle {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let index = c_int::try_from(byte).map_err(|_| "text index exceeds Pango limits")?;
        // SAFETY: `raw` is live and `strong` is writable.
        unsafe { pango_layout_get_cursor_pos(self.raw, index, &mut strong, std::ptr::null_mut()) };
        Ok(strong.x as f32 / PANGO_SCALE as f32)
    }

    fn visual_moves(&self, text: &str, byte: usize) -> Result<(usize, usize), String> {
        let index = c_int::try_from(byte).map_err(|_| "text index exceeds Pango limits")?;
        let move_one = |direction| {
            let mut next = index;
            let mut trailing = 0;
            // SAFETY: `raw` is live and both output pointers are writable.
            unsafe {
                pango_layout_move_cursor_visually(
                    self.raw,
                    1,
                    index,
                    0,
                    direction,
                    &mut next,
                    &mut trailing,
                )
            };
            normalize_pango_index(text, next, trailing).unwrap_or(byte)
        };
        Ok((move_one(-1), move_one(1)))
    }

    fn selection_intervals(&self, selection: Range<usize>) -> Result<Vec<Range<f32>>, String> {
        // SAFETY: `raw` is a live layout whose first line remains valid for this query.
        let line = unsafe { pango_layout_get_line_readonly(self.raw, 0) };
        if line.is_null() {
            return Ok(Vec::new());
        }
        let start =
            c_int::try_from(selection.start).map_err(|_| "selection exceeds Pango limits")?;
        let end = c_int::try_from(selection.end).map_err(|_| "selection exceeds Pango limits")?;
        let mut ranges = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: The line belongs to this unchanged layout and Pango allocates `ranges` for g_free.
        unsafe { pango_layout_line_get_x_ranges(line, start, end, &mut ranges, &mut count) };
        let count =
            usize::try_from(count).map_err(|_| "Pango returned invalid selection ranges")?;
        if ranges.is_null() || count == 0 {
            return Ok(Vec::new());
        }
        // SAFETY: Pango returned `count * 2` integer endpoints in its allocated result.
        let endpoints = unsafe { std::slice::from_raw_parts(ranges, count.saturating_mul(2)) };
        let result = endpoints
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let start = pair[0] as f32 / PANGO_SCALE as f32;
                let end = pair[1] as f32 / PANGO_SCALE as f32;
                start.min(end)..start.max(end)
            })
            .collect();
        // SAFETY: `ranges` was allocated by Pango/GLib for this call.
        unsafe { g_free(ranges.cast()) };
        Ok(result)
    }

    fn pixel_extents(&self) -> (PangoRectangle, PangoRectangle) {
        let mut ink = PangoRectangle {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let mut logical = PangoRectangle {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        // SAFETY: `raw` is a live Pango layout and both output rectangles are writable.
        unsafe { pango_layout_get_pixel_extents(self.raw, &mut ink, &mut logical) };
        (ink, logical)
    }

    fn baseline_pixels(&self) -> Result<i32, String> {
        // SAFETY: `raw` is a live Pango layout.
        let baseline = unsafe { pango_layout_get_baseline(self.raw) };
        baseline
            .checked_div(PANGO_SCALE)
            .ok_or("Pango returned an invalid baseline".to_string())
    }
}

struct LayoutIterOwner {
    raw: *mut PangoLayoutIter,
}

impl LayoutIterOwner {
    fn new(layout: *mut PangoLayout) -> Result<Self, String> {
        // SAFETY: `layout` is live and Pango returns an iterator owned by the caller.
        let raw = unsafe { pango_layout_get_iter(layout) };
        (!raw.is_null())
            .then_some(Self { raw })
            .ok_or_else(|| "Pango could not iterate the text layout".into())
    }
}

impl Drop for LayoutIterOwner {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: this wrapper owns the iterator returned by Pango.
            unsafe { pango_layout_iter_free(self.raw) };
        }
    }
}

fn normalize_pango_index(text: &str, index: c_int, trailing: c_int) -> Option<usize> {
    let index = usize::try_from(index).ok()?;
    if index > text.len() || !text.is_char_boundary(index) {
        return None;
    }
    let mut byte = index;
    for _ in 0..trailing.max(0) {
        byte = next_char_boundary(text, byte)?;
    }
    Some(byte)
}

fn next_char_boundary(text: &str, byte: usize) -> Option<usize> {
    text.get(byte..)?
        .chars()
        .next()
        .map(|character| byte + character.len_utf8())
}

impl Drop for LayoutOwner {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Pango layouts are GObjects and this wrapper owns one reference.
            unsafe { g_object_unref(self.raw.cast()) };
        }
    }
}

struct FontDescription {
    raw: *mut PangoFontDescription,
}

fn build_font_description_string(font_stack: FontStack, ui_font_family: Option<&str>) -> String {
    let Some(custom) = ui_font_family
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return font_stack.families().join(", ");
    };
    if font_stack == FontStack::UI {
        format!("{custom}, Symbols Nerd Font, sans-serif")
    } else if font_stack == FontStack::SYMBOLS {
        format!("Symbols Nerd Font, {custom}, sans-serif")
    } else {
        font_stack.families().join(", ")
    }
}

fn build_font_description_cstr(
    font_stack: FontStack,
    ui_font_family: Option<&str>,
) -> Result<std::ffi::CString, String> {
    let description = build_font_description_string(font_stack, ui_font_family);
    std::ffi::CString::new(description).map_err(|_| "font stack contains a NUL byte".into())
}

impl FontDescription {
    #[cfg(test)]
    fn new(
        font_stack: FontStack,
        ui_font_family: Option<&str>,
        pixel_size: u32,
        weight: FontWeight,
    ) -> Result<Self, String> {
        let description = build_font_description_cstr(font_stack, ui_font_family)?;
        Self::from_cstr(&description, pixel_size, weight)
    }

    fn from_cstr(
        description: &std::ffi::CStr,
        pixel_size: u32,
        weight: FontWeight,
    ) -> Result<Self, String> {
        // Everything fallible is settled before Pango allocates, so no early return can leave the
        // description without the owner that frees it.
        let size = pango_absolute_size(pixel_size)?;
        // SAFETY: Pango parses the copied comma-separated description and returns owned memory.
        let raw = unsafe { pango_font_description_from_string(description.as_ptr()) };
        if raw.is_null() {
            return Err("Pango could not create a font description".into());
        }
        // SAFETY: `raw` is live and Pango updates only this owned description.
        unsafe {
            pango_font_description_set_weight(raw, weight.pango_weight() as c_int);
            pango_font_description_set_absolute_size(raw, size);
        }
        Ok(Self { raw })
    }
}

impl Drop for FontDescription {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: This wrapper exclusively owns the Pango font description.
            unsafe { pango_font_description_free(self.raw) };
        }
    }
}

/// A pixel size in Pango units, refused when it does not fit the `int` Pango keeps sizes in.
fn pango_absolute_size(pixel_size: u32) -> Result<c_double, String> {
    let size = pixel_size
        .checked_mul(PANGO_SCALE as u32)
        .ok_or("font size is too large")?;
    let size = i32::try_from(size).map_err(|_| "font size is too large")?;
    Ok(c_double::from(size))
}

fn pango_width(maximum_width: Option<i32>) -> Result<i32, String> {
    let Some(width) = maximum_width else {
        return Ok(-1);
    };
    if width <= 0 {
        return Err("text width constraint must be positive".into());
    }
    width
        .checked_mul(PANGO_SCALE)
        .ok_or_else(|| "text width constraint is too large".into())
}

const fn pango_alignment(alignment: TextAlignment) -> c_int {
    match alignment {
        TextAlignment::Start => PANGO_ALIGN_LEFT,
        TextAlignment::Center => PANGO_ALIGN_CENTER,
        TextAlignment::End => PANGO_ALIGN_RIGHT,
    }
}

/// Zero would mean "no height limit" to Pango, so an unset budget still means one line.
/// Whether the run is forced onto one paragraph. A single-line run must be, so that an embedded
/// newline cannot silently make it taller than its caller reserved space for. A run allowed to
/// wrap must not be, or the paragraph break it was given would be ignored.
const fn single_paragraph(maximum_lines: u16) -> c_int {
    if maximum_lines <= 1 { 1 } else { 0 }
}

const fn pango_lines(maximum_lines: u16) -> c_int {
    if maximum_lines < 1 {
        1
    } else {
        maximum_lines as c_int
    }
}

const fn pango_ellipsize(overflow: TextOverflow) -> c_int {
    match overflow {
        TextOverflow::Clip => PANGO_ELLIPSIZE_NONE,
        TextOverflow::EndEllipsis => PANGO_ELLIPSIZE_END,
        TextOverflow::MiddleEllipsis => PANGO_ELLIPSIZE_MIDDLE,
    }
}

fn validate_bitmap_bounds(width: i32, height: i32, bytes_per_pixel: usize) -> Result<(), String> {
    if width > MAX_TEXT_TEXTURE_DIMENSION || height > MAX_TEXT_TEXTURE_DIMENSION {
        return Err("shaped text exceeds the texture dimension limit".into());
    }
    let bytes = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(bytes_per_pixel))
        .filter(|&bytes| bytes <= MAX_TEXT_TEXTURE_BYTES)
        .ok_or("shaped text exceeds the texture byte limit")?;
    let _ = bytes;
    Ok(())
}

const fn cairo_format(format: TextPixelFormat) -> c_int {
    match format {
        TextPixelFormat::Alpha => CAIRO_FORMAT_A8,
        TextPixelFormat::Rgba => CAIRO_FORMAT_ARGB32,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn authentication_wrapping_preserves_actual_pango_utf8_line_ranges() {
        use super::*;
        let input = "A long Unicode message: 界 é 🔒 repeated without losing its end.".repeat(12);
        let mut fonts = FontRasterizer::new().unwrap();
        let ranges = fonts
            .wrapped_line_ranges(TextRunRequest {
                content: &input,
                font_stack: FontStack::UI,
                pixel_size: 14,
                maximum_width: Some(120),
                maximum_lines: 4097,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
                weight: FontWeight::Medium,
                color: Color::TRANSPARENT,
                tints: &[],
            })
            .unwrap();
        assert!(ranges.len() > 1);
        let rebuilt: String = ranges
            .into_iter()
            .map(|range| input.get(range).unwrap())
            .collect();
        assert_eq!(rebuilt, input);
    }
    use super::{
        FontRasterizer, PANGO_ANALYSIS_FLAG_IS_ELLIPSIS, PANGO_ANALYSIS_FLAG_NEED_HYPHEN,
        TextPixelFormat, TextRunRequest, analysis_run_is_visible, convert_argb32_rows_to_rgba,
        is_color_promoted, pango_absolute_size, pango_alignment, pango_lines, pango_width,
    };
    use crate::shared::ui::{Color, FontStack, FontWeight, TextAlignment, TextOverflow, Tint};

    #[test]
    fn text_pixel_copy_rejects_rows_outside_its_cairo_surface() {
        use super::{CAIRO_FORMAT_A8, CAIRO_FORMAT_ARGB32, ImageSurface, TextPixels};
        let alpha = ImageSurface::new(CAIRO_FORMAT_A8, 2, 2).unwrap();
        let color = ImageSurface::new(CAIRO_FORMAT_ARGB32, 2, 2).unwrap();
        assert_eq!(alpha.copy_alpha_pixels(2, 2).unwrap(), vec![0; 4]);
        assert_eq!(color.copy_rgba_pixels(2, 2).unwrap(), vec![0; 16]);
        assert!(alpha.copy_alpha_pixels(2, 3).is_err());
        assert!(color.copy_rgba_pixels(2, 3).is_err());
    }

    #[test]
    fn end_alignment_maps_to_pango_right() {
        assert_eq!(pango_alignment(TextAlignment::End), 2);
    }

    #[test]
    fn converts_a_pixel_constraint_to_pango_units() {
        assert_eq!(pango_width(Some(88)), Ok(88 * 1024));
        assert_eq!(pango_width(None), Ok(-1));
        assert!(pango_width(Some(0)).is_err());
    }

    #[test]
    fn a_pixel_size_converts_to_pango_units_up_to_the_i32_boundary() {
        assert_eq!(
            pango_absolute_size(2_097_151),
            Ok(f64::from(2_097_151 * 1024))
        );
        assert!(pango_absolute_size(2_097_152).is_err());
        assert!(pango_absolute_size(u32::MAX).is_err());
    }

    #[test]
    fn an_oversized_font_description_is_refused() {
        use super::FontDescription;
        assert!(
            FontDescription::new(FontStack::UI, None, 2_097_152, FontWeight::default()).is_err()
        );
        assert!(FontDescription::new(FontStack::UI, None, 16, FontWeight::default()).is_ok());
    }

    #[test]
    fn custom_ui_font_preserves_symbols_and_avoids_emoji_digit_hijack() {
        use super::{build_font_description_string, installed_families};
        assert_eq!(
            build_font_description_string(FontStack::UI, None),
            "sans-serif, Symbols Nerd Font"
        );
        assert_eq!(
            build_font_description_string(FontStack::UI, Some("Inter")),
            "Inter, Symbols Nerd Font, sans-serif"
        );
        assert_eq!(
            build_font_description_string(FontStack::SYMBOLS, Some("Inter")),
            "Symbols Nerd Font, Inter, sans-serif"
        );

        let mut default_rasterizer = FontRasterizer::with_ui_font_family(None).unwrap();
        let mut missing_rasterizer =
            FontRasterizer::with_ui_font_family(Some("RhyvenNonexistentFontFamilyXYZ".to_owned()))
                .unwrap();
        let request = || TextRunRequest {
            content: "08:24",
            font_stack: FontStack::UI,
            pixel_size: 16,
            weight: FontWeight::Semibold,
            maximum_width: None,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
            color: Color::srgb8(255, 255, 255),
            tints: &[],
        };
        let default_width = default_rasterizer.rasterize(request()).unwrap().width;
        let fallback_width = missing_rasterizer.rasterize(request()).unwrap().width;
        assert!(
            (default_width - fallback_width).abs() <= 1,
            "missing custom font must fall back to sans-serif digits, not wide emoji digits: default={default_width}, fallback={fallback_width}"
        );

        let families = installed_families();
        assert!(
            !families
                .iter()
                .any(|name| name.eq_ignore_ascii_case("Symbols Nerd Font"))
        );
        assert!(
            families
                .windows(2)
                .all(|pair| { pair[0].to_ascii_lowercase() <= pair[1].to_ascii_lowercase() })
        );
    }

    #[test]
    fn pango_rasterizes_a_mixed_unicode_run_with_one_stack() {
        let Ok(mut fonts) = FontRasterizer::new() else {
            return;
        };
        let request = TextRunRequest {
            weight: FontWeight::default(),
            content: "office \u{f002} e\u{301} \u{1f642} \u{0644}\u{0627}",
            font_stack: FontStack::UI,
            pixel_size: 16,
            maximum_width: Some(240),
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
            color: Color::srgb8(255, 255, 255),
            tints: &[],
        };
        let raster = fonts
            .rasterize(request)
            .expect("local stack should rasterize shaped text");
        assert!(!raster.pixels.is_empty());
    }

    #[test]
    fn a_line_budget_wraps_the_run_instead_of_ellipsizing_it() {
        let Ok(mut fonts) = FontRasterizer::new() else {
            return;
        };
        let run = |maximum_lines: u16| TextRunRequest {
            weight: FontWeight::default(),
            content: "a paragraph long enough that it cannot possibly fit on one narrow line",
            font_stack: FontStack::UI,
            pixel_size: 16,
            maximum_width: Some(120),
            maximum_lines,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
            color: Color::srgb8(255, 255, 255),
            tints: &[],
        };

        let single = fonts.rasterize(run(1)).expect("one line rasterizes");
        let double = fonts.rasterize(run(2)).expect("two lines rasterize");
        let quadruple = fonts.rasterize(run(4)).expect("four lines rasterize");

        // A taller bitmap is the observable proof that the budget reached Pango: the same text
        // at the same width now occupies more lines rather than being cut at the first.
        assert!(double.height > single.height);
        assert!(quadruple.height > double.height);
        assert!(single.width <= 120 && double.width <= 120);
    }

    #[test]
    fn a_zero_line_budget_still_means_one_line() {
        // Zero would tell Pango "no height limit", which is the opposite of a tight budget.
        assert_eq!(pango_lines(0), 1);
        assert_eq!(pango_lines(1), 1);
        assert_eq!(pango_lines(3), 3);
    }

    #[test]
    fn ellipsis_runs_are_hidden_without_hiding_runs_that_need_a_hyphen() {
        assert!(!analysis_run_is_visible(PANGO_ANALYSIS_FLAG_IS_ELLIPSIS));
        assert!(analysis_run_is_visible(PANGO_ANALYSIS_FLAG_NEED_HYPHEN));
    }

    /// The digits' ink centers a real distance above the baseline, for a face that exists.
    ///
    /// Digits stand on the baseline and reach toward the cap height, so their ink's center is
    /// above it — by more than nothing and less than the size. Zero would mean the measurement
    /// never reached the ink, and every reading on the bar would fall back to the budget forever
    /// while claiming to be measured.
    #[test]
    fn the_digits_ink_centers_above_the_baseline_and_within_the_size() {
        let mut fonts = FontRasterizer::new().expect("font rasterizer should initialize");
        let offset = fonts
            .run_ink_center(TextRunRequest {
                weight: FontWeight::default(),
                content: "0123456789",
                font_stack: FontStack::UI,
                pixel_size: 16,
                maximum_width: None,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::Clip,
                color: Color::srgb8(255, 255, 255),
                tints: &[],
            })
            .expect("a line has metrics");
        assert!(
            offset > 0.0,
            "digit ink stands above the baseline: {offset}"
        );
        assert!(offset < 16.0, "and within the size: {offset}");
    }

    #[test]
    fn constrained_geometry_distinguishes_lines_and_hides_ellipsized_text() {
        let mut fonts = FontRasterizer::new().expect("font rasterizer should initialize");
        let content = "first second third fourth fifth sixth seventh eighth ninth tenth";
        let request = |maximum_lines| TextRunRequest {
            weight: FontWeight::default(),
            content,
            font_stack: FontStack::UI,
            pixel_size: 16,
            maximum_width: Some(80),
            maximum_lines,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
            color: Color::srgb8(255, 255, 255),
            tints: &[],
        };

        let all = fonts
            .constrained_geometry(request(10))
            .expect("multiline geometry");
        let lines = all.range_spans(0..content.len());
        assert!(lines.len() >= 3, "paragraph used {} lines", lines.len());
        let x = lines[0].x.start + 1.0;
        assert_ne!(
            all.pointer_byte(x, (lines[0].top + lines[0].bottom) * 0.5),
            all.pointer_byte(x, (lines[1].top + lines[1].bottom) * 0.5)
        );
        let third_byte = all
            .pointer_byte(
                lines[2].x.start + 1.0,
                (lines[2].top + lines[2].bottom) * 0.5,
            )
            .expect("third line is hit-testable");
        assert!(third_byte > 0);

        let clipped = fonts
            .constrained_geometry(request(2))
            .expect("ellipsized geometry");
        let tail = content.find("ninth").expect("tail start")..content.len();
        assert!(clipped.range_spans(tail).is_empty());
    }

    #[test]
    fn constrained_geometry_keeps_multibyte_ranges_on_utf8_boundaries() {
        let mut fonts = FontRasterizer::new().expect("font rasterizer should initialize");
        let content = "éclair\n链接";
        let geometry = fonts
            .constrained_geometry(TextRunRequest {
                weight: FontWeight::default(),
                content,
                font_stack: FontStack::UI,
                pixel_size: 16,
                maximum_width: Some(120),
                maximum_lines: 2,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
                color: Color::srgb8(255, 255, 255),
                tints: &[],
            })
            .expect("UTF-8 geometry");
        let link = content.find('链').expect("link start")..content.len();
        let spans = geometry.range_spans(link.clone());
        assert_eq!(spans.len(), 1);
        let byte = geometry
            .pointer_byte(
                (spans[0].x.start + spans[0].x.end) * 0.5,
                (spans[0].top + spans[0].bottom) * 0.5,
            )
            .expect("visible UTF-8 byte");
        assert!(content.is_char_boundary(byte));
        assert!(link.contains(&byte));
    }

    #[test]
    fn pango_reports_valid_ui_line_metrics_at_16px() {
        let mut fonts = FontRasterizer::new().expect("font rasterizer should initialize");
        let metrics = fonts
            .line_metrics(TextRunRequest {
                weight: FontWeight::default(),
                content: "Ag",
                font_stack: FontStack::UI,
                pixel_size: 16,
                maximum_width: None,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::Clip,
                color: Color::srgb8(255, 255, 255),
                tints: &[],
            })
            .expect("UI font metrics should be available");

        assert!(metrics.is_valid());
    }

    #[test]
    fn a_long_body_reports_past_the_collapsed_budget() {
        // What decides whether a notification offers to open is the difference between its real
        // line count and the three a collapsed card shows. A measurement capped at three cannot
        // express it, and this is the only place that can prove the cap is actually higher —
        // Pango decides where the lines break, not this crate.
        let mut fonts = FontRasterizer::new().expect("font rasterizer should initialize");
        let paragraph = "This sentence exists to wrap. ".repeat(20);

        let counted = fonts
            .line_count(TextRunRequest {
                weight: FontWeight::default(),
                content: &paragraph,
                font_stack: FontStack::UI,
                pixel_size: 13,
                maximum_width: Some(280),
                maximum_lines: 12,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
                color: Color::srgb8(255, 255, 255),
                tints: &[],
            })
            .expect("a wrapped paragraph should measure");

        assert!(counted > 3, "measured {counted} lines");
        assert!(counted <= 12, "measured {counted} lines");
    }

    #[test]
    fn plain_and_private_use_runs_stay_tintable() {
        assert!(!is_color_promoted("office 12:45"));
        // Private-use-area symbol glyphs are exactly the runs that must keep taking the run
        // color, or every icon glyph would freeze at whatever color it was first drawn in.
        assert!(!is_color_promoted("\u{f002} \u{e5c8}"));
        assert!(!is_color_promoted(""));
    }

    #[test]
    fn emoji_and_emoji_presentation_runs_promote_to_native_color() {
        assert!(is_color_promoted("Build passed \u{1f642}"));
        // A dingbat heart and a keycap both render through the color emoji font, the keycap
        // only because variation selector-16 asks for emoji presentation.
        assert!(is_color_promoted("\u{2764}\u{fe0f}"));
        assert!(is_color_promoted("1\u{fe0f}\u{20e3}"));
    }

    #[test]
    fn argb32_conversion_honours_stride_and_swaps_red_and_blue() {
        // Two rows of two pixels with four padding bytes of stride per row. Each word is a
        // premultiplied 0xAARRGGBB pixel; conversion only reorders channels, never rescales.
        let mut source = Vec::new();
        for word in [0x8040_1020_u32, 0xFF00_FF00] {
            source.extend_from_slice(&word.to_ne_bytes());
        }
        source.extend_from_slice(&[0xAA; 4]);
        for word in [0x0000_0000_u32, 0x4020_2020] {
            source.extend_from_slice(&word.to_ne_bytes());
        }
        source.extend_from_slice(&[0xBB; 4]);

        let pixels = convert_argb32_rows_to_rgba(&source, 2, 2, 12)
            .expect("a well-formed ARGB32 image converts");
        #[rustfmt::skip]
        let expected = vec![
            0x40, 0x10, 0x20, 0x80,
            0x00, 0xFF, 0x00, 0xFF,
            0x00, 0x00, 0x00, 0x00,
            0x20, 0x20, 0x20, 0x40,
        ];
        assert_eq!(pixels, expected);
        // A stride too small to hold a row is Cairo misbehaving, not a smaller image.
        assert!(convert_argb32_rows_to_rgba(&source, 4, 2, 12).is_err());
    }

    /// A tinted range reaches Pango and changes what it paints.
    ///
    /// Every link in this chain was unguarded: the whole colouring half could be deleted — the
    /// attribute never built, the format left a coverage mask — and two thousand tests still
    /// passed. Two tints of different colours over the same text is what proves it, because
    /// nothing but the attribute differs between the two runs: same content, same size, same
    /// constraint, same source colour. If the attribute never arrived, the bitmaps are identical.
    /// A byte range wider than Pango can carry is dropped, not narrowed.
    ///
    /// The run still bakes four bytes a pixel, because the format is chosen from the tints a
    /// caller offered rather than the ones that survived. That costs this run its share of the
    /// tintable texture and nothing else, and it is left alone deliberately: a body is capped at
    /// eight kilobytes, so a range past `guint` cannot arrive, and a report-back channel from the
    /// layout to the format would be machinery for a case that has no way to happen.
    ///
    /// The cast used to be an `as`, which does not fail — it wraps. A start past `guint` would
    /// have become a small number, and the run would have painted a stretch nobody named in the
    /// colour of a link. The wrong words in the right colour is worse than the right words in the
    /// wrong one, because only the second is visibly a missing feature.
    #[test]
    fn a_range_too_wide_for_pango_is_dropped_rather_than_wrapped() {
        let Ok(mut fonts) = FontRasterizer::new() else {
            return;
        };
        let run = |tints: &'static [Tint]| TextRunRequest {
            weight: FontWeight::default(),
            content: "open example.com now",
            font_stack: FontStack::UI,
            pixel_size: 16,
            maximum_width: None,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
            color: Color::srgb8(255, 255, 255),
            tints,
        };
        // Wrapped to `guint` this is 5..16 — the very stretch the other test tints.
        static WRAPPED: [Tint; 1] = [Tint {
            start: (1_usize << 32) + 5,
            end: (1_usize << 32) + 16,
            color: Color::srgb8(0x60, 0xa0, 0xff),
        }];

        // The stretch a wrapped range lands on: `(1 << 32) + 5` truncates to exactly this.
        static LANDED: [Tint; 1] = [Tint {
            start: 5,
            end: 16,
            color: WRAPPED[0].color,
        }];

        let dropped = fonts.rasterize(run(&WRAPPED)).expect("the run still draws");
        let landed = fonts
            .rasterize(run(&LANDED))
            .expect("a tinted run rasterizes");

        // Compared against what wrapping would have produced rather than against a plain run.
        // The two differ only in colour, and colour is the one thing a coverage comparison cannot
        // see: if the cast wraps, these are byte for byte the same bitmap.
        assert_eq!(
            (dropped.width, dropped.height),
            (landed.width, landed.height)
        );
        assert_ne!(
            dropped.pixels, landed.pixels,
            "the range wrapped and painted bytes nobody asked about"
        );
    }

    #[test]
    fn a_tinted_run_bakes_its_colors_and_pango_paints_them() {
        let Ok(mut fonts) = FontRasterizer::new() else {
            return;
        };
        let run = |tints: &'static [Tint]| TextRunRequest {
            weight: FontWeight::default(),
            content: "open example.com now",
            font_stack: FontStack::UI,
            pixel_size: 16,
            maximum_width: None,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
            color: Color::srgb8(255, 255, 255),
            tints,
        };
        const SPAN: std::ops::Range<usize> = 5..16;
        static BLUE: [Tint; 1] = [Tint {
            start: SPAN.start,
            end: SPAN.end,
            color: Color::srgb8(0x60, 0xa0, 0xff),
        }];
        static RED: [Tint; 1] = [Tint {
            start: SPAN.start,
            end: SPAN.end,
            color: Color::srgb8(0xff, 0x40, 0x40),
        }];

        let plain = fonts.rasterize(run(&[])).expect("plain text rasterizes");
        let blue = fonts
            .rasterize(run(&BLUE))
            .expect("a tinted run rasterizes");
        let red = fonts.rasterize(run(&RED)).expect("a tinted run rasterizes");

        // A coverage byte per pixel carries one colour; a run with a link in it is two.
        assert_eq!(plain.format, TextPixelFormat::Alpha);
        assert_eq!(blue.format, TextPixelFormat::Rgba);
        assert_eq!(
            blue.pixels.len(),
            (blue.width * blue.height * 4) as usize,
            "four bytes a pixel, as a baked run is"
        );

        // The same glyphs at the same size: only the attribute differs, so only the attribute can
        // make the bitmaps differ.
        assert_eq!((blue.width, blue.height), (red.width, red.height));
        assert_ne!(
            blue.pixels, red.pixels,
            "the tint never reached Pango: two colours painted the same bytes"
        );
    }

    #[test]
    fn a_promoted_run_rasterizes_four_bytes_per_pixel() {
        let Ok(mut fonts) = FontRasterizer::new() else {
            return;
        };
        let run = |content| TextRunRequest {
            weight: FontWeight::default(),
            content,
            font_stack: FontStack::UI,
            pixel_size: 16,
            maximum_width: None,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
            color: Color::srgb8(255, 255, 255),
            tints: &[],
        };

        let promoted = fonts.rasterize(run("\u{1f642}")).expect("emoji rasterizes");
        let plain = fonts
            .rasterize(run("office"))
            .expect("plain text rasterizes");

        assert_eq!(promoted.format, TextPixelFormat::Rgba);
        assert_eq!(
            promoted.pixels.len(),
            (promoted.width * promoted.height * 4) as usize
        );
        assert_eq!(plain.format, TextPixelFormat::Alpha);
        assert_eq!(plain.pixels.len(), (plain.width * plain.height) as usize);
    }
}
