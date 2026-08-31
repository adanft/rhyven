//! Shared ownership boundary for transient layer-shell overlays.

mod clipboard_state;
pub(crate) mod editor;
mod input;
pub(crate) mod pacing;
mod pump;
mod registry;
mod scene;
mod session;

pub(crate) use input::{PointerButton, SessionInputEvent};
pub(crate) use scene::OverlayImage;
pub(crate) use scene::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayRotatedIconGlyph,
    OverlayScene, OverlayText,
};
pub(crate) use session::{
    FeatureSources, OverlayBackgroundStart, OverlayClipboardCompletion, OverlayClipboardIntent,
    OverlayEffect, OverlayFeature, OverlaySession, PointerCursor, TextCursorMapFeedback,
    TextLineMetricsFeedback,
};
