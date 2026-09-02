//! Shared ownership boundary for transient layer-shell overlays.
//!
//! Four of these modules describe a Wayland session rather than an overlay — the keyboard and its
//! repeat, the poll transaction, render eligibility, and a bound global beside the registry name
//! it arrived under. The lock session under `runtime::lock` is not an overlay and shares none of
//! this module's layer-shell lifecycle, but it is a Wayland session, and those four are what it
//! would otherwise have written a second time. They are visible to the crate for that reason.

mod clipboard_state;
pub(crate) mod editor;
pub(crate) mod input;
pub(crate) mod pacing;
pub(crate) mod pump;
pub(crate) mod registry;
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
    TextLineMetricsFeedback, physical_images, physical_text,
};
