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
//! The client is deliberately read-only. Rhyven reports what these daemons say and never asks
//! them to change anything, so there is no method call here that could alter system state.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// `G_BUS_TYPE_SESSION` and `G_BUS_TYPE_SYSTEM`.
const SESSION_BUS: c_int = 2;
const SYSTEM_BUS: c_int = 1;
/// `G_DBUS_CALL_FLAGS_NONE`.
const CALL_FLAGS_NONE: c_int = 0;
/// GDBusConnectionFlags: authenticate as a client, then perform the bus Hello handshake.
/// https://docs.gtk.org/gio/flags.DBusConnectionFlags.html
const AUTHENTICATION_CLIENT: c_int = 1;
const MESSAGE_BUS_CONNECTION: c_int = 8;
/// `G_DBUS_SIGNAL_FLAGS_NONE`.
const SIGNAL_FLAGS_NONE: c_int = 0;
/// How long connection setup may wait before its cancellable is triggered.
///
/// Cancellation bounds the normal GLib setup path, but cannot eliminate every event-loop stall:
/// the caller still waits synchronously for GLib to return after cancellation is observed.
const CONNECTION_TIMEOUT: Duration = Duration::from_millis(500);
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

pub(crate) use super::gvariant::Variant;

pub(super) type SignalCallback = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
    *mut c_void,
);

unsafe extern "C" {
    fn g_bus_get_sync(
        bus_type: c_int,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> *mut c_void;
    fn g_dbus_address_get_for_bus_sync(
        bus_type: c_int,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> *mut c_char;
    fn g_dbus_connection_new_for_address_sync(
        address: *const c_char,
        flags: c_int,
        observer: *mut c_void,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> *mut c_void;
    fn g_free(memory: *mut c_void);
    fn g_cancellable_new() -> *mut c_void;
    fn g_cancellable_cancel(cancellable: *mut c_void);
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
        callback: Option<SignalCallback>,
        user_data: *mut c_void,
        user_data_free: Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_uint;
    fn g_dbus_connection_call_with_unix_fd_list_sync(
        connection: *mut c_void,
        bus_name: *const c_char,
        object_path: *const c_char,
        interface_name: *const c_char,
        method_name: *const c_char,
        parameters: *mut c_void,
        reply_type: *const c_void,
        flags: c_int,
        timeout_msec: c_int,
        fd_list: *mut c_void,
        out_fd_list: *mut *mut c_void,
        cancellable: *mut c_void,
        error: *mut *mut GError,
    ) -> *mut c_void;
    fn g_unix_fd_list_get_length(list: *mut c_void) -> c_int;
    fn g_unix_fd_list_get(list: *mut c_void, index: c_int, error: *mut *mut GError) -> c_int;
    fn g_dbus_connection_signal_unsubscribe(connection: *mut c_void, id: c_uint);
    fn g_dbus_connection_set_exit_on_close(connection: *mut c_void, exit_on_close: c_int);
    fn g_dbus_connection_is_closed(connection: *mut c_void) -> c_int;
    fn g_variant_new(format: *const c_char, ...) -> *mut c_void;
    fn g_variant_new_boolean(value: c_int) -> *mut c_void;
    fn g_variant_new_byte(value: u8) -> *mut c_void;
    fn g_variant_new_string(value: *const c_char) -> *mut c_void;
    fn g_variant_new_variant(value: *mut c_void) -> *mut c_void;
    fn g_variant_new_dict_entry(key: *mut c_void, value: *mut c_void) -> *mut c_void;
    fn g_variant_new_array(
        element_type: *const c_void,
        children: *const *mut c_void,
        n_children: usize,
    ) -> *mut c_void;
    fn g_variant_new_strv(value: *const *const c_char, length: isize) -> *mut c_void;
    fn g_variant_new_parsed(format: *const c_char, ...) -> *mut c_void;
    fn g_variant_new_fixed_array(
        element_type: *const c_void,
        elements: *const c_void,
        n_elements: usize,
        element_size: usize,
    ) -> *mut c_void;
    fn g_variant_type_checked_(kind: *const c_char) -> *const c_void;
    fn g_variant_ref_sink(value: *mut c_void) -> *mut c_void;
    fn g_variant_unref(value: *mut c_void);
    fn g_error_free(error: *mut GError);
    fn g_object_unref(object: *mut c_void);
}

/// Releases a floating `GVariant` when a call cannot hand it to GDBus.
///
/// # Safety
/// `variant` must be null or a floating (unowned) `GVariant` created for a call that aborted
/// before passing it to `g_dbus_connection_call_*` or `g_variant_new`.
unsafe fn discard_floating(variant: *mut c_void) {
    if !variant.is_null() {
        // SAFETY: sinking turns the floating ref into a single owned ref, immediately released.
        unsafe { g_variant_unref(g_variant_ref_sink(variant)) };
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

/// Application admission bounds, checked before copying an image-array payload.
#[derive(Clone, Copy)]
pub(crate) struct ImageArrayLimits {
    pub candidates: usize,
    pub dimension: i32,
    pub bytes: usize,
}

fn decode_image_array(array: &Variant, limits: ImageArrayLimits) -> Vec<(i32, i32, Vec<u8>)> {
    if !array.is("a(iiay)") {
        return Vec::new();
    }
    let mut remaining = limits.bytes;
    (0..array.count().min(limits.candidates))
        .filter_map(|index| {
            let entry = array.child(index)?;
            let width = entry.child(0)?.as_i32()?;
            let height = entry.child(1)?.as_i32()?;
            if width <= 0 || height <= 0 || width > limits.dimension || height > limits.dimension {
                return None;
            }
            let expected = usize::try_from(width)
                .ok()?
                .checked_mul(usize::try_from(height).ok()?)?
                .checked_mul(4)?;
            let bytes = entry.child(2)?;
            // The tuple's checked type guarantees `ay`; count measures it without a byte copy.
            if bytes.count() != expected || expected > remaining {
                return None;
            }
            let pixels = bytes.as_bytes()?;
            remaining -= expected;
            Some((width, height, pixels))
        })
        .collect()
}

fn decode_string_array(array: &Variant, items: usize, bytes: usize) -> Vec<String> {
    if !array.is("as") {
        return Vec::new();
    }
    (0..array.count().min(items))
        .filter_map(|index| array.child(index)?.as_string_within(bytes))
        .collect()
}

#[cfg(test)]
mod array_admission_tests {
    use super::*;

    const LIMITS: ImageArrayLimits = ImageArrayLimits {
        candidates: 16,
        dimension: 2,
        bytes: 8,
    };

    fn images(text: &str, limits: ImageArrayLimits) -> Vec<(i32, i32, Vec<u8>)> {
        decode_image_array(&Variant::parsed(text).expect("typed fixture"), limits)
    }

    #[test]
    fn image_admission_bounds_count_and_cumulative_copies() {
        let text = "@a(iiay) [(1,1,[255,1,2,3]), (1,1,[255,4,5,6]), (1,1,[255,7,8,9])]";
        let copied = images(text, LIMITS);
        assert_eq!(copied.len(), 2);
        assert_eq!(
            copied
                .iter()
                .map(|(_, _, bytes)| bytes.len())
                .sum::<usize>(),
            8
        );
        assert_eq!(
            images(
                text,
                ImageArrayLimits {
                    candidates: 1,
                    ..LIMITS
                }
            ),
            copied[..1]
        );
        assert!(images(text, ImageArrayLimits { bytes: 3, ..LIMITS }).is_empty());
        assert_eq!(
            images("@a(iiay) [(2,1,[255,1,2,3,255,4,5,6])]", LIMITS),
            vec![(2, 1, vec![255, 1, 2, 3, 255, 4, 5, 6])]
        );
        assert!(
            images(
                text,
                ImageArrayLimits {
                    candidates: 0,
                    ..LIMITS
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn invalid_or_over_budget_images_leave_room_for_a_later_fallback() {
        let text = "@a(iiay) [(0,1,[]), (-1,1,[]), (2147483647,2147483647,[]),
            (1,1,[0]), (1,1,[0,0,0,0,0]), (3,1,[0,0,0,0,0,0,0,0,0,0,0,0]),
            (2,2,[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]), (1,1,[255,1,2,3])]";
        assert_eq!(images(text, LIMITS), vec![(1, 1, vec![255, 1, 2, 3])]);
        // Extreme dimensions and byte budgets must not wrap, even without the practical cap.
        assert!(
            images(
                "@a(iiay) [(2147483647,2147483647,[])]",
                ImageArrayLimits {
                    dimension: i32::MAX,
                    bytes: usize::MAX,
                    ..LIMITS
                }
            )
            .is_empty()
        );
        assert!(
            images(
                text,
                ImageArrayLimits {
                    candidates: 7,
                    ..LIMITS
                }
            )
            .is_empty()
        );
        assert!(images("'wrong type'", LIMITS).is_empty());
        assert!(images("@a(iiay) []", LIMITS).is_empty());
    }

    #[test]
    fn remote_watcher_strings_have_both_item_and_byte_admission() {
        let array = Variant::parsed("['abcd', 'toolong', 'éé', 'last']").unwrap();
        assert_eq!(decode_string_array(&array, 3, 4), ["abcd", "éé"]);
        assert_eq!(decode_string_array(&array, 2, 4), ["abcd"]);
        assert!(decode_string_array(&array, 0, 4).is_empty());
        assert!(decode_string_array(&Variant::parsed("42").unwrap(), 64, 1024).is_empty());
    }
}

/// One typed hint entry in a freedesktop `org.freedesktop.Notifications.Notify` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotificationHint<'a> {
    Byte(u8),
    Bool(bool),
    String(&'a str),
}

/// Payload for an `org.freedesktop.Notifications.Notify` D-Bus method call.
pub(crate) struct DesktopNotification<'a> {
    pub(crate) app_name: &'a str,
    pub(crate) app_icon: &'a str,
    pub(crate) summary: &'a str,
    pub(crate) body: &'a str,
    pub(crate) hints: &'a [(&'a str, NotificationHint<'a>)],
    pub(crate) expire_timeout: i32,
}

fn c_string_lossless(value: &str) -> CString {
    CString::new(value).unwrap_or_else(|_| {
        let stripped: Vec<u8> = value.bytes().filter(|&byte| byte != 0).collect();
        CString::new(stripped).expect("filtered bytes contain no NUL")
    })
}

fn build_notification_parameters(notification: &DesktopNotification<'_>) -> *mut c_void {
    let app_name = c_string_lossless(notification.app_name);
    let app_icon = c_string_lossless(notification.app_icon);
    let summary = c_string_lossless(notification.summary);
    let body = c_string_lossless(notification.body);

    let mut entries: Vec<*mut c_void> = Vec::with_capacity(notification.hints.len());
    for &(key, value) in notification.hints {
        let key = c_string_lossless(key);
        // SAFETY: strings outlive the constructor calls; floating variants are consumed by
        // `g_variant_new_variant` / `g_variant_new_dict_entry` or discarded on null.
        let entry = unsafe {
            let raw_value = match value {
                NotificationHint::Byte(byte) => g_variant_new_byte(byte),
                NotificationHint::Bool(flag) => g_variant_new_boolean(c_int::from(flag)),
                NotificationHint::String(text) => {
                    let text = c_string_lossless(text);
                    g_variant_new_string(text.as_ptr())
                }
            };
            if raw_value.is_null() {
                ptr::null_mut()
            } else {
                let key_variant = g_variant_new_string(key.as_ptr());
                let boxed = g_variant_new_variant(raw_value);
                if key_variant.is_null() || boxed.is_null() {
                    discard_floating(key_variant);
                    discard_floating(boxed);
                    ptr::null_mut()
                } else {
                    g_variant_new_dict_entry(key_variant, boxed)
                }
            }
        };
        if entry.is_null() {
            for pending in entries {
                // SAFETY: each entry is still floating because `g_variant_new_array` was not called.
                unsafe { discard_floating(pending) };
            }
            return ptr::null_mut();
        }
        entries.push(entry);
    }

    // SAFETY: `{sv}` is a valid GVariantType; `entries` holds floating `{sv}` variants consumed by
    // `g_variant_new_array`; `actions` and `hints` are floating and consumed by `g_variant_new`.
    unsafe {
        let entry_type = g_variant_type_checked_(c"{sv}".as_ptr());
        if entry_type.is_null() {
            for pending in entries {
                discard_floating(pending);
            }
            return ptr::null_mut();
        }
        let array_ptr = if entries.is_empty() {
            ptr::null()
        } else {
            entries.as_ptr()
        };
        let hints = g_variant_new_array(entry_type, array_ptr, entries.len());
        if hints.is_null() {
            for pending in entries {
                discard_floating(pending);
            }
            return ptr::null_mut();
        }
        let empty_actions: [*const c_char; 0] = [];
        let actions = g_variant_new_strv(empty_actions.as_ptr(), 0);
        if actions.is_null() {
            discard_floating(hints);
            return ptr::null_mut();
        }
        let tuple = g_variant_new(
            c"(susss@as@a{sv}i)".as_ptr(),
            app_name.as_ptr(),
            0_u32,
            app_icon.as_ptr(),
            summary.as_ptr(),
            body.as_ptr(),
            actions,
            hints,
            notification.expire_timeout,
        );
        if tuple.is_null() {
            discard_floating(actions);
            discard_floating(hints);
        }
        tuple
    }
}

/// Names one method on one object.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Call<'a> {
    pub service: &'a str,
    pub path: &'a str,
    pub interface: &'a str,
    pub method: &'a str,
}

/// A temporary deadline that cancels an operation from a helper thread.
///
/// The operation itself remains on its caller thread. This is important for `g_bus_get_sync`,
/// whose connection must inherit the caller's thread-default `GMainContext`.
struct DeadlineCancellation {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DeadlineCancellation {
    fn start(timeout: Duration, cancel: impl FnOnce() + Send + 'static) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let timer_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("rhyven-dbus-deadline".into())
            .spawn(move || {
                let deadline = Instant::now()
                    .checked_add(timeout)
                    .unwrap_or_else(Instant::now);
                loop {
                    if timer_stop.load(Ordering::Acquire) {
                        return;
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        if !timer_stop.swap(true, Ordering::AcqRel) {
                            cancel();
                        }
                        return;
                    }
                    thread::park_timeout(remaining);
                }
            })
            .ok()?;
        Some(Self {
            stop,
            thread: Some(thread),
        })
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

impl Drop for DeadlineCancellation {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Runs a caller-thread operation while a temporary helper can invoke its thread-safe cancel.
fn run_with_deadline<T>(
    timeout: Duration,
    operation: impl FnOnce() -> T,
    cancel: impl FnOnce() + Send + 'static,
) -> Option<T> {
    let mut deadline = DeadlineCancellation::start(timeout, cancel)?;
    let result = operation();
    deadline.stop();
    Some(result)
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
        Self::connect_using(|cancellable, error| {
            // SAFETY: connect_using retains the cancellable and supplies an empty error slot.
            unsafe { g_bus_get_sync(bus_type, cancellable, error) }
        })
    }

    /// A worker-owned session connection, independent of retained shared singleton references.
    /// GIO prescribes address lookup plus these flags for private bus connections:
    /// https://docs.gtk.org/gio/func.bus_get_sync.html
    pub(crate) fn connect_session_private() -> Option<Self> {
        Self::connect_using(|cancellable, error| {
            // SAFETY: the cancellable is live and error starts empty. The address is owned.
            let address =
                unsafe { g_dbus_address_get_for_bus_sync(SESSION_BUS, cancellable, error) };
            if address.is_null() {
                return ptr::null_mut();
            }
            // SAFETY: address is NUL-terminated and live until after this synchronous call;
            // successful lookup leaves error empty. No custom authentication observer is needed.
            let connection = unsafe {
                g_dbus_connection_new_for_address_sync(
                    address,
                    AUTHENTICATION_CLIENT | MESSAGE_BUS_CONNECTION,
                    ptr::null_mut(),
                    cancellable,
                    error,
                )
            };
            // SAFETY: address was allocated by GIO and is no longer borrowed by the constructor.
            unsafe { g_free(address.cast()) };
            connection
        })
    }

    fn connect_using(
        connect: impl FnOnce(*mut c_void, *mut *mut GError) -> *mut c_void,
    ) -> Option<Self> {
        // SAFETY: GLib returns a new owned reference, or null on allocation failure.
        let cancellable = unsafe { g_cancellable_new() };
        if cancellable.is_null() {
            return None;
        }
        let cancellable_address = cancellable as usize;
        let mut error: *mut GError = ptr::null_mut();
        let connection = run_with_deadline(
            CONNECTION_TIMEOUT,
            || {
                // Address lookup and authentication share one deadline, on the caller thread.
                connect(cancellable, &mut error)
            },
            move || {
                // SAFETY: `g_cancellable_cancel` is thread-safe. The caller retains the sole owned
                // reference, and joins this helper before unreferring it.
                unsafe { g_cancellable_cancel(cancellable_address as *mut c_void) }
            },
        );
        let Some(connection) = connection else {
            // The helper could not start; the caller still owns this cancellable reference.
            // SAFETY: `cancellable` is the live reference returned above.
            unsafe { g_object_unref(cancellable) };
            return None;
        };
        // The helper has stopped and joined before this reference is released, so its borrowed
        // pointer can no longer be used.
        // SAFETY: `cancellable` is the live reference returned above.
        unsafe { g_object_unref(cancellable) };
        if !error.is_null() {
            // SAFETY: GLib set this error and transferred ownership of it.
            unsafe { g_error_free(error) };
            if !connection.is_null() {
                // SAFETY: an errored setup must not leak a connection returned alongside it.
                unsafe { g_object_unref(connection) };
            }
            return None;
        }
        if connection.is_null() {
            return None;
        }
        // The shared bus singletons default to ending the process when the connection closes.
        // A daemon restarting, or a session bus going away, would then take the bar, the
        // notifications and the idle lock with it — and nothing here ever chose that. Closed is
        // reported by [`Self::is_closed`] instead, and the owner reconnects on its own terms.
        // SAFETY: `connection` was just returned live by GDBus.
        unsafe { g_dbus_connection_set_exit_on_close(connection, 0) };
        Some(Self {
            connection,
            subscriptions: Vec::new(),
        })
    }

    /// Whether the connection has closed under this object.
    ///
    /// A closed connection answers every call with an error and delivers no signal; the
    /// subscriptions on it are dead weight. The only cure is a fresh connection, which means a
    /// fresh everything that was attached to this one.
    pub(crate) fn is_closed(&self) -> bool {
        // SAFETY: the connection is owned by this value and unreferenced only in `Drop`.
        unsafe { g_dbus_connection_is_closed(self.connection) != 0 }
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
        // SAFETY: the call above returned without setting an error, so `reply` is the owned
        // variant GLib transferred for a successful call.
        unsafe { Variant::own(reply) }?.child(0)?.child(0)
    }

    pub(crate) fn string(&self, property: Property<'_>) -> Option<String> {
        self.read(property)?.as_string()
    }

    pub(crate) fn string_within(&self, property: Property<'_>, bytes: usize) -> Option<String> {
        self.read(property)?.as_string_within(bytes)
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

    /// Admissible `(width, height, bytes)` triples, bounded before copying from GLib.
    ///
    /// This is the shape the tray uses to publish an icon that has no name — a list of the same
    /// image at several sizes. Returned raw: choosing among them is a decision about what will be
    /// drawn, which belongs to whoever knows how large the slot is.
    pub(crate) fn image_array(
        &self,
        property: Property<'_>,
        limits: ImageArrayLimits,
    ) -> Vec<(i32, i32, Vec<u8>)> {
        let Some(array) = self.read(property) else {
            return Vec::new();
        };
        decode_image_array(&array, limits)
    }

    /// A bounded prefix of a string array, refusing oversized strings before copying them.
    pub(crate) fn string_array(
        &self,
        property: Property<'_>,
        items: usize,
        bytes: usize,
    ) -> Vec<String> {
        let Some(array) = self.read(property) else {
            return Vec::new();
        };
        decode_string_array(&array, items, bytes)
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
            // SAFETY: `boxed` is a floating variant that was never handed to `g_variant_new`.
            unsafe { discard_floating(boxed) };
            return false;
        };

        // SAFETY: the format matches the two strings and the variant that follow, and `boxed` is
        // floating so the constructed tuple takes ownership of it.
        let parameters =
            unsafe { g_variant_new(format.as_ptr(), interface.as_ptr(), name.as_ptr(), boxed) };
        if parameters.is_null() {
            // SAFETY: `g_variant_new` failed before consuming `boxed`.
            unsafe { discard_floating(boxed) };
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
        // SAFETY: the call above returned without setting an error, so `reply` is the owned
        // variant GLib transferred for a successful call.
        drop(unsafe { Variant::own(reply) });
        true
    }

    /// Sends a desktop notification directly over `org.freedesktop.Notifications.Notify` on this
    /// bus connection (typically a private session bus).
    #[cfg(not(test))]
    pub(crate) fn send_notification(&self, notification: &DesktopNotification<'_>) -> bool {
        let parameters = build_notification_parameters(notification);
        if parameters.is_null() {
            return false;
        }
        self.call(
            Call {
                service: "org.freedesktop.Notifications",
                path: "/org/freedesktop/Notifications",
                interface: "org.freedesktop.Notifications",
                method: "Notify",
            },
            parameters,
        )
    }

    #[cfg(test)]
    pub(crate) fn encode_notification(notification: &DesktopNotification<'_>) -> Option<Variant> {
        let raw = build_notification_parameters(notification);
        if raw.is_null() {
            return None;
        }
        // SAFETY: `raw` is a newly created floating tuple; sinking turns it into one owned ref.
        unsafe { Variant::own(g_variant_ref_sink(raw)) }
    }

    /// Calls a method with [`ACTION_TIMEOUT_MS`], returning the D-Bus error text on failure.
    #[cfg(not(test))]
    pub(crate) fn call_for_action(
        &self,
        target: Call<'_>,
        parameters: *mut c_void,
    ) -> Result<(), String> {
        let Some((service, path, interface, method)) = (|| {
            Some((
                CString::new(target.service).ok()?,
                CString::new(target.path).ok()?,
                CString::new(target.interface).ok()?,
                CString::new(target.method).ok()?,
            ))
        })() else {
            // SAFETY: `parameters` is floating (or null) and was not handed to GDBus.
            unsafe { discard_floating(parameters) };
            return Err("invalid D-Bus target".into());
        };

        let mut error: *mut GError = ptr::null_mut();
        // SAFETY: `parameters` is floating and consumed by the call, or null for a no-argument
        // method. The reply or error is owned and released below.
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
                ACTION_TIMEOUT_MS,
                ptr::null_mut(),
                &mut error,
            )
        };
        if !error.is_null() {
            // SAFETY: GLib set `error` and transferred ownership; `message` is NUL-terminated when
            // non-null and remains valid until `g_error_free`.
            let message = unsafe {
                let raw = (*error).message;
                if raw.is_null() {
                    "D-Bus call failed".to_owned()
                } else {
                    CStr::from_ptr(raw)
                        .to_str()
                        .unwrap_or("D-Bus call failed")
                        .to_owned()
                }
            };
            // SAFETY: GLib transferred ownership of `error`.
            unsafe { g_error_free(error) };
            return Err(message);
        }
        // SAFETY: the call succeeded, so `reply` is the owned variant GLib transferred.
        drop(unsafe { Variant::own(reply) });
        Ok(())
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
            // SAFETY: `parameters` is floating (or null) and was not handed to GDBus.
            unsafe { discard_floating(parameters) };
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
        // SAFETY: the call above returned without setting an error, so `reply` is the owned
        // variant GLib transferred for a successful call.
        drop(unsafe { Variant::own(reply) });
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
            // SAFETY: `parameters` is floating (or null) and was not handed to GDBus.
            unsafe { discard_floating(parameters) };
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
        // SAFETY: the call above returned without setting an error, so `reply` is the owned
        // variant GLib transferred for a successful call.
        unsafe { Variant::own(reply) }
    }

    /// Calls a method whose reply carries one file descriptor, and takes ownership of it.
    ///
    /// The only shape here that needs it, and the reason it is worth an FFI entry of its own:
    /// logind hands out an inhibitor as a descriptor rather than as a token, and **the lock is
    /// held for exactly as long as that descriptor stays open**. Nothing is written to it and
    /// nothing is read from it; closing it — deliberately, or by this process ending however it
    /// ends — is what releases the inhibitor. So the descriptor is returned as an [`OwnedFd`],
    /// which makes the holder of the lock the holder of a value rather than a promise to call
    /// something later.
    ///
    /// Exactly one descriptor. A reply carrying none, or more than one, is refused rather than
    /// partly taken: every method this is used for answers `(h)`, and a reply of another shape is
    /// a daemon this shell does not understand rather than one to guess at.
    pub(crate) fn call_reply_with_fd(
        &self,
        target: Call<'_>,
        parameters: *mut c_void,
    ) -> Option<OwnedFd> {
        let (Ok(service), Ok(path), Ok(interface), Ok(method)) = (
            CString::new(target.service),
            CString::new(target.path),
            CString::new(target.interface),
            CString::new(target.method),
        ) else {
            // SAFETY: `parameters` is floating (or null) and was not handed to GDBus.
            unsafe { discard_floating(parameters) };
            return None;
        };
        let mut error: *mut GError = ptr::null_mut();
        let mut fd_list: *mut c_void = ptr::null_mut();
        // SAFETY: `parameters` is floating and consumed by the call; a null incoming fd list
        // sends none; the reply and the out fd list are owned and released below.
        let reply = unsafe {
            g_dbus_connection_call_with_unix_fd_list_sync(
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
                &mut fd_list,
                ptr::null_mut(),
                &mut error,
            )
        };
        if !error.is_null() {
            // SAFETY: GLib set this error and transferred ownership of it; release any out fd list.
            unsafe {
                g_error_free(error);
                if !fd_list.is_null() {
                    g_object_unref(fd_list);
                }
            }
            return None;
        }
        // SAFETY: the call above returned without setting an error, so `reply` is the owned
        // variant GLib transferred for a successful call.
        drop(unsafe { Variant::own(reply) });
        let taken = take_only_fd(fd_list);
        if !fd_list.is_null() {
            // SAFETY: the call transferred one reference to this list, whether or not a
            // descriptor was taken from it.
            unsafe { g_object_unref(fd_list) };
        }
        taken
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
        // SAFETY: the call above returned without setting an error, so `reply` is the owned
        // variant GLib transferred for a successful call.
        let mut value = unsafe { Variant::own(reply) }?.child(0)?;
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

    /// Verifies that the D-Bus unique name `sender` currently owns well-known `service` on
    /// `connection`. Fails closed on any bus error or mismatch.
    ///
    /// # Safety
    /// `connection` must be a live `GDBusConnection` pointer, and `sender` must be null or a
    /// NUL-terminated D-Bus unique name valid for the duration of this call.
    pub(crate) unsafe fn sender_owns_service(
        connection: *mut c_void,
        sender: *const c_char,
        service: &CStr,
    ) -> bool {
        if connection.is_null() || sender.is_null() {
            return false;
        }
        // SAFETY: `sender` is non-null and NUL-terminated per the caller contract.
        let Ok(sender) = (unsafe { CStr::from_ptr(sender) }).to_str() else {
            return false;
        };
        if sender.is_empty() {
            return false;
        }
        // SAFETY: `service` is a valid NUL-terminated string; `(s)` builds a floating tuple.
        let parameters = unsafe { g_variant_new(c"(s)".as_ptr(), service.as_ptr()) };
        if parameters.is_null() {
            return false;
        }
        let mut error: *mut GError = ptr::null_mut();
        // SAFETY: `connection` is live, `parameters` is floating and consumed by GDBus, and
        // `reply` / `error` are owned by this call and released before returning.
        let reply = unsafe {
            g_dbus_connection_call_sync(
                connection,
                c"org.freedesktop.DBus".as_ptr(),
                c"/org/freedesktop/DBus".as_ptr(),
                c"org.freedesktop.DBus".as_ptr(),
                c"GetNameOwner".as_ptr(),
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
        // SAFETY: the call succeeded, so `reply` is an owned `(s)` GVariant.
        let owner = unsafe { Variant::own(reply) }
            .and_then(|tuple| tuple.child(0))
            .and_then(|name| name.as_string());
        owner.as_deref() == Some(sender)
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

    /// Builds the object path and signed microsecond offset for MPRIS SetPosition.
    pub(crate) fn position_argument(path: &str, micros: i64) -> Option<*mut c_void> {
        // Only object paths read from a typed D-Bus `o` are passed here.
        let path = CString::new(path).ok()?;
        // SAFETY: `(ox)` takes a valid NUL-terminated object path and a signed 64-bit value.
        Some(unsafe { g_variant_new(c"(ox)".as_ptr(), path.as_ptr(), micros) })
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

    /// Builds a four-string argument tuple, which is what asking logind for an inhibitor takes:
    /// what to hold off, who is asking, why, and how firmly.
    pub(crate) fn four_string_argument(
        first: &str,
        second: &str,
        third: &str,
        fourth: &str,
    ) -> *mut c_void {
        let (Ok(first), Ok(second), Ok(third), Ok(fourth), Ok(format)) = (
            CString::new(first),
            CString::new(second),
            CString::new(third),
            CString::new(fourth),
            CString::new("(ssss)"),
        ) else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the four strings that follow it.
        unsafe {
            g_variant_new(
                format.as_ptr(),
                first.as_ptr(),
                second.as_ptr(),
                third.as_ptr(),
                fourth.as_ptr(),
            )
        }
    }

    /// Builds a single boolean argument tuple.
    pub(crate) fn bool_argument(value: bool) -> *mut c_void {
        let Ok(format) = CString::new("(b)") else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the one boolean that follows it, widened to the `int`
        // a variadic call passes it as.
        unsafe { g_variant_new(format.as_ptr(), c_int::from(value)) }
    }

    /// Builds a single unsigned-integer argument tuple, which is how a process asks about itself.
    pub(crate) fn unsigned_argument(value: u32) -> *mut c_void {
        let Ok(format) = CString::new("(u)") else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the one unsigned value that follows it.
        unsafe { g_variant_new(format.as_ptr(), value) }
    }

    /// Builds a `(ssu)` tuple, used by `org.freedesktop.login1.Session.SetBrightness`.
    #[cfg(not(test))]
    pub(crate) fn two_strings_and_u32_argument(
        first: &str,
        second: &str,
        value: u32,
    ) -> *mut c_void {
        let (Ok(first), Ok(second)) = (CString::new(first), CString::new(second)) else {
            return ptr::null_mut();
        };
        // SAFETY: the format `(ssu)` matches the two NUL-terminated strings and u32 that follow.
        unsafe { g_variant_new(c"(ssu)".as_ptr(), first.as_ptr(), second.as_ptr(), value) }
    }

    /// Builds a two-integer argument tuple, which is how the tray reports where a press landed.
    pub(crate) fn int_pair_argument(first: i32, second: i32) -> *mut c_void {
        let Ok(format) = CString::new("(ii)") else {
            return ptr::null_mut();
        };
        // SAFETY: the format names exactly the two integers that follow it.
        unsafe { g_variant_new(format.as_ptr(), first, second) }
    }

    /// How many subscriptions this connection holds, for a caller about to make several.
    ///
    /// Taken before the first and handed back to [`Self::unsubscribe_since`] if any of them
    /// fails, so a half-registered caller can undo exactly its own and nobody else's.
    pub(crate) fn subscription_mark(&self) -> usize {
        self.subscriptions.len()
    }

    /// Drops every subscription made since `mark`.
    ///
    /// A subscription outliving the value whose address it writes to is a use-after-free on the
    /// next signal, so a caller that cannot finish registering must not leave the earlier ones.
    pub(crate) fn unsubscribe_since(&mut self, mark: usize) {
        for id in subscriptions_since(&mut self.subscriptions, mark) {
            // SAFETY: each id was returned by a subscribe on this same connection.
            unsafe { g_dbus_connection_signal_unsubscribe(self.connection, id) };
        }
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
        // SAFETY: the owner keeps the boxed flag alive until the bus unsubscribes.
        unsafe { self.watch_interface_with(interface, path, on_properties_changed, flag) }
    }

    /// Like `watch_interface`, for consumers that need to distinguish senders.
    ///
    /// # Safety
    /// `data` must stay valid for `callback` until unsubscribe on this same thread.
    pub(super) unsafe fn watch_interface_with(
        &mut self,
        interface: &str,
        path: Option<&str>,
        callback: SignalCallback,
        data: *mut c_void,
    ) -> Option<()> {
        let interface = CString::new(interface).ok()?;
        let path = path.map(CString::new).transpose().ok()?;
        // SAFETY: GDBus copies the filters. The caller owns the callback data.
        let id = unsafe {
            g_dbus_connection_signal_subscribe(
                self.connection,
                ptr::null(),
                interface.as_ptr(),
                ptr::null(),
                path.as_ref().map_or(ptr::null(), |path| path.as_ptr()),
                ptr::null(),
                SIGNAL_FLAGS_NONE,
                Some(callback),
                data,
                None,
            )
        };
        if id == 0 {
            return None;
        }
        self.subscriptions.push(id);
        Some(())
    }

    /// Limit NameOwnerChanged at the broker: unrelated clients opening and closing
    /// connections must not each cause a player discovery round trip.
    ///
    /// # Safety
    /// `data` must stay valid for `callback` until unsubscribe on this same thread.
    pub(super) unsafe fn watch_names_with(
        &mut self,
        namespace: &CStr,
        callback: SignalCallback,
        data: *mut c_void,
    ) -> Option<()> {
        const MATCH_ARG0_NAMESPACE: c_int = 1 << 1;
        // SAFETY: all names live through subscribe. As with watch_interface_with,
        // the owning loop keeps `data` alive until the bus unsubscribes.
        let id = unsafe {
            g_dbus_connection_signal_subscribe(
                self.connection,
                c"org.freedesktop.DBus".as_ptr(),
                c"org.freedesktop.DBus".as_ptr(),
                c"NameOwnerChanged".as_ptr(),
                c"/org/freedesktop/DBus".as_ptr(),
                namespace.as_ptr(),
                MATCH_ARG0_NAMESPACE,
                Some(callback),
                data,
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

/// The subscriptions made after `mark`, taken out of the list.
///
/// Pure so the arithmetic that decides what a failed caller undoes can be tested without a bus.
/// A mark past the end takes nothing: it can only mean the list shrank under the caller, and
/// unsubscribing somebody else's watches would be the worse of the two mistakes.
fn subscriptions_since(subscriptions: &mut Vec<c_uint>, mark: usize) -> Vec<c_uint> {
    if mark >= subscriptions.len() {
        return Vec::new();
    }
    subscriptions.split_off(mark)
}

impl Drop for SystemBus {
    fn drop(&mut self) {
        for id in subscriptions_since(&mut self.subscriptions, 0) {
            // SAFETY: each id was returned by a subscribe on this same connection.
            unsafe { g_dbus_connection_signal_unsubscribe(self.connection, id) };
        }
        // SAFETY: this type owns exactly one reference to the connection.
        unsafe { g_object_unref(self.connection) };
    }
}

/// Takes the one descriptor a reply carried, or nothing when it carried any other number.
///
/// `g_unix_fd_list_get` duplicates rather than steals, so the list may still be released
/// afterwards and the returned descriptor is this process's own.
fn take_only_fd(list: *mut c_void) -> Option<OwnedFd> {
    if list.is_null() {
        return None;
    }
    // SAFETY: the list is a live `GUnixFDList` transferred by the call above.
    if unsafe { g_unix_fd_list_get_length(list) } != 1 {
        return None;
    }
    let mut error: *mut GError = ptr::null_mut();
    // SAFETY: index zero exists because the length is one; the error out-parameter is freed
    // below and the returned descriptor is a duplicate this process owns.
    let fd: RawFd = unsafe { g_unix_fd_list_get(list, 0, &mut error) };
    if !error.is_null() {
        // SAFETY: GLib set this error and transferred ownership of it.
        unsafe { g_error_free(error) };
        return None;
    }
    if fd < 0 {
        return None;
    }
    // SAFETY: the descriptor is a fresh duplicate owned by this process and by nothing else.
    Some(unsafe { OwnedFd::from_raw_fd(fd) })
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

    const UNAVAILABLE_BUS_CHILD: &str = "RHYVEN_TEST_UNAVAILABLE_SYSTEM_BUS_CHILD";

    /// A caller that fails partway undoes its own watches and leaves every earlier one alone.
    ///
    /// The bus itself cannot be stood up without a live daemon, so what is proved here is the
    /// arithmetic that decides which ids are unsubscribed — which is the whole of the decision.
    #[test]
    fn a_failed_caller_takes_back_its_own_subscriptions_and_no_others() {
        let mut held = vec![1, 2, 3, 4];
        // Two watches registered after the mark, then a third that failed: only those two go.
        assert_eq!(subscriptions_since(&mut held, 2), vec![3, 4]);
        assert_eq!(held, vec![1, 2]);
        // Nothing registered since the mark is nothing to take back.
        assert_eq!(subscriptions_since(&mut held, 2), Vec::new());
        assert_eq!(held, vec![1, 2]);
        // A mark past the end never reaches for somebody else's.
        assert_eq!(subscriptions_since(&mut held, 9), Vec::new());
        assert_eq!(held, vec![1, 2]);
        // Zero is the whole list, which is what dropping the connection asks for.
        assert_eq!(subscriptions_since(&mut held, 0), vec![1, 2]);
        assert!(held.is_empty());
    }

    #[test]
    fn a_deadline_cancels_a_fake_operation_without_a_bus() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread;
        use std::time::Duration;

        let cancelled = Arc::new(AtomicBool::new(false));
        let operation_cancelled = Arc::clone(&cancelled);
        let cancel = Arc::clone(&cancelled);
        let completed = run_with_deadline(
            Duration::ZERO,
            move || {
                while !operation_cancelled.load(Ordering::Acquire) {
                    thread::yield_now();
                }
                true
            },
            move || cancel.store(true, Ordering::Release),
        );

        assert_eq!(completed, Some(true));
    }

    #[test]
    fn an_immediate_success_stops_and_joins_the_deadline_helper() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let cleaned_up = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let probe = Dropped(Arc::clone(&cleaned_up));
        let cancel_called = Arc::clone(&cancelled);
        let result = run_with_deadline(
            Duration::from_secs(60),
            || 42,
            move || {
                cancel_called.store(true, Ordering::Release);
                let _probe = probe;
            },
        );

        assert_eq!(result, Some(42));
        assert!(!cancelled.load(Ordering::Acquire));
        assert!(cleaned_up.load(Ordering::Acquire));
    }

    #[test]
    fn an_unavailable_system_bus_never_drops_a_null_connection() {
        if std::env::var_os(UNAVAILABLE_BUS_CHILD).is_some() {
            assert!(SystemBus::connect().is_none());
            return;
        }

        let address = format!(
            "unix:path={}/rhyven-missing-system-bus-{}",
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

    #[test]
    fn sender_owns_service_fails_closed_on_null_or_unowned_service() {
        // SAFETY: null connection/sender must be rejected before calling GDBus.
        assert!(!unsafe {
            SystemBus::sender_owns_service(ptr::null_mut(), c":1.1".as_ptr(), c"org.bluez")
        });
        if let Some(bus) = SystemBus::connect_session_private() {
            // SAFETY: `bus.connection()` is live; null and empty senders fail closed.
            assert!(!unsafe {
                SystemBus::sender_owns_service(bus.connection(), ptr::null(), c"org.bluez")
            });
            assert!(!unsafe {
                SystemBus::sender_owns_service(bus.connection(), c"".as_ptr(), c"org.bluez")
            });
            assert!(!unsafe {
                SystemBus::sender_owns_service(
                    bus.connection(),
                    c":1.999999".as_ptr(),
                    c"org.freedesktop.DBus",
                )
            });
            // `org.freedesktop.DBus` owns itself on every D-Bus daemon.
            assert!(unsafe {
                SystemBus::sender_owns_service(
                    bus.connection(),
                    c"org.freedesktop.DBus".as_ptr(),
                    c"org.freedesktop.DBus",
                )
            });
        }
    }
}
