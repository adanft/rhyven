//! Shared ownership boundary for the sessions that own one surface: transient layer-shell overlays,
//! and the ordinary windows that need everything an overlay does except its role.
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
mod role;
mod scene;
mod session;

pub(crate) use clipboard_state::ClipboardContent;
pub(crate) use input::{PointerButton, SessionInputEvent};
pub(crate) use role::WindowSpec;
pub(crate) use scene::OverlayImage;
pub(crate) use scene::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayRotatedIconGlyph,
    OverlayScene, OverlayText,
};
pub(crate) use session::{
    DragOver, FeatureSources, OverlayBackgroundStart, OverlayClipboardCompletion,
    OverlayClipboardIntent, OverlayEffect, OverlayFeature, OverlaySession, PointerCursor,
    field_map, field_metrics, physical_editor, physical_images, physical_text,
};
