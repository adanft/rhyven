//! Shared ownership boundary for transient layer-shell overlays.

mod input;
mod pacing;
mod pump;
mod scene;
mod session;

pub(crate) use input::{SessionInput, SessionInputEvent};
pub(crate) use pacing::RenderPacing;
pub(crate) use pump::{PumpSource, SessionPump};
pub(crate) use scene::{
    BitmapIconRequest, BitmapIconSlot, OverlayIconGlyph, OverlayScene, OverlayText,
};
pub(crate) use session::{
    OverlayEffect, OverlayFeature, OverlaySession, TextCursorMapFeedback, line_metrics,
    measure_text, text_cursor_map, text_metrics,
};
