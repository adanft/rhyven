//! Bounded system icon lookup and raster decoding.

use std::sync::Arc;

mod bmp;
mod decode;
mod theme;

pub(crate) use decode::{InputLimit, decode_wallpaper_bytes, read_bounded, readable_length};
pub use decode::{
    decode, decode_local_image, decode_wallpaper_thumbnail, fit_rgba, probe_dimensions,
};
pub(crate) use theme::alternatives;
pub(crate) use theme::resolve_first;
pub use theme::{check_theme_changed, resolve, resolve_in_dir};

/// An icon by the names a theme may know it by: exactly what this is, and what it is in general.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ThemedIcon {
    pub(crate) name: Arc<str>,
    /// Empty where nothing more general is worth showing.
    pub(crate) generic: Arc<str>,
}

impl ThemedIcon {
    pub(crate) fn new(name: &str, generic: &str) -> Self {
        Self {
            name: name.into(),
            generic: generic.into(),
        }
    }
}

/// MPRIS artwork is untrusted, often extensionless. Admit raster bytes only.
pub(crate) fn cover_preview(path: &std::path::Path) -> Option<IconPixels> {
    let bytes = read_bounded(path, InputLimit::Icon).ok()?;
    let (width, height) = probe_dimensions(&bytes)?;
    if width.max(height) > 4096 {
        return None;
    }
    let preview = decode::decode_wallpaper_at_bytes(&bytes, 112, 112).ok()?;
    Some(square_cover(preview))
}

// Both surfaces draw a centered square. Crop the thumbnail once, rather than
// shrinking its short edge and then magnifying it again for a wide video.
fn square_cover(mut preview: IconPixels) -> IconPixels {
    let width = preview.width as usize;
    let height = preview.height as usize;
    let side = width.min(height).min(112);
    if width == side && height == side {
        return preview;
    }
    let left = (width - side) / 2;
    let top = (height - side) / 2;
    for row in 0..side {
        let start = ((top + row) * width + left) * 4;
        preview
            .pixels
            .copy_within(start..start + side * 4, row * side * 4);
    }
    preview.pixels.truncate(side * side * 4);
    preview.pixels.shrink_to_fit();
    preview.width = side as i32;
    preview.height = side as i32;
    preview
}

/// Straight-alpha RGBA8 pixels ready to upload for application icon rendering.
///
/// The application-image shader premultiplies sampled RGB by alpha before blending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconPixels {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

#[test]
fn media_cover_preserves_the_middle_of_wide_and_tall_posters() {
    for (width, height, expected) in [(4, 2, [1, 2, 5, 6]), (2, 4, [2, 3, 4, 5])] {
        let preview = square_cover(IconPixels {
            width,
            height,
            pixels: (0..8).flat_map(|n| [n; 4]).collect(),
        });
        assert_eq!((preview.width, preview.height), (2, 2));
        assert_eq!(preview.pixels, expected.map(|n| [n; 4]).concat());
    }
}
