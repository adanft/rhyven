//! Minimal, generated-code-free bindings for the Wayland objects used by Wayface.
//! Protocol opcodes come from wayland.xml, wlr-layer-shell-unstable-v1.xml,
//! fractional-scale-v1.xml, viewporter.xml, and cursor-shape-v1.xml.

use std::ffi::{c_char, c_void};
use std::ptr;

#[repr(C)]
pub struct wl_display {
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
    pub fn wl_display_disconnect(display: *mut wl_display);
    pub fn wl_display_dispatch_pending(display: *mut wl_display) -> i32;
    pub fn wl_display_prepare_read(display: *mut wl_display) -> i32;
    pub fn wl_display_cancel_read(display: *mut wl_display);
    pub fn wl_display_read_events(display: *mut wl_display) -> i32;
    pub fn wl_display_flush(display: *mut wl_display) -> i32;
    pub fn wl_display_get_fd(display: *mut wl_display) -> i32;
    pub fn wl_display_roundtrip(display: *mut wl_display) -> i32;
    pub fn wl_proxy_add_listener(
        proxy: *mut wl_proxy,
        implementation: *mut *const c_void,
        data: *mut c_void,
    ) -> i32;
    /// Frees a local proxy without sending a request. This is the only safe
    /// operation left for a proxy whose registry global was removed.
    pub fn wl_proxy_destroy(proxy: *mut wl_proxy);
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
}

const fn message(name: &'static [u8], signature: &'static [u8]) -> wl_message {
    wl_message {
        name: name.as_ptr().cast(),
        signature: signature.as_ptr().cast(),
        types: ptr::null(),
    }
}
static LAYER_SHELL_METHODS: [wl_message; 2] = [
    message(b"get_layer_surface\0", b"no?ous\0"),
    message(b"destroy\0", b"\0"),
];
static LAYER_SURFACE_METHODS: [wl_message; 9] = [
    message(b"set_size\0", b"uu\0"),
    message(b"set_anchor\0", b"u\0"),
    message(b"set_exclusive_zone\0", b"i\0"),
    message(b"set_margin\0", b"iiii\0"),
    message(b"set_keyboard_interactivity\0", b"u\0"),
    message(b"get_popup\0", b"o\0"),
    message(b"ack_configure\0", b"u\0"),
    message(b"destroy\0", b"\0"),
    message(b"set_layer\0", b"u\0"),
];
static LAYER_SURFACE_EVENTS: [wl_message; 2] = [
    message(b"configure\0", b"uuu\0"),
    message(b"closed\0", b"\0"),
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
static FOCUS_GRAB_MANAGER_METHODS: [wl_message; 2] = [
    message(b"create_grab\0", b"n\0"),
    message(b"destroy\0", b"\0"),
];
static FOCUS_GRAB_METHODS: [wl_message; 4] = [
    message(b"add_surface\0", b"o\0"),
    message(b"remove_surface\0", b"o\0"),
    message(b"commit\0", b"\0"),
    message(b"destroy\0", b"\0"),
];
static FOCUS_GRAB_EVENTS: [wl_message; 1] = [message(b"cleared\0", b"\0")];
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

static WP_VIEWPORTER_METHODS: [wl_message; 2] = [
    message(b"destroy\0", b"\0"),
    message(b"get_viewport\0", b"no\0"),
];
static WP_VIEWPORT_METHODS: [wl_message; 3] = [
    message(b"destroy\0", b"\0"),
    message(b"set_source\0", b"ffff\0"),
    message(b"set_destination\0", b"ii\0"),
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
static WP_FRACTIONAL_SCALE_MANAGER_V1_METHODS: [wl_message; 2] = [
    message(b"destroy\0", b"\0"),
    message(b"get_fractional_scale\0", b"no\0"),
];
static WP_FRACTIONAL_SCALE_V1_METHODS: [wl_message; 1] = [message(b"destroy\0", b"\0")];
static WP_FRACTIONAL_SCALE_V1_EVENTS: [wl_message; 1] = [message(b"preferred_scale\0", b"u\0")];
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
static WP_CURSOR_SHAPE_MANAGER_V1_METHODS: [wl_message; 2] = [
    message(b"destroy\0", b"\0"),
    message(b"get_pointer\0", b"no\0"),
];
static WP_CURSOR_SHAPE_DEVICE_V1_METHODS: [wl_message; 2] = [
    message(b"destroy\0", b"\0"),
    message(b"set_shape\0", b"uu\0"),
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

pub const WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT: u32 = 1;
/// Indicates a link or another interactive element, per the protocol's own wording.
pub const WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER: u32 = 4;
/// "Text may be selected", per the protocol's own wording. The I-beam over a text field.
pub const WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT: u32 = 9;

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
            1,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
/// Creates an empty region. A region the client never adds to stays empty.
///
/// # Safety
/// `compositor` must be a live `wl_compositor`; the returned region is owned by
/// the caller and must be destroyed once the compositor has copied it.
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
            s: c"wayface".as_ptr(),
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
/// Destroys cursor-shape state while its manager global is still available.
///
/// # Safety
/// `device` must be a live cursor-shape device owned by this client.
pub unsafe fn cursor_shape_device_destroy(device: *mut wp_cursor_shape_device_v1) {
    unsafe {
        marshal(device.cast(), 0, ptr::null(), 1, &mut []);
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
            5,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
}
pub unsafe fn seat_get_keyboard(seat: *mut wl_seat) -> *mut wl_keyboard {
    unsafe {
        marshal(
            seat.cast(),
            1,
            &raw const wl_keyboard_interface,
            5,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast()
    }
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
            1,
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
            1,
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
}
#[repr(C)]
pub struct DataSourceListener {
    pub target: unsafe extern "C" fn(*mut c_void, *mut wl_data_source, *const c_char),
    pub send: unsafe extern "C" fn(*mut c_void, *mut wl_data_source, *const c_char, i32),
    pub cancelled: unsafe extern "C" fn(*mut c_void, *mut wl_data_source),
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
mod tests {
    use super::*;
    use std::ffi::CStr;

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
            assert_eq!(CStr::from_ptr(args[4].s).to_bytes(), b"wayface");
        }
    }
}
