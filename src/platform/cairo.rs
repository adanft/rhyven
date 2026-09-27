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
    /// Image surfaces cannot be resized; successful creation fixes the allocation's row count.
    height: i32,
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
        let surface = Self { raw, height };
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

    /// The flushed pixel bytes and stride for a prefix of the allocated rows.
    ///
    /// The bound is the point. Cairo's image memory is a pointer and a stride, and every caller
    /// that turned those into a slice by hand was one arithmetic slip from reading past the
    /// allocation. The requested height may be smaller (including zero), but never exceed the
    /// height owned by this surface. Empty backing images are rejected, not sliced from null.
    pub(crate) fn rows(&self, height: i32) -> Result<(&[u8], usize), String> {
        if height < 0 {
            return Err("image height is negative".into());
        }
        if height > self.height {
            return Err("requested rows exceed the Cairo image surface height".into());
        }
        if self.height == 0 {
            return Err("Cairo image surface has no rows".into());
        }
        // SAFETY: flushing makes completed Cairo writes visible in the image memory below.
        unsafe { cairo_surface_flush(self.raw) };
        if !self.is_ok() {
            return Err("Cairo image surface is in an error state".into());
        }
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
        let length = row_byte_len(stride, height)?;
        // SAFETY: the requested height was checked against the immutable allocation height.
        // Cairo allocated `stride` initialized bytes per row; data is non-null, length fits
        // isize, and the borrow keeps this surface and its memory alive for the whole slice.
        Ok((unsafe { std::slice::from_raw_parts(data, length) }, stride))
    }
}

/// Arithmetic checked independently of native allocation, including Rust's slice-size limit.
fn row_byte_len(stride: usize, height: usize) -> Result<usize, String> {
    if stride == 0 {
        return Err("Cairo row stride is zero".into());
    }
    stride
        .checked_mul(height)
        .filter(|length| *length <= isize::MAX as usize)
        .ok_or_else(|| "Cairo image is too large to address".into())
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
    fn asking_for_more_rows_than_exist_is_refused() {
        let surface = ImageSurface::new(ARGB32, 4, 3).expect("cairo allocates 4x3");
        assert!(surface.rows(4).is_err());
        assert!(surface.rows(i32::MAX).is_err());
    }

    #[test]
    fn negative_row_count_is_refused() {
        let surface = ImageSurface::new(ARGB32, 4, 3).expect("cairo allocates 4x3");
        match surface.rows(-1) {
            Ok((bytes, _)) => panic!("a negative height must not yield {} bytes", bytes.len()),
            Err(message) => assert!(message.contains("negative"), "{message}"),
        }
    }

    #[test]
    fn smaller_and_zero_prefixes_stay_inside_the_same_backing_image() {
        let surface = ImageSurface::new(ARGB32, 4, 3).unwrap();
        let (all, stride) = surface.rows(3).unwrap();
        for height in 0..=3 {
            let (prefix, prefix_stride) = surface.rows(height).unwrap();
            assert_eq!(prefix_stride, stride);
            assert_eq!(prefix, &all[..stride * height as usize]);
        }
    }

    #[test]
    fn alpha_rows_include_native_stride_padding_without_extra_rows() {
        const A8: c_int = 2;
        let surface = ImageSurface::new(A8, 1, 3).unwrap();
        let (bytes, stride) = surface.rows(3).unwrap();
        assert!(stride > 1, "Cairo aligns one-byte alpha rows");
        assert_eq!(bytes.len(), stride * 3);
        assert!(
            bytes.iter().all(|byte| *byte == 0),
            "fresh images are initialized"
        );
        assert!(surface.rows(4).is_err());
    }

    #[test]
    fn empty_backing_images_are_refused_without_constructing_a_slice() {
        for (width, height) in [(0, 0), (4, 0), (0, 3)] {
            let surface = ImageSurface::new(ARGB32, width, height).unwrap();
            assert!(surface.rows(height).is_err());
        }
    }

    #[test]
    fn byte_length_checks_overflow_and_the_rust_slice_limit_without_allocating() {
        assert_eq!(row_byte_len(16, 3).unwrap(), 48);
        assert_eq!(row_byte_len(16, 0).unwrap(), 0);
        assert!(row_byte_len(0, 3).is_err());
        assert!(row_byte_len(usize::MAX, 2).is_err());
        assert!(row_byte_len(isize::MAX as usize + 1, 1).is_err());
        assert_eq!(
            row_byte_len(isize::MAX as usize, 1).unwrap(),
            isize::MAX as usize
        );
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
