//! Shared ownership boundary for transient layer-shell overlays.

mod input;
mod pacing;
mod pump;
mod scene;
mod session;

pub(crate) use input::SessionInputEvent;
pub(crate) use scene::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayImage, OverlayScene,
    OverlayText, TextCursorMapRequest,
};
pub(crate) use session::{
    OverlayClipboardCompletion, OverlayClipboardIntent, OverlayEffect, OverlayFeature,
    OverlaySession, TextCursorMapFeedback, TextLineMetricsFeedback,
};
