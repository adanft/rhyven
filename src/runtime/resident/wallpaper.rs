//! The background this shell draws behind everything else.
//!
//! One layer surface per output, on the background layer, covering the whole of it. The image is
//! the same on every monitor because that is the choice already stored — one path, not one per
//! output — and reproducing what is on screen matters more here than offering what could be.
//!
//! It reserves nothing. A bar takes a strip of the output away from windows and says so with an
//! exclusive zone; a background is what windows sit on top of, so it asks for none of it and is
//! pushed aside by nobody.

use super::*;
use crate::render::RenderImage;

/// Anchored to all four edges, which is how a layer surface asks to be the whole output rather
/// than a strip of it: with every anchor set, the compositor sizes it and the zeroes below mean
/// "as large as you make it" rather than "nothing at all".
pub(super) const WALLPAPER_ANCHOR: u32 = 0b1111;
const WALLPAPER_SIZE: (u32, u32) = (0, 0);
/// Reserves nothing and is pushed by nothing. Zero would still let another surface's own zone
/// shrink this one, which for a background means a strip of bare compositor along an edge.
const WALLPAPER_EXCLUSIVE_ZONE: i32 = -1;

/// One background, bound to the output it belongs to.
pub(super) struct Wallpaper {
    pub(super) output_global: u32,
    pub(super) surface: LayerSurface,
    /// The chosen image decoded for this output, with what it was decoded for.
    ///
    /// Held here rather than once for the runtime because the outputs are not the same size, so
    /// one cache between them is no cache at all: each output's decode evicted the last one's,
    /// and every pass decoded every image again. Measured at three point eight seconds of
    /// blocked event loop before it was one per surface.
    pub(super) decoded: Option<(
        std::path::PathBuf,
        i32,
        i32,
        crate::platform::icon::IconPixels,
    )>,
    /// What has been asked of the worker and not yet come back.
    pub(super) awaiting: Option<(std::path::PathBuf, i32, i32)>,
}

#[derive(Default)]
pub(super) struct Wallpapers {
    wallpapers: Vec<Wallpaper>,
}

impl Wallpapers {
    pub(super) fn outputs(&self) -> Vec<u32> {
        self.wallpapers
            .iter()
            .map(|wallpaper| wallpaper.output_global)
            .collect()
    }

    pub(super) fn has_output(&self, output_global: u32) -> bool {
        self.wallpapers
            .iter()
            .any(|wallpaper| wallpaper.output_global == output_global)
    }

    pub(super) fn push(&mut self, wallpaper: Wallpaper) {
        self.wallpapers.push(wallpaper);
    }

    pub(super) fn find_layer(
        &mut self,
        layer: *mut zwlr_layer_surface_v1,
    ) -> Option<&mut Wallpaper> {
        self.wallpapers
            .iter_mut()
            .find(|wallpaper| !layer.is_null() && wallpaper.surface.layer == layer)
    }

    /// Whether a layer belongs to a background, without borrowing it.
    pub(super) fn find_layer_ref(&self, layer: *mut zwlr_layer_surface_v1) -> bool {
        self.wallpapers
            .iter()
            .any(|wallpaper| wallpaper.surface.owns_layer(layer))
    }

    pub(super) fn retire_frame(&mut self, callback: *mut wl_callback) -> bool {
        self.wallpapers
            .iter_mut()
            .any(|wallpaper| wallpaper.surface.retire_frame(callback))
    }

    pub(super) fn take_output(&mut self, output_global: u32) -> Option<LayerSurface> {
        let index = self
            .wallpapers
            .iter()
            .position(|wallpaper| wallpaper.output_global == output_global)?;
        Some(self.wallpapers.remove(index).surface)
    }

    pub(super) fn take_all(&mut self) -> Vec<LayerSurface> {
        std::mem::take(&mut self.wallpapers)
            .into_iter()
            .map(|wallpaper| wallpaper.surface)
            .collect()
    }

    /// The stored scale for an output, and the buffer scale that follows from it, when it moved.
    pub(super) fn update_output_scale(
        &mut self,
        output_global: u32,
        scale: i32,
    ) -> Option<(*mut wl_surface, i32)> {
        let wallpaper = self
            .wallpapers
            .iter_mut()
            .find(|wallpaper| wallpaper.output_global == output_global)?;
        let wanted = SurfaceScale::Integer(scale);
        if wallpaper.surface.scale == wanted {
            return None;
        }
        wallpaper.surface.scale = wanted;
        Some((wallpaper.surface.surface, wanted.buffer_scale()))
    }

    /// Owes every background a frame, for when the choice underneath them changed.
    pub(super) fn mark_all_dirty(&mut self) {
        for wallpaper in &mut self.wallpapers {
            wallpaper.surface.pacing.mark_dirty();
        }
    }

    pub(super) fn at_mut(&mut self, index: usize) -> Option<&mut Wallpaper> {
        self.wallpapers.get_mut(index)
    }
}

impl ResidentRuntime {
    /// Gives every live output a background and takes it from every output that left.
    pub(super) fn resolve_wallpapers(&mut self) {
        if self.presentation_disabled || self.display.is_null() || self.layer_shell.is_null() {
            return;
        }
        let live: Vec<_> = self
            .outputs
            .iter()
            .map(|output| (output.global, output.scale.max(1)))
            .collect();
        for gone in self
            .wallpapers
            .outputs()
            .into_iter()
            .filter(|global| !live.iter().any(|(live, _)| live == global))
            .collect::<Vec<_>>()
        {
            self.destroy_wallpaper(gone);
        }
        for (global, scale) in live {
            if !self.wallpapers.has_output(global) {
                self.create_wallpaper(global, scale);
                continue;
            }
            let Some((surface, buffer_scale)) = self.wallpapers.update_output_scale(global, scale)
            else {
                continue;
            };
            #[cfg(test)]
            if self.uses_synthetic_proxies() {
                continue;
            }
            // SAFETY: an already-live background surface uses compositor v3.
            unsafe {
                surface_set_buffer_scale(surface, buffer_scale);
            }
        }
    }

    fn create_wallpaper(&mut self, output_global: u32, scale: i32) {
        let output = self.output_proxy(output_global);
        let mut surface = LayerSurface {
            scale: SurfaceScale::Integer(scale),
            ..LayerSurface::default()
        };
        #[cfg(test)]
        if self.uses_synthetic_proxies() {
            surface.surface = output.cast();
            surface.layer = output.cast();
            self.wallpapers.push(Wallpaper {
                output_global,
                surface,
                decoded: None,
                awaiting: None,
            });
            return;
        }
        // SAFETY: compositor, layer shell and output are live proxies owned by this runtime.
        unsafe {
            surface.surface = compositor_create_surface(self.compositor);
            if surface.surface.is_null() {
                return;
            }
            surface.layer = layer_shell_get_surface(
                self.layer_shell,
                surface.surface,
                output,
                LAYER_BACKGROUND,
                self.layer_shell_version,
            );
            let data = (self as *mut Self).cast();
            let listener = &self.layer_listener;
            if surface.layer.is_null()
                || add_listener(surface.layer.cast(), listener, data).is_err()
            {
                let synthetic = self.uses_synthetic_proxies();
                surface.destroy(synthetic);
                return;
            }
            layer_set_size(surface.layer, WALLPAPER_SIZE.0, WALLPAPER_SIZE.1);
            layer_set_anchor(surface.layer, WALLPAPER_ANCHOR);
            layer_set_margin(surface.layer, 0, 0, 0, 0);
            layer_set_exclusive_zone(surface.layer, WALLPAPER_EXCLUSIVE_ZONE);
            // A background is not something anybody types into, and asking for the keyboard at
            // all would put it in the running for focus against surfaces that want it.
            layer_set_keyboard_interactivity(surface.layer, 0);
            surface_set_buffer_scale(surface.surface, SurfaceScale::Integer(scale).buffer_scale());
            surface_commit(surface.surface);
        }
        self.wallpapers.push(Wallpaper {
            output_global,
            surface,
            decoded: None,
            awaiting: None,
        });
    }

    /// Draws the stored image across every background, or nothing when there is no image.
    ///
    /// The path is read once for all of them: the choice is one path, so asking the disk about
    /// it per output would be the same answer fetched three times.
    pub(super) fn render_wallpapers(&mut self) {
        let Some(path) = crate::platform::preferences::wallpaper() else {
            return;
        };
        for index in 0..self.wallpapers.outputs().len() {
            self.render_wallpaper(index, &path);
        }
    }

    fn render_wallpaper(&mut self, index: usize, path: &std::path::Path) {
        let now = self.now();
        let data = (self as *mut Self).cast();
        let listener = &self.frame_listener;
        let display = self.display;
        let Some(wallpaper) = self.wallpapers.at_mut(index) else {
            return;
        };
        // SAFETY: production callbacks are live and owned by this layer surface.
        unsafe { wallpaper.surface.recover_stale_frame(now, false) };
        // SAFETY: the display owns this surface and the runtime outlives its frame listener.
        let (width, height) =
            match unsafe { prepare_frame(&mut wallpaper.surface, display, listener, data, now) } {
                FramePrep::Skip => return,
                FramePrep::RendererLost => {
                    let global = wallpaper.output_global;
                    self.log
                        .error("wallpaper.render", "a background lost its renderer");
                    self.destroy_wallpaper(global);
                    return;
                }
                FramePrep::Ready { width, height } => (width, height),
            };
        // Covered against the surface in its own pixels, which is what the renderer draws in.
        // Anything that hangs over an edge is clipped by the surface rather than trimmed here.
        if !self.wallpaper_ready(index, path, width, height) {
            return;
        }
        // Taken once. The pixels and the renderer are different fields of the same surface, so
        // one borrow reaches both; two calls would ask for the collection twice over.
        let Some(wallpaper) = self.wallpapers.at_mut(index) else {
            return;
        };
        let Some((_, _, _, pixels)) = wallpaper.decoded.as_ref() else {
            return;
        };
        // Covered against the surface in its own pixels, which is what the renderer draws in.
        // Anything that hangs over an edge is clipped by the surface rather than trimmed here.
        let Some((x, y, covered_width, covered_height)) = crate::platform::wallpaper::cover(
            (width as f32, height as f32),
            (pixels.width as f32, pixels.height as f32),
        ) else {
            return;
        };
        let image = RenderImage {
            source: path,
            pixels: Some(pixels),
            bounds: Rect::new(x, y, covered_width, covered_height),
            corner_radius: 0.0,
        };
        let scene = RenderScene {
            shapes: &[],
            text: &[],
            icon_glyphs: &[],
            icons: &[],
            images: std::slice::from_ref(&image),
            editor_clip: None,
            confined_text: &[],
            underlays: &[],
            clipped_text: &[],
            scissored_text: &[],
            editor_overlays: &[],
            overlays: &[],
        };
        let target = wallpaper.surface.surface;
        // SAFETY: this background's renderer and surface were prepared for exactly this frame.
        let result = unsafe {
            wallpaper
                .surface
                .renderer
                .as_mut()
                .expect("renderer exists")
                .render(target, width, height, scene)
        };
        if result.is_ok() {
            wallpaper.surface.pacing.mark_render_succeeded();
            return;
        }
        // Reported and torn down after the borrow ends, because both reach the whole runtime.
        let global = wallpaper.output_global;
        self.log
            .error("wallpaper.render", "a background could not be drawn");
        self.destroy_wallpaper(global);
    }

    /// Whether this output already holds the image it needs, and asks for it when it does not.
    ///
    /// Asking is all this does. The decode is seconds of processor for a photograph the size of
    /// a monitor, and this runs where the event loop turns.
    fn wallpaper_ready(
        &mut self,
        index: usize,
        path: &std::path::Path,
        width: i32,
        height: i32,
    ) -> bool {
        let Some(wallpaper) = self.wallpapers.at_mut(index) else {
            return false;
        };
        if wallpaper
            .decoded
            .as_ref()
            .is_some_and(|(kept, kept_width, kept_height, _)| {
                kept == path && *kept_width == width && *kept_height == height
            })
        {
            return true;
        }
        // Asked once per outstanding decode rather than once per frame: a surface that owes a
        // frame owes it every turn until it draws, and a queue of identical requests would push
        // out the ones for the other outputs.
        let wanted = (path.to_path_buf(), width, height);
        if wallpaper.awaiting.as_ref() == Some(&wanted) {
            return false;
        }
        let output_global = wallpaper.output_global;
        let Some(worker) = self.wallpaper_worker.as_ref() else {
            return false;
        };
        let submitted = worker.submit(crate::platform::wallpaper_worker::WallpaperRequest {
            output_global,
            path: path.to_path_buf(),
            width,
            height,
        });
        if submitted && let Some(wallpaper) = self.wallpapers.at_mut(index) {
            wallpaper.awaiting = Some(wanted);
        }
        false
    }

    /// Takes whatever the worker finished and gives it to the output that asked.
    pub(super) fn drain_wallpaper_worker(&mut self) {
        let Some(worker) = self.wallpaper_worker.as_ref() else {
            return;
        };
        for result in worker.drain() {
            let Some(index) = self
                .wallpapers
                .outputs()
                .iter()
                .position(|global| *global == result.output_global)
            else {
                // The output left while this was being decoded. Nothing to give it to.
                continue;
            };
            match result.pixels {
                Ok(pixels) => {
                    if let Some(wallpaper) = self.wallpapers.at_mut(index) {
                        wallpaper.awaiting = None;
                        wallpaper.decoded =
                            Some((result.path, result.width, result.height, pixels));
                        wallpaper.surface.pacing.mark_dirty();
                    }
                }
                Err(error) => {
                    if let Some(wallpaper) = self.wallpapers.at_mut(index) {
                        wallpaper.awaiting = None;
                    }
                    self.log.error(
                        "wallpaper.decode",
                        &format!("{:?} is unusable: {error}", result.path),
                    );
                }
            }
        }
    }

    fn destroy_wallpaper(&mut self, output_global: u32) {
        let synthetic = self.uses_synthetic_proxies();
        if let Some(mut surface) = self.wallpapers.take_output(output_global) {
            // SAFETY: the background surface owns every proxy it destroys here.
            unsafe { surface.destroy(synthetic) };
        }
    }

    pub(super) fn destroy_wallpapers(&mut self) {
        let synthetic = self.uses_synthetic_proxies();
        for mut surface in self.wallpapers.take_all() {
            // SAFETY: the background surface owns every proxy it destroys here.
            unsafe { surface.destroy(synthetic) };
        }
    }
}
