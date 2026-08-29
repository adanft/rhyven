//! Injects pointer and keyboard input into a Wayland compositor that is not this one.
//!
//! The control-centre sweep (`scripts/control-centre-sweep.sh`) drives the shell inside a nested
//! Hyprland. Nothing on this machine can do that: `wlrctl`, `ydotool`, `wtype` and `dotool` are
//! not installed, and `hyprctl dispatch` can move a cursor but cannot press a button. So the
//! harness carries its own injector, and this is it.
//!
//! It binds `zwlr_virtual_pointer_manager_v1` and `zwp_virtual_keyboard_manager_v1` on whichever
//! `WAYLAND_DISPLAY` it is pointed at, then reads one command per line from stdin and answers
//! `ok` or `error: …` per line. One long-lived process holds the virtual devices for a whole
//! run: a pointer that is destroyed and recreated between clicks loses its position, and the
//! compositor would see a new device for every step.
//!
//! Bindings are hand-rolled in the style of `src/platform/wayland.rs` — opaque `#[repr(C)]`
//! proxies, static `wl_interface` metadata transcribed from the protocol XML, and one `marshal`
//! helper over `wl_proxy_marshal_array_flags`. This file is a standalone example rather than a
//! crate module because Wayface builds no library target, so it repeats that minimal subset on
//! purpose rather than reaching into `src/`.
//!
//! Opcodes and signatures come from `wlr-virtual-pointer-unstable-v1.xml` and
//! `virtual-keyboard-unstable-v1.xml`.
//!
//! # Commands
//!
//! ```text
//! move X Y            absolute pointer position, in output pixels
//! click BUTTON        press then release (left | right | middle)
//! press BUTTON        press and hold
//! release BUTTON      release a held button
//! scroll STEPS        wheel notches; negative scrolls up, positive scrolls down
//! type TEXT           type the rest of the line literally, US layout
//! key NAME            one named key (escape, return, tab, backspace, space, …)
//! extent              report the output size the injector is mapping onto
//! quit                release the devices and exit
//! ```
//!
//! # Usage
//!
//! ```sh
//! WAYLAND_DISPLAY=wayland-1 XDG_RUNTIME_DIR=/some/nested/run \
//!     cargo run --example wayland_input_injector
//! ```

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::io::{BufRead, Write};
use std::ptr;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Wayland core, as much of it as an injector needs.
// ---------------------------------------------------------------------------

#[repr(C)]
struct wl_display {
    _private: [u8; 0],
}
#[repr(C)]
struct wl_proxy {
    _private: [u8; 0],
}
#[repr(C)]
struct wl_registry {
    _private: [u8; 0],
}
#[repr(C)]
struct wl_seat {
    _private: [u8; 0],
}
#[repr(C)]
struct wl_output {
    _private: [u8; 0],
}
#[repr(C)]
struct zwlr_virtual_pointer_manager_v1 {
    _private: [u8; 0],
}
#[repr(C)]
struct zwlr_virtual_pointer_v1 {
    _private: [u8; 0],
}
#[repr(C)]
struct zwp_virtual_keyboard_manager_v1 {
    _private: [u8; 0],
}
#[repr(C)]
struct zwp_virtual_keyboard_v1 {
    _private: [u8; 0],
}

#[repr(C)]
union wl_argument {
    i: i32,
    u: u32,
    f: i32,
    s: *const c_char,
    o: *mut c_void,
    n: u32,
    a: *mut c_void,
    h: i32,
}
#[repr(C)]
struct wl_message {
    name: *const c_char,
    signature: *const c_char,
    types: *const *const wl_interface,
}
// These structs describe immutable C protocol metadata. Wayland never mutates them.
unsafe impl Sync for wl_message {}
#[repr(C)]
struct wl_interface {
    name: *const c_char,
    version: i32,
    method_count: i32,
    methods: *const wl_message,
    event_count: i32,
    events: *const wl_message,
}
// See the safety note on `wl_message` above.
unsafe impl Sync for wl_interface {}

#[link(name = "wayland-client")]
unsafe extern "C" {
    fn wl_display_connect(name: *const c_char) -> *mut wl_display;
    fn wl_display_disconnect(display: *mut wl_display);
    fn wl_display_roundtrip(display: *mut wl_display) -> i32;
    fn wl_proxy_add_listener(
        proxy: *mut wl_proxy,
        implementation: *mut *const c_void,
        data: *mut c_void,
    ) -> i32;
    fn wl_proxy_destroy(proxy: *mut wl_proxy);
    fn wl_proxy_marshal_array_flags(
        proxy: *mut wl_proxy,
        opcode: u32,
        interface: *const wl_interface,
        version: u32,
        flags: u32,
        args: *mut wl_argument,
    ) -> *mut wl_proxy;
    static wl_registry_interface: wl_interface;
    static wl_seat_interface: wl_interface;
    static wl_output_interface: wl_interface;
}

// `memfd_create` carries the keymap to the compositor. glibc has exported it since 2.27, and the
// keymap must reach the compositor as a file descriptor that no other process can reach by name.
unsafe extern "C" {
    fn memfd_create(name: *const c_char, flags: c_uint) -> c_int;
    fn write(fd: c_int, buffer: *const c_void, count: usize) -> isize;
    fn close(fd: c_int) -> c_int;
}

const fn message(name: &'static [u8], signature: &'static [u8]) -> wl_message {
    wl_message {
        name: name.as_ptr().cast(),
        signature: signature.as_ptr().cast(),
        types: ptr::null(),
    }
}

// --- wlr-virtual-pointer-unstable-v1 ---------------------------------------

static VIRTUAL_POINTER_MANAGER_METHODS: [wl_message; 3] = [
    message(b"create_virtual_pointer\0", b"?on\0"),
    message(b"destroy\0", b"\0"),
    // `since = 2` is why this signature carries a leading version digit.
    message(b"create_virtual_pointer_with_output\0", b"2?o?on\0"),
];
static VIRTUAL_POINTER_METHODS: [wl_message; 9] = [
    message(b"motion\0", b"uff\0"),
    message(b"motion_absolute\0", b"uuuuu\0"),
    message(b"button\0", b"uuu\0"),
    message(b"axis\0", b"uuf\0"),
    message(b"frame\0", b"\0"),
    message(b"axis_source\0", b"u\0"),
    message(b"axis_stop\0", b"uu\0"),
    message(b"axis_discrete\0", b"uufi\0"),
    message(b"destroy\0", b"\0"),
];
static ZWLR_VIRTUAL_POINTER_MANAGER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwlr_virtual_pointer_manager_v1".as_ptr(),
    version: 2,
    method_count: 3,
    methods: VIRTUAL_POINTER_MANAGER_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
static ZWLR_VIRTUAL_POINTER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwlr_virtual_pointer_v1".as_ptr(),
    version: 2,
    method_count: 9,
    methods: VIRTUAL_POINTER_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};

// --- virtual-keyboard-unstable-v1 ------------------------------------------

static VIRTUAL_KEYBOARD_MANAGER_METHODS: [wl_message; 1] =
    [message(b"create_virtual_keyboard\0", b"on\0")];
static VIRTUAL_KEYBOARD_METHODS: [wl_message; 4] = [
    message(b"keymap\0", b"uhu\0"),
    message(b"key\0", b"uuu\0"),
    message(b"modifiers\0", b"uuuu\0"),
    message(b"destroy\0", b"\0"),
];
static ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwp_virtual_keyboard_manager_v1".as_ptr(),
    version: 1,
    method_count: 1,
    methods: VIRTUAL_KEYBOARD_MANAGER_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};
static ZWP_VIRTUAL_KEYBOARD_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwp_virtual_keyboard_v1".as_ptr(),
    version: 1,
    method_count: 4,
    methods: VIRTUAL_KEYBOARD_METHODS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};

// --- listeners -------------------------------------------------------------

#[repr(C)]
struct RegistryListener {
    global: unsafe extern "C" fn(*mut c_void, *mut wl_registry, u32, *const c_char, u32),
    global_remove: unsafe extern "C" fn(*mut c_void, *mut wl_registry, u32),
}
#[repr(C)]
struct OutputListener {
    geometry: unsafe extern "C" fn(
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
    mode: unsafe extern "C" fn(*mut c_void, *mut wl_output, u32, i32, i32, i32),
    done: unsafe extern "C" fn(*mut c_void, *mut wl_output),
    scale: unsafe extern "C" fn(*mut c_void, *mut wl_output, i32),
    name: unsafe extern "C" fn(*mut c_void, *mut wl_output, *const c_char),
    description: unsafe extern "C" fn(*mut c_void, *mut wl_output, *const c_char),
}

// ---------------------------------------------------------------------------
// Protocol constants
// ---------------------------------------------------------------------------

/// `wl_pointer.button_state`.
const BUTTON_RELEASED: u32 = 0;
const BUTTON_PRESSED: u32 = 1;
/// `wl_pointer.axis.vertical_scroll`.
const AXIS_VERTICAL: u32 = 0;
/// `wl_pointer.axis_source.wheel`.
const AXIS_SOURCE_WHEEL: u32 = 0;
const AXIS_SOURCE_FINGER: u32 = 1;
/// `wl_keyboard.keymap_format.xkb_v1`.
const KEYMAP_FORMAT_XKB_V1: u32 = 1;
/// `wl_keyboard.key_state`.
const KEY_RELEASED: u32 = 0;
const KEY_PRESSED: u32 = 1;

/// `linux/input-event-codes.h`.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// One wheel notch in 24.8 fixed point. Wayface reads exactly this per row —
/// see `AxisStepAccumulator::UNITS_PER_STEP` in `src/runtime/scroll.rs`.
const AXIS_UNITS_PER_NOTCH: i32 = 15 * 256;

/// The xkb modifier mask bit for Shift in the standard layout below.
const MOD_SHIFT: u32 = 1;

/// The keymap the virtual keyboard hands the compositor.
///
/// Plain `us` on evdev keycodes, so a character maps to the raw evdev code every Linux keyboard
/// already reports and the compositor resolves the symbol itself. The includes resolve against
/// the system's own `xkeyboard-config` data, which is where the compositor would look anyway.
const KEYMAP: &str = "xkb_keymap {\n\
    xkb_keycodes { include \"evdev+aliases(qwerty)\" };\n\
    xkb_types    { include \"complete\" };\n\
    xkb_compat   { include \"complete\" };\n\
    xkb_symbols  { include \"pc+us+inet(evdev)\" };\n\
};\n";

// ---------------------------------------------------------------------------
// Marshalling
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Registry discovery
// ---------------------------------------------------------------------------

/// Everything the injector needs the compositor to advertise, filled in by the registry listener.
#[derive(Default)]
struct Globals {
    seat: *mut wl_seat,
    output: *mut wl_output,
    pointer_manager: *mut zwlr_virtual_pointer_manager_v1,
    pointer_manager_version: u32,
    keyboard_manager: *mut zwp_virtual_keyboard_manager_v1,
    /// Filled by the output's `mode` event; `motion_absolute` needs it as the coordinate extent.
    output_width: i32,
    output_height: i32,
}

unsafe extern "C" fn registry_global(
    data: *mut c_void,
    registry: *mut wl_registry,
    name: u32,
    interface: *const c_char,
    version: u32,
) {
    // SAFETY: `data` is the `Globals` this listener was installed with, alive for the whole run.
    let globals = unsafe { &mut *data.cast::<Globals>() };
    // SAFETY: the registry always hands out a NUL-terminated interface name.
    let interface_name = unsafe { CStr::from_ptr(interface) };

    let bind = |wanted: &CStr, interface: *const wl_interface, max: u32| -> *mut c_void {
        if interface_name != wanted {
            return ptr::null_mut();
        }
        let bound = version.min(max);
        let mut args = [
            wl_argument { u: name },
            wl_argument {
                s: unsafe { (*interface).name },
            },
            wl_argument { u: bound },
            wl_argument { o: ptr::null_mut() },
        ];
        // SAFETY: `registry` is live and opcode 0 is `bind`.
        unsafe { marshal(registry.cast(), 0, interface, bound, &mut args) }
    };

    let seat = bind(c"wl_seat", &raw const wl_seat_interface, 5);
    if !seat.is_null() && globals.seat.is_null() {
        globals.seat = seat.cast();
        return;
    }
    let output = bind(c"wl_output", &raw const wl_output_interface, 4);
    if !output.is_null() {
        if globals.output.is_null() {
            globals.output = output.cast();
            // SAFETY: a freshly bound output proxy, and `OUTPUT_LISTENER` outlives it.
            unsafe {
                wl_proxy_add_listener(
                    output.cast(),
                    (&raw const OUTPUT_LISTENER).cast_mut().cast(),
                    data,
                );
            }
        } else {
            // SAFETY: a proxy this client just created and will not use.
            unsafe { wl_proxy_destroy(output.cast()) };
        }
        return;
    }
    let pointer_manager = bind(
        c"zwlr_virtual_pointer_manager_v1",
        &raw const ZWLR_VIRTUAL_POINTER_MANAGER_V1_INTERFACE,
        2,
    );
    if !pointer_manager.is_null() && globals.pointer_manager.is_null() {
        globals.pointer_manager = pointer_manager.cast();
        globals.pointer_manager_version = version.min(2);
        return;
    }
    let keyboard_manager = bind(
        c"zwp_virtual_keyboard_manager_v1",
        &raw const ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE,
        1,
    );
    if !keyboard_manager.is_null() && globals.keyboard_manager.is_null() {
        globals.keyboard_manager = keyboard_manager.cast();
    }
}

unsafe extern "C" fn registry_global_remove(_: *mut c_void, _: *mut wl_registry, _: u32) {}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn output_geometry(
    _: *mut c_void,
    _: *mut wl_output,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: *const c_char,
    _: *const c_char,
    _: i32,
) {
}
unsafe extern "C" fn output_mode(
    data: *mut c_void,
    _: *mut wl_output,
    flags: u32,
    width: i32,
    height: i32,
    _: i32,
) {
    const WL_OUTPUT_MODE_CURRENT: u32 = 1;
    if flags & WL_OUTPUT_MODE_CURRENT == 0 {
        return;
    }
    // SAFETY: `data` is the `Globals` this listener was installed with.
    let globals = unsafe { &mut *data.cast::<Globals>() };
    globals.output_width = width;
    globals.output_height = height;
}
unsafe extern "C" fn output_done(_: *mut c_void, _: *mut wl_output) {}
unsafe extern "C" fn output_scale(_: *mut c_void, _: *mut wl_output, _: i32) {}
unsafe extern "C" fn output_name(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}
unsafe extern "C" fn output_description(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}

static REGISTRY_LISTENER: RegistryListener = RegistryListener {
    global: registry_global,
    global_remove: registry_global_remove,
};
static OUTPUT_LISTENER: OutputListener = OutputListener {
    geometry: output_geometry,
    mode: output_mode,
    done: output_done,
    scale: output_scale,
    name: output_name,
    description: output_description,
};

// ---------------------------------------------------------------------------
// Keyboard: characters and named keys to evdev codes
// ---------------------------------------------------------------------------

/// The evdev code and shift state that produce `character` on a US layout.
fn evdev_for_character(character: char) -> Option<(u32, bool)> {
    // `linux/input-event-codes.h`, in keyboard-row order.
    const ROW_DIGITS: [(char, u32); 10] = [
        ('1', 2),
        ('2', 3),
        ('3', 4),
        ('4', 5),
        ('5', 6),
        ('6', 7),
        ('7', 8),
        ('8', 9),
        ('9', 10),
        ('0', 11),
    ];
    const ROW_UPPER: [(char, u32); 12] = [
        ('q', 16),
        ('w', 17),
        ('e', 18),
        ('r', 19),
        ('t', 20),
        ('y', 21),
        ('u', 22),
        ('i', 23),
        ('o', 24),
        ('p', 25),
        ('[', 26),
        (']', 27),
    ];
    const ROW_HOME: [(char, u32); 11] = [
        ('a', 30),
        ('s', 31),
        ('d', 32),
        ('f', 33),
        ('g', 34),
        ('h', 35),
        ('j', 36),
        ('k', 37),
        ('l', 38),
        (';', 39),
        ('\'', 40),
    ];
    const ROW_LOWER: [(char, u32); 10] = [
        ('z', 44),
        ('x', 45),
        ('c', 46),
        ('v', 47),
        ('b', 48),
        ('n', 49),
        ('m', 50),
        (',', 51),
        ('.', 52),
        ('/', 53),
    ];
    const LOOSE: [(char, u32); 4] = [('-', 12), ('=', 13), ('`', 41), ('\\', 43)];
    /// Shifted characters that are not simply the uppercase of an unshifted one.
    const SHIFTED: [(char, u32); 21] = [
        ('!', 2),
        ('@', 3),
        ('#', 4),
        ('$', 5),
        ('%', 6),
        ('^', 7),
        ('&', 8),
        ('*', 9),
        ('(', 10),
        (')', 11),
        ('_', 12),
        ('+', 13),
        ('{', 26),
        ('}', 27),
        (':', 39),
        ('"', 40),
        ('~', 41),
        ('|', 43),
        ('<', 51),
        ('>', 52),
        ('?', 53),
    ];

    if character == ' ' {
        return Some((57, false));
    }
    let unshifted = character.to_ascii_lowercase();
    let shifted = character.is_ascii_uppercase();
    for row in [
        ROW_DIGITS.as_slice(),
        ROW_UPPER.as_slice(),
        ROW_HOME.as_slice(),
        ROW_LOWER.as_slice(),
        LOOSE.as_slice(),
    ] {
        if let Some((_, code)) = row.iter().find(|(key, _)| *key == unshifted) {
            return Some((*code, shifted));
        }
    }
    SHIFTED
        .iter()
        .find(|(key, _)| *key == character)
        .map(|(_, code)| (*code, true))
}

/// The evdev code for a key the harness names rather than types.
fn evdev_for_name(name: &str) -> Option<u32> {
    Some(match name {
        "escape" | "esc" => 1,
        "backspace" => 14,
        "tab" => 15,
        "return" | "enter" => 28,
        "space" => 57,
        "delete" => 111,
        "up" => 103,
        "left" => 105,
        "right" => 106,
        "down" => 108,
        "home" => 102,
        "end" => 107,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// The injector
// ---------------------------------------------------------------------------

struct Injector {
    display: *mut wl_display,
    pointer: *mut zwlr_virtual_pointer_v1,
    pointer_version: u32,
    keyboard: *mut zwp_virtual_keyboard_v1,
    extent_width: u32,
    extent_height: u32,
    started: Instant,
}

impl Injector {
    /// Milliseconds since the injector started, which is all the `time` argument has to be:
    /// monotonic and in milliseconds.
    fn now(&self) -> u32 {
        u32::try_from(self.started.elapsed().as_millis() % u128::from(u32::MAX)).unwrap_or(0)
    }

    fn move_to(&self, x: u32, y: u32) {
        let time = self.now();
        // SAFETY: a live virtual pointer this client created; opcode 1 is `motion_absolute`.
        unsafe {
            marshal(
                self.pointer.cast(),
                1,
                ptr::null(),
                self.pointer_version,
                &mut [
                    wl_argument { u: time },
                    wl_argument {
                        u: x.min(self.extent_width.saturating_sub(1)),
                    },
                    wl_argument {
                        u: y.min(self.extent_height.saturating_sub(1)),
                    },
                    wl_argument {
                        u: self.extent_width,
                    },
                    wl_argument {
                        u: self.extent_height,
                    },
                ],
            );
            self.frame();
        }
    }

    fn button(&self, button: u32, state: u32) {
        let time = self.now();
        // SAFETY: a live virtual pointer this client created; opcode 2 is `button`.
        unsafe {
            marshal(
                self.pointer.cast(),
                2,
                ptr::null(),
                self.pointer_version,
                &mut [
                    wl_argument { u: time },
                    wl_argument { u: button },
                    wl_argument { u: state },
                ],
            );
            self.frame();
        }
    }

    /// Scrolls `steps` wheel notches: negative is up, positive is down.
    ///
    /// Both `axis` and `axis_discrete` carry the same travel. Wayface's accumulator prefers the
    /// discrete count and discards the continuous one when both arrive in a frame, so sending
    /// both cannot double-count and covers a compositor that forwards only one of them.
    fn scroll(&self, steps: i32) {
        let time = self.now();
        let travel = steps.saturating_mul(AXIS_UNITS_PER_NOTCH);
        // SAFETY: a live virtual pointer this client created; opcodes 5, 3 and 7 are
        // `axis_source`, `axis` and `axis_discrete`.
        unsafe {
            marshal(
                self.pointer.cast(),
                5,
                ptr::null(),
                self.pointer_version,
                &mut [wl_argument {
                    u: AXIS_SOURCE_WHEEL,
                }],
            );
            marshal(
                self.pointer.cast(),
                3,
                ptr::null(),
                self.pointer_version,
                &mut [
                    wl_argument { u: time },
                    wl_argument { u: AXIS_VERTICAL },
                    wl_argument { f: travel },
                ],
            );
            marshal(
                self.pointer.cast(),
                7,
                ptr::null(),
                self.pointer_version,
                &mut [
                    wl_argument { u: time },
                    wl_argument { u: AXIS_VERTICAL },
                    wl_argument { f: travel },
                    wl_argument { i: steps },
                ],
            );
            self.frame();
        }
    }

    /// One report of finger travel, the way a touchpad sends it: a continuous value, no count
    /// of detents, and no `axis_stop` until the caller says the fingers lifted.
    ///
    /// A caveat worth the ink: driven through this compositor's virtual pointer, the source was
    /// observed arriving at the client as a wheel rather than a finger, and the continuous value
    /// as nothing at all. So this reproduces the *shape* of a touchpad stream and not a touchpad,
    /// and what a finger actually does still has to be checked on one.
    ///
    /// Kept apart from `scroll` because the difference between the two is the whole point. A
    /// wheel's number is detents and a finger's is pixels, and a harness that can only send the
    /// first cannot test what happens to the second — which is how a touchpad went unexercised
    /// through three attempts at fixing it.
    fn finger(&self, pixels: i32) {
        let time = self.now();
        // SAFETY: a live virtual pointer this client created; opcodes 5 and 3 are `axis_source`
        // and `axis`.
        unsafe {
            marshal(
                self.pointer.cast(),
                5,
                ptr::null(),
                self.pointer_version,
                &mut [wl_argument {
                    u: AXIS_SOURCE_FINGER,
                }],
            );
            marshal(
                self.pointer.cast(),
                3,
                ptr::null(),
                self.pointer_version,
                &mut [
                    wl_argument { u: time },
                    wl_argument { u: AXIS_VERTICAL },
                    wl_argument {
                        f: pixels.saturating_mul(256),
                    },
                ],
            );
            self.frame();
        }
    }

    /// The fingers leaving the pad, which is `axis_stop` and nothing else.
    fn finger_stop(&self) {
        let time = self.now();
        // SAFETY: opcode 6 is `axis_stop`.
        unsafe {
            marshal(
                self.pointer.cast(),
                6,
                ptr::null(),
                self.pointer_version,
                &mut [wl_argument { u: time }, wl_argument { u: AXIS_VERTICAL }],
            );
            self.frame();
        }
    }

    /// # Safety
    /// `self.pointer` must be live.
    unsafe fn frame(&self) {
        // SAFETY: opcode 4 is `frame`, which takes no arguments.
        unsafe {
            marshal(
                self.pointer.cast(),
                4,
                ptr::null(),
                self.pointer_version,
                &mut [],
            );
        }
    }

    /// Declares which modifiers are held.
    ///
    /// Shift is announced this way rather than by pressing the Shift keycode: the compositor
    /// applies the mask verbatim, so the shifted symbol does not depend on it inferring state
    /// from a key sequence.
    fn modifiers(&self, depressed: u32) {
        // SAFETY: a live virtual keyboard this client created; opcode 2 is `modifiers`.
        unsafe {
            marshal(
                self.keyboard.cast(),
                2,
                ptr::null(),
                1,
                &mut [
                    wl_argument { u: depressed },
                    wl_argument { u: 0 },
                    wl_argument { u: 0 },
                    wl_argument { u: 0 },
                ],
            );
        }
    }

    fn key(&self, code: u32, state: u32) {
        let time = self.now();
        // SAFETY: a live virtual keyboard this client created; opcode 1 is `key`.
        unsafe {
            marshal(
                self.keyboard.cast(),
                1,
                ptr::null(),
                1,
                &mut [
                    wl_argument { u: time },
                    wl_argument { u: code },
                    wl_argument { u: state },
                ],
            );
        }
    }

    fn tap(&self, code: u32, shifted: bool) {
        if shifted {
            self.modifiers(MOD_SHIFT);
        }
        self.key(code, KEY_PRESSED);
        self.key(code, KEY_RELEASED);
        if shifted {
            self.modifiers(0);
        }
    }

    fn type_text(&self, text: &str) -> Result<(), String> {
        for character in text.chars() {
            let (code, shifted) = evdev_for_character(character)
                .ok_or_else(|| format!("no US-layout key produces {character:?}"))?;
            self.tap(code, shifted);
        }
        Ok(())
    }

    fn roundtrip(&self) {
        // SAFETY: `self.display` is live for the injector's whole lifetime.
        unsafe { wl_display_roundtrip(self.display) };
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        // SAFETY: both proxies are live and each interface's last opcode is its destructor.
        unsafe {
            if !self.keyboard.is_null() {
                marshal_destroy(self.keyboard.cast(), 3, 1);
            }
            if !self.pointer.is_null() {
                marshal_destroy(self.pointer.cast(), 8, self.pointer_version);
            }
            wl_display_roundtrip(self.display);
            wl_display_disconnect(self.display);
        }
    }
}

fn button_code(name: &str) -> Option<u32> {
    Some(match name {
        "left" => BTN_LEFT,
        "right" => BTN_RIGHT,
        "middle" => BTN_MIDDLE,
        _ => return None,
    })
}

/// Hands the keymap to the compositor over an anonymous file descriptor.
fn send_keymap(keyboard: *mut zwp_virtual_keyboard_v1) -> Result<(), String> {
    let name = c"wayface-injector-keymap";
    // SAFETY: a NUL-terminated name and no flags; the call only creates a descriptor.
    let fd = unsafe { memfd_create(name.as_ptr(), 0) };
    if fd < 0 {
        return Err("memfd_create failed".into());
    }
    // The compositor maps `size` bytes and expects the trailing NUL inside them.
    let bytes = CString::new(KEYMAP).map_err(|_| "keymap contains an interior NUL".to_string())?;
    let payload = bytes.as_bytes_with_nul();
    // SAFETY: `fd` is a fresh writable descriptor and `payload` is a live byte slice.
    let written = unsafe { write(fd, payload.as_ptr().cast(), payload.len()) };
    if written < 0 || written as usize != payload.len() {
        // SAFETY: `fd` is open and owned here.
        unsafe { close(fd) };
        return Err("could not write the keymap".into());
    }
    // SAFETY: a live virtual keyboard; opcode 0 is `keymap`. Wayland dups the descriptor, so
    // closing this copy afterwards is correct.
    unsafe {
        marshal(
            keyboard.cast(),
            0,
            ptr::null(),
            1,
            &mut [
                wl_argument {
                    u: KEYMAP_FORMAT_XKB_V1,
                },
                wl_argument { h: fd },
                wl_argument {
                    u: u32::try_from(payload.len()).unwrap_or(0),
                },
            ],
        );
        close(fd);
    }
    Ok(())
}

fn connect() -> Result<Injector, String> {
    let requested = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .windows(2)
        .find(|pair| pair[0] == "--display")
        .map(|pair| pair[1].clone());
    let name = match &requested {
        Some(value) => Some(
            CString::new(value.as_str()).map_err(|_| "display name contains a NUL".to_string())?,
        ),
        None => None,
    };

    // SAFETY: a NUL-terminated name or null, which means "read WAYLAND_DISPLAY".
    let display =
        unsafe { wl_display_connect(name.as_ref().map_or(ptr::null(), |value| value.as_ptr())) };
    if display.is_null() {
        return Err(
            "could not connect to the compositor; check WAYLAND_DISPLAY and XDG_RUNTIME_DIR".into(),
        );
    }

    let globals = Box::leak(Box::new(Globals::default()));
    let data: *mut c_void = (globals as *mut Globals).cast();
    // SAFETY: `display` is live; opcode 1 is `get_registry`.
    let registry = unsafe {
        marshal(
            display.cast(),
            1,
            &raw const wl_registry_interface,
            1,
            &mut [wl_argument { o: ptr::null_mut() }],
        )
        .cast::<wl_registry>()
    };
    // SAFETY: a fresh registry proxy, and `REGISTRY_LISTENER` is static.
    unsafe {
        wl_proxy_add_listener(
            registry.cast(),
            (&raw const REGISTRY_LISTENER).cast_mut().cast(),
            data,
        );
        // The first pass collects the globals; the second lets the output report its mode.
        wl_display_roundtrip(display);
        wl_display_roundtrip(display);
    }

    let mut missing = Vec::new();
    if globals.seat.is_null() {
        missing.push("wl_seat");
    }
    if globals.pointer_manager.is_null() {
        missing.push("zwlr_virtual_pointer_manager_v1");
    }
    if globals.keyboard_manager.is_null() {
        missing.push("zwp_virtual_keyboard_manager_v1");
    }
    if !missing.is_empty() {
        return Err(format!(
            "the compositor does not advertise {}",
            missing.join(", ")
        ));
    }
    if globals.output_width <= 0 || globals.output_height <= 0 {
        return Err("no output reported a current mode".into());
    }

    let pointer_version = globals.pointer_manager_version;
    // Binding the pointer to the output keeps absolute coordinates in that output's pixels even
    // if the compositor ever grows a second one. Version 1 managers have no such request.
    let pointer: *mut zwlr_virtual_pointer_v1 = if pointer_version >= 2 {
        // SAFETY: live manager, seat and output; opcode 2 is `create_virtual_pointer_with_output`.
        unsafe {
            marshal(
                globals.pointer_manager.cast(),
                2,
                &raw const ZWLR_VIRTUAL_POINTER_V1_INTERFACE,
                pointer_version,
                &mut [
                    wl_argument {
                        o: globals.seat.cast(),
                    },
                    wl_argument {
                        o: globals.output.cast(),
                    },
                    wl_argument { o: ptr::null_mut() },
                ],
            )
            .cast()
        }
    } else {
        // SAFETY: live manager and seat; opcode 0 is `create_virtual_pointer`.
        unsafe {
            marshal(
                globals.pointer_manager.cast(),
                0,
                &raw const ZWLR_VIRTUAL_POINTER_V1_INTERFACE,
                pointer_version,
                &mut [
                    wl_argument {
                        o: globals.seat.cast(),
                    },
                    wl_argument { o: ptr::null_mut() },
                ],
            )
            .cast()
        }
    };
    // SAFETY: live manager and seat; opcode 0 is `create_virtual_keyboard`.
    let keyboard: *mut zwp_virtual_keyboard_v1 = unsafe {
        marshal(
            globals.keyboard_manager.cast(),
            0,
            &raw const ZWP_VIRTUAL_KEYBOARD_V1_INTERFACE,
            1,
            &mut [
                wl_argument {
                    o: globals.seat.cast(),
                },
                wl_argument { o: ptr::null_mut() },
            ],
        )
        .cast()
    };
    if pointer.is_null() || keyboard.is_null() {
        return Err("the compositor refused a virtual device".into());
    }
    send_keymap(keyboard)?;

    let injector = Injector {
        display,
        pointer,
        pointer_version,
        keyboard,
        extent_width: u32::try_from(globals.output_width).unwrap_or(1),
        extent_height: u32::try_from(globals.output_height).unwrap_or(1),
        started: Instant::now(),
    };
    injector.roundtrip();
    Ok(injector)
}

/// Runs one command line. `Ok(false)` means the caller asked the injector to stop.
fn run_command(injector: &Injector, line: &str) -> Result<bool, String> {
    let (verb, rest) = match line.split_once(char::is_whitespace) {
        Some((verb, rest)) => (verb, rest.trim_start()),
        None => (line, ""),
    };
    match verb {
        "" => {}
        "quit" => return Ok(false),
        "extent" => {
            println!(
                "extent {} {}",
                injector.extent_width, injector.extent_height
            );
        }
        "move" => {
            let (x, y) = two_numbers(rest)?;
            injector.move_to(x, y);
        }
        "click" | "press" | "release" => {
            let button = button_code(if rest.is_empty() { "left" } else { rest })
                .ok_or_else(|| format!("unknown button {rest:?}"))?;
            match verb {
                "press" => injector.button(button, BUTTON_PRESSED),
                "release" => injector.button(button, BUTTON_RELEASED),
                _ => {
                    injector.button(button, BUTTON_PRESSED);
                    injector.button(button, BUTTON_RELEASED);
                }
            }
        }
        "scroll" => {
            let steps: i32 = rest
                .trim()
                .parse()
                .map_err(|_| format!("scroll wants a whole number of notches, got {rest:?}"))?;
            injector.scroll(steps);
        }
        "finger" => {
            let pixels: i32 = rest
                .trim()
                .parse()
                .map_err(|_| format!("finger wants a whole number of pixels, got {rest:?}"))?;
            injector.finger(pixels);
        }
        "finger-stop" => injector.finger_stop(),
        "type" => injector.type_text(rest)?,
        "key" => {
            let code =
                evdev_for_name(rest.trim()).ok_or_else(|| format!("unknown key name {rest:?}"))?;
            injector.tap(code, false);
        }
        _ => return Err(format!("unknown command {verb:?}")),
    }
    injector.roundtrip();
    Ok(true)
}

fn two_numbers(rest: &str) -> Result<(u32, u32), String> {
    let mut parts = rest.split_whitespace();
    let parse = |value: Option<&str>| -> Result<u32, String> {
        value
            .ok_or_else(|| "expected two coordinates".to_string())?
            .parse()
            .map_err(|_| format!("{rest:?} is not a pair of coordinates"))
    };
    let x = parse(parts.next())?;
    let y = parse(parts.next())?;
    Ok((x, y))
}

fn main() {
    let injector = match connect() {
        Ok(injector) => injector,
        Err(error) => {
            eprintln!("wayland-input-injector: {error}");
            std::process::exit(1);
        }
    };
    println!("ready {} {}", injector.extent_width, injector.extent_height);
    let _ = std::io::stdout().flush();

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                eprintln!("wayland-input-injector: {error}");
                break;
            }
        };
        match run_command(&injector, line.trim()) {
            Ok(true) => println!("ok"),
            Ok(false) => break,
            Err(error) => {
                println!("error: {error}");
                eprintln!("wayland-input-injector: {error}");
            }
        }
        let _ = std::io::stdout().flush();
    }
}
