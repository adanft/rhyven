//! EGL/OpenGL ES 2 renderer. It deliberately owns no Wayland state.
//!
//! The FFI calls in this module run on the single Wayland dispatch thread.
//! `Renderer` owns every EGL and `wl_egl_window` resource it creates, and its
//! destructor releases them before the associated `wl_surface` is destroyed.

use crate::platform::font::{FontRasterizer, RasterizedGlyph};
use crate::platform::icon::IconPixels;
use crate::platform::icon_worker::IconBitmapKey;
use crate::platform::wayland::{wl_display, wl_surface};
use crate::ui::{Border, Color, FontFamily, LineMetrics, Rect, RoundedRect, Text};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;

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
const GL_INVALID_OPERATION: u32 = 0x0502;
const GL_OUT_OF_MEMORY: u32 = 0x0505;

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
    fn eglDestroySurface(display: EglDisplay, surface: EglSurface) -> u32;
    fn eglDestroyContext(display: EglDisplay, context: EglContext) -> u32;
    fn eglTerminate(display: EglDisplay) -> u32;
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
    fn glActiveTexture(texture: u32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    family: FontFamily,
    codepoint: char,
    pixel_size: u32,
}

struct GlyphTexture {
    texture: u32,
    width: i32,
    height: i32,
    left: i32,
    top: i32,
    advance_x: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct IconTextureKey {
    bitmap: IconBitmapKey,
}

impl IconTextureKey {
    fn new(bitmap: &IconBitmapKey) -> Self {
        Self {
            bitmap: bitmap.clone(),
        }
    }
}

struct IconTexture {
    texture: u32,
}

/// A physical application icon and its glyph fallback.
pub struct RenderIcon<'a> {
    pub bitmap: Option<&'a IconBitmapKey>,
    pub pixels: Option<&'a IconPixels>,
    pub bounds: Rect,
    pub fallback: Text<'a>,
}

pub struct Renderer {
    display: EglDisplay,
    context: EglContext,
    config: EglConfig,
    surface: EglSurface,
    window: *mut WlEglWindow,
    width: i32,
    height: i32,
    rounded_rect_program: u32,
    text_program: u32,
    image_program: u32,
    fonts: Option<FontRasterizer>,
    glyphs: HashMap<GlyphKey, GlyphTexture>,
    icons: HashMap<IconTextureKey, Option<IconTexture>>,
    icon_cache_invalidated: bool,
}

/// Ordered render layers for one physical buffer.
pub struct RenderScene<'a> {
    pub shapes: &'a [RoundedRect],
    pub text: &'a [Text<'a>],
    pub icons: &'a [RenderIcon<'a>],
    /// Physical buffer bounds for editable text and its affordances.
    pub editor_clip: Option<Rect>,
    pub underlays: &'a [RoundedRect],
    pub clipped_text: &'a [Text<'a>],
    pub overlays: &'a [RoundedRect],
}

impl Renderer {
    /// Creates EGL state for a live Wayland display.
    ///
    /// # Safety
    /// `display` must remain connected and be used only from this thread for
    /// the renderer's lifetime. `_surface` is intentionally not retained here;
    /// it is used only when the first frame creates a `wl_egl_window`.
    pub unsafe fn new(display: *mut wl_display, _surface: *mut wl_surface) -> Result<Self, String> {
        let egl_display = unsafe { eglGetDisplay(display.cast()) };
        if egl_display.is_null() {
            return Err("eglGetDisplay failed".into());
        }

        let mut major = 0;
        let mut minor = 0;
        if unsafe { eglInitialize(egl_display, &mut major, &mut minor) } == 0 {
            return Err("eglInitialize failed".into());
        }
        if unsafe { eglBindAPI(EGL_OPENGL_ES_API) } == 0 {
            return Err("eglBindAPI(OpenGL ES) failed".into());
        }

        let attributes = [
            EGL_SURFACE_TYPE,
            EGL_WINDOW_BIT,
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_ES2_BIT,
            EGL_RED_SIZE,
            8,
            EGL_GREEN_SIZE,
            8,
            EGL_BLUE_SIZE,
            8,
            EGL_ALPHA_SIZE,
            8,
            EGL_NONE,
        ];
        let mut config = ptr::null_mut();
        let mut count = 0;
        if unsafe { eglChooseConfig(egl_display, attributes.as_ptr(), &mut config, 1, &mut count) }
            == 0
            || count == 0
        {
            return Err("no EGL config with alpha and OpenGL ES 2 support".into());
        }
        let context_attributes = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
        let context = unsafe {
            eglCreateContext(
                egl_display,
                config,
                ptr::null_mut(),
                context_attributes.as_ptr(),
            )
        };
        if context.is_null() {
            return Err("eglCreateContext(OpenGL ES 2) failed".into());
        }

        Ok(Self {
            display: egl_display,
            context,
            config,
            surface: ptr::null_mut(),
            window: ptr::null_mut(),
            width: 0,
            height: 0,
            rounded_rect_program: 0,
            text_program: 0,
            image_program: 0,
            fonts: None,
            glyphs: HashMap::new(),
            icons: HashMap::new(),
            icon_cache_invalidated: false,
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
        } else if width != self.width || height != self.height {
            unsafe { wl_egl_window_resize(self.window, width, height, 0, 0) };
        }
        self.width = width;
        self.height = height;
        if unsafe { eglMakeCurrent(self.display, self.surface, self.surface, self.context) } == 0 {
            return Err("eglMakeCurrent failed".into());
        }
        if self.icon_cache_invalidated {
            unsafe { self.clear_icon_textures() };
            self.icon_cache_invalidated = false;
        }

        // The full-screen surface stays transparent; the shader writes only panel pixels.
        unsafe {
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
            for icon in scene.icons {
                match self.draw_icon(width, height, icon) {
                    Ok(true) => {}
                    Ok(false) => self.draw_text(width, height, icon.fallback)?,
                    Err(_) => self.draw_text(width, height, icon.fallback)?,
                }
            }
            if let Some(clip) = scene.editor_clip {
                set_scissor(clip, width, height);
            }
            for underlay in scene.underlays {
                self.draw_rounded_rect(width, height, *underlay)?;
            }
            for text_run in scene.clipped_text {
                self.draw_text(width, height, *text_run)?;
            }
            for overlay in scene.overlays {
                self.draw_rounded_rect(width, height, *overlay)?;
            }
            if scene.editor_clip.is_some() {
                glDisable(GL_SCISSOR_TEST);
            }
            if eglSwapBuffers(self.display, self.surface) == 0 {
                return Err("eglSwapBuffers failed".into());
            }
        }
        Ok(())
    }

    /// Measures a text run's advance in the same physical-pixel font settings used to draw it.
    pub fn measure_text(&mut self, text: Text<'_>) -> Result<f32, String> {
        if text.size <= 0.0 || !text.size.is_finite() {
            return Ok(0.0);
        }
        let pixel_size = text.size.round().max(1.0) as u32;
        if self.fonts.is_none() {
            self.fonts = Some(FontRasterizer::new()?);
        }
        let Some(fonts) = self.fonts.as_mut() else {
            return Err("font rasterizer could not be initialized".into());
        };
        text.content
            .chars()
            .try_fold(0_i32, |advance, character| {
                fonts
                    .advance(text.family, character, pixel_size)
                    .map(|width| advance.saturating_add(width))
            })
            .map(|width| width as f32)
    }

    /// Returns FreeType's scaled line metrics for text rendered at `pixel_size`.
    pub fn line_metrics(
        &mut self,
        family: FontFamily,
        pixel_size: u32,
    ) -> Result<LineMetrics, String> {
        if self.fonts.is_none() {
            self.fonts = Some(FontRasterizer::new()?);
        }
        let Some(fonts) = self.fonts.as_mut() else {
            return Err("font rasterizer could not be initialized".into());
        };
        fonts.line_metrics(family, pixel_size)
    }

    /// Defers texture deletion until the renderer has made its EGL context current.
    pub fn invalidate_icon_cache(&mut self) {
        self.icon_cache_invalidated = true;
    }

    unsafe fn clear_icon_textures(&mut self) {
        for texture in self.icons.values().flatten() {
            if texture.texture != 0 {
                // SAFETY: the EGL context is current for this render call and owns these textures.
                unsafe { glDeleteTextures(1, &texture.texture) };
            }
        }
        self.icons.clear();
    }

    unsafe fn draw_rounded_rect(
        &mut self,
        surface_width: i32,
        surface_height: i32,
        rounded_rect: RoundedRect,
    ) -> Result<(), String> {
        let rounded_rect = rounded_rect.sanitized();
        if self.rounded_rect_program == 0 {
            self.rounded_rect_program = unsafe { create_rounded_rect_program()? };
        }
        let program = self.rounded_rect_program;
        unsafe { glUseProgram(program) };

        let position = unsafe { glGetAttribLocation(program, c"a_position".as_ptr()) };
        let surface_size = unsafe { glGetUniformLocation(program, c"u_surface_size".as_ptr()) };
        let origin = unsafe { glGetUniformLocation(program, c"u_rect_origin".as_ptr()) };
        let size = unsafe { glGetUniformLocation(program, c"u_rect_size".as_ptr()) };
        let radii = unsafe { glGetUniformLocation(program, c"u_radii".as_ptr()) };
        let fill = unsafe { glGetUniformLocation(program, c"u_fill".as_ptr()) };
        let border_color = unsafe { glGetUniformLocation(program, c"u_border_color".as_ptr()) };
        let border_width = unsafe { glGetUniformLocation(program, c"u_border_width".as_ptr()) };
        let softness = unsafe { glGetUniformLocation(program, c"u_softness".as_ptr()) };
        if position < 0
            || surface_size < 0
            || origin < 0
            || size < 0
            || radii < 0
            || fill < 0
            || border_color < 0
            || border_width < 0
            || softness < 0
        {
            return Err("rounded-rect shader is missing an expected attribute or uniform".into());
        }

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
            glUniform2f(surface_size, surface_width as f32, surface_height as f32);
            glUniform2f(origin, rounded_rect.bounds.x, rounded_rect.bounds.y);
            glUniform2f(size, rounded_rect.bounds.width, rounded_rect.bounds.height);
            glUniform4f(
                radii,
                rounded_rect.radii.top_left,
                rounded_rect.radii.top_right,
                rounded_rect.radii.bottom_right,
                rounded_rect.radii.bottom_left,
            );
            glUniform4f(
                fill,
                rounded_rect.fill.red,
                rounded_rect.fill.green,
                rounded_rect.fill.blue,
                rounded_rect.fill.alpha,
            );
            glUniform4f(
                border_color,
                border.color.red,
                border.color.green,
                border.color.blue,
                border.color.alpha,
            );
            glUniform1f(border_width, border.width);
            glUniform1f(softness, rounded_rect.softness);
            glVertexAttribPointer(position as u32, 2, GL_FLOAT, 0, 0, vertices.as_ptr().cast());
            glEnableVertexAttribArray(position as u32);
            glDrawArrays(GL_TRIANGLES, 0, 6);
            glDisableVertexAttribArray(position as u32);
        }
        Ok(())
    }

    unsafe fn draw_text(
        &mut self,
        surface_width: i32,
        surface_height: i32,
        text: Text<'_>,
    ) -> Result<(), String> {
        if text.size <= 0.0 || !text.size.is_finite() {
            return Ok(());
        }
        if self.text_program == 0 {
            self.text_program = unsafe { create_text_program()? };
        }
        let pixel_size = text.size.round().max(1.0) as u32;
        let mut pen_x = text.baseline.0.round() as i32;
        let baseline_y = text.baseline.1.round() as i32;
        for codepoint in text.content.chars() {
            let key = GlyphKey {
                family: text.family,
                codepoint,
                pixel_size,
            };
            if !self.glyphs.contains_key(&key) {
                let glyph = unsafe { self.rasterize_glyph(key) }?;
                self.glyphs.insert(key, glyph);
            }
            let glyph = self
                .glyphs
                .get(&key)
                .ok_or("glyph cache insertion failed")?;
            unsafe {
                self.draw_glyph(
                    surface_width,
                    surface_height,
                    pen_x,
                    baseline_y,
                    glyph,
                    text,
                )
            }?;
            pen_x = pen_x.saturating_add(glyph.advance_x);
        }
        Ok(())
    }

    unsafe fn rasterize_glyph(&mut self, key: GlyphKey) -> Result<GlyphTexture, String> {
        if self.fonts.is_none() {
            self.fonts = Some(FontRasterizer::new()?);
        }
        let Some(fonts) = self.fonts.as_mut() else {
            return Err("font rasterizer could not be initialized".into());
        };
        let glyph = fonts.rasterize(key.family, key.codepoint, key.pixel_size)?;
        unsafe { upload_glyph_texture(glyph) }
    }

    unsafe fn draw_glyph(
        &self,
        surface_width: i32,
        surface_height: i32,
        pen_x: i32,
        baseline_y: i32,
        glyph: &GlyphTexture,
        text: Text<'_>,
    ) -> Result<(), String> {
        if glyph.texture == 0 || glyph.width == 0 || glyph.height == 0 {
            return Ok(());
        }
        let program = self.text_program;
        unsafe { glUseProgram(program) };
        let position = unsafe { glGetAttribLocation(program, c"a_position".as_ptr()) };
        let texcoord = unsafe { glGetAttribLocation(program, c"a_texcoord".as_ptr()) };
        let surface_size = unsafe { glGetUniformLocation(program, c"u_surface_size".as_ptr()) };
        let color = unsafe { glGetUniformLocation(program, c"u_color".as_ptr()) };
        let glyph_texture = unsafe { glGetUniformLocation(program, c"u_glyph".as_ptr()) };
        if position < 0 || texcoord < 0 || surface_size < 0 || color < 0 || glyph_texture < 0 {
            return Err("text shader is missing an expected attribute or uniform".into());
        }
        let x = pen_x.saturating_add(glyph.left) as f32;
        let y = baseline_y.saturating_sub(glyph.top) as f32;
        let width = glyph.width as f32;
        let height = glyph.height as f32;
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
            glUniform2f(surface_size, surface_width as f32, surface_height as f32);
            glUniform4f(
                color,
                text.color.red,
                text.color.green,
                text.color.blue,
                text.color.alpha,
            );
            glUniform1i(glyph_texture, 0);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, glyph.texture);
            glVertexAttribPointer(
                position as u32,
                2,
                GL_FLOAT,
                0,
                0,
                positions.as_ptr().cast(),
            );
            glVertexAttribPointer(
                texcoord as u32,
                2,
                GL_FLOAT,
                0,
                0,
                texcoords.as_ptr().cast(),
            );
            glEnableVertexAttribArray(position as u32);
            glEnableVertexAttribArray(texcoord as u32);
            glDrawArrays(GL_TRIANGLES, 0, 6);
            glDisableVertexAttribArray(position as u32);
            glDisableVertexAttribArray(texcoord as u32);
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
        let Some(bitmap) = icon.bitmap else {
            return Ok(false);
        };
        let Some(pixels) = icon.pixels else {
            return Ok(false);
        };
        let key = IconTextureKey::new(bitmap);
        if !self.icons.contains_key(&key) {
            if self.icons.len() >= 64 {
                unsafe { self.clear_icon_textures() };
            }
            match unsafe { upload_icon_texture(pixels) } {
                Ok(texture) => {
                    self.icons.insert(key.clone(), Some(texture));
                }
                Err(error) => {
                    self.icons.insert(key.clone(), None);
                    return Err(error);
                }
            }
        }
        let Some(texture) = self.icons.get(&key).and_then(Option::as_ref) else {
            return Ok(false);
        };
        if self.image_program == 0 {
            self.image_program = unsafe { create_image_program() }
                .map_err(|error| format!("image program failure: {error}"))?;
        }
        let program = self.image_program;
        unsafe { glUseProgram(program) };
        let position = unsafe { glGetAttribLocation(program, c"a_position".as_ptr()) };
        let texcoord = unsafe { glGetAttribLocation(program, c"a_texcoord".as_ptr()) };
        let surface_size = unsafe { glGetUniformLocation(program, c"u_surface_size".as_ptr()) };
        let image = unsafe { glGetUniformLocation(program, c"u_image".as_ptr()) };
        if position < 0 || texcoord < 0 || surface_size < 0 || image < 0 {
            return Err(
                "image draw failure: shader is missing an expected attribute or uniform".into(),
            );
        }
        let bounds = contained_icon_bounds(icon.bounds, pixels.width, pixels.height);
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
            clear_gl_errors();
            glUniform2f(surface_size, surface_width as f32, surface_height as f32);
            glUniform1i(image, 0);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, texture.texture);
            glVertexAttribPointer(
                position as u32,
                2,
                GL_FLOAT,
                0,
                0,
                positions.as_ptr().cast(),
            );
            glVertexAttribPointer(
                texcoord as u32,
                2,
                GL_FLOAT,
                0,
                0,
                texcoords.as_ptr().cast(),
            );
            glEnableVertexAttribArray(position as u32);
            glEnableVertexAttribArray(texcoord as u32);
            glDrawArrays(GL_TRIANGLES, 0, 6);
            glDisableVertexAttribArray(position as u32);
            glDisableVertexAttribArray(texcoord as u32);
        }
        unsafe { icon_gl_error("image draw")? };
        Ok(true)
    }
}

fn icon_is_ready(icon: &RenderIcon<'_>) -> bool {
    icon.bitmap.is_some() && icon.pixels.is_some()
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

unsafe fn create_rounded_rect_program() -> Result<u32, String> {
    const VERTEX: &[u8] = br#"attribute vec2 a_position;
uniform vec2 u_surface_size;
uniform vec2 u_rect_origin;
uniform vec2 u_rect_size;
varying vec2 v_local_position;

void main() {
    v_local_position = a_position;
    vec2 position = u_rect_origin + v_local_position;
    vec2 ndc = (position / u_surface_size) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}"#;
    const FRAGMENT: &[u8] = br#"precision mediump float;
uniform vec2 u_rect_size;
uniform vec4 u_radii;
uniform vec4 u_fill;
uniform vec4 u_border_color;
uniform float u_border_width;
uniform float u_softness;
varying vec2 v_local_position;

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
    float alpha = interior_alpha * outer_coverage;
    if (alpha <= 0.0) discard;
    gl_FragColor = vec4(interior_rgb * outer_coverage, alpha);
}"#;

    let vertex = unsafe { compile_shader(GL_VERTEX_SHADER, VERTEX)? };
    let fragment = unsafe { compile_shader(GL_FRAGMENT_SHADER, FRAGMENT)? };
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
        unsafe { glDeleteProgram(program) };
        return Err("could not link rounded-rect shader program".into());
    }
    Ok(program)
}

unsafe fn create_text_program() -> Result<u32, String> {
    const VERTEX: &[u8] = br#"attribute vec2 a_position;
attribute vec2 a_texcoord;
uniform vec2 u_surface_size;
varying vec2 v_texcoord;

void main() {
    v_texcoord = a_texcoord;
    vec2 ndc = (a_position / u_surface_size) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}"#;
    const FRAGMENT: &[u8] = br#"precision mediump float;
uniform vec4 u_color;
uniform sampler2D u_glyph;
varying vec2 v_texcoord;

void main() {
    float coverage = texture2D(u_glyph, v_texcoord).r;
    float alpha = u_color.a * coverage;
    if (alpha <= 0.0) discard;
    gl_FragColor = vec4(u_color.rgb * alpha, alpha);
}"#;

    let vertex = unsafe { compile_shader(GL_VERTEX_SHADER, VERTEX)? };
    let fragment = unsafe { compile_shader(GL_FRAGMENT_SHADER, FRAGMENT)? };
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
        unsafe { glDeleteProgram(program) };
        return Err("could not link text shader program".into());
    }
    Ok(program)
}

unsafe fn create_image_program() -> Result<u32, String> {
    const VERTEX: &[u8] = br#"attribute vec2 a_position;
attribute vec2 a_texcoord;
uniform vec2 u_surface_size;
varying vec2 v_texcoord;

void main() {
    v_texcoord = a_texcoord;
    vec2 ndc = (a_position / u_surface_size) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}"#;
    const FRAGMENT: &[u8] = br#"precision mediump float;
uniform sampler2D u_image;
varying vec2 v_texcoord;

void main() {
    gl_FragColor = texture2D(u_image, v_texcoord);
}"#;
    let vertex = unsafe { compile_shader(GL_VERTEX_SHADER, VERTEX)? };
    let fragment = unsafe { compile_shader(GL_FRAGMENT_SHADER, FRAGMENT)? };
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
        unsafe { glDeleteProgram(program) };
        return Err("could not link image shader program".into());
    }
    Ok(program)
}

unsafe fn upload_glyph_texture(glyph: RasterizedGlyph) -> Result<GlyphTexture, String> {
    if glyph.width == 0 || glyph.height == 0 {
        return Ok(GlyphTexture {
            texture: 0,
            width: glyph.width,
            height: glyph.height,
            left: glyph.left,
            top: glyph.top,
            advance_x: glyph.advance_x,
        });
    }
    let expected_size = usize::try_from(glyph.width)
        .ok()
        .and_then(|width| {
            usize::try_from(glyph.height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .ok_or("glyph texture size overflows")?;
    if glyph.pixels.len() != expected_size {
        return Err("glyph raster data has an unexpected size".into());
    }
    let mut texture = 0;
    unsafe {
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
            GL_LUMINANCE as i32,
            glyph.width,
            glyph.height,
            0,
            GL_LUMINANCE,
            GL_UNSIGNED_BYTE,
            glyph.pixels.as_ptr().cast(),
        );
    }
    if texture == 0 {
        return Err("OpenGL ES could not create a glyph texture".into());
    }
    Ok(GlyphTexture {
        texture,
        width: glyph.width,
        height: glyph.height,
        left: glyph.left,
        top: glyph.top,
        advance_x: glyph.advance_x,
    })
}

unsafe fn upload_icon_texture(icon: &IconPixels) -> Result<IconTexture, String> {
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
    let mut texture = 0;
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
            GL_RGBA as i32,
            icon.width,
            icon.height,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            icon.pixels.as_ptr().cast(),
        );
    }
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
    Ok(IconTexture { texture })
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
        unsafe { glDeleteShader(shader) };
        return Err("could not compile rounded-rect shader".into());
    }
    Ok(shader)
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            if self.rounded_rect_program != 0 {
                eglMakeCurrent(self.display, self.surface, self.surface, self.context);
                glDeleteProgram(self.rounded_rect_program);
            }
            if self.text_program != 0 {
                eglMakeCurrent(self.display, self.surface, self.surface, self.context);
                glDeleteProgram(self.text_program);
            }
            if self.image_program != 0 {
                eglMakeCurrent(self.display, self.surface, self.surface, self.context);
                glDeleteProgram(self.image_program);
            }
            for glyph in self.glyphs.values() {
                if glyph.texture != 0 {
                    glDeleteTextures(1, &glyph.texture);
                }
            }
            for icon in self.icons.values().flatten() {
                if icon.texture != 0 {
                    glDeleteTextures(1, &icon.texture);
                }
            }
            if !self.surface.is_null() {
                eglDestroySurface(self.display, self.surface);
            }
            if !self.window.is_null() {
                wl_egl_window_destroy(self.window);
            }
            if !self.context.is_null() {
                eglDestroyContext(self.display, self.context);
            }
            if !self.display.is_null() {
                eglTerminate(self.display);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::icon_worker::IconRequest;

    fn bitmap() -> IconBitmapKey {
        IconBitmapKey {
            desktop_entry: "org.example.App.desktop".into(),
            icon_name: "example".into(),
            width: 48,
            height: 48,
        }
    }

    fn fallback() -> Text<'static> {
        Text::new(
            "?",
            FontFamily::SystemUi,
            (0.0, 0.0),
            12.0,
            Color::TRANSPARENT,
        )
    }

    #[test]
    fn scene_icons_keep_the_glyph_fallback_until_pixels_are_ready() {
        let bitmap = bitmap();
        let pending = RenderIcon {
            bitmap: Some(&bitmap),
            pixels: None,
            bounds: Rect::new(0.0, 0.0, 48.0, 48.0),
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

        assert!(!icon_is_ready(&pending));
        assert!(icon_is_ready(&ready));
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
}
