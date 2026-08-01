//! Shared ownership boundary for transient layer-shell overlays.

mod pacing;
mod session;

pub(crate) use pacing::RenderPacing;
pub(crate) use session::{
    OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, OverlayText,
};
