//! Value-only overlay layers in logical coordinates.

use crate::platform::icon::IconPixels;
use crate::shared::ui::{Rect, RoundedRect, TextConstraint, TextStyle, Tint};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

/// Renderer-independent text owned by an overlay feature scene.
#[derive(Debug, Clone)]
pub(crate) struct OverlayText {
    pub(crate) content: String,
    pub(crate) baseline: (f32, f32),
    pub(crate) style: TextStyle,
    pub(crate) constraint: Option<TextConstraint>,
    /// Stretches of `content` that take their own ink, as byte ranges into it. Empty for every
    /// run that is one colour, which is nearly all of them.
    ///
    /// A tint is a colour attribute and carries no metrics, so a tinted run shapes, measures and
    /// centers exactly as the same words in one colour would. That is what makes it the answer
    /// for a line that wants more than one tone: the alternative is one run per colour, and runs
    /// placed beside each other can only be centered as a group by measuring them first, which a
    /// scene has no rasterizer to do.
    pub(crate) tints: Vec<Tint>,
}

/// A revision-bound shaped-text request consumed only by the overlay session.
#[derive(Debug, Clone)]
pub(crate) struct TextCursorMapRequest {
    /// Index in `OverlayScene::clipped_text`; no second copy of the displayed value.
    pub(crate) run: usize,
    pub(crate) revision: u64,
    pub(crate) selection: Option<Range<usize>>,
}

impl OverlayText {
    #[cfg(test)]
    pub(crate) fn new(content: impl Into<String>, baseline: (f32, f32), style: TextStyle) -> Self {
        Self {
            content: content.into(),
            baseline,
            style,
            constraint: None,
            tints: Vec::new(),
        }
    }
}

/// A glyph composed inside a logical visual box.
#[derive(Debug, Clone)]
pub(crate) struct OverlayIconGlyph {
    pub(crate) content: String,
    pub(crate) visual_bounds: Rect,
    pub(crate) style: TextStyle,
}

#[derive(Debug, Clone)]
pub(crate) struct OverlayRotatedIconGlyph {
    pub(crate) glyph: OverlayIconGlyph,
    pub(crate) turns: f32,
}

impl OverlayRotatedIconGlyph {
    pub(crate) fn new(glyph: OverlayIconGlyph, turns: f32) -> Self {
        Self {
            glyph,
            turns: if turns.is_finite() {
                turns.rem_euclid(1.0)
            } else {
                0.0
            },
        }
    }
}

/// Identifies a bitmap icon without transferring renderer or worker ownership.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct BitmapIconSlot {
    pub(crate) desktop_entry: String,
    pub(crate) icon_name: String,
    /// What to show in a theme that has nothing so particular. Empty for none.
    pub(crate) generic_icon_name: String,
    pub(crate) fallback_app_name: String,
}

/// Requests a bitmap at the logical size needed by a feature, without exposing
/// worker or renderer resources.
#[derive(Debug, Clone)]
pub(crate) struct BitmapIconRequest {
    pub(crate) bitmap: BitmapIconSlot,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl PartialEq for BitmapIconRequest {
    fn eq(&self, other: &Self) -> bool {
        self.bitmap == other.bitmap
            && self.width.to_bits() == other.width.to_bits()
            && self.height.to_bits() == other.height.to_bits()
    }
}

impl Eq for BitmapIconRequest {}

impl Hash for BitmapIconRequest {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bitmap.hash(state);
        self.width.to_bits().hash(state);
        self.height.to_bits().hash(state);
    }
}

/// A bitmap icon slot with a glyph fallback while pixels are unavailable.
#[derive(Debug, Clone)]
pub(crate) struct OverlayIcon {
    pub(crate) bitmap: Option<BitmapIconSlot>,
    /// Pre-decoded RGBA pixels (for example an attached notification image), outranking `bitmap`
    /// when present so the image still shares `OverlayIcon`'s viewport clipping.
    pub(crate) pixels: Option<Arc<IconPixels>>,
    pub(crate) bounds: Rect,
    /// The rectangle this icon is cut to, when it belongs to something that scrolls.
    ///
    /// A picture is the one part of a row that was never confined: shapes, words and glyphs are
    /// all cut at the fold, and the bitmap beside them was drawn whole wherever its bounds landed
    /// — which for the last row of a scrolling list is past the bottom of the panel.
    pub(crate) clip: Option<Rect>,
    pub(crate) fallback: OverlayIconGlyph,
}

/// A local image request with value-only source and layout data.
#[derive(Debug, Clone)]
pub(crate) struct OverlayImage {
    pub(crate) source: PathBuf,
    pub(crate) pixels: Option<Arc<IconPixels>>,
    pub(crate) bounds: Rect,
    pub(crate) corner_radius: f32,
    /// How much of the picture reaches the surface, from nothing to all of it.
    ///
    /// One for nearly every image. Less is a picture drawn through a veil: the lock screen dims
    /// its wallpaper this way rather than with a wash over it, because a wash is drawn over every
    /// image on the surface and the portrait standing on that wallpaper must not be dimmed with it.
    pub(crate) opacity: f32,
}

impl OverlayImage {
    /// Creates a square-cornered, fully opaque image request.
    #[cfg(test)]
    pub(crate) fn new(source: impl Into<PathBuf>, bounds: Rect) -> Self {
        Self {
            source: source.into(),
            pixels: None,
            bounds,
            corner_radius: 0.0,
            opacity: 1.0,
        }
    }

    /// Sets a logical corner radius for the renderer to scale with the image bounds.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn with_corner_radius(mut self, corner_radius: f32) -> Self {
        self.corner_radius = if corner_radius.is_finite() {
            corner_radius.max(0.0)
        } else {
            0.0
        };
        self
    }
}

/// Ordered value-only layers passed from a feature to its overlay session.
#[derive(Debug, Default)]
pub(crate) struct OverlayScene {
    pub(crate) shapes: Vec<RoundedRect>,
    pub(crate) text: Vec<OverlayText>,
    pub(crate) icon_glyphs: Vec<OverlayIconGlyph>,
    pub(crate) rotated_icon_glyphs: Vec<OverlayRotatedIconGlyph>,
    /// Icon glyphs paired with the rectangle that confines each one, cut per pixel rather than
    /// kept or dropped whole. A scrolling list needs this: its rows are cut by the fold, and a
    /// glyph dropped whole would leave the row it belongs to half drawn.
    pub(crate) clipped_icon_glyphs: Vec<(Rect, OverlayRotatedIconGlyph)>,
    /// A scrolling list's own words, each paired with the rectangle that cuts it: a row the fold
    /// crosses shows its words down to that edge, in step with the shapes under them.
    ///
    /// Its own layer rather than the editor's [`Self::scissored_text`], and drawn with the surface
    /// it belongs to rather than with the affordances on top of it. The two were one vector while
    /// nothing was ever drawn between them; a modal is, and a list sharing the editor's layer
    /// painted its rows straight through the dialog in front of it.
    pub(crate) confined_text: Vec<(Rect, OverlayText)>,
    pub(crate) icons: Vec<OverlayIcon>,
    pub(crate) images: Vec<OverlayImage>,
    pub(crate) icon_requests: Vec<BitmapIconRequest>,
    /// Everything a surface draws over its own content: a scrim, and whatever stands on it.
    ///
    /// Drawn after every layer that belongs to the surface behind and before the editor's, so a
    /// field inside a modal still gets its selection, its glyphs and its caret on top.
    pub(crate) overlays: Vec<RoundedRect>,
    /// Icons standing on those, for a list opened over the surface.
    pub(crate) overlay_icons: Vec<OverlayIcon>,
    pub(crate) editor_clip: Option<Rect>,
    pub(crate) underlays: Vec<RoundedRect>,
    pub(crate) clipped_text: Vec<OverlayText>,
    /// A field's selection run: the text drawn once more over the highlight, scissored to it — the
    /// glyphs inside, in the highlight's own ink. The whole line is repeated rather than the
    /// selected substring shaped alone, so kerning cannot shift a glyph at the boundary.
    ///
    /// Also where a modal puts its own words, which have to clear both the surface behind and the
    /// scrim over it.
    pub(crate) scissored_text: Vec<(Rect, OverlayText)>,
    pub(crate) editor_overlays: Vec<RoundedRect>,
    pub(crate) text_cursor_map: Option<TextCursorMapRequest>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::ui::{Color, FontStack};

    #[test]
    fn rotated_overlay_glyph_preserves_sanitized_turns() {
        let glyph = OverlayIconGlyph {
            content: "x".into(),
            visual_bounds: Rect::new(0.0, 0.0, 1.0, 1.0),
            style: TextStyle::new(FontStack::UI, 1.0, Color::TRANSPARENT),
        };
        assert_eq!(
            OverlayRotatedIconGlyph::new(glyph.clone(), 1.25).turns,
            0.25
        );
        assert_eq!(
            OverlayRotatedIconGlyph::new(glyph.clone(), -0.25).turns,
            0.75
        );
        assert_eq!(
            OverlayRotatedIconGlyph::new(glyph.clone(), f32::NAN).turns,
            0.0
        );
        assert!(OverlayScene::default().rotated_icon_glyphs.is_empty());
    }

    #[test]
    fn scene_preserves_the_editor_layer_order_and_bitmap_fallback() {
        let style = TextStyle::new(FontStack::UI, 16.0, Color::TRANSPARENT);
        let fallback = OverlayIconGlyph {
            content: "?".into(),
            visual_bounds: Rect::new(1.0, 2.0, 3.0, 4.0),
            style,
        };
        let scene = OverlayScene {
            icons: vec![OverlayIcon {
                bitmap: Some(BitmapIconSlot {
                    desktop_entry: "org.example.App.desktop".into(),
                    icon_name: "example".into(),
                    generic_icon_name: String::new(),
                    fallback_app_name: String::new(),
                }),
                pixels: None,
                bounds: fallback.visual_bounds,
                clip: None,
                fallback: fallback.clone(),
            }],
            icon_requests: vec![BitmapIconRequest {
                bitmap: BitmapIconSlot {
                    desktop_entry: "org.example.App.desktop".into(),
                    icon_name: "example".into(),
                    generic_icon_name: String::new(),
                    fallback_app_name: String::new(),
                },
                width: 32.0,
                height: 32.0,
            }],
            editor_clip: Some(Rect::new(10.0, 20.0, 30.0, 40.0)),
            clipped_text: vec![OverlayText::new("query", (12.0, 28.0), style)],
            ..OverlayScene::default()
        };

        assert_eq!(scene.icons[0].fallback.content, "?");
        assert_eq!(scene.icons[0].bitmap.as_ref().unwrap().icon_name, "example");
        assert_eq!(scene.icon_requests[0].width, 32.0);
        assert_eq!(scene.editor_clip.unwrap().width, 30.0);
        assert_eq!(scene.clipped_text[0].content, "query");
    }

    #[test]
    fn image_defaults_to_square_corners_and_accepts_a_radius() {
        let image = OverlayImage::new("preview.png", Rect::new(1.0, 2.0, 3.0, 4.0));
        assert_eq!(image.corner_radius, 0.0);

        let rounded = image.with_corner_radius(12.0);
        assert_eq!(rounded.corner_radius, 12.0);
    }
}
