//! What the session's one surface is to the compositor: a panel over the output, or a window.
//!
//! Everything else a session does — input, clipboard, scaling, pacing, icons, drawing — is the same
//! for both, so this is the whole difference: which global has to exist, which protocol object gives
//! the surface its role, and how a configure is acknowledged. A surface has exactly one role for its
//! lifetime, which is why this is chosen when the session is built and never changed.

use super::registry::Bound;
use crate::platform::wayland::*;
use std::ffi::{CStr, CString, c_void};
use std::ptr;

const LAYER_SHELL_VERSION: u32 = 4;
/// The layer above every window, where a panel that was just asked for belongs.
const LAYER_OVERLAY: u32 = 3;

/// What an ordinary window tells the compositor about itself.
#[derive(Debug)]
pub(crate) struct WindowSpec {
    /// In the interface's language: this is what a task list shows.
    pub(crate) title: CString,
    /// What window rules and the desktop file match on.
    pub(crate) app_id: &'static CStr,
    /// Used only where the compositor leaves the size to the client.
    pub(crate) size: (i32, i32),
    pub(crate) min_size: (i32, i32),
}

/// The listeners whose callbacks belong to the session, handed over when the role is assigned.
pub(super) struct RoleListeners {
    pub(super) layer: LayerListener,
    pub(super) window_surface: XdgSurfaceListener,
    pub(super) window: XdgToplevelListener,
}

pub(super) enum SurfaceRole {
    Panel {
        shell: Bound<zwlr_layer_shell_v1>,
        version: u32,
        surface: *mut zwlr_layer_surface_v1,
    },
    Window {
        spec: WindowSpec,
        shell: Bound<xdg_wm_base>,
        surface: *mut xdg_surface,
        toplevel: *mut xdg_toplevel,
        /// The size the last toplevel configure asked for, held until the surface configure that
        /// completes it. Zero on an axis leaves that axis to this client.
        requested: (i32, i32),
    },
}

impl SurfaceRole {
    pub(super) const fn panel() -> Self {
        Self::Panel {
            shell: Bound::absent(),
            version: 0,
            surface: ptr::null_mut(),
        }
    }

    pub(super) const fn window(spec: WindowSpec) -> Self {
        Self::Window {
            spec,
            shell: Bound::absent(),
            surface: ptr::null_mut(),
            toplevel: ptr::null_mut(),
            requested: (0, 0),
        }
    }

    /// The protocol this role cannot exist without, named the way an error should name it.
    pub(super) const fn protocol(&self) -> &'static str {
        match self {
            Self::Panel { .. } => "wlr-layer-shell",
            Self::Window { .. } => "xdg-shell",
        }
    }

    pub(super) fn is_available(&self) -> bool {
        match self {
            Self::Panel { shell, .. } => shell.is_bound(),
            Self::Window { shell, .. } => shell.is_bound(),
        }
    }

    /// Whether the registry name just removed is the global this role came from.
    pub(super) fn is(&self, name: u32) -> bool {
        match self {
            Self::Panel { shell, .. } => shell.is(name),
            Self::Window { shell, .. } => shell.is(name),
        }
    }

    /// Binds `interface` if it is the one this role needs, and says whether it was.
    ///
    /// # Safety
    /// `registry` must be live and `name` a global it announced under `interface` at `version`.
    pub(super) unsafe fn bind(
        &mut self,
        registry: *mut wl_registry,
        name: u32,
        interface: &[u8],
        version: u32,
    ) -> Result<bool, String> {
        match self {
            Self::Panel {
                shell,
                version: bound_version,
                ..
            } if interface == b"zwlr_layer_shell_v1" && !shell.is_bound() => {
                *bound_version = version.min(LAYER_SHELL_VERSION);
                // SAFETY: the caller vouches for the registry and the announced name.
                let proxy = unsafe {
                    registry_bind(
                        registry,
                        name,
                        c"zwlr_layer_shell_v1".as_ptr(),
                        *bound_version,
                        &raw const ZWLR_LAYER_SHELL_V1_INTERFACE,
                    )
                };
                shell.bind(proxy.cast(), name);
                Ok(true)
            }
            Self::Window { shell, .. } if interface == b"xdg_wm_base" && !shell.is_bound() => {
                // SAFETY: as above. The listener is static and reads no session state.
                unsafe {
                    shell.bind(xdg_wm_base_bind(registry, name), name);
                    if shell.is_bound() {
                        add_listener(shell.proxy().cast(), &WM_BASE_LISTENER, ptr::null_mut())?;
                    }
                }
                Ok(true)
            }
            Self::Panel { .. } | Self::Window { .. } => Ok(false),
        }
    }

    /// Gives `surface` this role. The caller commits it, which is what asks for the first configure.
    ///
    /// # Safety
    /// `surface` must be live and roleless, and `listeners` and `data` must outlive the role.
    pub(super) unsafe fn assign(
        &mut self,
        target: *mut wl_surface,
        listeners: &RoleListeners,
        data: *mut c_void,
    ) -> Result<(), String> {
        match self {
            Self::Panel {
                shell,
                version,
                surface,
            } => {
                // SAFETY: both proxies are live; the new object is checked before it is used.
                unsafe {
                    *surface = layer_shell_get_surface(
                        shell.proxy(),
                        target,
                        ptr::null_mut(),
                        LAYER_OVERLAY,
                        *version,
                    );
                    if surface.is_null() {
                        return Err("unable to create the layer-shell surface".into());
                    }
                    layer_set_size(*surface, 0, 0);
                    layer_set_anchor(
                        *surface,
                        ANCHOR_TOP | ANCHOR_BOTTOM | ANCHOR_LEFT | ANCHOR_RIGHT,
                    );
                    layer_set_exclusive_zone(*surface, -1);
                    layer_set_keyboard_interactivity(*surface, KEYBOARD_EXCLUSIVE);
                    add_listener(surface.cast(), &listeners.layer, data)
                }
            }
            Self::Window {
                spec,
                shell,
                surface,
                toplevel,
                ..
            } => {
                // SAFETY: as above, and each object is created from the one just checked.
                unsafe {
                    *surface = xdg_wm_base_get_xdg_surface(shell.proxy(), target);
                    if surface.is_null() {
                        return Err("unable to create the window surface".into());
                    }
                    add_listener(surface.cast(), &listeners.window_surface, data)?;
                    *toplevel = xdg_surface_get_toplevel(*surface);
                    if toplevel.is_null() {
                        return Err("unable to create the window".into());
                    }
                    add_listener(toplevel.cast(), &listeners.window, data)?;
                    xdg_toplevel_set_title(*toplevel, &spec.title);
                    xdg_toplevel_set_app_id(*toplevel, spec.app_id);
                    xdg_toplevel_set_min_size(*toplevel, spec.min_size.0, spec.min_size.1);
                }
                Ok(())
            }
        }
    }

    /// Notes the size a toplevel configure asked for. It is not in force until the surface
    /// configure that follows it.
    pub(super) fn request_size(&mut self, width: i32, height: i32) {
        if let Self::Window { requested, .. } = self {
            *requested = (width, height);
        }
    }

    /// The size a completed window configure means, given the size the window has now.
    pub(super) fn window_size(&self, current: (i32, i32)) -> (i32, i32) {
        let Self::Window {
            spec, requested, ..
        } = self
        else {
            return current;
        };
        let axis = |requested: i32, current: i32, preferred: i32| {
            [requested, current, preferred]
                .into_iter()
                .find(|size| *size > 0)
                .unwrap_or(1)
        };
        (
            axis(requested.0, current.0, spec.size.0),
            axis(requested.1, current.1, spec.size.1),
        )
    }

    /// # Safety
    /// The role must be assigned, and `serial` must be one of its configures.
    pub(super) unsafe fn acknowledge(&self, serial: u32) {
        // SAFETY: the caller vouches for the live role object.
        unsafe {
            match self {
                Self::Panel { surface, .. } => layer_ack_configure(*surface, serial),
                Self::Window { surface, .. } => xdg_surface_ack_configure(*surface, serial),
            }
        }
    }

    /// Frees the role objects, innermost first. Local only: the connection is about to close.
    ///
    /// # Safety
    /// Nothing else may refer to them afterwards.
    pub(super) unsafe fn destroy_surface(&mut self) {
        // SAFETY: each pointer is null or a live proxy owned here, and is forgotten in one step.
        unsafe {
            match self {
                Self::Panel { surface, .. } => {
                    proxy_destroy(std::mem::replace(surface, ptr::null_mut()).cast());
                }
                Self::Window {
                    surface, toplevel, ..
                } => {
                    proxy_destroy(std::mem::replace(toplevel, ptr::null_mut()).cast());
                    proxy_destroy(std::mem::replace(surface, ptr::null_mut()).cast());
                }
            }
        }
    }

    /// Gives up the global itself, once no surface of its own is left.
    ///
    /// # Safety
    /// [`Self::destroy_surface`] must have run first.
    pub(super) unsafe fn release(&mut self) {
        let proxy = match self {
            Self::Panel { shell, .. } => shell.release_raw(),
            Self::Window { shell, .. } => shell.release_raw(),
        };
        // SAFETY: the proxy is null or was owned by this role alone.
        unsafe { proxy_destroy(proxy) };
    }
}

static WM_BASE_LISTENER: XdgWmBaseListener = XdgWmBaseListener { ping: wm_base_ping };

/// Needs nothing from the session: the answer to a ping is the ping's own serial.
unsafe extern "C" fn wm_base_ping(_: *mut c_void, base: *mut xdg_wm_base, serial: u32) {
    // SAFETY: libwayland calls this with the live proxy the event arrived on.
    unsafe { xdg_wm_base_pong(base, serial) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> WindowSpec {
        WindowSpec {
            title: c"Example".into(),
            app_id: c"example",
            size: (900, 600),
            min_size: (300, 200),
        }
    }

    #[test]
    fn a_window_takes_the_compositors_size_and_chooses_only_where_it_is_left_to() {
        let mut role = SurfaceRole::window(spec());
        assert_eq!(role.window_size((0, 0)), (900, 600), "nobody has said yet");

        role.request_size(1280, 0);
        assert_eq!(role.window_size((0, 0)), (1280, 600), "one axis was left");

        role.request_size(640, 480);
        assert_eq!(role.window_size((1280, 600)), (640, 480));

        // Leaving a tiled layout is a configure with no size: the window keeps the one it has.
        role.request_size(0, 0);
        assert_eq!(role.window_size((640, 480)), (640, 480));
    }

    #[test]
    fn each_role_names_the_protocol_it_needs_and_takes_no_other() {
        // SAFETY: neither name matches the role, so the null registry is never touched.
        unsafe {
            let mut panel = SurfaceRole::panel();
            assert_eq!(panel.bind(ptr::null_mut(), 1, b"xdg_wm_base", 7), Ok(false));
            assert_eq!(panel.protocol(), "wlr-layer-shell");
            let mut window = SurfaceRole::window(spec());
            assert_eq!(
                window.bind(ptr::null_mut(), 1, b"zwlr_layer_shell_v1", 4),
                Ok(false)
            );
            assert_eq!(window.protocol(), "xdg-shell");
            assert!(!panel.is_available() && !window.is_available());
        }
    }
}
