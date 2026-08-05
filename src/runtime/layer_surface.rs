//! One layer-shell surface with its renderer, configure gate, and frame pacing.
//!
//! Every Wayface layer surface — the toast column, the notification center, and each status bar
//! — is one of these. Listener callbacks match them by proxy identity rather than by holding a
//! distinct listener per surface.

use crate::platform::wayland::*;
use crate::render::Renderer;
use crate::runtime::overlay::pacing::RenderPacing;
use crate::runtime::surface_scale::SurfaceScale;
use std::ffi::c_void;
use std::ptr;

/// One layer-shell surface with its renderer, configure gate, and frame pacing.
/// The runtime owns every surface; listener callbacks match them by proxy identity.
pub(crate) struct LayerSurface {
    pub(crate) surface: *mut wl_surface,
    pub(crate) layer: *mut zwlr_layer_surface_v1,
    pub(crate) renderer: Option<Renderer>,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) scale: SurfaceScale,
    pub(crate) configured: bool,
    pub(crate) pacing: RenderPacing,
    pub(crate) frame: *mut wl_callback,
}

impl Default for LayerSurface {
    fn default() -> Self {
        Self {
            surface: ptr::null_mut(),
            layer: ptr::null_mut(),
            renderer: None,
            width: 0,
            height: 0,
            scale: SurfaceScale::Integer(1),
            configured: false,
            pacing: RenderPacing::default(),
            frame: ptr::null_mut(),
        }
    }
}

impl LayerSurface {
    pub(crate) fn can_render(&self) -> bool {
        !self.surface.is_null()
            && self.configured
            && self.pacing.can_render(self.width, self.height)
    }

    pub(crate) fn physical_size(&self) -> Option<(i32, i32)> {
        Some((
            self.scale.physical_size(self.width)?,
            self.scale.physical_size(self.height)?,
        ))
    }

    pub(crate) fn owns_layer(&self, layer: *mut zwlr_layer_surface_v1) -> bool {
        !self.layer.is_null() && self.layer == layer
    }

    /// # Safety
    /// `self.layer` must be a live layer-surface proxy owned by this client.
    pub(crate) unsafe fn configure(&mut self, serial: u32, width: u32, height: u32) {
        unsafe { layer_ack_configure(self.layer, serial) };
        self.width = i32::try_from(width).unwrap_or(0);
        self.height = i32::try_from(height).unwrap_or(0);
        self.configured = true;
        self.pacing.mark_dirty();
    }

    /// Retires this surface's own frame callback. A foreign callback leaves pacing untouched.
    pub(crate) fn retire_frame(&mut self, callback: *mut wl_callback) -> bool {
        if callback.is_null() || self.frame != callback {
            return false;
        }
        self.frame = ptr::null_mut();
        self.pacing.accept_frame_completion();
        true
    }

    /// # Safety
    /// Every owned proxy must be live unless `synthetic` marks them as test placeholders.
    pub(crate) unsafe fn destroy(&mut self, synthetic: bool) {
        self.renderer.take();
        let frame = std::mem::replace(&mut self.frame, ptr::null_mut());
        let layer = std::mem::replace(&mut self.layer, ptr::null_mut());
        let surface = std::mem::replace(&mut self.surface, ptr::null_mut());
        self.configured = false;
        self.pacing.reset();
        if synthetic {
            return;
        }
        unsafe {
            // A frame callback has no destructor request; the other two do, and skipping them
            // would leave the surface mapped on screen with the compositor none the wiser.
            proxy_destroy(frame.cast());
            layer_surface_destroy(layer);
            surface_destroy(surface);
        }
    }
}

/// Whether one surface is ready to receive a frame, and at what physical size.
pub(crate) enum FramePrep {
    Skip,
    RendererLost,
    Ready { width: i32, height: i32 },
}

/// Arms one surface's renderer and frame callback for a single render.
///
/// # Safety
/// `display` must own `surface`, and `data` must point to the runtime that outlives the
/// frame listener registration.
pub(crate) unsafe fn prepare_frame(
    surface: &mut LayerSurface,
    display: *mut wl_display,
    listener: &CallbackListener,
    data: *mut c_void,
) -> FramePrep {
    if !surface.can_render() {
        return FramePrep::Skip;
    }
    if surface.renderer.is_none() {
        surface.renderer = unsafe { Renderer::new(display, surface.surface) }.ok();
        if surface.renderer.is_none() {
            return FramePrep::RendererLost;
        }
    }
    let Some((width, height)) = surface.physical_size() else {
        return FramePrep::Skip;
    };
    // SAFETY: the surface is live and this client owns the returned callback.
    let callback = unsafe { surface_frame(surface.surface) };
    if callback.is_null() || unsafe { add_listener(callback.cast(), listener, data) }.is_err() {
        unsafe { proxy_destroy(callback.cast()) };
        return FramePrep::Skip;
    }
    surface.frame = callback;
    surface.pacing.mark_frame_submitted();
    FramePrep::Ready { width, height }
}
