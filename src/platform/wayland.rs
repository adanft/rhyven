//! Minimal, generated-code-free bindings for the Wayland objects used by Rhyven.
//! Protocol opcodes come from wayland.xml, wlr-layer-shell-unstable-v1.xml,
//! fractional-scale-v1.xml, viewporter.xml, and cursor-shape-v1.xml.

use std::ffi::{CStr, c_char, c_void};
use std::ptr;

#[repr(C)]
pub struct wl_display {
    _private: [u8; 0],
}
#[repr(C)]
struct wl_event_queue {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_proxy {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_registry {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_compositor {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_surface {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_region {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_seat {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_pointer {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_keyboard {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_output {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_callback {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_data_device_manager {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_data_device {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_data_source {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_data_offer {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_viewporter {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_viewport {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_fractional_scale_manager_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_fractional_scale_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_cursor_shape_manager_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_cursor_shape_device_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct hyprland_focus_grab_manager_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct hyprland_focus_grab_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct zwlr_layer_shell_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct zwlr_layer_surface_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ext_session_lock_manager_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ext_session_lock_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ext_session_lock_surface_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct xdg_wm_base {
    _private: [u8; 0],
}
#[repr(C)]
pub struct xdg_surface {
    _private: [u8; 0],
}
#[repr(C)]
pub struct xdg_toplevel {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ext_idle_notifier_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ext_idle_notification_v1 {
    _private: [u8; 0],
}

#[repr(C)]
pub union wl_argument {
    pub i: i32,
    pub u: u32,
    pub f: i32,
    pub s: *const c_char,
    pub o: *mut c_void,
    pub n: u32,
    pub a: *mut c_void,
    pub h: i32,
}
#[repr(C)]
pub struct wl_message {
    pub name: *const c_char,
    pub signature: *const c_char,
    pub types: *const *const wl_interface,
}
// These structs describe immutable C protocol metadata. Wayland never mutates them.
unsafe impl Sync for wl_message {}
#[repr(C)]
pub struct wl_interface {
    pub name: *const c_char,
    pub version: i32,
    pub method_count: i32,
    pub methods: *const wl_message,
    pub event_count: i32,
    pub events: *const wl_message,
}
// See the safety note on `wl_message` above.
unsafe impl Sync for wl_interface {}

#[link(name = "wayland-client")]
unsafe extern "C" {
    pub fn wl_display_connect(name: *const c_char) -> *mut wl_display;
    #[cfg(test)]
    fn wl_display_connect_to_fd(fd: i32) -> *mut wl_display;
    pub fn wl_display_disconnect(display: *mut wl_display);
    pub fn wl_display_dispatch_pending(display: *mut wl_display) -> i32;
    fn wl_display_dispatch_queue_pending(
        display: *mut wl_display,
        queue: *mut wl_event_queue,
    ) -> i32;
    pub fn wl_display_prepare_read(display: *mut wl_display) -> i32;
    fn wl_display_prepare_read_queue(display: *mut wl_display, queue: *mut wl_event_queue) -> i32;
    pub fn wl_display_cancel_read(display: *mut wl_display);
    pub fn wl_display_read_events(display: *mut wl_display) -> i32;
    pub fn wl_display_flush(display: *mut wl_display) -> i32;
    pub fn wl_display_get_fd(display: *mut wl_display) -> i32;
    pub fn wl_display_roundtrip(display: *mut wl_display) -> i32;
    fn wl_display_create_queue(display: *mut wl_display) -> *mut wl_event_queue;
    fn wl_event_queue_destroy(queue: *mut wl_event_queue);
    pub fn wl_proxy_add_listener(
        proxy: *mut wl_proxy,
        implementation: *mut *const c_void,
        data: *mut c_void,
    ) -> i32;
    /// Frees a local proxy without sending a request. This is the only safe
    /// operation left for a proxy whose registry global was removed.
    pub fn wl_proxy_destroy(proxy: *mut wl_proxy);
    /// The version a proxy was bound at, which is the version its children inherit.
    pub fn wl_proxy_get_version(proxy: *mut wl_proxy) -> u32;
    fn wl_proxy_set_queue(proxy: *mut wl_proxy, queue: *mut wl_event_queue);
    pub fn wl_proxy_marshal_array_flags(
        proxy: *mut wl_proxy,
        opcode: u32,
        interface: *const wl_interface,
        version: u32,
        flags: u32,
        args: *mut wl_argument,
    ) -> *mut wl_proxy;
    pub static wl_registry_interface: wl_interface;
    pub static wl_compositor_interface: wl_interface;
    pub static wl_surface_interface: wl_interface;
    pub static wl_region_interface: wl_interface;
    pub static wl_seat_interface: wl_interface;
    pub static wl_pointer_interface: wl_interface;
    pub static wl_keyboard_interface: wl_interface;
    pub static wl_output_interface: wl_interface;
    pub static wl_callback_interface: wl_interface;
    pub static wl_data_device_manager_interface: wl_interface;
    pub static wl_data_device_interface: wl_interface;
    pub static wl_data_source_interface: wl_interface;
    #[cfg(test)]
    static wl_data_offer_interface: wl_interface;
}

/// An isolated dispatch queue for a bounded protocol transaction.
///
/// Events read from the display for every other proxy remain pending on their own queues, so a
/// caller can wait for one callback without running unrelated application callbacks reentrantly.
pub(crate) struct EventQueue {
    display: *mut wl_display,
    queue: *mut wl_event_queue,
}

impl EventQueue {
    /// # Safety
    /// `display` must remain live until this queue is dropped.
    pub(crate) unsafe fn new(display: *mut wl_display) -> Option<Self> {
        let queue = unsafe { wl_display_create_queue(display) };
        (!queue.is_null()).then_some(Self { display, queue })
    }

    /// # Safety
    /// `proxy` must be live, owned by this client, and destroyed before this queue is dropped.
    pub(crate) unsafe fn assign(&self, proxy: *mut wl_proxy) {
        unsafe { wl_proxy_set_queue(proxy, self.queue) };
    }

    /// # Safety
    /// No other thread may dispatch this queue concurrently.
    pub(crate) unsafe fn dispatch_pending(&self) -> i32 {
        unsafe { wl_display_dispatch_queue_pending(self.display, self.queue) }
    }

    /// # Safety
    /// The caller must finish a successful preparation with `wl_display_read_events` or
    /// `wl_display_cancel_read` on this queue's display.
    pub(crate) unsafe fn prepare_read(&self) -> i32 {
        unsafe { wl_display_prepare_read_queue(self.display, self.queue) }
    }
}

impl Drop for EventQueue {
    fn drop(&mut self) {
        // SAFETY: construction owns the queue and its assigned proxies have been destroyed first.
        unsafe { wl_event_queue_destroy(self.queue) };
    }
}

/// C-layout `const struct wl_interface *types[N]` backing [`wl_message::types`].
///
/// `libwayland-client` indexes `message->types[i]` for every argument slot when marshaling,
/// demarshaling, or printing under `WAYLAND_DEBUG=1`. Leaving `types` null crashes inside
/// `wl_closure_print` on any request or event with arguments.
#[repr(transparent)]
struct InterfaceTypes<const N: usize>([*const wl_interface; N]);

// SAFETY: `InterfaceTypes` holds immutable static pointers to C `wl_interface` descriptors
// that Wayland never mutates.
unsafe impl<const N: usize> Sync for InterfaceTypes<N> {}

impl<const N: usize> InterfaceTypes<N> {
    const fn as_ptr(&self) -> *const *const wl_interface {
        self.0.as_ptr()
    }
}

/// Shared null-entry table for messages carrying only primitive arguments (at most four),
/// matching what `wayland-scanner` emits for requests and events without object arguments.
static PRIMITIVE_TYPES: InterfaceTypes<4> = InterfaceTypes([ptr::null(); 4]);

const fn signature_arg_count(signature: &[u8]) -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < signature.len() {
        match signature[index] {
            b'i' | b'u' | b'f' | b's' | b'o' | b'n' | b'a' | b'h' => count += 1,
            b'?' | b'0'..=b'9' | 0 => {}
            _ => panic!("invalid Wayland signature character"),
        }
        index += 1;
    }
    count
}

const fn signature_has_object(signature: &[u8]) -> bool {
    let mut index = 0;
    while index < signature.len() {
        if matches!(signature[index], b'o' | b'n') {
            return true;
        }
        index += 1;
    }
    false
}

const fn message<const N: usize>(
    name: &'static [u8],
    signature: &'static [u8],
    types: &'static InterfaceTypes<N>,
) -> wl_message {
    assert!(
        N >= signature_arg_count(signature),
        "wl_message types table is shorter than its signature"
    );
    wl_message {
        name: name.as_ptr().cast(),
        signature: signature.as_ptr().cast(),
        types: types.as_ptr(),
    }
}

const fn primitive_message(name: &'static [u8], signature: &'static [u8]) -> wl_message {
    assert!(
        !signature_has_object(signature),
        "messages with object or new_id arguments must supply an explicit InterfaceTypes table"
    );
    message(name, signature, &PRIMITIVE_TYPES)
}

static LAYER_SHELL_GET_LAYER_SURFACE_TYPES: InterfaceTypes<5> = InterfaceTypes([
    &raw const ZWLR_LAYER_SURFACE_V1_INTERFACE,
    &raw const wl_surface_interface,
    &raw const wl_output_interface,
    ptr::null(),
    ptr::null(),
]);
// `zwlr_layer_surface_v1.get_popup` takes an `xdg_popup` object; Rhyven does not bind xdg-shell
// and never calls this request, so a null slot in a non-null table is valid in libwayland.
static LAYER_SURFACE_GET_POPUP_TYPES: InterfaceTypes<1> = InterfaceTypes([ptr::null()]);
static LAYER_SHELL_METHODS: [wl_message; 2] = [
    message(
        b"get_layer_surface\0",
        b"no?ous\0",
        &LAYER_SHELL_GET_LAYER_SURFACE_TYPES,
    ),
    primitive_message(b"destroy\0", b"\0"),
];
static LAYER_SURFACE_METHODS: [wl_message; 9] = [
    primitive_message(b"set_size\0", b"uu\0"),
    primitive_message(b"set_anchor\0", b"u\0"),
    primitive_message(b"set_exclusive_zone\0", b"i\0"),
    primitive_message(b"set_margin\0", b"iiii\0"),
    primitive_message(b"set_keyboard_interactivity\0", b"u\0"),
    message(b"get_popup\0", b"o\0", &LAYER_SURFACE_GET_POPUP_TYPES),
    primitive_message(b"ack_configure\0", b"u\0"),
    primitive_message(b"destroy\0", b"\0"),
    primitive_message(b"set_layer\0", b"u\0"),
];
static LAYER_SURFACE_EVENTS: [wl_message; 2] = [
    primitive_message(b"configure\0", b"uuu\0"),
    primitive_message(b"closed\0", b"\0"),
];
pub static ZWLR_LAYER_SHELL_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwlr_layer_shell_v1".as_ptr(),
    version: 4,
    method_count: 2,
    methods: LAYER_SHELL_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
pub static ZWLR_LAYER_SURFACE_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwlr_layer_surface_v1".as_ptr(),
    version: 4,
    method_count: 9,
    methods: LAYER_SURFACE_METHODS.as_ptr(),
    event_count: 2,
    events: LAYER_SURFACE_EVENTS.as_ptr(),
};
static FOCUS_GRAB_CREATE_TYPES: InterfaceTypes<1> =
    InterfaceTypes([&raw const HYPRLAND_FOCUS_GRAB_V1_INTERFACE]);
static FOCUS_GRAB_SURFACE_TYPES: InterfaceTypes<1> =
    InterfaceTypes([&raw const wl_surface_interface]);
static FOCUS_GRAB_MANAGER_METHODS: [wl_message; 2] = [
    message(b"create_grab\0", b"n\0", &FOCUS_GRAB_CREATE_TYPES),
    primitive_message(b"destroy\0", b"\0"),
];
static FOCUS_GRAB_METHODS: [wl_message; 4] = [
    message(b"add_surface\0", b"o\0", &FOCUS_GRAB_SURFACE_TYPES),
    message(b"remove_surface\0", b"o\0", &FOCUS_GRAB_SURFACE_TYPES),
    primitive_message(b"commit\0", b"\0"),
    primitive_message(b"destroy\0", b"\0"),
];
static FOCUS_GRAB_EVENTS: [wl_message; 1] = [primitive_message(b"cleared\0", b"\0")];
pub static HYPRLAND_FOCUS_GRAB_MANAGER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"hyprland_focus_grab_manager_v1".as_ptr(),
    version: 1,
    method_count: 2,
    methods: FOCUS_GRAB_MANAGER_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
pub static HYPRLAND_FOCUS_GRAB_V1_INTERFACE: wl_interface = wl_interface {
    name: c"hyprland_focus_grab_v1".as_ptr(),
    version: 1,
    method_count: 4,
    methods: FOCUS_GRAB_METHODS.as_ptr(),
    event_count: 1,
    events: FOCUS_GRAB_EVENTS.as_ptr(),
};

/// Restricts input focus to a whitelist of surfaces. Clicks inside them behave normally; a click
/// anywhere else is consumed and the grab reports `cleared`.
///
/// # Safety
/// `manager` must be a live focus-grab manager owned by this client.
pub unsafe fn focus_grab_create(
    manager: *mut hyprland_focus_grab_manager_v1,
) -> *mut hyprland_focus_grab_v1 {
    unsafe {
        marshal(
            manager.cast(),
            0,
            &raw const HYPRLAND_FOCUS_GRAB_V1_INTERFACE,
            1,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
/// # Safety
/// Both proxies must be live and owned by this client.
pub unsafe fn focus_grab_add_surface(grab: *mut hyprland_focus_grab_v1, surface: *mut wl_surface) {
    unsafe {
        marshal(
            grab.cast(),
            0,
            ptr::null(),
            1,
            &mut [wl_argument { o: surface.cast() }],
        );
    }
}
/// The whitelist only takes effect once committed.
///
/// # Safety
/// `grab` must be a live focus grab owned by this client.
pub unsafe fn focus_grab_commit(grab: *mut hyprland_focus_grab_v1) {
    unsafe { marshal(grab.cast(), 2, ptr::null(), 1, &mut []) };
}
/// # Safety
/// `grab` must be null or a live focus grab owned by this client.
pub unsafe fn focus_grab_destroy(grab: *mut hyprland_focus_grab_v1) {
    if !grab.is_null() {
        // SAFETY: opcode 3 is `destroy` in the focus-grab interface.
        unsafe { marshal_destroy(grab.cast(), 3, 1) };
    }
}

#[repr(C)]
pub struct FocusGrabListener {
    pub cleared: unsafe extern "C" fn(*mut c_void, *mut hyprland_focus_grab_v1),
}

static WP_VIEWPORTER_GET_VIEWPORT_TYPES: InterfaceTypes<2> = InterfaceTypes([
    &raw const WP_VIEWPORT_INTERFACE,
    &raw const wl_surface_interface,
]);
static WP_VIEWPORTER_METHODS: [wl_message; 2] = [
    primitive_message(b"destroy\0", b"\0"),
    message(
        b"get_viewport\0",
        b"no\0",
        &WP_VIEWPORTER_GET_VIEWPORT_TYPES,
    ),
];
static WP_VIEWPORT_METHODS: [wl_message; 3] = [
    primitive_message(b"destroy\0", b"\0"),
    primitive_message(b"set_source\0", b"ffff\0"),
    primitive_message(b"set_destination\0", b"ii\0"),
];
pub static WP_VIEWPORTER_INTERFACE: wl_interface = wl_interface {
    name: c"wp_viewporter".as_ptr(),
    version: 1,
    method_count: 2,
    methods: WP_VIEWPORTER_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
pub static WP_VIEWPORT_INTERFACE: wl_interface = wl_interface {
    name: c"wp_viewport".as_ptr(),
    version: 1,
    method_count: 3,
    methods: WP_VIEWPORT_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
static WP_FRACTIONAL_SCALE_GET_TYPES: InterfaceTypes<2> = InterfaceTypes([
    &raw const WP_FRACTIONAL_SCALE_V1_INTERFACE,
    &raw const wl_surface_interface,
]);
static WP_FRACTIONAL_SCALE_MANAGER_V1_METHODS: [wl_message; 2] = [
    primitive_message(b"destroy\0", b"\0"),
    message(
        b"get_fractional_scale\0",
        b"no\0",
        &WP_FRACTIONAL_SCALE_GET_TYPES,
    ),
];
static WP_FRACTIONAL_SCALE_V1_METHODS: [wl_message; 1] = [primitive_message(b"destroy\0", b"\0")];
static WP_FRACTIONAL_SCALE_V1_EVENTS: [wl_message; 1] =
    [primitive_message(b"preferred_scale\0", b"u\0")];
pub static WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"wp_fractional_scale_manager_v1".as_ptr(),
    version: 1,
    method_count: 2,
    methods: WP_FRACTIONAL_SCALE_MANAGER_V1_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
pub static WP_FRACTIONAL_SCALE_V1_INTERFACE: wl_interface = wl_interface {
    name: c"wp_fractional_scale_v1".as_ptr(),
    version: 1,
    method_count: 1,
    methods: WP_FRACTIONAL_SCALE_V1_METHODS.as_ptr(),
    event_count: 1,
    events: WP_FRACTIONAL_SCALE_V1_EVENTS.as_ptr(),
};
static WP_CURSOR_SHAPE_GET_POINTER_TYPES: InterfaceTypes<2> = InterfaceTypes([
    &raw const WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE,
    &raw const wl_pointer_interface,
]);
static WP_CURSOR_SHAPE_MANAGER_V1_METHODS: [wl_message; 2] = [
    primitive_message(b"destroy\0", b"\0"),
    message(
        b"get_pointer\0",
        b"no\0",
        &WP_CURSOR_SHAPE_GET_POINTER_TYPES,
    ),
];
static WP_CURSOR_SHAPE_DEVICE_V1_METHODS: [wl_message; 2] = [
    primitive_message(b"destroy\0", b"\0"),
    primitive_message(b"set_shape\0", b"uu\0"),
];
pub static WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"wp_cursor_shape_manager_v1".as_ptr(),
    version: 1,
    method_count: 2,
    methods: WP_CURSOR_SHAPE_MANAGER_V1_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
pub static WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE: wl_interface = wl_interface {
    name: c"wp_cursor_shape_device_v1".as_ptr(),
    version: 1,
    method_count: 2,
    methods: WP_CURSOR_SHAPE_DEVICE_V1_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};

// ext-session-lock-v1, the one protocol under which a client may hold the whole session.
//
// The compositor blanks every output before it answers `locked`, keeps the session locked if
// this client dies, and routes input to lock surfaces alone. That is what makes a locker safe to
// write as an ordinary client: the protocol does the guarding, the client only has to keep its
// side of the handshake. The opcodes below are positional in the upstream XML, a copy of which
// is vendored under `protocols/` and read back by a test at the bottom of this file, so a
// hand-copied number cannot drift from it and the check cannot be skipped by a missing file.
// The wrappers send the named opcodes below, and the same test indexes the tables by them.
const SESSION_LOCK_MANAGER_DESTROY_OPCODE: u32 = 0;
const SESSION_LOCK_MANAGER_LOCK_OPCODE: u32 = 1;
const SESSION_LOCK_DESTROY_OPCODE: u32 = 0;
const SESSION_LOCK_GET_LOCK_SURFACE_OPCODE: u32 = 1;
const SESSION_LOCK_UNLOCK_AND_DESTROY_OPCODE: u32 = 2;
const SESSION_LOCK_SURFACE_DESTROY_OPCODE: u32 = 0;
const SESSION_LOCK_SURFACE_ACK_CONFIGURE_OPCODE: u32 = 1;
static EXT_SESSION_LOCK_LOCK_TYPES: InterfaceTypes<1> =
    InterfaceTypes([&raw const EXT_SESSION_LOCK_V1_INTERFACE]);
static EXT_SESSION_LOCK_GET_SURFACE_TYPES: InterfaceTypes<3> = InterfaceTypes([
    &raw const EXT_SESSION_LOCK_SURFACE_V1_INTERFACE,
    &raw const wl_surface_interface,
    &raw const wl_output_interface,
]);
static EXT_SESSION_LOCK_MANAGER_V1_METHODS: [wl_message; 2] = [
    primitive_message(b"destroy\0", b"\0"),
    message(b"lock\0", b"n\0", &EXT_SESSION_LOCK_LOCK_TYPES),
];
static EXT_SESSION_LOCK_V1_METHODS: [wl_message; 3] = [
    primitive_message(b"destroy\0", b"\0"),
    message(
        b"get_lock_surface\0",
        b"noo\0",
        &EXT_SESSION_LOCK_GET_SURFACE_TYPES,
    ),
    primitive_message(b"unlock_and_destroy\0", b"\0"),
];
static EXT_SESSION_LOCK_V1_EVENTS: [wl_message; 2] = [
    primitive_message(b"locked\0", b"\0"),
    primitive_message(b"finished\0", b"\0"),
];
static EXT_SESSION_LOCK_SURFACE_V1_METHODS: [wl_message; 2] = [
    primitive_message(b"destroy\0", b"\0"),
    primitive_message(b"ack_configure\0", b"u\0"),
];
static EXT_SESSION_LOCK_SURFACE_V1_EVENTS: [wl_message; 1] =
    [primitive_message(b"configure\0", b"uuu\0")];
pub static EXT_SESSION_LOCK_MANAGER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"ext_session_lock_manager_v1".as_ptr(),
    version: 1,
    method_count: 2,
    methods: EXT_SESSION_LOCK_MANAGER_V1_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
pub static EXT_SESSION_LOCK_V1_INTERFACE: wl_interface = wl_interface {
    name: c"ext_session_lock_v1".as_ptr(),
    version: 1,
    method_count: 3,
    methods: EXT_SESSION_LOCK_V1_METHODS.as_ptr(),
    event_count: 2,
    events: EXT_SESSION_LOCK_V1_EVENTS.as_ptr(),
};
pub static EXT_SESSION_LOCK_SURFACE_V1_INTERFACE: wl_interface = wl_interface {
    name: c"ext_session_lock_surface_v1".as_ptr(),
    version: 1,
    method_count: 2,
    methods: EXT_SESSION_LOCK_SURFACE_V1_METHODS.as_ptr(),
    event_count: 1,
    events: EXT_SESSION_LOCK_SURFACE_V1_EVENTS.as_ptr(),
};

/// Binds the session-lock manager at version 1, the only version the protocol has.
///
/// # Safety
/// `registry` must be a live registry and `name` a global it announced with this interface.
pub unsafe fn session_lock_manager_bind(
    registry: *mut wl_registry,
    name: u32,
) -> *mut ext_session_lock_manager_v1 {
    unsafe {
        registry_bind(
            registry,
            name,
            c"ext_session_lock_manager_v1".as_ptr(),
            1,
            &raw const EXT_SESSION_LOCK_MANAGER_V1_INTERFACE,
        )
        .cast()
    }
}
/// Asks the compositor to lock the session. The answer is `locked` or `finished` on the
/// returned object, and nothing may be assumed until one of them arrives.
///
/// # Safety
/// `manager` must be a live session-lock manager owned by this client.
pub unsafe fn session_lock_manager_lock(
    manager: *mut ext_session_lock_manager_v1,
) -> *mut ext_session_lock_v1 {
    unsafe {
        marshal(
            manager.cast(),
            SESSION_LOCK_MANAGER_LOCK_OPCODE,
            &raw const EXT_SESSION_LOCK_V1_INTERFACE,
            1,
            &mut session_lock_manager_lock_args(),
        )
        .cast()
    }
}
/// `lock` is `n`: the new lock alone.
fn session_lock_manager_lock_args() -> [wl_argument; 1] {
    [wl_argument { o: ptr::null_mut() }]
}
/// Destroys the manager proxy. The protocol says this has no effect on an existing lock.
///
/// # Safety
/// `manager` must be null or a live session-lock manager owned by this client.
pub unsafe fn session_lock_manager_destroy(manager: *mut ext_session_lock_manager_v1) {
    if !manager.is_null() {
        // SAFETY: the opcode names `destroy` in the manager interface.
        unsafe { marshal_destroy(manager.cast(), SESSION_LOCK_MANAGER_DESTROY_OPCODE, 1) };
    }
}
/// Gives `surface` the lock-surface role on `output`. Every output present or appearing while
/// the lock is held must get exactly one; a second on the same output is a protocol error.
///
/// # Safety
/// All three proxies must be live and owned by this client, and `surface` must have no role.
pub unsafe fn session_lock_get_lock_surface(
    lock: *mut ext_session_lock_v1,
    surface: *mut wl_surface,
    output: *mut wl_output,
) -> *mut ext_session_lock_surface_v1 {
    unsafe {
        marshal(
            lock.cast(),
            SESSION_LOCK_GET_LOCK_SURFACE_OPCODE,
            &raw const EXT_SESSION_LOCK_SURFACE_V1_INTERFACE,
            1,
            &mut session_lock_get_lock_surface_args(surface, output),
        )
        .cast()
    }
}
/// `get_lock_surface` is `noo`: new_id, the surface, the output — both required.
fn session_lock_get_lock_surface_args(
    surface: *mut wl_surface,
    output: *mut wl_output,
) -> [wl_argument; 3] {
    [
        wl_argument { o: ptr::null_mut() },
        wl_argument { o: surface.cast() },
        wl_argument { o: output.cast() },
    ]
}
/// Unlocks the session and destroys the lock. Only valid once `locked` has arrived; before that
/// the protocol names it `invalid_unlock`, and [`session_lock_destroy`] is the request to send.
///
/// # Safety
/// `lock` must be a live, locked session lock owned by this client.
pub unsafe fn session_lock_unlock_and_destroy(lock: *mut ext_session_lock_v1) {
    // SAFETY: the opcode names `unlock_and_destroy` in the lock interface.
    unsafe { marshal_destroy(lock.cast(), SESSION_LOCK_UNLOCK_AND_DESTROY_OPCODE, 1) };
}
/// Destroys a lock that never became locked. After `locked` this is `invalid_destroy`, and
/// [`session_lock_unlock_and_destroy`] is the request to send.
///
/// # Safety
/// `lock` must be null or a live, not yet locked session lock owned by this client.
pub unsafe fn session_lock_destroy(lock: *mut ext_session_lock_v1) {
    if !lock.is_null() {
        // SAFETY: the opcode names `destroy` in the lock interface.
        unsafe { marshal_destroy(lock.cast(), SESSION_LOCK_DESTROY_OPCODE, 1) };
    }
}
/// Acknowledges a configure. The next commit must carry a buffer of exactly the configured
/// size; committing before the first acknowledgement is a protocol error.
///
/// # Safety
/// `surface` must be a live lock surface owned by this client.
pub unsafe fn session_lock_surface_ack_configure(
    surface: *mut ext_session_lock_surface_v1,
    serial: u32,
) {
    unsafe {
        marshal(
            surface.cast(),
            SESSION_LOCK_SURFACE_ACK_CONFIGURE_OPCODE,
            ptr::null(),
            1,
            &mut session_lock_surface_ack_configure_args(serial),
        );
    }
}
/// `ack_configure` is `u`: the serial of the configure being answered.
fn session_lock_surface_ack_configure_args(serial: u32) -> [wl_argument; 1] {
    [wl_argument { u: serial }]
}
/// Destroys a lock surface. On an output that is still there, the compositor paints a solid
/// colour in its place, so this belongs after the output is gone or the lock is released.
///
/// # Safety
/// `surface` must be null or a live lock surface owned by this client.
pub unsafe fn session_lock_surface_destroy(surface: *mut ext_session_lock_surface_v1) {
    if !surface.is_null() {
        // SAFETY: the opcode names `destroy` in the lock-surface interface.
        unsafe { marshal_destroy(surface.cast(), SESSION_LOCK_SURFACE_DESTROY_OPCODE, 1) };
    }
}

#[repr(C)]
pub struct SessionLockListener {
    pub locked: unsafe extern "C" fn(*mut c_void, *mut ext_session_lock_v1),
    pub finished: unsafe extern "C" fn(*mut c_void, *mut ext_session_lock_v1),
}
#[repr(C)]
pub struct SessionLockSurfaceListener {
    pub configure:
        unsafe extern "C" fn(*mut c_void, *mut ext_session_lock_surface_v1, u32, u32, u32),
}

// xdg-shell, the one protocol under which a client is an ordinary window.
//
// The compositor places it, sizes it, focuses it and closes it like any other application's, which
// is what the panels above are not and must not pretend to be. The opcodes below are positional in
// the upstream XML, vendored under `protocols/` and read back by a test at the bottom of this file,
// the same way the session-lock tables are. Popups and positioners are listed because an opcode is
// a position, and have no wrapper because nothing here opens one.
//
// Bound at version 1. Every later event is one a client opts into by binding higher, and a window
// that only needs its size and its close button has nothing to learn from them.
const XDG_WM_BASE_GET_XDG_SURFACE_OPCODE: u32 = 2;
const XDG_WM_BASE_PONG_OPCODE: u32 = 3;
const XDG_SURFACE_GET_TOPLEVEL_OPCODE: u32 = 1;
const XDG_SURFACE_ACK_CONFIGURE_OPCODE: u32 = 4;
const XDG_TOPLEVEL_SET_TITLE_OPCODE: u32 = 2;
const XDG_TOPLEVEL_SET_APP_ID_OPCODE: u32 = 3;
const XDG_TOPLEVEL_SET_MIN_SIZE_OPCODE: u32 = 8;
const XDG_WM_BASE_VERSION: u32 = 1;
static XDG_WM_BASE_GET_XDG_SURFACE_TYPES: InterfaceTypes<2> = InterfaceTypes([
    &raw const XDG_SURFACE_INTERFACE,
    &raw const wl_surface_interface,
]);
static XDG_SURFACE_GET_TOPLEVEL_TYPES: InterfaceTypes<1> =
    InterfaceTypes([&raw const XDG_TOPLEVEL_INTERFACE]);
static XDG_TOPLEVEL_SET_PARENT_TYPES: InterfaceTypes<1> =
    InterfaceTypes([&raw const XDG_TOPLEVEL_INTERFACE]);
static XDG_TOPLEVEL_SEAT_TYPES: InterfaceTypes<4> = InterfaceTypes([
    &raw const wl_seat_interface,
    ptr::null(),
    ptr::null(),
    ptr::null(),
]);
static XDG_TOPLEVEL_SET_FULLSCREEN_TYPES: InterfaceTypes<1> =
    InterfaceTypes([&raw const wl_output_interface]);
/// Null slots in a non-null table: valid in libwayland for a request that is never sent.
static XDG_UNUSED_TYPES: InterfaceTypes<3> =
    InterfaceTypes([ptr::null(), ptr::null(), ptr::null()]);
static XDG_WM_BASE_METHODS: [wl_message; 4] = [
    primitive_message(b"destroy\0", b"\0"),
    message(b"create_positioner\0", b"n\0", &XDG_UNUSED_TYPES),
    message(
        b"get_xdg_surface\0",
        b"no\0",
        &XDG_WM_BASE_GET_XDG_SURFACE_TYPES,
    ),
    primitive_message(b"pong\0", b"u\0"),
];
static XDG_WM_BASE_EVENTS: [wl_message; 1] = [primitive_message(b"ping\0", b"u\0")];
static XDG_SURFACE_METHODS: [wl_message; 5] = [
    primitive_message(b"destroy\0", b"\0"),
    message(b"get_toplevel\0", b"n\0", &XDG_SURFACE_GET_TOPLEVEL_TYPES),
    message(b"get_popup\0", b"n?oo\0", &XDG_UNUSED_TYPES),
    primitive_message(b"set_window_geometry\0", b"iiii\0"),
    primitive_message(b"ack_configure\0", b"u\0"),
];
static XDG_SURFACE_EVENTS: [wl_message; 1] = [primitive_message(b"configure\0", b"u\0")];
static XDG_TOPLEVEL_METHODS: [wl_message; 14] = [
    primitive_message(b"destroy\0", b"\0"),
    message(b"set_parent\0", b"?o\0", &XDG_TOPLEVEL_SET_PARENT_TYPES),
    primitive_message(b"set_title\0", b"s\0"),
    primitive_message(b"set_app_id\0", b"s\0"),
    message(b"show_window_menu\0", b"ouii\0", &XDG_TOPLEVEL_SEAT_TYPES),
    message(b"move\0", b"ou\0", &XDG_TOPLEVEL_SEAT_TYPES),
    message(b"resize\0", b"ouu\0", &XDG_TOPLEVEL_SEAT_TYPES),
    primitive_message(b"set_max_size\0", b"ii\0"),
    primitive_message(b"set_min_size\0", b"ii\0"),
    primitive_message(b"set_maximized\0", b"\0"),
    primitive_message(b"unset_maximized\0", b"\0"),
    message(
        b"set_fullscreen\0",
        b"?o\0",
        &XDG_TOPLEVEL_SET_FULLSCREEN_TYPES,
    ),
    primitive_message(b"unset_fullscreen\0", b"\0"),
    primitive_message(b"set_minimized\0", b"\0"),
];
static XDG_TOPLEVEL_EVENTS: [wl_message; 4] = [
    primitive_message(b"configure\0", b"iia\0"),
    primitive_message(b"close\0", b"\0"),
    primitive_message(b"configure_bounds\0", b"ii\0"),
    primitive_message(b"wm_capabilities\0", b"a\0"),
];
pub static XDG_WM_BASE_INTERFACE: wl_interface = wl_interface {
    name: c"xdg_wm_base".as_ptr(),
    version: 7,
    method_count: 4,
    methods: XDG_WM_BASE_METHODS.as_ptr(),
    event_count: 1,
    events: XDG_WM_BASE_EVENTS.as_ptr(),
};
pub static XDG_SURFACE_INTERFACE: wl_interface = wl_interface {
    name: c"xdg_surface".as_ptr(),
    version: 7,
    method_count: 5,
    methods: XDG_SURFACE_METHODS.as_ptr(),
    event_count: 1,
    events: XDG_SURFACE_EVENTS.as_ptr(),
};
pub static XDG_TOPLEVEL_INTERFACE: wl_interface = wl_interface {
    name: c"xdg_toplevel".as_ptr(),
    version: 7,
    method_count: 14,
    methods: XDG_TOPLEVEL_METHODS.as_ptr(),
    event_count: 4,
    events: XDG_TOPLEVEL_EVENTS.as_ptr(),
};

/// Binds xdg-shell at version 1, which every compositor offering it has.
///
/// # Safety
/// `registry` must be a live registry and `name` a global it announced with this interface.
pub unsafe fn xdg_wm_base_bind(registry: *mut wl_registry, name: u32) -> *mut xdg_wm_base {
    unsafe {
        registry_bind(
            registry,
            name,
            c"xdg_wm_base".as_ptr(),
            XDG_WM_BASE_VERSION,
            &raw const XDG_WM_BASE_INTERFACE,
        )
        .cast()
    }
}
/// Answers a ping. A client that does not is shown to its user as one that stopped responding.
///
/// # Safety
/// `base` must be a live xdg-shell global owned by this client.
pub unsafe fn xdg_wm_base_pong(base: *mut xdg_wm_base, serial: u32) {
    unsafe {
        marshal(
            base.cast(),
            XDG_WM_BASE_PONG_OPCODE,
            ptr::null(),
            XDG_WM_BASE_VERSION,
            &mut [wl_argument { u: serial }],
        );
    }
}
/// # Safety
/// Both proxies must be live and owned by this client, and `surface` must have no role.
pub unsafe fn xdg_wm_base_get_xdg_surface(
    base: *mut xdg_wm_base,
    surface: *mut wl_surface,
) -> *mut xdg_surface {
    unsafe {
        marshal(
            base.cast(),
            XDG_WM_BASE_GET_XDG_SURFACE_OPCODE,
            &raw const XDG_SURFACE_INTERFACE,
            XDG_WM_BASE_VERSION,
            &mut [
                wl_argument { o: ptr::null_mut() },
                wl_argument { o: surface.cast() },
            ],
        )
        .cast()
    }
}
/// # Safety
/// `surface` must be a live xdg surface owned by this client that has no role object yet.
pub unsafe fn xdg_surface_get_toplevel(surface: *mut xdg_surface) -> *mut xdg_toplevel {
    unsafe {
        marshal(
            surface.cast(),
            XDG_SURFACE_GET_TOPLEVEL_OPCODE,
            &raw const XDG_TOPLEVEL_INTERFACE,
            XDG_WM_BASE_VERSION,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
/// # Safety
/// `surface` must be a live xdg surface and `serial` one of its configures.
pub unsafe fn xdg_surface_ack_configure(surface: *mut xdg_surface, serial: u32) {
    unsafe {
        marshal(
            surface.cast(),
            XDG_SURFACE_ACK_CONFIGURE_OPCODE,
            ptr::null(),
            XDG_WM_BASE_VERSION,
            &mut [wl_argument { u: serial }],
        );
    }
}
/// # Safety
/// `toplevel` must be a live toplevel owned by this client.
pub unsafe fn xdg_toplevel_set_title(toplevel: *mut xdg_toplevel, title: &CStr) {
    unsafe {
        marshal(
            toplevel.cast(),
            XDG_TOPLEVEL_SET_TITLE_OPCODE,
            ptr::null(),
            XDG_WM_BASE_VERSION,
            &mut [wl_argument { s: title.as_ptr() }],
        );
    }
}
/// The name window rules, docks and the desktop file match on.
///
/// # Safety
/// `toplevel` must be a live toplevel owned by this client.
pub unsafe fn xdg_toplevel_set_app_id(toplevel: *mut xdg_toplevel, app_id: &CStr) {
    unsafe {
        marshal(
            toplevel.cast(),
            XDG_TOPLEVEL_SET_APP_ID_OPCODE,
            ptr::null(),
            XDG_WM_BASE_VERSION,
            &mut [wl_argument { s: app_id.as_ptr() }],
        );
    }
}
/// # Safety
/// `toplevel` must be a live toplevel owned by this client.
pub unsafe fn xdg_toplevel_set_min_size(toplevel: *mut xdg_toplevel, width: i32, height: i32) {
    unsafe {
        marshal(
            toplevel.cast(),
            XDG_TOPLEVEL_SET_MIN_SIZE_OPCODE,
            ptr::null(),
            XDG_WM_BASE_VERSION,
            &mut [wl_argument { i: width }, wl_argument { i: height }],
        );
    }
}

#[repr(C)]
pub struct XdgWmBaseListener {
    pub ping: unsafe extern "C" fn(*mut c_void, *mut xdg_wm_base, u32),
}
#[repr(C)]
pub struct XdgSurfaceListener {
    pub configure: unsafe extern "C" fn(*mut c_void, *mut xdg_surface, u32),
}
/// The two events a toplevel bound at version 1 can be sent.
#[repr(C)]
pub struct XdgToplevelListener {
    pub configure: unsafe extern "C" fn(*mut c_void, *mut xdg_toplevel, i32, i32, *mut c_void),
    pub close: unsafe extern "C" fn(*mut c_void, *mut xdg_toplevel),
}

// ext-idle-notify-v1, which is how a client learns that nobody has touched the seat for a while.
//
// The compositor owns what counts as activity — input devices, presence sensors, whatever it
// knows about — and the client only says how long a quiet stretch has to be. The opcodes below
// are positional in the upstream XML, vendored under `protocols/` and read back by a test at the
// bottom of this file, the same way the session-lock tables are.
//
// The tables carry both of the notifier's requests because they are what the XML declares and
// the test compares the ordered list; only `get_idle_notification` has a wrapper. That is the
// deliberate one of the two: it is the request that respects idle inhibitors, so a client
// holding one — a video player, a presentation — keeps the screen from locking under it, which
// is the behaviour anybody expects from an inhibitor. `get_input_idle_notification` ignores
// them, and a lock screen that appears over a film is a bug report.
const IDLE_NOTIFIER_GET_IDLE_NOTIFICATION_OPCODE: u32 = 1;
const IDLE_NOTIFICATION_DESTROY_OPCODE: u32 = 0;
/// The version this client understands. `get_idle_notification` exists at every version, so a
/// compositor advertising only version 1 is bound at 1 and loses nothing this shell asks for.
pub const EXT_IDLE_NOTIFIER_V1_VERSION: u32 = 2;
static EXT_IDLE_NOTIFIER_GET_NOTIFICATION_TYPES: InterfaceTypes<3> = InterfaceTypes([
    &raw const EXT_IDLE_NOTIFICATION_V1_INTERFACE,
    ptr::null(),
    &raw const wl_seat_interface,
]);
static EXT_IDLE_NOTIFIER_V1_METHODS: [wl_message; 3] = [
    primitive_message(b"destroy\0", b"\0"),
    message(
        b"get_idle_notification\0",
        b"nuo\0",
        &EXT_IDLE_NOTIFIER_GET_NOTIFICATION_TYPES,
    ),
    message(
        b"get_input_idle_notification\0",
        b"nuo\0",
        &EXT_IDLE_NOTIFIER_GET_NOTIFICATION_TYPES,
    ),
];
static EXT_IDLE_NOTIFICATION_V1_METHODS: [wl_message; 1] = [primitive_message(b"destroy\0", b"\0")];
static EXT_IDLE_NOTIFICATION_V1_EVENTS: [wl_message; 2] = [
    primitive_message(b"idled\0", b"\0"),
    primitive_message(b"resumed\0", b"\0"),
];
pub static EXT_IDLE_NOTIFIER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"ext_idle_notifier_v1".as_ptr(),
    version: 2,
    method_count: 3,
    methods: EXT_IDLE_NOTIFIER_V1_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
pub static EXT_IDLE_NOTIFICATION_V1_INTERFACE: wl_interface = wl_interface {
    name: c"ext_idle_notification_v1".as_ptr(),
    version: 2,
    method_count: 1,
    methods: EXT_IDLE_NOTIFICATION_V1_METHODS.as_ptr(),
    event_count: 2,
    events: EXT_IDLE_NOTIFICATION_V1_EVENTS.as_ptr(),
};

/// Binds the idle notifier at the lower of what the compositor offers and what this client knows.
///
/// # Safety
/// `registry` must be a live registry and `name` a global it announced with this interface.
pub unsafe fn idle_notifier_bind(
    registry: *mut wl_registry,
    name: u32,
    version: u32,
) -> *mut ext_idle_notifier_v1 {
    unsafe {
        registry_bind(
            registry,
            name,
            c"ext_idle_notifier_v1".as_ptr(),
            version.min(EXT_IDLE_NOTIFIER_V1_VERSION),
            &raw const EXT_IDLE_NOTIFIER_V1_INTERFACE,
        )
        .cast()
    }
}
/// Asks to be told when `seat` has been quiet for `timeout` milliseconds.
///
/// The clock starts when the notification is created, and restarts after every `resumed`.
///
/// The notification is made at whatever version the notifier was bound at, which is the rule for
/// every object a bound global creates: a child pinned to one while its parent is at two would
/// answer the older interface on a compositor offering the newer.
///
/// # Safety
/// `notifier` and `seat` must be live proxies owned by this client.
pub unsafe fn idle_notifier_get_idle_notification(
    notifier: *mut ext_idle_notifier_v1,
    timeout: u32,
    seat: *mut wl_seat,
) -> *mut ext_idle_notification_v1 {
    unsafe {
        marshal(
            notifier.cast(),
            IDLE_NOTIFIER_GET_IDLE_NOTIFICATION_OPCODE,
            &raw const EXT_IDLE_NOTIFICATION_V1_INTERFACE,
            wl_proxy_get_version(notifier.cast()),
            &mut idle_notifier_get_idle_notification_args(timeout, seat),
        )
        .cast()
    }
}
/// `get_idle_notification` is `nuo`: the new notification, the timeout, the seat.
fn idle_notifier_get_idle_notification_args(timeout: u32, seat: *mut wl_seat) -> [wl_argument; 3] {
    [
        wl_argument { o: ptr::null_mut() },
        wl_argument { u: timeout },
        wl_argument { o: seat.cast() },
    ]
}
/// Destroys one notification, which is how a client stops being told about a timeout.
///
/// # Safety
/// `notification` must be null or a live idle notification owned by this client.
pub unsafe fn idle_notification_destroy(notification: *mut ext_idle_notification_v1) {
    if !notification.is_null() {
        // SAFETY: the opcode names `destroy` in the notification interface.
        unsafe { marshal_destroy(notification.cast(), IDLE_NOTIFICATION_DESTROY_OPCODE, 1) };
    }
}

#[repr(C)]
pub struct IdleNotificationListener {
    pub idled: unsafe extern "C" fn(*mut c_void, *mut ext_idle_notification_v1),
    pub resumed: unsafe extern "C" fn(*mut c_void, *mut ext_idle_notification_v1),
}

pub const WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT: u32 = 1;
/// Indicates a link or another interactive element, per the protocol's own wording.
pub const WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER: u32 = 4;
/// "Text may be selected", per the protocol's own wording. The I-beam over a text field.
pub const WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT: u32 = 9;

// The enumerated values the protocols define, kept here because this is the module that answers
// to the upstream XML.
//
// Both runtimes had been declaring these for themselves. The resident one named `wl_keyboard`'s
// pressed state `WL_KEY_STATE_PRESSED` and the overlay named the same value
// `WL_KEYBOARD_KEY_STATE_PRESSED`; the overlay asked for its anchor and its keyboard mode as bare
// `1 | 2 | 4 | 8` and `1`, which name nothing at all. One protocol, three spellings, and the rule
// this file exists to keep — check a manually maintained value against the upstream XML before
// changing it — cannot be kept for values written somewhere else.

/// `wl_seat.capability.pointer`. A bit, not a number: capabilities arrive OR'd together.
pub const WL_SEAT_CAPABILITY_POINTER: u32 = 1;
/// `wl_seat.capability.keyboard`.
pub const WL_SEAT_CAPABILITY_KEYBOARD: u32 = 2;

/// `wl_keyboard.key_state.pressed`. The other value is `released`, so this is the whole test.
pub const WL_KEYBOARD_KEY_STATE_PRESSED: u32 = 1;

/// `wl_pointer.button_state.pressed`. Same shape as the keyboard's and a different enum: the two
/// agreeing on `1` is the protocol's business and not something to rely on.
pub const WL_POINTER_BUTTON_STATE_PRESSED: u32 = 1;
/// `wl_pointer.axis.vertical_scroll`.
pub const WL_POINTER_AXIS_VERTICAL_SCROLL: u32 = 0;

/// `wl_output.mode.current`, the one mode flag that matters here: the mode the output is running.
pub const WL_OUTPUT_MODE_CURRENT: u32 = 1;

/// Pointer coordinates arrive as `wl_fixed` — 24.8 fixed point in surface-local logical pixels,
/// which is the same space this shell's layout uses.
pub const WL_FIXED_FRACTION_BITS: i32 = 8;

/// `zwlr_layer_shell_v1.layer.background`, below every window, which is where a background belongs
/// and nowhere else.
pub const LAYER_BACKGROUND: u32 = 0;
/// `zwlr_layer_shell_v1.layer.bottom`.
pub const LAYER_BOTTOM: u32 = 1;
/// `zwlr_layer_shell_v1.layer.top`.
#[cfg(test)]
pub const LAYER_TOP: u32 = 2;
/// `zwlr_layer_shell_v1.layer.overlay`, one level above [`LAYER_TOP`].
///
/// The order among these four is the protocol's, and it is the whole reason a surface can outrank
/// another by asking for a different one. Two surfaces that ask for the same level leave which
/// lands on top to the compositor.
pub const LAYER_OVERLAY: u32 = 3;

/// `zwlr_layer_surface_v1.anchor.top`. Four single bits, OR'd to anchor to several edges at once.
pub const ANCHOR_TOP: u32 = 1;
/// `zwlr_layer_surface_v1.anchor.bottom`.
pub const ANCHOR_BOTTOM: u32 = 2;
/// `zwlr_layer_surface_v1.anchor.left`.
pub const ANCHOR_LEFT: u32 = 4;
/// `zwlr_layer_surface_v1.anchor.right`.
pub const ANCHOR_RIGHT: u32 = 8;

/// `zwlr_layer_surface_v1.keyboard_interactivity.none`.
#[cfg(test)]
pub const KEYBOARD_NONE: u32 = 0;
/// `zwlr_layer_surface_v1.keyboard_interactivity.exclusive`, which takes the seat outright.
///
/// It is not only about keys. A compositor keeps its exclusive layer surfaces in its input
/// manager, and while one exists the pointer goes to it rather than to whatever is drawn on top.
pub const KEYBOARD_EXCLUSIVE: u32 = 1;
/// `zwlr_layer_surface_v1.keyboard_interactivity.on_demand`. Needs interface version 4; below that
/// the only alternative is exclusive focus, which a non-modal panel must not take.
#[cfg(test)]
pub const KEYBOARD_ON_DEMAND: u32 = 2;

/// `BTN_LEFT` from `linux/input-event-codes.h`, which is what `wl_pointer.button` carries.
pub const BTN_LEFT: u32 = 0x110;
/// `BTN_RIGHT`.
pub const BTN_RIGHT: u32 = 0x111;
/// `BTN_MIDDLE`.
pub const BTN_MIDDLE: u32 = 0x112;
/// The two at the thumb, which mice report as `BTN_SIDE` and `BTN_EXTRA`, and a few by what they are
/// for.
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;
pub const BTN_FORWARD: u32 = 0x115;
pub const BTN_BACK: u32 = 0x116;

#[cfg(test)]
mod protocol_values {
    use super::*;

    /// The layer enum is ordered, and this shell's stacking depends on the order rather than on
    /// the numbers. A toast outranks the center because `overlay` is above `top`.
    #[test]
    fn the_four_layers_are_ordered_the_way_the_protocol_orders_them() {
        let levels = [LAYER_BACKGROUND, LAYER_BOTTOM, LAYER_TOP, LAYER_OVERLAY];
        for pair in levels.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{} does not sit below {}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(
            levels,
            [0, 1, 2, 3],
            "four contiguous levels, and no fifth to ask for"
        );
    }

    /// The anchors are four distinct single bits, because they are OR'd.
    ///
    /// A duplicate would not fail: it would anchor to the wrong edge, and the surface would
    /// simply appear somewhere else.
    #[test]
    fn each_anchor_is_its_own_bit() {
        let edges = [ANCHOR_TOP, ANCHOR_BOTTOM, ANCHOR_LEFT, ANCHOR_RIGHT];
        let mut seen = 0;
        for edge in edges {
            assert_eq!(edge.count_ones(), 1, "{edge} is not a single bit");
            assert_eq!(seen & edge, 0, "{edge} repeats an edge already claimed");
            seen |= edge;
        }
        assert_eq!(seen, 0b1111, "all four edges, and nothing else");
    }

    /// Seat capabilities arrive OR'd together, so these are bits too.
    #[test]
    fn each_seat_capability_is_its_own_bit() {
        assert_eq!(WL_SEAT_CAPABILITY_POINTER.count_ones(), 1);
        assert_eq!(WL_SEAT_CAPABILITY_KEYBOARD.count_ones(), 1);
        assert_eq!(
            WL_SEAT_CAPABILITY_POINTER & WL_SEAT_CAPABILITY_KEYBOARD,
            0,
            "a seat with a pointer must not read as a seat with a keyboard"
        );
    }

    /// The three keyboard modes are distinct, and asking for none is zero.
    ///
    /// Two of them colliding is what "it shows on top and cannot be clicked" was: a surface that
    /// meant to take the seat asking for something else instead.
    #[test]
    fn the_keyboard_modes_are_three_distinct_answers() {
        let modes = [KEYBOARD_NONE, KEYBOARD_EXCLUSIVE, KEYBOARD_ON_DEMAND];
        for (index, mode) in modes.iter().enumerate() {
            assert!(
                !modes[..index].contains(mode),
                "two keyboard modes share a value"
            );
        }
        assert_eq!(KEYBOARD_NONE, 0, "asking for nothing is the zero");
    }

    /// The pointer buttons are the three consecutive codes the kernel gives them.
    #[test]
    fn the_pointer_buttons_are_the_kernels_three() {
        assert_eq!(BTN_LEFT, 0x110);
        assert_eq!(BTN_RIGHT, BTN_LEFT + 1);
        assert_eq!(BTN_MIDDLE, BTN_LEFT + 2);
    }

    /// `wl_fixed` is 24.8, so one logical pixel is 256 and the fraction round-trips.
    #[test]
    fn a_fixed_point_coordinate_is_twenty_four_point_eight() {
        let one_pixel = 1 << WL_FIXED_FRACTION_BITS;
        assert_eq!(one_pixel, 256);
        for logical in [0.0_f32, 1.0, 12.5, 1919.75] {
            let fixed = (logical * one_pixel as f32) as i32;
            let back = fixed as f32 / one_pixel as f32;
            assert_eq!(back, logical, "{logical} did not survive the round trip");
        }
    }
}

unsafe fn marshal(
    proxy: *mut c_void,
    opcode: u32,
    interface: *const wl_interface,
    version: u32,
    args: &mut [wl_argument],
) -> *mut c_void {
    unsafe {
        wl_proxy_marshal_array_flags(
            proxy.cast(),
            opcode,
            interface,
            version,
            0,
            args.as_mut_ptr(),
        )
        .cast()
    }
}
/// Sends a request that destroys its object, then frees the proxy.
///
/// # Safety
/// `proxy` must be a live proxy owned by this client whose interface defines `opcode` as a
/// destructor.
unsafe fn marshal_destroy(proxy: *mut c_void, opcode: u32, version: u32) {
    const WL_MARSHAL_FLAG_DESTROY: u32 = 1;
    unsafe {
        wl_proxy_marshal_array_flags(
            proxy.cast(),
            opcode,
            ptr::null(),
            version,
            WL_MARSHAL_FLAG_DESTROY,
            ptr::null_mut(),
        );
    }
}
/// Unmaps and destroys a layer surface.
///
/// The compositor only learns a surface is gone when this request reaches it. Freeing the proxy
/// alone leaves the surface mapped on screen forever.
///
/// # Safety
/// `surface` must be null or a live layer surface owned by this client.
pub unsafe fn layer_surface_destroy(surface: *mut zwlr_layer_surface_v1) {
    if !surface.is_null() {
        // SAFETY: opcode 7 is `destroy` in the layer-surface interface.
        unsafe { marshal_destroy(surface.cast(), 7, 4) };
    }
}
/// Destroys a surface. See [`layer_surface_destroy`] for why the request matters.
///
/// # Safety
/// `surface` must be null or a live `wl_surface` owned by this client.
pub unsafe fn surface_destroy(surface: *mut wl_surface) {
    if !surface.is_null() {
        // SAFETY: opcode 0 is `destroy` in the surface interface.
        unsafe { marshal_destroy(surface.cast(), 0, 1) };
    }
}
/// Destroys only the client's local proxy state.
///
/// # Safety
/// `proxy` must either be null or a live proxy owned by this client. Unlike a
/// protocol destructor, this sends no request and is therefore safe after the
/// server has announced `wl_registry.global_remove` for the proxy's global.
pub unsafe fn proxy_destroy(proxy: *mut c_void) {
    if !proxy.is_null() {
        // SAFETY: The caller guarantees ownership of this live local proxy.
        unsafe { wl_proxy_destroy(proxy.cast()) };
    }
}
pub unsafe fn display_get_registry(display: *mut wl_display) -> *mut wl_registry {
    unsafe {
        marshal(
            display.cast(),
            1,
            &raw const wl_registry_interface,
            1,
            // `get_registry` has one `new_id` argument. The array API still
            // requires its NULL placeholder even though Wayland allocates it.
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
/// Queues a server-ordering barrier for requests already sent to `display`.
///
/// # Safety
/// `display` must be a live display owned by this client. The returned callback
/// must have a listener installed and be locally destroyed after its `done` event.
pub unsafe fn display_sync(display: *mut wl_display) -> *mut wl_callback {
    unsafe {
        marshal(
            display.cast(),
            0,
            &raw const wl_callback_interface,
            1,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
pub unsafe fn registry_bind(
    registry: *mut wl_registry,
    name: u32,
    interface_name: *const c_char,
    version: u32,
    interface: *const wl_interface,
) -> *mut c_void {
    let mut args = [
        wl_argument { u: name },
        wl_argument { s: interface_name },
        wl_argument { u: version },
        wl_argument { o: ptr::null_mut() },
    ];
    unsafe { marshal(registry.cast(), 0, interface, version, &mut args) }
}
pub unsafe fn compositor_create_surface(compositor: *mut wl_compositor) -> *mut wl_surface {
    unsafe {
        marshal(
            compositor.cast(),
            0,
            &raw const wl_surface_interface,
            wl_proxy_get_version(compositor.cast()),
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
/// Creates an empty region. A region the client never adds to stays empty.
///
/// # Safety
/// `compositor` must be a live `wl_compositor`; the caller must release the returned
/// region with [`region_destroy`] once the compositor has copied it.
pub unsafe fn compositor_create_region(compositor: *mut wl_compositor) -> *mut wl_region {
    unsafe {
        marshal(
            compositor.cast(),
            1,
            &raw const wl_region_interface,
            1,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
/// Releases the server's region as well as the local proxy. `set_input_region` copies
/// the rectangles, so the region can be destroyed before the surface's next commit.
///
/// # Safety
/// `region` must be null or an owned live region. This consumes the proxy.
pub(crate) unsafe fn region_destroy(region: *mut wl_region) {
    if !region.is_null() {
        // SAFETY: wayland.xml, wl_region.destroy: opcode 0, since version 1, no arguments.
        unsafe { marshal_destroy(region.cast(), 0, 1) };
    }
}

/// Adds one rectangle to `region`, in surface-local logical coordinates.
///
/// # Safety
/// `region` must be a live `wl_region` owned by this client.
pub unsafe fn region_add(region: *mut wl_region, x: i32, y: i32, width: i32, height: i32) {
    unsafe {
        marshal(
            region.cast(),
            1,
            ptr::null(),
            1,
            &mut [
                wl_argument { i: x },
                wl_argument { i: y },
                wl_argument { i: width },
                wl_argument { i: height },
            ],
        );
    }
}
/// Restricts which part of `surface` accepts pointer and touch input.
///
/// A surface defaults to an infinite input region, so it swallows input across its whole
/// rectangle even where it draws nothing. Passing an empty region makes it click-through.
/// The compositor copies the region, so it may be destroyed immediately afterwards.
///
/// # Safety
/// `surface` must be live, and `region` must be null or a live `wl_region`.
pub unsafe fn surface_set_input_region(surface: *mut wl_surface, region: *mut wl_region) {
    unsafe {
        marshal(
            surface.cast(),
            5,
            ptr::null(),
            1,
            &mut [wl_argument { o: region.cast() }],
        );
    }
}
pub unsafe fn layer_shell_get_surface(
    shell: *mut zwlr_layer_shell_v1,
    surface: *mut wl_surface,
    output: *mut wl_output,
    layer: u32,
    version: u32,
) -> *mut zwlr_layer_surface_v1 {
    let mut args = layer_surface_request_args(surface, output, layer);
    unsafe {
        marshal(
            shell.cast(),
            0,
            &raw const ZWLR_LAYER_SURFACE_V1_INTERFACE,
            version,
            &mut args,
        )
        .cast()
    }
}

fn layer_surface_request_args(
    surface: *mut wl_surface,
    output: *mut wl_output,
    layer: u32,
) -> [wl_argument; 5] {
    [
        // `get_layer_surface` is `no?ous`: new_id, required surface, optional output.
        wl_argument { o: ptr::null_mut() },
        wl_argument { o: surface.cast() },
        wl_argument { o: output.cast() },
        wl_argument { u: layer },
        wl_argument {
            s: c"rhyven".as_ptr(),
        },
    ]
}
pub unsafe fn layer_set_size(surface: *mut zwlr_layer_surface_v1, width: u32, height: u32) {
    unsafe {
        marshal(
            surface.cast(),
            0,
            ptr::null(),
            4,
            &mut [wl_argument { u: width }, wl_argument { u: height }],
        );
    }
}
pub unsafe fn layer_set_anchor(surface: *mut zwlr_layer_surface_v1, anchor: u32) {
    unsafe {
        marshal(
            surface.cast(),
            1,
            ptr::null(),
            4,
            &mut [wl_argument { u: anchor }],
        );
    }
}
pub unsafe fn layer_set_exclusive_zone(surface: *mut zwlr_layer_surface_v1, zone: i32) {
    unsafe {
        marshal(
            surface.cast(),
            2,
            ptr::null(),
            4,
            &mut [wl_argument { i: zone }],
        );
    }
}
pub unsafe fn layer_set_margin(
    surface: *mut zwlr_layer_surface_v1,
    top: i32,
    right: i32,
    bottom: i32,
    left: i32,
) {
    unsafe {
        marshal(
            surface.cast(),
            3,
            ptr::null(),
            4,
            &mut [
                wl_argument { i: top },
                wl_argument { i: right },
                wl_argument { i: bottom },
                wl_argument { i: left },
            ],
        );
    }
}
pub unsafe fn layer_set_keyboard_interactivity(surface: *mut zwlr_layer_surface_v1, mode: u32) {
    unsafe {
        marshal(
            surface.cast(),
            4,
            ptr::null(),
            4,
            &mut [wl_argument { u: mode }],
        );
    }
}
pub unsafe fn layer_ack_configure(surface: *mut zwlr_layer_surface_v1, serial: u32) {
    unsafe {
        marshal(
            surface.cast(),
            6,
            ptr::null(),
            4,
            &mut [wl_argument { u: serial }],
        );
    }
}
pub unsafe fn surface_commit(surface: *mut wl_surface) {
    unsafe {
        marshal(surface.cast(), 6, ptr::null(), 1, &mut []);
    }
}
/// Queues removal of the current buffer from `surface`'s pending state.
///
/// # Safety
/// `surface` must be a live surface owned by this client.
pub unsafe fn surface_attach_null(surface: *mut wl_surface) {
    unsafe {
        marshal(
            surface.cast(),
            1,
            ptr::null(),
            1,
            &mut [
                wl_argument { o: ptr::null_mut() },
                wl_argument { i: 0 },
                wl_argument { i: 0 },
            ],
        );
    }
}
/// Requests the next presentation opportunity for `surface`.
///
/// # Safety
/// `surface` must be a live `wl_surface`; the returned callback is owned by
/// the caller and must be destroyed after its `done` event or during teardown.
pub unsafe fn surface_frame(surface: *mut wl_surface) -> *mut wl_callback {
    unsafe {
        marshal(
            surface.cast(),
            3,
            &raw const wl_callback_interface,
            1,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
/// Sets the integer scale used to interpret the surface's attached buffers.
///
/// # Safety
/// `surface` must be a live surface created from a compositor bound at version
/// 3 or later, and `scale` must be positive.
pub unsafe fn surface_set_buffer_scale(surface: *mut wl_surface, scale: i32) {
    unsafe {
        marshal(
            surface.cast(),
            8,
            ptr::null(),
            3,
            &mut [wl_argument { i: scale }],
        );
    }
}
/// Creates the viewport extension for a live surface.
///
/// # Safety
/// `viewporter` and `surface` must be live proxies owned by this client.
pub unsafe fn viewporter_get_viewport(
    viewporter: *mut wp_viewporter,
    surface: *mut wl_surface,
) -> *mut wp_viewport {
    unsafe {
        marshal(
            viewporter.cast(),
            1,
            &raw const WP_VIEWPORT_INTERFACE,
            1,
            &mut [
                wl_argument { o: ptr::null_mut() },
                wl_argument { o: surface.cast() },
            ],
        )
        .cast()
    }
}
/// Sets the logical destination size for a live viewport.
///
/// # Safety
/// `viewport` must be live and both dimensions must be positive.
pub unsafe fn viewport_set_destination(viewport: *mut wp_viewport, width: i32, height: i32) {
    unsafe {
        marshal(
            viewport.cast(),
            2,
            ptr::null(),
            1,
            &mut [wl_argument { i: width }, wl_argument { i: height }],
        );
    }
}
/// Removes a live surface's viewport state on its next commit and consumes the proxy.
/// # Safety
/// `viewport` must be null or an owned live viewport; use local destruction after global loss.
pub(crate) unsafe fn viewport_destroy(viewport: *mut wp_viewport) {
    if !viewport.is_null() {
        // SAFETY: viewporter.xml, wp_viewport.destroy: opcode 0, version 1, no arguments.
        unsafe { marshal_destroy(viewport.cast(), 0, 1) };
    }
}

/// Consumes a live surface's fractional-scale object.
/// # Safety
/// `scale` must be null or owned and live; use local destruction after global loss.
pub(crate) unsafe fn fractional_scale_destroy(scale: *mut wp_fractional_scale_v1) {
    if !scale.is_null() {
        // SAFETY: fractional-scale-v1.xml, destroy: opcode 0, version 1, no arguments.
        unsafe { marshal_destroy(scale.cast(), 0, 1) };
    }
}
/// Creates fractional-scale state for a live surface.
///
/// # Safety
/// `manager` and `surface` must be live proxies owned by this client.
pub unsafe fn fractional_scale_manager_get_fractional_scale(
    manager: *mut wp_fractional_scale_manager_v1,
    surface: *mut wl_surface,
) -> *mut wp_fractional_scale_v1 {
    unsafe {
        marshal(
            manager.cast(),
            1,
            &raw const WP_FRACTIONAL_SCALE_V1_INTERFACE,
            1,
            &mut [
                wl_argument { o: ptr::null_mut() },
                wl_argument { o: surface.cast() },
            ],
        )
        .cast()
    }
}
/// Creates cursor-shape state for a live pointer.
///
/// # Safety
/// `manager` and `pointer` must be live proxies owned by this client.
pub unsafe fn cursor_shape_manager_get_pointer(
    manager: *mut wp_cursor_shape_manager_v1,
    pointer: *mut wl_pointer,
) -> *mut wp_cursor_shape_device_v1 {
    unsafe {
        marshal(
            manager.cast(),
            1,
            &raw const WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE,
            1,
            &mut [
                wl_argument { o: ptr::null_mut() },
                wl_argument { o: pointer.cast() },
            ],
        )
        .cast()
    }
}
/// Destroys cursor-shape state while its manager global is still available and consumes the proxy.
///
/// # Safety
/// `device` must be null or a live cursor-shape device owned by this client; use local destruction
/// via [`proxy_destroy`] after global loss.
pub unsafe fn cursor_shape_device_destroy(device: *mut wp_cursor_shape_device_v1) {
    if !device.is_null() {
        // SAFETY: cursor-shape-v1.xml, wp_cursor_shape_device_v1.destroy: opcode 0, version 1.
        unsafe { marshal_destroy(device.cast(), 0, 1) };
    }
}
/// Requests a cursor shape for a pointer-enter serial.
///
/// # Safety
/// `device` must be a live cursor-shape device owned by this client. `serial`
/// must come from the current pointer-enter event for that device's pointer.
pub unsafe fn cursor_shape_device_set_shape(
    device: *mut wp_cursor_shape_device_v1,
    serial: u32,
    shape: u32,
) {
    unsafe {
        marshal(
            device.cast(),
            1,
            ptr::null(),
            1,
            &mut [wl_argument { u: serial }, wl_argument { u: shape }],
        );
    }
}
pub unsafe fn seat_get_pointer(seat: *mut wl_seat) -> *mut wl_pointer {
    unsafe {
        marshal(
            seat.cast(),
            0,
            &raw const wl_pointer_interface,
            wl_proxy_get_version(seat.cast()),
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
/// Releases a pointer on a live connection, or retires pre-v3 proxies locally.
/// After connection/global loss use [`proxy_destroy`] instead.
///
/// # Safety
/// `pointer` must be null or an owned live pointer whose seat global still exists.
/// This consumes the proxy; do not destroy it again.
pub(crate) unsafe fn pointer_release(pointer: *mut wl_pointer) {
    if pointer.is_null() {
        return;
    }
    // SAFETY: the caller owns a live proxy; the version determines whether release exists.
    let version = unsafe { wl_proxy_get_version(pointer.cast()) };
    if let Some(opcode) = pointer_release_opcode(version) {
        // SAFETY: core wayland.xml: wl_pointer.release is destructor opcode 1, since 3,
        // with no arguments (wire signature "3"). marshal_destroy also frees the proxy.
        unsafe { marshal_destroy(pointer.cast(), opcode, version) };
    } else {
        // SAFETY: older pointers have no release request; consume only the local proxy.
        unsafe { proxy_destroy(pointer.cast()) };
    }
}

fn pointer_release_opcode(version: u32) -> Option<u32> {
    (version >= 3).then_some(1)
}

pub unsafe fn seat_get_keyboard(seat: *mut wl_seat) -> *mut wl_keyboard {
    unsafe {
        marshal(
            seat.cast(),
            1,
            &raw const wl_keyboard_interface,
            wl_proxy_get_version(seat.cast()),
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}

/// Retires a keyboard after a live seat loses that capability.
///
/// # Safety
/// `keyboard` must be null or an owned live proxy whose seat global still exists.
/// This consumes the proxy exactly once. After global loss, use local destruction instead.
pub(crate) unsafe fn keyboard_release(keyboard: *mut wl_keyboard) {
    if keyboard.is_null() {
        return;
    }
    // SAFETY: caller owns the proxy; child version is inherited from wl_seat.
    let version = unsafe { wl_proxy_get_version(keyboard.cast()) };
    if let Some(opcode) = keyboard_release_opcode(version) {
        // SAFETY: verified against core wayland.xml: wl_keyboard.release is destructor
        // opcode 0, since version 3, no arguments (signature "3"). This frees the proxy too.
        unsafe { marshal_destroy(keyboard.cast(), opcode, version) };
    } else {
        // SAFETY: older keyboards have no release request.
        unsafe { proxy_destroy(keyboard.cast()) };
    }
}

fn keyboard_release_opcode(version: u32) -> Option<u32> {
    (version >= 3).then_some(0)
}

pub unsafe fn data_device_manager_get_data_device(
    manager: *mut wl_data_device_manager,
    seat: *mut wl_seat,
) -> *mut wl_data_device {
    unsafe {
        marshal(
            manager.cast(),
            1,
            &raw const wl_data_device_interface,
            wl_proxy_get_version(manager.cast()),
            &mut [
                wl_argument { o: ptr::null_mut() },
                wl_argument { o: seat.cast() },
            ],
        )
        .cast()
    }
}
pub unsafe fn data_device_manager_create_data_source(
    manager: *mut wl_data_device_manager,
) -> *mut wl_data_source {
    unsafe {
        marshal(
            manager.cast(),
            0,
            &raw const wl_data_source_interface,
            wl_proxy_get_version(manager.cast()),
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
pub unsafe fn data_device_set_selection(
    device: *mut wl_data_device,
    source: *mut wl_data_source,
    serial: u32,
) {
    unsafe {
        marshal(
            device.cast(),
            1,
            ptr::null(),
            1,
            &mut [wl_argument { o: source.cast() }, wl_argument { u: serial }],
        );
    }
}
pub unsafe fn data_offer_receive(offer: *mut wl_data_offer, mime: *const c_char, fd: i32) {
    unsafe {
        marshal(
            offer.cast(),
            1,
            ptr::null(),
            1,
            &mut [wl_argument { s: mime }, wl_argument { h: fd }],
        );
    }
}
pub unsafe fn data_source_offer(source: *mut wl_data_source, mime: *const c_char) {
    unsafe {
        marshal(
            source.cast(),
            0,
            ptr::null(),
            1,
            &mut [wl_argument { s: mime }],
        );
    }
}
/// `wl_data_device_manager.dnd_action`.
pub const WL_DND_ACTION_COPY: u32 = 1;
pub const WL_DND_ACTION_MOVE: u32 = 2;

/// Sends a request of a data object that takes no new object.
///
/// # Safety
/// `proxy` must be live, of the interface `opcode` belongs to and of a version that has it, with
/// `args` as the protocol lists them.
unsafe fn data_request(proxy: *mut c_void, opcode: u32, args: &mut [wl_argument]) {
    unsafe {
        marshal(
            proxy,
            opcode,
            ptr::null(),
            wl_proxy_get_version(proxy.cast()),
            args,
        )
    };
}

/// Tells the compositor an offer is done with, and frees its proxy. Null is ignored.
pub unsafe fn data_offer_destroy(offer: *mut wl_data_offer) {
    if !offer.is_null() {
        // SAFETY: opcode 2 is `destroy`; the caller owns this live offer.
        unsafe { marshal_destroy(offer.cast(), 2, wl_proxy_get_version(offer.cast())) };
    }
}
/// As [`data_offer_destroy`], for a source.
pub unsafe fn data_source_destroy(source: *mut wl_data_source) {
    if !source.is_null() {
        // SAFETY: opcode 1 is `destroy`; the caller owns this live source.
        unsafe { marshal_destroy(source.cast(), 1, wl_proxy_get_version(source.cast())) };
    }
}
/// As [`data_offer_destroy`], for a device, which could not say so before version 2.
pub unsafe fn data_device_release(device: *mut wl_data_device) {
    if device.is_null() {
        return;
    }
    // SAFETY: the caller owns this live device; opcode 2 is `release` since version 2.
    unsafe {
        match wl_proxy_get_version(device.cast()) {
            version if version >= 2 => marshal_destroy(device.cast(), 2, version),
            _ => proxy_destroy(device.cast()),
        }
    }
}
/// Says in which format a dragged offer would be taken here; null for not at all.
pub unsafe fn data_offer_accept(offer: *mut wl_data_offer, serial: u32, mime: *const c_char) {
    let args = &mut [wl_argument { u: serial }, wl_argument { s: mime }];
    unsafe { data_request(offer.cast(), 0, args) };
}
/// Since version 3, once a dropped offer was read.
pub unsafe fn data_offer_finish(offer: *mut wl_data_offer) {
    unsafe { data_request(offer.cast(), 3, &mut []) };
}
/// Since version 3.
pub unsafe fn data_offer_set_actions(offer: *mut wl_data_offer, actions: u32, preferred: u32) {
    let args = &mut [wl_argument { u: actions }, wl_argument { u: preferred }];
    unsafe { data_request(offer.cast(), 4, args) };
}
/// Since version 3, once and before the source is dragged.
pub unsafe fn data_source_set_actions(source: *mut wl_data_source, actions: u32) {
    unsafe { data_request(source.cast(), 2, &mut [wl_argument { u: actions }]) };
}
/// Starts a drag from the press `serial` names, with no icon of its own.
pub unsafe fn data_device_start_drag(
    device: *mut wl_data_device,
    source: *mut wl_data_source,
    origin: *mut wl_surface,
    serial: u32,
) {
    let args = &mut [
        wl_argument { o: source.cast() },
        wl_argument { o: origin.cast() },
        wl_argument { o: ptr::null_mut() },
        wl_argument { u: serial },
    ];
    unsafe { data_request(device.cast(), 0, args) };
}
#[repr(C)]
pub struct RegistryListener {
    pub global: unsafe extern "C" fn(*mut c_void, *mut wl_registry, u32, *const c_char, u32),
    pub global_remove: unsafe extern "C" fn(*mut c_void, *mut wl_registry, u32),
}
#[repr(C)]
pub struct LayerListener {
    pub configure: unsafe extern "C" fn(*mut c_void, *mut zwlr_layer_surface_v1, u32, u32, u32),
    pub closed: unsafe extern "C" fn(*mut c_void, *mut zwlr_layer_surface_v1),
}
#[repr(C)]
pub struct SurfaceListener {
    pub enter: unsafe extern "C" fn(*mut c_void, *mut wl_surface, *mut wl_output),
    pub leave: unsafe extern "C" fn(*mut c_void, *mut wl_surface, *mut wl_output),
}
#[repr(C)]
pub struct SeatListener {
    pub capabilities: unsafe extern "C" fn(*mut c_void, *mut wl_seat, u32),
    pub name: unsafe extern "C" fn(*mut c_void, *mut wl_seat, *const c_char),
}
#[repr(C)]
pub struct PointerListener {
    pub enter: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, *mut wl_surface, i32, i32),
    pub leave: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, *mut wl_surface),
    pub motion: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, i32, i32),
    pub button: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, u32, u32, u32),
    pub axis: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, u32, i32),
    pub frame: unsafe extern "C" fn(*mut c_void, *mut wl_pointer),
    pub axis_source: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32),
    pub axis_stop: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, u32),
    pub axis_discrete: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, i32),
}
#[repr(C)]
pub struct KeyboardListener {
    pub keymap: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, i32, u32),
    pub enter:
        unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, *mut wl_surface, *mut c_void),
    pub leave: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, *mut wl_surface),
    pub key: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, u32, u32, u32),
    pub modifiers: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, u32, u32, u32, u32),
    pub repeat_info: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, i32, i32),
}
#[repr(C)]
pub struct OutputListener {
    pub geometry: unsafe extern "C" fn(
        *mut c_void,
        *mut wl_output,
        i32,
        i32,
        i32,
        i32,
        i32,
        *const c_char,
        *const c_char,
        i32,
    ),
    pub mode: unsafe extern "C" fn(*mut c_void, *mut wl_output, u32, i32, i32, i32),
    pub done: unsafe extern "C" fn(*mut c_void, *mut wl_output),
    pub scale: unsafe extern "C" fn(*mut c_void, *mut wl_output, i32),
    pub name: unsafe extern "C" fn(*mut c_void, *mut wl_output, *const c_char),
    pub description: unsafe extern "C" fn(*mut c_void, *mut wl_output, *const c_char),
}
#[repr(C)]
pub struct CallbackListener {
    pub done: unsafe extern "C" fn(*mut c_void, *mut wl_callback, u32),
}
#[repr(C)]
pub struct FractionalScaleListener {
    pub preferred_scale: unsafe extern "C" fn(*mut c_void, *mut wp_fractional_scale_v1, u32),
}
#[repr(C)]
pub struct DataDeviceListener {
    pub data_offer: unsafe extern "C" fn(*mut c_void, *mut wl_data_device, *mut wl_data_offer),
    pub enter: unsafe extern "C" fn(
        *mut c_void,
        *mut wl_data_device,
        u32,
        *mut wl_surface,
        i32,
        i32,
        *mut wl_data_offer,
    ),
    pub leave: unsafe extern "C" fn(*mut c_void, *mut wl_data_device),
    pub motion: unsafe extern "C" fn(*mut c_void, *mut wl_data_device, u32, i32, i32),
    pub drop: unsafe extern "C" fn(*mut c_void, *mut wl_data_device),
    pub selection: unsafe extern "C" fn(*mut c_void, *mut wl_data_device, *mut wl_data_offer),
}
#[repr(C)]
pub struct DataOfferListener {
    pub offer: unsafe extern "C" fn(*mut c_void, *mut wl_data_offer, *const c_char),
    pub source_actions: unsafe extern "C" fn(*mut c_void, *mut wl_data_offer, u32),
    pub action: unsafe extern "C" fn(*mut c_void, *mut wl_data_offer, u32),
}
#[repr(C)]
pub struct DataSourceListener {
    pub target: unsafe extern "C" fn(*mut c_void, *mut wl_data_source, *const c_char),
    pub send: unsafe extern "C" fn(*mut c_void, *mut wl_data_source, *const c_char, i32),
    pub cancelled: unsafe extern "C" fn(*mut c_void, *mut wl_data_source),
    pub dnd_drop_performed: unsafe extern "C" fn(*mut c_void, *mut wl_data_source),
    pub dnd_finished: unsafe extern "C" fn(*mut c_void, *mut wl_data_source),
    pub action: unsafe extern "C" fn(*mut c_void, *mut wl_data_source, u32),
}
pub unsafe fn add_listener<T>(
    proxy: *mut c_void,
    listener: &T,
    data: *mut c_void,
) -> Result<(), String> {
    let result = unsafe {
        wl_proxy_add_listener(proxy.cast(), (listener as *const T).cast_mut().cast(), data)
    };
    if result == 0 {
        Ok(())
    } else {
        Err("wl_proxy_add_listener failed".into())
    }
}

#[cfg(test)]
pub(crate) mod frame_fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::timer::{POLLIN, PollFd, poll};
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::os::fd::IntoRawFd;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;
    use std::time::Duration;

    unsafe extern "C" fn count_sync_done(data: *mut c_void, _: *mut wl_callback, _: u32) {
        // SAFETY: the test keeps the stack-owned Cell live through both callback dispatches.
        if let Some(count) = unsafe { data.cast::<Cell<u32>>().as_ref() } {
            count.set(count.get() + 1);
        }
    }

    #[test]
    fn private_queue_dispatch_does_not_run_default_queue_callbacks() {
        let (client, mut server) = UnixStream::pair().expect("local Wayland socket pair");
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("bounded fake-server read");
        let (done_tx, done_rx) = mpsc::channel();
        let responder = std::thread::spawn(move || {
            // wl_display.sync is opcode 0 with a single new_id (12 bytes). The callback's
            // done event is opcode 0 with one uint (12 bytes), as in core wayland.xml.
            let mut requests = [0_u8; 24];
            server.read_exact(&mut requests).expect("two sync requests");
            let mut events = Vec::with_capacity(24);
            for request in requests.as_chunks::<12>().0 {
                assert_eq!(u32::from_ne_bytes(request[0..4].try_into().unwrap()), 1);
                assert_eq!(
                    u32::from_ne_bytes(request[4..8].try_into().unwrap()),
                    12 << 16
                );
                events.extend_from_slice(&request[8..12]);
                events.extend_from_slice(&(12_u32 << 16).to_ne_bytes());
                events.extend_from_slice(&0_u32.to_ne_bytes());
            }
            server.write_all(&events).expect("two ordered done events");
            // Keep the connection live until the client has dispatched both queues.
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
        });

        // SAFETY: libwayland takes ownership of the newly transferred client descriptor.
        let display = unsafe { wl_display_connect_to_fd(client.into_raw_fd()) };
        assert!(!display.is_null());
        // SAFETY: the display outlives the queue and every proxy assigned to it.
        let queue = unsafe { EventQueue::new(display) }.expect("private Wayland queue");
        // SAFETY: both callbacks are created on the live display, and neither is dispatched yet.
        let ordinary = unsafe { display_sync(display) };
        let private = unsafe { display_sync(display) };
        assert!(!ordinary.is_null() && !private.is_null());
        // SAFETY: the private callback is live and will be destroyed before the queue.
        unsafe { queue.assign(private.cast()) };
        let listener = CallbackListener {
            done: count_sync_done,
        };
        let ordinary_count = Cell::new(0_u32);
        let private_count = Cell::new(0_u32);
        // SAFETY: both listener data pointers refer to live local Cells through dispatch.
        unsafe {
            add_listener(
                ordinary.cast(),
                &listener,
                (&raw const ordinary_count).cast_mut().cast(),
            )
            .expect("ordinary listener");
            add_listener(
                private.cast(),
                &listener,
                (&raw const private_count).cast_mut().cast(),
            )
            .expect("private listener");
            assert_eq!(queue.prepare_read(), 0);
            assert!(wl_display_flush(display) >= 0);
        }
        let mut fd = PollFd {
            // SAFETY: the display remains live throughout this bounded poll.
            fd: unsafe { wl_display_get_fd(display) },
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: poll receives one live descriptor and a valid mutable PollFd.
        assert_eq!(unsafe { poll(&mut fd, 1, 1000) }, 1);
        assert_ne!(fd.revents & POLLIN, 0);
        // SAFETY: this matches the successful prepare_read above; only the private queue is
        // dispatched, while the ordinary event stays pending on libwayland's default queue.
        unsafe {
            assert_eq!(wl_display_read_events(display), 0);
            assert_eq!(queue.dispatch_pending(), 1);
        }
        assert_eq!(private_count.get(), 1);
        assert_eq!(ordinary_count.get(), 0);
        // SAFETY: dispatch the still-live default queue before destroying its callback proxy.
        assert_eq!(unsafe { wl_display_dispatch_pending(display) }, 1);
        assert_eq!(ordinary_count.get(), 1);
        // SAFETY: both callback proxies are owned by this test; destroy them before the private
        // queue, and disconnect the display only after the queue has been dropped.
        unsafe {
            proxy_destroy(private.cast());
            proxy_destroy(ordinary.cast());
        }
        drop(queue);
        // SAFETY: no client proxies or queues remain on the display.
        unsafe { wl_display_disconnect(display) };
        done_tx.send(()).expect("fake server still waiting");
        responder.join().expect("fake server completed");
    }

    #[test]
    fn paired_scaling_destructors_match_existing_protocol_metadata() {
        for interface in [&WP_VIEWPORT_INTERFACE, &WP_FRACTIONAL_SCALE_V1_INTERFACE] {
            assert_eq!(interface.version, 1);
            // SAFETY: static protocol tables contain at least their opcode-zero destructor.
            unsafe {
                let request = &*interface.methods;
                assert_eq!(CStr::from_ptr(request.name), c"destroy");
                assert_eq!(CStr::from_ptr(request.signature), c"");
            }
        }
        // SAFETY: null consumption is explicitly allowed and issues no native request.
        unsafe {
            viewport_destroy(ptr::null_mut());
            fractional_scale_destroy(ptr::null_mut());
        }
    }

    #[test]
    fn keyboard_release_is_versioned_and_matches_the_core_interface() {
        assert_eq!(keyboard_release_opcode(1), None);
        assert_eq!(keyboard_release_opcode(2), None);
        for version in [3, 5, 11] {
            assert_eq!(keyboard_release_opcode(version), Some(0));
        }
        // SAFETY: immutable libwayland metadata, no proxy or display connection.
        unsafe {
            let interface = &wl_keyboard_interface;
            assert!(interface.method_count >= 1);
            let release = &*interface
                .methods
                .add(keyboard_release_opcode(3).unwrap() as usize);
            assert_eq!(std::ffi::CStr::from_ptr(release.name), c"release");
            assert_eq!(std::ffi::CStr::from_ptr(release.signature), c"3");
            keyboard_release(ptr::null_mut());
        }
    }

    #[test]
    fn pointer_release_is_versioned_and_matches_the_core_interface() {
        assert_eq!(pointer_release_opcode(1), None);
        assert_eq!(pointer_release_opcode(2), None);
        for version in [3, 5, 11] {
            assert_eq!(pointer_release_opcode(version), Some(1));
        }
        // SAFETY: libwayland's immutable core interface exports its two request descriptors;
        // no display connection, proxy allocation or protocol request occurs in this test.
        unsafe {
            let interface = &wl_pointer_interface;
            assert!(interface.method_count >= 2);
            let release = &*interface
                .methods
                .add(pointer_release_opcode(3).unwrap() as usize);
            assert_eq!(std::ffi::CStr::from_ptr(release.name), c"release");
            assert_eq!(std::ffi::CStr::from_ptr(release.signature), c"3");
            pointer_release(ptr::null_mut());
        }
    }

    #[test]
    fn cursor_shape_protocol_metadata_matches_version_one() {
        // SAFETY: interface names are static NUL-terminated protocol strings.
        let manager_name = unsafe { CStr::from_ptr(WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE.name) };
        // SAFETY: interface names are static NUL-terminated protocol strings.
        let device_name = unsafe { CStr::from_ptr(WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE.name) };

        assert_eq!(manager_name.to_bytes(), b"wp_cursor_shape_manager_v1");
        assert_eq!(WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE.version, 1);
        assert_eq!(WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE.method_count, 2);
        assert_eq!(device_name.to_bytes(), b"wp_cursor_shape_device_v1");
        assert_eq!(WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE.version, 1);
        assert_eq!(WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE.method_count, 2);

        // SAFETY: each interface owns exactly `method_count` static messages.
        let manager_methods = unsafe {
            std::slice::from_raw_parts(
                WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE.methods,
                WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE.method_count as usize,
            )
        };
        // SAFETY: each interface owns exactly `method_count` static messages.
        let device_methods = unsafe {
            std::slice::from_raw_parts(
                WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE.methods,
                WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE.method_count as usize,
            )
        };
        // SAFETY: protocol method metadata uses static NUL-terminated strings.
        let manager_request = unsafe { CStr::from_ptr(manager_methods[1].name) };
        // SAFETY: protocol method metadata uses static NUL-terminated strings.
        let manager_signature = unsafe { CStr::from_ptr(manager_methods[1].signature) };
        // SAFETY: protocol method metadata uses static NUL-terminated strings.
        let device_request = unsafe { CStr::from_ptr(device_methods[1].name) };
        // SAFETY: protocol method metadata uses static NUL-terminated strings.
        let device_signature = unsafe { CStr::from_ptr(device_methods[1].signature) };
        assert_eq!(manager_request.to_bytes(), b"get_pointer");
        assert_eq!(manager_signature.to_bytes(), b"no");
        // SAFETY: protocol method metadata uses static NUL-terminated strings.
        let device_destroy = unsafe { CStr::from_ptr(device_methods[0].name) };
        assert_eq!(device_request.to_bytes(), b"set_shape");
        assert_eq!(device_signature.to_bytes(), b"uu");
        assert_eq!(device_destroy.to_bytes(), b"destroy");
    }

    #[test]
    fn cursor_shape_default_is_protocol_default_arrow() {
        assert_eq!(WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT, 1);
    }

    #[test]
    fn cursor_shape_pointer_matches_the_protocol_entry() {
        assert_eq!(WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER, 4);
    }

    #[test]
    fn cursor_shape_text_matches_the_protocol_entry() {
        assert_eq!(WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT, 9);
    }

    /// `(name, signature)` pairs, in declaration order, which is what an opcode is.
    type Messages = Vec<(String, String)>;

    /// Reads one interface's requests and events back out of the protocol XML text, in
    /// declaration order, as `(name, signature)` pairs the way libwayland spells them.
    ///
    /// A bounded hand parser rather than an XML library: the file is a fixed upstream artefact
    /// and this project ships no third-party crates. Anything it cannot read is a failure
    /// naming the interface, never a skip: a check that passes on an unreadable file is no check.
    fn protocol_messages(xml: &str, interface: &str) -> (Messages, Messages) {
        parse_protocol_messages(xml, interface)
            .unwrap_or_else(|| panic!("cannot read {interface} out of the vendored protocol XML"))
    }

    fn parse_protocol_messages(xml: &str, interface: &str) -> Option<(Messages, Messages)> {
        let start = xml.find(&format!("<interface name=\"{interface}\""))?;
        let body = &xml[start..];
        let end = body.find("</interface>")?;
        let body = &body[..end];
        let mut requests = Vec::new();
        let mut events = Vec::new();
        let mut rest = body;
        while let Some(open) = rest.find('<') {
            let tag = &rest[open + 1..];
            let is_request = tag.starts_with("request ");
            let is_event = tag.starts_with("event ");
            if !is_request && !is_event {
                rest = &rest[open + 1..];
                continue;
            }
            let close = tag.find(&format!(
                "</{}>",
                if is_request { "request" } else { "event" }
            ));
            let self_closing = tag.find("/>").filter(|at| tag[..*at].find('>').is_none());
            let element_end = match (close, self_closing) {
                (_, Some(at)) => at + 2,
                (Some(at), None) => at,
                (None, None) => return None,
            };
            let element = &tag[..element_end];
            let name = attribute(element, "name")?;
            let mut signature = String::new();
            let mut args = element;
            while let Some(at) = args.find("<arg ") {
                let arg = &args[at..];
                let arg_end = arg.find("/>")?;
                let arg = &arg[..arg_end];
                let kind = attribute(arg, "type")?;
                if attribute(arg, "allow-null").as_deref() == Some("true") {
                    signature.push('?');
                }
                signature.push(match kind.as_str() {
                    "int" => 'i',
                    "uint" => 'u',
                    "fixed" => 'f',
                    "string" => 's',
                    "object" => 'o',
                    "new_id" => 'n',
                    "array" => 'a',
                    "fd" => 'h',
                    _ => return None,
                });
                args = &args[at + arg_end..];
            }
            if is_request {
                requests.push((name, signature));
            } else {
                events.push((name, signature));
            }
            rest = &rest[open + 1 + element_end..];
        }
        Some((requests, events))
    }

    fn attribute(element: &str, key: &str) -> Option<String> {
        let at = element.find(&format!("{key}=\""))?;
        let value = &element[at + key.len() + 2..];
        let end = value.find('"')?;
        Some(value[..end].to_owned())
    }

    /// The metadata in `interface` as the same `(name, signature)` pairs.
    fn metadata_messages(interface: &wl_interface) -> (Messages, Messages) {
        let read = |messages: *const wl_message, count: i32| -> Messages {
            if messages.is_null() {
                return Vec::new();
            }
            // SAFETY: each interface owns exactly `count` static messages.
            let messages = unsafe { std::slice::from_raw_parts(messages, count as usize) };
            messages
                .iter()
                .map(|message| {
                    // SAFETY: protocol method metadata uses static NUL-terminated strings.
                    let name = unsafe { CStr::from_ptr(message.name) };
                    // SAFETY: protocol method metadata uses static NUL-terminated strings.
                    let signature = unsafe { CStr::from_ptr(message.signature) };
                    (
                        name.to_string_lossy().into_owned(),
                        signature.to_string_lossy().into_owned(),
                    )
                })
                .collect()
        };
        (
            read(interface.methods, interface.method_count),
            read(interface.events, interface.event_count),
        )
    }

    /// The three session-lock interfaces against the upstream XML vendored under `protocols/`.
    /// Positional opcodes are the whole risk of hand-written metadata, so the comparison is the
    /// ordered list, not a set; and the file travels with the repository so the comparison runs
    /// on every machine rather than only where wayland-protocols happens to be installed.
    /// The numbers written here against the table libwayland itself marshals by.
    #[test]
    fn data_device_requests_and_events_are_where_the_library_has_them() {
        let names = |messages: *const wl_message, count: i32| -> Vec<String> {
            (0..count as usize)
                // SAFETY: libwayland's own static table, of the length it declares.
                .map(|at| unsafe { CStr::from_ptr((*messages.add(at)).name) })
                .map(|name| name.to_string_lossy().into_owned())
                .collect()
        };
        let table = |interface: &wl_interface| {
            (
                names(interface.methods, interface.method_count),
                names(interface.events, interface.event_count),
            )
        };
        // SAFETY: immutable statics of the library this links.
        let (offer, source, device) = unsafe {
            (
                table(&wl_data_offer_interface),
                table(&wl_data_source_interface),
                table(&wl_data_device_interface),
            )
        };
        let requests = ["accept", "receive", "destroy", "finish", "set_actions"];
        assert_eq!(offer.0, requests);
        assert_eq!(offer.1, ["offer", "source_actions", "action"]);
        assert_eq!(source.0, ["offer", "destroy", "set_actions"]);
        let events = [
            "target",
            "send",
            "cancelled",
            "dnd_drop_performed",
            "dnd_finished",
            "action",
        ];
        assert_eq!(source.1, events);
        assert_eq!(device.0, ["start_drag", "set_selection", "release"]);
        let events = [
            "data_offer",
            "enter",
            "leave",
            "motion",
            "drop",
            "selection",
        ];
        assert_eq!(device.1, events);
        let events = |size: usize| size / size_of::<usize>();
        assert_eq!(events(size_of::<DataOfferListener>()), offer.1.len());
        assert_eq!(events(size_of::<DataSourceListener>()), source.1.len());
        assert_eq!(events(size_of::<DataDeviceListener>()), device.1.len());
    }

    #[test]
    fn session_lock_protocol_metadata_matches_the_vendored_xml() {
        const XML: &str = include_str!("../../protocols/ext-session-lock-v1.xml");
        for (interface, metadata) in [
            (
                "ext_session_lock_manager_v1",
                &EXT_SESSION_LOCK_MANAGER_V1_INTERFACE,
            ),
            ("ext_session_lock_v1", &EXT_SESSION_LOCK_V1_INTERFACE),
            (
                "ext_session_lock_surface_v1",
                &EXT_SESSION_LOCK_SURFACE_V1_INTERFACE,
            ),
        ] {
            // SAFETY: interface names are static NUL-terminated protocol strings.
            let name = unsafe { CStr::from_ptr(metadata.name) };
            assert_eq!(name.to_bytes(), interface.as_bytes());
            assert_eq!(metadata.version, 1);
            assert_eq!(
                metadata_messages(metadata),
                protocol_messages(XML, interface),
                "{interface}"
            );
        }
    }

    /// The tables indexed by the very constants the wrappers send, so the number a wrapper
    /// marshals is the entry the XML test just proved, not a literal that happens to agree.
    #[test]
    fn session_lock_wrappers_send_the_opcodes_the_tables_name() {
        let (manager, _) = metadata_messages(&EXT_SESSION_LOCK_MANAGER_V1_INTERFACE);
        let (lock, lock_events) = metadata_messages(&EXT_SESSION_LOCK_V1_INTERFACE);
        let (surface, surface_events) = metadata_messages(&EXT_SESSION_LOCK_SURFACE_V1_INTERFACE);
        let at = |messages: &Messages, opcode: u32| messages[opcode as usize].clone();
        assert_eq!(
            at(&manager, SESSION_LOCK_MANAGER_DESTROY_OPCODE).0,
            "destroy"
        );
        assert_eq!(
            at(&manager, SESSION_LOCK_MANAGER_LOCK_OPCODE),
            ("lock".to_owned(), "n".to_owned())
        );
        assert_eq!(at(&lock, SESSION_LOCK_DESTROY_OPCODE).0, "destroy");
        assert_eq!(
            at(&lock, SESSION_LOCK_GET_LOCK_SURFACE_OPCODE),
            ("get_lock_surface".to_owned(), "noo".to_owned())
        );
        assert_eq!(
            at(&lock, SESSION_LOCK_UNLOCK_AND_DESTROY_OPCODE).0,
            "unlock_and_destroy"
        );
        assert_eq!(lock_events[0].0, "locked");
        assert_eq!(lock_events[1].0, "finished");
        assert_eq!(
            at(&surface, SESSION_LOCK_SURFACE_DESTROY_OPCODE).0,
            "destroy"
        );
        assert_eq!(
            at(&surface, SESSION_LOCK_SURFACE_ACK_CONFIGURE_OPCODE),
            ("ack_configure".to_owned(), "u".to_owned())
        );
        assert_eq!(
            surface_events[0],
            ("configure".to_owned(), "uuu".to_owned())
        );
    }

    /// The three xdg-shell interfaces against the upstream XML vendored under `protocols/`.
    #[test]
    fn xdg_shell_protocol_metadata_matches_the_vendored_xml() {
        const XML: &str = include_str!("../../protocols/xdg-shell.xml");
        for (interface, metadata) in [
            ("xdg_wm_base", &XDG_WM_BASE_INTERFACE),
            ("xdg_surface", &XDG_SURFACE_INTERFACE),
            ("xdg_toplevel", &XDG_TOPLEVEL_INTERFACE),
        ] {
            // SAFETY: interface names are static NUL-terminated protocol strings.
            let name = unsafe { CStr::from_ptr(metadata.name) };
            assert_eq!(name.to_bytes(), interface.as_bytes());
            assert_eq!(metadata.version, 7);
            assert_eq!(
                metadata_messages(metadata),
                protocol_messages(XML, interface),
                "{interface}"
            );
        }
    }

    /// The tables indexed by the constants the wrappers send, as the session-lock test does.
    #[test]
    fn xdg_shell_wrappers_send_the_opcodes_the_tables_name() {
        let (base, base_events) = metadata_messages(&XDG_WM_BASE_INTERFACE);
        let (surface, surface_events) = metadata_messages(&XDG_SURFACE_INTERFACE);
        let (toplevel, toplevel_events) = metadata_messages(&XDG_TOPLEVEL_INTERFACE);
        for (messages, opcode, name) in [
            (&base, XDG_WM_BASE_GET_XDG_SURFACE_OPCODE, "get_xdg_surface"),
            (&base, XDG_WM_BASE_PONG_OPCODE, "pong"),
            (&surface, XDG_SURFACE_GET_TOPLEVEL_OPCODE, "get_toplevel"),
            (&surface, XDG_SURFACE_ACK_CONFIGURE_OPCODE, "ack_configure"),
            (&toplevel, XDG_TOPLEVEL_SET_TITLE_OPCODE, "set_title"),
            (&toplevel, XDG_TOPLEVEL_SET_APP_ID_OPCODE, "set_app_id"),
            (&toplevel, XDG_TOPLEVEL_SET_MIN_SIZE_OPCODE, "set_min_size"),
        ] {
            assert_eq!(messages[opcode as usize].0, name);
        }
        // The listener structs are positional too, and hold only what version 1 sends.
        assert_eq!(base_events[0].0, "ping");
        assert_eq!(surface_events[0].0, "configure");
        assert_eq!(toplevel_events[0].0, "configure");
        assert_eq!(toplevel_events[1].0, "close");
    }

    /// The two idle-notify interfaces against the upstream XML vendored under `protocols/`.
    ///
    /// Both tables carry every request the XML declares, including the one this shell never
    /// sends: an opcode is a position, so a table that left out a request it does not use would
    /// misnumber every request after it.
    #[test]
    fn idle_notify_protocol_metadata_matches_the_vendored_xml() {
        const XML: &str = include_str!("../../protocols/ext-idle-notify-v1.xml");
        for (interface, metadata) in [
            ("ext_idle_notifier_v1", &EXT_IDLE_NOTIFIER_V1_INTERFACE),
            (
                "ext_idle_notification_v1",
                &EXT_IDLE_NOTIFICATION_V1_INTERFACE,
            ),
        ] {
            // SAFETY: interface names are static NUL-terminated protocol strings.
            let name = unsafe { CStr::from_ptr(metadata.name) };
            assert_eq!(name.to_bytes(), interface.as_bytes());
            assert_eq!(metadata.version, 2);
            assert_eq!(
                metadata_messages(metadata),
                protocol_messages(XML, interface),
                "{interface}"
            );
        }
    }

    /// The tables indexed by the constants the wrappers send, as the session-lock test does.
    #[test]
    fn idle_notify_wrappers_send_the_opcodes_the_tables_name() {
        let (notifier, _) = metadata_messages(&EXT_IDLE_NOTIFIER_V1_INTERFACE);
        let (notification, events) = metadata_messages(&EXT_IDLE_NOTIFICATION_V1_INTERFACE);
        let at = |messages: &Messages, opcode: u32| messages[opcode as usize].clone();
        // Position 0 has no wrapper: the only way this shell loses the notifier is the
        // compositor removing the global, and a removed global is destroyed locally rather than
        // sent a request. It is asserted anyway, because everything after it is numbered by it.
        assert_eq!(notifier[0].0, "destroy");
        assert_eq!(
            at(&notifier, IDLE_NOTIFIER_GET_IDLE_NOTIFICATION_OPCODE),
            ("get_idle_notification".to_owned(), "nuo".to_owned())
        );
        assert_eq!(
            at(&notification, IDLE_NOTIFICATION_DESTROY_OPCODE).0,
            "destroy"
        );
        assert_eq!(events[0].0, "idled");
        assert_eq!(events[1].0, "resumed");
    }

    /// What the one argument-carrying idle wrapper puts on the wire, slot by slot.
    #[test]
    fn the_idle_notification_request_marshals_its_arguments_in_signature_order() {
        let seat = std::ptr::NonNull::<wl_seat>::dangling().as_ptr();
        let args = idle_notifier_get_idle_notification_args(600_000, seat);

        // SAFETY: every union field read was the one the helper initialised.
        unsafe {
            assert!(args[0].o.is_null(), "the new id is filled in by libwayland");
            assert_eq!(args[1].u, 600_000);
            assert_eq!(args[2].o, seat.cast());
        }
    }

    /// A name the XML does not carry is a failure, not a quietly empty comparison.
    #[test]
    #[should_panic(expected = "cannot read ext_session_lock_nowhere_v1")]
    fn an_interface_missing_from_the_vendored_xml_fails_the_check() {
        protocol_messages(
            include_str!("../../protocols/ext-session-lock-v1.xml"),
            "ext_session_lock_nowhere_v1",
        );
    }

    /// What the three argument-carrying wrappers put on the wire, slot by slot, the way the
    /// layer-surface test below does: a wrong order or a filled new_id is a protocol error.
    #[test]
    fn session_lock_requests_marshal_their_arguments_in_signature_order() {
        let surface = std::ptr::NonNull::<wl_surface>::dangling().as_ptr();
        let output = std::ptr::NonNull::<wl_output>::dangling().as_ptr();
        let lock_args = session_lock_manager_lock_args();
        let surface_args = session_lock_get_lock_surface_args(surface, output);
        let ack_args = session_lock_surface_ack_configure_args(7);

        // SAFETY: every union field read was the one the helper initialised.
        unsafe {
            assert!(lock_args[0].o.is_null());
            assert!(surface_args[0].o.is_null());
            assert_eq!(surface_args[1].o, surface.cast());
            assert_eq!(surface_args[2].o, output.cast());
            assert_eq!(ack_args[0].u, 7);
        }
    }

    #[test]
    fn layer_surface_request_marshals_new_id_surface_output_layer_and_namespace() {
        let surface = std::ptr::NonNull::<wl_surface>::dangling().as_ptr();
        let output = std::ptr::NonNull::<wl_output>::dangling().as_ptr();
        let args = layer_surface_request_args(surface, output, 2);

        // SAFETY: Every union field was initialized by layer_surface_request_args.
        unsafe {
            assert!(args[0].o.is_null());
            assert_eq!(args[1].o, surface.cast());
            assert_eq!(args[2].o, output.cast());
            assert_eq!(args[3].u, 2);
            assert_eq!(CStr::from_ptr(args[4].s).to_bytes(), b"rhyven");
        }
    }

    /// Reads the `types` slot names for one message, asserting a non-null `types` table.
    fn message_type_names(message: &wl_message) -> Vec<Option<String>> {
        assert!(
            !message.types.is_null(),
            "wl_message.types must never be null"
        );
        // SAFETY: `signature` is a static NUL-terminated Wayland signature string.
        let signature = unsafe { CStr::from_ptr(message.signature) }.to_bytes();
        let count = signature_arg_count(signature);
        // SAFETY: `message` asserts at compile time that `types` backs at least `count` slots.
        let slots = unsafe { std::slice::from_raw_parts(message.types, count) };
        let mut arg_kinds = signature
            .iter()
            .copied()
            .filter(|byte| matches!(byte, b'i' | b'u' | b'f' | b's' | b'o' | b'n' | b'a' | b'h'));
        slots
            .iter()
            .map(|slot| {
                let kind = arg_kinds.next().expect("slot matches signature argument");
                if !matches!(kind, b'o' | b'n') {
                    assert!(
                        slot.is_null(),
                        "primitive signature slot must hold a null wl_interface pointer"
                    );
                    return None;
                }
                if slot.is_null() {
                    return None;
                }
                // SAFETY: non-null entries point to immutable static `wl_interface` descriptors.
                let name = unsafe { CStr::from_ptr((**slot).name) };
                Some(name.to_string_lossy().into_owned())
            })
            .collect()
    }

    fn protocol_message_types(xml: &str, interface: &str) -> Vec<(String, Vec<Option<String>>)> {
        let start = xml
            .find(&format!("<interface name=\"{interface}\""))
            .unwrap_or_else(|| panic!("cannot read {interface} out of the vendored protocol XML"));
        let body = &xml[start..];
        let end = body
            .find("</interface>")
            .expect("interface tag closes in XML");
        let mut rest = &body[..end];
        let mut requests = Vec::new();
        let mut events = Vec::new();
        while let Some(open) = rest.find('<') {
            let tag = &rest[open + 1..];
            let is_request = tag.starts_with("request ");
            let is_event = tag.starts_with("event ");
            if !is_request && !is_event {
                rest = &rest[open + 1..];
                continue;
            }
            let close = tag.find(&format!(
                "</{}>",
                if is_request { "request" } else { "event" }
            ));
            let self_closing = tag.find("/>").filter(|at| !tag[..*at].contains('>'));
            let element_end = match (close, self_closing) {
                (_, Some(at)) => at + 2,
                (Some(at), None) => at,
                (None, None) => panic!("unterminated message tag in {interface}"),
            };
            let element = &tag[..element_end];
            let name = attribute(element, "name").expect("message name");
            let mut types = Vec::new();
            let mut args = element;
            while let Some(at) = args.find("<arg ") {
                let arg = &args[at..];
                let arg_end = arg.find("/>").expect("arg tag closes");
                let arg = &arg[..arg_end];
                types.push(attribute(arg, "interface"));
                args = &args[at + arg_end..];
            }
            if is_request {
                requests.push((name, types));
            } else {
                events.push((name, types));
            }
            rest = &rest[open + 1 + element_end..];
        }
        requests.extend(events);
        requests
    }

    #[test]
    fn all_handwritten_interfaces_have_valid_message_types() {
        let interfaces: [&wl_interface; 15] = [
            &ZWLR_LAYER_SHELL_V1_INTERFACE,
            &ZWLR_LAYER_SURFACE_V1_INTERFACE,
            &HYPRLAND_FOCUS_GRAB_MANAGER_V1_INTERFACE,
            &HYPRLAND_FOCUS_GRAB_V1_INTERFACE,
            &WP_VIEWPORTER_INTERFACE,
            &WP_VIEWPORT_INTERFACE,
            &WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
            &WP_FRACTIONAL_SCALE_V1_INTERFACE,
            &WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
            &WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE,
            &EXT_SESSION_LOCK_MANAGER_V1_INTERFACE,
            &EXT_SESSION_LOCK_V1_INTERFACE,
            &EXT_SESSION_LOCK_SURFACE_V1_INTERFACE,
            &EXT_IDLE_NOTIFIER_V1_INTERFACE,
            &EXT_IDLE_NOTIFICATION_V1_INTERFACE,
        ];

        let mut object_slots = Vec::new();
        for interface in interfaces {
            // SAFETY: every interface name is a static NUL-terminated string.
            let interface_name = unsafe { CStr::from_ptr(interface.name) }
                .to_string_lossy()
                .into_owned();
            for (ptr, count) in [
                (interface.methods, interface.method_count),
                (interface.events, interface.event_count),
            ] {
                if ptr.is_null() {
                    assert_eq!(count, 0, "{interface_name} null table with nonzero count");
                    continue;
                }
                // SAFETY: static interface descriptor owns `count` message entries.
                let messages = unsafe { std::slice::from_raw_parts(ptr, count as usize) };
                for entry in messages {
                    // SAFETY: message name is a static NUL-terminated string.
                    let message_name = unsafe { CStr::from_ptr(entry.name) }
                        .to_string_lossy()
                        .into_owned();
                    let types = message_type_names(entry);
                    if types.iter().any(Option::is_some) || message_name == "get_popup" {
                        object_slots.push((interface_name.clone(), message_name, types));
                    }
                }
            }
        }

        let expected: Vec<(&str, &str, Vec<Option<&str>>)> = vec![
            (
                "zwlr_layer_shell_v1",
                "get_layer_surface",
                vec![
                    Some("zwlr_layer_surface_v1"),
                    Some("wl_surface"),
                    Some("wl_output"),
                    None,
                    None,
                ],
            ),
            ("zwlr_layer_surface_v1", "get_popup", vec![None]),
            (
                "hyprland_focus_grab_manager_v1",
                "create_grab",
                vec![Some("hyprland_focus_grab_v1")],
            ),
            (
                "hyprland_focus_grab_v1",
                "add_surface",
                vec![Some("wl_surface")],
            ),
            (
                "hyprland_focus_grab_v1",
                "remove_surface",
                vec![Some("wl_surface")],
            ),
            (
                "wp_viewporter",
                "get_viewport",
                vec![Some("wp_viewport"), Some("wl_surface")],
            ),
            (
                "wp_fractional_scale_manager_v1",
                "get_fractional_scale",
                vec![Some("wp_fractional_scale_v1"), Some("wl_surface")],
            ),
            (
                "wp_cursor_shape_manager_v1",
                "get_pointer",
                vec![Some("wp_cursor_shape_device_v1"), Some("wl_pointer")],
            ),
            (
                "ext_session_lock_manager_v1",
                "lock",
                vec![Some("ext_session_lock_v1")],
            ),
            (
                "ext_session_lock_v1",
                "get_lock_surface",
                vec![
                    Some("ext_session_lock_surface_v1"),
                    Some("wl_surface"),
                    Some("wl_output"),
                ],
            ),
            (
                "ext_idle_notifier_v1",
                "get_idle_notification",
                vec![Some("ext_idle_notification_v1"), None, Some("wl_seat")],
            ),
            (
                "ext_idle_notifier_v1",
                "get_input_idle_notification",
                vec![Some("ext_idle_notification_v1"), None, Some("wl_seat")],
            ),
        ];

        let actual: Vec<(&str, &str, Vec<Option<&str>>)> = object_slots
            .iter()
            .map(|(iface, msg, types)| {
                (
                    iface.as_str(),
                    msg.as_str(),
                    types.iter().map(Option::as_deref).collect(),
                )
            })
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn vendored_xml_object_argument_types_match_interface_tables() {
        let cases: [(&str, &str, &wl_interface); 5] = [
            (
                include_str!("../../protocols/ext-session-lock-v1.xml"),
                "ext_session_lock_manager_v1",
                &EXT_SESSION_LOCK_MANAGER_V1_INTERFACE,
            ),
            (
                include_str!("../../protocols/ext-session-lock-v1.xml"),
                "ext_session_lock_v1",
                &EXT_SESSION_LOCK_V1_INTERFACE,
            ),
            (
                include_str!("../../protocols/ext-session-lock-v1.xml"),
                "ext_session_lock_surface_v1",
                &EXT_SESSION_LOCK_SURFACE_V1_INTERFACE,
            ),
            (
                include_str!("../../protocols/ext-idle-notify-v1.xml"),
                "ext_idle_notifier_v1",
                &EXT_IDLE_NOTIFIER_V1_INTERFACE,
            ),
            (
                include_str!("../../protocols/ext-idle-notify-v1.xml"),
                "ext_idle_notification_v1",
                &EXT_IDLE_NOTIFICATION_V1_INTERFACE,
            ),
        ];
        for (xml, name, interface) in cases {
            let mut actual = Vec::new();
            for (ptr, count) in [
                (interface.methods, interface.method_count),
                (interface.events, interface.event_count),
            ] {
                if ptr.is_null() {
                    continue;
                }
                // SAFETY: static interface descriptor owns `count` message entries.
                let messages = unsafe { std::slice::from_raw_parts(ptr, count as usize) };
                for entry in messages {
                    // SAFETY: message name is a static NUL-terminated string.
                    let msg = unsafe { CStr::from_ptr(entry.name) }
                        .to_string_lossy()
                        .into_owned();
                    actual.push((msg, message_type_names(entry)));
                }
            }
            assert_eq!(actual, protocol_message_types(xml, name), "{name}");
        }
    }

    #[test]
    fn handwritten_protocol_marshaling_survives_wayland_debug() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "platform::wayland::tests::wayland_debug_marshal_fixture",
            ])
            .env("WAYLAND_DEBUG", "1")
            .env("RHYVEN_WAYLAND_DEBUG_FIXTURE", "1")
            .output()
            .expect("WAYLAND_DEBUG fixture runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "marshaling under WAYLAND_DEBUG=1 failed ({}): {stderr}",
            output.status
        );
        for expected in [
            "zwlr_layer_surface_v1",
            "hyprland_focus_grab_v1",
            "wp_viewport",
            "wp_fractional_scale_v1",
            "wp_cursor_shape_device_v1",
            "ext_session_lock_v1",
            "ext_session_lock_surface_v1",
            "ext_idle_notification_v1",
        ] {
            assert!(
                stderr.contains(expected),
                "expected {expected} in WAYLAND_DEBUG output, got:\n{stderr}"
            );
        }
    }

    #[test]
    fn wayland_debug_marshal_fixture() {
        if std::env::var_os("RHYVEN_WAYLAND_DEBUG_FIXTURE").is_none() {
            return;
        }
        let (client, _server) = UnixStream::pair().expect("local Wayland socket pair");
        // SAFETY: libwayland takes ownership of the client socket descriptor and every proxy
        // below is created and destroyed before `wl_display_disconnect`.
        unsafe {
            let display = wl_display_connect_to_fd(client.into_raw_fd());
            assert!(!display.is_null());
            let registry = display_get_registry(display);
            let compositor: *mut wl_compositor = registry_bind(
                registry,
                1,
                c"wl_compositor".as_ptr(),
                4,
                &raw const wl_compositor_interface,
            )
            .cast();
            let output: *mut wl_output = registry_bind(
                registry,
                2,
                c"wl_output".as_ptr(),
                4,
                &raw const wl_output_interface,
            )
            .cast();
            let seat: *mut wl_seat = registry_bind(
                registry,
                3,
                c"wl_seat".as_ptr(),
                5,
                &raw const wl_seat_interface,
            )
            .cast();
            let layer_shell: *mut zwlr_layer_shell_v1 = registry_bind(
                registry,
                4,
                c"zwlr_layer_shell_v1".as_ptr(),
                4,
                &raw const ZWLR_LAYER_SHELL_V1_INTERFACE,
            )
            .cast();
            let grab_manager: *mut hyprland_focus_grab_manager_v1 = registry_bind(
                registry,
                5,
                c"hyprland_focus_grab_manager_v1".as_ptr(),
                1,
                &raw const HYPRLAND_FOCUS_GRAB_MANAGER_V1_INTERFACE,
            )
            .cast();
            let viewporter: *mut wp_viewporter = registry_bind(
                registry,
                6,
                c"wp_viewporter".as_ptr(),
                1,
                &raw const WP_VIEWPORTER_INTERFACE,
            )
            .cast();
            let fractional_manager: *mut wp_fractional_scale_manager_v1 = registry_bind(
                registry,
                7,
                c"wp_fractional_scale_manager_v1".as_ptr(),
                1,
                &raw const WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
            )
            .cast();
            let cursor_manager: *mut wp_cursor_shape_manager_v1 = registry_bind(
                registry,
                8,
                c"wp_cursor_shape_manager_v1".as_ptr(),
                1,
                &raw const WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
            )
            .cast();
            let lock_manager = session_lock_manager_bind(registry, 9);
            let idle_notifier = idle_notifier_bind(registry, 10, EXT_IDLE_NOTIFIER_V1_VERSION);

            let surface = compositor_create_surface(compositor);
            let pointer = seat_get_pointer(seat);

            let layer_surface = layer_shell_get_surface(layer_shell, surface, output, 2, 4);
            layer_set_size(layer_surface, 100, 32);
            let grab = focus_grab_create(grab_manager);
            focus_grab_add_surface(grab, surface);
            focus_grab_commit(grab);
            let viewport = viewporter_get_viewport(viewporter, surface);
            viewport_set_destination(viewport, 100, 32);
            let fractional =
                fractional_scale_manager_get_fractional_scale(fractional_manager, surface);
            let cursor_device = cursor_shape_manager_get_pointer(cursor_manager, pointer);
            cursor_shape_device_set_shape(
                cursor_device,
                1,
                WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT,
            );
            let lock = session_lock_manager_lock(lock_manager);
            let lock_surface = session_lock_get_lock_surface(lock, surface, output);
            session_lock_surface_ack_configure(lock_surface, 1);
            let idle_notification =
                idle_notifier_get_idle_notification(idle_notifier, 60_000, seat);

            proxy_destroy(idle_notification.cast());
            proxy_destroy(lock_surface.cast());
            proxy_destroy(lock.cast());
            proxy_destroy(cursor_device.cast());
            proxy_destroy(fractional.cast());
            proxy_destroy(viewport.cast());
            proxy_destroy(grab.cast());
            proxy_destroy(layer_surface.cast());
            proxy_destroy(pointer.cast());
            proxy_destroy(surface.cast());
            proxy_destroy(idle_notifier.cast());
            proxy_destroy(lock_manager.cast());
            proxy_destroy(cursor_manager.cast());
            proxy_destroy(fractional_manager.cast());
            proxy_destroy(viewporter.cast());
            proxy_destroy(grab_manager.cast());
            proxy_destroy(layer_shell.cast());
            proxy_destroy(seat.cast());
            proxy_destroy(output.cast());
            proxy_destroy(compositor.cast());
            proxy_destroy(registry.cast());
            wl_display_disconnect(display);
        }
    }
}
