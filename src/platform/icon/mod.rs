//! Bounded system icon lookup and raster decoding.

mod bmp;
mod decode;
mod theme;

pub(crate) use decode::{InputLimit, decode_wallpaper_bytes, read_bounded, readable_length};
pub use decode::{
    decode, decode_local_image, decode_wallpaper_thumbnail, fit_rgba, probe_dimensions,
};
pub(crate) use theme::alternatives;
pub use theme::{check_theme_changed, resolve, resolve_in_dir};

/// Straight-alpha RGBA8 pixels ready to upload for application icon rendering.
///
/// The application-image shader premultiplies sampled RGB by alpha before blending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconPixels {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}
