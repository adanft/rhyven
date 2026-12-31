//! xkbcommon-backed translation of Wayland keyboard events into UTF-8 text.

use std::ffi::{CString, c_char, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::ptr;

const WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1: u32 = 1;
const XKB_CONTEXT_NO_FLAGS: u32 = 0;
const XKB_KEYMAP_FORMAT_TEXT_V1: u32 = 1;
const XKB_KEYMAP_COMPILE_NO_FLAGS: u32 = 0;
const PROT_READ: i32 = 0x1;
const MAP_PRIVATE: i32 = 0x02;
const MAP_FAILED: *mut c_void = (-1_isize) as *mut c_void;
const XKB_EVDEV_OFFSET: u32 = 8;
/// `XKB_STATE_MODS_EFFECTIVE`: a modifier in force however it is held — pressed, latched or
/// locked. It and the two state components after it are bits of `enum xkb_state_component` in
/// xkbcommon.h, written as the header writes them; `1` is `XKB_STATE_MODS_DEPRESSED`, a finger
/// on the key and no more.
const XKB_STATE_MODS_EFFECTIVE: u32 = 1 << 3;
/// `XKB_STATE_MODS_LOCKED`: a modifier held by its lock rather than by a finger, which is the
/// state Caps Lock is in when an indicator should say so.
const XKB_STATE_MODS_LOCKED: u32 = 1 << 2;
/// `XKB_STATE_LAYOUT_EFFECTIVE`: the layout keys currently translate through.
const XKB_STATE_LAYOUT_EFFECTIVE: u32 = 1 << 7;
const XKB_COMPOSE_COMPILE_NO_FLAGS: u32 = 0;
const XKB_COMPOSE_STATE_NO_FLAGS: u32 = 0;
#[cfg(test)]
const XKB_COMPOSE_FORMAT_TEXT_V1: u32 = 1;
const XKB_COMPOSE_NOTHING: u32 = 0;
const XKB_COMPOSE_COMPOSING: u32 = 1;
const XKB_COMPOSE_COMPOSED: u32 = 2;
const XKB_COMPOSE_CANCELLED: u32 = 3;
const COMPOSE_TEXT_LIMIT: usize = 4_096;
const XKB_KEY_BACKSPACE: u32 = 0xff08;
const XKB_KEY_DELETE: u32 = 0xffff;
const XKB_KEY_LEFT: u32 = 0xff51;
const XKB_KEY_RIGHT: u32 = 0xff53;
const XKB_KEY_UP: u32 = 0xff52;
const XKB_KEY_DOWN: u32 = 0xff54;
const XKB_KEY_HOME: u32 = 0xff50;
const XKB_KEY_END: u32 = 0xff57;
const XKB_KEY_ESCAPE: u32 = 0xff1b;
const XKB_KEY_TAB: u32 = 0xff09;
/// What Shift+Tab arrives as under XKB: its own keysym, not Tab with a modifier.
const XKB_KEY_ISO_LEFT_TAB: u32 = 0xfe20;
const XKB_KEY_RETURN: u32 = 0xff0d;
/// The keypad's own Return. A separate keysym from the main one, and every key that means
/// "go" has to name both or the numeric keypad quietly stops working — which is what a
/// password field typed one-handed would run into first.
const XKB_KEY_KP_ENTER: u32 = 0xff8d;
const XKB_KEY_A: u32 = 0x0061;
const XKB_KEY_A_UPPER: u32 = 0x0041;
const XKB_KEY_C: u32 = 0x0063;
const XKB_KEY_C_UPPER: u32 = 0x0043;
const XKB_KEY_V: u32 = 0x0076;
const XKB_KEY_V_UPPER: u32 = 0x0056;
const XKB_KEY_H: u32 = 0x0068;
const XKB_KEY_H_UPPER: u32 = 0x0048;
const XKB_KEY_L: u32 = 0x006c;
const XKB_KEY_L_UPPER: u32 = 0x004c;
const XKB_KEY_N: u32 = 0x006e;
const XKB_KEY_N_UPPER: u32 = 0x004e;
const XKB_KEY_F2: u32 = 0xffbf;
const XKB_KEY_F10: u32 = 0xffc7;
const XKB_KEY_MENU: u32 = 0xff67;
const XKB_KEY_Y: u32 = 0x0079;
const XKB_KEY_Y_UPPER: u32 = 0x0059;
const XKB_KEY_Z: u32 = 0x007a;
const XKB_KEY_Z_UPPER: u32 = 0x005a;
const XKB_KEY_X: u32 = 0x0078;
const XKB_KEY_X_UPPER: u32 = 0x0058;

#[repr(C)]
struct XkbContext {
    _private: [u8; 0],
}

#[repr(C)]
struct XkbKeymap {
    _private: [u8; 0],
}

#[repr(C)]
struct XkbState {
    _private: [u8; 0],
}

#[repr(C)]
struct XkbComposeTable {
    _private: [u8; 0],
}

#[repr(C)]
struct XkbComposeState {
    _private: [u8; 0],
}

#[link(name = "xkbcommon")]
unsafe extern "C" {
    fn xkb_context_new(flags: u32) -> *mut XkbContext;
    fn xkb_context_unref(context: *mut XkbContext);
    fn xkb_keymap_new_from_string(
        context: *mut XkbContext,
        string: *const c_char,
        format: u32,
        flags: u32,
    ) -> *mut XkbKeymap;
    fn xkb_keymap_unref(keymap: *mut XkbKeymap);
    fn xkb_state_new(keymap: *mut XkbKeymap) -> *mut XkbState;
    fn xkb_state_unref(state: *mut XkbState);
    fn xkb_state_update_mask(
        state: *mut XkbState,
        depressed_mods: u32,
        latched_mods: u32,
        locked_mods: u32,
        depressed_layout: u32,
        latched_layout: u32,
        locked_layout: u32,
    ) -> u32;
    fn xkb_state_key_get_utf8(
        state: *mut XkbState,
        key: u32,
        buffer: *mut c_char,
        size: usize,
    ) -> i32;
    fn xkb_state_key_get_one_sym(state: *mut XkbState, key: u32) -> u32;
    fn xkb_state_mod_name_is_active(state: *mut XkbState, name: *const c_char, ty: u32) -> i32;
    fn xkb_state_serialize_layout(state: *mut XkbState, components: u32) -> u32;
    fn xkb_keymap_layout_get_name(keymap: *mut XkbKeymap, index: u32) -> *const c_char;
    fn xkb_compose_table_new_from_locale(
        context: *mut XkbContext,
        locale: *const c_char,
        flags: u32,
    ) -> *mut XkbComposeTable;
    #[cfg(test)]
    fn xkb_compose_table_new_from_buffer(
        context: *mut XkbContext,
        buffer: *const c_char,
        length: usize,
        locale: *const c_char,
        format: u32,
        flags: u32,
    ) -> *mut XkbComposeTable;
    fn xkb_compose_table_unref(table: *mut XkbComposeTable);
    fn xkb_compose_state_new(table: *mut XkbComposeTable, flags: u32) -> *mut XkbComposeState;
    fn xkb_compose_state_unref(state: *mut XkbComposeState);
    fn xkb_compose_state_feed(state: *mut XkbComposeState, keysym: u32) -> u32;
    fn xkb_compose_state_get_status(state: *mut XkbComposeState) -> u32;
    fn xkb_compose_state_get_utf8(
        state: *mut XkbComposeState,
        buffer: *mut c_char,
        size: usize,
    ) -> i32;
    fn xkb_compose_state_reset(state: *mut XkbComposeState);
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: i32,
        flags: i32,
        fd: i32,
        offset: isize,
    ) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> i32;
}

/// Editor-directed key command, after keymap and modifier translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Tab,
    /// Shift+Tab: the same walk, backwards.
    Backtab,
    Backspace {
        by_word: bool,
    },
    Delete {
        by_word: bool,
    },
    Left {
        extend: bool,
        by_word: bool,
    },
    Right {
        extend: bool,
        by_word: bool,
    },
    Up,
    Down,
    Home {
        extend: bool,
    },
    End {
        extend: bool,
    },
    SelectAll,
    Undo,
    Redo,
    Copy,
    Cut,
    Paste,
    Activate,
    /// F2, everywhere a name can be changed.
    Rename,
    /// Ctrl+Shift+N, everywhere a folder can be made.
    NewFolder,
    /// Shows or puts away hidden files.
    ToggleHidden,
    /// Asks for a path to go to.
    TypePath,
    /// To where one was before, and from there again.
    Back,
    Forward,
    /// The Menu key, and Shift+F10 where there is none: what a right press would do.
    Menu,
    Dismiss,
}

/// The modifiers that change what a press or an arrow means.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub control: bool,
    pub shift: bool,
}

/// One press translated from the compositor's keymap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyInput {
    Action(KeyAction),
    Text(String),
    /// Text produced by a completed XKB compose sequence. The completed result is
    /// inserted once; held-key repeats use the ordinary base key text instead.
    ComposedText(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComposeAvailability {
    Available,
    TableUnavailable,
    StateUnavailable,
}

impl ComposeAvailability {
    fn diagnostic(self) -> Option<&'static str> {
        match self {
            Self::Available => None,
            Self::TableUnavailable => Some(
                "XKB Compose table is unavailable; dead-key and Compose sequences are disabled",
            ),
            Self::StateUnavailable => Some(
                "XKB Compose state is unavailable; dead-key and Compose sequences are disabled",
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ComposeDecision {
    UseKeymapText,
    Suppress,
    Text(String),
}

fn compose_decision(status: u32, composed_text: Option<String>) -> ComposeDecision {
    match status {
        XKB_COMPOSE_NOTHING => ComposeDecision::UseKeymapText,
        XKB_COMPOSE_COMPOSING | XKB_COMPOSE_CANCELLED => ComposeDecision::Suppress,
        XKB_COMPOSE_COMPOSED => {
            composed_text.map_or(ComposeDecision::Suppress, ComposeDecision::Text)
        }
        _ => ComposeDecision::Suppress,
    }
}

fn repeat_input(input: &KeyInput, base_text: Option<String>) -> Option<KeyInput> {
    match input {
        KeyInput::ComposedText(_) => base_text.map(KeyInput::Text),
        _ => Some(input.clone()),
    }
}

/// Repeat parameters advertised by `wl_keyboard.repeat_info`.
///
/// Scheduling is deliberately left to the application's future event source:
/// `wl_display_dispatch` has no timer integration, so synthesizing repeats here
/// would require polling or blocking the Wayland thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyRepeat {
    pub rate_per_second: u32,
    pub delay_millis: u32,
}

impl KeyRepeat {
    pub fn from_wayland(rate: i32, delay: i32) -> Option<Self> {
        Some(Self {
            rate_per_second: u32::try_from(rate).ok().filter(|rate| *rate > 0)?,
            delay_millis: u32::try_from(delay).ok()?,
        })
    }
}

/// Keyboard translation state for a single Wayland seat.
pub struct Keyboard {
    context: *mut XkbContext,
    keymap: *mut XkbKeymap,
    state: *mut XkbState,
    compose_table: *mut XkbComposeTable,
    compose_state: *mut XkbComposeState,
    compose_availability: ComposeAvailability,
}

impl Keyboard {
    /// Delivers authentication text through a temporary borrow, never a String or repeat cache.
    /// The consumer must reject the whole fragment if it cannot admit it.
    pub(crate) fn private_input(
        &mut self,
        evdev_key: u32,
        mut consume: impl FnMut(&str),
    ) -> Option<KeyAction> {
        if self.state.is_null() {
            return None;
        }
        let key = evdev_key.checked_add(XKB_EVDEV_OFFSET)?;
        // SAFETY: live state and a checked evdev-to-XKB conversion.
        let sym = unsafe { xkb_state_key_get_one_sym(self.state, key) };
        let action = match sym {
            XKB_KEY_ESCAPE => Some(KeyAction::Dismiss),
            XKB_KEY_RETURN | XKB_KEY_KP_ENTER => Some(KeyAction::Activate),
            XKB_KEY_TAB if self.shift_active() => Some(KeyAction::Backtab),
            XKB_KEY_TAB => Some(KeyAction::Tab),
            XKB_KEY_ISO_LEFT_TAB => Some(KeyAction::Backtab),
            XKB_KEY_UP => Some(KeyAction::Up),
            XKB_KEY_DOWN => Some(KeyAction::Down),
            XKB_KEY_BACKSPACE => Some(KeyAction::Backspace { by_word: false }),
            _ => None,
        };
        if action.is_some() {
            self.reset_composition();
            return action;
        }
        // No clipboard or Control shortcuts enter the protected text path.
        if self.control_active() {
            self.reset_composition();
            return None;
        }
        let mut buffer = PrivateText([0; COMPOSE_TEXT_LIMIT + 1]);
        let mut composed = false;
        if !self.compose_state.is_null() {
            // SAFETY: this Keyboard exclusively owns its compose state.
            unsafe { xkb_compose_state_feed(self.compose_state, sym) };
            match unsafe { xkb_compose_state_get_status(self.compose_state) } {
                XKB_COMPOSE_COMPOSING => return None,
                XKB_COMPOSE_CANCELLED => {
                    self.reset_composition();
                    return None;
                }
                XKB_COMPOSE_COMPOSED => composed = true,
                _ => {}
            }
        }
        // SAFETY: the fixed writable buffer is passed with its exact capacity. XKB reports
        // required size on overflow; only complete, valid UTF-8 is delivered below.
        let written = unsafe {
            if composed {
                xkb_compose_state_get_utf8(
                    self.compose_state,
                    buffer.0.as_mut_ptr().cast(),
                    buffer.0.len(),
                )
            } else {
                xkb_state_key_get_utf8(
                    self.state,
                    key,
                    buffer.0.as_mut_ptr().cast(),
                    buffer.0.len(),
                )
            }
        };
        if composed {
            self.reset_composition();
        }
        if let Ok(length) = usize::try_from(written)
            && length > 0
            && length < buffer.0.len()
            && let Ok(text) = std::str::from_utf8(&buffer.0[..length])
        {
            consume(text);
        }
        None
    }

    pub fn new() -> Result<Self, String> {
        // SAFETY: xkbcommon creates an independent context with no caller-owned pointers.
        let context = unsafe { xkb_context_new(XKB_CONTEXT_NO_FLAGS) };
        if context.is_null() {
            return Err("xkbcommon could not create a keyboard context".into());
        }
        let (compose_table, compose_state, compose_availability) = Self::new_compose_state(context);
        Ok(Self {
            context,
            keymap: ptr::null_mut(),
            state: ptr::null_mut(),
            compose_table,
            compose_state,
            compose_availability,
        })
    }

    fn new_compose_state(
        context: *mut XkbContext,
    ) -> (
        *mut XkbComposeTable,
        *mut XkbComposeState,
        ComposeAvailability,
    ) {
        let locale = compose_locale();
        // SAFETY: `context` is live and `locale` remains NUL-terminated for the call.
        let table = unsafe {
            xkb_compose_table_new_from_locale(
                context,
                locale.as_ptr(),
                XKB_COMPOSE_COMPILE_NO_FLAGS,
            )
        };
        if table.is_null() {
            return (
                ptr::null_mut(),
                ptr::null_mut(),
                ComposeAvailability::TableUnavailable,
            );
        }
        // SAFETY: `table` is a live compose table owned by this Keyboard on success.
        let state = unsafe { xkb_compose_state_new(table, XKB_COMPOSE_STATE_NO_FLAGS) };
        if state.is_null() {
            // SAFETY: `table` was allocated above and has not been retained elsewhere.
            unsafe { xkb_compose_table_unref(table) };
            return (
                ptr::null_mut(),
                ptr::null_mut(),
                ComposeAvailability::StateUnavailable,
            );
        }
        (table, state, ComposeAvailability::Available)
    }

    /// Explains why XKB Compose input is unavailable, if this keyboard is degraded.
    pub fn compose_diagnostic(&self) -> Option<&'static str> {
        self.compose_availability.diagnostic()
    }

    /// Replaces the active keymap using the file descriptor owned by the Wayland event.
    pub fn install_keymap(&mut self, format: u32, fd: i32, size: u32) -> Result<(), String> {
        if fd < 0 {
            return Err("wl_keyboard.keymap received an invalid file descriptor".into());
        }
        // SAFETY: Wayland transfers ownership of a valid file descriptor to the client.
        // `OwnedFd` closes it on every return path, including mmap/keymap parse failures.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        if format != WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 {
            return Err("wl_keyboard.keymap uses an unsupported keymap format".into());
        }
        let size = usize::try_from(size).map_err(|_| "wl_keyboard.keymap size overflows")?;
        if size == 0 {
            return Err("wl_keyboard.keymap has an empty keymap".into());
        }
        // SAFETY: `fd` remains open while the mapping is used, and Wayland specifies a readable
        // keymap payload of exactly `size` bytes.
        let mapping = unsafe {
            mmap(
                ptr::null_mut(),
                size,
                PROT_READ,
                MAP_PRIVATE,
                fd.as_raw_fd(),
                0,
            )
        };
        if mapping == MAP_FAILED {
            return Err("unable to map the wl_keyboard.keymap file descriptor".into());
        }
        // SAFETY: `mapping` is a readable XKB text payload for this call. It is unmapped before
        // returning, after xkbcommon has parsed it.
        let keymap = unsafe {
            xkb_keymap_new_from_string(
                self.context,
                mapping.cast(),
                XKB_KEYMAP_FORMAT_TEXT_V1,
                XKB_KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        // SAFETY: `mapping` was returned by mmap with this exact length and is no longer used.
        let unmap_result = unsafe { munmap(mapping, size) };
        if unmap_result != 0 {
            if !keymap.is_null() {
                // SAFETY: This newly-created keymap has not been installed into state.
                unsafe { xkb_keymap_unref(keymap) };
            }
            return Err("unable to unmap the wl_keyboard.keymap payload".into());
        }
        if keymap.is_null() {
            return Err("xkbcommon could not parse the wl_keyboard keymap".into());
        }
        // SAFETY: `keymap` is a live object returned by xkbcommon.
        let state = unsafe { xkb_state_new(keymap) };
        if state.is_null() {
            // SAFETY: The keymap was created above and is not yet owned by this Keyboard.
            unsafe { xkb_keymap_unref(keymap) };
            return Err("xkbcommon could not create keyboard state".into());
        }

        // SAFETY: Existing objects, if any, are exclusively owned by this Keyboard.
        unsafe {
            xkb_state_unref(self.state);
            xkb_keymap_unref(self.keymap);
        }
        self.keymap = keymap;
        self.state = state;
        self.reset_composition();
        Ok(())
    }

    /// Closes a received Wayland keymap descriptor when no keyboard state exists.
    pub fn close_keymap_fd(fd: i32) {
        if fd >= 0 {
            // SAFETY: Wayland transfers ownership of this descriptor to the client.
            drop(unsafe { OwnedFd::from_raw_fd(fd) });
        }
    }

    pub fn update_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if !self.state.is_null() {
            // SAFETY: The state is owned by this Keyboard. Wayland modifier masks are xkb masks.
            unsafe { xkb_state_update_mask(self.state, depressed, latched, locked, 0, 0, group) };
        }
    }

    /// Converts an evdev key code from `wl_keyboard.key` to one UTF-8 text fragment.
    pub fn utf8_for_key(&self, evdev_key: u32) -> Option<String> {
        if self.state.is_null() {
            return None;
        }
        let keycode = evdev_key.checked_add(XKB_EVDEV_OFFSET)?;
        let mut buffer = [0_u8; 64];
        // SAFETY: `state` is live and buffer is writable for its declared length.
        let length = unsafe {
            xkb_state_key_get_utf8(
                self.state,
                keycode,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        let length = usize::try_from(length).ok()?;
        if length == 0 || length >= buffer.len() {
            return None;
        }
        std::str::from_utf8(&buffer[..length])
            .ok()
            .map(str::to_owned)
    }

    /// Whether a keymap has been installed, so a key can be turned into anything at all.
    ///
    /// A keyboard without one reads every press as nothing. That is indistinguishable at the call
    /// site from a key this shell assigns no meaning to, and the two deserve different answers:
    /// one is a fault worth saying out loud, the other is an ordinary key nobody uses.
    pub fn has_keymap(&self) -> bool {
        !self.state.is_null()
    }

    /// Converts a pressed key into an editor command or printable UTF-8 text.
    pub fn input_for_key(&mut self, evdev_key: u32) -> Option<KeyInput> {
        if self.state.is_null() {
            return None;
        }
        let keycode = evdev_key.checked_add(XKB_EVDEV_OFFSET)?;
        // SAFETY: The state is live and the keycode uses xkbcommon's evdev offset.
        let keysym = unsafe { xkb_state_key_get_one_sym(self.state, keycode) };
        let control = self.control_active();
        let shift = self.shift_active();
        let action = match keysym {
            XKB_KEY_ESCAPE => Some(KeyAction::Dismiss),
            XKB_KEY_TAB if shift => Some(KeyAction::Backtab),
            XKB_KEY_TAB => Some(KeyAction::Tab),
            XKB_KEY_ISO_LEFT_TAB => Some(KeyAction::Backtab),
            XKB_KEY_BACKSPACE => Some(KeyAction::Backspace { by_word: control }),
            XKB_KEY_DELETE => Some(KeyAction::Delete { by_word: control }),
            XKB_KEY_LEFT if self.alt_active() => Some(KeyAction::Back),
            XKB_KEY_RIGHT if self.alt_active() => Some(KeyAction::Forward),
            XKB_KEY_LEFT => Some(KeyAction::Left {
                extend: shift,
                by_word: control,
            }),
            XKB_KEY_RIGHT => Some(KeyAction::Right {
                extend: shift,
                by_word: control,
            }),
            XKB_KEY_UP => Some(KeyAction::Up),
            XKB_KEY_DOWN => Some(KeyAction::Down),
            XKB_KEY_HOME => Some(KeyAction::Home { extend: shift }),
            XKB_KEY_END => Some(KeyAction::End { extend: shift }),
            XKB_KEY_RETURN | XKB_KEY_KP_ENTER => Some(KeyAction::Activate),
            XKB_KEY_F2 => Some(KeyAction::Rename),
            XKB_KEY_MENU => Some(KeyAction::Menu),
            XKB_KEY_F10 if shift => Some(KeyAction::Menu),
            XKB_KEY_N | XKB_KEY_N_UPPER if control && shift => Some(KeyAction::NewFolder),
            XKB_KEY_H | XKB_KEY_H_UPPER if control => Some(KeyAction::ToggleHidden),
            XKB_KEY_L | XKB_KEY_L_UPPER if control => Some(KeyAction::TypePath),
            XKB_KEY_A | XKB_KEY_A_UPPER if control => Some(KeyAction::SelectAll),
            XKB_KEY_C | XKB_KEY_C_UPPER if control => Some(KeyAction::Copy),
            XKB_KEY_X | XKB_KEY_X_UPPER if control => Some(KeyAction::Cut),
            XKB_KEY_V | XKB_KEY_V_UPPER if control => Some(KeyAction::Paste),
            XKB_KEY_Y | XKB_KEY_Y_UPPER if control => Some(KeyAction::Redo),
            XKB_KEY_Z | XKB_KEY_Z_UPPER if control => Some(if shift {
                KeyAction::Redo
            } else {
                KeyAction::Undo
            }),
            _ => None,
        };
        if let Some(action) = action {
            // Navigation and shortcuts must not leave a pending dead-key sequence behind.
            self.reset_composition();
            return Some(KeyInput::Action(action));
        }
        if control {
            return None;
        }
        self.compose_input(keysym, evdev_key)
    }

    /// Returns the text/action to synthesize while this physical key remains held.
    /// A compose result is emitted only for its completing press; repeats are the
    /// ordinary text from that base key after the compose state has been reset.
    pub fn repeat_input_for_key(&self, input: &KeyInput, evdev_key: u32) -> Option<KeyInput> {
        repeat_input(input, self.utf8_for_key(evdev_key))
    }

    /// Discards a pending dead-key sequence when focus or the active keymap changes.
    pub fn reset_composition(&mut self) {
        if !self.compose_state.is_null() {
            // SAFETY: The compose state is exclusively owned by this Keyboard.
            unsafe { xkb_compose_state_reset(self.compose_state) };
        }
    }

    fn compose_input(&mut self, keysym: u32, evdev_key: u32) -> Option<KeyInput> {
        if self.compose_state.is_null() {
            return self.utf8_for_key(evdev_key).map(KeyInput::Text);
        }
        // SAFETY: The compose state is live and the keysym came from the current XKB state.
        unsafe { xkb_compose_state_feed(self.compose_state, keysym) };
        // SAFETY: The compose state is live and exclusively owned by this Keyboard.
        let status = unsafe { xkb_compose_state_get_status(self.compose_state) };
        let composed_text = (status == XKB_COMPOSE_COMPOSED)
            .then(|| self.composed_utf8())
            .flatten();
        let decision = compose_decision(status, composed_text);
        if status == XKB_COMPOSE_COMPOSED || status == XKB_COMPOSE_CANCELLED {
            self.reset_composition();
        }
        match decision {
            ComposeDecision::UseKeymapText => self.utf8_for_key(evdev_key).map(KeyInput::Text),
            ComposeDecision::Suppress => None,
            ComposeDecision::Text(text) => Some(KeyInput::ComposedText(text)),
        }
    }

    fn composed_utf8(&self) -> Option<String> {
        // SAFETY: The compose state is live. xkbcommon permits a null output buffer to query length.
        let length = unsafe { xkb_compose_state_get_utf8(self.compose_state, ptr::null_mut(), 0) };
        let length = usize::try_from(length).ok()?;
        if length == 0 || length > COMPOSE_TEXT_LIMIT {
            return None;
        }
        let mut buffer = vec![0_u8; length.checked_add(1)?];
        // SAFETY: `buffer` has the queried length plus its required trailing NUL byte.
        let written = unsafe {
            xkb_compose_state_get_utf8(self.compose_state, buffer.as_mut_ptr().cast(), buffer.len())
        };
        let written = usize::try_from(written).ok()?;
        (written == length)
            .then(|| {
                std::str::from_utf8(&buffer[..written])
                    .ok()
                    .map(str::to_owned)
            })
            .flatten()
    }

    pub fn modifiers(&self) -> Modifiers {
        Modifiers {
            control: self.control_active(),
            shift: self.shift_active(),
        }
    }

    fn control_active(&self) -> bool {
        self.modifier_active(c"Control")
    }

    /// Alt goes by the number of its modifier, being called other things by other keymaps.
    fn alt_active(&self) -> bool {
        self.modifier_active(c"Mod1")
    }

    fn shift_active(&self) -> bool {
        self.modifier_active(c"Shift")
    }

    /// Whether Caps Lock is engaged: the `Lock` modifier held by its own lock, not by a finger.
    pub fn caps_lock_active(&self) -> bool {
        if self.state.is_null() {
            return false;
        }
        // SAFETY: `state` is a live xkb state owned by this Keyboard and the name is a literal.
        let active = unsafe {
            xkb_state_mod_name_is_active(self.state, c"Lock".as_ptr(), XKB_STATE_MODS_LOCKED)
        };
        active > 0
    }

    /// The human name of the layout keys currently translate through, as the keymap spells it
    /// (`English (US)`, `Spanish`). `None` before a keymap arrives or when the keymap names
    /// nothing, which xkbcommon allows.
    pub fn layout_name(&self) -> Option<String> {
        if self.state.is_null() || self.keymap.is_null() {
            return None;
        }
        // SAFETY: `state` is a live xkb state owned by this Keyboard.
        let index = unsafe { xkb_state_serialize_layout(self.state, XKB_STATE_LAYOUT_EFFECTIVE) };
        // SAFETY: `keymap` is live and owned by this Keyboard; an out-of-range index answers null.
        let name = unsafe { xkb_keymap_layout_get_name(self.keymap, index) };
        if name.is_null() {
            return None;
        }
        // SAFETY: xkbcommon returns a NUL-terminated string owned by the keymap, which outlives
        // this call because the keymap is only released by `Drop` or `install_keymap`.
        let name = unsafe { std::ffi::CStr::from_ptr(name) };
        let name = name.to_string_lossy().trim().to_owned();
        (!name.is_empty()).then_some(name)
    }

    fn modifier_active(&self, name: &std::ffi::CStr) -> bool {
        // SAFETY: The state is live and `name` is a static NUL-terminated xkb modifier name.
        (unsafe {
            xkb_state_mod_name_is_active(self.state, name.as_ptr(), XKB_STATE_MODS_EFFECTIVE)
        }) > 0
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        // SAFETY: All pointers are either null or exclusively owned xkbcommon objects.
        unsafe {
            xkb_compose_state_unref(self.compose_state);
            xkb_compose_table_unref(self.compose_table);
            xkb_state_unref(self.state);
            xkb_keymap_unref(self.keymap);
            xkb_context_unref(self.context);
        }
    }
}

struct PrivateText([u8; COMPOSE_TEXT_LIMIT + 1]);
impl Drop for PrivateText {
    fn drop(&mut self) {
        super::secret::wipe(self.0.as_mut_ptr(), self.0.len());
    }
}

fn compose_locale() -> CString {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty())
        .and_then(|value| CString::new(value.as_bytes()).ok())
        .unwrap_or_else(|| c"C".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_policy_rejects_disabled_or_invalid_compositor_values() {
        assert_eq!(
            KeyRepeat::from_wayland(25, 600),
            Some(KeyRepeat {
                rate_per_second: 25,
                delay_millis: 600
            })
        );
        assert_eq!(KeyRepeat::from_wayland(0, 600), None);
        assert_eq!(KeyRepeat::from_wayland(-1, 600), None);
        assert_eq!(KeyRepeat::from_wayland(25, -1), None);
    }

    #[test]
    fn compose_decision_suppresses_pending_and_cancelled_sequences() {
        assert_eq!(
            compose_decision(XKB_COMPOSE_COMPOSING, None),
            ComposeDecision::Suppress
        );
        assert_eq!(
            compose_decision(XKB_COMPOSE_CANCELLED, None),
            ComposeDecision::Suppress
        );
    }

    #[test]
    fn compose_decision_emits_only_completed_utf8() {
        assert_eq!(
            compose_decision(XKB_COMPOSE_COMPOSED, Some("á".into())),
            ComposeDecision::Text("á".into())
        );
        assert_eq!(
            compose_decision(XKB_COMPOSE_COMPOSED, None),
            ComposeDecision::Suppress
        );
        assert_eq!(
            compose_decision(XKB_COMPOSE_NOTHING, None),
            ComposeDecision::UseKeymapText
        );
    }

    #[test]
    fn completed_compose_repeats_the_base_key_not_the_composed_text() {
        assert_eq!(
            repeat_input(&KeyInput::ComposedText("á".into()), Some("a".into())),
            Some(KeyInput::Text("a".into()))
        );
        assert_eq!(
            repeat_input(&KeyInput::ComposedText("á".into()), None),
            None
        );
    }

    #[test]
    fn missing_compose_resources_have_explicit_degraded_diagnostics() {
        assert_eq!(ComposeAvailability::Available.diagnostic(), None);
        assert_eq!(
            ComposeAvailability::TableUnavailable.diagnostic(),
            Some("XKB Compose table is unavailable; dead-key and Compose sequences are disabled")
        );
        assert_eq!(
            ComposeAvailability::StateUnavailable.diagnostic(),
            Some("XKB Compose state is unavailable; dead-key and Compose sequences are disabled")
        );
    }

    /// A keymap that names its one layout, handed over the way `wl_keyboard.keymap` does: as a
    /// descriptor of that many bytes, whose ownership passes to the keyboard.
    fn keyboard_with_named_layout(name: &str) -> Keyboard {
        use std::io::Write;
        use std::os::fd::IntoRawFd;
        let text = format!(
            "xkb_keymap {{\n\
             xkb_keycodes {{ minimum = 8; maximum = 255; <AD01> = 24; <RTRN> = 36; \
             <KPEN> = 104; <AB03> = 54; <AC06> = 43; <LEFT> = 113; <AB01> = 52; <AD06> = 29; }};\n\
             xkb_types {{ type \"ONE_LEVEL\" {{ modifiers = none; map[none] = Level1; \
             level_name[Level1] = \"Any\"; }}; }};\n\
             xkb_compat {{ }};\n\
             xkb_symbols {{ name[Group1] = \"{name}\"; key <AD01> {{ [ q ] }}; \
             key <RTRN> {{ [ Return ] }}; key <KPEN> {{ [ KP_Enter ] }}; \
             key <AB01> {{ [ z ] }}; key <AD06> {{ [ y ] }}; \
             key <AB03> {{ [ c ] }}; key <AC06> {{ [ h ] }}; key <LEFT> {{ [ Left ] }}; }};\n\
             }};\n"
        );
        let path = keymap_fixture_path();
        // `create_new`: a name already taken — a planted symlink included — is refused rather
        // than truncated or followed.
        let mut file = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("a keymap fixture is written");
        file.write_all(text.as_bytes())
            .expect("the fixture is written");
        file.flush().expect("the fixture is flushed");
        let file = std::fs::File::open(&path).expect("the fixture reopens");
        let _ = std::fs::remove_file(&path);
        let mut keyboard = Keyboard::new().expect("xkbcommon starts");
        let size = u32::try_from(text.len()).expect("a short keymap");
        keyboard
            .install_keymap(WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, file.into_raw_fd(), size)
            .expect("the fixture keymap compiles");
        keyboard
    }

    /// A temporary path no other fixture in this process has asked for.
    ///
    /// Tests run in parallel threads of one process, so the process id alone names one file for
    /// all of them; a count taken per call keeps two fixtures from writing, reopening and
    /// unlinking the same path at once.
    fn keymap_fixture_path() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static FIXTURES: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "rhyven-keymap-{}-{}",
            std::process::id(),
            FIXTURES.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn two_keymap_fixtures_never_share_a_path() {
        // "English (US)" is the layout two tests here name, and each runs on its own thread.
        assert_ne!(keymap_fixture_path(), keymap_fixture_path());
    }

    #[test]
    fn before_a_keymap_there_is_no_layout_and_no_caps_lock() {
        let keyboard = Keyboard::new().expect("xkbcommon starts");
        assert_eq!(keyboard.layout_name(), None);
        assert!(!keyboard.caps_lock_active());
    }

    #[test]
    fn authentication_input_delivers_borrowed_text_and_actions_without_string_events() {
        let mut keyboard = keyboard_with_named_layout("Private input fixture");
        let mut characters = Vec::new();
        assert_eq!(
            keyboard.private_input(24 - XKB_EVDEV_OFFSET, |text| characters
                .extend(text.chars())),
            None
        );
        assert_eq!(characters, ['q']);
        for key in [36, 104] {
            assert_eq!(
                keyboard.private_input(key - XKB_EVDEV_OFFSET, |_| panic!(
                    "Return must not be text"
                )),
                Some(KeyAction::Activate)
            );
        }
    }

    #[test]
    fn the_layout_name_is_the_keymaps_own() {
        let keyboard = keyboard_with_named_layout("English (US)");
        assert_eq!(keyboard.layout_name().as_deref(), Some("English (US)"));
    }

    /// Caps Lock is the `Lock` modifier held by its lock, not by a finger: the depressed mask
    /// does not light the indicator, the locked mask does.
    #[test]
    fn caps_lock_is_the_lock_modifier_locked_and_not_merely_pressed() {
        let mut keyboard = keyboard_with_named_layout("Spanish");
        // `Lock` is the second real modifier in every keymap xkbcommon compiles: bit 1.
        const LOCK_MASK: u32 = 1 << 1;
        assert!(!keyboard.caps_lock_active());
        keyboard.update_modifiers(LOCK_MASK, 0, 0, 0);
        assert!(!keyboard.caps_lock_active());
        keyboard.update_modifiers(0, 0, LOCK_MASK, 0);
        assert!(keyboard.caps_lock_active());
        keyboard.update_modifiers(0, 0, 0, 0);
        assert!(!keyboard.caps_lock_active());
    }

    /// Control is active however the compositor reports it. A latched or locked Control makes
    /// the decision a held one does — no text in the open field, nothing into the protected one —
    /// or a chord typed with it arrives as its control character instead.
    #[test]
    fn control_types_no_text_whether_held_latched_or_locked() {
        let mut keyboard = keyboard_with_named_layout("Control text fixture");
        // `Control` is the third real modifier in every keymap xkbcommon compiles: bit 2.
        const CONTROL_MASK: u32 = 1 << 2;
        // The evdev code behind the fixture's `<AD01>`, which types `q`.
        const Q: u32 = 24 - XKB_EVDEV_OFFSET;

        let decisions = [
            ("none", 0, 0, 0),
            ("held", CONTROL_MASK, 0, 0),
            ("latched", 0, CONTROL_MASK, 0),
            ("locked", 0, 0, CONTROL_MASK),
        ]
        .map(|(control, depressed, latched, locked)| {
            keyboard.update_modifiers(depressed, latched, locked, 0);
            let typed = keyboard.input_for_key(Q);
            let mut protected = Vec::new();
            let action = keyboard.private_input(Q, |text| protected.extend(text.chars()));
            (control, typed, action, protected)
        });

        assert_eq!(
            decisions,
            [
                ("none", Some(KeyInput::Text("q".into())), None, vec!['q']),
                ("held", None, None, vec![]),
                ("latched", None, None, vec![]),
                ("locked", None, None, vec![]),
            ]
        );
    }

    /// A latched or locked Control is still a shortcut: Control+C copies however Control is held
    /// instead of typing the control character the chord would otherwise produce.
    #[test]
    fn control_c_copies_whether_control_is_held_latched_or_locked() {
        let mut keyboard = keyboard_with_named_layout("Control shortcut fixture");
        // `Control` is the third real modifier in every keymap xkbcommon compiles: bit 2.
        const CONTROL_MASK: u32 = 1 << 2;
        // The evdev code behind the fixture's `<AB03>`, which types `c`.
        const C: u32 = 54 - XKB_EVDEV_OFFSET;

        let decisions = [
            ("none", 0, 0, 0),
            ("held", CONTROL_MASK, 0, 0),
            ("latched", 0, CONTROL_MASK, 0),
            ("locked", 0, 0, CONTROL_MASK),
        ]
        .map(|(control, depressed, latched, locked)| {
            keyboard.update_modifiers(depressed, latched, locked, 0);
            (control, keyboard.input_for_key(C))
        });

        let copy = || Some(KeyInput::Action(KeyAction::Copy));
        assert_eq!(
            decisions,
            [
                ("none", Some(KeyInput::Text("c".into()))),
                ("held", copy()),
                ("latched", copy()),
                ("locked", copy()),
            ]
        );
    }

    #[test]
    fn history_shortcuts_distinguish_control_z_from_both_redo_chords() {
        let mut keyboard = keyboard_with_named_layout("History shortcuts");
        const CONTROL: u32 = 1 << 2;
        const SHIFT: u32 = 1;
        const Z: u32 = 52 - XKB_EVDEV_OFFSET;
        const Y: u32 = 29 - XKB_EVDEV_OFFSET;
        assert_eq!(keyboard.input_for_key(Z), Some(KeyInput::Text("z".into())));
        keyboard.update_modifiers(CONTROL, 0, 0, 0);
        assert_eq!(
            keyboard.input_for_key(Z),
            Some(KeyInput::Action(KeyAction::Undo))
        );
        assert_eq!(
            keyboard.input_for_key(Y),
            Some(KeyInput::Action(KeyAction::Redo))
        );
        keyboard.update_modifiers(CONTROL | SHIFT, 0, 0, 0);
        assert_eq!(
            keyboard.input_for_key(Z),
            Some(KeyInput::Action(KeyAction::Redo))
        );
    }

    #[test]
    fn alt_and_an_arrow_go_back_and_the_arrow_alone_moves() {
        let mut keyboard = keyboard_with_named_layout("Back");
        // `Mod1` is the fourth real modifier in every keymap xkbcommon compiles: bit 3.
        const ALT: u32 = 1 << 3;
        const LEFT: u32 = 113 - XKB_EVDEV_OFFSET;
        let arrow = KeyAction::Left {
            extend: false,
            by_word: false,
        };
        assert_eq!(keyboard.input_for_key(LEFT), Some(KeyInput::Action(arrow)));
        keyboard.update_modifiers(ALT, 0, 0, 0);
        assert_eq!(
            keyboard.input_for_key(LEFT),
            Some(KeyInput::Action(KeyAction::Back))
        );
    }

    #[test]
    fn control_h_is_hidden_files_and_a_plain_h_is_a_letter() {
        let mut keyboard = keyboard_with_named_layout("Hidden files");
        const CONTROL: u32 = 1 << 2;
        const H: u32 = 43 - XKB_EVDEV_OFFSET;
        assert_eq!(keyboard.input_for_key(H), Some(KeyInput::Text("h".into())));
        keyboard.update_modifiers(CONTROL, 0, 0, 0);
        assert_eq!(
            keyboard.input_for_key(H),
            Some(KeyInput::Action(KeyAction::ToggleHidden))
        );
    }

    /// Shift extends a selection however it is held, so a Shift Lock (`caps:shiftlock`) selects
    /// with the arrows the way a held Shift does. Caps Lock is the `Lock` modifier, not Shift,
    /// and leaves the arrows moving the caret.
    #[test]
    fn shift_extends_a_selection_whether_held_latched_or_locked() {
        let mut keyboard = keyboard_with_named_layout("Shift selection fixture");
        // The first two real modifiers in every keymap xkbcommon compiles: bits 0 and 1.
        const SHIFT_MASK: u32 = 1 << 0;
        const LOCK_MASK: u32 = 1 << 1;
        // The evdev code behind the fixture's `<LEFT>`.
        const LEFT: u32 = 113 - XKB_EVDEV_OFFSET;

        let decisions = [
            ("none", 0, 0, 0),
            ("held", SHIFT_MASK, 0, 0),
            ("latched", 0, SHIFT_MASK, 0),
            ("locked", 0, 0, SHIFT_MASK),
            ("caps lock", 0, 0, LOCK_MASK),
        ]
        .map(|(shift, depressed, latched, locked)| {
            keyboard.update_modifiers(depressed, latched, locked, 0);
            (shift, keyboard.input_for_key(LEFT))
        });

        let left = |extend| {
            Some(KeyInput::Action(KeyAction::Left {
                extend,
                by_word: false,
            }))
        };
        assert_eq!(
            decisions,
            [
                ("none", left(false)),
                ("held", left(true)),
                ("latched", left(true)),
                ("locked", left(true)),
                ("caps lock", left(false)),
            ]
        );
    }

    /// Both Returns act. They are separate keysyms, so a mapping that names only the main one
    /// leaves the keypad's Enter doing nothing at all — no action and no text.
    #[test]
    fn both_the_main_and_the_keypad_return_activate() {
        let mut keyboard = keyboard_with_named_layout("English (US)");
        // The evdev codes behind the fixture's two keycodes, which carry xkbcommon's offset.
        const RETURN: u32 = 36 - XKB_EVDEV_OFFSET;
        const KEYPAD_ENTER: u32 = 104 - XKB_EVDEV_OFFSET;

        assert_eq!(
            keyboard.input_for_key(RETURN),
            Some(KeyInput::Action(KeyAction::Activate))
        );
        assert_eq!(
            keyboard.input_for_key(KEYPAD_ENTER),
            Some(KeyInput::Action(KeyAction::Activate))
        );
    }

    #[test]
    fn compose_state_resolves_a_latin_acute_sequence_from_a_fixture() {
        // SAFETY: xkbcommon creates an independent context with no caller-owned pointers.
        let context = unsafe { xkb_context_new(XKB_CONTEXT_NO_FLAGS) };
        assert!(
            !context.is_null(),
            "xkbcommon context should be available for tests"
        );
        let compose_definition = c"<dead_acute> <a> : \"á\"\n";
        // SAFETY: The context is live and the static Compose fixture is valid UTF-8 text.
        let table = unsafe {
            xkb_compose_table_new_from_buffer(
                context,
                compose_definition.as_ptr(),
                compose_definition.to_bytes().len(),
                c"C".as_ptr(),
                XKB_COMPOSE_FORMAT_TEXT_V1,
                XKB_COMPOSE_COMPILE_NO_FLAGS,
            )
        };
        assert!(
            !table.is_null(),
            "xkbcommon should compile the explicit Compose fixture"
        );
        // SAFETY: The table is live and exclusively owned by this test.
        let state = unsafe { xkb_compose_state_new(table, XKB_COMPOSE_STATE_NO_FLAGS) };
        assert!(
            !state.is_null(),
            "xkbcommon should create compose state from the explicit fixture"
        );
        // SAFETY: The test owns the live compose state and feeds documented XKB keysyms.
        unsafe {
            xkb_compose_state_feed(state, 0xfe51); // XKB_KEY_dead_acute
            assert_eq!(xkb_compose_state_get_status(state), XKB_COMPOSE_COMPOSING);
            xkb_compose_state_feed(state, XKB_KEY_A);
        }
        let keyboard = Keyboard {
            context,
            keymap: ptr::null_mut(),
            state: ptr::null_mut(),
            compose_table: table,
            compose_state: state,
            compose_availability: ComposeAvailability::Available,
        };
        assert_eq!(keyboard.composed_utf8().as_deref(), Some("á"));
    }
}
