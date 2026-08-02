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
use crate::shared::ui::{FontStack, TextAlignment, TextOverflow};
use std::ffi::{c_char, c_double, c_int, c_void};

const PANGO_SCALE: i32 = 1024;
const PANGO_WEIGHT_MEDIUM: c_int = 500;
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
    fn pango_layout_get_pixel_extents(
        layout: *mut PangoLayout,
        ink_rect: *mut PangoRectangle,
        logical_rect: *mut PangoRectangle,
    );
    fn pango_layout_get_baseline(layout: *mut PangoLayout) -> c_int;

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
    pub alignment: TextAlignment,
    pub overflow: TextOverflow,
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
        let description = FontDescription::new(request.font_stack, request.pixel_size)?;
        // SAFETY: All pointers remain valid for these calls; Pango copies text and font description values.
        unsafe {
            pango_layout_set_text(layout.raw, text.as_ptr(), -1);
            pango_layout_set_font_description(layout.raw, description.raw);
            pango_layout_set_single_paragraph_mode(layout.raw, 1);
            pango_layout_set_alignment(layout.raw, pango_alignment(request.alignment));
            pango_layout_set_ellipsize(layout.raw, pango_ellipsize(request.overflow));
            pango_layout_set_width(layout.raw, pango_width(request.maximum_width)?);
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
    fn new(font_stack: FontStack, pixel_size: u32) -> Result<Self, String> {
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
            pango_font_description_set_weight(raw, PANGO_WEIGHT_MEDIUM);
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
    use super::{FontRasterizer, TextRunRequest, pango_width};
    use crate::shared::ui::{FontStack, TextAlignment, TextOverflow};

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
            content: "office \u{f002} e\u{301} \u{1f642} \u{0644}\u{0627}",
            font_stack: FontStack::UI,
            pixel_size: 16,
            maximum_width: Some(240),
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
        };
        let raster = fonts
            .rasterize(request)
            .expect("local stack should rasterize shaped text");
        assert!(!raster.pixels.is_empty());
    }
}
