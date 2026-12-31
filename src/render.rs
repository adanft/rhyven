//! EGL/OpenGL ES 2 renderer. It deliberately owns no Wayland state.
//!
//! The FFI calls in this module run on the single Wayland dispatch thread.
//! Each runtime owns one `EglSession` with a single shared EGL display, OpenGL ES 2 context,
//! and GL/font cache; each `Renderer` leases that session and owns only its `EGLSurface`,
//! `wl_egl_window`, and visible-image pins. Renderers drop before their Wayland surfaces; the
//! session destroys the shared context, terminates EGL, and releases thread state only after all
//! renderers and before disconnect.

use crate::platform::font::{
    FontRasterizer, RasterizedText, TextPixelFormat, TextRunRequest, is_color_promoted,
};
use crate::platform::icon::{IconPixels, decode_local_image};
use crate::platform::icon_worker::IconBitmapKey;
use crate::platform::wayland::{wl_display, wl_surface};
use crate::shared::ui::{
    Border, Clip, Color, ConstrainedTextGeometry, CornerRadii, FontStack, FontWeight, IconGlyph,
    LineMetrics, Rect, RoundedRect, Text, TextAlignment, TextCursorMap, TextOverflow, TextStyle,
    Tint, cover_placement,
};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_void};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;

mod egl;
pub(crate) use egl::EglSession;

const EGL_NONE: i32 = 0x3038;
const EGL_SURFACE_TYPE: i32 = 0x3033;
const EGL_WINDOW_BIT: i32 = 0x0004;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_ES2_BIT: i32 = 0x0004;
const EGL_RED_SIZE: i32 = 0x3024;
const EGL_GREEN_SIZE: i32 = 0x3023;
const EGL_BLUE_SIZE: i32 = 0x3022;
const EGL_ALPHA_SIZE: i32 = 0x3021;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const GL_COLOR_BUFFER_BIT: u32 = 0x0000_4000;
const GL_FLOAT: u32 = 0x1406;
const GL_TRIANGLES: u32 = 0x0004;
const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: i32 = 0x2601;
const GL_LINEAR_MIPMAP_LINEAR: i32 = 0x2703;
const GL_VERSION: u32 = 0x1F02;
const GL_EXTENSIONS: u32 = 0x1F03;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;
const GL_LUMINANCE: u32 = 0x1909;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_BLEND: u32 = 0x0BE2;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_ONE: u32 = 1;
const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const GL_NO_ERROR: u32 = 0;
const GL_INVALID_ENUM: u32 = 0x0500;
const GL_INVALID_VALUE: u32 = 0x0501;
const MAX_PREVIEW_DIMENSION: u32 = 512;
const MAX_PREVIEW_PIXELS: u32 = MAX_PREVIEW_DIMENSION * MAX_PREVIEW_DIMENSION;
const GL_INVALID_OPERATION: u32 = 0x0502;
const GL_OUT_OF_MEMORY: u32 = 0x0505;
const TEXT_RUN_CACHE_LIMIT: usize = 128;

type EglDisplay = *mut c_void;
type EglConfig = *mut c_void;
type EglSurface = *mut c_void;
type EglContext = *mut c_void;

#[repr(C)]
struct WlEglWindow {
    _private: [u8; 0],
}

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetDisplay(display_id: *mut c_void) -> EglDisplay;
    fn eglInitialize(display: EglDisplay, major: *mut i32, minor: *mut i32) -> u32;
    fn eglChooseConfig(
        display: EglDisplay,
        attributes: *const i32,
        config: *mut EglConfig,
        size: i32,
        count: *mut i32,
    ) -> u32;
    fn eglBindAPI(api: u32) -> u32;
    fn eglCreateContext(
        display: EglDisplay,
        config: EglConfig,
        share: EglContext,
        attributes: *const i32,
    ) -> EglContext;
    fn eglCreateWindowSurface(
        display: EglDisplay,
        config: EglConfig,
        window: *mut c_void,
        attributes: *const i32,
    ) -> EglSurface;
    fn eglMakeCurrent(
        display: EglDisplay,
        draw: EglSurface,
        read: EglSurface,
        context: EglContext,
    ) -> u32;
    fn eglSwapBuffers(display: EglDisplay, surface: EglSurface) -> u32;
    fn eglSwapInterval(display: EglDisplay, interval: i32) -> u32;
    fn eglDestroySurface(display: EglDisplay, surface: EglSurface) -> u32;
    fn eglDestroyContext(display: EglDisplay, context: EglContext) -> u32;
    fn eglGetConfigAttrib(
        display: EglDisplay,
        config: EglConfig,
        attribute: i32,
        value: *mut i32,
    ) -> u32;
    fn eglTerminate(display: EglDisplay) -> u32;
    fn eglReleaseThread() -> u32;
}

#[link(name = "wayland-egl")]
unsafe extern "C" {
    fn wl_egl_window_create(surface: *mut wl_surface, width: i32, height: i32) -> *mut WlEglWindow;
    fn wl_egl_window_resize(window: *mut WlEglWindow, width: i32, height: i32, dx: i32, dy: i32);
    fn wl_egl_window_destroy(window: *mut WlEglWindow);
}

#[link(name = "GLESv2")]
unsafe extern "C" {
    fn glViewport(x: i32, y: i32, width: i32, height: i32);
    fn glClearColor(red: f32, green: f32, blue: f32, alpha: f32);
    fn glClear(mask: u32);
    fn glEnable(cap: u32);
    fn glDisable(cap: u32);
    fn glBlendFunc(source: u32, destination: u32);
    fn glScissor(x: i32, y: i32, width: i32, height: i32);
    fn glCreateShader(shader_type: u32) -> u32;
    fn glShaderSource(shader: u32, count: i32, source: *const *const i8, lengths: *const i32);
    fn glCompileShader(shader: u32);
    fn glGetShaderiv(shader: u32, pname: u32, params: *mut i32);
    fn glDeleteShader(shader: u32);
    fn glCreateProgram() -> u32;
    fn glAttachShader(program: u32, shader: u32);
    fn glLinkProgram(program: u32);
    fn glGetProgramiv(program: u32, pname: u32, params: *mut i32);
    fn glGetProgramInfoLog(program: u32, capacity: i32, length: *mut i32, log: *mut u8);
    fn glGetShaderInfoLog(shader: u32, capacity: i32, length: *mut i32, log: *mut u8);
    fn glDeleteProgram(program: u32);
    fn glUseProgram(program: u32);
    fn glGetAttribLocation(program: u32, name: *const i8) -> i32;
    fn glGetUniformLocation(program: u32, name: *const i8) -> i32;
    fn glUniform2f(location: i32, x: f32, y: f32);
    fn glUniform1f(location: i32, value: f32);
    fn glUniform1i(location: i32, value: i32);
    fn glUniform4f(location: i32, x: f32, y: f32, z: f32, w: f32);
    fn glEnableVertexAttribArray(index: u32);
    fn glDisableVertexAttribArray(index: u32);
    fn glVertexAttribPointer(
        index: u32,
        size: i32,
        data_type: u32,
        normalized: u8,
        stride: i32,
        pointer: *const c_void,
    );
    fn glDrawArrays(mode: u32, first: i32, count: i32);
    fn glGenTextures(count: i32, textures: *mut u32);
    fn glDeleteTextures(count: i32, textures: *const u32);
    fn glGetError() -> u32;
    fn glBindTexture(target: u32, texture: u32);
    fn glTexParameteri(target: u32, name: u32, value: i32);
    fn glPixelStorei(name: u32, value: i32);
    fn glTexImage2D(
        target: u32,
        level: i32,
        internal_format: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        data_type: u32,
        pixels: *const c_void,
    );
    fn glGenerateMipmap(target: u32);
    fn glGetString(name: u32) -> *const u8;
    fn glActiveTexture(texture: u32);
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextRunKey {
    font_stack: FontStack,
    pixel_size: u32,
    content: String,
    maximum_width: Option<i32>,
    /// Part of the key: the same text shaped onto a different number of lines is a different
    /// run, and sharing one cache entry between them would draw the wrong one.
    maximum_lines: u16,
    alignment: TextAlignment,
    overflow: TextOverflow,
    /// Part of the key for the same reason line count is: two weights of one string are two
    /// different bitmaps, and sharing an entry would draw whichever was rasterized first.
    weight: FontWeight,
    /// `None` for tintable runs, which keep sharing one texture across every color exactly as
    /// before. A color-promoted run bakes its rgb into the texture, so it is keyed per
    /// quantized rgb. Alpha is excluded because it is never baked: the shader applies it at
    /// draw time, and keying on it would mint a texture per frame of a fade.
    color: Option<[u8; 3]>,
    /// The tinted ranges, which are part of what the bitmap holds rather than of how it is drawn.
    ///
    /// A run with a link bakes its colors for the same reason a color font does, so two bodies
    /// that read the same and link differently are two bitmaps. Empty for every other run, which
    /// keeps their keys exactly the size they were.
    tints: Vec<(usize, usize, [u8; 3])>,
}

impl TextRunKey {
    fn new(text: Text<'_>, pixel_size: u32) -> Result<Self, String> {
        Ok(Self {
            font_stack: text.style.font_stack,
            pixel_size,
            weight: text.style.weight,
            content: text.content.into(),
            maximum_width: text_width_constraint(
                text.constraint.map(|constraint| constraint.maximum_width),
            )?,
            maximum_lines: text
                .constraint
                .map_or(1, |constraint| constraint.maximum_lines),
            alignment: text
                .constraint
                .map_or(TextAlignment::Start, |constraint| constraint.alignment),
            overflow: text
                .constraint
                .map_or(TextOverflow::Clip, |constraint| constraint.overflow),
            color: baked_key_color(text.content, text.style.color, text.tints),
            tints: text
                .tints
                .iter()
                .map(|tint| {
                    (
                        tint.start,
                        tint.end,
                        [
                            quantized_channel(tint.color.red),
                            quantized_channel(tint.color.green),
                            quantized_channel(tint.color.blue),
                        ],
                    )
                })
                .collect(),
        })
    }
}

#[derive(Clone, Copy)]
struct RoundedRectProgram {
    program: u32,
    position: u32,
    surface_size: i32,
    origin: i32,
    size: i32,
    radii: i32,
    fill: i32,
    border_color: i32,
    border_width: i32,
    softness: i32,
    clip_origin: i32,
    clip_size: i32,
    clip_radii: i32,
}

impl RoundedRectProgram {
    #[allow(clippy::too_many_arguments)]
    fn from_locations(
        program: u32,
        position: i32,
        surface_size: i32,
        origin: i32,
        size: i32,
        radii: i32,
        fill: i32,
        border_color: i32,
        border_width: i32,
        softness: i32,
        clip_origin: i32,
        clip_size: i32,
        clip_radii: i32,
    ) -> Result<Self, String> {
        if position < 0
            || surface_size < 0
            || origin < 0
            || size < 0
            || radii < 0
            || fill < 0
            || border_color < 0
            || border_width < 0
            || softness < 0
            || clip_origin < 0
            || clip_size < 0
            || clip_radii < 0
        {
            return Err("rounded-rect shader is missing an expected attribute or uniform".into());
        }
        Ok(Self {
            program,
            position: position as u32,
            surface_size,
            origin,
            size,
            radii,
            fill,
            border_color,
            border_width,
            softness,
            clip_origin,
            clip_size,
            clip_radii,
        })
    }
}

#[derive(Clone, Copy)]
struct TextProgram {
    program: u32,
    position: u32,
    texcoord: u32,
    surface_size: i32,
    color: i32,
    native: i32,
    glyph: i32,
}

impl TextProgram {
    fn from_locations(
        program: u32,
        position: i32,
        texcoord: i32,
        surface_size: i32,
        color: i32,
        native: i32,
        glyph: i32,
    ) -> Result<Self, String> {
        if position < 0 || texcoord < 0 || surface_size < 0 || color < 0 || native < 0 || glyph < 0
        {
            return Err("text shader is missing an expected attribute or uniform".into());
        }
        Ok(Self {
            program,
            position: position as u32,
            texcoord: texcoord as u32,
            surface_size,
            color,
            native,
            glyph,
        })
    }
}

#[derive(Clone, Copy)]
struct ImageProgram {
    program: u32,
    position: u32,
    texcoord: u32,
    surface_size: i32,
    image_bounds: i32,
    corner_radius: i32,
    opacity: i32,
    reveal: i32,
    progress: i32,
    image: i32,
}

impl ImageProgram {
    #[allow(clippy::too_many_arguments)]
    fn from_locations(
        program: u32,
        position: i32,
        texcoord: i32,
        surface_size: i32,
        image_bounds: i32,
        corner_radius: i32,
        opacity: i32,
        reveal: i32,
        progress: i32,
        image: i32,
    ) -> Result<Self, String> {
        if position < 0
            || texcoord < 0
            || surface_size < 0
            || image_bounds < 0
            || corner_radius < 0
            || opacity < 0
            || reveal < 0
            || progress < 0
            || image < 0
        {
            return Err(
                "image draw failure: shader is missing an expected attribute or uniform".into(),
            );
        }
        Ok(Self {
            program,
            position: position as u32,
            texcoord: texcoord as u32,
            surface_size,
            image_bounds,
            corner_radius,
            opacity,
            reveal,
            progress,
            image,
        })
    }
}

#[derive(Clone, Copy)]
struct TextRunTexture {
    texture: u32,
    width: i32,
    height: i32,
    offset_x: i32,
    offset_y: i32,
    /// Whether the texture carries premultiplied native colors instead of a coverage mask.
    native_color: bool,
}

#[derive(Clone, Copy)]
struct TextRunEntry {
    texture: TextRunTexture,
    last_used: u64,
}

/// Bounded LRU cache of rasterized text-run GPU textures.
///
/// Evicting only the least-recently-used run at capacity keeps hot labels (clock, date, workspace
/// numbers, tray labels) warm even while fast-changing telemetry (throughput, CPU, window titles)
/// churns past [`TEXT_RUN_CACHE_LIMIT`].
#[derive(Default)]
struct TextRunCache {
    entries: HashMap<TextRunKey, TextRunEntry>,
    clock: u64,
}

impl TextRunCache {
    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn get(&mut self, key: &TextRunKey) -> Option<TextRunTexture> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some(entry.texture)
    }

    /// Inserts `texture` for `key`, evicting the least-recently-used entry if at capacity.
    /// Returns any non-zero GL texture name that must be deleted by the caller.
    fn insert(&mut self, key: TextRunKey, texture: TextRunTexture) -> Option<u32> {
        let tick = self.next_tick();
        let mut evicted = None;
        if !self.entries.contains_key(&key)
            && should_evict_text_run_cache(self.entries.len())
            && let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(oldest, _)| oldest.clone())
            && let Some(removed) = self.entries.remove(&oldest_key)
            && removed.texture.texture != 0
        {
            evicted = Some(removed.texture.texture);
        }
        if let Some(replaced) = self.entries.insert(
            key,
            TextRunEntry {
                texture,
                last_used: tick,
            },
        ) && replaced.texture.texture != 0
            && replaced.texture.texture != texture.texture
        {
            evicted = Some(replaced.texture.texture);
        }
        evicted
    }

    fn drain_textures(&mut self, mut delete: impl FnMut(u32)) {
        for (_, entry) in self.entries.drain() {
            if entry.texture.texture != 0 {
                delete(entry.texture.texture);
            }
        }
        self.clock = 0;
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.clock = 0;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RawIconKey {
    width: i32,
    height: i32,
    byte_len: usize,
    hash_a: u64,
    hash_b: u64,
}

impl RawIconKey {
    fn from_pixels(pixels: &IconPixels) -> Self {
        let mut hash_a: u64 = 0xcbf2_9ce4_8422_2325;
        let mut hash_b: u64 = 0x8422_2325_cbf2_9ce4;
        for &byte in &pixels.pixels {
            hash_a ^= u64::from(byte);
            hash_a = hash_a.wrapping_mul(0x0000_0100_0000_01b3);
            hash_b = hash_b.rotate_left(13) ^ u64::from(byte);
            hash_b = hash_b.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        Self {
            width: pixels.width,
            height: pixels.height,
            byte_len: pixels.pixels.len(),
            hash_a,
            hash_b,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum IconTextureKey {
    Named(IconBitmapKey),
    Raw(RawIconKey),
}

impl IconTextureKey {
    fn new(bitmap: &IconBitmapKey) -> Self {
        Self::Named(bitmap.clone())
    }

    fn raw(pixels: &IconPixels) -> Self {
        Self::Raw(RawIconKey::from_pixels(pixels))
    }
}

struct IconTexture {
    texture: u32,
}

#[derive(Clone, Copy)]
struct ImageTexture {
    texture: u32,
    width: i32,
    height: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ImageTextureKey {
    source: PathBuf,
    width: u32,
    height: u32,
}

struct SharedImageEntry {
    texture: Option<ImageTexture>,
    refs: usize,
}

/// Session-wide image texture cache with per-surface reference counting.
///
/// Multiple surfaces (for example wallpapers across outputs) share one uploaded GPU texture, while
/// a surface with no images (such as a status bar or toast) releases only its own pins and never
/// evicts textures still visible on sibling surfaces.
#[derive(Default)]
struct SharedImageCache {
    entries: HashMap<ImageTextureKey, SharedImageEntry>,
}

impl SharedImageCache {
    /// Releases every key previously pinned by one surface that is absent from `next`.
    /// Textures whose reference count reaches zero are moved into `retired`.
    fn release_unused(
        &mut self,
        surface_visible: &mut HashSet<ImageTextureKey>,
        next: &HashSet<ImageTextureKey>,
        retired: &mut Vec<u32>,
    ) {
        surface_visible.retain(|key| {
            if next.contains(key) {
                return true;
            }
            self.decrement(key, retired);
            false
        });
    }

    /// Releases every key pinned by a retiring surface.
    fn release_all(
        &mut self,
        surface_visible: &mut HashSet<ImageTextureKey>,
        retired: &mut Vec<u32>,
    ) {
        for key in surface_visible.drain() {
            self.decrement(&key, retired);
        }
    }

    /// Pins `key` for one surface, invoking `load` only if no surface currently holds it.
    fn pin_or_insert(
        &mut self,
        surface_visible: &mut HashSet<ImageTextureKey>,
        key: ImageTextureKey,
        load: impl FnOnce() -> Option<ImageTexture>,
    ) -> Option<ImageTexture> {
        if !surface_visible.contains(&key) {
            match self.entries.get_mut(&key) {
                Some(entry) => {
                    entry.refs += 1;
                }
                None => {
                    let texture = load();
                    self.entries
                        .insert(key.clone(), SharedImageEntry { texture, refs: 1 });
                }
            }
            surface_visible.insert(key.clone());
        }
        self.entries.get(&key).and_then(|entry| entry.texture)
    }

    /// Pins `key` for one surface only if a live texture is already cached in the session.
    /// A miss returns `None` without inserting a negative cache entry.
    fn pin_existing(
        &mut self,
        surface_visible: &mut HashSet<ImageTextureKey>,
        key: &ImageTextureKey,
    ) -> Option<ImageTexture> {
        let entry = self.entries.get_mut(key)?;
        let texture = entry.texture?;
        if !surface_visible.contains(key) {
            entry.refs += 1;
            surface_visible.insert(key.clone());
        }
        Some(texture)
    }

    pub(super) fn contains_live(&self, key: &ImageTextureKey) -> bool {
        self.entries
            .get(key)
            .is_some_and(|entry| entry.texture.is_some())
    }

    fn decrement(&mut self, key: &ImageTextureKey, retired: &mut Vec<u32>) {
        let remove = match self.entries.get_mut(key) {
            Some(entry) => {
                entry.refs = entry.refs.saturating_sub(1);
                entry.refs == 0
            }
            None => false,
        };
        if remove
            && let Some(entry) = self.entries.remove(key)
            && let Some(texture) = entry.texture
            && texture.texture != 0
        {
            retired.push(texture.texture);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// GL programs, font rasterizer, and texture caches owned by one `EglSession`'s shared context.
#[derive(Default)]
struct SharedResources {
    rounded_rect_program: Option<RoundedRectProgram>,
    text_program: Option<TextProgram>,
    image_program: Option<ImageProgram>,
    /// Why the image program could not be built, once it has failed.
    ///
    /// Kept for two reasons. It is said out loud once instead of never: a program that will not
    /// link takes every icon, every wallpaper thumbnail and the avatar down together, and all the
    /// caller could see was the same fallback a missing icon draws. And it stops the retry: the
    /// program stays `None` on failure, so without this the shell rebuilt the same shaders and
    /// got the same refusal for every image in every frame, for the rest of the session.
    image_program_failure: Option<String>,
    /// Whether the sentence above has been said. One per session, not one per icon per frame.
    reported_image_failure: bool,
    fonts: Option<FontRasterizer>,
    ui_font_family: Option<String>,
    text_runs: TextRunCache,
    icons: HashMap<IconTextureKey, Option<IconTexture>>,
    images: SharedImageCache,
    icon_cache_invalidated: bool,
    /// What this session's context answered about mipmapping non-power-of-two textures. Asked
    /// once, the first time the context is current, since a context cannot answer before then.
    npot_mipmaps: Option<NpotMipmaps>,
    /// GL texture names released when no context was current (or retired across surfaces),
    /// drained on the next current bind or reclaimed when the shared context is destroyed.
    retired_textures: Vec<u32>,
}

impl SharedResources {
    fn fonts_mut(&mut self) -> Result<&mut FontRasterizer, String> {
        if self.fonts.is_none() {
            self.fonts = Some(FontRasterizer::with_ui_font_family(
                self.ui_font_family.clone(),
            )?);
        }
        self.fonts
            .as_mut()
            .ok_or_else(|| "font rasterizer could not be initialized".into())
    }

    /// Updates the session's preferred UI font family and retires cached text textures so the next
    /// frame re-shapes every run in the new family.
    pub(super) fn set_ui_font_family(&mut self, family: Option<String>) {
        if self.ui_font_family == family {
            return;
        }
        self.ui_font_family = family.clone();
        if let Some(fonts) = self.fonts.as_mut() {
            fonts.set_ui_font_family(family);
        }
        self.retire_text_runs_deferred();
    }

    /// What `render` learned from this context once it was current; the ES 2 floor before then,
    /// which no upload reaches since every upload happens inside `render`.
    fn npot_mipmaps(&self) -> NpotMipmaps {
        self.npot_mipmaps.unwrap_or(NpotMipmaps::Unsupported)
    }

    fn has_pending_gpu_cleanup(&self) -> bool {
        !self.retired_textures.is_empty() || (self.icon_cache_invalidated && !self.icons.is_empty())
    }

    /// # Safety
    /// The session's shared EGL context must be current on the calling thread.
    unsafe fn drain_retired_textures(&mut self) {
        for texture in self.retired_textures.drain(..) {
            if texture != 0 {
                // SAFETY: forwarded caller contract.
                unsafe { glDeleteTextures(1, &texture) };
            }
        }
    }

    /// # Safety
    /// The session's shared EGL context must be current on the calling thread.
    unsafe fn clear_icon_textures(&mut self) {
        for texture in self.icons.values().flatten() {
            if texture.texture != 0 {
                // SAFETY: forwarded caller contract.
                unsafe { glDeleteTextures(1, &texture.texture) };
            }
        }
        self.icons.clear();
        self.icon_cache_invalidated = false;
    }

    /// # Safety
    /// The session's shared EGL context must be current on the calling thread.
    unsafe fn clear_text_run_textures(&mut self) {
        self.text_runs.drain_textures(|texture| {
            // SAFETY: forwarded caller contract.
            unsafe { glDeleteTextures(1, &texture) };
        });
    }

    /// Immediately removes every cached text key from CPU memory and queues its GL texture for
    /// deletion on the next current bind or shared-context teardown.
    fn retire_text_runs_deferred(&mut self) {
        let retired = &mut self.retired_textures;
        self.text_runs
            .drain_textures(|texture| retired.push(texture));
    }

    /// Drops CPU-side caches and the font rasterizer right before `eglDestroyContext`.
    fn reset_cpu_state(&mut self) {
        self.rounded_rect_program = None;
        self.text_program = None;
        self.image_program = None;
        self.image_program_failure = None;
        self.reported_image_failure = false;
        self.fonts = None;
        self.text_runs.clear();
        self.icons.clear();
        self.images.clear();
        self.icon_cache_invalidated = false;
        self.npot_mipmaps = None;
        self.retired_textures.clear();
    }
}

/// A physical application icon and its glyph fallback.
pub struct RenderIcon<'a> {
    pub bitmap: Option<&'a IconBitmapKey>,
    pub pixels: Option<&'a IconPixels>,
    pub bounds: Rect,
    pub clip: Option<Rect>,
    pub fallback: IconGlyph<'a>,
}

/// A physical local image request with caller-owned bounds and aspect-ratio policy.
/// The shape one picture takes as it replaces another.
///
/// Every one of these answers the same question — which pixels belong to the arriving picture
/// yet — and differs only in the order it answers it in. `Whole` is the answer for an image that
/// is simply drawn, which is nearly all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ImageReveal {
    #[default]
    Whole,
    /// All of it at once, growing stronger.
    Fade,
    /// A circle opening from the middle outwards.
    Disc,
    /// Blocks arriving in a scattered order.
    Pixels,
    /// A curtain crossing from the left, its edge soft and leaning.
    Wipe,
}

impl ImageReveal {
    /// What the shader is told, which is a number because a shader has no enums.
    const fn as_uniform(self) -> f32 {
        match self {
            Self::Whole => 0.0,
            Self::Fade => 1.0,
            Self::Disc => 2.0,
            Self::Pixels => 3.0,
            Self::Wipe => 4.0,
        }
    }
}

/// Pixel source for one [`RenderImage`] draw.
#[derive(Clone, Copy)]
pub enum ImageData<'a> {
    /// Caller-supplied decoded RGBA pixels, uploaded on first use and cached under
    /// `(source, width, height)`.
    Decoded(&'a IconPixels),
    /// Already uploaded to the session's shared GPU image cache at `(width, height)`.
    /// Reuses that GPU texture without retaining CPU pixels; a cache miss draws nothing
    /// rather than decoding synchronously on the Wayland thread.
    GpuCached { width: u32, height: u32 },
    /// Local file path decoded synchronously at bounded preview dimensions if absent from
    /// the GPU cache.
    LocalPreview,
}

pub struct RenderImage<'a> {
    pub source: &'a Path,
    pub data: ImageData<'a>,
    pub bounds: Rect,
    /// How much of this image reaches the surface, from nothing to all of it.
    ///
    /// One is every image that is simply drawn. Anything less dims the whole of it evenly.
    pub opacity: f32,
    /// The shape this image takes as it arrives over another, and how far along that is.
    pub reveal: ImageReveal,
    pub progress: f32,
    /// Physical radius used by the image shader's antialiased clip.
    pub corner_radius: f32,
}

pub struct Renderer {
    owner: Rc<egl::Display>,
    display: EglDisplay,
    context: EglContext,
    config: EglConfig,
    surface: EglSurface,
    window: *mut WlEglWindow,
    width: i32,
    height: i32,
    /// Whether `eglSwapInterval` has been applied to `self.surface` once current.
    swap_interval_applied: bool,
    /// Distinct image texture keys currently pinned by this surface in the session cache.
    visible_images: HashSet<ImageTextureKey>,
}

/// Ordered render layers for one physical buffer.
pub struct RenderScene<'a> {
    pub shapes: &'a [RoundedRect],
    pub text: &'a [Text<'a>],
    pub icon_glyphs: &'a [IconGlyph<'a>],
    /// A list's own words, each paired with the physical rectangle that cuts it. Drawn with the
    /// surface they belong to, under anything standing over it.
    pub confined_text: &'a [(Rect, Text<'a>)],
    pub icons: &'a [RenderIcon<'a>],
    pub images: &'a [RenderImage<'a>],
    /// What a surface draws over its own content: a scrim, and whatever stands on it.
    pub overlays: &'a [RoundedRect],
    /// Icons standing on those.
    pub overlay_icons: &'a [RenderIcon<'a>],
    /// Physical buffer bounds for editable text and its affordances.
    pub editor_clip: Option<Rect>,
    pub underlays: &'a [RoundedRect],
    pub clipped_text: &'a [Text<'a>],
    /// Text runs paired with the physical rectangle that confines each one.
    pub scissored_text: &'a [(Rect, Text<'a>)],
    /// Editor affordances drawn within `editor_clip`.
    pub editor_overlays: &'a [RoundedRect],
}

impl Renderer {
    /// Authentication's echo-on text must not survive in the session's shared run cache.
    ///
    /// # Safety
    /// Same live-surface/thread requirements as render. On error the caller must drop this
    /// renderer before accepting another input; the EGL context may not be current.
    pub(crate) unsafe fn render_transient(
        &mut self,
        surface: *mut wl_surface,
        width: i32,
        height: i32,
        scene: RenderScene<'_>,
    ) -> Result<(), String> {
        // SAFETY: forwarded caller contract. Successful positive-size rendering leaves the shared
        // context current; non-positive dimensions return before eglMakeCurrent and must use the
        // deferred retirement path rather than calling GL without a guaranteed current context.
        let result = unsafe { self.render(surface, width, height, scene) };
        if result.is_ok() && width > 0 && height > 0 {
            unsafe { self.owner.shared().borrow_mut().clear_text_run_textures() };
        } else {
            // Retire every cached key immediately so echo-on authentication text cannot linger
            // in the shared session cache if render() skipped or failed after rasterizing text.
            self.retire_text_runs_after_error();
        }
        result
    }

    fn retire_text_runs_after_error(&mut self) {
        let shared = &mut *self.owner.shared().borrow_mut();
        shared.retire_text_runs_deferred();
        if !shared.retired_textures.is_empty()
            && !self.display.is_null()
            && !self.surface.is_null()
            && !self.context.is_null()
            // SAFETY: display, surface and shared context remain owned and live here.
            && unsafe { eglMakeCurrent(self.display, self.surface, self.surface, self.context) }
                != 0
        {
            // SAFETY: the shared session context was made current just above.
            unsafe { shared.drain_retired_textures() };
        }
    }

    /// Creates one lightweight surface renderer leasing the session's shared EGL display and context.
    ///
    /// # Safety
    /// `display` remains connected until all renderers drop and `session.shutdown()` completes.
    /// There is exactly one session owner for this connection and its single EGL thread.
    pub(crate) unsafe fn new(
        session: &mut EglSession,
        display: *mut wl_display,
    ) -> Result<Self, String> {
        // SAFETY: forwarded native connection and thread ownership contract.
        let owner = unsafe { session.acquire(display) }?;
        let context = owner.context();
        if context.is_null() {
            return Err("eglCreateContext(OpenGL ES 2) failed".into());
        }

        Ok(Self {
            display: owner.raw,
            context,
            config: owner.config(),
            owner,
            surface: ptr::null_mut(),
            window: ptr::null_mut(),
            width: 0,
            height: 0,
            swap_interval_applied: false,
            visible_images: HashSet::new(),
        })
    }

    /// Draws one complete physical buffer.
    ///
    /// # Safety
    /// `wayland_surface` must be the live surface associated with this renderer
    /// and `width`/`height` must be its positive physical buffer dimensions.
    pub unsafe fn render(
        &mut self,
        wayland_surface: *mut wl_surface,
        width: i32,
        height: i32,
        scene: RenderScene<'_>,
    ) -> Result<(), String> {
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        if self.window.is_null() {
            self.window = unsafe { wl_egl_window_create(wayland_surface, width, height) };
            if self.window.is_null() {
                return Err("wl_egl_window_create failed".into());
            }
            self.surface = unsafe {
                eglCreateWindowSurface(self.display, self.config, self.window.cast(), ptr::null())
            };
            if self.surface.is_null() {
                return Err("eglCreateWindowSurface failed".into());
            }
            self.swap_interval_applied = false;
        } else if width != self.width || height != self.height {
            unsafe { wl_egl_window_resize(self.window, width, height, 0, 0) };
        }
        self.width = width;
        self.height = height;
        if unsafe { eglMakeCurrent(self.display, self.surface, self.surface, self.context) } == 0 {
            return Err("eglMakeCurrent failed".into());
        }
        {
            let mut shared = self.owner.shared().borrow_mut();
            if shared.npot_mipmaps.is_none() {
                // SAFETY: the session's shared context was made current just above.
                shared.npot_mipmaps = Some(unsafe { query_npot_mipmaps() });
            }
        }
        // Prefer zero, but EGL silently clamps requests. The session queried this config's
        // bounds and reported its effective policy. Even zero does not guarantee a nonblocking
        // swap: buffer availability and native-driver synchronization can still wait. Per EGL
        // 1.5 §3.10.3, swap interval is a property of the current draw surface, so setting it
        // once after surface creation avoids a redundant driver call on every frame.
        if !self.swap_interval_applied {
            let interval = self.owner.interval();
            if unsafe { eglSwapInterval(self.display, interval) } == 0 {
                return Err(format!("eglSwapInterval({interval}) failed"));
            }
            self.swap_interval_applied = true;
        }
        {
            let shared = &mut *self.owner.shared().borrow_mut();
            if shared.icon_cache_invalidated {
                // SAFETY: the session's shared context is current.
                unsafe { shared.clear_icon_textures() };
            }
            let next_images: HashSet<_> =
                scene.images.iter().filter_map(image_texture_key).collect();
            shared.images.release_unused(
                &mut self.visible_images,
                &next_images,
                &mut shared.retired_textures,
            );
            // SAFETY: the session's shared context is current.
            unsafe { shared.drain_retired_textures() };
        }

        // The full-screen surface stays transparent; the shader writes only panel pixels.
        unsafe {
            // Reset scissor state before clearing so an earlier mid-frame error on a sibling
            // surface sharing this context cannot clip this frame.
            glDisable(GL_SCISSOR_TEST);
            glViewport(0, 0, width, height);
            glClearColor(0.0, 0.0, 0.0, 0.0);
            glClear(GL_COLOR_BUFFER_BIT);
            // All UI shaders emit premultiplied alpha. Blend layers rather than
            // replacing framebuffer pixels, otherwise antialiased edges expose
            // the transparent surface instead of the panel beneath them.
            glEnable(GL_BLEND);
            glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
            for rounded_rect in scene.shapes {
                self.draw_rounded_rect(width, height, *rounded_rect)?;
            }
            for text_run in scene.text {
                self.draw_text(width, height, *text_run)?;
            }
            for (clip, text_run) in scene.confined_text {
                set_scissor(*clip, width, height);
                self.draw_text(width, height, *text_run)?;
            }
            if !scene.confined_text.is_empty() {
                glDisable(GL_SCISSOR_TEST);
            }
            for icon_glyph in scene.icon_glyphs {
                self.draw_icon_glyph(width, height, *icon_glyph)?;
            }
            self.draw_icons(width, height, scene.icons)?;
            for image in scene.images {
                if let Err(error) = self.draw_image(width, height, image) {
                    self.report_image_failure(&error);
                }
            }
            // Over everything the surface itself drew, and under the editor's layers: a field
            // inside a modal still gets its selection, its glyphs and its caret on top of the
            // dialog they sit in.
            for overlay in scene.overlays {
                self.draw_rounded_rect(width, height, *overlay)?;
            }
            self.draw_icons(width, height, scene.overlay_icons)?;
            if let Some(clip) = scene.editor_clip {
                set_scissor(clip, width, height);
            }
            for underlay in scene.underlays {
                self.draw_rounded_rect(width, height, *underlay)?;
            }
            for text_run in scene.clipped_text {
                self.draw_text(width, height, *text_run)?;
            }
            for (clip, text_run) in scene.scissored_text {
                set_scissor(*clip, width, height);
                self.draw_text(width, height, *text_run)?;
            }
            // The selection runs narrowed the scissor; the caret still owns the whole field.
            if !scene.scissored_text.is_empty()
                && let Some(clip) = scene.editor_clip
            {
                set_scissor(clip, width, height);
            }
            for overlay in scene.editor_overlays {
                self.draw_rounded_rect(width, height, *overlay)?;
            }
            if scene.editor_clip.is_some() || !scene.scissored_text.is_empty() {
                glDisable(GL_SCISSOR_TEST);
            }
            // Timed because this is the call that took the shell down. It blocked forever on a
            // frame the compositor was never going to send, and nothing anywhere said so: the
            // fault was found with `/proc` counters after the fact. A swap that reports its own
            // length says it on the first one.
            let started = std::time::Instant::now();
            let swapped = eglSwapBuffers(self.display, self.surface);
            crate::platform::log::slow("render.swap", started.elapsed(), "");
            if swapped == 0 {
                return Err("eglSwapBuffers failed".into());
            }
        }
        Ok(())
    }

    /// Shapes the unconstrained, start-aligned editor line into immutable cursor data.
    pub fn text_cursor_map(
        &mut self,
        text: Text<'_>,
        revision: u64,
        selection: Option<Range<usize>>,
    ) -> Result<TextCursorMap, String> {
        if text.style.size <= 0.0 || !text.style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let pixel_size = text.style.size.round().max(1.0) as u32;
        let mut shared = self.owner.shared().borrow_mut();
        shared.fonts_mut()?.cursor_map(
            TextRunRequest {
                weight: text.style.weight,
                content: text.content,
                font_stack: text.style.font_stack,
                pixel_size,
                maximum_width: None,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::Clip,
                color: text.style.color,
                tints: text.tints,
            },
            revision,
            selection,
        )
    }

    /// Shapes a display line under its own constraint, so cursor positions match the glyphs the
    /// user actually sees. Mapping a pointer against an unconstrained shaping would drift as
    /// soon as the line ellipsizes.
    pub fn constrained_cursor_map(&mut self, text: Text<'_>) -> Result<TextCursorMap, String> {
        if text.style.size <= 0.0 || !text.style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let pixel_size = text.style.size.round().max(1.0) as u32;
        let constraint = text.constraint;
        let mut shared = self.owner.shared().borrow_mut();
        shared.fonts_mut()?.cursor_map(
            TextRunRequest {
                weight: text.style.weight,
                content: text.content,
                font_stack: text.style.font_stack,
                pixel_size,
                maximum_width: constraint.map(|constraint| constraint.maximum_width as i32),
                maximum_lines: constraint.map_or(1, |constraint| constraint.maximum_lines),
                alignment: constraint
                    .map_or(TextAlignment::Start, |constraint| constraint.alignment),
                overflow: constraint.map_or(TextOverflow::Clip, |constraint| constraint.overflow),
                color: text.style.color,
                tints: text.tints,
            },
            0,
            None,
        )
    }

    /// Measures only the tail caret under the display run's exact shaping constraints.
    pub(crate) fn tail_cursor_x(&mut self, text: Text<'_>) -> Result<f32, String> {
        if text.style.size <= 0.0 || !text.style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let mut shared = self.owner.shared().borrow_mut();
        shared.fonts_mut()?.tail_cursor_x(text_run_request(
            text,
            text.style.size.round().max(1.0) as u32,
        )?)
    }

    /// Ink center under the painted run's exact constraint, without retaining its contents.
    pub(crate) fn constrained_ink_center(&mut self, text: Text<'_>) -> Result<f32, String> {
        if text.style.size <= 0.0 || !text.style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let mut shared = self.owner.shared().borrow_mut();
        shared.fonts_mut()?.run_ink_center(text_run_request(
            text,
            text.style.size.round().max(1.0) as u32,
        )?)
    }

    /// Measures complete wrapped-line ranges without rasterizing an oversized paragraph bitmap.
    pub(crate) fn wrapped_line_ranges(
        &mut self,
        text: Text<'_>,
    ) -> Result<Vec<Range<usize>>, String> {
        let mut shared = self.owner.shared().borrow_mut();
        shared.fonts_mut()?.wrapped_line_ranges(text_run_request(
            text,
            text.style.size.round().max(1.0) as u32,
        )?)
    }

    /// Shapes a constrained display run into visible multiline hit and range geometry.
    pub fn constrained_text_geometry(
        &mut self,
        text: Text<'_>,
    ) -> Result<ConstrainedTextGeometry, String> {
        if text.style.size <= 0.0 || !text.style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let pixel_size = text.style.size.round().max(1.0) as u32;
        let mut shared = self.owner.shared().borrow_mut();
        shared
            .fonts_mut()?
            .constrained_geometry(text_run_request(text, pixel_size)?)
    }

    /// How many lines a run wraps onto at its own constraint, capped by that constraint's line
    /// budget. Layout asks this before it can know how tall a card is.
    pub fn wrapped_line_count(&mut self, text: Text<'_>) -> Result<u16, String> {
        if text.style.size <= 0.0 || !text.style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let pixel_size = text.style.size.round().max(1.0) as u32;
        let mut shared = self.owner.shared().borrow_mut();
        shared
            .fonts_mut()?
            .line_count(text_run_request(text, pixel_size)?)
    }

    /// Returns renderer-owned Pango line metrics for a physical text style.
    pub fn line_metrics(&mut self, style: TextStyle) -> Result<LineMetrics, String> {
        if style.size <= 0.0 || !style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let pixel_size = style.size.round().max(1.0) as u32;
        let mut shared = self.owner.shared().borrow_mut();
        shared.fonts_mut()?.line_metrics(TextRunRequest {
            weight: style.weight,
            content: "Ag",
            font_stack: style.font_stack,
            pixel_size,
            maximum_width: None,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
            color: style.color,
            tints: &[],
        })
    }

    /// Returns the logical width one unconstrained single-line run would occupy in this style.
    pub fn text_width(&mut self, content: &str, style: TextStyle) -> Result<f32, String> {
        if style.size <= 0.0 || !style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let pixel_size = style.size.round().max(1.0) as u32;
        let mut shared = self.owner.shared().borrow_mut();
        shared.fonts_mut()?.run_width(TextRunRequest {
            weight: style.weight,
            content,
            font_stack: style.font_stack,
            pixel_size,
            maximum_width: None,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
            color: style.color,
            tints: &[],
        })
    }

    /// [`Self::text_width`]'s vertical sibling: how far above the baseline a run's ink is
    /// centered. See `run_ink_center` for why ink, not the font's declared line.
    pub fn text_ink_center(&mut self, content: &str, style: TextStyle) -> Result<f32, String> {
        if style.size <= 0.0 || !style.size.is_finite() {
            return Err("text size must be positive".into());
        }
        let pixel_size = style.size.round().max(1.0) as u32;
        let mut shared = self.owner.shared().borrow_mut();
        shared.fonts_mut()?.run_ink_center(TextRunRequest {
            weight: style.weight,
            content,
            font_stack: style.font_stack,
            pixel_size,
            maximum_width: None,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
            color: style.color,
            tints: &[],
        })
    }

    unsafe fn draw_rounded_rect(
        &mut self,
        surface_width: i32,
        surface_height: i32,
        rounded_rect: RoundedRect,
    ) -> Result<(), String> {
        let rounded_rect = rounded_rect.sanitized();
        let program = {
            let mut shared = self.owner.shared().borrow_mut();
            match shared.rounded_rect_program {
                Some(program) => program,
                None => {
                    let program = unsafe { create_rounded_rect_program()? };
                    shared.rounded_rect_program = Some(program);
                    program
                }
            }
        };
        unsafe { glUseProgram(program.program) };

        let border = rounded_rect.border.unwrap_or(Border {
            width: 0.0,
            color: Color::TRANSPARENT,
        });
        // Include pixels outside the bounds so the complete AA transition is rendered.
        let padding = (rounded_rect.softness + border.width).max(1.0);
        let vertices: [f32; 12] = [
            -padding,
            -padding,
            rounded_rect.bounds.width + padding,
            -padding,
            -padding,
            rounded_rect.bounds.height + padding,
            -padding,
            rounded_rect.bounds.height + padding,
            rounded_rect.bounds.width + padding,
            -padding,
            rounded_rect.bounds.width + padding,
            rounded_rect.bounds.height + padding,
        ];
        unsafe {
            glUniform2f(
                program.surface_size,
                surface_width as f32,
                surface_height as f32,
            );
            glUniform2f(program.origin, rounded_rect.bounds.x, rounded_rect.bounds.y);
            glUniform2f(
                program.size,
                rounded_rect.bounds.width,
                rounded_rect.bounds.height,
            );
            glUniform4f(
                program.radii,
                rounded_rect.radii.top_left,
                rounded_rect.radii.top_right,
                rounded_rect.radii.bottom_right,
                rounded_rect.radii.bottom_left,
            );
            glUniform4f(
                program.fill,
                rounded_rect.fill.red,
                rounded_rect.fill.green,
                rounded_rect.fill.blue,
                rounded_rect.fill.alpha,
            );
            glUniform4f(
                program.border_color,
                border.color.red,
                border.color.green,
                border.color.blue,
                border.color.alpha,
            );
            glUniform1f(program.border_width, border.width);
            // A zero-sized clip is how the shader is told there is none.
            let clip = rounded_rect.clip.unwrap_or(Clip {
                bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                radii: CornerRadii::all(0.0),
            });
            glUniform2f(
                program.clip_origin,
                clip.bounds.x - rounded_rect.bounds.x,
                clip.bounds.y - rounded_rect.bounds.y,
            );
            glUniform2f(program.clip_size, clip.bounds.width, clip.bounds.height);
            glUniform4f(
                program.clip_radii,
                clip.radii.top_left,
                clip.radii.top_right,
                clip.radii.bottom_right,
                clip.radii.bottom_left,
            );
            glUniform1f(program.softness, rounded_rect.softness);
            glVertexAttribPointer(
                program.position,
                2,
                GL_FLOAT,
                0,
                0,
                vertices.as_ptr().cast(),
            );
            glEnableVertexAttribArray(program.position);
            glDrawArrays(GL_TRIANGLES, 0, 6);
            glDisableVertexAttribArray(program.position);
        }
        Ok(())
    }

    unsafe fn draw_text(
        &mut self,
        surface_width: i32,
        surface_height: i32,
        text: Text<'_>,
    ) -> Result<(), String> {
        if text.style.size <= 0.0 || !text.style.size.is_finite() {
            return Ok(());
        }
        // A run with no room draws nothing. Layouts produce zero-width slots for ordinary
        // reasons — a name nothing measured yet, a column squeezed to nothing by what is beside
        // it — and treating one as a failure took the whole surface down with it: every
        // notification on screen removed because one sender left its application name blank.
        //
        // Not finite is different and stays an error. A width of zero is an answer; a width of
        // NaN is a bug, and swallowing it here would hide the thing worth finding.
        if has_no_room(text) {
            return Ok(());
        }
        let pixel_size = text.style.size.round().max(1.0) as u32;
        let key = TextRunKey::new(text, pixel_size)?;
        let (program, texture) = {
            let mut shared = self.owner.shared().borrow_mut();
            let program = match shared.text_program {
                Some(program) => program,
                None => {
                    let program = unsafe { create_text_program()? };
                    shared.text_program = Some(program);
                    program
                }
            };
            let texture = match shared.text_runs.get(&key) {
                Some(texture) => texture,
                None => {
                    let run = shared
                        .fonts_mut()?
                        .rasterize(text_run_request(text, pixel_size)?)?;
                    let texture = unsafe { upload_text_run_texture(run) }?;
                    if let Some(evicted) = shared.text_runs.insert(key, texture) {
                        // SAFETY: the session's shared context is current during render.
                        unsafe { glDeleteTextures(1, &evicted) };
                    }
                    texture
                }
            };
            (program, texture)
        };
        unsafe { self.draw_text_run(program, surface_width, surface_height, &texture, text) }?;
        Ok(())
    }

    /// Says once why no picture in this shell can be drawn.
    ///
    /// Once, on the first frame that meets it, and never again — the alternative is a line per
    /// icon per frame, which is a log nobody reads about a fault nobody can miss. It goes to
    /// stderr rather than through a logger because a renderer owns none: it is handed a scene and
    /// a surface, and adding a logger to it to say one sentence would be the wrong trade.
    fn report_image_failure(&mut self, error: &str) {
        let mut shared = self.owner.shared().borrow_mut();
        if shared.reported_image_failure {
            return;
        }
        shared.reported_image_failure = true;
        eprintln!(
            "rhyven: no picture can be drawn on this display — {error}\n\
             rhyven: every icon, wallpaper and avatar will fall back to a glyph"
        );
    }

    unsafe fn draw_icon_glyph(
        &mut self,
        surface_width: i32,
        surface_height: i32,
        icon_glyph: IconGlyph<'_>,
    ) -> Result<(), String> {
        if icon_glyph.style.size <= 0.0 || !icon_glyph.style.size.is_finite() {
            return Ok(());
        }
        let pixel_size = icon_glyph.style.size.round().max(1.0) as u32;
        let key = icon_glyph_run_key(icon_glyph, pixel_size);
        let (program, texture) = {
            let mut shared = self.owner.shared().borrow_mut();
            let program = match shared.text_program {
                Some(program) => program,
                None => {
                    let program = unsafe { create_text_program()? };
                    shared.text_program = Some(program);
                    program
                }
            };
            let texture = match shared.text_runs.get(&key) {
                Some(texture) => texture,
                None => {
                    let run = shared
                        .fonts_mut()?
                        .rasterize(icon_glyph_run_request(icon_glyph, pixel_size))?;
                    let texture = unsafe { upload_text_run_texture(run) }?;
                    if let Some(evicted) = shared.text_runs.insert(key, texture) {
                        // SAFETY: the session's shared context is current during render.
                        unsafe { glDeleteTextures(1, &evicted) };
                    }
                    texture
                }
            };
            (program, texture)
        };
        unsafe {
            self.draw_icon_glyph_run(program, surface_width, surface_height, &texture, icon_glyph)
        }
    }

    unsafe fn draw_text_run(
        &self,
        program: TextProgram,
        surface_width: i32,
        surface_height: i32,
        text_run: &TextRunTexture,
        text: Text<'_>,
    ) -> Result<(), String> {
        if text_run.texture == 0 || text_run.width == 0 || text_run.height == 0 {
            return Ok(());
        }
        unsafe { glUseProgram(program.program) };
        let (x, y) = snapped_text_run_origin(text.baseline, text_run);
        let width = text_run.width as f32;
        let height = text_run.height as f32;
        let positions = [
            x,
            y,
            x + width,
            y,
            x,
            y + height,
            x,
            y + height,
            x + width,
            y,
            x + width,
            y + height,
        ];
        let texcoords = [
            0.0_f32, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0,
        ];
        unsafe {
            glUniform2f(
                program.surface_size,
                surface_width as f32,
                surface_height as f32,
            );
            glUniform4f(
                program.color,
                text.style.color.red,
                text.style.color.green,
                text.style.color.blue,
                text.style.color.alpha,
            );
            // A native-color texture already carries its premultiplied rgb; the shader then
            // uses u_color only for its alpha, so fades keep working.
            glUniform1f(
                program.native,
                if text_run.native_color { 1.0 } else { 0.0 },
            );
            glUniform1i(program.glyph, 0);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, text_run.texture);
            glVertexAttribPointer(
                program.position,
                2,
                GL_FLOAT,
                0,
                0,
                positions.as_ptr().cast(),
            );
            glVertexAttribPointer(
                program.texcoord,
                2,
                GL_FLOAT,
                0,
                0,
                texcoords.as_ptr().cast(),
            );
            glEnableVertexAttribArray(program.position);
            glEnableVertexAttribArray(program.texcoord);
            glDrawArrays(GL_TRIANGLES, 0, 6);
            glDisableVertexAttribArray(program.position);
            glDisableVertexAttribArray(program.texcoord);
        }
        Ok(())
    }

    unsafe fn draw_icon_glyph_run(
        &self,
        program: TextProgram,
        surface_width: i32,
        surface_height: i32,
        text_run: &TextRunTexture,
        icon_glyph: IconGlyph<'_>,
    ) -> Result<(), String> {
        if text_run.texture == 0 || text_run.width <= 0 || text_run.height <= 0 {
            return Ok(());
        }
        let Some(bounds) = composed_icon_ink_bounds(icon_glyph.visual_bounds, text_run) else {
            return Ok(());
        };
        unsafe { glUseProgram(program.program) };
        let positions = rotated_quad(
            bounds,
            (
                icon_glyph.visual_bounds.x + icon_glyph.visual_bounds.width * 0.5,
                icon_glyph.visual_bounds.y + icon_glyph.visual_bounds.height * 0.5,
            ),
            icon_glyph.rotation,
        );
        let texcoords = [
            0.0_f32, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0,
        ];
        unsafe {
            glUniform2f(
                program.surface_size,
                surface_width as f32,
                surface_height as f32,
            );
            glUniform4f(
                program.color,
                icon_glyph.style.color.red,
                icon_glyph.style.color.green,
                icon_glyph.style.color.blue,
                icon_glyph.style.color.alpha,
            );
            glUniform1f(
                program.native,
                if text_run.native_color { 1.0 } else { 0.0 },
            );
            glUniform1i(program.glyph, 0);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, text_run.texture);
            glVertexAttribPointer(
                program.position,
                2,
                GL_FLOAT,
                0,
                0,
                positions.as_ptr().cast(),
            );
            glVertexAttribPointer(
                program.texcoord,
                2,
                GL_FLOAT,
                0,
                0,
                texcoords.as_ptr().cast(),
            );
            glEnableVertexAttribArray(program.position);
            glEnableVertexAttribArray(program.texcoord);
            glDrawArrays(GL_TRIANGLES, 0, 6);
            glDisableVertexAttribArray(program.position);
            glDisableVertexAttribArray(program.texcoord);
        }
        Ok(())
    }

    unsafe fn ensure_image_program(&mut self) -> Result<ImageProgram, String> {
        let mut shared = self.owner.shared().borrow_mut();
        if let Some(failure) = &shared.image_program_failure {
            return Err(failure.clone());
        }
        match shared.image_program {
            Some(program) => Ok(program),
            None => match unsafe { create_image_program() } {
                Ok(program) => {
                    shared.image_program = Some(program);
                    Ok(program)
                }
                Err(error) => {
                    let failure = format!("image program failure: {error}");
                    shared.image_program_failure = Some(failure.clone());
                    Err(failure)
                }
            },
        }
    }
    /// Draws a layer of icons, each cut to its own clip.
    ///
    /// # Safety
    /// The session's shared context must be current on this renderer's surface.
    unsafe fn draw_icons(
        &mut self,
        width: i32,
        height: i32,
        icons: &[RenderIcon<'_>],
    ) -> Result<(), String> {
        // SAFETY: the caller's contract is the one each of these calls asks for.
        unsafe {
            for icon in icons {
                if let Some(clip) = icon.clip {
                    set_scissor(clip, width, height);
                }
                match self.draw_icon(width, height, icon) {
                    Ok(true) => {}
                    Ok(false) => self.draw_icon_glyph(width, height, icon.fallback)?,
                    // An icon that could not be drawn falls back to its glyph either way — but a
                    // renderer that cannot draw ANY icon is not a missing picture, and the two
                    // looked identical from a chair for exactly as long as this said nothing.
                    Err(error) => {
                        self.report_image_failure(&error);
                        self.draw_icon_glyph(width, height, icon.fallback)?;
                    }
                }
                if icon.clip.is_some() {
                    glDisable(GL_SCISSOR_TEST);
                }
            }
        }
        Ok(())
    }

    unsafe fn draw_icon(
        &mut self,
        surface_width: i32,
        surface_height: i32,
        icon: &RenderIcon<'_>,
    ) -> Result<bool, String> {
        if !icon_is_ready(icon) {
            return Ok(false);
        }
        // Which `icon_is_ready` just answered; this binds what it found.
        let Some(pixels) = icon.pixels else {
            return Ok(false);
        };
        // Named icons cache under their resolved bitmap key; raw application-published icons
        // (such as tray pixmaps) cache under a 128-bit content + dimension digest so ordinary
        // bar redraws reuse the GPU upload instead of creating and deleting a texture per frame.
        let (key, cache_failures) = match icon.bitmap {
            Some(bitmap) => (IconTextureKey::new(bitmap), true),
            None => (IconTextureKey::raw(pixels), false),
        };
        let texture = {
            let mut shared = self.owner.shared().borrow_mut();
            let npot = shared.npot_mipmaps();
            if !shared.icons.contains_key(&key) {
                if shared.icons.len() >= 64 {
                    unsafe { shared.clear_icon_textures() };
                }
                match unsafe { upload_icon_texture(pixels, npot) } {
                    Ok(texture) => {
                        shared.icons.insert(key.clone(), Some(texture));
                    }
                    Err(error) => {
                        if cache_failures {
                            shared.icons.insert(key.clone(), None);
                        }
                        return Err(error);
                    }
                }
            }
            let Some(texture) = shared.icons.get(&key).and_then(Option::as_ref) else {
                return Ok(false);
            };
            texture.texture
        };
        unsafe { self.draw_icon_texture(surface_width, surface_height, icon, pixels, texture) }
    }

    unsafe fn draw_icon_texture(
        &mut self,
        surface_width: i32,
        surface_height: i32,
        icon: &RenderIcon<'_>,
        pixels: &IconPixels,
        texture: u32,
    ) -> Result<bool, String> {
        let program = unsafe { self.ensure_image_program()? };
        unsafe { glUseProgram(program.program) };
        let bounds = contained_icon_bounds(icon.bounds, pixels.width, pixels.height);
        let (image_bounds_values, icon_corner_radius) = icon_image_parameters(bounds);
        let x = bounds.x;
        let y = bounds.y;
        let width = bounds.width;
        let height = bounds.height;
        let positions = [
            x,
            y,
            x + width,
            y,
            x,
            y + height,
            x,
            y + height,
            x + width,
            y,
            x + width,
            y + height,
        ];
        let texcoords = [
            0.0_f32, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0,
        ];
        unsafe {
            glUniform2f(
                program.surface_size,
                surface_width as f32,
                surface_height as f32,
            );
            glUniform4f(
                program.image_bounds,
                image_bounds_values[0],
                image_bounds_values[1],
                image_bounds_values[2],
                image_bounds_values[3],
            );
            glUniform1f(program.corner_radius, icon_corner_radius);
            glUniform1f(program.opacity, 1.0);
            glUniform1f(program.reveal, ImageReveal::Whole.as_uniform());
            glUniform1f(program.progress, 1.0);
            glUniform1i(program.image, 0);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, texture);
            glVertexAttribPointer(
                program.position,
                2,
                GL_FLOAT,
                0,
                0,
                positions.as_ptr().cast(),
            );
            glVertexAttribPointer(
                program.texcoord,
                2,
                GL_FLOAT,
                0,
                0,
                texcoords.as_ptr().cast(),
            );
            glEnableVertexAttribArray(program.position);
            glEnableVertexAttribArray(program.texcoord);
            glDrawArrays(GL_TRIANGLES, 0, 6);
            glDisableVertexAttribArray(program.position);
            glDisableVertexAttribArray(program.texcoord);
        }
        Ok(true)
    }

    unsafe fn draw_image(
        &mut self,
        surface_width: i32,
        surface_height: i32,
        image: &RenderImage<'_>,
    ) -> Result<(), String> {
        let Some(key) = image_texture_key(image) else {
            return Ok(());
        };
        let texture = {
            let shared = &mut *self.owner.shared().borrow_mut();
            let npot = shared.npot_mipmaps();
            let width = key.width;
            let height = key.height;
            match image.data {
                ImageData::Decoded(pixels) => {
                    shared
                        .images
                        .pin_or_insert(&mut self.visible_images, key, || {
                            unsafe { upload_image_texture(pixels, npot) }.ok()
                        })
                }
                ImageData::GpuCached { .. } => {
                    shared.images.pin_existing(&mut self.visible_images, &key)
                }
                ImageData::LocalPreview => {
                    shared
                        .images
                        .pin_or_insert(&mut self.visible_images, key, || {
                            decode_local_image(image.source, width, height)
                                .and_then(|pixels| unsafe { upload_image_texture(&pixels, npot) })
                                .ok()
                        })
                }
            }
        };
        let Some(texture) = texture else {
            return Ok(());
        };
        let Some(placement) = cover_placement(image.bounds, texture.width, texture.height) else {
            return Ok(());
        };
        let program = unsafe { self.ensure_image_program()? };
        unsafe { glUseProgram(program.program) };
        let bounds = placement.bounds;
        let [source_x, source_y, source_width, source_height] = placement.source;
        let positions = [
            bounds.x,
            bounds.y,
            bounds.x + bounds.width,
            bounds.y,
            bounds.x,
            bounds.y + bounds.height,
            bounds.x,
            bounds.y + bounds.height,
            bounds.x + bounds.width,
            bounds.y,
            bounds.x + bounds.width,
            bounds.y + bounds.height,
        ];
        let texcoords = [
            source_x,
            source_y,
            source_x + source_width,
            source_y,
            source_x,
            source_y + source_height,
            source_x,
            source_y + source_height,
            source_x + source_width,
            source_y,
            source_x + source_width,
            source_y + source_height,
        ];
        unsafe {
            glUniform2f(
                program.surface_size,
                surface_width as f32,
                surface_height as f32,
            );
            glUniform4f(
                program.image_bounds,
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
            );
            glUniform1f(program.corner_radius, image.corner_radius);
            glUniform1f(program.opacity, image.opacity);
            glUniform1f(program.reveal, image.reveal.as_uniform());
            glUniform1f(program.progress, image.progress);
            glUniform1i(program.image, 0);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, texture.texture);
            glVertexAttribPointer(
                program.position,
                2,
                GL_FLOAT,
                0,
                0,
                positions.as_ptr().cast(),
            );
            glVertexAttribPointer(
                program.texcoord,
                2,
                GL_FLOAT,
                0,
                0,
                texcoords.as_ptr().cast(),
            );
            glEnableVertexAttribArray(program.position);
            glEnableVertexAttribArray(program.texcoord);
            glDrawArrays(GL_TRIANGLES, 0, 6);
            glDisableVertexAttribArray(program.position);
            glDisableVertexAttribArray(program.texcoord);
        }
        Ok(())
    }
}

/// Whether there is anything to draw for this icon yet.
///
/// The pixels alone decide it. A cache key is how a texture is *kept*, not what makes one
/// drawable — and demanding both meant an icon could never be drawn at all: a named icon has
/// its pixels in the shared cache and none of its own, while one an application published as
/// raw pixels has no name to key on. Every icon in the shell had one half or the other, and the
/// glyph fallback stood in for all of them.
fn icon_is_ready(icon: &RenderIcon<'_>) -> bool {
    icon.pixels.is_some()
}

fn image_texture_key(image: &RenderImage<'_>) -> Option<ImageTextureKey> {
    let (width, height) = match image.data {
        ImageData::Decoded(pixels) => (
            u32::try_from(pixels.width).ok()?,
            u32::try_from(pixels.height).ok()?,
        ),
        ImageData::GpuCached { width, height } => {
            if width == 0 || height == 0 {
                return None;
            }
            (width, height)
        }
        ImageData::LocalPreview => preview_dimensions(image.bounds)?,
    };
    Some(ImageTextureKey {
        source: image.source.to_path_buf(),
        width,
        height,
    })
}

/// Plans a bounded RGBA thumbnail from physical card bounds.
///
/// The renderer samples the image with cover placement, so preserving the card
/// aspect ratio here keeps the existing crop behavior while limiting each GPU
/// texture to one card's worth of detail.
fn preview_dimensions(bounds: Rect) -> Option<(u32, u32)> {
    if !bounds.width.is_finite()
        || !bounds.height.is_finite()
        || bounds.width <= 0.0
        || bounds.height <= 0.0
    {
        return None;
    }
    let width = f64::from(bounds.width.ceil().max(1.0));
    let height = f64::from(bounds.height.ceil().max(1.0));
    let scale = (f64::from(MAX_PREVIEW_PIXELS) / (width * height))
        .sqrt()
        .min(f64::from(MAX_PREVIEW_DIMENSION) / width)
        .min(f64::from(MAX_PREVIEW_DIMENSION) / height)
        .min(1.0);
    let width = (width * scale).floor().max(1.0);
    let height = (height * scale).floor().max(1.0);
    Some((width as u32, height as u32))
}

fn icon_image_parameters(bounds: Rect) -> ([f32; 4], f32) {
    // Launcher bitmaps retain their contained rectangular geometry.
    ([bounds.x, bounds.y, bounds.width, bounds.height], 0.0)
}

unsafe fn set_scissor(clip: Rect, surface_width: i32, surface_height: i32) {
    let x = clip.x.floor().clamp(0.0, surface_width as f32) as i32;
    let top = clip.y.floor().clamp(0.0, surface_height as f32) as i32;
    let right = (clip.x + clip.width)
        .ceil()
        .clamp(x as f32, surface_width as f32) as i32;
    let bottom = (clip.y + clip.height)
        .ceil()
        .clamp(top as f32, surface_height as f32) as i32;
    // OpenGL scissor coordinates start at the lower-left; UI coordinates start at the top-left.
    unsafe {
        glEnable(GL_SCISSOR_TEST);
        glScissor(x, surface_height - bottom, right - x, bottom - top);
    }
}

/// Every shader program this renderer builds, as the pair of sources it is linked from.
///
/// A table rather than three pairs of constants nobody can reach, because the one rule these
/// sources have to obey is about a pair and not about a file: a uniform named in both stages is
/// one variable, and the two declarations of it have to agree.
const GL_INFO_LOG_LENGTH: u32 = 0x8B84;

const SHADER_PROGRAMS: [(&str, &[u8], &[u8]); 3] = [
    ("rounded rect", ROUNDED_RECT_VERTEX, ROUNDED_RECT_FRAGMENT),
    ("text", TEXT_VERTEX, TEXT_FRAGMENT),
    ("image", IMAGE_VERTEX, IMAGE_FRAGMENT),
];

const ROUNDED_RECT_VERTEX: &[u8] = br#"attribute vec2 a_position;
uniform vec2 u_surface_size;
uniform vec2 u_rect_origin;
uniform highp vec2 u_rect_size;
varying highp vec2 v_local_position;

void main() {
    v_local_position = a_position;
    vec2 position = u_rect_origin + v_local_position;
    vec2 ndc = (position / u_surface_size) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}"#;
const ROUNDED_RECT_FRAGMENT: &[u8] = br#"precision mediump float;
uniform highp vec2 u_rect_size;
uniform vec4 u_radii;
uniform vec4 u_fill;
uniform vec4 u_border_color;
uniform float u_border_width;
uniform float u_softness;
uniform vec2 u_clip_origin;
uniform vec2 u_clip_size;
uniform vec4 u_clip_radii;
varying highp vec2 v_local_position;

float rounded_rect_distance(vec2 point, vec2 size, vec4 radii) {
    vec2 half_size = size * 0.5;
    vec2 centered = point - half_size;
    float radius = centered.x < 0.0
        ? (centered.y < 0.0 ? radii.x : radii.w)
        : (centered.y < 0.0 ? radii.y : radii.z);
    vec2 q = abs(centered) - (half_size - vec2(radius));
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}

void main() {
    float maximum_radius = min(u_rect_size.x, u_rect_size.y) * 0.5;
    vec4 radii = clamp(u_radii, vec4(0.0), vec4(maximum_radius));
    float outer_distance = rounded_rect_distance(v_local_position, u_rect_size, radii);
    float outer_coverage = 1.0 - smoothstep(-u_softness, u_softness, outer_distance);
    float inner_coverage = 1.0;
    if (u_border_width > 0.0 && u_border_color.a > 0.0) {
        vec2 inner_size = max(u_rect_size - vec2(u_border_width * 2.0), vec2(0.0));
        vec4 inner_radii = max(radii - vec4(u_border_width), vec4(0.0));
        float inner_distance = rounded_rect_distance(
            v_local_position - vec2(u_border_width), inner_size, inner_radii
        );
        inner_coverage = 1.0 - smoothstep(-u_softness, u_softness, inner_distance);
    }

    vec3 fill_pm = u_fill.rgb * u_fill.a;
    vec3 border_pm = u_border_color.rgb * u_border_color.a;
    vec3 interior_rgb = mix(border_pm, fill_pm, inner_coverage);
    float interior_alpha = mix(u_border_color.a, u_fill.a, inner_coverage);
    // A zero-sized clip means none. Otherwise the shape is confined to another rounded
    // rectangle, so a square edge can end flush against a curved one.
    float clip_coverage = 1.0;
    if (u_clip_size.x > 0.0 && u_clip_size.y > 0.0) {
        float clip_maximum = min(u_clip_size.x, u_clip_size.y) * 0.5;
        vec4 clip_radii = clamp(u_clip_radii, vec4(0.0), vec4(clip_maximum));
        float clip_distance = rounded_rect_distance(
            v_local_position - u_clip_origin, u_clip_size, clip_radii
        );
        clip_coverage = 1.0 - smoothstep(-u_softness, u_softness, clip_distance);
    }
    float alpha = interior_alpha * outer_coverage * clip_coverage;
    if (alpha <= 0.0) discard;
    gl_FragColor = vec4(interior_rgb * outer_coverage * clip_coverage, alpha);
}"#;

unsafe fn create_rounded_rect_program() -> Result<RoundedRectProgram, String> {
    let vertex = unsafe { compile_shader(GL_VERTEX_SHADER, SHADER_PROGRAMS[0].1)? };
    let fragment = unsafe { compile_shader(GL_FRAGMENT_SHADER, SHADER_PROGRAMS[0].2)? };
    let program = unsafe { glCreateProgram() };
    unsafe {
        glAttachShader(program, vertex);
        glAttachShader(program, fragment);
        glLinkProgram(program);
        glDeleteShader(vertex);
        glDeleteShader(fragment);
    }
    let mut linked = 0;
    unsafe { glGetProgramiv(program, GL_LINK_STATUS, &mut linked) };
    if linked == 0 {
        let reason = unsafe { info_log(program, glGetProgramiv, glGetProgramInfoLog) };
        unsafe { glDeleteProgram(program) };
        return Err(format!(
            "the rounded-rect shader program would not link: {reason}"
        ));
    }
    let resolved = RoundedRectProgram::from_locations(
        program,
        unsafe { glGetAttribLocation(program, c"a_position".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_surface_size".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_rect_origin".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_rect_size".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_radii".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_fill".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_border_color".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_border_width".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_softness".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_clip_origin".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_clip_size".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_clip_radii".as_ptr()) },
    );
    if resolved.is_err() {
        unsafe { glDeleteProgram(program) };
    }
    resolved
}

const TEXT_VERTEX: &[u8] = br#"attribute vec2 a_position;
attribute vec2 a_texcoord;
uniform vec2 u_surface_size;
varying highp vec2 v_texcoord;

void main() {
    v_texcoord = a_texcoord;
    vec2 ndc = (a_position / u_surface_size) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}"#;
const TEXT_FRAGMENT: &[u8] = br#"precision mediump float;
uniform vec4 u_color;
uniform float u_native;
uniform sampler2D u_glyph;
varying highp vec2 v_texcoord;

void main() {
    vec4 texel = texture2D(u_glyph, v_texcoord);
    float alpha = u_color.a * texel.r;
    vec4 tinted = vec4(u_color.rgb * alpha, alpha);
    vec4 native = texel * u_color.a;
    vec4 color = mix(tinted, native, u_native);
    if (color.a <= 0.0) discard;
    gl_FragColor = color;
}"#;

unsafe fn create_text_program() -> Result<TextProgram, String> {
    let vertex = unsafe { compile_shader(GL_VERTEX_SHADER, SHADER_PROGRAMS[1].1)? };
    let fragment = unsafe { compile_shader(GL_FRAGMENT_SHADER, SHADER_PROGRAMS[1].2)? };
    let program = unsafe { glCreateProgram() };
    unsafe {
        glAttachShader(program, vertex);
        glAttachShader(program, fragment);
        glLinkProgram(program);
        glDeleteShader(vertex);
        glDeleteShader(fragment);
    }
    let mut linked = 0;
    unsafe { glGetProgramiv(program, GL_LINK_STATUS, &mut linked) };
    if linked == 0 {
        let reason = unsafe { info_log(program, glGetProgramiv, glGetProgramInfoLog) };
        unsafe { glDeleteProgram(program) };
        return Err(format!(
            "the {} shader program would not link: {reason}",
            SHADER_PROGRAMS[1].0
        ));
    }
    let resolved = TextProgram::from_locations(
        program,
        unsafe { glGetAttribLocation(program, c"a_position".as_ptr()) },
        unsafe { glGetAttribLocation(program, c"a_texcoord".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_surface_size".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_color".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_native".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_glyph".as_ptr()) },
    );
    if resolved.is_err() {
        unsafe { glDeleteProgram(program) };
    }
    resolved
}

const IMAGE_VERTEX: &[u8] = br#"attribute vec2 a_position;
attribute vec2 a_texcoord;
uniform vec2 u_surface_size;
    uniform highp vec4 u_image_bounds;
varying highp vec2 v_texcoord;
varying highp vec2 v_local;

void main() {
    v_texcoord = a_texcoord;
    v_local = a_position - u_image_bounds.xy;
    vec2 ndc = (a_position / u_surface_size) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}"#;
const IMAGE_FRAGMENT: &[u8] = br#"precision mediump float;
uniform sampler2D u_image;
    uniform highp vec4 u_image_bounds;
    uniform float u_corner_radius;
    uniform float u_opacity;
    uniform float u_reveal;
    uniform float u_progress;
varying highp vec2 v_texcoord;
varying highp vec2 v_local;

/// Which pixels of this image have arrived yet, from none of them to all.
///
/// One picture replacing another is a question asked per pixel rather than per frame: the
/// shapes below differ only in the order they answer it in. A soft edge on each, because a hard
/// one is a cut travelling across the screen rather than a picture arriving.
float reveal_mask(highp vec2 local, highp vec2 size) {
    highp float t = clamp(u_progress, 0.0, 1.0);
    if (u_reveal < 0.5) {
        return 1.0;
    }
    if (u_reveal < 1.5) {
        return t;
    }
    if (u_reveal < 2.5) {
        // A circle opening from the middle. Measured in pixels rather than in the unit square,
        // so it stays a circle on a screen that is not one.
        highp vec2 centered = local - size * 0.5;
        highp float longest = length(size * 0.5);
        // Reaching one pixel past the far corner at the end, and one short of the middle at the
        // start, so nothing at all shows at nothing and no corner is left half-shown at all.
        highp float radius = t * (longest + 2.0) - 1.0;
        // One pixel, which is as hard as an edge gets on a screen. Zero is not harder, it is
        // jagged: a diagonal with no transition at all steps between whole pixels and reads as
        // a staircase, which is the artefact rather than the shape.
        return 1.0 - smoothstep(radius - 1.0, radius + 1.0, length(centered));
    }
    if (u_reveal < 3.5) {
        // Blocks arriving in a scattered order rather than in rows, so the picture assembles
        // from everywhere at once instead of filling like a glass.
        highp float block = max(min(size.x, size.y) / 24.0, 1.0);
        highp vec2 cell = floor(local / block);
        highp float scatter = fract(sin(dot(cell, vec2(12.9898, 78.233))) * 43758.5453);
        // Each block waits its turn and then arrives whole. Nothing is half-drawn: a block is
        // the unit here, so fading one in would be a soft edge drawn at block size.
        return step(scatter, t * 1.35 - 0.35);
    }
    // A curtain crossing left to right, its edge soft and leaning, so it reads as something
    // being drawn across rather than a straight line sliding.
    // The lean stays: it is the shape the curtain has, not a blur on its edge. A perfectly
    // vertical line reads as a wipe effect; a leaning one reads as something drawn across.
    highp float lean = (local.y / max(size.y, 1.0) - 0.5) * 0.18;
    // The lean pushes the edge off both sides, so the sweep has to start further left and end
    // further right than the surface -- otherwise a corner is already showing at nothing, and
    // another is still hidden at everything.
    highp float reach = size.x * 0.09;
    highp float edge = t * (size.x + reach * 2.0 + 2.0) - reach - 1.0;
    return 1.0 - smoothstep(edge, edge + 1.0, local.x + lean * size.x);
}

float rounded_rect_distance(vec2 centered, vec2 half_size) {
    vec2 q = abs(centered) - half_size;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0);
}

void main() {
    vec4 sample = texture2D(u_image, v_texcoord);
    vec2 size = u_image_bounds.zw;
    float radius = min(max(u_corner_radius, 0.0), min(size.x, size.y) * 0.5);
    float outer_distance = rounded_rect_distance(v_local - size * 0.5, size * 0.5 - vec2(radius)) - radius;
    float coverage = 1.0 - smoothstep(-0.85, 0.85, outer_distance);
    if (coverage <= 0.0) {
        discard;
    }
    vec4 premultiplied = vec4(sample.rgb * sample.a, sample.a);
    float revealed = reveal_mask(v_local, size);
    gl_FragColor = premultiplied * coverage * clamp(u_opacity, 0.0, 1.0) * revealed;
}"#;

unsafe fn create_image_program() -> Result<ImageProgram, String> {
    let vertex = unsafe { compile_shader(GL_VERTEX_SHADER, SHADER_PROGRAMS[2].1)? };
    let fragment = unsafe { compile_shader(GL_FRAGMENT_SHADER, SHADER_PROGRAMS[2].2)? };
    let program = unsafe { glCreateProgram() };
    unsafe {
        glAttachShader(program, vertex);
        glAttachShader(program, fragment);
        glLinkProgram(program);
        glDeleteShader(vertex);
        glDeleteShader(fragment);
    }
    let mut linked = 0;
    unsafe { glGetProgramiv(program, GL_LINK_STATUS, &mut linked) };
    if linked == 0 {
        let reason = unsafe { info_log(program, glGetProgramiv, glGetProgramInfoLog) };
        unsafe { glDeleteProgram(program) };
        return Err(format!(
            "the {} shader program would not link: {reason}",
            SHADER_PROGRAMS[2].0
        ));
    }
    let resolved = ImageProgram::from_locations(
        program,
        unsafe { glGetAttribLocation(program, c"a_position".as_ptr()) },
        unsafe { glGetAttribLocation(program, c"a_texcoord".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_surface_size".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_image_bounds".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_corner_radius".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_opacity".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_reveal".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_progress".as_ptr()) },
        unsafe { glGetUniformLocation(program, c"u_image".as_ptr()) },
    );
    if resolved.is_err() {
        unsafe { glDeleteProgram(program) };
    }
    resolved
}

unsafe fn upload_text_run_texture(text_run: RasterizedText) -> Result<TextRunTexture, String> {
    // GL_LUMINANCE keeps the one-byte coverage economics for tintable runs; a color-promoted
    // run uploads its premultiplied native colors as GL_RGBA instead.
    let (native_color, gl_format) = match text_run.format {
        TextPixelFormat::Alpha => (false, GL_LUMINANCE),
        TextPixelFormat::Rgba => (true, GL_RGBA),
    };
    if text_run.width == 0 || text_run.height == 0 {
        return Ok(TextRunTexture {
            texture: 0,
            width: text_run.width,
            height: text_run.height,
            offset_x: text_run.offset_x,
            offset_y: text_run.offset_y,
            native_color,
        });
    }
    let expected_size = usize::try_from(text_run.width)
        .ok()
        .and_then(|width| {
            usize::try_from(text_run.height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(text_run.format.bytes_per_pixel()))
        .ok_or("glyph texture size overflows")?;
    if text_run.pixels.len() != expected_size {
        return Err("text run raster data has an unexpected size".into());
    }
    let mut texture = 0;
    // SAFETY: The caller has made this renderer's EGL context current. The raster data length was
    // validated above, and `texture` is writable for GL to return one texture name.
    unsafe {
        clear_gl_errors();
        glGenTextures(1, &mut texture);
        glBindTexture(GL_TEXTURE_2D, texture);
        glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glTexImage2D(
            GL_TEXTURE_2D,
            0,
            gl_format as i32,
            text_run.width,
            text_run.height,
            0,
            gl_format,
            GL_UNSIGNED_BYTE,
            text_run.pixels.as_ptr().cast(),
        );
    }
    // SAFETY: The caller's renderer context remains current after the texture upload.
    if let Err(error) = unsafe { icon_gl_error("text texture upload") } {
        if texture != 0 {
            // SAFETY: The current renderer context owns the generated texture name.
            unsafe { glDeleteTextures(1, &texture) };
        }
        return Err(error);
    }
    if texture == 0 {
        return Err("OpenGL ES could not create a text run texture".into());
    }
    Ok(TextRunTexture {
        texture,
        width: text_run.width,
        height: text_run.height,
        offset_x: text_run.offset_x,
        offset_y: text_run.offset_y,
        native_color,
    })
}

unsafe fn upload_icon_texture(icon: &IconPixels, npot: NpotMipmaps) -> Result<IconTexture, String> {
    Ok(IconTexture {
        texture: unsafe { upload_rgba_texture(icon, npot)? },
    })
}

unsafe fn upload_image_texture(
    image: &IconPixels,
    npot: NpotMipmaps,
) -> Result<ImageTexture, String> {
    Ok(ImageTexture {
        texture: unsafe { upload_rgba_texture(image, npot)? },
        width: image.width,
        height: image.height,
    })
}

unsafe fn upload_rgba_texture(icon: &IconPixels, npot: NpotMipmaps) -> Result<u32, String> {
    if icon.width <= 0 || icon.height <= 0 {
        return Err("decoded icon has invalid dimensions".into());
    }
    let expected_size = usize::try_from(icon.width)
        .ok()
        .and_then(|width| {
            usize::try_from(icon.height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("icon texture size overflows")?;
    if icon.pixels.len() != expected_size {
        return Err("decoded icon data has an unexpected size".into());
    }
    let filter = texture_filter(icon.width, icon.height, npot);
    let min_filter = match filter {
        TextureFilter::Mipmapped => GL_LINEAR_MIPMAP_LINEAR,
        TextureFilter::Linear => GL_LINEAR,
    };
    let mut texture = 0;
    // SAFETY: The caller has made this renderer's EGL context current. The pixel data length was
    // validated above, and `texture` is writable for GL to return one texture name.
    unsafe {
        clear_gl_errors();
        glGenTextures(1, &mut texture);
        glBindTexture(GL_TEXTURE_2D, texture);
        glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, min_filter);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glTexImage2D(
            GL_TEXTURE_2D,
            0,
            GL_RGBA as i32,
            icon.width,
            icon.height,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            icon.pixels.as_ptr().cast(),
        );
        if filter == TextureFilter::Mipmapped {
            // SAFETY: level zero is defined above for the currently bound 2D icon texture, and
            // the context either mipmaps any size or this one is a power of two on both sides.
            glGenerateMipmap(GL_TEXTURE_2D);
        }
    }
    // SAFETY: The caller's renderer context remains current after the texture upload.
    if let Err(error) = unsafe { icon_gl_error("texture upload") } {
        if texture != 0 {
            // SAFETY: The EGL context is current and owns the texture allocated above.
            unsafe { glDeleteTextures(1, &texture) };
        }
        return Err(error);
    }
    if texture == 0 {
        return Err("texture upload failure: OpenGL ES did not create an icon texture".into());
    }
    Ok(texture)
}

/// Whether a context may build a mipmap chain for a texture whose sides are not powers of two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NpotMipmaps {
    Supported,
    Unsupported,
}

/// How one RGBA upload is filtered when it is drawn smaller than it was decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextureFilter {
    Mipmapped,
    Linear,
}

/// Reads what the driver said about itself into the one answer an upload needs.
///
/// The context is asked for ES 2, and an ES 2 context may refuse `glGenerateMipmap` on a texture
/// whose sides are not powers of two (`GL_INVALID_OPERATION`) unless it names
/// `GL_OES_texture_npot`; ES 3.0 made that a core guarantee. Anything this cannot read is taken
/// as the ES 2 floor without the extension, because the cost of guessing wrong the other way is
/// an image that never appears.
fn npot_mipmaps(version: Option<&str>, extensions: Option<&str>) -> NpotMipmaps {
    let core = version
        .and_then(es_major_version)
        .is_some_and(|major| major >= 3);
    let extension = extensions.is_some_and(|names| {
        names
            .split_ascii_whitespace()
            .any(|name| name == "GL_OES_texture_npot")
    });
    if core || extension {
        NpotMipmaps::Supported
    } else {
        NpotMipmaps::Unsupported
    }
}

/// The major number of an ES `GL_VERSION`, which the spec words as `OpenGL ES N.M` followed by
/// whatever the vendor adds.
fn es_major_version(version: &str) -> Option<u32> {
    let numbers = version.strip_prefix("OpenGL ES ")?;
    let (major, rest) = numbers.split_once('.')?;
    let minor_digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if major.is_empty() || !major.bytes().all(|byte| byte.is_ascii_digit()) || minor_digits == 0 {
        return None;
    }
    major.parse().ok()
}

/// Power-of-two textures mipmap everywhere; the rest only where the context said they may.
fn texture_filter(width: i32, height: i32, npot: NpotMipmaps) -> TextureFilter {
    let power_of_two = |side: i32| u32::try_from(side).is_ok_and(|side| side.is_power_of_two());
    if npot == NpotMipmaps::Supported || (power_of_two(width) && power_of_two(height)) {
        TextureFilter::Mipmapped
    } else {
        TextureFilter::Linear
    }
}

/// Asks the current context for its version and extensions.
///
/// # Safety
/// This renderer's EGL context must be current on the calling thread.
unsafe fn query_npot_mipmaps() -> NpotMipmaps {
    // SAFETY: the context is current; both names are valid `glGetString` enums, and the strings
    // it returns are static, NUL-terminated and owned by the context, read before any other call.
    let (version, extensions) = unsafe { (gl_string(GL_VERSION), gl_string(GL_EXTENSIONS)) };
    npot_mipmaps(version.as_deref(), extensions.as_deref())
}

/// One `glGetString` answer, or `None` when the driver returned nothing readable.
///
/// # Safety
/// An EGL context must be current on the calling thread and `name` a valid string name.
unsafe fn gl_string(name: u32) -> Option<String> {
    // SAFETY: forwarded caller contract.
    let raw = unsafe { glGetString(name) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: a non-null `glGetString` result is a NUL-terminated string that lives as long as
    // the context, which stays current for this copy.
    let text = unsafe { CStr::from_ptr(raw.cast()) };
    text.to_str().ok().map(str::to_owned)
}

unsafe fn clear_gl_errors() {
    while unsafe { glGetError() } != GL_NO_ERROR {}
}

unsafe fn icon_gl_error(stage: &str) -> Result<(), String> {
    let error = unsafe { glGetError() };
    if error == GL_NO_ERROR {
        return Ok(());
    }
    Err(format!(
        "{stage} failure: {} (0x{error:04x})",
        gl_error_name(error)
    ))
}

fn gl_error_name(error: u32) -> &'static str {
    match error {
        GL_INVALID_ENUM => "GL_INVALID_ENUM",
        GL_INVALID_VALUE => "GL_INVALID_VALUE",
        GL_INVALID_OPERATION => "GL_INVALID_OPERATION",
        GL_OUT_OF_MEMORY => "GL_OUT_OF_MEMORY",
        _ => "GL_UNKNOWN_ERROR",
    }
}

fn contained_icon_bounds(bounds: Rect, image_width: i32, image_height: i32) -> Rect {
    if image_width <= 0 || image_height <= 0 || bounds.width <= 0.0 || bounds.height <= 0.0 {
        return bounds;
    }

    let left = bounds.x.ceil();
    let top = bounds.y.ceil();
    let right = (bounds.x + bounds.width).floor();
    let bottom = (bounds.y + bounds.height).floor();
    let slot_width = right - left;
    let slot_height = bottom - top;
    if slot_width <= 0.0 || slot_height <= 0.0 {
        return Rect::new(left, top, 0.0, 0.0);
    }

    let image_ratio = image_width as f32 / image_height as f32;
    let slot_ratio = slot_width / slot_height;
    let (width, height) = if image_ratio > slot_ratio {
        (slot_width, (slot_width / image_ratio).round())
    } else {
        ((slot_height * image_ratio).round(), slot_height)
    };
    Rect::new(
        left + ((slot_width - width) * 0.5).round(),
        top + ((slot_height - height) * 0.5).round(),
        width,
        height,
    )
}

/// What the driver said about a shader or a program it refused.
///
/// Kept, because the alternative is what this file used to do: report "could not link" and throw
/// the reason away. A uniform declared at two precisions across two stages is one line of driver
/// output and an afternoon of guessing, and which of the two it is depends entirely on whether
/// anybody wrote this down.
///
/// The reader is handed in because the two calls that produce these logs differ in nothing but
/// their name, and a wrapper each would be two copies of the same twenty lines.
unsafe fn info_log(
    name: u32,
    length_of: unsafe extern "C" fn(u32, u32, *mut i32),
    read: unsafe extern "C" fn(u32, i32, *mut i32, *mut u8),
) -> String {
    let mut capacity = 0;
    // SAFETY: the caller passes a live shader or program name and the matching reader.
    unsafe { length_of(name, GL_INFO_LOG_LENGTH, &mut capacity) };
    if capacity <= 1 {
        return "the driver gave no reason".into();
    }
    let mut buffer = vec![0u8; capacity as usize];
    let mut written = 0;
    // SAFETY: the buffer is exactly the capacity the driver asked for.
    unsafe { read(name, capacity, &mut written, buffer.as_mut_ptr()) };
    buffer.truncate(written.max(0) as usize);
    String::from_utf8_lossy(&buffer).trim().to_owned()
}

unsafe fn compile_shader(shader_type: u32, source: &[u8]) -> Result<u32, String> {
    let shader = unsafe { glCreateShader(shader_type) };
    let source_ptr = source.as_ptr().cast();
    let source_length = source.len() as i32;
    unsafe {
        glShaderSource(shader, 1, &source_ptr, &source_length);
        glCompileShader(shader);
    }
    let mut compiled = 0;
    unsafe { glGetShaderiv(shader, GL_COMPILE_STATUS, &mut compiled) };
    if compiled == 0 {
        // Named by the stage that failed rather than by one program's name. Every program in this
        // file compiles through here, and all three of them used to report themselves as the
        // rounded-rect one.
        let stage = match shader_type {
            GL_VERTEX_SHADER => "vertex",
            _ => "fragment",
        };
        let reason = unsafe { info_log(shader, glGetShaderiv, glGetShaderInfoLog) };
        unsafe { glDeleteShader(shader) };
        return Err(format!("the {stage} shader would not compile: {reason}"));
    }
    Ok(shader)
}

impl Drop for Renderer {
    fn drop(&mut self) {
        crate::platform::log::line(
            crate::platform::log::Level::Debug,
            "render.teardown",
            &format!(
                "pid={} begin surface={:p} context={:p}",
                std::process::id(),
                self.surface,
                self.context
            ),
        );
        {
            let shared = &mut *self.owner.shared().borrow_mut();
            shared
                .images
                .release_all(&mut self.visible_images, &mut shared.retired_textures);
            if shared.has_pending_gpu_cleanup()
                && !self.display.is_null()
                && !self.surface.is_null()
                && !self.context.is_null()
                // SAFETY: these EGL handles remain live until destroy_surface below.
                && unsafe { eglMakeCurrent(self.display, self.surface, self.surface, self.context) }
                    != 0
            {
                // SAFETY: the shared session context was made current just above.
                unsafe {
                    shared.drain_retired_textures();
                    if shared.icon_cache_invalidated {
                        shared.clear_icon_textures();
                    }
                }
            }
        }

        // Per-surface retirement destroys only this surface and never the shared context or
        // display. On unrecoverable native cleanup failure, stop this process before callers
        // destroy its Wayland surface.
        if let Err(error) = self.owner.destroy_surface(self.surface) {
            egl::teardown_failed(&error);
        }
        if !self.window.is_null() {
            // SAFETY: this surface's EGLSurface has been released above.
            unsafe { wl_egl_window_destroy(self.window) };
        }
        crate::platform::log::line(
            crate::platform::log::Level::Debug,
            "render.teardown",
            &format!(
                "pid={} end surface={:p} context={:p}",
                std::process::id(),
                self.surface,
                self.context
            ),
        );
    }
}

/// Whether a run has been given no room to draw in.
///
/// A layout produces a zero-width slot for ordinary reasons: a sender name nothing has measured
/// yet, a column squeezed to nothing by what sits beside it. Treating one as a failure took the
/// whole surface down with it — every notification on screen removed because one sender left its
/// application name blank.
///
/// Not finite is deliberately not this. A width of zero is an answer; a width of NaN is a bug,
/// and swallowing it here would hide the thing worth finding.
fn has_no_room(text: Text<'_>) -> bool {
    text.constraint
        .is_some_and(|constraint| constraint.maximum_width <= 0.0)
}

fn text_width_constraint(maximum_width: Option<f32>) -> Result<Option<i32>, String> {
    let Some(width) = maximum_width else {
        return Ok(None);
    };
    if !width.is_finite() || width <= 0.0 {
        return Err("text width constraint must be finite and positive".into());
    }
    if width > i32::MAX as f32 {
        return Err("text width constraint exceeds i32".into());
    }
    Ok(Some(width.round().max(1.0) as i32))
}

fn text_run_request<'a>(text: Text<'a>, pixel_size: u32) -> Result<TextRunRequest<'a>, String> {
    Ok(TextRunRequest {
        content: text.content,
        font_stack: text.style.font_stack,
        pixel_size,
        weight: text.style.weight,
        maximum_width: text_width_constraint(
            text.constraint.map(|constraint| constraint.maximum_width),
        )?,
        maximum_lines: text
            .constraint
            .map_or(1, |constraint| constraint.maximum_lines),
        alignment: text
            .constraint
            .map_or(TextAlignment::Start, |constraint| constraint.alignment),
        overflow: text
            .constraint
            .map_or(TextOverflow::Clip, |constraint| constraint.overflow),
        color: text.style.color,
        tints: text.tints,
    })
}

fn rotated_quad(bounds: Rect, pivot: (f32, f32), turns: f32) -> [f32; 12] {
    let turns = if turns.is_finite() {
        turns.rem_euclid(1.0)
    } else {
        0.0
    };
    if turns == 0.0 {
        let x = bounds.x;
        let y = bounds.y;
        return [
            x,
            y,
            x + bounds.width,
            y,
            x,
            y + bounds.height,
            x,
            y + bounds.height,
            x + bounds.width,
            y,
            x + bounds.width,
            y + bounds.height,
        ];
    }
    let angle = std::f32::consts::TAU * turns;
    let (sin, cos) = angle.sin_cos();
    let rotate = |x: f32, y: f32| {
        let dx = x - pivot.0;
        let dy = y - pivot.1;
        [pivot.0 + cos * dx - sin * dy, pivot.1 + sin * dx + cos * dy]
    };
    let corners = [
        rotate(bounds.x, bounds.y),
        rotate(bounds.x + bounds.width, bounds.y),
        rotate(bounds.x, bounds.y + bounds.height),
        rotate(bounds.x + bounds.width, bounds.y + bounds.height),
    ];
    [
        corners[0][0],
        corners[0][1],
        corners[1][0],
        corners[1][1],
        corners[2][0],
        corners[2][1],
        corners[2][0],
        corners[2][1],
        corners[1][0],
        corners[1][1],
        corners[3][0],
        corners[3][1],
    ]
}

fn icon_glyph_run_key(icon_glyph: IconGlyph<'_>, pixel_size: u32) -> TextRunKey {
    TextRunKey {
        font_stack: icon_glyph.style.font_stack,
        pixel_size,
        weight: icon_glyph.style.weight,
        content: icon_glyph.content.into(),
        maximum_width: None,
        maximum_lines: 1,
        alignment: TextAlignment::Start,
        overflow: TextOverflow::Clip,
        // Symbol glyphs live in the private use area, which never promotes, so in practice
        // every icon glyph keeps today's color-shared cache entry.
        color: baked_key_color(icon_glyph.content, icon_glyph.style.color, &[]),
        // An icon glyph is one symbol in one color; there is no range of it to tint.
        tints: Vec::new(),
    }
}

fn icon_glyph_run_request<'a>(icon_glyph: IconGlyph<'a>, pixel_size: u32) -> TextRunRequest<'a> {
    TextRunRequest {
        weight: icon_glyph.style.weight,
        content: icon_glyph.content,
        font_stack: icon_glyph.style.font_stack,
        pixel_size,
        maximum_width: None,
        maximum_lines: 1,
        alignment: TextAlignment::Start,
        overflow: TextOverflow::Clip,
        color: icon_glyph.style.color,
        tints: &[],
    }
}

/// The rgb a run bakes into its texture, quantized for cache keying, or `None` for the tintable
/// runs that share one texture across every color.
///
/// Two kinds bake: a color-promoted run, whose glyphs no color font paints, and a run carrying
/// tints, whose bitmap holds more than one color and so cannot be tinted with one at draw time.
fn baked_key_color(content: &str, color: Color, tints: &[Tint]) -> Option<[u8; 3]> {
    (is_color_promoted(content) || !tints.is_empty()).then(|| {
        [
            quantized_channel(color.red),
            quantized_channel(color.green),
            quantized_channel(color.blue),
        ]
    })
}

fn quantized_channel(channel: f32) -> u8 {
    if channel.is_finite() {
        (channel.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        0
    }
}

/// Places integer Pango raster offsets on physical pixel boundaries.
fn snapped_text_run_origin(baseline: (f32, f32), text_run: &TextRunTexture) -> (f32, f32) {
    (
        baseline.0.round() + text_run.offset_x as f32,
        baseline.1.round() + text_run.offset_y as f32,
    )
}

/// Fits cropped glyph ink into a physical visual box, preserving aspect ratio and pixel alignment.
///
/// Raster bearings are deliberately excluded: the texture is already cropped to actual ink.
fn composed_icon_ink_bounds(visual_bounds: Rect, ink: &TextRunTexture) -> Option<Rect> {
    if ink.width <= 0 || ink.height <= 0 {
        return None;
    }
    let left = visual_bounds.x.ceil();
    let top = visual_bounds.y.ceil();
    let right = (visual_bounds.x + visual_bounds.width).floor();
    let bottom = (visual_bounds.y + visual_bounds.height).floor();
    let available_width = right - left;
    let available_height = bottom - top;
    if available_width <= 0.0 || available_height <= 0.0 {
        return None;
    }
    let scale = (available_width / ink.width as f32)
        .min(available_height / ink.height as f32)
        .min(1.0);
    let width = (ink.width as f32 * scale)
        .round()
        .clamp(1.0, available_width);
    let height = (ink.height as f32 * scale)
        .round()
        .clamp(1.0, available_height);
    Some(Rect::new(
        (visual_bounds.x + (visual_bounds.width - width) * 0.5)
            .round()
            .clamp(left, right - width),
        (visual_bounds.y + (visual_bounds.height - height) * 0.5)
            .round()
            .clamp(top, bottom - height),
        width,
        height,
    ))
}

const fn should_evict_text_run_cache(entry_count: usize) -> bool {
    entry_count >= TEXT_RUN_CACHE_LIMIT
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_es2_context_without_the_npot_extension_filters_npot_textures_linearly() {
        use super::*;
        let npot = npot_mipmaps(
            Some("OpenGL ES 2.0 Mesa 24.1.0"),
            Some("GL_EXT_texture_format_BGRA8888 GL_OES_rgb8_rgba8"),
        );
        assert_eq!(npot, NpotMipmaps::Unsupported);
        assert_eq!(texture_filter(300, 200, npot), TextureFilter::Linear);
        assert_eq!(texture_filter(256, 255, npot), TextureFilter::Linear);
        assert_eq!(texture_filter(256, 128, npot), TextureFilter::Mipmapped);
        assert_eq!(texture_filter(1, 1, npot), TextureFilter::Mipmapped);
    }

    #[test]
    fn an_es2_context_naming_the_npot_extension_keeps_mipmaps() {
        use super::*;
        let npot = npot_mipmaps(
            Some("OpenGL ES 2.0 Mesa 24.1.0"),
            Some("GL_EXT_blend_minmax GL_OES_texture_npot GL_OES_rgb8_rgba8"),
        );
        assert_eq!(npot, NpotMipmaps::Supported);
        assert_eq!(texture_filter(300, 200, npot), TextureFilter::Mipmapped);
        assert_eq!(
            npot_mipmaps(Some("OpenGL ES 2.0"), Some("GL_OES_texture_npot")),
            NpotMipmaps::Supported
        );
    }

    #[test]
    fn an_es3_context_keeps_mipmaps_whatever_it_lists() {
        use super::*;
        for version in [
            "OpenGL ES 3.2 NVIDIA 580.95.05",
            "OpenGL ES 3.0 Mesa 24.1.0",
            "OpenGL ES 3.1",
            "OpenGL ES 10.0 future",
        ] {
            let npot = npot_mipmaps(Some(version), None);
            assert_eq!(npot, NpotMipmaps::Supported, "{version}");
            assert_eq!(texture_filter(1920, 1080, npot), TextureFilter::Mipmapped);
            assert_eq!(texture_filter(48, 48, npot), TextureFilter::Mipmapped);
        }
    }

    #[test]
    fn the_npot_extension_is_matched_as_a_whole_token_only() {
        use super::*;
        for extensions in [
            "GL_OES_texture_npot_foo",
            "XGL_OES_texture_npot",
            "GL_OES_texture_npot2 GL_EXT_other",
            "GL_OES_TEXTURE_NPOT",
            "GL_ARB_texture_non_power_of_two",
            "",
        ] {
            assert_eq!(
                npot_mipmaps(Some("OpenGL ES 2.0 Mesa"), Some(extensions)),
                NpotMipmaps::Unsupported,
                "{extensions:?}"
            );
        }
        assert_eq!(
            npot_mipmaps(Some("OpenGL ES 2.0"), Some("\tGL_OES_texture_npot\n")),
            NpotMipmaps::Supported
        );
    }

    #[test]
    fn a_version_this_shell_cannot_read_is_treated_as_es2() {
        use super::*;
        for version in [
            None,
            Some(""),
            Some("OpenGL ES"),
            Some("OpenGL ES "),
            Some("OpenGL ES 3"),
            Some("OpenGL ES 3."),
            Some("OpenGL ES .0"),
            Some("OpenGL ES x.y"),
            Some("OpenGL ES -3.0"),
            Some("OpenGL ES-CM 3.0"),
            Some("OpenGL 4.6.0 NVIDIA"),
            Some("3.2 OpenGL ES"),
            Some("OpenGL ES 99999999999999999999.0"),
        ] {
            let npot = npot_mipmaps(version, None);
            assert_eq!(npot, NpotMipmaps::Unsupported, "{version:?}");
            assert_eq!(texture_filter(300, 200, npot), TextureFilter::Linear);
        }
    }

    #[test]
    fn texture_sizes_this_shell_would_refuse_are_never_mipmapped_on_es2() {
        use super::*;
        let npot = NpotMipmaps::Unsupported;
        assert_eq!(texture_filter(0, 64, npot), TextureFilter::Linear);
        assert_eq!(texture_filter(64, -64, npot), TextureFilter::Linear);
        assert_eq!(texture_filter(i32::MIN, 64, npot), TextureFilter::Linear);
        assert_eq!(texture_filter(1 << 30, 1, npot), TextureFilter::Mipmapped);
    }

    #[test]
    fn authentication_cache_retirement_removes_text_keys_and_deletes_each_texture() {
        use super::*;
        let text = Text {
            content: "public echo fixture",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 14.0, Color::TRANSPARENT),
            constraint: None,
            tints: &[],
        };
        let mut runs = TextRunCache::default();
        assert_eq!(
            runs.insert(
                TextRunKey::new(text, 14).unwrap(),
                TextRunTexture {
                    texture: 7,
                    width: 1,
                    height: 1,
                    offset_x: 0,
                    offset_y: 0,
                    native_color: false,
                },
            ),
            None
        );
        let mut deleted = Vec::new();
        runs.drain_textures(|texture| deleted.push(texture));
        assert!(runs.is_empty());
        assert_eq!(deleted, [7]);
        runs.drain_textures(|texture| deleted.push(texture));
        assert_eq!(deleted, [7]);
    }

    #[test]
    fn text_run_cache_evicts_least_recently_used_entry_instead_of_clearing_hot_runs() {
        use super::*;
        let mut cache = TextRunCache::default();
        let make_key = |label: &str| {
            let text = Text {
                content: label,
                baseline: (0.0, 0.0),
                style: TextStyle::new(FontStack::UI, 14.0, Color::TRANSPARENT),
                constraint: None,
                tints: &[],
            };
            TextRunKey::new(text, 14).unwrap()
        };
        let make_tex = |id: u32| TextRunTexture {
            texture: id,
            width: 8,
            height: 8,
            offset_x: 0,
            offset_y: 0,
            native_color: false,
        };

        for idx in 0..TEXT_RUN_CACHE_LIMIT {
            let key = make_key(&format!("run-{idx}"));
            assert_eq!(cache.insert(key, make_tex(idx as u32 + 1)), None);
        }
        assert_eq!(cache.len(), TEXT_RUN_CACHE_LIMIT);

        // Touching run-0 keeps it hot, so run-1 is the least-recently-used entry.
        let hot_key = make_key("run-0");
        assert_eq!(cache.get(&hot_key).map(|t| t.texture), Some(1));

        let overflow = make_key("run-overflow");
        assert_eq!(cache.insert(overflow.clone(), make_tex(999)), Some(2));
        assert_eq!(cache.len(), TEXT_RUN_CACHE_LIMIT);
        assert_eq!(cache.get(&hot_key).map(|t| t.texture), Some(1));
        assert!(cache.get(&make_key("run-1")).is_none());
        assert_eq!(cache.get(&overflow).map(|t| t.texture), Some(999));
    }

    #[test]
    fn raw_icon_key_tracks_pixel_content_and_dimensions() {
        use super::*;
        let a = IconPixels {
            width: 2,
            height: 2,
            pixels: vec![
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 1, 2, 3, 255,
            ],
        };
        let same = IconPixels {
            width: 2,
            height: 2,
            pixels: a.pixels.clone(),
        };
        let mut changed_pixel = a.pixels.clone();
        changed_pixel[7] = 254;
        let diff_pixel = IconPixels {
            width: 2,
            height: 2,
            pixels: changed_pixel,
        };
        let diff_dims = IconPixels {
            width: 4,
            height: 1,
            pixels: a.pixels.clone(),
        };

        assert_eq!(IconTextureKey::raw(&a), IconTextureKey::raw(&same));
        assert_ne!(IconTextureKey::raw(&a), IconTextureKey::raw(&diff_pixel));
        assert_ne!(IconTextureKey::raw(&a), IconTextureKey::raw(&diff_dims));
    }

    #[test]
    fn shader_program_location_validation_rejects_missing_locations() {
        use super::*;
        assert!(
            RoundedRectProgram::from_locations(1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11).is_ok()
        );
        assert!(
            RoundedRectProgram::from_locations(1, -1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11).is_err()
        );
        assert!(
            RoundedRectProgram::from_locations(1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, -1).is_err()
        );

        assert!(TextProgram::from_locations(2, 0, 1, 2, 3, 4, 5).is_ok());
        assert!(TextProgram::from_locations(2, 0, -1, 2, 3, 4, 5).is_err());
        assert!(TextProgram::from_locations(2, 0, 1, 2, 3, 4, -1).is_err());

        assert!(ImageProgram::from_locations(3, 0, 1, 2, 3, 4, 5, 6, 7, 8).is_ok());
        assert!(ImageProgram::from_locations(3, 0, 1, 2, 3, 4, -1, 6, 7, 8).is_err());
    }

    #[test]
    fn deferred_text_retirement_clears_keys_immediately_and_queues_nonzero_textures() {
        use super::*;
        let text = Text {
            content: "echoed auth token",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 14.0, Color::TRANSPARENT),
            constraint: None,
            tints: &[],
        };
        let mut shared = SharedResources::default();
        shared.text_runs.insert(
            TextRunKey::new(text, 14).unwrap(),
            TextRunTexture {
                texture: 11,
                width: 10,
                height: 10,
                offset_x: 0,
                offset_y: 0,
                native_color: false,
            },
        );
        shared.text_runs.insert(
            TextRunKey::new(
                Text {
                    content: " ",
                    ..text
                },
                14,
            )
            .unwrap(),
            TextRunTexture {
                texture: 0,
                width: 0,
                height: 0,
                offset_x: 0,
                offset_y: 0,
                native_color: false,
            },
        );

        shared.retire_text_runs_deferred();
        assert!(shared.text_runs.is_empty());
        assert_eq!(shared.retired_textures, [11]);
        assert!(shared.has_pending_gpu_cleanup());
    }

    #[test]
    fn shared_image_cache_shares_one_upload_and_isolates_unrelated_surfaces() {
        use super::*;
        let wp = ImageTextureKey {
            source: PathBuf::from("/wallpapers/main.png"),
            width: 2560,
            height: 1440,
        };
        let wp_next = ImageTextureKey {
            source: PathBuf::from("/wallpapers/next.png"),
            width: 2560,
            height: 1440,
        };
        let mut cache = SharedImageCache::default();
        let mut retired = Vec::new();
        let mut monitor_a = HashSet::new();
        let mut monitor_b = HashSet::new();
        let mut bar = HashSet::new();
        let mut uploads = 0_u32;

        // Monitor A uploads the wallpaper once; Monitor B reuses it without uploading again.
        let tex_a = cache
            .pin_or_insert(&mut monitor_a, wp.clone(), || {
                uploads += 1;
                Some(ImageTexture {
                    texture: 101,
                    width: 2560,
                    height: 1440,
                })
            })
            .unwrap();
        let tex_b = cache
            .pin_or_insert(&mut monitor_b, wp.clone(), || {
                uploads += 1;
                Some(ImageTexture {
                    texture: 102,
                    width: 2560,
                    height: 1440,
                })
            })
            .unwrap();
        // Drawing the same key twice on one surface does not double-count its reference.
        let tex_b_dup = cache
            .pin_or_insert(&mut monitor_b, wp.clone(), || {
                uploads += 1;
                None
            })
            .unwrap();
        assert_eq!(uploads, 1);
        assert_eq!(tex_a.texture, 101);
        assert_eq!(tex_b.texture, 101);
        assert_eq!(tex_b_dup.texture, 101);

        // A status bar or toast rendering with no images must not evict wallpaper textures.
        let empty = HashSet::new();
        cache.release_unused(&mut bar, &empty, &mut retired);
        assert!(retired.is_empty());
        assert!(cache.entries.contains_key(&wp));

        // Crossfade: Monitor A adds wp_next, then hot-unplugs before Monitor B finishes.
        let _ = cache.pin_or_insert(&mut monitor_a, wp_next.clone(), || {
            uploads += 1;
            Some(ImageTexture {
                texture: 202,
                width: 2560,
                height: 1440,
            })
        });
        assert_eq!(uploads, 2);
        cache.release_all(&mut monitor_a, &mut retired);
        // wp_next was only pinned by A so it retires; wp stays alive for B.
        assert_eq!(retired, [202]);
        assert!(cache.entries.contains_key(&wp));

        // Once Monitor B drops or stops drawing wp, wp retires cleanly.
        cache.release_unused(&mut monitor_b, &empty, &mut retired);
        assert_eq!(retired, [202, 101]);
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn shared_image_cache_retires_failed_entries_when_unreferenced() {
        use super::*;
        let missing = ImageTextureKey {
            source: PathBuf::from("/wallpapers/broken.png"),
            width: 1920,
            height: 1080,
        };
        let mut cache = SharedImageCache::default();
        let mut retired = Vec::new();
        let mut surface = HashSet::new();
        let mut attempts = 0;

        assert!(
            cache
                .pin_or_insert(&mut surface, missing.clone(), || {
                    attempts += 1;
                    None
                })
                .is_none()
        );
        // Repeated draw on the same surface reuses the negative entry without retrying.
        assert!(
            cache
                .pin_or_insert(&mut surface, missing.clone(), || {
                    attempts += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(attempts, 1);

        // Once unreferenced, the negative entry is removed cleanly with no GL texture to retire.
        cache.release_all(&mut surface, &mut retired);
        assert!(retired.is_empty());
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn shared_image_cache_pin_existing_reuses_live_textures_and_never_caches_misses() {
        use super::*;
        let wp = ImageTextureKey {
            source: PathBuf::from("/wallpapers/live.png"),
            width: 2560,
            height: 1440,
        };
        let failed = ImageTextureKey {
            source: PathBuf::from("/wallpapers/failed.png"),
            width: 2560,
            height: 1440,
        };
        let missing = ImageTextureKey {
            source: PathBuf::from("/wallpapers/absent.png"),
            width: 2560,
            height: 1440,
        };
        let mut cache = SharedImageCache::default();
        let mut retired = Vec::new();
        let mut monitor_a = HashSet::new();
        let mut monitor_b = HashSet::new();

        // Missing entry: pin_existing returns None and leaves the cache untouched.
        assert!(cache.pin_existing(&mut monitor_b, &missing).is_none());
        assert!(cache.entries.is_empty());
        assert!(monitor_b.is_empty());
        assert!(!cache.contains_live(&missing));

        // Failed (None) entry: contains_live is false and pin_existing does not pin it.
        assert!(
            cache
                .pin_or_insert(&mut monitor_a, failed.clone(), || None)
                .is_none()
        );
        assert!(!cache.contains_live(&failed));
        assert!(cache.pin_existing(&mut monitor_b, &failed).is_none());
        assert!(monitor_b.is_empty());

        // Live entry uploaded by monitor A is reused by monitor B via pin_existing.
        let uploaded = cache
            .pin_or_insert(&mut monitor_a, wp.clone(), || {
                Some(ImageTexture {
                    texture: 77,
                    width: 2560,
                    height: 1440,
                })
            })
            .unwrap();
        assert!(cache.contains_live(&wp));
        let reused = cache.pin_existing(&mut monitor_b, &wp).unwrap();
        assert_eq!(reused.texture, uploaded.texture);
        assert_eq!(cache.entries[&wp].refs, 2);

        // Dropping monitor A leaves texture live for monitor B; dropping B retires it.
        cache.release_all(&mut monitor_a, &mut retired);
        assert!(cache.contains_live(&wp));
        assert!(retired.is_empty());
        cache.release_all(&mut monitor_b, &mut retired);
        assert!(!cache.contains_live(&wp));
        assert_eq!(retired, [77]);
    }

    #[test]
    fn gpu_cached_image_data_matches_decoded_key_and_rejects_zero_dimensions() {
        use super::*;
        let pixels = IconPixels {
            width: 2560,
            height: 1440,
            pixels: Vec::new(),
        };
        let path = Path::new("/wallpapers/main.png");
        let decoded = RenderImage {
            source: path,
            data: ImageData::Decoded(&pixels),
            bounds: Rect::new(0.0, 0.0, 1920.0, 1080.0),
            opacity: 1.0,
            reveal: ImageReveal::Whole,
            progress: 1.0,
            corner_radius: 0.0,
        };
        let cached = RenderImage {
            data: ImageData::GpuCached {
                width: 2560,
                height: 1440,
            },
            ..decoded
        };
        let zero = RenderImage {
            data: ImageData::GpuCached {
                width: 0,
                height: 1440,
            },
            ..decoded
        };
        assert_eq!(image_texture_key(&decoded), image_texture_key(&cached));
        assert_eq!(image_texture_key(&zero), None);
    }

    /// Anything named in both stages carries its own precision in both.
    ///
    /// The two stages of a program are compiled apart and linked together, and a uniform named in
    /// both of them is one variable — so the spec requires the two declarations to agree on
    /// precision, and a link that finds them disagreeing fails outright.
    ///
    /// The trap is that agreeing takes more than writing the same line twice. GLSL ES gives a
    /// fragment shader no default precision for `float` at all, which is why every fragment source
    /// here opens by declaring one; a vertex shader is handed `highp` without asking. So the same
    /// line, copied into both, is `highp` on one side and whatever the fragment declared on the
    /// other. `u_image_bounds` was exactly that, and the image program stopped linking on any
    /// driver that enforces it — which is most of them, but not the one this was written on.
    ///
    /// Nothing on screen said so. Both callers of the image program turn a failure into the same
    /// fallback a missing icon draws, so every icon in the launcher, every wallpaper thumbnail and
    /// the avatar went blank together and none of them said why.
    ///
    /// Read from the sources rather than from a live context, because there is no context in a
    /// test and the mistake is in the text.
    #[test]
    fn a_uniform_shared_between_two_stages_states_its_precision_in_both() {
        /// Every uniform a stage declares, and the precision written on it.
        fn uniforms(source: &[u8]) -> Vec<(String, Option<String>)> {
            let text = String::from_utf8_lossy(source);
            text.lines()
                .filter_map(|line| {
                    let line = line.trim();
                    // Varyings keep the rule uniforms keep, and for the same reason: one name
                    // across two stages is one thing, declared twice. Every varying in this file
                    // was breaking it — including the text program's, which links anyway on the
                    // driver that refused the image program's uniform. A rule enforced unevenly
                    // is still a rule, and the next driver may pick the other one.
                    line.strip_prefix("uniform ")
                        .or_else(|| line.strip_prefix("varying "))
                })
                .filter_map(|rest| {
                    let declaration = rest.split(';').next()?;
                    let mut words = declaration.split_whitespace();
                    let first = words.next()?;
                    let name = declaration.split_whitespace().last()?.to_owned();
                    let precision =
                        matches!(first, "lowp" | "mediump" | "highp").then(|| first.to_owned());
                    Some((name, precision))
                })
                .collect()
        }

        for (program, vertex, fragment) in SHADER_PROGRAMS {
            let in_vertex = uniforms(vertex);
            let in_fragment = uniforms(fragment);
            for (name, vertex_precision) in &in_vertex {
                let Some((_, fragment_precision)) =
                    in_fragment.iter().find(|(other, _)| other == name)
                else {
                    continue;
                };
                // Stated on both, and the same. An unstated one is not "the default" — the two
                // stages have different defaults, which is the whole of how this happened.
                assert!(
                    vertex_precision.is_some(),
                    "the {program} program's vertex stage declares {name} with no precision, and \
                     its fragment stage names the same uniform: in a vertex shader that is highp \
                     by default and the two will not agree"
                );
                assert!(
                    fragment_precision.is_some(),
                    "the {program} program's fragment stage declares {name} with no precision, \
                     and its vertex stage names the same uniform"
                );
                assert_eq!(
                    vertex_precision, fragment_precision,
                    "the {program} program declares {name} at two precisions, and will not link"
                );
            }
        }
    }
    #[test]
    fn zero_turn_preserves_axis_aligned_icon_quad() {
        let bounds = Rect::new(10.0, 20.0, 4.0, 2.0);
        assert_eq!(
            rotated_quad(bounds, (12.0, 21.0), 0.0),
            [
                10.0, 20.0, 14.0, 20.0, 10.0, 22.0, 10.0, 22.0, 14.0, 20.0, 14.0, 22.0,
            ]
        );
    }

    #[test]
    fn quarter_turn_rotates_icon_quad_clockwise_about_visual_center() {
        let actual = rotated_quad(Rect::new(10.0, 20.0, 4.0, 2.0), (12.0, 21.0), 0.25);
        let expected = [
            13.0, 19.0, 13.0, 23.0, 11.0, 19.0, 11.0, 19.0, 13.0, 23.0, 11.0, 23.0,
        ];
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-5);
        }
    }

    /// One run, constrained to `maximum_width`.
    fn run(maximum_width: f32) -> Text<'static> {
        Text {
            content: "Example",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 13.0, Color::TRANSPARENT),
            constraint: Some(TextConstraint {
                maximum_width,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: &[],
        }
    }

    #[test]
    fn a_run_with_no_room_draws_nothing_rather_than_failing_the_surface() {
        // A layout produces a zero-width slot for ordinary reasons: a sender name nothing has
        // measured yet, a column squeezed to nothing by what sits beside it. Treating one as a
        // failure took the whole surface down — every notification on screen removed because one
        // sender left its application name blank.
        assert!(has_no_room(run(0.0)));
        assert!(has_no_room(run(-4.0)));

        assert!(!has_no_room(run(1.0)));
        assert!(!has_no_room(run(320.0)));
        // Not finite is a bug rather than an answer, so it is not swallowed here: it reaches the
        // constraint below and fails there, where somebody will see it.
        assert!(!has_no_room(run(f32::NAN)));
        assert!(!has_no_room(Text {
            constraint: None,
            ..run(0.0)
        }));
    }

    #[test]
    fn a_width_that_is_not_a_number_stays_an_error() {
        // A width of zero is an answer. A width of NaN is a bug, and swallowing it here would
        // hide the thing worth finding.
        assert!(text_width_constraint(Some(f32::NAN)).is_err());
        assert!(text_width_constraint(Some(f32::INFINITY)).is_err());
        // And an ordinary one still comes back as itself.
        assert_eq!(text_width_constraint(Some(120.4)), Ok(Some(120)));
        assert_eq!(text_width_constraint(None), Ok(None));
    }
    use super::*;
    use crate::platform::icon_worker::IconRequest;
    use crate::shared::ui::{FontStack, TextConstraint, TextStyle};

    fn bitmap() -> IconBitmapKey {
        IconBitmapKey {
            desktop_entry: "org.example.App.desktop".into(),
            icon_name: "example".into(),
            generic_icon_name: String::new(),
            fallback_app_name: String::new(),
            theme_dir: String::new(),
            width: 48,
            height: 48,
        }
    }

    fn fallback() -> IconGlyph<'static> {
        IconGlyph::new(
            "?",
            Rect::new(0.0, 0.0, 12.0, 12.0),
            TextStyle::new(FontStack::SYMBOLS, 12.0, Color::TRANSPARENT),
        )
    }

    #[test]
    fn scene_icons_keep_the_glyph_fallback_until_pixels_are_ready() {
        let bitmap = bitmap();
        let pending = RenderIcon {
            bitmap: Some(&bitmap),
            pixels: None,
            bounds: Rect::new(0.0, 0.0, 48.0, 48.0),
            clip: None,
            fallback: fallback(),
        };
        let pixels = IconPixels {
            width: 48,
            height: 48,
            pixels: vec![0; 48 * 48 * 4],
        };
        let ready = RenderIcon {
            pixels: Some(&pixels),
            ..pending
        };

        // Pixels an application published itself, with no name to key a texture on. This is
        // how most tray items arrive, and demanding a key as well left every one of them
        // standing behind the glyph fallback forever.
        let keyless = RenderIcon {
            bitmap: None,
            pixels: Some(&pixels),
            bounds: Rect::new(0.0, 0.0, 48.0, 48.0),
            clip: None,
            fallback: fallback(),
        };

        assert!(!icon_is_ready(&pending));
        assert!(icon_is_ready(&ready));
        assert!(icon_is_ready(&keyless));
    }

    #[test]
    fn standalone_icon_glyph_retains_visual_box_composition() {
        let icon = fallback();

        assert_eq!(icon.visual_bounds, Rect::new(0.0, 0.0, 12.0, 12.0));
        assert_eq!(icon.style.font_stack, FontStack::SYMBOLS);
        assert_eq!(icon_glyph_run_key(icon, 12).font_stack, FontStack::SYMBOLS);
    }

    #[test]
    fn icon_texture_key_is_stable_across_request_generations() {
        let bitmap = bitmap();
        let first = IconRequest {
            key: bitmap.clone(),
            generation: 1,
        };
        let second = IconRequest {
            key: bitmap,
            generation: 2,
        };

        assert_eq!(
            IconTextureKey::new(&first.key),
            IconTextureKey::new(&second.key)
        );
    }

    #[test]
    fn text_run_cache_key_keeps_shaping_constraints_distinct() {
        let base = Text {
            content: "office",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 16.0, Color::TRANSPARENT),
            constraint: None,
            tints: &[],
        };
        let centered = Text {
            content: "office",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 16.0, Color::TRANSPARENT),
            constraint: Some(TextConstraint {
                maximum_width: 88.0,
                maximum_lines: 1,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: &[],
        };

        assert_ne!(TextRunKey::new(base, 16), TextRunKey::new(centered, 16));
        let symbols = Text {
            content: "office",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::SYMBOLS, 16.0, Color::TRANSPARENT),
            constraint: None,
            tints: &[],
        };
        assert_ne!(TextRunKey::new(base, 16), TextRunKey::new(symbols, 16));
    }

    /// A run's tints are part of what its bitmap holds, so they are part of its key.
    ///
    /// This was unguarded in both directions. Dropping the tints from the key let two bodies that
    /// read the same and link differently share one texture — whichever rasterized first would be
    /// drawn for both. Keying on something that does not change the bitmap would mint a texture
    /// per frame, which is what the color field's own comment exists to prevent.
    /// What the key remembers and what the shaper is given have to be the same run.
    ///
    /// They are built from the same `Text` by two functions, so they can disagree — and the
    /// disagreement is invisible: keying per tint while rasterizing without them mints a correct
    /// cache entry per link colour and fills every one of them with a link drawn in the body's
    /// ink. Nothing in this suite noticed until this test existed.
    #[test]
    fn the_shaper_is_asked_for_the_same_stretches_the_key_remembers() {
        static BLUE: [Tint; 1] = [Tint {
            start: 5,
            end: 16,
            color: Color::srgb8(0x60, 0xa0, 0xff),
        }];
        let text = Text {
            content: "open example.com now",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 16.0, Color::srgb8(255, 255, 255)),
            constraint: None,
            tints: &BLUE,
        };

        let request = text_run_request(text, 16).expect("a run this shell can shape");
        assert_eq!(
            request.tints, text.tints,
            "the shaper was asked for a different run than the key remembers"
        );
        assert_ne!(
            TextRunKey::new(text, 16),
            TextRunKey::new(Text { tints: &[], ..text }, 16),
            "and the key tells the two apart, so the entry it fills is the right one"
        );
    }

    #[test]
    fn a_run_is_keyed_by_the_stretches_it_bakes_in_another_ink() {
        let run = |tints: &'static [Tint]| Text {
            content: "open example.com now",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 16.0, Color::srgb8(255, 255, 255)),
            constraint: None,
            tints,
        };
        static BLUE: [Tint; 1] = [Tint {
            start: 5,
            end: 16,
            color: Color::srgb8(0x60, 0xa0, 0xff),
        }];
        static RED: [Tint; 1] = [Tint {
            start: 5,
            end: 16,
            color: Color::srgb8(0xff, 0x40, 0x40),
        }];
        static ELSEWHERE: [Tint; 1] = [Tint {
            start: 0,
            end: 4,
            color: BLUE[0].color,
        }];

        // A tinted run bakes, so it stops sharing the tintable texture.
        assert_ne!(
            TextRunKey::new(run(&[]), 16),
            TextRunKey::new(run(&BLUE), 16)
        );
        // Same stretch, other ink.
        assert_ne!(
            TextRunKey::new(run(&BLUE), 16),
            TextRunKey::new(run(&RED), 16)
        );
        // Same ink, other stretch.
        assert_ne!(
            TextRunKey::new(run(&BLUE), 16),
            TextRunKey::new(run(&ELSEWHERE), 16)
        );
        // And two runs that bake the same thing still share one texture, which is the half a key
        // that keyed on everything would break.
        assert_eq!(
            TextRunKey::new(run(&BLUE), 16),
            TextRunKey::new(run(&BLUE), 16)
        );
    }

    #[test]
    fn promoted_runs_key_per_color_while_tintable_runs_share_one_texture() {
        let styled = |content, color| Text {
            content,
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 16.0, color),
            constraint: None,
            tints: &[],
        };

        // Tintable runs keep today's color-independent sharing: one alpha texture serves
        // every color the style ever takes.
        assert_eq!(
            TextRunKey::new(styled("Build passed", Color::srgb8(255, 0, 0)), 16),
            TextRunKey::new(styled("Build passed", Color::srgb8(0, 255, 0)), 16)
        );
        // A promoted run bakes its rgb into the texture, so each rgb is its own entry.
        assert_ne!(
            TextRunKey::new(
                styled("Build passed \u{1f389}", Color::srgb8(255, 0, 0)),
                16
            ),
            TextRunKey::new(
                styled("Build passed \u{1f389}", Color::srgb8(0, 255, 0)),
                16
            )
        );
        // Alpha is applied by the shader, never baked, so a fade must not mint a texture per
        // frame: the same rgb at two opacities shares one entry.
        assert_eq!(
            TextRunKey::new(
                styled(
                    "Build passed \u{1f389}",
                    Color::srgb8(255, 0, 0).with_alpha(0.25)
                ),
                16
            ),
            TextRunKey::new(
                styled("Build passed \u{1f389}", Color::srgb8(255, 0, 0)),
                16
            )
        );
    }

    #[test]
    fn private_use_icon_glyphs_never_promote_to_a_per_color_key() {
        let glyph = IconGlyph::new(
            "\u{f002}",
            Rect::new(0.0, 0.0, 12.0, 12.0),
            TextStyle::new(FontStack::SYMBOLS, 12.0, Color::srgb8(255, 0, 0)),
        );

        assert_eq!(icon_glyph_run_key(glyph, 12).color, None);
    }

    #[test]
    fn text_run_constraints_reject_non_positive_and_non_finite_widths() {
        assert_eq!(text_width_constraint(None), Ok(None));
        assert_eq!(text_width_constraint(Some(88.4)), Ok(Some(88)));
        assert!(text_width_constraint(Some(0.0)).is_err());
        assert!(text_width_constraint(Some(f32::NAN)).is_err());
    }

    #[test]
    fn text_run_cache_evicts_before_exceeding_its_bound() {
        assert!(!should_evict_text_run_cache(TEXT_RUN_CACHE_LIMIT - 1));
        assert!(should_evict_text_run_cache(TEXT_RUN_CACHE_LIMIT));
    }

    #[test]
    fn icon_bounds_snap_horizontal_bitmaps_to_physical_pixels() {
        assert_eq!(
            contained_icon_bounds(Rect::new(10.0, 20.0, 52.0, 52.0), 3, 2),
            Rect::new(10.0, 29.0, 52.0, 35.0)
        );
    }

    #[test]
    fn icon_bounds_snap_vertical_bitmaps_to_physical_pixels() {
        assert_eq!(
            contained_icon_bounds(Rect::new(10.0, 20.0, 52.0, 52.0), 2, 3),
            Rect::new(19.0, 20.0, 35.0, 52.0)
        );
    }

    #[test]
    fn icon_bounds_stay_contained_in_the_integer_slot() {
        let slot = Rect::new(10.2, 20.2, 52.0, 52.0);
        let icon = contained_icon_bounds(slot, 3, 2);

        assert_eq!(icon, Rect::new(11.0, 30.0, 51.0, 34.0));
        assert!(icon.x >= slot.x.ceil());
        assert!(icon.y >= slot.y.ceil());
        assert!(icon.x + icon.width <= (slot.x + slot.width).floor());
        assert!(icon.y + icon.height <= (slot.y + slot.height).floor());
    }

    #[test]
    fn icon_image_parameters_preserve_bounds_without_rounding() {
        assert_eq!(
            icon_image_parameters(Rect::new(19.0, 20.0, 35.0, 52.0)),
            ([19.0, 20.0, 35.0, 52.0], 0.0)
        );
    }

    #[test]
    fn preview_dimensions_match_a_physical_card_without_upscaling() {
        assert_eq!(
            preview_dimensions(Rect::new(0.0, 0.0, 404.25, 227.25)),
            Some((405, 228))
        );
    }

    #[test]
    fn preview_dimensions_bound_large_cards_by_pixel_budget() {
        let (width, height) = preview_dimensions(Rect::new(0.0, 0.0, 3840.0, 2160.0)).unwrap();

        assert!(width <= MAX_PREVIEW_DIMENSION);
        assert!(height <= MAX_PREVIEW_DIMENSION);
        assert!(width * height <= MAX_PREVIEW_PIXELS);
        assert_eq!((width, height), (512, 288));
    }

    #[test]
    fn preview_dimensions_reject_non_positive_or_non_finite_bounds() {
        assert_eq!(preview_dimensions(Rect::new(0.0, 0.0, 0.0, 100.0)), None);
        assert_eq!(
            preview_dimensions(Rect::new(0.0, 0.0, f32::NAN, 100.0)),
            None
        );
    }

    #[test]
    fn text_run_texture_offsets_snap_to_physical_pixel_boundaries_at_integer_scales() {
        let text_run = TextRunTexture {
            texture: 1,
            width: 10,
            height: 10,
            offset_x: -2,
            offset_y: -7,
            native_color: false,
        };

        for scale in [1.0, 2.0, 3.0] {
            let origin = snapped_text_run_origin((10.25 * scale, 20.75 * scale), &text_run);
            assert_eq!(origin.0.fract(), 0.0);
            assert_eq!(origin.1.fract(), 0.0);
        }
    }

    fn ink(width: i32, height: i32, offset_x: i32, offset_y: i32) -> TextRunTexture {
        TextRunTexture {
            texture: 1,
            width,
            height,
            offset_x,
            offset_y,
            native_color: false,
        }
    }

    #[test]
    fn icon_glyph_composition_centers_narrow_ink_on_physical_pixels() {
        assert_eq!(
            composed_icon_ink_bounds(Rect::new(10.25, 20.25, 16.0, 16.0), &ink(5, 16, 7, -9)),
            Some(Rect::new(16.0, 21.0, 5.0, 15.0))
        );
    }

    #[test]
    fn icon_ink_uses_the_nearest_pixel_to_the_actual_box_center() {
        let bounds = Rect::new(0.1, 0.1, 30.0, 30.0);
        let placed = composed_icon_ink_bounds(bounds, &ink(14, 10, 0, 0)).unwrap();
        assert_eq!(placed.x, 8.0);
        assert_eq!(placed.y, 10.0);
    }

    #[test]
    fn icon_glyph_composition_centers_wide_ink_on_physical_pixels() {
        assert_eq!(
            composed_icon_ink_bounds(Rect::new(10.25, 20.25, 16.0, 16.0), &ink(16, 5, -8, 3)),
            Some(Rect::new(11.0, 26.0, 15.0, 5.0))
        );
    }

    #[test]
    fn icon_glyph_composition_preserves_asymmetric_ink_aspect_ratio() {
        assert_eq!(
            composed_icon_ink_bounds(Rect::new(10.25, 20.25, 16.0, 16.0), &ink(12, 20, 2, -11)),
            Some(Rect::new(14.0, 21.0, 9.0, 15.0))
        );
    }

    #[test]
    fn icon_glyph_composition_ignores_raster_bearings_after_cropping_ink() {
        let visual_bounds = Rect::new(10.25, 20.25, 16.0, 16.0);

        assert_eq!(
            composed_icon_ink_bounds(visual_bounds, &ink(10, 7, -13, 18)),
            composed_icon_ink_bounds(visual_bounds, &ink(10, 7, 21, -24))
        );
    }
}
