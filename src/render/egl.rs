//! One initialized EGL display and shared ES 2 context per Wayland session; renderers borrow
//! them with owner-thread leases and own only their surface and `wl_egl_window`.
use super::*;
use std::cell::{Cell, RefCell};

const EGL_MIN_SWAP_INTERVAL: i32 = 0x303B;
const EGL_MAX_SWAP_INTERVAL: i32 = 0x303C;

#[derive(Clone, Copy)]
struct Config {
    raw: EglConfig,
    minimum: i32,
    maximum: i32,
}

fn swap_interval(minimum: i32, maximum: i32) -> Result<i32, String> {
    if minimum < 0 || maximum < minimum {
        return Err("EGL config reports invalid swap interval bounds".into());
    }
    Ok(0_i32.clamp(minimum, maximum))
}

/// Narrow native lifecycle seam. Rendering remains concrete GLES; no application state enters it.
trait Lifecycle {
    fn initialize(&self, native: *mut wl_display) -> Result<EglDisplay, String>;
    fn configure(&self, display: EglDisplay) -> Result<Config, String>;
    fn create_context(&self, display: EglDisplay, config: EglConfig) -> EglContext;
    fn unbind(&self, display: EglDisplay) -> bool;
    fn destroy_surface(&self, display: EglDisplay, surface: EglSurface) -> bool;
    fn destroy_context(&self, display: EglDisplay, context: EglContext) -> bool;
    fn terminate(&self, display: EglDisplay) -> bool;
    fn release_thread(&self) -> bool;
}

struct Native;
impl Lifecycle for Native {
    fn initialize(&self, native: *mut wl_display) -> Result<EglDisplay, String> {
        // SAFETY: acquire's caller guarantees a connected, exclusively owned native display.
        let display = unsafe { eglGetDisplay(native.cast()) };
        if display.is_null() {
            return Err("eglGetDisplay failed".into());
        }
        let (mut major, mut minor) = (0, 0);
        // SAFETY: display came from EGL and both version outputs are writable.
        if unsafe { eglInitialize(display, &mut major, &mut minor) } == 0 {
            return Err("eglInitialize failed".into());
        }
        Ok(display)
    }

    fn configure(&self, display: EglDisplay) -> Result<Config, String> {
        // SAFETY: display is initialized and all calls occur on its owner thread.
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
        let mut raw = ptr::null_mut();
        let mut count = 0;
        // SAFETY: terminated attribute list and writable single-config outputs.
        if unsafe { eglChooseConfig(display, attributes.as_ptr(), &mut raw, 1, &mut count) } == 0
            || count != 1
            || raw.is_null()
        {
            return Err("no EGL config with alpha and OpenGL ES 2 support".into());
        }
        let (mut minimum, mut maximum) = (0, 0);
        // SAFETY: selected config belongs to display and attributes are core EGL 1.1 constants.
        if unsafe { eglGetConfigAttrib(display, raw, EGL_MIN_SWAP_INTERVAL, &mut minimum) } == 0
            || unsafe { eglGetConfigAttrib(display, raw, EGL_MAX_SWAP_INTERVAL, &mut maximum) } == 0
        {
            return Err("unable to query EGL swap interval bounds".into());
        }
        swap_interval(minimum, maximum)?;
        Ok(Config {
            raw,
            minimum,
            maximum,
        })
    }

    fn create_context(&self, display: EglDisplay, config: EglConfig) -> EglContext {
        let attributes = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
        // SAFETY: live initialized display/config, no sharing, terminated attributes.
        unsafe { eglCreateContext(display, config, ptr::null_mut(), attributes.as_ptr()) }
    }
    fn unbind(&self, display: EglDisplay) -> bool {
        // SAFETY: null handles release this thread's current binding on the live display.
        unsafe { eglMakeCurrent(display, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) != 0 }
    }
    fn destroy_surface(&self, display: EglDisplay, surface: EglSurface) -> bool {
        // SAFETY: caller has released the thread binding and owns this surface.
        unsafe { eglDestroySurface(display, surface) != 0 }
    }
    fn destroy_context(&self, display: EglDisplay, context: EglContext) -> bool {
        // SAFETY: caller has released the thread binding and owns this context.
        unsafe { eglDestroyContext(display, context) != 0 }
    }
    fn terminate(&self, display: EglDisplay) -> bool {
        // SAFETY: session owner has no remaining renderer leases or current bindings.
        unsafe { eglTerminate(display) != 0 }
    }
    fn release_thread(&self) -> bool {
        // SAFETY: EGL permits release at any time on the calling thread (EGL >= 1.2, ES2 >=1.3).
        unsafe { eglReleaseThread() != 0 }
    }
}

/// Kept by the runtime even with zero surfaces (hotplug, hidden panels, startup probes).
/// Rc intentionally makes the owner and its renderers !Send/!Sync.
pub(crate) struct EglSession {
    api: Rc<dyn Lifecycle>,
    display: Option<Rc<Display>>,
    ui_font_family: Option<String>,
}

impl Default for EglSession {
    fn default() -> Self {
        Self {
            api: Rc::new(Native),
            display: None,
            ui_font_family: None,
        }
    }
}

impl EglSession {
    /// # Safety
    /// One owner per live native connection, which stays connected until shutdown. All EGL use
    /// on this thread belongs to that owner; no independent EGL users may share its thread.
    pub(super) unsafe fn acquire(
        &mut self,
        native: *mut wl_display,
    ) -> Result<Rc<Display>, String> {
        if native.is_null() {
            return Err("EGL requires a live Wayland connection".into());
        }
        if self.display.is_none() {
            let raw = match self.api.initialize(native) {
                Ok(raw) => raw,
                Err(error) => {
                    // Failed initialization creates no owned children, but may allocate TLS.
                    if !self.api.release_thread() {
                        teardown_failed("eglReleaseThread failed after initialization failure");
                    }
                    return Err(error);
                }
            };
            let mut shared = SharedResources::default();
            shared.set_ui_font_family(self.ui_font_family.clone());
            self.display = Some(Rc::new(Display {
                raw,
                native,
                api: Rc::clone(&self.api),
                config: Cell::new(None),
                context: Cell::new(ptr::null_mut()),
                shared: RefCell::new(shared),
                closed: Cell::new(false),
            }));
        }
        let display = self.display.as_ref().ok_or("EGL owner unavailable")?;
        if display.native != native {
            return Err("EGL owner belongs to another Wayland connection".into());
        }
        if display.config.get().is_none() {
            // The owner already holds the initialized display, even if configuration fails.
            let config = self.api.configure(display.raw)?;
            let interval = swap_interval(config.minimum, config.maximum)?;
            crate::platform::log::line(
                crate::platform::log::Level::State,
                "render.egl",
                &format!(
                    "swap interval bounds={}..={} requested={interval}; zero is not a nonblocking guarantee{}",
                    config.minimum,
                    config.maximum,
                    if interval > 0 {
                        "; zero unavailable, preserving the driver's minimum interval (swap may block)"
                    } else {
                        ""
                    }
                ),
            );
            display.config.set(Some(config));
        }
        if display.context.get().is_null() {
            // One context serves every surface in this session, avoiding duplicated driver
            // threads, shaders, font rasterizers, and GPU textures across outputs and panels.
            let context = self.api.create_context(display.raw, display.config());
            if context.is_null() {
                return Err("eglCreateContext(OpenGL ES 2) failed".into());
            }
            display.context.set(context);
        }
        Ok(Rc::clone(display))
    }

    /// Updates the session's preferred UI font family (`None` restores Rhyven's default stack) and
    /// retires cached text textures so the next frame renders in the new font.
    pub(crate) fn set_ui_font_family(&mut self, family: Option<String>) {
        if self.ui_font_family == family {
            return;
        }
        self.ui_font_family = family.clone();
        if let Some(display) = &self.display {
            display.shared().borrow_mut().set_ui_font_family(family);
        }
    }

    /// Marks the session's shared icon texture cache for clearing on the next current bind,
    /// even while zero surface renderers are mapped.
    pub(crate) fn invalidate_icon_cache(&self) {
        if let Some(display) = &self.display {
            display.shared().borrow_mut().icon_cache_invalidated = true;
        }
    }

    /// Whether a live GPU texture for `(source, width, height)` is currently pinned in the
    /// session's shared image cache.
    pub(crate) fn has_cached_image(&self, source: &Path, width: u32, height: u32) -> bool {
        let Some(display) = &self.display else {
            return false;
        };
        let key = ImageTextureKey {
            source: source.to_path_buf(),
            width,
            height,
        };
        display.shared().borrow().images.contains_live(&key)
    }

    /// Seeds a fake-backed EGL session with one live image cache entry so resident wallpaper
    /// lifecycle tests can exercise GPU-cached paths without touching a real GPU.
    #[cfg(test)]
    pub(crate) fn test_session_with_cached_image(source: &Path, width: u32, height: u32) -> Self {
        let (mut session, _) = tests::fixture();
        // SAFETY: tests::fixture uses an inert fake Lifecycle backend.
        let display = unsafe { session.acquire(tests::handle()) }.expect("fake EGL acquire");
        let key = ImageTextureKey {
            source: source.to_path_buf(),
            width,
            height,
        };
        let mut pins = HashSet::new();
        display
            .shared()
            .borrow_mut()
            .images
            .pin_or_insert(&mut pins, key, || {
                Some(ImageTexture {
                    texture: 1,
                    width: i32::try_from(width).unwrap_or(1),
                    height: i32::try_from(height).unwrap_or(1),
                })
            });
        session
    }

    /// Clears all entries in a test session's shared image cache, simulating every output
    /// unplugging and evicting its GPU textures.
    #[cfg(test)]
    pub(crate) fn clear_test_cached_images(&self) {
        if let Some(display) = &self.display {
            display.shared().borrow_mut().images.clear();
        }
    }

    fn close(&mut self) -> Result<(), String> {
        if self
            .display
            .as_ref()
            .is_some_and(|display| Rc::strong_count(display) != 1)
        {
            return Err("cannot terminate EGL while renderers still own the display".into());
        }
        if let Some(display) = self.display.take() {
            display.close()?;
        }
        Ok(())
    }

    /// Called after all renderers drop and before disconnecting Wayland. A failed native cleanup
    /// cannot safely fall through to destroying the native connection: contain this process only.
    pub(crate) fn shutdown(&mut self) {
        if let Err(error) = self.close() {
            teardown_failed(&error);
        }
    }
}

impl Drop for EglSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(super) struct Display {
    pub(super) raw: EglDisplay,
    native: *mut wl_display,
    api: Rc<dyn Lifecycle>,
    config: Cell<Option<Config>>,
    context: Cell<EglContext>,
    shared: RefCell<SharedResources>,
    closed: Cell<bool>,
}

impl Display {
    pub(super) fn config(&self) -> EglConfig {
        self.config.get().map_or(ptr::null_mut(), |c| c.raw)
    }
    pub(super) fn interval(&self) -> i32 {
        self.config.get().map_or(0, |c| c.minimum)
    }
    pub(super) fn context(&self) -> EglContext {
        self.context.get()
    }
    pub(super) fn shared(&self) -> &RefCell<SharedResources> {
        &self.shared
    }

    fn unbind(&self) -> Result<(), String> {
        if self.api.unbind(self.raw) {
            return Ok(());
        }
        crate::platform::log::line(
            crate::platform::log::Level::Error,
            "render.teardown",
            "eglMakeCurrent(unbind) failed; attempting eglReleaseThread before native destruction",
        );
        if self.api.release_thread() {
            Ok(())
        } else {
            Err("EGL unbind and eglReleaseThread failed; native ownership is unknown".into())
        }
    }

    pub(super) fn destroy_surface(&self, surface: EglSurface) -> Result<(), String> {
        if surface.is_null() {
            return Ok(());
        }
        self.unbind()?;
        if !self.api.destroy_surface(self.raw, surface) {
            return Err("eglDestroySurface failed; native window must remain alive".into());
        }
        Ok(())
    }

    fn close(&self) -> Result<(), String> {
        if self.closed.replace(true) {
            return Ok(());
        }
        crate::platform::log::line(
            crate::platform::log::Level::Debug,
            "render.egl",
            "session shutdown: unbind, destroy context, terminate, release thread before Wayland disconnect",
        );
        // Drop CPU-side caches and the font rasterizer before destroying the shared context;
        // GL programs and textures owned by this context are reclaimed by eglDestroyContext.
        self.shared.borrow_mut().reset_cpu_state();
        self.unbind()?;
        let context = self.context.replace(ptr::null_mut());
        if !context.is_null() && !self.api.destroy_context(self.raw, context) {
            return Err("eglDestroyContext failed".into());
        }
        let terminated = self.api.terminate(self.raw);
        // Release per-thread state even when terminate reports a failure. Do not query EGL errors
        // after a successful release: that would allocate the thread state again.
        let released = self.api.release_thread();
        if !terminated || !released {
            return Err(format!(
                "EGL session cleanup failed: terminate={terminated} release_thread={released}"
            ));
        }
        Ok(())
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            teardown_failed(&error);
        }
    }
}

pub(super) fn teardown_failed(error: &str) -> ! {
    crate::platform::log::line(crate::platform::log::Level::Error, "render.teardown", error);
    crate::platform::shutdown::exit_failed_teardown()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Call {
        Initialize,
        Configure,
        Create,
        Unbind,
        Surface,
        Context,
        Terminate,
        Release,
    }

    #[derive(Default)]
    pub(super) struct Fake {
        calls: RefCell<Vec<Call>>,
        fail: RefCell<Vec<Call>>,
        next_context: Cell<usize>,
    }
    impl Fake {
        fn call(&self, call: Call) -> bool {
            self.calls.borrow_mut().push(call);
            !self.fail.borrow().contains(&call)
        }
        fn count(&self, call: Call) -> usize {
            self.calls
                .borrow()
                .iter()
                .filter(|&&seen| seen == call)
                .count()
        }
    }
    pub(super) fn handle<T>() -> *mut T {
        std::ptr::NonNull::dangling().as_ptr()
    }
    impl Lifecycle for Fake {
        fn initialize(&self, _: *mut wl_display) -> Result<EglDisplay, String> {
            self.call(Call::Initialize)
                .then(handle)
                .ok_or("injected initialize".into())
        }
        fn configure(&self, _: EglDisplay) -> Result<Config, String> {
            self.call(Call::Configure)
                .then(|| Config {
                    raw: handle(),
                    minimum: 0,
                    maximum: 1,
                })
                .ok_or("injected config/API/query".into())
        }
        fn create_context(&self, _: EglDisplay, _: EglConfig) -> EglContext {
            if self.call(Call::Create) {
                let id = self.next_context.get() + 1;
                self.next_context.set(id);
                id as EglContext
            } else {
                ptr::null_mut()
            }
        }
        fn unbind(&self, _: EglDisplay) -> bool {
            self.call(Call::Unbind)
        }
        fn destroy_surface(&self, _: EglDisplay, _: EglSurface) -> bool {
            self.call(Call::Surface)
        }
        fn destroy_context(&self, _: EglDisplay, _: EglContext) -> bool {
            self.call(Call::Context)
        }
        fn terminate(&self, _: EglDisplay) -> bool {
            self.call(Call::Terminate)
        }
        fn release_thread(&self) -> bool {
            self.call(Call::Release)
        }
    }
    pub(super) fn fixture() -> (EglSession, Rc<Fake>) {
        let api = Rc::new(Fake::default());
        (
            EglSession {
                api: api.clone(),
                display: None,
                ui_font_family: None,
            },
            api,
        )
    }

    #[test]
    fn renderer_churn_never_terminates_a_shared_display() {
        let (mut session, api) = fixture();
        // SAFETY: the injected API uses inert handles; no native EGL or Wayland calls occur.
        let a = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        let b = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        assert_eq!(a.context, b.context);
        assert!(
            session.close().is_err(),
            "live children prohibit native disconnect"
        );
        drop(a);
        assert_eq!(api.count(Call::Terminate), 0);
        assert!(session.close().is_err());
        drop(b);
        // Auth startup probe, panels closing, hotplug: zero renderers must not close the session.
        for _ in 0..100 {
            drop(unsafe { Renderer::new(&mut session, handle()) }.unwrap());
        }
        assert_eq!(api.count(Call::Initialize), 1);
        assert_eq!(api.count(Call::Configure), 1);
        assert_eq!(api.count(Call::Create), 1);
        assert_eq!(api.count(Call::Context), 0);
        assert_eq!(api.count(Call::Terminate), 0);
        session.close().unwrap();
        assert!(api.calls.borrow().ends_with(&[
            Call::Unbind,
            Call::Context,
            Call::Terminate,
            Call::Release
        ]));
        session.close().unwrap();
        drop(session);
        assert_eq!(api.count(Call::Context), 1);
        assert_eq!(api.count(Call::Terminate), 1);
        assert_eq!(api.count(Call::Release), 1);
    }

    #[test]
    fn partial_startup_owns_initialization_even_without_a_renderer() {
        for failure in [Call::Initialize, Call::Configure, Call::Create] {
            let (mut session, api) = fixture();
            api.fail.borrow_mut().push(failure);
            // SAFETY: this is an inert injected API, not a native pointer.
            assert!(unsafe { Renderer::new(&mut session, handle()) }.is_err());
            session.close().unwrap();
            assert_eq!(api.count(Call::Context), 0);
            assert_eq!(
                api.count(Call::Terminate),
                usize::from(failure != Call::Initialize)
            );
            assert_eq!(api.count(Call::Release), 1);
        }
    }

    #[test]
    fn context_failure_recovers_on_retry_and_siblings_reuse_the_live_context() {
        let (mut session, api) = fixture();
        api.fail.borrow_mut().push(Call::Create);
        // SAFETY: the fixture backend never dereferences handles.
        assert!(unsafe { Renderer::new(&mut session, handle()) }.is_err());
        assert_eq!(api.count(Call::Terminate), 0);
        api.fail.borrow_mut().clear();
        let a = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        // Once the session context exists, creating another surface renderer does not call
        // eglCreateContext again even if context creation would fail.
        api.fail.borrow_mut().push(Call::Create);
        let b = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        assert_eq!(a.context, b.context);
        drop(a);
        drop(b);
        api.fail.borrow_mut().clear();
        session.close().unwrap();
        assert_eq!(api.count(Call::Initialize), 1);
        assert_eq!(api.count(Call::Configure), 1);
        assert_eq!(api.count(Call::Create), 2);
        assert_eq!(api.count(Call::Context), 1);
    }

    #[test]
    fn configuration_retry_reuses_initialization_and_null_native_is_refused() {
        let (mut session, api) = fixture();
        // SAFETY: null is explicitly refused before invoking the injected API.
        assert!(unsafe { session.acquire(ptr::null_mut()) }.is_err());
        assert_eq!(api.count(Call::Initialize), 0);
        api.fail.borrow_mut().push(Call::Configure);
        // SAFETY: fake lifecycle never dereferences the handle.
        assert!(unsafe { session.acquire(handle()) }.is_err());
        assert_eq!(api.count(Call::Terminate), 0);
        api.fail.borrow_mut().clear();
        drop(unsafe { Renderer::new(&mut session, handle()) }.unwrap());
        assert_eq!(api.count(Call::Initialize), 1);
        assert_eq!(api.count(Call::Configure), 2);
        assert_eq!(api.count(Call::Create), 1);
        session.close().unwrap();
    }

    #[test]
    fn native_surface_and_context_are_retired_before_session_termination() {
        let (mut session, api) = fixture();
        // SAFETY: both EGL handles are inert and all lifetime operations are injected.
        let mut renderer = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        renderer.surface = handle();
        // No pending GPU cleanup or wl_egl_window exists, so Renderer::drop invokes only the
        // surface lifetime seam and keeps the shared session context alive until close().
        drop(renderer);
        session.close().unwrap();
        assert_eq!(
            *api.calls.borrow(),
            [
                Call::Initialize,
                Call::Configure,
                Call::Create,
                Call::Unbind,
                Call::Surface,
                Call::Unbind,
                Call::Context,
                Call::Terminate,
                Call::Release
            ]
        );
    }

    #[test]
    fn failed_unbind_uses_release_thread_before_destroying_surface_or_context() {
        let (mut session, api) = fixture();
        // SAFETY: fake lifecycle and handles.
        let mut renderer = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        renderer.surface = handle();
        api.fail.borrow_mut().push(Call::Unbind);
        drop(renderer);
        assert!(
            api.calls
                .borrow()
                .ends_with(&[Call::Unbind, Call::Release, Call::Surface])
        );
        assert_eq!(api.count(Call::Context), 0);
        session.close().unwrap();
        assert!(api.calls.borrow().ends_with(&[
            Call::Unbind,
            Call::Release,
            Call::Context,
            Call::Terminate,
            Call::Release
        ]));
    }

    #[test]
    fn unknown_binding_or_failed_child_destruction_stops_native_cleanup() {
        for failures in [vec![Call::Unbind, Call::Release], vec![Call::Surface]] {
            let (mut session, api) = fixture();
            // SAFETY: fake lifecycle and handles.
            let display = unsafe { session.acquire(handle()) }.unwrap();
            *api.fail.borrow_mut() = failures.clone();
            assert!(display.destroy_surface(handle()).is_err());
            assert_eq!(api.count(Call::Context), 0);
            assert_eq!(api.count(Call::Terminate), 0);
            if failures.contains(&Call::Unbind) {
                assert_eq!(api.count(Call::Surface), 0);
            }
            api.fail.borrow_mut().clear();
            drop(display);
            session.close().unwrap();
        }
        for failures in [vec![Call::Unbind, Call::Release], vec![Call::Context]] {
            let (mut session, api) = fixture();
            // SAFETY: fake lifecycle and handles.
            drop(unsafe { session.acquire(handle()) }.unwrap());
            *api.fail.borrow_mut() = failures.clone();
            assert!(session.close().is_err());
            assert_eq!(api.count(Call::Terminate), 0);
            if failures.contains(&Call::Unbind) {
                assert_eq!(api.count(Call::Context), 0);
            }
            api.fail.borrow_mut().clear();
            drop(session);
        }
    }

    #[test]
    fn session_reports_termination_and_thread_release_failures_without_retrying() {
        for failure in [Call::Terminate, Call::Release] {
            let (mut session, api) = fixture();
            // SAFETY: fake lifecycle and handles.
            drop(unsafe { session.acquire(handle()) }.unwrap());
            api.fail.borrow_mut().push(failure);
            assert!(session.close().is_err());
            assert_eq!(api.count(Call::Context), 1);
            assert_eq!(api.count(Call::Terminate), 1);
            assert_eq!(api.count(Call::Release), 1);
            drop(session);
            assert_eq!(api.count(Call::Terminate), 1);
        }
    }

    #[test]
    fn connection_identity_cannot_be_reused_before_owner_shutdown() {
        let (mut session, _) = fixture();
        // SAFETY: fake backend never dereferences either distinct handle.
        drop(unsafe { session.acquire(handle()) }.unwrap());
        assert!(unsafe { session.acquire(2_usize as *mut wl_display) }.is_err());
        session.close().unwrap();
        drop(unsafe { session.acquire(2_usize as *mut wl_display) }.unwrap());
        session.close().unwrap();
    }

    #[test]
    fn unrecoverable_native_teardown_is_contained_in_the_process() {
        for mode in [
            "surface_unbind",
            "surface",
            "context_unbind",
            "context",
            "terminate",
            "release",
        ] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "render::egl::tests::failed_teardown_fixture",
                    "--nocapture",
                ])
                .env("RHYVEN_EGL_TEARDOWN_FIXTURE", mode);
            let status = crate::platform::process::status_until(
                command,
                std::time::Instant::now() + std::time::Duration::from_secs(5),
            )
            .unwrap()
            .unwrap();
            assert_eq!(status.code(), Some(70), "{mode}");
        }
    }

    #[test]
    fn failed_teardown_fixture() {
        let Ok(mode) = std::env::var("RHYVEN_EGL_TEARDOWN_FIXTURE") else {
            return;
        };
        let (mut session, api) = fixture();
        // SAFETY: the child uses only the fake lifetime API, never the actual GPU/session.
        let mut renderer = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        match mode.as_str() {
            "surface_unbind" => {
                renderer.surface = handle();
                *api.fail.borrow_mut() = vec![Call::Unbind, Call::Release];
                drop(renderer);
            }
            "surface" => {
                renderer.surface = handle();
                api.fail.borrow_mut().push(Call::Surface);
                drop(renderer);
            }
            "context_unbind" => {
                drop(renderer);
                *api.fail.borrow_mut() = vec![Call::Unbind, Call::Release];
                session.shutdown();
            }
            "context" => {
                drop(renderer);
                api.fail.borrow_mut().push(Call::Context);
                session.shutdown();
            }
            "terminate" => {
                drop(renderer);
                api.fail.borrow_mut().push(Call::Terminate);
                session.shutdown();
            }
            "release" => {
                drop(renderer);
                api.fail.borrow_mut().push(Call::Release);
                session.shutdown();
            }
            _ => panic!("unknown fixture mode"),
        }
        panic!("fatal EGL cleanup returned to native teardown");
    }

    #[test]
    fn icon_cache_invalidation_is_shared_across_sibling_renderers() {
        let (mut session, _) = fixture();
        // SAFETY: fake lifecycle and handles.
        let a = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        let b = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        assert!(!a.owner.shared().borrow().icon_cache_invalidated);
        assert!(!b.owner.shared().borrow().icon_cache_invalidated);
        session.invalidate_icon_cache();
        assert!(a.owner.shared().borrow().icon_cache_invalidated);
        assert!(b.owner.shared().borrow().icon_cache_invalidated);
        drop(a);
        drop(b);
        session.close().unwrap();
    }

    #[test]
    fn session_icon_cache_invalidation_persists_with_zero_live_renderers() {
        let (mut session, _) = fixture();
        // Safe no-op before any EGL display is initialized.
        session.invalidate_icon_cache();
        // SAFETY: fake lifecycle and handles.
        let first = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        assert!(!first.owner.shared().borrow().icon_cache_invalidated);
        drop(first);
        // With zero live renderers (e.g. hidden overlay), session invalidation still marks cache.
        session.invalidate_icon_cache();
        let remapped = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        assert!(remapped.owner.shared().borrow().icon_cache_invalidated);
        drop(remapped);
        session.close().unwrap();
    }

    #[test]
    fn ui_font_family_propagates_before_and_after_acquire_and_retires_text_cache() {
        let (mut session, _) = fixture();
        session.set_ui_font_family(Some("Inter".into()));
        // SAFETY: fake lifecycle and handles.
        let renderer = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        assert_eq!(
            renderer.owner.shared().borrow().ui_font_family.as_deref(),
            Some("Inter")
        );
        session.set_ui_font_family(Some("Noto Sans".into()));
        assert_eq!(
            renderer.owner.shared().borrow().ui_font_family.as_deref(),
            Some("Noto Sans")
        );
        drop(renderer);
        session.close().unwrap();
    }

    #[test]
    fn transient_render_with_nonpositive_dimensions_still_retires_shared_text_keys() {
        let (mut session, _) = fixture();
        // SAFETY: fake lifecycle and handles; non-positive size returns before native EGL/GL.
        let mut renderer = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        let text = Text {
            content: "echoed auth input",
            baseline: (0.0, 0.0),
            style: TextStyle::new(FontStack::UI, 14.0, Color::TRANSPARENT),
            constraint: None,
            tints: &[],
        };
        renderer.owner.shared().borrow_mut().text_runs.insert(
            TextRunKey::new(text, 14).unwrap(),
            TextRunTexture {
                texture: 19,
                width: 8,
                height: 8,
                offset_x: 0,
                offset_y: 0,
                native_color: false,
            },
        );
        let empty = RenderScene {
            shapes: &[],
            text: &[],
            icon_glyphs: &[],
            confined_text: &[],
            icons: &[],
            images: &[],
            overlays: &[],
            overlay_icons: &[],
            editor_clip: None,
            underlays: &[],
            clipped_text: &[],
            scissored_text: &[],
            editor_overlays: &[],
        };
        unsafe { renderer.render_transient(ptr::null_mut(), 0, 100, empty) }.unwrap();
        {
            let shared = renderer.owner.shared().borrow();
            assert!(shared.text_runs.is_empty());
            assert_eq!(shared.retired_textures, [19]);
        }
        drop(renderer);
        session.close().unwrap();
    }

    #[test]
    fn multiple_renderers_share_one_session_context_until_session_close() {
        let (mut session, api) = fixture();
        // SAFETY: the injected API uses inert handles; no native EGL or Wayland calls occur.
        let mut a = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        let mut b = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        assert_eq!(a.context, b.context);
        a.surface = handle();
        b.surface = handle();
        drop(a);
        assert_eq!(api.count(Call::Create), 1);
        assert_eq!(api.count(Call::Surface), 1);
        assert_eq!(api.count(Call::Context), 0);
        drop(b);
        assert_eq!(api.count(Call::Surface), 2);
        assert_eq!(api.count(Call::Context), 0);
        for _ in 0..100 {
            drop(unsafe { Renderer::new(&mut session, handle()) }.unwrap());
        }
        assert_eq!(api.count(Call::Initialize), 1);
        assert_eq!(api.count(Call::Configure), 1);
        assert_eq!(api.count(Call::Create), 1);
        assert_eq!(api.count(Call::Context), 0);
        session.close().unwrap();
        assert!(api.calls.borrow().ends_with(&[
            Call::Unbind,
            Call::Context,
            Call::Terminate,
            Call::Release
        ]));
        assert_eq!(api.count(Call::Context), 1);
        assert_eq!(api.count(Call::Terminate), 1);
        assert_eq!(api.count(Call::Release), 1);
    }

    #[test]
    fn effective_interval_respects_driver_bounds_and_rejects_invalid_reports() {
        for maximum in 0..=4 {
            assert_eq!(swap_interval(0, maximum).unwrap(), 0);
        }
        assert_eq!(swap_interval(1, 4).unwrap(), 1);
        assert_eq!(swap_interval(2, 2).unwrap(), 2);
        assert!(swap_interval(-1, 1).is_err());
        assert!(swap_interval(2, 1).is_err());
    }
}
