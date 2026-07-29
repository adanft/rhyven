//! EGL/OpenGL ES 2 renderer. It deliberately owns no Wayland state.
//!
//! The FFI calls in this module run on the single Wayland dispatch thread.
//! `Renderer` owns every EGL and `wl_egl_window` resource it creates, and its
//! destructor releases them before the associated `wl_surface` is destroyed.

use crate::platform::wayland::{wl_display, wl_surface};
use crate::ui::{Border, Color, RoundedRect};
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
        rounded_rect: RoundedRect,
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

        // The full-screen surface stays transparent; the shader writes only panel pixels.
        unsafe {
            glViewport(0, 0, width, height);
            glClearColor(0.0, 0.0, 0.0, 0.0);
            glClear(GL_COLOR_BUFFER_BIT);
            self.draw_rounded_rect(width, height, rounded_rect)?;
            if eglSwapBuffers(self.display, self.surface) == 0 {
                return Err("eglSwapBuffers failed".into());
            }
        }
        Ok(())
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
