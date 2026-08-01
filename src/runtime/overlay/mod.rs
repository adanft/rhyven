//! Shared ownership boundary for transient layer-shell overlays.

mod session;
pub(crate) mod wayland;

pub(crate) use session::{
    OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, OverlayText,
};
