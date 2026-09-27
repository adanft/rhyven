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
use crate::platform::wayland::{
    add_listener, compositor_create_surface, layer_set_anchor, layer_set_exclusive_zone,
    layer_set_keyboard_interactivity, layer_set_margin, layer_set_size, layer_shell_get_surface,
    surface_commit, surface_set_buffer_scale, wl_callback, wl_surface, zwlr_layer_surface_v1,
};
use crate::render::RenderImage;
use crate::render::RenderScene;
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
/// Named rather than a tuple because three of its four parts are only meaningful next to a
/// label: a path, a list of output sizes and an image are not self-describing in that order.
pub(super) struct DecodedWallpaper {
    pub(super) path: std::path::PathBuf,
    /// The outputs this was sized to cover. A set that has since changed means it is stale.
    pub(super) outputs: Vec<(i32, i32)>,
    pub(super) pixels: crate::platform::icon::IconPixels,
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
    pub(super) from: crate::platform::icon::IconPixels,
    pub(super) source: std::path::PathBuf,
    pub(super) started: Instant,
    /// Read once when the change begins, so editing the preference mid-change cannot make one
    /// half of it a different animation from the other.
    pub(super) reveal: crate::render::ImageReveal,
}

impl Fade {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A fade whose start is known, so the wall clock never enters the arithmetic.
    fn fade() -> (Fade, Instant) {
        let started = Instant::now();
        (
            Fade {
                from: crate::platform::icon::IconPixels {
                    width: 1,
                    height: 1,
                    pixels: vec![0, 0, 0, 255],
                },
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
        if !self.wallpaper_ready() {
            return;
        }
        for index in 0..self.wallpapers.len() {
            self.render_wallpaper(index);
        }
    }

    fn render_wallpaper(&mut self, index: usize) {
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
        let Some(decoded) = self.wallpaper_image.as_ref() else {
            return;
        };
        let (pixels, path) = (&decoded.pixels, decoded.path.as_path());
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
            pixels: Some(&fade.from),
            bounds: Rect::new(0.0, 0.0, width as f32, height as f32),
            corner_radius: 0.0,
            opacity: 1.0,
            reveal: crate::render::ImageReveal::Whole,
            progress: 1.0,
        });
        let image = RenderImage {
            source: path,
            pixels: Some(pixels),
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

    /// Whether the one decoded image is ready, and asks for it when it is not.
    ///
    /// One image for every output. The framing is per output and happens while drawing, so
    /// decoding per output read the same file once per monitor to produce pictures that differ
    /// only in how much of each is shown.
    fn wallpaper_ready(&mut self) -> bool {
        let Some(path) = self.wallpaper_chosen.as_deref() else {
            return false;
        };
        // Compared without building anything, because the answer is almost always yes and this
        // runs per frame. The list is only gathered on the rarer path that has to ask for a
        // decode, which happens once per change rather than once per frame.
        if self
            .wallpaper_image
            .as_ref()
            .is_some_and(|kept| kept.path == path && self.wallpapers.cover_the_same(&kept.outputs))
        {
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
        let Some(worker) = self.wallpaper_worker.as_ref() else {
            return false;
        };
        if worker.submit(crate::platform::wallpaper_worker::WallpaperRequest {
            path: path.to_path_buf(),
            outputs: outputs.clone(),
        }) {
            self.wallpaper_awaiting = Some((path.to_path_buf(), outputs));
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
    pub(super) fn drain_wallpaper_worker(&mut self) {
        let Some(worker) = self.wallpaper_worker.as_ref() else {
            return;
        };
        for result in worker.drain() {
            self.wallpaper_awaiting = None;
            match result.pixels {
                Ok(pixels) => {
                    crate::platform::log::slow(
                        "wallpaper.decode",
                        result.spent,
                        &format!(" for {} output(s)", result.outputs.len()),
                    );
                    // The picture on screen becomes the one being left, unless there was none —
                    // the first background of a session arrives over nothing and has nothing to
                    // fade from, so it simply appears.
                    let chosen = reveal_after(self.wallpaper_reveal_last, roll());
                    self.wallpaper_reveal_last = chosen;
                    self.wallpaper_fade = self.wallpaper_image.take().and_then(|leaving| {
                        (leaving.path != result.path).then(|| Fade {
                            from: leaving.pixels,
                            source: leaving.path,
                            started: Instant::now(),
                            reveal: chosen,
                        })
                    });
                    self.wallpaper_image = Some(DecodedWallpaper {
                        path: result.path,
                        outputs: result.outputs,
                        pixels,
                    });
                    self.wallpapers.mark_all_dirty();
                }
                Err(error) => self.log.error(
                    "wallpaper.decode",
                    &format!("{:?} is unusable: {error}", result.path),
                ),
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
