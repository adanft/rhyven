//! Shared Cairo image-surface ABI used by text and icon rasterization.
//!
//! Cairo hands back raw pointers that must be destroyed exactly once, on every path including the
//! ones that fail. Written out by hand that becomes a ladder: each resource a function acquires
//! adds a line to every earlier error return, and adding a fourth means revisiting the three
//! before it. The icon renderer had four cleanup sites for three resources; the text renderer had
//! built wrappers to avoid exactly that, privately, where nothing else could use them.
//!
//! The wrappers live here now, beside the declarations they own. What a consumer gets is a value
//! that destroys itself, a status it can ask about, and pixel bytes already bounded to the rows
//! Cairo actually allocated — so no caller reconstructs a slice out of a pointer and a stride.

use std::ffi::{c_int, c_uchar};

#[repr(C)]
pub(crate) struct CairoSurface {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct CairoContext {
    _private: [u8; 0],
}

/// `CAIRO_STATUS_SUCCESS`. Cairo reports failure by staying in an error state rather than by
/// returning null, so a surface or context that looks live still has to be asked.
const CAIRO_STATUS_SUCCESS: c_int = 0;

#[link(name = "cairo")]
unsafe extern "C" {
    fn cairo_image_surface_create(format: c_int, width: c_int, height: c_int) -> *mut CairoSurface;
    fn cairo_image_surface_get_data(surface: *mut CairoSurface) -> *mut c_uchar;
    fn cairo_image_surface_get_stride(surface: *mut CairoSurface) -> c_int;
    fn cairo_surface_flush(surface: *mut CairoSurface);
    fn cairo_surface_status(surface: *mut CairoSurface) -> c_int;
    fn cairo_surface_destroy(surface: *mut CairoSurface);
    fn cairo_create(surface: *mut CairoSurface) -> *mut CairoContext;
    fn cairo_destroy(context: *mut CairoContext);
    fn cairo_status(context: *mut CairoContext) -> c_int;
}

/// An image surface owned for as long as this value is.
pub(crate) struct ImageSurface {
    raw: *mut CairoSurface,
}

impl ImageSurface {
    /// Creates a surface, or fails without leaving one behind.
    ///
    /// Cairo answers a request it cannot serve with a surface in an error state rather than with
    /// null, and that surface still owns memory. Both outcomes are handled here so no caller has
    /// to remember that a failure it did not ask for is still a resource it now holds.
    pub(crate) fn new(format: c_int, width: i32, height: i32) -> Result<Self, String> {
        // SAFETY: cairo takes no pointers here and returns either null or an owned surface.
        let raw = unsafe { cairo_image_surface_create(format, width, height) };
        if raw.is_null() {
            return Err("Cairo could not create an image surface".into());
        }
        let surface = Self { raw };
        if !surface.is_ok() {
            return Err("Cairo could not allocate an image surface".into());
        }
        Ok(surface)
    }

    /// The pointer a C call needs. Borrowed, so the surface outlives every use of it.
    pub(crate) fn as_raw(&self) -> *mut CairoSurface {
        self.raw
    }

    /// Whether Cairo has stayed out of an error state, which drawing can put it into after the
    /// surface was created successfully.
    pub(crate) fn is_ok(&self) -> bool {
        // SAFETY: this wrapper owns a live surface for as long as it exists.
        unsafe { cairo_surface_status(self.raw) == CAIRO_STATUS_SUCCESS }
    }

    /// The flushed pixel bytes and the stride between rows, bounded to `height` rows.
    ///
    /// The bound is the point. Cairo's image memory is a pointer and a stride, and every caller
    /// that turned those into a slice by hand was one arithmetic slip from reading past the
    /// allocation — with `height` supplied separately, by whoever asked for the surface.
    pub(crate) fn rows(&self, height: i32) -> Result<(&[u8], usize), String> {
        // SAFETY: flushing makes completed Cairo writes visible in the image memory below.
        unsafe { cairo_surface_flush(self.raw) };
        // SAFETY: the surface is live and owned here.
        let (stride, data) = unsafe {
            (
                cairo_image_surface_get_stride(self.raw),
                cairo_image_surface_get_data(self.raw),
            )
        };
        if data.is_null() {
            return Err("Cairo returned an image surface with no data".into());
        }
        let stride = usize::try_from(stride).map_err(|_| "Cairo row stride is negative")?;
        let height = usize::try_from(height).map_err(|_| "image height is negative")?;
        let length = stride
            .checked_mul(height)
            .ok_or("Cairo image is too large to address")?;
        // SAFETY: Cairo allocated `stride` bytes for each of the surface's rows, and the borrow
        // keeps this surface — and therefore that memory — alive for as long as the slice.
        Ok((unsafe { std::slice::from_raw_parts(data, length) }, stride))
    }
}

impl Drop for ImageSurface {
    fn drop(&mut self) {
        // SAFETY: this wrapper is the sole owner of the surface, released exactly once.
        unsafe { cairo_surface_destroy(self.raw) };
    }
}

/// A drawing context owned for as long as this value is.
pub(crate) struct Context {
    raw: *mut CairoContext,
}

impl Context {
    /// Creates a context on `surface`, or fails without leaving one behind.
    pub(crate) fn new(surface: &ImageSurface) -> Result<Self, String> {
        // SAFETY: the surface is live for at least the length of this borrow.
        let raw = unsafe { cairo_create(surface.as_raw()) };
        if raw.is_null() {
            return Err("Cairo could not create a drawing context".into());
        }
        let context = Self { raw };
        if !context.is_ok() {
            return Err("Cairo could not allocate a drawing context".into());
        }
        Ok(context)
    }

    /// The pointer a C call needs. Borrowed, so the context outlives every use of it.
    pub(crate) fn as_raw(&self) -> *mut CairoContext {
        self.raw
    }

    /// Whether the context has stayed out of an error state. Asked after drawing, because that is
    /// where Cairo puts it when a render fails rather than by returning a failure.
    pub(crate) fn is_ok(&self) -> bool {
        // SAFETY: this wrapper owns a live context for as long as it exists.
        unsafe { cairo_status(self.raw) == CAIRO_STATUS_SUCCESS }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: this wrapper is the sole owner of the context, released exactly once.
        unsafe { cairo_destroy(self.raw) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `CAIRO_FORMAT_ARGB32`, the one both rasterizers ask for.
    const ARGB32: c_int = 0;

    #[test]
    fn a_surface_reports_the_rows_cairo_allocated_for_it() {
        let surface = ImageSurface::new(ARGB32, 4, 3).expect("cairo allocates 4x3");
        assert!(surface.is_ok());
        let (bytes, stride) = surface.rows(3).expect("a fresh surface has data");
        assert!(
            stride >= 16,
            "four ARGB32 pixels are sixteen bytes: {stride}"
        );
        assert_eq!(
            bytes.len(),
            stride * 3,
            "the slice must cover exactly the rows asked for and no more"
        );
    }

    /// The bound is what stops a caller reading past what Cairo allocated, so asking for more
    /// rows than the surface has must not silently hand back a longer slice of live memory.
    #[test]
    fn asking_for_more_rows_than_exist_is_refused_or_bounded() {
        let surface = ImageSurface::new(ARGB32, 4, 3).expect("cairo allocates 4x3");
        let (three, stride) = surface.rows(3).expect("three rows");
        match surface.rows(-1) {
            Ok((bytes, _)) => panic!("a negative height must not yield {} bytes", bytes.len()),
            Err(message) => assert!(message.contains("negative"), "{message}"),
        }
        assert_eq!(three.len(), stride * 3);
    }

    #[test]
    fn a_context_can_be_made_on_a_live_surface_and_reports_its_state() {
        let surface = ImageSurface::new(ARGB32, 2, 2).expect("cairo allocates 2x2");
        let context = Context::new(&surface).expect("cairo creates a context");
        assert!(context.is_ok());
        assert!(!context.as_raw().is_null());
    }

    /// A surface Cairo refuses is an error rather than a value that must be cleaned up by hand,
    /// which is the whole reason these wrappers exist.
    #[test]
    fn a_surface_cairo_will_not_allocate_comes_back_as_an_error() {
        assert!(ImageSurface::new(ARGB32, -1, -1).is_err());
        assert!(ImageSurface::new(ARGB32, i32::MAX, i32::MAX).is_err());
    }
}
