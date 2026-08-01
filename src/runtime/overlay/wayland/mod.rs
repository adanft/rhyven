//! Wayland callback modules owned exclusively by `OverlaySession`.

mod surface;

pub(crate) use surface::{SurfaceScale, select_surface_scale};
