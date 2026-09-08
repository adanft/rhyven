//! Optional paired scale objects. Input and layout always remain surface-local.
use super::*;
use crate::runtime::overlay::registry::Bound;

pub(super) struct Scaling {
    pub(super) viewporter: Bound<wp_viewporter>,
    pub(super) manager: Bound<wp_fractional_scale_manager_v1>,
    viewport: *mut wp_viewport,
    fractional: *mut wp_fractional_scale_v1,
    preferred: Option<u32>,
}

impl Default for Scaling {
    fn default() -> Self {
        Self {
            viewporter: Bound::absent(),
            manager: Bound::absent(),
            viewport: ptr::null_mut(),
            fractional: ptr::null_mut(),
            preferred: None,
        }
    }
}

impl Scaling {
    fn paired(&self) -> bool {
        !self.viewport.is_null() && !self.fractional.is_null()
    }

    fn scale(&self, integer: i32) -> SurfaceScale {
        match self.preferred.filter(|_| self.paired()) {
            Some(value) => SurfaceScale::Fractional(value),
            None => SurfaceScale::Integer(integer),
        }
    }

    /// # Safety
    /// The surface and both bound globals belong to this live connection; data outlives them.
    unsafe fn create(&mut self, surface: *mut wl_surface, data: *mut c_void) {
        let viewporter = self.viewporter.proxy();
        let manager = self.manager.proxy();
        self.create_with(
            || {
                // SAFETY: both globals are live and the caller supplies a new live surface.
                unsafe {
                    let viewport = viewporter_get_viewport(viewporter, surface);
                    let fractional =
                        fractional_scale_manager_get_fractional_scale(manager, surface);
                    let listening = !fractional.is_null()
                        && add_listener(fractional.cast(), &PREFERRED, data).is_ok();
                    (viewport, fractional, listening)
                }
            },
            |fractional, viewport| {
                // SAFETY: partially created owned objects are consumed before integer fallback.
                unsafe {
                    fractional_scale_destroy(fractional);
                    viewport_destroy(viewport);
                }
            },
        );
    }

    fn create_with(
        &mut self,
        create: impl FnOnce() -> (*mut wp_viewport, *mut wp_fractional_scale_v1, bool),
        retire: impl FnOnce(*mut wp_fractional_scale_v1, *mut wp_viewport),
    ) {
        if !self.viewporter.is_bound() || !self.manager.is_bound() || self.paired() {
            return;
        }
        let (viewport, fractional, listening) = create();
        if viewport.is_null() || fractional.is_null() || !listening {
            retire(fractional, viewport);
            return;
        }
        self.viewport = viewport;
        self.fractional = fractional;
        self.preferred = None;
    }

    fn destination(&self, surface: &LayerSurface) -> Option<(i32, i32)> {
        (self.paired()
            && matches!(surface.scale, SurfaceScale::Fractional(_))
            && surface.configured
            && surface.width > 0
            && surface.height > 0)
            .then_some((surface.width, surface.height))
    }

    fn take(&mut self) -> (*mut wp_fractional_scale_v1, *mut wp_viewport) {
        self.preferred = None;
        (
            std::mem::replace(&mut self.fractional, ptr::null_mut()),
            std::mem::replace(&mut self.viewport, ptr::null_mut()),
        )
    }

    fn remove(&mut self, name: u32, mut destroy_local: impl FnMut(*mut c_void)) -> Option<bool> {
        if !self.viewporter.is(name) && !self.manager.is(name) {
            return None;
        }
        let rebuild = self.paired();
        let (fractional, viewport) = self.take();
        for object in [fractional.cast::<c_void>(), viewport.cast()] {
            if !object.is_null() {
                destroy_local(object);
            }
        }
        let removed = if self.viewporter.is(name) {
            self.viewporter.release_raw()
        } else {
            self.manager.release_raw()
        };
        if !removed.is_null() {
            destroy_local(removed);
        }
        Some(rebuild)
    }

    /// # Safety
    /// Each non-null proxy is owned; local is required after global/connection loss.
    unsafe fn retire(&mut self, local: bool) {
        let (fractional, viewport) = self.take();
        // SAFETY: taken proxies cannot be reused or retired twice.
        unsafe {
            if local {
                proxy_destroy(fractional.cast());
                proxy_destroy(viewport.cast());
            } else {
                fractional_scale_destroy(fractional);
                viewport_destroy(viewport);
            }
        }
    }
}

impl State {
    pub(super) fn create_scaling(&mut self) {
        let data = self.data();
        // SAFETY: called once for a newly allocated live surface before its first commit.
        unsafe { self.scaling.create(self.surface.surface, data) };
    }

    pub(super) fn retire_scaling(&mut self, local: bool) {
        // SAFETY: this State owns all scale proxies; caller chooses live versus local teardown.
        unsafe { self.scaling.retire(local) };
    }

    pub(super) fn update_scale(&mut self) -> Result<(), &'static str> {
        let integer = self
            .outputs
            .iter()
            .find(|o| Some(o.name) == self.selected_output)
            .map_or(1, |o| o.scale);
        let scale = self.scaling.scale(integer);
        if self.surface.scale != scale {
            self.output_ready = false;
            self.surface.scale = scale;
            self.surface.pacing.mark_dirty();
            if let Some(dialog) = &mut self.dialog {
                dialog.layout = None;
            }
            self.sync_caret(Instant::now(), false);
        }
        if self.surface.configured && !usable_surface_size(&self.surface) {
            return Err("authentication buffer size budget exceeded");
        }
        Ok(())
    }

    pub(super) fn apply_scale(&mut self) -> Result<(), &'static str> {
        self.update_scale()?;
        if !self.surface.surface.is_null() {
            // SAFETY: live surface, positive integer buffer scale; viewport destination is logical.
            unsafe {
                surface_set_buffer_scale(self.surface.surface, self.surface.scale.buffer_scale());
                if let Some((width, height)) = self.scaling.destination(&self.surface) {
                    viewport_set_destination(self.scaling.viewport, width, height);
                }
            }
        }
        Ok(())
    }

    pub(super) fn scaling_removed(&mut self, name: u32) -> Result<(), String> {
        if !self.scaling.viewporter.is(name) && !self.scaling.manager.is(name) {
            return Ok(());
        }
        self.scaling_removed_with(
            name,
            |object| {
                // SAFETY: remove consumes owned proxies exactly once; global loss is local-only.
                unsafe { proxy_destroy(object) };
            },
            Self::open_surface,
        )?;
        if self.failure.is_none() && !self.local_teardown {
            self.apply_scale().map_err(str::to_owned)?;
        }
        Ok(())
    }

    fn scaling_removed_with(
        &mut self,
        name: u32,
        destroy: impl FnMut(*mut c_void),
        open: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(rebuild) = self.scaling.remove(name, destroy) else {
            return Ok(());
        };
        if self.failure.is_some() || self.local_teardown {
            return Ok(());
        }
        if rebuild {
            self.rebuild_scale_surface(open)?;
        }
        self.update_scale().map_err(str::to_owned)
    }

    fn rebuild_scale_surface(
        &mut self,
        open: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        // A locally retired viewport still has server-side destination state. Reusing that
        // wl_surface could retain stale geometry or raise viewport_exists on a future bind.
        // Replace only presentation; never retry authentication or carry typed input across it.
        let output = self.selected_output;
        self.repeat = None;
        if let Some(dialog) = &mut self.dialog {
            if let Some((_, response)) = &mut dialog.response {
                response.clear();
            }
            dialog.focused = false;
            dialog.focused_once = false;
            dialog.layout = None;
            dialog.hovered = None;
        }
        if let Some(xkb) = &mut self.xkb {
            xkb.reset_composition();
        }
        self.close_surface();
        if self
            .dialog
            .as_ref()
            .is_some_and(|d| !matches!(d.model.phase(), Phase::Cancelling))
        {
            open(self)?;
            // Reopening does not authorize carrying this request onto a different output.
            self.selected_output = output;
        }
        Ok(())
    }
}

static PREFERRED: FractionalScaleListener = FractionalScaleListener { preferred_scale };
unsafe extern "C" fn preferred_scale(
    data: *mut c_void,
    object: *mut wp_fractional_scale_v1,
    value: u32,
) {
    // SAFETY: the boxed State outlives the listener and this is its owner thread.
    let state = unsafe { &mut *data.cast::<State>() };
    if state.failure.is_some() || object.is_null() || object != state.scaling.fractional {
        return;
    }
    if !(120..=960).contains(&value) {
        state.fail("unsupported authentication fractional scale");
        return;
    }
    state.scaling.preferred = Some(value);
    if let Err(error) = state.apply_scale() {
        state.fail(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token<T>() -> *mut T {
        std::ptr::NonNull::<T>::dangling().as_ptr()
    }

    #[test]
    fn creation_is_paired_once_per_surface_and_failure_retires_partial_objects() {
        for failure in 0..4 {
            let mut scaling = Scaling::default();
            scaling.create_with(|| panic!("absent globals"), |_, _| panic!("no objects"));
            scaling.viewporter.bind(token(), 10);
            scaling.create_with(|| panic!("half the pair"), |_, _| panic!("no objects"));
            scaling.manager.bind(token(), 11);
            let mut retired = 0;
            scaling.create_with(
                || {
                    (
                        if failure == 1 {
                            ptr::null_mut()
                        } else {
                            token()
                        },
                        if failure == 2 {
                            ptr::null_mut()
                        } else {
                            token()
                        },
                        failure != 3,
                    )
                },
                |_, _| retired += 1,
            );
            assert_eq!(scaling.paired(), failure == 0);
            assert_eq!(retired, usize::from(failure != 0));
            if failure == 0 {
                scaling.create_with(
                    || panic!("duplicate per-surface creation"),
                    |_, _| panic!("duplicate retirement"),
                );
            }
            scaling.take();
            scaling.create_with(
                || (token(), token(), true),
                |_, _| panic!("fresh pair failed"),
            );
            assert!(scaling.paired());
            assert!(scaling.preferred.is_none());
            scaling.take();
        }
    }

    #[test]
    fn viewport_destination_tracks_logical_configures_not_physical_rounding() {
        let mut scaling = Scaling {
            viewport: token(),
            fractional: token(),
            ..Scaling::default()
        };
        let mut surface = LayerSurface {
            width: 641,
            height: 481,
            scale: SurfaceScale::Fractional(150),
            ..LayerSurface::default()
        };
        assert_eq!(
            scaling.destination(&surface),
            None,
            "no destination before configure"
        );
        surface.configured = true;
        assert_eq!(scaling.destination(&surface), Some((641, 481)));
        assert_eq!(surface.physical_size(), Some((802, 602)));
        surface.width = 801;
        surface.height = 601;
        assert_eq!(scaling.destination(&surface), Some((801, 601)));
        surface.scale = SurfaceScale::Integer(2);
        assert_eq!(scaling.destination(&surface), None);
        scaling.take();
    }

    #[test]
    fn both_extensions_and_a_valid_preference_are_required() {
        let mut s = State::new(Theme::DEFAULT, 1000);
        s.outputs.push(Output {
            name: 7,
            raw: token(),
            scale: 2,
        });
        s.selected_output = Some(7);
        s.surface.width = 641;
        s.surface.height = 481;
        s.surface.configured = true;
        for (viewport, fractional) in [(false, false), (true, false), (false, true), (true, true)] {
            s.scaling.viewport = if viewport { token() } else { ptr::null_mut() };
            s.scaling.fractional = if fractional { token() } else { ptr::null_mut() };
            s.scaling.preferred = Some(150);
            s.update_scale().unwrap();
            assert_eq!(
                s.surface.scale,
                if viewport && fractional {
                    SurfaceScale::Fractional(150)
                } else {
                    SurfaceScale::Integer(2)
                }
            );
        }
        assert_eq!(s.surface.physical_size(), Some((802, 602)));
        s.scaling.preferred = None;
        s.update_scale().unwrap();
        assert_eq!(s.surface.scale, SurfaceScale::Integer(2));
        s.scaling.take();
        s.outputs.clear();
    }

    #[test]
    fn preferred_events_reject_stale_objects_and_bound_buffers_without_scaling_input() {
        let mut s = State::new(Theme::DEFAULT, 1000);
        s.surface.width = 641;
        s.surface.height = 481;
        s.surface.configured = true;
        s.scaling.viewport = token();
        s.scaling.fractional = token();
        s.pointer_position = Some((31, 47));
        // SAFETY: surface is null, so callback effects are state-only. Extension tokens are
        // comparison-only and are removed before native cleanup.
        unsafe {
            preferred_scale(s.data(), ptr::null_mut(), 960);
        }
        let mut stale = 0_u8;
        unsafe {
            preferred_scale(s.data(), (&mut stale as *mut u8).cast(), 960);
        }
        assert_eq!(s.scaling.preferred, None);
        unsafe {
            preferred_scale(s.data(), s.scaling.fractional, 150);
        }
        assert_eq!(s.surface.physical_size(), Some((802, 602)));
        assert_eq!(s.pointer_position, Some((31, 47)));
        assert_eq!(s.surface.scale.buffer_scale(), 1);
        s.surface.width = 16384;
        assert_eq!(
            s.update_scale(),
            Err("authentication buffer size budget exceeded")
        );
        s.surface.width = 8192;
        s.surface.height = 8192;
        assert_eq!(
            s.update_scale(),
            Err("authentication buffer size budget exceeded")
        );
        // Remove tokens first: fail() may otherwise close a surface through native teardown.
        s.scaling.take();
        for value in [0, 119, 961, u32::MAX] {
            let mut state = State::new(Theme::DEFAULT, 1000);
            state.scaling.fractional = token();
            unsafe {
                preferred_scale(state.data(), state.scaling.fractional, value);
            }
            assert!(state.failure.is_some());
            state.scaling.take();
        }
    }

    #[test]
    fn either_global_loss_rebuilds_integer_presentation_and_clears_typed_input() {
        for name in [10, 11] {
            let mut s = State::new(Theme::DEFAULT, 1000);
            let fixture = crate::platform::polkit::test_agent();
            s.agent = Some(fixture.agent);
            let mut dialog = super::super::tests::dialog();
            let prompt = PromptId {
                session: dialog.model.session(),
                generation: 1,
            };
            dialog.model.prompt(
                prompt,
                crate::features::authentication::Text::new("Password:").unwrap(),
                false,
            );
            let mut response = Response::new(false).unwrap();
            response.insert("fixture");
            dialog.response = Some((prompt, response));
            dialog.focused = true;
            s.dialog = Some(dialog);
            s.outputs.push(Output {
                name: 7,
                raw: token(),
                scale: 2,
            });
            s.selected_output = Some(7);
            s.scaling.viewporter.bind(token(), 10);
            s.scaling.manager.bind(token(), 11);
            s.scaling.viewport = token();
            s.scaling.fractional = token();
            s.scaling.preferred = Some(150);
            s.surface.scale = SurfaceScale::Fractional(150);
            let mut retired = 0;
            let mut reopened = 0;
            s.scaling_removed_with(
                name,
                |_| retired += 1,
                |state| {
                    reopened += 1;
                    assert!(!state.scaling.paired());
                    assert!(!state.surface.configured);
                    state.surface.width = 640;
                    state.surface.height = 480;
                    state.surface.configured = true;
                    state.timing = RequestTiming::open(Instant::now());
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!((retired, reopened), (3, 1));
            assert_eq!(s.surface.scale, SurfaceScale::Integer(2));
            let dialog = s.dialog.as_ref().unwrap();
            assert!(!dialog.focused && !dialog.focused_once);
            assert_eq!(dialog.response.as_ref().unwrap().1.characters(), 0);
            assert!(matches!(dialog.model.phase(), Phase::Prompt { .. }));
            assert!(fixture.commands.try_recv().is_err());
            assert!(
                !s.agent
                    .as_ref()
                    .unwrap()
                    .cancelled_for_test(prompt.session.request)
            );
            s.scaling_removed_with(
                name,
                |_| panic!("duplicate destruction"),
                |_| panic!("duplicate rebuild"),
            )
            .unwrap();
            s.scaling.viewporter.release_raw();
            s.scaling.manager.release_raw();
            s.outputs.clear();
        }
    }

    #[test]
    fn optional_loss_cannot_restart_fatal_or_cancelling_presentation() {
        for fatal in [false, true] {
            let mut s = State::new(Theme::DEFAULT, 1000);
            s.dialog = Some(super::super::tests::dialog());
            s.cancel_at(Instant::now());
            let deadline = s.timing.deadline();
            s.failure = fatal.then_some("connection lost");
            s.local_teardown = fatal;
            s.scaling.viewporter.bind(token(), 10);
            s.scaling.manager.bind(token(), 11);
            s.scaling.viewport = token();
            s.scaling.fractional = token();
            s.scaling_removed_with(10, |_| {}, |_| panic!("terminal presentation reopened"))
                .unwrap();
            assert_eq!(s.timing.deadline(), deadline);
            assert_eq!(s.dialog.as_ref().unwrap().model.phase(), &Phase::Cancelling);
            s.scaling.manager.release_raw();
        }
    }
}
