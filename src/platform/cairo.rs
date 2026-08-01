//! Shared Cairo image-surface ABI used by text and icon rasterization.

use std::ffi::{c_int, c_uchar};

#[repr(C)]
pub(crate) struct CairoSurface {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct CairoContext {
    _private: [u8; 0],
}

#[link(name = "cairo")]
unsafe extern "C" {
    pub(crate) fn cairo_image_surface_create(
        format: c_int,
        width: c_int,
        height: c_int,
    ) -> *mut CairoSurface;
    pub(crate) fn cairo_image_surface_get_data(surface: *mut CairoSurface) -> *mut c_uchar;
    pub(crate) fn cairo_image_surface_get_stride(surface: *mut CairoSurface) -> c_int;
    pub(crate) fn cairo_surface_flush(surface: *mut CairoSurface);
    pub(crate) fn cairo_surface_status(surface: *mut CairoSurface) -> c_int;
    pub(crate) fn cairo_surface_destroy(surface: *mut CairoSurface);
    pub(crate) fn cairo_create(surface: *mut CairoSurface) -> *mut CairoContext;
    pub(crate) fn cairo_destroy(context: *mut CairoContext);
    pub(crate) fn cairo_status(context: *mut CairoContext) -> c_int;
}
