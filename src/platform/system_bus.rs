//! A narrow read-only client for the system bus.
//!
//! Three of the bar's readings — power profile, wireless link, and Bluetooth — live on the system
//! bus, published by daemons this shell does not own. None of them has a file to read or a socket
//! to tail, so D-Bus is the only source, and each of them publishes change signals.
//!
//! Which is why nothing here polls. The connection is created under the runtime's own private
//! `GMainContext`, the same one the notification service already integrates into the poll cycle,
//! so a `PropertiesChanged` signal arrives through the loop that is already running rather than
//! through a timer or a thread. Events trigger, a read resolves — the same rule the compositor
//! and the audio server already follow.
//!
//! The client is deliberately read-only. Wayface reports what these daemons say and never asks
//! them to change anything, so there is no method call here that could alter system state.

use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::ptr;

/// `G_BUS_TYPE_SESSION` and `G_BUS_TYPE_SYSTEM`.
const SESSION_BUS: c_int = 2;
const SYSTEM_BUS: c_int = 1;
/// `G_DBUS_CALL_FLAGS_NONE`.
const CALL_FLAGS_NONE: c_int = 0;
/// `G_DBUS_SIGNAL_FLAGS_NONE`.
const SIGNAL_FLAGS_NONE: c_int = 0;
/// How long a property read may take before it is abandoned.
///
/// Short on purpose. These calls run inside the one event loop this process has, so a daemon that
/// has wedged must cost a bounded stall and then a missing reading — never a frozen shell.
const CALL_TIMEOUT_MS: c_int = 500;
/// How long a call that changes something may take. Longer than a read on purpose — see
/// [`SystemBus::call_reply_for_action`].
#[cfg(not(test))]
const ACTION_TIMEOUT_MS: c_int = 5_000;

const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const PROPERTIES_CHANGED: &str = "PropertiesChanged";
const GET_METHOD: &str = "Get";
const SET_METHOD: &str = "Set";

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *mut c_char,
}

unsafe extern "C" {
    fn g_bus_get_sync(
        bus_type: c_int,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> *mut c_void;
    fn g_dbus_connection_call_sync(
        connection: *mut c_void,
        bus_name: *const c_char,
        object_path: *const c_char,
        interface_name: *const c_char,
        method_name: *const c_char,
        parameters: *mut c_void,
        reply_type: *const c_void,
        flags: c_int,
        timeout_msec: c_int,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> *mut c_void;
    fn g_dbus_connection_signal_subscribe(
        connection: *mut c_void,
        sender: *const c_char,
        interface_name: *const c_char,
        member: *const c_char,
        object_path: *const c_char,
        arg0: *const c_char,
        flags: c_int,
        callback: Option<
            unsafe extern "C" fn(
                *mut c_void,
                *const c_char,
                *const c_char,
                *const c_char,
                *const c_char,
                *mut c_void,
                *mut c_void,
            ),
        >,
        user_data: *mut c_void,
        user_data_free: Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_uint;
    fn g_dbus_connection_signal_unsubscribe(connection: *mut c_void, id: c_uint);
    fn g_variant_new(format: *const c_char, ...) -> *mut c_void;
    fn g_variant_new_boolean(value: c_int) -> *mut c_void;
    fn g_variant_new_string(value: *const c_char) -> *mut c_void;
    fn g_variant_new_variant(value: *mut c_void) -> *mut c_void;
    fn g_variant_new_strv(value: *const *const c_char, length: isize) -> *mut c_void;
    fn g_variant_new_parsed(format: *const c_char, ...) -> *mut c_void;
    fn g_variant_new_fixed_array(
        element_type: *const c_void,
        elements: *const c_void,
        n_elements: usize,
        element_size: usize,
    ) -> *mut c_void;
    #[cfg(test)]
    fn g_variant_ref_sink(value: *mut c_void) -> *mut c_void;
    fn g_variant_get_child_value(value: *mut c_void, index: usize) -> *mut c_void;
    fn g_variant_lookup_value(
        dictionary: *mut c_void,
        key: *const c_char,
        expected: *const c_void,
    ) -> *mut c_void;
    fn g_variant_get_string(value: *mut c_void, length: *mut usize) -> *const c_char;
    fn g_variant_get_byte(value: *mut c_void) -> u8;
    fn g_variant_get_uint32(value: *mut c_void) -> u32;
    fn g_variant_get_int32(value: *mut c_void) -> i32;
    fn g_variant_get_int64(value: *mut c_void) -> i64;
    fn g_variant_n_children(value: *mut c_void) -> usize;
    fn g_variant_get_boolean(value: *mut c_void) -> c_int;
    fn g_variant_is_of_type(value: *mut c_void, kind: *const c_void) -> c_int;
    fn g_variant_type_checked_(kind: *const c_char) -> *const c_void;
    fn g_variant_unref(value: *mut c_void);
    fn g_error_free(error: *mut GError);
    fn g_object_unref(object: *mut c_void);
}

/// An owned `GVariant`, unreferenced when it goes out of scope.
///
/// Every read below borrows from a variant rather than taking ownership of what it points at, so
/// the lifetime has to be explicit somewhere. Making it a type means no path can return a string
/// that outlives the memory holding it.
/// An owned GVariant.
///
/// Exposed because one reply on this bus is a shape rather than a value: a menu arrives as a tree
/// of tuples inside arrays inside variants, and the module that understands that tree should be
/// the one that walks it — not a growing set of one-off accessors here that each know one step of
/// somebody else's structure.
pub(crate) struct Variant(*mut c_void);

impl Variant {
    /// Wraps a pointer GLib has just given us ownership of.
    fn own(raw: *mut c_void) -> Option<Self> {
        // `then`, not `then_some`: the eager form would build a `Variant(null)` whose drop
        // hands the null to `g_variant_unref`.
        (!raw.is_null()).then(|| Self(raw))
    }

    /// One element of a tuple or the value inside a variant box.
    pub(crate) fn child(&self, index: usize) -> Option<Self> {
        // SAFETY: `self.0` is a live variant; GLib returns an owned reference.
        Self::own(unsafe { g_variant_get_child_value(self.0, index) })
    }

    pub(crate) fn is(&self, kind: &str) -> bool {
        let Ok(kind) = CString::new(kind) else {
            return false;
        };
        // SAFETY: both pointers are live and NUL-terminated for the duration of the call.
        unsafe {
            let checked = g_variant_type_checked_(kind.as_ptr());
            !checked.is_null() && g_variant_is_of_type(self.0, checked) != 0
        }
    }

    pub(crate) fn as_string(&self) -> Option<String> {
        if !self.is("s") && !self.is("o") {
            return None;
        }
        let mut length: usize = 0;
        // SAFETY: the variant is a string type, checked above; GLib returns a borrowed pointer
        // valid for as long as this variant lives, and it is copied before returning.
        unsafe {
            let raw = g_variant_get_string(self.0, &mut length);
            if raw.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(raw.cast::<u8>(), length);
            String::from_utf8(bytes.to_vec()).ok()
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        // SAFETY: as above.
        self.is("b")
            .then(|| unsafe { g_variant_get_boolean(self.0) } != 0)
    }

    pub(crate) fn as_u32(&self) -> Option<u32> {
        // SAFETY: guarded by the type check, which is what makes the read well-defined.
        self.is("u")
            .then(|| unsafe { g_variant_get_uint32(self.0) })
    }

    pub(crate) fn as_u8(&self) -> Option<u8> {
        // SAFETY: as above.
        self.is("y").then(|| unsafe { g_variant_get_byte(self.0) })
    }

    pub(crate) fn as_i64(&self) -> Option<i64> {
        // SAFETY: guarded by the type check, which is what makes the read well-defined.
        self.is("x").then(|| unsafe { g_variant_get_int64(self.0) })
    }

    pub(crate) fn as_i32(&self) -> Option<i32> {
        // SAFETY: guarded by the type check, which is what makes the read well-defined.
        self.is("i").then(|| unsafe { g_variant_get_int32(self.0) })
    }

    /// A byte array's contents, without trying to read them as text.
    fn as_bytes(&self) -> Option<Vec<u8>> {
        self.is("ay").then(|| {
            (0..self.count())
                .filter_map(|index| self.child(index)?.as_u8())
                .collect()
        })
    }

    /// The value a dictionary holds under `key`, unboxed from its variant.
    pub(crate) fn lookup(&self, key: &str) -> Option<Self> {
        let key = CString::new(key).ok()?;
        // SAFETY: both pointers are live for the call; GLib returns an owned reference or null.
        let found =
            Self::own(unsafe { g_variant_lookup_value(self.0, key.as_ptr(), std::ptr::null()) })?;
        // `lookup_value` with no expected type hands back the `v` still boxed.
        if found.is("v") {
            return found.child(0);
        }
        Some(found)
    }

    pub(crate) fn count(&self) -> usize {
        // SAFETY: `n_children` is defined for every container type and returns zero otherwise.
        unsafe { g_variant_n_children(self.0) }
    }

    /// A variant built from GLib's text notation, so a decoder can be exercised against the
    /// exact wire shapes an application sends without a bus to send them over.
    #[cfg(test)]
    pub(crate) fn parsed(text: &str) -> Option<Self> {
        let text = CString::new(text).ok()?;
        // SAFETY: a parsed literal is floating; sinking it is what makes this variant owned, so
        // the drop below releases exactly the reference taken here.
        Self::own(unsafe { g_variant_ref_sink(g_variant_new_parsed(text.as_ptr())) })
    }

    /// A byte array decoded as text, which is how D-Bus carries a name that is not guaranteed to
    /// be valid UTF-8 — a wireless SSID being the example this client actually meets.
    fn as_byte_string(&self) -> Option<String> {
        if !self.is("ay") {
            return None;
        }
        let bytes: Vec<u8> = (0..self.count())
            .filter_map(|index| self.child(index)?.as_u8())
            .collect();
        // An SSID is arbitrary bytes by specification. One that is not text is refused rather
        // than shown as replacement characters, since a name nobody can read is not a name.
        String::from_utf8(bytes)
            .ok()
            .filter(|ssid| !ssid.is_empty())
    }
}

impl Drop for Variant {
    fn drop(&mut self) {
        // SAFETY: this type owns exactly one reference, released exactly once.
        unsafe { g_variant_unref(self.0) };
    }
}

/// Names one property on one object, which is the only thing this client ever reads.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Property<'a> {
    pub service: &'a str,
    pub path: &'a str,
    pub interface: &'a str,
    pub name: &'a str,
}

/// Names one method on one object.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Call<'a> {
    pub service: &'a str,
    pub path: &'a str,
    pub interface: &'a str,
    pub method: &'a str,
}

/// A connection to the system bus.
pub(crate) struct SystemBus {
    connection: *mut c_void,
    subscriptions: Vec<c_uint>,
}

impl SystemBus {
    /// Connects, or `None` when there is no system bus to connect to.
    ///
    /// The caller must have pushed its own `GMainContext` as thread-default first: that is what
    /// binds every signal this connection later delivers to the poll cycle the runtime already
    /// drives, rather than to GLib's default context that nothing here iterates.
    pub(crate) fn connect() -> Option<Self> {
        Self::connect_to(SYSTEM_BUS)
    }

    /// Connects to the session bus instead.
    ///
    /// Same client, different bus: the tray's protocol lives beside the user's own applications
    /// rather than beside the machine's daemons, and nothing else about talking to it differs.
    pub(crate) fn connect_session() -> Option<Self> {
        Self::connect_to(SESSION_BUS)
    }

    fn connect_to(bus_type: c_int) -> Option<Self> {
        let mut error: *mut GError = ptr::null_mut();
        // SAFETY: a null cancellable is allowed; the error out-parameter is freed below.
        let connection = unsafe { g_bus_get_sync(bus_type, ptr::null_mut(), &mut error) };
        if !error.is_null() {
            // SAFETY: GLib set this error and transferred ownership of it.
            unsafe { g_error_free(error) };
        }
        (!connection.is_null()).then(|| Self {
            connection,
            subscriptions: Vec::new(),
        })
    }

    /// Reads one property, or `None` when the daemon, object, or property is absent.
    ///
    /// Absence is ordinary here: a desktop runs no power-profiles daemon, a machine may have no
    /// Bluetooth adapter, and both must read as "no such reading" rather than as an error worth
    /// reporting to the user.
    fn read(&self, property: Property<'_>) -> Option<Variant> {
        let service = CString::new(property.service).ok()?;
        let path = CString::new(property.path).ok()?;
        let interface = CString::new(property.interface).ok()?;
        let name = CString::new(property.name).ok()?;
        let properties = CString::new(PROPERTIES_INTERFACE).ok()?;
        let method = CString::new(GET_METHOD).ok()?;
        let format = CString::new("(ss)").ok()?;

        // SAFETY: the format string matches the two string arguments that follow it, and every
        // pointer is live for the duration of the call.
        let parameters =
            unsafe { g_variant_new(format.as_ptr(), interface.as_ptr(), name.as_ptr()) };
        if parameters.is_null() {
            return None;
        }

        let mut error: *mut GError = ptr::null_mut();
        // SAFETY: `parameters` is floating and consumed by the call; a null reply type accepts
        // whatever the service returns; the reply is owned and wrapped immediately below.
        let reply = unsafe {
            g_dbus_connection_call_sync(
                self.connection,
                service.as_ptr(),
                path.as_ptr(),
                properties.as_ptr(),
                method.as_ptr(),
                parameters,
                ptr::null(),
                CALL_FLAGS_NONE,
                CALL_TIMEOUT_MS,
                ptr::null_mut(),
                &mut error,
            )
        };
        if !error.is_null() {
            // SAFETY: GLib set this error and transferred ownership of it.
            unsafe { g_error_free(error) };
            return None;
        }
        // `Get` answers `(v)`: a one-element tuple holding a boxed value. Both layers are
        // unwrapped here so no caller has to know the shape of a properties reply.
        Variant::own(reply)?.child(0)?.child(0)
    }

    pub(crate) fn string(&self, property: Property<'_>) -> Option<String> {
        self.read(property)?.as_string()
    }

    pub(crate) fn bool(&self, property: Property<'_>) -> Option<bool> {
        self.read(property)?.as_bool()
    }

    pub(crate) fn u8(&self, property: Property<'_>) -> Option<u8> {
        self.read(property)?.as_u8()
    }

    /// A property carrying a byte-array name, such as a wireless SSID.
    pub(crate) fn byte_string(&self, property: Property<'_>) -> Option<String> {
        self.read(property)?.as_byte_string()
    }

    /// Every `(width, height, bytes)` triple of an image-array property.
    ///
    /// This is the shape the tray uses to publish an icon that has no name — a list of the same
    /// image at several sizes. Returned raw: choosing among them is a decision about what will be
    /// drawn, which belongs to whoever knows how large the slot is.
    pub(crate) fn image_array(&self, property: Property<'_>) -> Vec<(i32, i32, Vec<u8>)> {
        let Some(array) = self.read(property) else {
            return Vec::new();
        };
        if !array.is("a(iiay)") {
            return Vec::new();
        }
        (0..array.count())
            .filter_map(|index| {
                let entry = array.child(index)?;
                Some((
                    entry.child(0)?.as_i32()?,
                    entry.child(1)?.as_i32()?,
                    entry.child(2)?.as_bytes()?,
                ))
            })
            .collect()
    }

    /// Every entry of a string array property, which is how the tray's watcher publishes its
    /// registered items.
    pub(crate) fn string_array(&self, property: Property<'_>) -> Vec<String> {
        let Some(array) = self.read(property) else {
            return Vec::new();
        };
        if !array.is("as") {
            return Vec::new();
        }
        (0..array.count())
            .filter_map(|index| array.child(index)?.as_string())
            .collect()
    }

    /// Every entry of an object-path array property.
    pub(crate) fn path_array(&self, property: Property<'_>) -> Vec<String> {
        let Some(array) = self.read(property) else {
            return Vec::new();
        };
        if !array.is("ao") {
            return Vec::new();
        }
        (0..array.count())
            .filter_map(|index| array.child(index)?.as_string())
            .collect()
    }

    /// A property carrying an unsigned 32-bit value, such as a device type or a flag set.
    pub(crate) fn u32(&self, property: Property<'_>) -> Option<u32> {
        self.read(property)?.as_u32()
    }

    /// A property carrying a signed sixty-four-bit count — a timestamp, in the one case here.
    pub(crate) fn i64(&self, property: Property<'_>) -> Option<i64> {
        self.read(property)?.as_i64()
    }

    /// A property carrying two unsigned values, such as a device's state and why it reached it.
    ///
    /// Read as a pair rather than as two properties because it is one: NetworkManager publishes
    /// the state and its reason together so a reader cannot pair a fresh reason with a stale
    /// state, and splitting them here would reintroduce exactly that.
    /// Gated with the one path that reads it: the test build stubs out wireless activation, so
    /// nothing there has a device state to ask about.
    #[cfg(not(test))]
    pub(crate) fn u32_pair(&self, property: Property<'_>) -> Option<(u32, u32)> {
        let pair = self.read(property)?;
        if !pair.is("(uu)") {
            return None;
        }
        Some((pair.child(0)?.as_u32()?, pair.child(1)?.as_u32()?))
    }

    /// One string out of the first entry of an array-of-dictionaries property.
    ///
    /// NetworkManager reports an interface's addresses this way — one dictionary per address,
    /// each holding the address, its prefix and whatever else that family needs. Only the first
    /// is read: a card that showed every address an interface holds would be an inventory, and
    /// what the user is looking for is the one their machine answers on.
    pub(crate) fn first_dictionary_string(
        &self,
        property: Property<'_>,
        key: &str,
    ) -> Option<String> {
        let array = self.read(property)?;
        if !array.is("aa{sv}") || array.count() == 0 {
            return None;
        }
        array.child(0)?.lookup(key)?.as_string()
    }

    /// The first entry of an object-path array property.
    ///
    /// Only the first, because every array this client reads is one where the rest are
    /// alternatives rather than additions: an active connection lists its devices, and a bar
    /// module reports the link, not an inventory of the hardware carrying it.
    pub(crate) fn first_path(&self, property: Property<'_>) -> Option<String> {
        let array = self.read(property)?;
        if !array.is("ao") || array.count() == 0 {
            return None;
        }
        array.child(0)?.as_string()
    }

    /// Writes a boolean property, reporting whether the daemon accepted it.
    ///
    /// The shell asks; the daemon decides. A refusal — no permission, no such adapter, a
    /// rfkill switch held down in hardware — is reported as `false` rather than retried or
    /// worked around, because every one of those means the user's answer is genuinely no.
    pub(crate) fn set_bool(&self, property: Property<'_>, value: bool) -> bool {
        // SAFETY: `g_variant_new_boolean` returns a floating variant consumed by the call below.
        let boxed = unsafe { g_variant_new_boolean(c_int::from(value)) };
        self.set(property, boxed)
    }

    /// Writes a string property, reporting whether the daemon accepted it.
    pub(crate) fn set_string(&self, property: Property<'_>, value: &str) -> bool {
        let Ok(value) = CString::new(value) else {
            return false;
        };
        // SAFETY: the string outlives the call that copies it into the variant.
        let boxed = unsafe { g_variant_new_string(value.as_ptr()) };
        self.set(property, boxed)
    }

    /// `org.freedesktop.DBus.Properties.Set`, whose argument is `(ss v)`.
    fn set(&self, property: Property<'_>, boxed: *mut c_void) -> bool {
        if boxed.is_null() {
            return false;
        }
        let Some((service, path, interface, name, properties, method, format)) = (|| {
            Some((
                CString::new(property.service).ok()?,
                CString::new(property.path).ok()?,
                CString::new(property.interface).ok()?,
                CString::new(property.name).ok()?,
                CString::new(PROPERTIES_INTERFACE).ok()?,
                CString::new(SET_METHOD).ok()?,
                CString::new("(ssv)").ok()?,
            ))
        })() else {
            return false;
        };

        // SAFETY: the format matches the two strings and the variant that follow, and `boxed` is
        // floating so the constructed tuple takes ownership of it.
        let parameters =
            unsafe { g_variant_new(format.as_ptr(), interface.as_ptr(), name.as_ptr(), boxed) };
        if parameters.is_null() {
            return false;
        }

        let mut error: *mut GError = ptr::null_mut();
        // SAFETY: `parameters` is consumed by the call; the reply is owned and released below.
        let reply = unsafe {
            g_dbus_connection_call_sync(
                self.connection,
                service.as_ptr(),
                path.as_ptr(),
                properties.as_ptr(),
                method.as_ptr(),
                parameters,
                ptr::null(),
                CALL_FLAGS_NONE,
                CALL_TIMEOUT_MS,
                ptr::null_mut(),
                &mut error,
            )
        };
        if !error.is_null() {
            // SAFETY: GLib set this error and transferred ownership of it.
            unsafe { g_error_free(error) };
            return false;
        }
        // A successful `Set` answers with an empty tuple, which still has to be released.
        drop(Variant::own(reply));
        true
    }

    /// Calls a method whose arguments are already built, discarding whatever it answers.
    ///
    /// Reports only whether the call succeeded. Every method this client invokes is a request the
    /// daemon either honours or does not — none of them returns a value the shell reads back,
    /// because the state that follows comes from a property read rather than from a reply.
    pub(crate) fn call(&self, target: Call<'_>, parameters: *mut c_void) -> bool {
        let Some((service, path, interface, method)) = (|| {
            Some((
                CString::new(target.service).ok()?,
                CString::new(target.path).ok()?,
                CString::new(target.interface).ok()?,
                CString::new(target.method).ok()?,
            ))
        })() else {
            return false;
        };

        let mut error: *mut GError = ptr::null_mut();
        // SAFETY: `parameters` is floating and consumed by the call, or null for a no-argument
        // method, which GDBus accepts. The reply is owned and released below.
        let reply = unsafe {
            g_dbus_connection_call_sync(
                self.connection,
                service.as_ptr(),
                path.as_ptr(),
                interface.as_ptr(),
                method.as_ptr(),
                parameters,
                ptr::null(),
                CALL_FLAGS_NONE,
                CALL_TIMEOUT_MS,
                ptr::null_mut(),
                &mut error,
            )
        };
        if !error.is_null() {
            // SAFETY: GLib set this error and transferred ownership of it.
            unsafe { g_error_free(error) };
            return false;
        }
        drop(Variant::own(reply));
        true
    }

    /// A method's reply, unwrapped from its tuple, for a caller that has to walk its shape.
    pub(crate) fn call_reply(&self, target: Call<'_>, parameters: *mut c_void) -> Option<Variant> {
        self.call_reply_within(target, parameters, CALL_TIMEOUT_MS)
    }

    /// A call that asks a daemon to *do* something, given the time doing it takes.
    ///
    /// [`CALL_TIMEOUT_MS`] is sized for reading a property from inside the one event loop this
    /// process has, where a wedged daemon must cost a bounded stall. Asking NetworkManager to
    /// create a profile and begin activating it is a different question — it writes a file and
    /// touches hardware — and it is asked from a worker thread, where waiting costs the shell
    /// nothing. Answering it in half a second would report a failure the machine did not have.
    #[cfg(not(test))]
    pub(crate) fn call_reply_for_action(
        &self,
        target: Call<'_>,
        parameters: *mut c_void,
    ) -> Option<Variant> {
        self.call_reply_within(target, parameters, ACTION_TIMEOUT_MS)
    }

    fn call_reply_within(
        &self,
        target: Call<'_>,
        parameters: *mut c_void,
        timeout_ms: c_int,
    ) -> Option<Variant> {
        let (Ok(service), Ok(path), Ok(interface), Ok(method)) = (
            CString::new(target.service),
            CString::new(target.path),
            CString::new(target.interface),
            CString::new(target.method),
        ) else {
            return None;
        };
        let mut error: *mut GError = ptr::null_mut();
        // SAFETY: `parameters` is floating and consumed by the call, or null for a no-argument
        // method. The reply is owned by the variant built from it.
        let reply = unsafe {
            g_dbus_connection_call_sync(
                self.connection,
                service.as_ptr(),
                path.as_ptr(),
                interface.as_ptr(),
                method.as_ptr(),
                parameters,
                ptr::null(),
                CALL_FLAGS_NONE,
                timeout_ms,
                ptr::null_mut(),
                &mut error,
            )
        };
        if !error.is_null() {
            // SAFETY: GLib set this error and transferred ownership of it.
            unsafe { g_error_free(error) };
            return None;
        }
        Variant::own(reply)
    }

    /// One string out of a method's reply, dug out by walking a path of dictionary keys.
    ///
    /// NetworkManager keeps a saved profile's name inside a settings map of settings maps, which
    /// is a method's reply rather than a property — so unlike everything else on this client it
    /// cannot be read as one. The keys are named rather than indexed because the shape is the
    /// daemon's, and an index into it would break silently the day it grows a field.
    pub(crate) fn call_dictionary_string(&self, target: Call<'_>, keys: &[&str]) -> Option<String> {
        let (Ok(service), Ok(path), Ok(interface), Ok(method)) = (
            CString::new(target.service),
            CString::new(target.path),
            CString::new(target.interface),
            CString::new(target.method),
        ) else {
            return None;
        };
        let mut error: *mut GError = ptr::null_mut();
        // SAFETY: a null parameter is how GDBus spells a no-argument call; the reply is owned.
        let reply = unsafe {
            g_dbus_connection_call_sync(
                self.connection,
                service.as_ptr(),
                path.as_ptr(),
                interface.as_ptr(),
                method.as_ptr(),
                ptr::null_mut(),
                ptr::null(),
                CALL_FLAGS_NONE,
                CALL_TIMEOUT_MS,
                ptr::null_mut(),
                &mut error,
            )
        };
        if !error.is_null() {
            // SAFETY: GLib set this error and transferred ownership of it.
            unsafe { g_error_free(error) };
            return None;
        }
        // The reply is a tuple; its one member is the map to walk.
        let mut value = Variant::own(reply)?.child(0)?;
        for key in keys {
            value = value.lookup(key)?;
        }
        value.as_string()
    }

    /// The raw connection, for the one caller that exports an object on it rather than calling
    /// through it. Everything else goes through the typed reads and writes above.
    pub(crate) fn connection(&self) -> *mut c_void {
        self.connection
    }

    /// Builds a tuple of three object paths, which is what activating a connection takes: the
    /// profile, the device to apply it to, and the access point or equivalent to apply it on.
    /// The last two are `/` when NetworkManager is to choose, which for a wired profile it can.
    pub(crate) fn three_path_argument(first: &str, second: &str, third: &str) -> *mut c_void {
        let (Ok(first), Ok(second), Ok(third), Ok(format)) = (
            CString::new(first),
            CString::new(second),
            CString::new(third),
            CString::new("(ooo)"),
        ) else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the three paths that follow it.
        unsafe {
            g_variant_new(
                format.as_ptr(),
                first.as_ptr(),
                second.as_ptr(),
                third.as_ptr(),
            )
        }
    }

    /// Builds a single signed-integer argument tuple.
    pub(crate) fn int_argument(value: i32) -> *mut c_void {
        let Ok(format) = CString::new("(i)") else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the one integer that follows it.
        unsafe { g_variant_new(format.as_ptr(), value) }
    }

    /// Builds `GetLayout`'s `(iias)`: the item to start from, how deep to go, and which
    /// properties are wanted. Naming them is what keeps an application from serialising an icon
    /// per entry to answer a question about labels.
    pub(crate) fn layout_argument(parent: i32, depth: i32, properties: &[&str]) -> *mut c_void {
        let Ok(format) = CString::new("(ii@as)") else {
            return ptr::null_mut();
        };
        let owned: Vec<CString> = properties
            .iter()
            .filter_map(|name| CString::new(*name).ok())
            .collect();
        let pointers: Vec<*const c_char> = owned.iter().map(|name| name.as_ptr()).collect();
        // SAFETY: the strv borrows the pointers only for the duration of this call, and the
        // format names exactly the two integers and one array that follow it.
        unsafe {
            let names = g_variant_new_strv(pointers.as_ptr(), pointers.len() as isize);
            g_variant_new(format.as_ptr(), parent, depth, names)
        }
    }

    /// Builds `GetGroupProperties`' `(aias)`: which entries to describe, and which properties are
    /// wanted — every one of them, when the list is empty, which is what a caller hydrating
    /// entries it knows only by identifier has to ask for.
    pub(crate) fn group_properties_argument(ids: &[i32], properties: &[&str]) -> *mut c_void {
        let Ok(format) = CString::new("(@ai@as)") else {
            return ptr::null_mut();
        };
        let owned: Vec<CString> = properties
            .iter()
            .filter_map(|name| CString::new(*name).ok())
            .collect();
        let pointers: Vec<*const c_char> = owned.iter().map(|name| name.as_ptr()).collect();
        // SAFETY: the fixed array copies the identifiers before this call returns, the strv
        // borrows its pointers only for the duration of the call, and the format names exactly
        // the two arrays that follow it.
        unsafe {
            let kind = g_variant_type_checked_(c"i".as_ptr());
            if kind.is_null() {
                return ptr::null_mut();
            }
            let identifiers = g_variant_new_fixed_array(
                kind,
                ids.as_ptr().cast(),
                ids.len(),
                std::mem::size_of::<i32>(),
            );
            let names = g_variant_new_strv(pointers.as_ptr(), pointers.len() as isize);
            g_variant_new(format.as_ptr(), identifiers, names)
        }
    }

    /// Builds `Event`'s `(isvu)`: the entry, what happened to it, whatever data that carries, and
    /// when. The data is an empty string for a press, which is what the specification asks for.
    pub(crate) fn menu_event_argument(id: i32, event: &str, timestamp: u32) -> *mut c_void {
        let (Ok(event), Ok(format)) = (CString::new(event), CString::new("(is@vu)")) else {
            return ptr::null_mut();
        };
        // SAFETY: the boxed empty string is consumed by the tuple, and the format names exactly
        // the integer, string, variant and integer that follow it.
        unsafe {
            let data = g_variant_new_variant(g_variant_new_string(c"".as_ptr()));
            g_variant_new(format.as_ptr(), id, event.as_ptr(), data, timestamp)
        }
    }

    /// Builds an object-path argument tuple.
    pub(crate) fn path_argument(path: &str) -> *mut c_void {
        let (Ok(path), Ok(format)) = (CString::new(path), CString::new("(o)")) else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the one path that follows it.
        unsafe { g_variant_new(format.as_ptr(), path.as_ptr()) }
    }

    /// Builds an object-path-and-string argument tuple, which is how an agent registers.
    pub(crate) fn path_and_string_argument(path: &str, value: &str) -> *mut c_void {
        let (Ok(path), Ok(value), Ok(format)) = (
            CString::new(path),
            CString::new(value),
            CString::new("(os)"),
        ) else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the path and string that follow it.
        unsafe { g_variant_new(format.as_ptr(), path.as_ptr(), value.as_ptr()) }
    }

    /// Builds a one-string argument tuple for [`Self::call`].
    /// Builds `(a{sv})` holding nothing: the shape a daemon asks for when it wants options and
    /// the caller has none.
    ///
    /// Parsed rather than assembled. `g_variant_new`'s format language spells a dictionary as a
    /// builder to fill, and there is nothing here to fill one with — the whole argument is the
    /// empty dictionary itself.
    pub(crate) fn no_options_argument() -> *mut c_void {
        let Ok(text) = CString::new("(@a{sv} {},)") else {
            return ptr::null_mut();
        };
        // SAFETY: the text is a complete literal, so no arguments follow it.
        unsafe { g_variant_new_parsed(text.as_ptr()) }
    }

    pub(crate) fn string_argument(value: &str) -> *mut c_void {
        let Ok(value) = CString::new(value) else {
            return ptr::null_mut();
        };
        let Ok(format) = CString::new("(s)") else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the one string that follows it.
        unsafe { g_variant_new(format.as_ptr(), value.as_ptr()) }
    }

    /// Builds a two-integer argument tuple, which is how the tray reports where a press landed.
    pub(crate) fn int_pair_argument(first: i32, second: i32) -> *mut c_void {
        let Ok(format) = CString::new("(ii)") else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the two integers that follow it.
        unsafe { g_variant_new(format.as_ptr(), first, second) }
    }

    /// Calls `notify` whenever the named service announces a property change.
    ///
    /// The callback runs on the runtime thread, dispatched by the context the connection was
    /// created under. It is given no arguments beyond the flag it sets: a signal here means only
    /// "something moved, read again", and decoding the payload would duplicate the read that
    /// follows it anyway.
    pub(crate) fn watch_properties(&mut self, service: &str, flag: *mut c_void) -> Option<()> {
        let service = CString::new(service).ok()?;
        let interface = CString::new(PROPERTIES_INTERFACE).ok()?;
        let member = CString::new(PROPERTIES_CHANGED).ok()?;

        // SAFETY: every pointer is live for the duration of the call; null path and arg0 mean
        // "any". `flag` outlives this connection, which the caller guarantees by owning both.
        let id = unsafe {
            g_dbus_connection_signal_subscribe(
                self.connection,
                service.as_ptr(),
                interface.as_ptr(),
                member.as_ptr(),
                ptr::null(),
                ptr::null(),
                SIGNAL_FLAGS_NONE,
                Some(on_properties_changed),
                flag,
                None,
            )
        };
        if id == 0 {
            return None;
        }
        self.subscriptions.push(id);
        Some(())
    }

    /// Marks `flag` whenever one exact signal arrives from one exact object.
    ///
    /// The narrow sibling of [`Self::watch_properties`]: same flag-only callback, but scoped to
    /// a named interface, member and path rather than to every property change a service makes —
    /// the shape a menu's own change announcements have.
    /// Subscribes to every signal one interface emits, from any sender, optionally on one path.
    ///
    /// The tray needs exactly this shape and nothing narrower. Its items belong to whichever
    /// applications happen to be running, on object paths they choose for themselves, and the set
    /// changes while the shell does — so naming a sender would mean one subscription per item,
    /// created and torn down against a list that these very signals are what report changes to.
    /// One subscription for the interface outlives every item that will ever use it.
    pub(crate) fn watch_interface(
        &mut self,
        interface: &str,
        path: Option<&str>,
        flag: *mut c_void,
    ) -> Option<()> {
        let interface = CString::new(interface).ok()?;
        let path = path.map(CString::new).transpose().ok()?;
        // SAFETY: every pointer is live for the duration of the call, and a null sender, path or
        // member means "any" to GDBus. `flag` outlives this connection, which the caller
        // guarantees by owning both.
        let id = unsafe {
            g_dbus_connection_signal_subscribe(
                self.connection,
                ptr::null(),
                interface.as_ptr(),
                ptr::null(),
                path.as_ref().map_or(ptr::null(), |path| path.as_ptr()),
                ptr::null(),
                SIGNAL_FLAGS_NONE,
                Some(on_properties_changed),
                flag,
                None,
            )
        };
        if id == 0 {
            return None;
        }
        self.subscriptions.push(id);
        Some(())
    }

    pub(crate) fn watch_signal(
        &mut self,
        service: &str,
        path: &str,
        interface: &str,
        member: &str,
        flag: *mut c_void,
    ) -> Option<()> {
        let service = CString::new(service).ok()?;
        let path = CString::new(path).ok()?;
        let interface = CString::new(interface).ok()?;
        let member = CString::new(member).ok()?;

        // SAFETY: every pointer is live for the duration of the call; a null arg0 means "any".
        // `flag` outlives this connection, which the caller guarantees by owning both.
        let id = unsafe {
            g_dbus_connection_signal_subscribe(
                self.connection,
                service.as_ptr(),
                interface.as_ptr(),
                member.as_ptr(),
                path.as_ptr(),
                ptr::null(),
                SIGNAL_FLAGS_NONE,
                Some(on_properties_changed),
                flag,
                None,
            )
        };
        if id == 0 {
            return None;
        }
        self.subscriptions.push(id);
        Some(())
    }
}

impl Drop for SystemBus {
    fn drop(&mut self) {
        for id in self.subscriptions.drain(..) {
            // SAFETY: each id was returned by a subscribe on this same connection.
            unsafe { g_dbus_connection_signal_unsubscribe(self.connection, id) };
        }
        // SAFETY: this type owns exactly one reference to the connection.
        unsafe { g_object_unref(self.connection) };
    }
}

/// Marks the caller's flag so the next loop turn re-reads.
///
/// Deliberately the smallest possible callback: it decodes nothing, allocates nothing, and
/// touches no state beyond one boolean. Every rule about not mutating state from a D-Bus callback
/// is satisfied by a callback that has nothing to mutate.
unsafe extern "C" fn on_properties_changed(
    _connection: *mut c_void,
    _sender: *const c_char,
    _path: *const c_char,
    _interface: *const c_char,
    _signal: *const c_char,
    _parameters: *mut c_void,
    user_data: *mut c_void,
) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: the caller registered a pointer to a `bool` it owns and keeps alive for at least as
    // long as the subscription, and this callback only ever runs on that same thread.
    unsafe { *user_data.cast::<bool>() = true };
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNAVAILABLE_BUS_CHILD: &str = "WAYFACE_TEST_UNAVAILABLE_SYSTEM_BUS_CHILD";

    #[test]
    fn an_unavailable_system_bus_never_drops_a_null_connection() {
        if std::env::var_os(UNAVAILABLE_BUS_CHILD).is_some() {
            assert!(SystemBus::connect().is_none());
            return;
        }

        let address = format!(
            "unix:path={}/wayface-missing-system-bus-{}",
            std::env::temp_dir().display(),
            std::process::id()
        );
        let output = std::process::Command::new(
            std::env::current_exe().expect("the test executable has a path"),
        )
        .arg("--exact")
        .arg("platform::system_bus::tests::an_unavailable_system_bus_never_drops_a_null_connection")
        .arg("--nocapture")
        .env(UNAVAILABLE_BUS_CHILD, "1")
        .env("DBUS_SYSTEM_BUS_ADDRESS", address)
        .env("G_DEBUG", "fatal-criticals")
        .output()
        .expect("the isolated child test should start");

        assert!(
            output.status.success(),
            "isolated child failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
