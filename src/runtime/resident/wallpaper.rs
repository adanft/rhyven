//! The background this shell draws behind everything else.
//!
//! One layer surface per output, on the background layer, covering the whole of it. The image is
//! the same on every monitor because that is the choice already stored — one path, not one per
//! output — and reproducing what is on screen matters more here than offering what could be.
//!
//! It reserves nothing. A bar takes a strip of the output away from windows and says so with an
//! exclusive zone; a background is what windows sit on top of, so it asks for none of it and is
//! pushed aside by nobody.

// Named rather than glob-imported, the same way the bar half is. Of the twenty-three names
// `use super::*` pulled in here, two were the runtime's; the rest were Wayland, the render
// scene, the layer surface — reached through the parent because the glob made that free.
use super::{LAYER_BACKGROUND, ResidentRuntime};
use crate::platform::retry::ServiceRetry;
use crate::platform::wayland::{
    add_listener, compositor_create_surface, layer_set_anchor, layer_set_exclusive_zone,
    layer_set_keyboard_interactivity, layer_set_margin, layer_set_size, layer_shell_get_surface,
    surface_commit, surface_set_buffer_scale, wl_callback, wl_surface, zwlr_layer_surface_v1,
};
use crate::render::{ImageData, RenderImage, RenderScene};
use crate::runtime::layer_surface::{FramePrep, LayerSurface, prepare_frame};
use crate::runtime::surface_scale::SurfaceScale;
use crate::shared::ui::Rect;
use std::time::{Duration, Instant};

/// Anchored to all four edges, which is how a layer surface asks to be the whole output rather
/// than a strip of it: with every anchor set, the compositor sizes it and the zeroes below mean
/// "as large as you make it" rather than "nothing at all".
pub(super) const WALLPAPER_ANCHOR: u32 = 0b1111;
const WALLPAPER_SIZE: (u32, u32) = (0, 0);
/// Reserves nothing and is pushed by nothing. Zero would still let another surface's own zone
/// shrink this one, which for a background means a strip of bare compositor along an edge.
const WALLPAPER_EXCLUSIVE_ZONE: i32 = -1;

/// The one decoded background and what it was decoded for.
///
/// Named rather than a tuple because three of its parts are only meaningful next to a label:
/// a path, a list of output sizes and an image are not self-describing in that order. Once the
/// session's shared GPU cache holds a live texture for `(path, width, height)`, `pixels` is
/// released back to the OS so multi-megabyte RGBA buffers are not retained in CPU memory.
pub(super) struct DecodedWallpaper {
    pub(super) path: std::path::PathBuf,
    /// The outputs this was sized to cover. A set that has since changed means it is stale.
    pub(super) outputs: Vec<(i32, i32)>,
    /// Decoded pixel dimensions, kept after CPU pixels are released so surfaces keep addressing
    /// the same shared GPU texture key.
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixels: Option<crate::platform::icon::IconPixels>,
}

impl DecodedWallpaper {
    fn new(
        path: std::path::PathBuf,
        outputs: Vec<(i32, i32)>,
        pixels: crate::platform::icon::IconPixels,
    ) -> Option<Self> {
        let width = u32::try_from(pixels.width)
            .ok()
            .filter(|&width| width > 0)?;
        let height = u32::try_from(pixels.height)
            .ok()
            .filter(|&height| height > 0)?;
        Some(Self {
            path,
            outputs,
            width,
            height,
            pixels: Some(pixels),
        })
    }

    pub(super) fn has_cpu_pixels(&self) -> bool {
        self.pixels.is_some()
    }

    fn image_data(&self) -> ImageData<'_> {
        match self.pixels.as_ref() {
            Some(pixels) => ImageData::Decoded(pixels),
            None => ImageData::GpuCached {
                width: self.width,
                height: self.height,
            },
        }
    }

    fn release_cpu_pixels(&mut self) {
        self.pixels = None;
    }
}

/// Every shape a change can take, which is what a change picks from.
const REVEALS: [crate::render::ImageReveal; 4] = [
    crate::render::ImageReveal::Fade,
    crate::render::ImageReveal::Disc,
    crate::render::ImageReveal::Pixels,
    crate::render::ImageReveal::Wipe,
];

/// The shape the next change takes: any of them except the one before it.
///
/// Excluded rather than merely unlikely, because chance that repeats does not read as chance —
/// the same effect twice running looks like a setting somebody forgot to vary, which is the
/// opposite of what picking at random is for.
fn reveal_after(previous: crate::render::ImageReveal, roll: u64) -> crate::render::ImageReveal {
    // Indexed into the whole set and stepped past a collision, rather than indexed into the set
    // with the previous one removed. Removing it renumbers the rest differently depending on
    // which was removed, and rolls that arrive in step then walk a cycle that misses one shape
    // entirely — which a test caught, having fed it exactly such rolls.
    let count = REVEALS.len() as u64;
    let chosen = REVEALS[(roll % count) as usize];
    if chosen == previous {
        return REVEALS[((roll + 1) % count) as usize];
    }
    chosen
}

/// A number nobody chose, from the only clock this shell already reads.
///
/// Good enough to pick one of four and no more than that is asked of it: a wallpaper animation
/// nobody can predict is a nicety, not a secret.
fn roll() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| u64::from(since.subsec_nanos()))
        .wrapping_mul(6_364_136_223_846_793_005)
        >> 33
}

/// How long one background takes to replace another.
///
/// The daemon this shell replaced faded over a second, and a cut where a fade used to be reads
/// as something breaking rather than something changing. Shorter than that: a second of waiting
/// for a picture you already chose is a second of the shell disagreeing with you about whether
/// it heard.
pub(super) const FADE: Duration = Duration::from_millis(400);

/// The picture being replaced, and how far along its replacement is.
pub(super) struct Fade {
    pub(super) from: Option<crate::platform::icon::IconPixels>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) source: std::path::PathBuf,
    pub(super) started: Instant,
    /// Read once when the change begins, so editing the preference mid-change cannot make one
    /// half of it a different animation from the other.
    pub(super) reveal: crate::render::ImageReveal,
}

impl Fade {
    fn image_data(&self) -> ImageData<'_> {
        match self.from.as_ref() {
            Some(pixels) => ImageData::Decoded(pixels),
            None => ImageData::GpuCached {
                width: self.width,
                height: self.height,
            },
        }
    }

    fn release_cpu_pixels(&mut self) {
        self.from = None;
    }

    /// How much of the arriving picture is showing, from none of it to all of it.
    ///
    /// Eased rather than linear: a crossfade at a constant rate spends its middle at half of
    /// each, which reads as a grey moment rather than one picture becoming another.
    pub(super) fn progress(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started).as_secs_f32();
        let linear = (elapsed / FADE.as_secs_f32()).clamp(0.0, 1.0);
        linear * linear * (3.0 - 2.0 * linear)
    }

    pub(super) fn remaining(&self, now: Instant) -> Option<Duration> {
        FADE.checked_sub(now.saturating_duration_since(self.started))
            .filter(|left| !left.is_zero())
    }
}

/// The last request the worker could not decode, and when it may be asked for again.
///
/// A failure is an answer, and the same request would get the same one. Asking again on the
/// next frame is what turned one unreadable picture into a hundred thousand decodes a second:
/// the answer's wake brought the loop round, the loop asked again, and the next answer woke it
/// once more. So the identical request waits out a backoff, while anything else — another
/// picture, another set of outputs — is asked for at once, because nothing is known about it.
///
/// Retried rather than given up on, because a path can be mended in place: a picture replaced by
/// one this shell can read still appears, within the backoff's ceiling.
#[derive(Default)]
pub(super) struct DecodeRetry {
    request: Option<(std::path::PathBuf, Vec<(i32, i32)>)>,
    retry: ServiceRetry,
}

impl DecodeRetry {
    /// Whether this exact request failed and its wait has not yet run out.
    fn holds_back(&self, path: &std::path::Path, outputs: &[(i32, i32)], now: Duration) -> bool {
        !self.retry.ready(now)
            && self
                .request
                .as_ref()
                .is_some_and(|(failed, sized_for)| failed == path && sized_for == outputs)
    }

    /// Notes a request handed to the worker.
    ///
    /// Its deadline goes with it, so a failure that follows arms a fresh one instead of finding
    /// this one expired and still set — which would let every later failure straight through —
    /// and so the poll is not woken for a request whose answer is already on its way.
    fn submitted(&mut self) {
        self.retry.cancel();
    }

    /// Remembers a request the worker could not decode, and starts the wait before it may be
    /// asked for again.
    fn failed(&mut self, path: std::path::PathBuf, outputs: Vec<(i32, i32)>, now: Duration) {
        self.request = Some((path, outputs));
        self.retry.failed(now);
    }

    /// Forgets the failure and the backoff it built up: a decode worked, or the choice moved.
    pub(super) fn forget(&mut self) {
        self.request = None;
        self.retry.healthy();
    }

    /// How long until a held-back request may be asked for again, for the poll to sleep no
    /// further than.
    ///
    /// Only while that moment is still ahead. A request that has come due is asked for by the
    /// next render pass, and that pass can be a while coming — no surface to draw on, or the
    /// picture from before still covering every output — so reporting it as owed now would hold
    /// the poll at zero until something else changed.
    pub(super) fn remaining(&self, now: Duration) -> Option<Duration> {
        self.retry.remaining(now).filter(|left| !left.is_zero())
    }
}

/// One background, bound to the output it belongs to.
pub(super) struct Wallpaper {
    pub(super) output_global: u32,
    pub(super) surface: LayerSurface,
}

#[derive(Default)]
pub(super) struct Wallpapers {
    wallpapers: Vec<Wallpaper>,
}

impl Wallpapers {
    /// Every surface's size, for deciding what one image has to cover.
    pub(super) fn sizes(&self) -> Vec<(i32, i32)> {
        self.wallpapers
            .iter()
            .map(|wallpaper| (wallpaper.surface.width, wallpaper.surface.height))
            .filter(|(width, height)| *width > 0 && *height > 0)
            .collect()
    }

    /// Whether a decoded image was sized for exactly the surfaces standing now.
    ///
    /// Answered by walking rather than by building a list to compare against: this is asked once
    /// per surface per frame, and the answer is almost always yes.
    pub(super) fn cover_the_same(&self, sized_for: &[(i32, i32)]) -> bool {
        let mut live = self
            .wallpapers
            .iter()
            .map(|wallpaper| (wallpaper.surface.width, wallpaper.surface.height))
            .filter(|(width, height)| *width > 0 && *height > 0);
        sized_for.iter().all(|size| live.next() == Some(*size)) && live.next().is_none()
    }

    pub(super) fn len(&self) -> usize {
        self.wallpapers.len()
    }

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

    pub(super) fn wallpapers_mut(&mut self) -> &mut [Wallpaper] {
        &mut self.wallpapers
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
        });
    }

    /// Draws the stored image across every background, or nothing when there is no image.
    ///
    /// The path is read once for all of them: the choice is one path, so asking the disk about
    /// it per output would be the same answer fetched three times.
    pub(super) fn render_wallpapers(&mut self) {
        // Nothing is copied to get here. The settled choice is a field, and the decoded image
        // holds the path it was decoded from, so drawing needs neither the file it came from nor
        // a copy of its name — both of which this asked for once a frame.
        let now = self.now();
        for index in 0..self.wallpapers.len() {
            if !self.wallpaper_ready(now) {
                return;
            }
            self.render_wallpaper(index);
        }
    }

    fn wallpaper_has_pixels(&self, wallpaper: &DecodedWallpaper) -> bool {
        wallpaper.has_cpu_pixels()
            || self
                .egl
                .has_cached_image(&wallpaper.path, wallpaper.width, wallpaper.height)
    }

    fn fade_has_pixels(&self, fade: &Fade) -> bool {
        fade.from.is_some()
            || self
                .egl
                .has_cached_image(&fade.source, fade.width, fade.height)
    }

    fn render_wallpaper(&mut self, index: usize) {
        if !self
            .wallpaper_image
            .as_ref()
            .is_some_and(|decoded| self.wallpaper_has_pixels(decoded))
        {
            return;
        }
        if self
            .wallpaper_fade
            .as_ref()
            .is_some_and(|fade| !self.fade_has_pixels(fade))
        {
            self.wallpaper_fade = None;
        }
        let now = self.now();
        let data = (self as *mut Self).cast();
        let listener = &self.frame_listener;
        let display = self.display;
        let Some(wallpaper) = self.wallpapers.at_mut(index) else {
            return;
        };
        wallpaper.surface.recover_stale_frame(now);
        // SAFETY: the display owns this surface and the runtime outlives its frame listener.
        let (width, height) = match unsafe {
            prepare_frame(
                &mut wallpaper.surface,
                &mut self.egl,
                display,
                listener,
                data,
                now,
            )
        } {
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
        let Some(decoded) = self.wallpaper_image.as_ref() else {
            return;
        };
        let path = decoded.path.as_path();
        // Framed by the renderer rather than here. `cover_placement` already crops an image to
        // the proportions of the rectangle it is given, so handing it the surface says exactly
        // what oversized bounds said — and this way the geometry stays on screen instead of
        // being drawn three times too wide and clipped.
        // The leaving picture underneath at full strength and the arriving one over it, so the
        // blend is the arriving one appearing rather than both being half-there. Each is framed
        // for this surface on its own, since two pictures need not share proportions.
        let arriving = self
            .wallpaper_fade
            .as_ref()
            .map_or(1.0, |fade| fade.progress(Instant::now()));
        let leaving = self.wallpaper_fade.as_ref().map(|fade| RenderImage {
            source: fade.source.as_path(),
            data: fade.image_data(),
            bounds: Rect::new(0.0, 0.0, width as f32, height as f32),
            corner_radius: 0.0,
            opacity: 1.0,
            reveal: crate::render::ImageReveal::Whole,
            progress: 1.0,
        });
        let image = RenderImage {
            source: path,
            data: decoded.image_data(),
            bounds: Rect::new(0.0, 0.0, width as f32, height as f32),
            corner_radius: 0.0,
            opacity: 1.0,
            reveal: self
                .wallpaper_fade
                .as_ref()
                .map_or(crate::render::ImageReveal::Whole, |fade| fade.reveal),
            progress: arriving,
        };
        // At most two, so they live on the stack. A vector here was a heap allocation per
        // surface per frame, and during a change that is three of them sixty times a second.
        let both;
        let images: &[RenderImage<'_>] = match leaving {
            Some(leaving) => {
                both = [leaving, image];
                &both
            }
            None => std::slice::from_ref(&image),
        };
        let scene = RenderScene {
            shapes: &[],
            text: &[],
            icon_glyphs: &[],
            icons: &[],
            images,
            editor_clip: None,
            confined_text: &[],
            underlays: &[],
            clipped_text: &[],
            scissored_text: &[],
            editor_overlays: &[],
            overlays: &[],
            overlay_icons: &[],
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
            // Once the session's shared GPU cache holds a live texture, drop the CPU RGBA buffer
            // so sibling outputs and subsequent frames reuse the GPU upload with zero retained
            // wallpaper bytes in RAM.
            self.release_uploaded_wallpaper_pixels();
            // The whole wait, from noticing the choice moved to the last background showing it.
            // Reported once per change rather than once per output, because what a person waited
            // for is the picture arriving, not each monitor's share of it.
            if let Some(started) = self.wallpaper_changed_at.take() {
                crate::platform::log::slow("wallpaper.change", started.elapsed(), " to appear");
            }
            return;
        }
        // Reported and torn down after the borrow ends, because both reach the whole runtime.
        let global = wallpaper.output_global;
        self.log
            .error("wallpaper.render", "a background could not be drawn");
        self.destroy_wallpaper(global);
    }

    /// Drops decoded CPU wallpaper pixels once the session's shared GPU cache pins a live texture.
    fn release_uploaded_wallpaper_pixels(&mut self) {
        if let Some(decoded) = self.wallpaper_image.as_mut()
            && decoded.has_cpu_pixels()
            && self
                .egl
                .has_cached_image(&decoded.path, decoded.width, decoded.height)
        {
            decoded.release_cpu_pixels();
        }
        if let Some(fade) = self.wallpaper_fade.as_mut()
            && fade.from.is_some()
            && self
                .egl
                .has_cached_image(&fade.source, fade.width, fade.height)
        {
            fade.release_cpu_pixels();
        }
    }

    /// Whether the one decoded image is ready, and asks for it when it is not.
    ///
    /// One image for every output. The framing is per output and happens while drawing, so
    /// decoding per output read the same file once per monitor to produce pictures that differ
    /// only in how much of each is shown.
    fn wallpaper_ready(&mut self, now: Duration) -> bool {
        let Some(path) = self.wallpaper_chosen.as_deref() else {
            return false;
        };
        // Compared without building anything, because the answer is almost always yes and this
        // runs per frame. Once CPU pixels are dropped, readiness also requires the shared GPU
        // texture to remain live — if every output unplugged and evicted it, re-plugging an
        // output of the same size asks the worker for a fresh decode.
        if self.wallpaper_image.as_ref().is_some_and(|kept| {
            kept.path == path
                && self.wallpapers.cover_the_same(&kept.outputs)
                && self.wallpaper_has_pixels(kept)
        }) {
            return true;
        }
        let outputs = self.wallpapers.sizes();
        if outputs.is_empty() {
            return false;
        }
        // Asked once per outstanding decode. A surface owing a frame owes it every turn until it
        // draws, and a queue of identical requests would be a queue of the same work.
        if self
            .wallpaper_awaiting
            .as_ref()
            .is_some_and(|(awaited, sized_for)| awaited == path && *sized_for == outputs)
        {
            return false;
        }
        // Nor while this same request's last answer was a failure and its wait has not run out.
        // That answer is what brought the loop round to ask, so asking straight back is a loop
        // that needs nothing else to keep it turning.
        if self.wallpaper_retry.holds_back(path, &outputs, now) {
            return false;
        }
        let Some(worker) = self.wallpaper_worker.as_ref() else {
            return false;
        };
        if worker.submit(crate::platform::wallpaper_worker::WallpaperRequest {
            path: path.to_path_buf(),
            outputs: outputs.clone(),
        }) {
            self.wallpaper_awaiting = Some((path.to_path_buf(), outputs));
            self.wallpaper_retry.submitted();
            #[cfg(test)]
            {
                self.wallpaper_requests += 1;
            }
        }
        false
    }

    /// How much of a crossfade is left, or nothing when no picture is being replaced.
    pub(super) fn wallpaper_fade_remaining(&self) -> Option<Duration> {
        self.wallpaper_fade
            .as_ref()
            .and_then(|fade| fade.remaining(Instant::now()))
    }

    /// Takes whatever the worker finished and gives every background a frame to draw it in.
    ///
    /// A failure among them is dated `now`, and its retry counts from there.
    pub(super) fn drain_wallpaper_worker(&mut self, now: Duration) {
        let Some(worker) = self.wallpaper_worker.as_ref() else {
            return;
        };
        for result in worker.drain() {
            self.wallpaper_awaiting = None;
            match result.pixels {
                Ok(pixels) => {
                    let Some(decoded) =
                        DecodedWallpaper::new(result.path.clone(), result.outputs.clone(), pixels)
                    else {
                        self.log.error(
                            "wallpaper.decode",
                            &format!("{:?} decoded with invalid dimensions", result.path),
                        );
                        self.wallpaper_retry
                            .failed(result.path, result.outputs, now);
                        continue;
                    };
                    // Whatever failed before, decoding works now, so a later failure backs off
                    // from one second rather than from wherever the last one had got to.
                    self.wallpaper_retry.forget();
                    crate::platform::log::slow(
                        "wallpaper.decode",
                        result.spent,
                        &format!(" for {} output(s)", decoded.outputs.len()),
                    );
                    // The picture on screen becomes the one being left, unless there was none —
                    // the first background of a session arrives over nothing and has nothing to
                    // fade from, so it simply appears.
                    let chosen = reveal_after(self.wallpaper_reveal_last, roll());
                    self.wallpaper_reveal_last = chosen;
                    self.wallpaper_fade = self.wallpaper_image.take().and_then(|leaving| {
                        (leaving.path != decoded.path && self.wallpaper_has_pixels(&leaving)).then(
                            || Fade {
                                from: leaving.pixels,
                                width: leaving.width,
                                height: leaving.height,
                                source: leaving.path,
                                started: Instant::now(),
                                reveal: chosen,
                            },
                        )
                    });
                    self.wallpaper_image = Some(decoded);
                    self.wallpapers.mark_all_dirty();
                }
                Err(error) => {
                    self.log.error(
                        "wallpaper.decode",
                        &format!("{:?} is unusable: {error}", result.path),
                    );
                    self.wallpaper_retry
                        .failed(result.path, result.outputs, now);
                }
            }
        }
    }

    pub(super) fn destroy_wallpaper(&mut self, output_global: u32) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A fade whose start is known, so the wall clock never enters the arithmetic.
    fn fade() -> (Fade, Instant) {
        let started = Instant::now();
        (
            Fade {
                from: Some(crate::platform::icon::IconPixels {
                    width: 1,
                    height: 1,
                    pixels: vec![0, 0, 0, 255],
                }),
                width: 1,
                height: 1,
                source: std::path::PathBuf::from("/leaving.png"),
                started,
                reveal: crate::render::ImageReveal::Fade,
            },
            started,
        )
    }

    fn sized(sizes: &[(i32, i32)]) -> Wallpapers {
        let mut wallpapers = Wallpapers::default();
        for (width, height) in sizes {
            let surface = LayerSurface {
                width: *width,
                height: *height,
                ..LayerSurface::default()
            };
            wallpapers.push(Wallpaper {
                output_global: 0,
                surface,
            });
        }
        wallpapers
    }

    #[test]
    fn an_image_sized_for_these_surfaces_is_recognised_without_building_a_list() {
        let wallpapers = sized(&[(2560, 1440), (1920, 1080), (1440, 2560)]);

        assert!(wallpapers.cover_the_same(&[(2560, 1440), (1920, 1080), (1440, 2560)]));
        // A monitor that left, one that arrived, one that changed resolution, and the same
        // three in a different arrangement: all of them mean the image was sized for something
        // that is no longer there.
        assert!(!wallpapers.cover_the_same(&[(2560, 1440), (1920, 1080)]));
        assert!(!wallpapers.cover_the_same(&[
            (2560, 1440),
            (1920, 1080),
            (1440, 2560),
            (800, 600)
        ]));
        assert!(!wallpapers.cover_the_same(&[(2560, 1440), (1920, 1200), (1440, 2560)]));
        assert!(!wallpapers.cover_the_same(&[(1920, 1080), (2560, 1440), (1440, 2560)]));
    }

    #[test]
    fn a_surface_with_no_size_yet_is_not_something_to_cover() {
        // A surface exists before the compositor has configured it. Counting it would ask for a
        // decode sized against a zero, and treating it as a change would ask again every frame
        // until it settled.
        let wallpapers = sized(&[(2560, 1440), (0, 0)]);

        assert_eq!(wallpapers.sizes(), vec![(2560, 1440)]);
        assert!(wallpapers.cover_the_same(&[(2560, 1440)]));
    }

    #[test]
    fn a_change_never_takes_the_shape_the_one_before_it_took() {
        // Chance that repeats does not read as chance: the same effect twice running looks like
        // a setting somebody forgot to vary, which is the opposite of picking at random.
        for previous in REVEALS {
            for roll in 0..64 {
                assert_ne!(
                    reveal_after(previous, roll),
                    previous,
                    "{previous:?} came up again after itself at roll {roll}"
                );
            }
        }
    }

    #[test]
    fn every_shape_comes_up_given_enough_changes() {
        // A picker that quietly never reached one of them would look like it worked, and the
        // effect nobody ever saw would be a feature nobody knew was missing.
        let mut seen = std::collections::HashSet::new();
        let mut previous = crate::render::ImageReveal::Whole;
        for roll in 0..64 {
            previous = reveal_after(previous, roll);
            seen.insert(previous);
        }
        assert_eq!(seen.len(), REVEALS.len(), "reached only {seen:?}");
    }

    #[test]
    fn the_first_change_of_a_session_may_take_any_shape() {
        // Nothing came before it, so nothing is excluded — all four remain available rather
        // than one being quietly unreachable at startup.
        let opening: std::collections::HashSet<_> = (0..64)
            .map(|roll| reveal_after(crate::render::ImageReveal::Whole, roll))
            .collect();
        assert_eq!(opening.len(), REVEALS.len());
    }

    #[test]
    fn a_fade_begins_at_none_of_the_new_picture_and_ends_at_all_of_it() {
        let (fade, started) = fade();

        assert_eq!(fade.progress(started), 0.0);
        assert_eq!(fade.progress(started + FADE), 1.0);
        // Past its end it stays finished rather than running on into a value the shader clamps.
        assert_eq!(fade.progress(started + FADE * 3), 1.0);
    }

    #[test]
    fn a_fade_is_eased_rather_than_constant() {
        let (fade, started) = fade();

        // At the midpoint a constant rate and an eased one agree: half of each picture. The
        // difference is at the quarters, where eased moves slower, so the change begins and ends
        // gently instead of starting at full speed.
        assert!((fade.progress(started + FADE / 2) - 0.5).abs() < 0.001);
        assert!(fade.progress(started + FADE / 4) < 0.25);
        assert!(fade.progress(started + FADE * 3 / 4) > 0.75);
    }

    #[test]
    fn a_fade_that_has_run_its_length_owes_no_more_frames() {
        let (fade, started) = fade();

        assert!(fade.remaining(started).is_some());
        assert!(fade.remaining(started + FADE / 2).is_some());
        assert!(fade.remaining(started + FADE).is_none());
        assert!(fade.remaining(started + FADE * 2).is_none());
    }

    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 9"><rect width="16" height="9" fill="red"/></svg>"#;

    /// A file under the system's temporary directory, named for the test that owns it and
    /// removed when that test ends, whichever way it ends.
    struct TempFile(std::path::PathBuf);

    impl TempFile {
        fn new(name: &str) -> Self {
            Self(std::env::temp_dir().join(format!(
                "rhyven-resident-wallpaper-{name}-{}",
                std::process::id()
            )))
        }

        fn oversized(name: &str) -> Self {
            let file = Self::new(name);
            file.oversize();
            file
        }

        fn picture(name: &str) -> Self {
            let file = Self::new(name);
            file.draw();
            file
        }

        /// One byte past what the worker will read for a wallpaper, and sparse, so no disk is
        /// spent on it: the failure every picture over the limit meets, the same however often
        /// it is asked.
        fn oversize(&self) {
            std::fs::File::create(&self.0)
                .unwrap()
                .set_len(crate::platform::icon::InputLimit::Wallpaper.bytes() + 1)
                .unwrap();
        }

        /// A picture this shell can decode.
        fn draw(&self) {
            std::fs::write(&self.0, SVG).unwrap();
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A runtime that reaches nothing outside this process — no bus name, no compositor, and
    /// placeholders for every proxy — with one background per size and `chosen` as the picture.
    fn runtime_covering(sizes: &[(i32, i32)], chosen: &std::path::Path) -> ResidentRuntime {
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("synthetic test".into())).unwrap();
        runtime.synthetic_proxies = true;
        for (output_global, (width, height)) in (1..).zip(sizes) {
            runtime.wallpapers.push(Wallpaper {
                output_global,
                surface: LayerSurface {
                    width: *width,
                    height: *height,
                    ..LayerSurface::default()
                },
            });
        }
        runtime.wallpaper_chosen = Some(chosen.to_path_buf());
        runtime
    }

    /// Waits for the worker to answer the one request it holds, and takes the answer at `now`.
    fn answer(runtime: &mut ResidentRuntime, now: Duration) {
        let fd = runtime.wallpaper_worker.as_ref().expect("worker").fd();
        assert!(
            crate::platform::wake::probe::woken_within(fd, Duration::from_secs(5)),
            "the worker never answered"
        );
        runtime.drain_wallpaper_worker(now);
        assert!(runtime.wallpaper_awaiting.is_none(), "no answer was taken");
    }

    /// One more attempt at the same request, failed at `now`.
    fn failed_once(retry: &mut DecodeRetry, now: Duration) {
        retry.submitted();
        retry.failed("/failed.png".into(), vec![(1920, 1080)], now);
    }

    #[test]
    fn a_failed_decode_is_not_asked_for_again_by_the_next_render_pass() {
        let picture = TempFile::oversized("not-asked-again");
        let mut runtime = runtime_covering(&[(1920, 1080)], &picture.0);
        // Held still throughout, so nothing but the answer itself can bring about another ask.
        let now = Duration::ZERO;

        runtime.wallpaper_ready(now);
        assert!(runtime.wallpaper_awaiting.is_some(), "never asked at all");
        answer(&mut runtime, now);

        // The worker's wake is what brought the loop round, and nothing else has happened.
        for _ in 0..1000 {
            runtime.wallpaper_ready(now);
        }
        assert!(
            runtime.wallpaper_awaiting.is_none(),
            "the request that just failed was asked for again with nothing changed: {:?}",
            runtime.wallpaper_awaiting
        );
        assert_eq!(runtime.wallpaper_requests, 1);
    }

    #[test]
    fn a_failed_decode_is_asked_for_once_each_time_its_backoff_runs_out() {
        let picture = TempFile::oversized("backoff");
        let mut runtime = runtime_covering(&[(1920, 1080)], &picture.0);
        let mut now = Duration::ZERO;
        runtime.wallpaper_ready(now);
        answer(&mut runtime, now);

        for (asked, wait) in (1..).zip([1, 2, 4, 8, 16, 30, 30]) {
            let due = now + Duration::from_secs(wait);
            runtime.wallpaper_ready(due - Duration::from_nanos(1));
            assert_eq!(
                runtime.wallpaper_requests, asked,
                "asked before {wait}s were up"
            );
            // Once, however many frames ask while the answer is outstanding, and however late.
            runtime.wallpaper_ready(due);
            runtime.wallpaper_ready(due);
            runtime.wallpaper_ready(due + Duration::from_secs(3600));
            assert_eq!(
                runtime.wallpaper_requests,
                asked + 1,
                "not asked once after {wait}s"
            );
            answer(&mut runtime, due);
            now = due;
        }
    }

    #[test]
    fn a_new_choice_is_asked_for_at_once_and_backs_off_from_the_start() {
        let first = TempFile::oversized("first-choice");
        let second = TempFile::oversized("second-choice");
        let mut runtime = runtime_covering(&[(1920, 1080)], &first.0);
        runtime.wallpaper_ready(Duration::ZERO);
        answer(&mut runtime, Duration::ZERO);
        let now = Duration::from_secs(1);
        runtime.wallpaper_ready(now);
        answer(&mut runtime, now);
        assert_eq!(
            runtime.wallpaper_retry.remaining(now),
            Some(Duration::from_secs(2))
        );

        runtime.adopt_wallpaper(Some(second.0.clone()));
        assert_eq!(runtime.wallpaper_retry.remaining(now), None);
        runtime.wallpaper_ready(now);
        assert_eq!(
            runtime.wallpaper_requests, 3,
            "waited out another's backoff"
        );
        answer(&mut runtime, now);
        assert_eq!(
            runtime.wallpaper_retry.remaining(now),
            Some(Duration::from_secs(1)),
            "inherited another's backoff"
        );
    }

    #[test]
    fn a_decode_that_works_clears_the_failure_and_its_backoff() {
        let picture = TempFile::oversized("mended");
        let mut runtime = runtime_covering(&[(16, 9)], &picture.0);
        runtime.wallpaper_ready(Duration::ZERO);
        answer(&mut runtime, Duration::ZERO);
        let mut now = Duration::from_secs(1);
        runtime.wallpaper_ready(now);
        answer(&mut runtime, now);

        // Mended in place: the same path, now a picture this shell can read.
        picture.draw();
        now += Duration::from_secs(2);
        assert!(!runtime.wallpaper_ready(now));
        answer(&mut runtime, now);
        assert!(
            runtime.wallpaper_ready(now),
            "the mended picture is not ready"
        );
        assert_eq!(runtime.wallpaper_retry.remaining(now), None);

        // Broken again and asked for again, for a monitor that arrived: one second, not four.
        picture.oversize();
        runtime.wallpapers.push(Wallpaper {
            output_global: 2,
            surface: LayerSurface {
                width: 9,
                height: 16,
                ..LayerSurface::default()
            },
        });
        runtime.wallpaper_ready(now);
        answer(&mut runtime, now);
        assert_eq!(
            runtime.wallpaper_retry.remaining(now),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn a_picture_that_decodes_is_asked_for_at_once_and_fades_in_as_before() {
        let first = TempFile::picture("first-picture");
        let second = TempFile::picture("second-picture");
        let mut runtime = runtime_covering(&[(16, 9)], &first.0);
        let now = Duration::ZERO;

        assert!(!runtime.wallpaper_ready(now));
        assert_eq!(
            runtime.wallpaper_requests, 1,
            "not asked for on the first pass"
        );
        answer(&mut runtime, now);
        assert!(runtime.wallpaper_ready(now));
        // The first picture of a session has nothing to fade from.
        assert!(runtime.wallpaper_fade.is_none());

        runtime.adopt_wallpaper(Some(second.0.clone()));
        assert!(!runtime.wallpaper_ready(now));
        assert_eq!(
            runtime.wallpaper_requests, 2,
            "not asked for on the first pass"
        );
        answer(&mut runtime, now);
        assert!(runtime.wallpaper_ready(now));
        assert_eq!(
            runtime
                .wallpaper_fade
                .as_ref()
                .map(|fade| fade.source.as_path()),
            Some(first.0.as_path())
        );
        assert_eq!(runtime.wallpaper_retry.remaining(now), None);
    }

    #[test]
    fn only_the_request_that_failed_is_held_back() {
        let path = std::path::Path::new("/failed.png");
        let outputs = [(1920, 1080)];
        let mut retry = DecodeRetry::default();
        assert!(!retry.holds_back(path, &outputs, Duration::ZERO));

        failed_once(&mut retry, Duration::ZERO);
        assert!(retry.holds_back(path, &outputs, Duration::ZERO));
        // Another picture, or the same one for a monitor that came or went, is a question that
        // has not been asked yet.
        let other = std::path::Path::new("/other.png");
        assert!(!retry.holds_back(other, &outputs, Duration::ZERO));
        assert!(!retry.holds_back(path, &[(1920, 1080), (1440, 2560)], Duration::ZERO));
        assert!(!retry.holds_back(path, &outputs, Duration::from_secs(1)));

        retry.forget();
        assert!(!retry.holds_back(path, &outputs, Duration::ZERO));
    }

    #[test]
    fn a_retry_wakes_the_poll_only_while_it_is_still_ahead() {
        let mut retry = DecodeRetry::default();
        assert_eq!(retry.remaining(Duration::ZERO), None);

        failed_once(&mut retry, Duration::ZERO);
        assert_eq!(
            retry.remaining(Duration::from_millis(400)),
            Some(Duration::from_millis(600))
        );
        // Due, and asked for by whichever pass comes next. Until one comes there is nothing to
        // wake for: a zero here would spin the loop for as long as nothing could be drawn.
        assert_eq!(retry.remaining(Duration::from_secs(1)), None);
        assert_eq!(retry.remaining(Duration::from_secs(60)), None);
        // Asked for: the answer wakes the loop by itself.
        retry.submitted();
        assert_eq!(retry.remaining(Duration::from_secs(60)), None);

        failed_once(&mut retry, Duration::from_secs(60));
        assert_eq!(
            retry.remaining(Duration::from_secs(60)),
            Some(Duration::from_secs(2))
        );
        retry.forget();
        assert_eq!(retry.remaining(Duration::from_secs(60)), None);
    }

    #[test]
    fn a_pending_retry_bounds_the_resident_poll_and_a_due_one_does_not_hold_it_at_zero() {
        let mut runtime = runtime_covering(&[], std::path::Path::new("/failed.png"));
        // Everything else that bounds the poll, quietened the way the bar's own poll tests do.
        runtime.notification_service_retry.cancel();
        runtime.clock.arm(Duration::ZERO, Duration::from_secs(600));
        runtime
            .stats_timer
            .arm(Duration::ZERO, Duration::from_secs(600));
        runtime.hypr_retry_at = Instant::now() + Duration::from_secs(600);
        assert_eq!(runtime.bounded_timeout(60_000), 60_000);

        // Backed off to its ceiling, which is where a picture that will never decode stays, and
        // far enough ahead that this test cannot outrun it.
        let now = runtime.now();
        for _ in 0..6 {
            failed_once(&mut runtime.wallpaper_retry, now);
        }
        let timeout = runtime.bounded_timeout(60_000);
        assert!((1..=30_000).contains(&timeout), "not bounded: {timeout}");

        // Come due without being asked for, which is what no surface to draw on looks like.
        runtime.started -= Duration::from_secs(31);
        assert_eq!(runtime.bounded_timeout(60_000), 60_000);
    }

    #[test]
    fn finishing_a_wallpaper_fade_marks_backgrounds_dirty_once_to_unpin_leaving_texture() {
        let mut runtime = runtime_covering(&[(1920, 1080)], std::path::Path::new("/arriving.png"));
        let expired = Instant::now() - FADE * 2;
        runtime.wallpaper_fade = Some(Fade {
            from: None,
            width: 1920,
            height: 1080,
            source: std::path::PathBuf::from("/leaving.png"),
            started: expired,
            reveal: crate::render::ImageReveal::Fade,
        });
        assert!(
            !runtime.wallpapers.wallpapers_mut()[0]
                .surface
                .pacing
                .is_dirty()
        );

        runtime.advance_bar_motion();
        assert!(runtime.wallpaper_fade.is_none());
        assert!(
            runtime.wallpapers.wallpapers_mut()[0]
                .surface
                .pacing
                .is_dirty(),
            "finishing a fade must schedule one settled frame so the leaving GPU texture unpins"
        );
        // Clearing dirty and advancing again must not keep re-marking wallpapers dirty.
        runtime.wallpapers.wallpapers_mut()[0]
            .surface
            .pacing
            .mark_render_succeeded();
        runtime.advance_bar_motion();
        assert!(
            !runtime.wallpapers.wallpapers_mut()[0]
                .surface
                .pacing
                .is_dirty()
        );
    }

    #[test]
    fn gpu_cached_wallpaper_releases_cpu_pixels_fades_and_recovers_after_cache_eviction() {
        let first = TempFile::picture("gpu-cached-first");
        let second = TempFile::picture("gpu-cached-second");
        let mut runtime = runtime_covering(&[(16, 9)], &first.0);
        let now = Duration::ZERO;

        assert!(!runtime.wallpaper_ready(now));
        answer(&mut runtime, now);
        assert!(runtime.wallpaper_ready(now));
        let (width, height) = {
            let decoded = runtime.wallpaper_image.as_ref().expect("decoded");
            assert!(decoded.has_cpu_pixels());
            (decoded.width, decoded.height)
        };

        // Before the shared GPU cache holds a live texture, releasing is a no-op.
        runtime.release_uploaded_wallpaper_pixels();
        assert!(
            runtime
                .wallpaper_image
                .as_ref()
                .expect("decoded")
                .has_cpu_pixels()
        );

        // Once the session's shared GPU cache holds the texture, CPU pixels drop while
        // wallpaper_ready stays true and switches to ImageData::GpuCached.
        runtime.egl =
            crate::render::EglSession::test_session_with_cached_image(&first.0, width, height);
        runtime.release_uploaded_wallpaper_pixels();
        {
            let decoded = runtime.wallpaper_image.as_ref().expect("decoded");
            assert!(!decoded.has_cpu_pixels());
            assert!(matches!(
                decoded.image_data(),
                ImageData::GpuCached {
                    width: w,
                    height: h
                } if w == width && h == height
            ));
        }
        assert!(runtime.wallpaper_ready(now));
        assert_eq!(runtime.wallpaper_requests, 1);

        // If every monitor unplugs and evicts the GPU texture, the same resolution automatically
        // triggers a fresh decode rather than drawing a blank background.
        runtime.egl.clear_test_cached_images();
        assert!(!runtime.wallpaper_ready(now));
        assert_eq!(runtime.wallpaper_requests, 2);
        answer(&mut runtime, now);
        assert!(runtime.wallpaper_ready(now));

        // Re-pin first in GPU cache, drop its CPU pixels, then switch to second: crossfade must
        // carry the leaving image as GpuCached without requiring CPU pixels.
        runtime.egl =
            crate::render::EglSession::test_session_with_cached_image(&first.0, width, height);
        runtime.release_uploaded_wallpaper_pixels();
        runtime.adopt_wallpaper(Some(second.0.clone()));
        assert!(!runtime.wallpaper_ready(now));
        answer(&mut runtime, now);
        let fade = runtime.wallpaper_fade.as_ref().expect("fade");
        assert_eq!(fade.source, first.0);
        assert!(fade.from.is_none());
        assert!(matches!(
            fade.image_data(),
            ImageData::GpuCached {
                width: w,
                height: h
            } if w == width && h == height
        ));
    }

    #[test]
    fn evicted_gpu_cached_wallpaper_skips_fade_and_blocks_blank_draw() {
        let first = TempFile::picture("evicted-first");
        let second = TempFile::picture("evicted-second");
        let mut runtime = runtime_covering(&[(16, 9)], &first.0);
        let now = Duration::ZERO;

        assert!(!runtime.wallpaper_ready(now));
        answer(&mut runtime, now);
        let (width, height) = {
            let decoded = runtime.wallpaper_image.as_ref().expect("decoded");
            (decoded.width, decoded.height)
        };
        runtime.egl =
            crate::render::EglSession::test_session_with_cached_image(&first.0, width, height);
        runtime.release_uploaded_wallpaper_pixels();

        // Evict the shared GPU texture (e.g. all outputs dropped or renderer failed).
        runtime.egl.clear_test_cached_images();
        runtime.wallpapers.mark_all_dirty();

        // Direct render_wallpaper must refuse to draw a blank frame and keep the surface dirty.
        runtime.render_wallpaper(0);
        assert!(
            runtime.wallpapers.wallpapers_mut()[0]
                .surface
                .pacing
                .is_dirty()
        );
        // render_wallpapers must immediately re-queue a fresh decode on the same turn.
        runtime.render_wallpapers();
        assert_eq!(runtime.wallpaper_requests, 2);
        // Drain the queued re-decode before switching choices so the worker queue is empty,
        // then drop CPU pixels and evict the shared GPU texture again.
        answer(&mut runtime, now);
        runtime.egl =
            crate::render::EglSession::test_session_with_cached_image(&first.0, width, height);
        runtime.release_uploaded_wallpaper_pixels();
        runtime.egl.clear_test_cached_images();

        // Switching to a new wallpaper while the previous GPU-cached image is already evicted
        // must not start a 400ms fade from a missing texture.
        runtime.adopt_wallpaper(Some(second.0.clone()));
        assert!(!runtime.wallpaper_ready(now));
        answer(&mut runtime, now);
        assert_eq!(
            runtime
                .wallpaper_image
                .as_ref()
                .map(|image| image.path.as_path()),
            Some(second.0.as_path())
        );
        assert!(
            runtime.wallpaper_fade.is_none(),
            "an evicted leaving wallpaper has no texture to fade from"
        );

        // If an active GPU-cached fade loses its leaving texture while the arriving picture is
        // still live, render_wallpaper clears the dead fade before drawing.
        runtime.wallpaper_fade = Some(Fade {
            from: None,
            width,
            height,
            source: first.0.clone(),
            started: Instant::now(),
            reveal: crate::render::ImageReveal::Fade,
        });
        runtime.render_wallpaper(0);
        assert!(runtime.wallpaper_fade.is_none());
    }
}
