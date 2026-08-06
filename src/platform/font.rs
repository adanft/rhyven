//! Narrow Pango/PangoCairo text adapter used by the GLES renderer.
//!
//! This module owns text shaping, text-specific Cairo operations, and font fallback
//! policy. Shared Cairo image-surface and context ABI lives in `platform::cairo`.
//! Pango resolves the requested family and its system fallback chain, while Cairo
//! produces bounded grayscale-alpha bitmaps on the renderer thread.

use super::cairo::{
    CairoContext, CairoSurface, cairo_create, cairo_destroy, cairo_image_surface_create,
    cairo_image_surface_get_data, cairo_image_surface_get_stride, cairo_status,
    cairo_surface_destroy, cairo_surface_flush, cairo_surface_status,
};
use crate::shared::ui::{
    CursorStop, FontStack, FontWeight, LineMetrics, TextAlignment, TextCursorMap, TextOverflow,
};
use std::ffi::{c_char, c_double, c_int, c_void};
use std::ops::Range;

const PANGO_SCALE: i32 = 1024;
const PANGO_ALIGN_LEFT: c_int = 0;
const PANGO_ALIGN_CENTER: c_int = 1;
const PANGO_ELLIPSIZE_NONE: c_int = 0;
const PANGO_ELLIPSIZE_END: c_int = 3;
const CAIRO_STATUS_SUCCESS: c_int = 0;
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
struct PangoFontDescription {
    _private: [u8; 0],
}

#[repr(C)]
struct PangoLayoutLine {
    _private: [u8; 0],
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

unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);

    fn pango_cairo_create_layout(context: *mut CairoContext) -> *mut PangoLayout;
    fn pango_cairo_update_layout(context: *mut CairoContext, layout: *mut PangoLayout);
    fn pango_cairo_show_layout(context: *mut CairoContext, layout: *mut PangoLayout);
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
    fn pango_layout_line_get_pixel_extents(
        line: *mut PangoLayoutLine,
        ink: *mut PangoRectangle,
        logical: *mut PangoRectangle,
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
}

/// A cropped grayscale-alpha text bitmap and its placement relative to its baseline.
pub struct RasterizedText {
    pub width: i32,
    pub height: i32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub pixels: Vec<u8>,
}

/// Renderer-thread Pango text state.
pub struct FontRasterizer;

impl FontRasterizer {
    /// Creates the renderer-local Pango adapter.
    pub fn new() -> Result<Self, String> {
        Ok(Self)
    }

    /// Shapes and rasterizes a complete UTF-8 run into a bounded grayscale-alpha bitmap.
    pub fn rasterize(&mut self, request: TextRunRequest<'_>) -> Result<RasterizedText, String> {
        let layout = self.create_layout(request)?;
        let (ink, _) = layout.pixel_extents();
        let baseline = layout.baseline_pixels()?;
        if ink.width <= 0 || ink.height <= 0 {
            return Ok(RasterizedText {
                width: 0,
                height: 0,
                offset_x: ink.x,
                offset_y: ink.y - baseline,
                pixels: Vec::new(),
            });
        }
        validate_bitmap_bounds(ink.width, ink.height)?;
        let surface = ImageSurface::new(ink.width, ink.height)?;
        let context = CairoContextOwner::new(&surface)?;
        // SAFETY: The context and layout are live; translating by the ink origin crops the layout exactly.
        unsafe {
            cairo_set_operator(context.raw, CAIRO_OPERATOR_CLEAR);
            cairo_paint(context.raw);
            cairo_set_operator(context.raw, CAIRO_OPERATOR_OVER);
            cairo_set_source_rgba(context.raw, 1.0, 1.0, 1.0, 1.0);
            cairo_move_to(context.raw, -f64::from(ink.x), -f64::from(ink.y));
            pango_cairo_update_layout(context.raw, layout.raw);
            pango_cairo_show_layout(context.raw, layout.raw);
        }
        context.check_status()?;
        let pixels = surface.copy_alpha_pixels(ink.width, ink.height)?;
        Ok(RasterizedText {
            width: ink.width,
            height: ink.height,
            offset_x: ink.x,
            offset_y: ink.y - baseline,
            pixels,
        })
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

    /// How wide the run's last drawn line is.
    ///
    /// Measured from the line itself rather than from a caret, so it answers the same for a line
    /// that ran out of text and one that was cut with an ellipsis — the caret past an ellipsis
    /// sits where nothing was drawn, and that difference is what puts a control adrift.
    ///
    /// The request must carry the line budget the run will be drawn with, or this reports a line
    /// the reader never sees.
    pub fn last_line_width(&mut self, request: TextRunRequest<'_>) -> Result<f32, String> {
        let layout = self.create_layout(request)?;
        // SAFETY: the layout is live and Pango only reads it.
        let count = unsafe { pango_layout_get_line_count(layout.raw) };
        let last = count.max(1) - 1;
        // SAFETY: the index is within the layout's own line count, and the line it returns is
        // borrowed from that live layout.
        let line = unsafe { pango_layout_get_line_readonly(layout.raw, last) };
        if line.is_null() {
            return Err("Pango returned no line to measure".into());
        }
        let mut logical = PangoRectangle {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        // SAFETY: the line is live and both rectangles are writable.
        unsafe { pango_layout_line_get_pixel_extents(line, std::ptr::null_mut(), &mut logical) };
        Ok((logical.x + logical.width).max(0) as f32)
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

    fn create_layout(&self, request: TextRunRequest<'_>) -> Result<LayoutOwner, String> {
        if request.pixel_size == 0 {
            return Err("font pixel size must be positive".into());
        }
        let text = std::ffi::CString::new(request.content)
            .map_err(|_| "text runs cannot contain NUL bytes")?;
        let surface = ImageSurface::new(1, 1)?;
        let context = CairoContextOwner::new(&surface)?;
        // SAFETY: The Cairo context is live and Pango returns a GObject owned by the caller.
        let raw = unsafe { pango_cairo_create_layout(context.raw) };
        if raw.is_null() {
            return Err("Pango could not create a text layout".into());
        }
        let layout = LayoutOwner { raw };
        let description =
            FontDescription::new(request.font_stack, request.pixel_size, request.weight)?;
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
        Ok(layout)
    }
}

struct ImageSurface {
    raw: *mut CairoSurface,
}

impl ImageSurface {
    fn new(width: i32, height: i32) -> Result<Self, String> {
        // SAFETY: Cairo creates and returns an owned image surface for positive dimensions.
        let raw = unsafe { cairo_image_surface_create(CAIRO_FORMAT_A8, width, height) };
        if raw.is_null() || unsafe { cairo_surface_status(raw) } != CAIRO_STATUS_SUCCESS {
            if !raw.is_null() {
                // SAFETY: `raw` was returned by Cairo and has not been destroyed.
                unsafe { cairo_surface_destroy(raw) };
            }
            return Err("Cairo could not create an alpha image surface".into());
        }
        Ok(Self { raw })
    }

    fn copy_alpha_pixels(&self, width: i32, height: i32) -> Result<Vec<u8>, String> {
        // SAFETY: Flushing makes Cairo's image memory current before reading it.
        unsafe { cairo_surface_flush(self.raw) };
        let stride = unsafe { cairo_image_surface_get_stride(self.raw) };
        let data = unsafe { cairo_image_surface_get_data(self.raw) };
        if stride < width || data.is_null() {
            return Err("Cairo returned an invalid alpha image surface".into());
        }
        let width = usize::try_from(width).map_err(|_| "text bitmap width is negative")?;
        let height = usize::try_from(height).map_err(|_| "text bitmap height is negative")?;
        let stride = usize::try_from(stride).map_err(|_| "text bitmap stride is negative")?;
        let source_len = stride
            .checked_mul(height)
            .ok_or("text bitmap is too large")?;
        // SAFETY: Cairo owns at least `stride * height` bytes for this flushed A8 image surface.
        let source = unsafe { std::slice::from_raw_parts(data, source_len) };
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
}

impl Drop for ImageSurface {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: This wrapper is the sole owner of the Cairo surface.
            unsafe { cairo_surface_destroy(self.raw) };
        }
    }
}

struct CairoContextOwner {
    raw: *mut CairoContext,
}

impl CairoContextOwner {
    fn new(surface: &ImageSurface) -> Result<Self, String> {
        // SAFETY: `surface.raw` is live for this context's complete lifetime.
        let raw = unsafe { cairo_create(surface.raw) };
        if raw.is_null() || unsafe { cairo_status(raw) } != CAIRO_STATUS_SUCCESS {
            if !raw.is_null() {
                // SAFETY: `raw` was returned by Cairo and has not been destroyed.
                unsafe { cairo_destroy(raw) };
            }
            return Err("Cairo could not create a drawing context".into());
        }
        Ok(Self { raw })
    }

    fn check_status(&self) -> Result<(), String> {
        // SAFETY: `raw` is a live Cairo context owned by this wrapper.
        (unsafe { cairo_status(self.raw) } == CAIRO_STATUS_SUCCESS)
            .then_some(())
            .ok_or_else(|| "Cairo failed while rasterizing text".into())
    }
}

impl Drop for CairoContextOwner {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: This wrapper is the sole owner of the Cairo context.
            unsafe { cairo_destroy(self.raw) };
        }
    }
}

struct LayoutOwner {
    raw: *mut PangoLayout,
}

impl LayoutOwner {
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
            .chunks_exact(2)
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

impl FontDescription {
    fn new(font_stack: FontStack, pixel_size: u32, weight: FontWeight) -> Result<Self, String> {
        let description = font_stack.families().join(", ");
        let description =
            std::ffi::CString::new(description).map_err(|_| "font stack contains a NUL byte")?;
        // SAFETY: Pango parses the copied comma-separated description and returns owned memory.
        let raw = unsafe { pango_font_description_from_string(description.as_ptr()) };
        if raw.is_null() {
            return Err("Pango could not create a font description".into());
        }
        let size = pixel_size
            .checked_mul(PANGO_SCALE as u32)
            .ok_or("font size is too large")?;
        let size = c_double::from(i32::try_from(size).map_err(|_| "font size is too large")?);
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
    }
}

fn validate_bitmap_bounds(width: i32, height: i32) -> Result<(), String> {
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
        .filter(|&bytes| bytes <= MAX_TEXT_TEXTURE_BYTES)
        .ok_or("shaped text exceeds the texture byte limit")?;
    let _ = bytes;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{FontRasterizer, TextRunRequest, pango_lines, pango_width};
    use crate::shared::ui::{FontStack, FontWeight, TextAlignment, TextOverflow};

    fn measured(content: &str, maximum_lines: u16) -> (u16, f32) {
        let mut fonts = FontRasterizer::new().expect("a font rasterizer");
        let request = TextRunRequest {
            weight: FontWeight::Medium,
            content,
            font_stack: FontStack::UI,
            pixel_size: 14,
            maximum_width: Some(214),
            maximum_lines,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
        };
        (
            fonts.line_count(request).expect("a line count"),
            fonts.last_line_width(request).expect("a line width"),
        )
    }

    #[test]
    fn the_last_line_is_measured_whether_it_ran_out_or_was_cut() {
        let long = "una linea larga que seguro se envuelve en varias lineas porque tiene mucho texto adentro y sigue";

        // A line that simply ended is narrower than the column it sits in. This is the number a
        // control has to follow; a fixed column edge would leave it adrift by the difference.
        let (lines, width) = measured("que te guie", 8);
        assert_eq!(lines, 1);
        assert!(width > 0.0 && width < 120.0);

        // Wrapped text reports its *last* line, not its widest.
        let (lines, wrapped) = measured(long, 8);
        assert!(lines >= 3);
        assert!(wrapped < 214.0);

        // And the same run cut short reports the cut line, because the measurement follows the
        // budget it is given rather than the text's full length.
        let (clamped, cut) = measured(long, 2);
        assert_eq!(clamped, 2);
        assert!(cut > 0.0 && cut <= 214.0);
        assert_ne!(cut, wrapped);
    }

    #[test]
    fn converts_a_pixel_constraint_to_pango_units() {
        assert_eq!(pango_width(Some(88)), Ok(88 * 1024));
        assert_eq!(pango_width(None), Ok(-1));
        assert!(pango_width(Some(0)).is_err());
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
            })
            .expect("UI font metrics should be available");

        assert!(metrics.is_valid());
    }
}
