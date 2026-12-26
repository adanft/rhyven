//! One layer-shell surface with its renderer, configure gate, and frame pacing.
//!
//! Every Rhyven layer surface — the toast column, pairing prompts, wallpapers, and each status bar
//! — is one of these. Listener callbacks match them by proxy identity rather than by holding a
//! distinct listener per surface.

use crate::platform::wayland::*;
use crate::render::Renderer;
use crate::runtime::overlay::pacing::RenderPacing;
use crate::runtime::surface_scale::SurfaceScale;
use std::ffi::c_void;
use std::ptr;
use std::time::Duration;

pub(crate) const FRAME_STARVATION_THRESHOLD: Duration = Duration::from_millis(150);

pub(crate) fn frame_recovery_deadline(
    dirty: bool,
    submitted_at: Option<Duration>,
    now: Duration,
) -> Option<Duration> {
    if !dirty {
        return None;
    }
    let submitted_at = submitted_at?;
    Some(
        submitted_at
            .saturating_add(FRAME_STARVATION_THRESHOLD)
            .saturating_sub(now),
    )
}

pub(crate) fn frame_is_starved(dirty: bool, submitted_at: Option<Duration>, now: Duration) -> bool {
    dirty
        && submitted_at
            .is_some_and(|submitted| now >= submitted.saturating_add(FRAME_STARVATION_THRESHOLD))
}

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
    /// Some while this callback still has its one recovery allowance. None after use or done.
    pub(crate) frame_submitted_at: Option<Duration>,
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
            frame_submitted_at: None,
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

    /// Preserves the existing responsiveness mitigation, but allows at most one extra commit
    /// per outstanding callback. A compositor may legitimately withhold done while occluded.
    /// Keep its proxy: destroying it locally does not cancel the server resource. Interactive
    /// workspace changes and the timeout share this allowance; neither can replenish it.
    pub(crate) fn grant_frame_recovery(&mut self) -> bool {
        if self.frame.is_null() || self.frame_submitted_at.is_none() {
            return false;
        }
        self.frame_submitted_at = None;
        self.pacing.accept_frame_completion();
        true
    }

    pub(crate) fn recover_stale_frame(&mut self, now: Duration) -> bool {
        if !frame_is_starved(self.pacing.is_dirty(), self.frame_submitted_at, now) {
            return false;
        }
        self.grant_frame_recovery()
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
        self.frame_submitted_at = None;
        self.pacing.accept_frame_completion();
        true
    }

    /// Registers the pacing feedback for a commit, independently of EGL preparation.
    ///
    /// # Safety
    /// The surface is live; listener and data outlive the returned callback.
    unsafe fn arm_frame(
        &mut self,
        listener: &CallbackListener,
        data: *mut c_void,
        now: Duration,
    ) -> bool {
        if !self.frame.is_null() {
            // A recovery commit keeps the original feedback. In particular it must not start
            // another deadline or request a second callback from an occluding compositor.
            self.pacing.mark_frame_submitted();
            return true;
        }
        // SAFETY: the caller owns the surface and keeps the listener data alive.
        let callback = unsafe { surface_frame(self.surface) };
        // SAFETY: a non-null callback is owned here and listener storage outlives registration.
        if callback.is_null() || unsafe { add_listener(callback.cast(), listener, data) }.is_err() {
            // SAFETY: consumes the failed callback, or a null pointer (explicitly allowed).
            unsafe { proxy_destroy(callback.cast()) };
            return false;
        }
        self.frame = callback;
        self.frame_submitted_at = Some(now);
        self.pacing.mark_frame_submitted();
        true
    }

    /// Unmaps a configured surface while retaining every owned object for the destruction phase.
    ///
    /// Shutdown queues this for every surface before dropping any EGL state. That gives the
    /// compositor an ordinary `mapped -> unmapped` transition instead of making one client exit
    /// retire all of its live layer surfaces and buffers in the same step.
    ///
    /// # Safety
    /// `self.surface` must be a live surface owned by this client unless `synthetic` marks it as a
    /// test placeholder.
    pub(crate) unsafe fn unmap_before_destroy(&mut self, synthetic: bool) -> bool {
        if self.surface.is_null() || !self.configured {
            return false;
        }
        self.configured = false;
        self.pacing.reset();
        if !synthetic {
            // SAFETY: this surface is live and owned here. A null-buffer commit is the Wayland
            // transition from mapped to unmapped; object ownership is deliberately retained.
            unsafe {
                surface_attach_null(self.surface);
                surface_commit(self.surface);
            }
        }
        true
    }

    /// # Safety
    /// Every owned proxy must be live unless `synthetic` marks them as test placeholders.
    pub(crate) unsafe fn destroy(&mut self, synthetic: bool) {
        self.renderer.take();
        let frame = std::mem::replace(&mut self.frame, ptr::null_mut());
        self.frame_submitted_at = None;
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
    egl: &mut crate::render::EglSession,
    display: *mut wl_display,
    listener: &CallbackListener,
    data: *mut c_void,
    now: Duration,
) -> FramePrep {
    if !surface.can_render() {
        return FramePrep::Skip;
    }
    if surface.renderer.is_none() {
        surface.renderer = match unsafe { Renderer::new(egl, display) } {
            Ok(renderer) => Some(renderer),
            Err(error) => {
                crate::platform::log::line(
                    crate::platform::log::Level::Error,
                    "render.egl",
                    &error,
                );
                None
            }
        };
        if surface.renderer.is_none() {
            return FramePrep::RendererLost;
        }
    }
    let Some((width, height)) = surface.physical_size() else {
        return FramePrep::Skip;
    };
    // SAFETY: the runtime owns the surface and outlives its listener registration.
    if !unsafe { surface.arm_frame(listener, data, now) } {
        return FramePrep::Skip;
    }
    FramePrep::Ready { width, height }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn withheld_wire_frames_bound_commits_and_resume_with_latest_state() {
        use crate::platform::wayland::frame_fixture::FramePeer;
        use std::cell::Cell;
        unsafe extern "C" fn done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
            // SAFETY: the test retains this Cell through dispatch and never unwinds in C.
            if let Some(completed) = unsafe { data.cast::<Cell<*mut wl_callback>>().as_ref() } {
                completed.set(callback);
            }
        }
        for interactive in [false, true] {
            let mut peer = FramePeer::new();
            let mut surface = LayerSurface {
                surface: peer.surface,
                configured: true,
                width: 100,
                height: 30,
                ..LayerSurface::default()
            };
            let completed = Cell::new(ptr::null_mut());
            let listener = CallbackListener { done };
            let mut painted = 0;
            for model in 1..=100 {
                let now = Duration::from_millis(model * 150);
                surface.pacing.mark_dirty();
                // SAFETY: these are live fixture proxies, not synthetic addresses.
                unsafe {
                    if interactive {
                        surface.grant_frame_recovery();
                    } else {
                        surface.recover_stale_frame(now);
                    }
                    if surface.can_render() {
                        assert!(surface.arm_frame(
                            &listener,
                            (&raw const completed).cast_mut().cast(),
                            now
                        ));
                        surface_commit(surface.surface);
                        surface.pacing.mark_render_succeeded();
                        painted = model;
                    }
                }
                peer.collect();
            }
            assert!(
                peer.commits <= 2,
                "withheld frames caused {} commits (interactive={interactive})",
                peer.commits
            );
            assert_eq!(
                peer.requests, 1,
                "a local proxy drop does not cancel a server callback"
            );
            assert_eq!(peer.pending.len(), 1);
            assert!(surface.pacing.is_dirty());
            assert!(painted < 100);
            assert_eq!(
                frame_recovery_deadline(true, surface.frame_submitted_at, Duration::from_secs(60)),
                None
            );
            peer.reveal();
            assert_eq!(completed.get(), surface.frame);
            assert!(surface.retire_frame(completed.get()));
            // SAFETY: completion retired the still-owned proxy; no more events target it.
            unsafe { proxy_destroy(completed.get().cast()) };
            assert!(
                surface.can_render(),
                "reveal must render the accumulated current model"
            );
            // SAFETY: same live fixture surface, listener and callback storage.
            unsafe {
                assert!(surface.arm_frame(
                    &listener,
                    (&raw const completed).cast_mut().cast(),
                    Duration::from_secs(60)
                ));
                surface_commit(surface.surface);
            }
            painted = 100;
            surface.pacing.mark_render_succeeded();
            peer.collect();
            assert_eq!(painted, 100);
            assert_eq!(peer.requests, 2);
            assert_eq!(peer.pending.len(), 1);
            peer.reveal();
            assert!(surface.retire_frame(completed.get()));
            // SAFETY: this is the owned proxy whose done was just dispatched.
            unsafe { proxy_destroy(completed.get().cast()) };
            assert!(
                !surface.can_render(),
                "a clean reveal must not create a render loop"
            );
            assert!(surface.frame.is_null());
        }
    }

    #[test]
    fn removing_a_surface_with_exhausted_recovery_discards_old_feedback() {
        let callback = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        let mut surface = LayerSurface {
            surface: std::ptr::NonNull::dangling().as_ptr(),
            frame: callback,
            frame_submitted_at: Some(Duration::ZERO),
            configured: true,
            width: 100,
            height: 30,
            ..LayerSurface::default()
        };
        surface.pacing.mark_dirty();
        surface.pacing.mark_frame_submitted();
        assert!(surface.grant_frame_recovery());
        // SAFETY: synthetic proxies, with no native renderer attached.
        unsafe { surface.destroy(true) };
        assert!(!surface.retire_frame(callback));
        assert!(surface.frame.is_null());
        assert!(surface.frame_submitted_at.is_none());
        assert!(!surface.pacing.is_dirty());
        assert!(!surface.can_render());
    }

    #[test]
    fn resize_scale_and_repeated_dirty_updates_do_not_replenish_recovery() {
        let callback = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        let mut surface = LayerSurface {
            surface: std::ptr::NonNull::dangling().as_ptr(),
            frame: callback,
            frame_submitted_at: Some(Duration::ZERO),
            configured: true,
            width: 100,
            height: 30,
            ..LayerSurface::default()
        };
        surface.pacing.mark_dirty();
        surface.pacing.mark_frame_submitted();
        assert!(surface.recover_stale_frame(FRAME_STARVATION_THRESHOLD));
        surface.pacing.mark_frame_submitted();
        surface.pacing.mark_render_succeeded();
        // Configure and scale update geometry but cannot imply visibility or done. Once revealed,
        // the latest size is used; if the surface is removed first, its successor starts fresh.
        surface.width = 200;
        surface.scale = SurfaceScale::Integer(2);
        for _ in 0..100 {
            surface.pacing.mark_dirty();
            assert!(!surface.grant_frame_recovery());
        }
        assert!(!surface.can_render());
        assert!(surface.retire_frame(callback));
        assert!(surface.can_render());
        assert_eq!(surface.physical_size(), Some((400, 60)));
        // SAFETY: all proxies above are explicitly synthetic and there is no renderer.
        unsafe { surface.destroy(true) };
        assert!(!surface.can_render());
        assert!(!surface.retire_frame(callback));
        assert!(surface.frame_submitted_at.is_none());
        assert!(surface.frame.is_null());
    }

    #[test]
    fn no_submission_timestamp_has_no_deadline_or_starvation() {
        assert_eq!(frame_recovery_deadline(true, None, Duration::ZERO), None);
        assert!(!frame_is_starved(true, None, Duration::from_millis(150)));
    }

    #[test]
    fn clean_pending_state_has_no_recovery_deadline() {
        assert_eq!(
            frame_recovery_deadline(false, Some(Duration::ZERO), Duration::ZERO),
            None
        );
    }

    #[test]
    fn dirty_frame_just_before_threshold_has_one_millisecond_remaining() {
        let now = Duration::from_millis(149);
        assert_eq!(
            frame_recovery_deadline(true, Some(Duration::ZERO), now),
            Some(Duration::from_millis(1))
        );
        assert!(!frame_is_starved(true, Some(Duration::ZERO), now));
    }

    #[test]
    fn frame_is_due_exactly_at_threshold() {
        assert_eq!(
            frame_recovery_deadline(true, Some(Duration::ZERO), FRAME_STARVATION_THRESHOLD),
            Some(Duration::ZERO)
        );
        assert!(frame_is_starved(
            true,
            Some(Duration::ZERO),
            FRAME_STARVATION_THRESHOLD
        ));
    }

    #[test]
    fn frame_stays_due_long_after_threshold_without_underflow() {
        let now = Duration::from_secs(10);
        assert_eq!(
            frame_recovery_deadline(true, Some(Duration::ZERO), now),
            Some(Duration::ZERO)
        );
        assert!(frame_is_starved(true, Some(Duration::ZERO), now));
    }

    #[test]
    fn pending_frame_only_21_ms_old_is_not_stale() {
        assert!(!frame_is_starved(
            true,
            Some(Duration::ZERO),
            Duration::from_millis(21)
        ));
    }

    #[test]
    fn interactive_recovery_keeps_callback_and_consumes_shared_allowance() {
        let mut surface = LayerSurface {
            frame: std::ptr::NonNull::<wl_callback>::dangling().as_ptr(),
            frame_submitted_at: Some(Duration::from_millis(21)),
            ..LayerSurface::default()
        };
        surface.pacing.mark_dirty();
        surface.pacing.mark_frame_submitted();

        let callback = surface.frame;
        assert!(surface.grant_frame_recovery());
        assert_eq!(surface.frame, callback);
        assert!(surface.frame_submitted_at.is_none());
        assert!(surface.pacing.can_render(1, 1));
        assert!(!surface.grant_frame_recovery());
        assert!(!surface.recover_stale_frame(Duration::from_secs(60)));
    }

    #[test]
    fn clock_before_submission_gets_full_threshold_and_is_not_starved() {
        let submitted = Duration::from_millis(100);
        assert_eq!(
            frame_recovery_deadline(true, Some(submitted), Duration::ZERO),
            Some(Duration::from_millis(250))
        );
        assert!(!frame_is_starved(true, Some(submitted), Duration::ZERO));
    }

    #[test]
    fn retiring_owned_callback_clears_identity_timestamp_and_readiness() {
        let mut surface = LayerSurface::default();
        let callback = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        let mut foreign_value = 0_u8;
        let foreign = (&raw mut foreign_value).cast::<wl_callback>();
        surface.frame = callback;
        surface.frame_submitted_at = Some(Duration::from_millis(1));
        surface.pacing.mark_dirty();
        surface.pacing.mark_frame_submitted();

        assert!(!surface.retire_frame(foreign));
        assert_eq!(surface.frame, callback);
        assert!(surface.frame_submitted_at.is_some());
        assert!(!surface.pacing.can_render(1, 1));

        assert!(surface.retire_frame(callback));
        assert!(surface.frame.is_null());
        assert!(surface.frame_submitted_at.is_none());
        assert!(surface.pacing.can_render(1, 1));
    }

    #[test]
    fn shutdown_unmap_is_idempotent_and_keeps_owned_objects_for_destroy() {
        let surface_proxy = std::ptr::NonNull::<wl_surface>::dangling().as_ptr();
        let layer_proxy = std::ptr::NonNull::<zwlr_layer_surface_v1>::dangling().as_ptr();
        let frame_proxy = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        let mut surface = LayerSurface {
            surface: surface_proxy,
            layer: layer_proxy,
            frame: frame_proxy,
            configured: true,
            ..LayerSurface::default()
        };
        surface.pacing.mark_dirty();

        assert!(unsafe { surface.unmap_before_destroy(true) });
        assert!(!surface.configured);
        assert_eq!(surface.surface, surface_proxy);
        assert_eq!(surface.layer, layer_proxy);
        assert_eq!(surface.frame, frame_proxy);
        assert!(!unsafe { surface.unmap_before_destroy(true) });
    }

    #[test]
    fn shutdown_unmap_ignores_a_surface_that_never_configured() {
        let mut surface = LayerSurface {
            surface: std::ptr::NonNull::<wl_surface>::dangling().as_ptr(),
            ..LayerSurface::default()
        };

        assert!(!unsafe { surface.unmap_before_destroy(true) });
    }
}
