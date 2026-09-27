//! One initialized EGL display per Wayland session; renderers borrow it with owner-thread leases.
use super::*;
use std::cell::Cell;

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
}

impl Default for EglSession {
    fn default() -> Self {
        Self {
            api: Rc::new(Native),
            display: None,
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
            self.display = Some(Rc::new(Display {
                raw,
                native,
                api: Rc::clone(&self.api),
                config: Cell::new(None),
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
        Ok(Rc::clone(display))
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
    closed: Cell<bool>,
}

impl Display {
    pub(super) fn config(&self) -> EglConfig {
        self.config.get().map_or(ptr::null_mut(), |c| c.raw)
    }
    pub(super) fn interval(&self) -> i32 {
        self.config.get().map_or(0, |c| c.minimum)
    }
    pub(super) fn create_context(&self) -> EglContext {
        self.api.create_context(self.raw, self.config())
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

    pub(super) fn destroy_target(
        &self,
        surface: EglSurface,
        context: EglContext,
    ) -> Result<(), String> {
        self.unbind()?;
        if !surface.is_null() && !self.api.destroy_surface(self.raw, surface) {
            return Err("eglDestroySurface failed; native window must remain alive".into());
        }
        if !context.is_null() && !self.api.destroy_context(self.raw, context) {
            return Err("eglDestroyContext failed".into());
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
            "session shutdown: unbind, terminate, release thread before Wayland disconnect",
        );
        self.unbind()?;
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
    struct Fake {
        calls: RefCell<Vec<Call>>,
        fail: RefCell<Vec<Call>>,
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
    fn handle<T>() -> *mut T {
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
                handle()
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
    fn fixture() -> (EglSession, Rc<Fake>) {
        let api = Rc::new(Fake::default());
        (
            EglSession {
                api: api.clone(),
                display: None,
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
        assert_eq!(api.count(Call::Create), 102);
        assert_eq!(api.count(Call::Context), 102);
        assert_eq!(api.count(Call::Terminate), 0);
        session.close().unwrap();
        assert!(
            api.calls
                .borrow()
                .ends_with(&[Call::Unbind, Call::Terminate, Call::Release])
        );
        session.close().unwrap();
        drop(session);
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
    fn context_failure_leaves_other_surfaces_and_owner_intact() {
        let (mut session, api) = fixture();
        // SAFETY: the fixture backend never dereferences handles.
        let a = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        api.fail.borrow_mut().push(Call::Create);
        assert!(unsafe { Renderer::new(&mut session, handle()) }.is_err());
        assert_eq!(api.count(Call::Terminate), 0);
        api.fail.borrow_mut().clear();
        // SAFETY: same injected API and still-live owner after the failed sibling allocation.
        let b = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        drop(a);
        drop(b);
        session.close().unwrap();
        assert_eq!(api.count(Call::Context), 2);
        assert_eq!(api.count(Call::Initialize), 1);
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
        session.close().unwrap();
    }

    #[test]
    fn native_surface_and_context_are_retired_before_session_termination() {
        let (mut session, api) = fixture();
        // SAFETY: both EGL handles are inert and all lifetime operations are injected.
        let mut renderer = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        renderer.surface = handle();
        // No GL names or wl_egl_window exist, so Renderer::drop invokes only the lifetime seam.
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
                Call::Context,
                Call::Unbind,
                Call::Terminate,
                Call::Release
            ]
        );
    }

    #[test]
    fn failed_unbind_uses_release_thread_before_destroying_children() {
        let (mut session, api) = fixture();
        // SAFETY: fake lifecycle and handles.
        let mut renderer = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        renderer.surface = handle();
        api.fail.borrow_mut().push(Call::Unbind);
        drop(renderer);
        assert!(api.calls.borrow().ends_with(&[
            Call::Unbind,
            Call::Release,
            Call::Surface,
            Call::Context
        ]));
        api.fail.borrow_mut().clear();
        session.close().unwrap();
    }

    #[test]
    fn unknown_binding_or_failed_child_destruction_stops_native_cleanup() {
        for failures in [
            vec![Call::Unbind, Call::Release],
            vec![Call::Surface],
            vec![Call::Context],
        ] {
            let (mut session, api) = fixture();
            // SAFETY: fake lifecycle and handles.
            let display = unsafe { session.acquire(handle()) }.unwrap();
            *api.fail.borrow_mut() = failures.clone();
            assert!(display.destroy_target(handle(), handle()).is_err());
            assert_eq!(api.count(Call::Terminate), 0);
            if failures.contains(&Call::Unbind) {
                assert_eq!(api.count(Call::Surface), 0);
            }
            if failures.contains(&Call::Surface) {
                assert_eq!(api.count(Call::Context), 0);
            }
            api.fail.borrow_mut().clear();
            drop(display);
            session.close().unwrap();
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
        for mode in ["unbind", "terminate", "release"] {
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
        let renderer = unsafe { Renderer::new(&mut session, handle()) }.unwrap();
        match mode.as_str() {
            "unbind" => {
                *api.fail.borrow_mut() = vec![Call::Unbind, Call::Release];
                drop(renderer);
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
