//! Bounded, same-thread GDBus adapter for the notification protocol.

use super::markup;
use super::model::{
    NotificationAction, NotificationId, NotificationRequest, Timeout, Urgency, openable_path,
};
use crate::platform::glib_context::GlibContext;
use crate::platform::gvariant::Variant;
use crate::platform::icon::IconPixels;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::ptr;
use std::rc::Rc;
use std::time::Duration;

const MAX_MAILBOX: usize = 64;
const MAX_NOTIFY_STRING_BYTES: usize = 8 * 1024;
const MAX_ACTION_PAIRS: usize = 8;
const SESSION_BUS: c_int = 2;
/// The name request stays queued when another server already owns the name, so ownership is
/// taken automatically if that server unregisters. Contention is not a startup failure.
const QUEUE_NAME_REQUEST: c_uint = 0;

const INTROSPECTION_XML: &CStr = c"<node><interface name='org.freedesktop.Notifications'><method name='Notify'><arg type='s' direction='in'/><arg type='u' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='as' direction='in'/><arg type='a{sv}' direction='in'/><arg type='i' direction='in'/><arg type='u' direction='out'/></method><method name='CloseNotification'><arg type='u' direction='in'/></method><method name='GetCapabilities'><arg type='as' direction='out'/></method><method name='GetServerInformation'><arg type='s' direction='out'/><arg type='s' direction='out'/><arg type='s' direction='out'/><arg type='s' direction='out'/></method><signal name='NotificationClosed'><arg type='u'/><arg type='u'/></signal><signal name='ActionInvoked'><arg type='u'/><arg type='s'/></signal></interface></node>";
const BUS_NAME: &CStr = c"org.freedesktop.Notifications";
const OBJECT_PATH: &CStr = c"/org/freedesktop/Notifications";
const INTERFACE: &CStr = c"org.freedesktop.Notifications";
const CAPABILITIES: [&CStr; 3] = [c"actions", c"body", c"body-hyperlinks"];
/// The hint naming a local file the notification is about.
///
/// Rhyven's own, rather than one of the specification's. Nothing standard means "this
/// notification is about this file", and reading a value that means something else — an icon
/// path, say — would put an Open button on every notification that happened to carry one.
const FILE_HINT: &str = "x-rhyven-file";
/// The notification's own picture, named rather than attached.
///
/// Two spellings, because the hyphenated one is the specification's and the underscored one is
/// what older senders still write — the same split `image-data` and `icon_data` already carry.
const IMAGE_PATH_HINTS: [&str; 2] = ["image-path", "image_path"];
/// The one URI scheme the specification allows wherever an icon may be named.
const FILE_URI_PREFIX: &str = "file://";

#[repr(C)]
struct GDbusInterfaceVTable {
    method_call: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *mut c_void,
            *mut c_void,
            *mut c_void,
        ),
    >,
    get_property: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *mut *mut c_void,
            *mut c_void,
        ) -> *mut c_void,
    >,
    set_property: usize,
    padding: [usize; 8],
}

static VTABLE: GDbusInterfaceVTable = GDbusInterfaceVTable {
    method_call: Some(method_call),
    get_property: None,
    set_property: 0,
    padding: [0; 8],
};

unsafe extern "C" {
    fn g_variant_new_uint32(value: u32) -> *mut c_void;
    fn g_variant_new_string(value: *const c_char) -> *mut c_void;
    fn g_variant_new_strv(value: *const *const c_char, length: isize) -> *mut c_void;
    fn g_variant_new_tuple(children: *mut *mut c_void, n_children: usize) -> *mut c_void;
    fn g_bus_own_name(
        bus_type: c_int,
        name: *const c_char,
        flags: c_uint,
        bus_acquired: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void)>,
        name_acquired: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void)>,
        name_lost: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void)>,
        user_data: *mut c_void,
        user_data_free: Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_uint;
    fn g_bus_unown_name(owner_id: c_uint);
    fn g_dbus_node_info_new_for_xml(xml: *const c_char, error: *mut *mut c_void) -> *mut c_void;
    fn g_dbus_node_info_unref(info: *mut c_void);
    fn g_dbus_node_info_lookup_interface(info: *mut c_void, name: *const c_char) -> *mut c_void;
    fn g_dbus_connection_register_object(
        connection: *mut c_void,
        object_path: *const c_char,
        interface_info: *mut c_void,
        vtable: *const GDbusInterfaceVTable,
        user_data: *mut c_void,
        user_data_free: Option<unsafe extern "C" fn(*mut c_void)>,
        error: *mut *mut c_void,
    ) -> c_uint;
    // gio/gdbusconnection.h: gboolean is a C int.
    fn g_dbus_connection_set_exit_on_close(connection: *mut c_void, exit_on_close: c_int);
    fn g_dbus_connection_unregister_object(
        connection: *mut c_void,
        registration_id: c_uint,
    ) -> c_int;
    fn g_dbus_connection_emit_signal(
        connection: *mut c_void,
        destination: *const c_char,
        object_path: *const c_char,
        interface_name: *const c_char,
        signal_name: *const c_char,
        parameters: *mut c_void,
        error: *mut *mut c_void,
    ) -> c_int;
    fn g_dbus_method_invocation_return_value(invocation: *mut c_void, parameters: *mut c_void);
    fn g_dbus_method_invocation_return_dbus_error(
        invocation: *mut c_void,
        error_name: *const c_char,
        error_message: *const c_char,
    );
    fn g_clear_error(error: *mut *mut c_void);
    fn g_object_ref(object: *mut c_void) -> *mut c_void;
    fn g_object_unref(object: *mut c_void);
}

pub(crate) enum DbusRequest {
    Notify {
        invocation: *mut c_void,
        /// Boxed so one large variant does not set the size of every mailbox slot: the queue
        /// holds up to MAX_MAILBOX of these at once.
        request: Box<NotificationRequest>,
    },
    Close {
        invocation: *mut c_void,
        id: u32,
    },
    Capabilities {
        invocation: *mut c_void,
    },
    ServerInformation {
        invocation: *mut c_void,
    },
    NameReleased,
    TransportLost,
    FeatureLost,
}

impl DbusRequest {
    pub(crate) const fn invocation(&self) -> Option<*mut c_void> {
        match self {
            Self::Notify { invocation, .. }
            | Self::Close { invocation, .. }
            | Self::Capabilities { invocation }
            | Self::ServerInformation { invocation } => Some(*invocation),
            Self::NameReleased | Self::TransportLost | Self::FeatureLost => None,
        }
    }
}

struct CallbackState {
    mailbox: Rc<RefCell<VecDeque<DbusRequest>>>,
    node: *mut c_void,
    connection: Cell<*mut c_void>,
    registration: Cell<c_uint>,
    feature_lost: Cell<bool>,
    transport_lost: Cell<bool>,
    owned: Cell<bool>,
    /// Set when a connected bus refuses the name or another server takes it over. The request
    /// remains queued, so this reports a degraded feature rather than a lost transport.
    name_released: Cell<bool>,
    /// When each kind of refusal was last reported. A client that retries in a loop must not be
    /// able to turn the diagnostic into the flood it is describing.
    ///
    /// One clock per kind rather than one shared: a sender flooding the mailbox would otherwise
    /// hold the only slot and silence the report about a different sender's malformed call —
    /// which is the report worth having, because that one names a bug rather than a burst.
    refused_at: [Cell<Option<std::time::Instant>>; 2],
}

/// Why a call was turned away, which decides what the log is allowed to claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The arguments did not match the specification.
    Malformed,
    /// They did, and there was nowhere to put the call.
    Flooded,
}

impl Refusal {
    const fn slot(self) -> usize {
        match self {
            Self::Malformed => 0,
            Self::Flooded => 1,
        }
    }

    /// Said in the terms the reader has to act in: one of these is a client to fix, and the other
    /// is this server declining work it has no room for.
    const fn describe(self) -> &'static str {
        match self {
            Self::Malformed => "its arguments did not match the specification",
            Self::Flooded => "more calls are queued than one loop turn can take",
        }
    }

    /// What the caller is told, which is the half of this a sender can actually act on.
    ///
    /// The log reaches whoever is reading it later; this reaches the process that made the call,
    /// now. Answering a full mailbox with `Failed` told every sender its own call was wrong, so
    /// the one response that would have worked — send it again in a moment — looked pointless.
    /// `LimitsExceeded` is the specification's own name for a server that has run out of room.
    const fn error(self) -> &'static CStr {
        match self {
            Self::Malformed => c"org.freedesktop.DBus.Error.Failed",
            Self::Flooded => c"org.freedesktop.DBus.Error.LimitsExceeded",
        }
    }
}

impl CallbackState {
    /// Whether a refusal of this kind may be reported now, at the same one-per-interval rate
    /// every other recurring diagnostic uses.
    fn admit_refusal(&self, kind: Refusal, now: std::time::Instant) -> bool {
        let clock = &self.refused_at[kind.slot()];
        let quiet = clock.get().is_some_and(|last| {
            now.saturating_duration_since(last) < crate::platform::log::Log::INTERVAL
        });
        if quiet {
            return false;
        }
        clock.set(Some(now));
        true
    }
}

impl Drop for CallbackState {
    fn drop(&mut self) {
        // SAFETY: The callback state owns the node-info reference and optional connection reference.
        unsafe {
            if self.registration.get() != 0 && !self.connection.get().is_null() {
                g_dbus_connection_unregister_object(self.connection.get(), self.registration.get());
            }
            if !self.connection.get().is_null() {
                g_object_unref(self.connection.get());
            }
            if !self.node.is_null() {
                g_dbus_node_info_unref(self.node);
            }
        }
    }
}

pub(crate) struct NotificationDbus {
    owner_id: c_uint,
    state: Rc<CallbackState>,
}

impl NotificationDbus {
    pub(crate) fn new(context: &GlibContext) -> Result<Self, String> {
        let mailbox = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_MAILBOX)));
        let mut error = ptr::null_mut();
        // SAFETY: The XML is static and NUL-terminated; GLib returns an owned node-info on success.
        let node = unsafe { g_dbus_node_info_new_for_xml(INTROSPECTION_XML.as_ptr(), &mut error) };
        if node.is_null() {
            // SAFETY: `error` was initialized to null and may hold a GLib-allocated GError.
            unsafe { g_clear_error(&mut error) };
            return Err("unable to initialize the notification D-Bus interface".into());
        }
        let state = Rc::new(CallbackState {
            refused_at: [Cell::new(None), Cell::new(None)],
            mailbox,
            node,
            connection: Cell::new(ptr::null_mut()),
            registration: Cell::new(0),
            feature_lost: Cell::new(false),
            transport_lost: Cell::new(false),
            owned: Cell::new(false),
            name_released: Cell::new(false),
        });
        let callback_state = Rc::into_raw(state.clone()).cast_mut().cast();
        // The context is thread-default only while installing name ownership, so GBus attaches
        // its dispatch to it rather than to the default context nothing here iterates.
        let owner_id = context.with_thread_default(|| unsafe {
            // SAFETY: the name and callbacks are static, and the state is handed over with the
            // free function that releases it.
            g_bus_own_name(
                SESSION_BUS,
                BUS_NAME.as_ptr(),
                QUEUE_NAME_REQUEST,
                Some(bus_acquired),
                Some(name_acquired),
                Some(name_lost),
                callback_state,
                Some(drop_callback_state),
            )
        });
        if owner_id == 0 {
            // SAFETY: ownership of the state was not taken, so it is released here instead.
            unsafe { drop_callback_state(callback_state) };
            return Err("unable to request the notification session-bus name".into());
        }
        Ok(Self { owner_id, state })
    }

    /// No native ownership, connection, or object registration: safe for reducer tests.
    #[cfg(test)]
    pub(crate) fn inert() -> Self {
        Self {
            owner_id: 0,
            state: Rc::new(CallbackState {
                mailbox: Rc::new(RefCell::new(VecDeque::new())),
                node: ptr::null_mut(),
                connection: Cell::new(ptr::null_mut()),
                registration: Cell::new(0),
                feature_lost: Cell::new(false),
                transport_lost: Cell::new(false),
                owned: Cell::new(false),
                name_released: Cell::new(false),
                refused_at: [Cell::new(None), Cell::new(None)],
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn confirm_inert_ownership(&self) {
        assert_eq!(self.owner_id, 0);
        self.state.owned.set(true);
    }

    #[cfg(test)]
    pub(crate) fn test_lifetime(&self) -> impl Fn() -> bool + use<> {
        let weak = Rc::downgrade(&self.state);
        move || weak.upgrade().is_none()
    }

    #[cfg(test)]
    pub(crate) fn test_registered(&self) -> bool {
        self.state.registration.get() != 0
    }

    pub(crate) fn take_requests(&self) -> Vec<DbusRequest> {
        let mut requests: Vec<_> = self.state.mailbox.borrow_mut().drain(..).collect();
        if self.state.name_released.replace(false) {
            requests.push(DbusRequest::NameReleased);
        }
        if self.state.feature_lost.replace(false) {
            requests.push(DbusRequest::FeatureLost);
        }
        if self.state.transport_lost.replace(false) {
            requests.push(DbusRequest::TransportLost);
        }
        requests
    }

    pub(crate) fn owns_name(&self) -> bool {
        self.state.owned.get() && !self.state.feature_lost.get()
    }

    pub(crate) fn return_notification_id(&self, invocation: *mut c_void, id: u32) {
        let mut child = unsafe { g_variant_new_uint32(id) };
        // SAFETY: The invocation is owned by the mailbox and return_value consumes the tuple variant.
        unsafe {
            g_dbus_method_invocation_return_value(invocation, g_variant_new_tuple(&mut child, 1))
        };
    }

    pub(crate) fn return_empty(&self, invocation: *mut c_void) {
        // SAFETY: The invocation is owned by the mailbox and an empty tuple is the unit result.
        unsafe {
            g_dbus_method_invocation_return_value(
                invocation,
                g_variant_new_tuple(ptr::null_mut(), 0),
            )
        };
    }

    pub(crate) fn return_capabilities(&self, invocation: *mut c_void) {
        // Only capabilities with a complete end-to-end path belong here, and every one of them
        // must be here: under-advertising makes senders downgrade content Rhyven does render.
        // `actions` earns its place because the center renders the buttons, invocation reaches
        // the reducer, and the reducer emits ActionInvoked before exactly one close. `body`
        // earns its place because toast and center both display body text.
        // `body-hyperlinks` joins them because activation and underline geometry use the exact
        // constrained multiline Pango layout and restored v6 links retain the same validated byte
        // ranges. `body-markup` stays out: markup is stripped, not rendered, because the renderer
        // draws one style per run.
        let capabilities = CAPABILITIES.map(CStr::as_ptr);
        let mut child =
            unsafe { g_variant_new_strv(capabilities.as_ptr(), capabilities.len() as isize) };
        // SAFETY: The invocation is owned by the mailbox and every advertised capability is supported.
        unsafe {
            g_dbus_method_invocation_return_value(invocation, g_variant_new_tuple(&mut child, 1))
        };
    }

    pub(crate) fn return_server_information(&self, invocation: *mut c_void) {
        const VERSION: &[u8] = concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes();
        let mut children = [
            unsafe { g_variant_new_string(c"Rhyven".as_ptr()) },
            unsafe { g_variant_new_string(c"Rhyven".as_ptr()) },
            unsafe { g_variant_new_string(VERSION.as_ptr().cast()) },
            unsafe { g_variant_new_string(c"1.3".as_ptr()) },
        ];
        // SAFETY: The invocation is owned by the mailbox; GVariant consumes the floating child values.
        unsafe {
            g_dbus_method_invocation_return_value(
                invocation,
                g_variant_new_tuple(children.as_mut_ptr(), children.len()),
            )
        };
    }

    pub(crate) fn return_error(invocation: *mut c_void, name: &CStr, message: &CStr) {
        // SAFETY: The invocation is owned by the mailbox and GDBus consumes it when returning the error.
        unsafe {
            g_dbus_method_invocation_return_dbus_error(invocation, name.as_ptr(), message.as_ptr())
        };
    }

    pub(crate) fn emit_action_invoked(&self, id: u32, key: &str) -> Result<(), String> {
        let connection = self.state.connection.get();
        if connection.is_null() {
            return Err("notification service has no active D-Bus connection".into());
        }
        let key = CString::new(key).map_err(|_| "action key contains a NUL byte")?;
        let mut children = [unsafe { g_variant_new_uint32(id) }, unsafe {
            g_variant_new_string(key.as_ptr())
        }];
        // SAFETY: Connection is retained by CallbackState and the tuple contains owned floating children.
        let emitted = unsafe {
            g_dbus_connection_emit_signal(
                connection,
                ptr::null(),
                OBJECT_PATH.as_ptr(),
                INTERFACE.as_ptr(),
                c"ActionInvoked".as_ptr(),
                g_variant_new_tuple(children.as_mut_ptr(), children.len()),
                ptr::null_mut(),
            )
        } != 0;
        emitted
            .then_some(())
            .ok_or_else(|| "unable to deliver ActionInvoked".into())
    }

    pub(crate) fn emit_closed(&self, id: u32, reason: u32) -> Result<(), String> {
        let connection = self.state.connection.get();
        if connection.is_null() {
            return Err("notification service has no active D-Bus connection".into());
        }
        let mut children = [unsafe { g_variant_new_uint32(id) }, unsafe {
            g_variant_new_uint32(reason)
        }];
        // SAFETY: Connection is retained by CallbackState and the tuple contains owned floating children.
        let emitted = unsafe {
            g_dbus_connection_emit_signal(
                connection,
                ptr::null(),
                OBJECT_PATH.as_ptr(),
                INTERFACE.as_ptr(),
                c"NotificationClosed".as_ptr(),
                g_variant_new_tuple(children.as_mut_ptr(), children.len()),
                ptr::null_mut(),
            )
        } != 0;
        emitted
            .then_some(())
            .ok_or_else(|| "unable to deliver NotificationClosed".into())
    }
}

impl Drop for NotificationDbus {
    fn drop(&mut self) {
        // SAFETY: Name ownership is released once; the callback state remains retained by GBus
        // until its destroy callback runs on the resident runtime's independently owned context.
        if self.owner_id != 0 {
            unsafe { g_bus_unown_name(self.owner_id) };
        }
    }
}

unsafe extern "C" fn drop_callback_state(data: *mut c_void) {
    if !data.is_null() {
        // SAFETY: This raw pointer was created exactly once by Rc::into_raw for GBus ownership.
        unsafe {
            drop(Rc::from_raw(data.cast::<CallbackState>()));
        }
    }
}

unsafe extern "C" fn bus_acquired(connection: *mut c_void, _: *const c_char, data: *mut c_void) {
    let Some(state) = (unsafe { data.cast::<CallbackState>().as_ref() }) else {
        return;
    };
    // SAFETY: GBus supplies a live connection. Disable GIO's process-exit policy before
    // exporting anything; this shared connection is never closed by notification cleanup.
    unsafe { g_dbus_connection_set_exit_on_close(connection, 0) };
    // SAFETY: Node-info is owned by CallbackState and remains alive while this callback is registered.
    let interface = unsafe { g_dbus_node_info_lookup_interface(state.node, INTERFACE.as_ptr()) };
    if interface.is_null() {
        state.feature_lost.set(true);
        return;
    }
    let mut error = ptr::null_mut();
    // SAFETY: All pointers remain valid for registration; CallbackState remains alive through GBus destruction.
    let registration = unsafe {
        g_dbus_connection_register_object(
            connection,
            OBJECT_PATH.as_ptr(),
            interface,
            &VTABLE,
            data,
            None,
            &mut error,
        )
    };
    if registration == 0 {
        // SAFETY: `error` was initialized to null and may hold a GLib-allocated GError.
        unsafe { g_clear_error(&mut error) };
        state.feature_lost.set(true);
        return;
    }
    // SAFETY: Keep one connection reference for ordered outgoing replies and signals.
    state.connection.set(unsafe { g_object_ref(connection) });
    state.registration.set(registration);
}

unsafe extern "C" fn name_acquired(_: *mut c_void, _: *const c_char, data: *mut c_void) {
    if let Some(state) = unsafe { data.cast::<CallbackState>().as_ref() }
        && state.registration.get() != 0
    {
        state.owned.set(true);
    }
}

/// GIO's GBusNameLostCallback supplies NULL for unavailable/disconnected transport;
/// only a connected refusal keeps the name request queued behind another server.
unsafe extern "C" fn name_lost(connection: *mut c_void, _: *const c_char, data: *mut c_void) {
    if let Some(state) = unsafe { data.cast::<CallbackState>().as_ref() } {
        state.owned.set(false);
        if connection.is_null() {
            state.transport_lost.set(true);
        } else {
            state.name_released.set(true);
        }
    }
}

unsafe extern "C" fn method_call(
    _: *mut c_void,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
    method: *const c_char,
    parameters: *mut c_void,
    invocation: *mut c_void,
    data: *mut c_void,
) {
    let Some(state) = (unsafe { data.cast::<CallbackState>().as_ref() }) else {
        return;
    };
    let method =
        unsafe { method.as_ref() }.and_then(|_| unsafe { CStr::from_ptr(method).to_str().ok() });
    // SAFETY: GDBus holds the arguments for the duration of the call, so a reference taken here
    // is live, and it is released when this borrow goes out of scope.
    let arguments = unsafe { Variant::borrowed(parameters) };
    let request = match (method, arguments.as_ref()) {
        (Some("Notify"), Some(arguments)) => {
            parse_notify(arguments).map(|request| DbusRequest::Notify {
                invocation,
                request: Box::new(request),
            })
        }
        (Some("CloseNotification"), Some(arguments)) => {
            parse_close(arguments).map(|id| DbusRequest::Close { invocation, id })
        }
        (Some("GetCapabilities"), _) => Ok(DbusRequest::Capabilities { invocation }),
        (Some("GetServerInformation"), _) => Ok(DbusRequest::ServerInformation { invocation }),
        _ => Err(()),
    };
    let refusal = match request {
        Ok(request) if admits(state.mailbox.borrow().len()) => return push(state, request),
        // Well-formed, and there is nowhere to put it. Reported as what it is: this server
        // declining work it has no room for, not a client that got the call wrong. Saying the
        // second under a flood sends whoever reads it looking for a bug in the sender.
        Ok(_) => Refusal::Flooded,
        Err(()) => Refusal::Malformed,
    };
    if state.admit_refusal(refusal, std::time::Instant::now()) {
        crate::platform::log::line(
            crate::platform::log::Level::Error,
            "notifications.ingress",
            &format!(
                "refused a {} call: {}",
                method.unwrap_or("unnamed"),
                refusal.describe()
            ),
        );
    }
    // SAFETY: the invocation is live and is answered exactly once, here.
    unsafe {
        g_dbus_method_invocation_return_dbus_error(
            invocation,
            refusal.error().as_ptr(),
            c"".as_ptr(),
        );
    }
}

fn push(state: &CallbackState, request: DbusRequest) {
    state.mailbox.borrow_mut().push_back(request);
}

fn parse_close(parameters: &Variant) -> Result<u32, ()> {
    let id = parameters
        .child(0)
        .and_then(|value| value.as_u32())
        .unwrap_or(0);
    (parameters.count() == 1 && id != 0).then_some(id).ok_or(())
}

fn parse_notify(parameters: &Variant) -> Result<NotificationRequest, ()> {
    if parameters.count() != 8 {
        return Err(());
    }
    // Decode all bounded strings before retaining any other child reference. A rejected string
    // therefore cannot leave a GVariant allocation behind on malformed ingress.
    let app_name = bounded_string(parameters, 0)?;
    let app_icon = bounded_string(parameters, 2)?;
    let summary = bounded_string(parameters, 3)?;
    // Sanitizing happens once, here at the trust boundary. Nothing downstream — state,
    // presentation, or durable storage — ever holds raw sender markup. The summary is a
    // single line of plain text by specification and carries no markup to strip.
    let sanitized = markup::sanitize(&bounded_string(parameters, 4)?);
    let replaces = parameters.child(1).ok_or(())?;
    let actions = parameters.child(5).ok_or(())?;
    let hints = parameters.child(6).ok_or(())?;
    let timeout_value = parameters.child(7).ok_or(())?;
    // Only the wire types are checked here, never the encoded size of the dictionary or the
    // action array. What has to stay bounded is what Rhyven *retains*, and each of those is
    // capped where it is read: every string by MAX_NOTIFY_STRING_BYTES and the actions by
    // MAX_ACTION_PAIRS. Gating on the encoded size instead rejected whole notifications for
    // bytes that are then never copied — a sender that attaches an avatar through `image-data`
    // sends tens of kilobytes of bitmap Rhyven deliberately ignores, and the notification
    // itself was thrown away with them. GDBus has already decoded and bounded the message by
    // the time this runs, so refusing it here frees nothing.
    let valid = replaces.is("u") && actions.is("as") && hints.is("a{sv}") && timeout_value.is("i");
    let replaces_id = valid
        .then(|| replaces.as_u32().and_then(NotificationId::new))
        .flatten();
    let timeout = valid.then(|| timeout_value.as_i32()).flatten();
    let (urgency, resident, transient, desktop_entry, image, image_path, file) = if valid {
        (
            parse_urgency(&hints),
            parse_flag(&hints, "resident"),
            parse_flag(&hints, "transient"),
            parse_text_hint(&hints, "desktop-entry").unwrap_or_default(),
            parse_image(&hints),
            parse_image_path(&hints),
            // A path only, never a URL: what this becomes is a button that hands the value
            // to an opener, and an opener told to reach a scheme reaches somewhere the
            // notification did not name.
            parse_text_hint(&hints, FILE_HINT).filter(|path| openable_path(path)),
        )
    } else {
        (
            Urgency::Normal,
            false,
            false,
            String::new(),
            None,
            None,
            None,
        )
    };
    let parsed_actions = if valid {
        parse_actions(&actions)
    } else {
        Vec::new()
    };
    let timeout = timeout.ok_or(())?;
    // The specification's own order of precedence, settled here rather than carried onward as a
    // second field: attached pixels outrank a named picture, a named picture outranks the
    // application's own icon, and what comes out is the one thing there is to draw. Kept as two
    // fields it would be an order every reader had to remember, and the one that forgot would
    // draw the sender's logo over the picture the notification was sent to show.
    let app_icon = image_path.unwrap_or_else(|| icon_source(app_icon));
    Ok(NotificationRequest {
        replaces_id,
        app_name,
        app_icon,
        desktop_entry,
        summary,
        body: sanitized.text,
        body_links: sanitized.links,
        actions: parsed_actions,
        urgency,
        timeout: timeout_from_wire(timeout),
        resident,
        transient,
        image,
        file,
    })
}

/// Whether one more request may be admitted.
///
/// The mailbox is the whole backpressure story. It bounds what one loop turn can do, because a
/// turn drains exactly what was admitted and nothing larger can have entered — so this number is
/// the ingress cap and the per-turn cap at once, rather than two that could drift apart.
const fn admits(queued: usize) -> bool {
    queued < MAX_MAILBOX
}

/// Decodes the flat `[key, label, key, label, ...]` action array into validated pairs.
///
/// A trailing unpaired entry, an over-long string, or more than the capped number of pairs
/// drops only the offending actions. Rejecting the whole notification would cost the user the
/// summary and body too, and losing one button is the smaller failure.
fn parse_actions(actions: &Variant) -> Vec<NotificationAction> {
    let count = actions.count();
    let mut parsed = Vec::new();
    let mut index = 0;
    while index + 1 < count && parsed.len() < MAX_ACTION_PAIRS {
        let (Ok(key), Ok(label)) = (
            bounded_string(actions, index),
            bounded_string(actions, index + 1),
        ) else {
            break;
        };
        // An empty key can never be matched by an invocation, so it would only render a button
        // that does nothing.
        if !key.is_empty() {
            parsed.push(NotificationAction { key, label });
        }
        index += 2;
    }
    parsed
}

/// Reads one allowlisted hint. Every other hint stays ignored, and an absent or mistyped value
/// yields `None` so callers fall back to a documented default rather than guessing.
///
/// The type is not named here. Every accessor below refuses a value that is not its own type, so
/// stating the expected signature a second time only adds a place for the two to disagree —
/// which is what the readers this replaced did, each carrying its own spelling of `s` or `y`.
fn hint(hints: &Variant, key: &str) -> Option<Variant> {
    hints.lookup(key)
}

/// The largest attached image accepted before anything is copied.
///
/// A sender chooses its own size, and one that sends a photograph would have this process
/// allocating megabytes per notification. Refused rather than scaled: past this the picture is
/// not an avatar, and whatever it is does not belong in a 24-pixel slot.
const MAX_IMAGE_EDGE: i32 = 1024;
/// What an accepted image is kept at. Twice the slot it is drawn in, so it still looks right on a
/// high-density display, and small enough that a full history of them stays a few megabytes.
const IMAGE_EDGE: u32 = 64;
/// The only sample depth the specification defines.
const IMAGE_BITS_PER_SAMPLE: i32 = 8;

/// Reads the image a sender attached, already bounded and in the renderer's byte order.
///
/// Senders that show a person — a chat client, a mail client — attach that person's avatar here
/// rather than naming an icon, because there is no icon name for a human being. Drawing the
/// application's own icon instead is what made every message from every contact look the same.
///
/// # Safety
/// `hints` must be a live `a{sv}` dictionary.
fn parse_image(hints: &Variant) -> Option<IconPixels> {
    // `image-data` is the current spelling; `icon_data` is what older senders still use, and the
    // structure behind both is identical.
    ["image-data", "icon_data"]
        .into_iter()
        .find_map(|key| hint(hints, key).and_then(|value| read_image(&value)))
}

/// Decodes one `(iiibiiay)`: width, height, rowstride, alpha, bits per sample, channels, data.
fn read_image(value: &Variant) -> Option<IconPixels> {
    let number = |index| value.child(index).and_then(|child| child.as_i32());
    let (width, height, rowstride, bits, channels) =
        (number(0)?, number(1)?, number(2)?, number(4)?, number(5)?);
    let has_alpha = value.child(3).and_then(|child| child.as_bool())?;
    let bytes = image_bytes(&value.child(6)?);
    let straight = to_rgba(
        ImageShape {
            width,
            height,
            rowstride,
            has_alpha,
            bits,
            channels,
        },
        &bytes?,
    )?;
    crate::platform::icon::fit_rgba(
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
        straight,
        IMAGE_EDGE,
    )
}

/// Copies a `ay` array out of GLib, refusing one too large to be an avatar before allocating.
fn image_bytes(array: &Variant) -> Option<Vec<u8>> {
    let count = array.count();
    // Four channels at the largest edge this accepts. Anything past it is refused before a byte
    // is copied, which is the point of checking here rather than after.
    if count > (MAX_IMAGE_EDGE as usize) * (MAX_IMAGE_EDGE as usize) * 4 {
        return None;
    }
    array.as_bytes()
}

/// How a sender described the bytes it attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ImageShape {
    width: i32,
    height: i32,
    /// Bytes per row, which is not always `width * channels`: senders pad rows to an alignment.
    rowstride: i32,
    has_alpha: bool,
    bits: i32,
    channels: i32,
}

/// Repacks a sender's rows into tightly packed RGBA.
///
/// Every field is checked against every other rather than trusted: the width, the row stride and
/// the byte count are three independent numbers from the same untrusted message, and a sender that
/// gets them wrong — or means to — would otherwise have this reading past its own array.
fn to_rgba(shape: ImageShape, bytes: &[u8]) -> Option<Vec<u8>> {
    let expected_channels = if shape.has_alpha { 4 } else { 3 };
    if shape.bits != IMAGE_BITS_PER_SAMPLE
        || shape.channels != expected_channels
        || shape.width <= 0
        || shape.height <= 0
        || shape.width > MAX_IMAGE_EDGE
        || shape.height > MAX_IMAGE_EDGE
    {
        return None;
    }
    let width = usize::try_from(shape.width).ok()?;
    let height = usize::try_from(shape.height).ok()?;
    let channels = usize::try_from(shape.channels).ok()?;
    let rowstride = usize::try_from(shape.rowstride).ok()?;
    // The last row only has to hold its own pixels; padding after it is not required to be there.
    let needed = rowstride.checked_mul(height.checked_sub(1)?)? + width.checked_mul(channels)?;
    if rowstride < width.checked_mul(channels)? || bytes.len() < needed {
        return None;
    }
    let mut rgba = Vec::with_capacity(width.checked_mul(height)?.checked_mul(4)?);
    for row in 0..height {
        let start = row.checked_mul(rowstride)?;
        for column in 0..width {
            let pixel = start + column.checked_mul(channels)?;
            rgba.extend_from_slice(&bytes[pixel..pixel + 3]);
            // A sender without alpha means opaque, not transparent — the difference between an
            // avatar and an empty slot.
            rgba.push(if shape.has_alpha {
                bytes[pixel + 3]
            } else {
                0xff
            });
        }
    }
    Some(rgba)
}

fn parse_urgency(hints: &Variant) -> Urgency {
    let level = hint(hints, "urgency").and_then(|value| value.as_u8());
    match level {
        Some(0) => Urgency::Low,
        Some(2) => Urgency::Critical,
        _ => Urgency::Normal,
    }
}

/// Reads one bounded string hint, treating an empty value as absent.
fn parse_text_hint(hints: &Variant, key: &str) -> Option<String> {
    hint(hints, key)
        .and_then(|value| value.as_string_within(MAX_NOTIFY_STRING_BYTES))
        .filter(|value| !value.is_empty())
}

/// The picture a notification names for itself, ready for the icon lookup to take.
fn parse_image_path(hints: &Variant) -> Option<String> {
    IMAGE_PATH_HINTS
        .into_iter()
        .find_map(|key| parse_text_hint(hints, key))
        .map(icon_source)
}

/// Reduces one named icon to something the lookup understands.
///
/// A sender may name an icon three ways: a theme icon name, an absolute path, or a `file://`
/// URI. The lookup takes the first two, so the third is turned into the second here rather than
/// teaching every reader downstream about a scheme.
///
/// Percent escapes are undone with it, because a URI is where they come from: a path with a
/// space in it arrives as `%20`, and looking for a file whose name literally contains `%20`
/// finds nothing. Anything that is not a local absolute path after that is handed back
/// untouched, to be looked up as a name and to fail as one — this is not the place to decide
/// that a sender is wrong.
fn icon_source(value: String) -> String {
    let Some(rest) = value.strip_prefix(FILE_URI_PREFIX) else {
        return value;
    };
    let path = percent_decoded(rest);
    if path.starts_with('/') { path } else { value }
}

/// Undoes the `%XX` escapes a URI carries, leaving anything malformed exactly as it came.
fn percent_decoded(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = bytes.get(index + 1..index + 3).and_then(hex_byte)
        {
            out.push(byte);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    // A path is bytes, and a sender is free to send ones no encoding explains. Undoing the
    // escapes must not be able to invent a different string than the one that arrived.
    String::from_utf8(out).unwrap_or_else(|_| value.to_owned())
}

/// One escape's byte, when both digits are actually hexadecimal.
fn hex_byte(pair: &[u8]) -> Option<u8> {
    let digit = |byte: &u8| char::from(*byte).to_digit(16).map(|value| value as u8);
    Some(digit(pair.first()?)? * 16 + digit(pair.get(1)?)?)
}

fn parse_flag(hints: &Variant, key: &str) -> bool {
    hint(hints, key)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

fn timeout_from_wire(timeout: i32) -> Timeout {
    match timeout {
        -1 => Timeout::SenderDefault,
        0 => Timeout::Explicit(Duration::ZERO),
        milliseconds if milliseconds > 0 => {
            Timeout::Explicit(Duration::from_millis(milliseconds as u64))
        }
        _ => Timeout::SenderDefault,
    }
}

/// One string argument, refused rather than truncated when a sender makes it too long.
fn bounded_string(parameters: &Variant, index: usize) -> Result<String, ()> {
    parameters
        .child(index)
        .filter(|value| value.is("s"))
        .and_then(|value| value.as_string_within(MAX_NOTIFY_STRING_BYTES))
        .ok_or(())
}

#[cfg(test)]
mod tests {

    use super::{CAPABILITIES, INTROSPECTION_XML, admits, percent_decoded};
    use crate::platform::gvariant::Variant;

    #[test]
    fn null_name_loss_is_not_connected_contention() {
        let state = CallbackState {
            mailbox: std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::new())),
            node: ptr::null_mut(),
            connection: Cell::new(ptr::null_mut()),
            registration: Cell::new(0),
            feature_lost: Cell::new(false),
            transport_lost: Cell::new(false),
            owned: Cell::new(true),
            name_released: Cell::new(false),
            refused_at: [Cell::new(None), Cell::new(None)],
        };
        // SAFETY: The callback only reads this live state, not the NULL connection.
        unsafe {
            super::name_lost(
                ptr::null_mut(),
                ptr::null(),
                (&state as *const CallbackState).cast_mut().cast(),
            );
        }
        assert!(!state.owned.get());
        assert!(
            !state.name_released.get(),
            "transport failure must not be reported as contention"
        );
        assert!(state.transport_lost.get());
    }

    #[test]
    fn connected_contention_retains_the_owner_and_transport_loss_is_coalesced() {
        let dbus = super::NotificationDbus::inert();
        let data = std::rc::Rc::as_ptr(&dbus.state).cast_mut().cast();
        // SAFETY: name_lost tests the connection for NULL but never dereferences it;
        // data points to the live inert state throughout these calls.
        unsafe { super::name_lost(ptr::dangling_mut(), ptr::null(), data) };
        assert!(matches!(
            dbus.take_requests().as_slice(),
            [super::DbusRequest::NameReleased]
        ));
        assert!(!dbus.state.transport_lost.get());
        assert!(!dbus.owns_name());
        // SAFETY: Same state lifetime; neither callback dereferences the NULL connection.
        unsafe {
            super::name_lost(ptr::null_mut(), ptr::null(), data);
            super::name_lost(ptr::null_mut(), ptr::null(), data);
        }
        assert!(matches!(
            dbus.take_requests().as_slice(),
            [super::DbusRequest::TransportLost]
        ));
        assert!(dbus.take_requests().is_empty());
    }

    #[test]
    fn capabilities_are_the_exact_end_to_end_set() {
        assert_eq!(
            CAPABILITIES.map(|capability| capability.to_str().expect("capability is UTF-8")),
            ["actions", "body", "body-hyperlinks"]
        );
    }

    /// The interface this server exports, against the specification it claims to implement.
    ///
    /// Checked as text rather than trusted, because the XML is one long literal and a signature
    /// wrong by one character is a method senders call and this server rejects. `ActionInvoked`
    /// is here because it was once missing: the server emitted it and never declared it, so
    /// anything that introspected this interface was told the actions it draws lead nowhere.
    #[test]
    fn the_exported_interface_is_the_one_the_specification_defines() {
        let xml = INTROSPECTION_XML.to_str().expect("the interface is text");

        for member in [
            // Notify(susssasa{sv}i) -> u
            "<method name='Notify'><arg type='s' direction='in'/><arg type='u' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='as' direction='in'/><arg type='a{sv}' direction='in'/><arg type='i' direction='in'/><arg type='u' direction='out'/></method>",
            "<method name='CloseNotification'><arg type='u' direction='in'/></method>",
            "<method name='GetCapabilities'><arg type='as' direction='out'/></method>",
            "<method name='GetServerInformation'><arg type='s' direction='out'/><arg type='s' direction='out'/><arg type='s' direction='out'/><arg type='s' direction='out'/></method>",
            "<signal name='NotificationClosed'><arg type='u'/><arg type='u'/></signal>",
            "<signal name='ActionInvoked'><arg type='u'/><arg type='s'/></signal>",
        ] {
            assert!(xml.contains(member), "the interface is missing {member}");
        }
        // And every signal it emits is one it declares, which is the half that went wrong.
        assert!(xml.contains("name='ActionInvoked'"));
    }
    use super::{
        CallbackState, Cell, IMAGE_EDGE, ImageShape, MAX_ACTION_PAIRS, MAX_IMAGE_EDGE, MAX_MAILBOX,
        MAX_NOTIFY_STRING_BYTES, Refusal, parse_notify, timeout_from_wire, to_rgba,
    };
    use crate::features::notifications::model::{
        NotificationAction, NotificationRequest, Timeout, Urgency,
    };
    use std::ffi::CStr;
    use std::ptr;
    use std::time::Duration;

    #[test]
    fn notification_adapter_budgets_are_fixed() {
        assert_eq!(MAX_MAILBOX, 64);
        assert_eq!(MAX_NOTIFY_STRING_BYTES, 8 * 1024);
    }

    #[test]
    fn notify_timeout_mapping_preserves_default_and_persistent_protocol_values() {
        assert_eq!(timeout_from_wire(-1), Timeout::SenderDefault);
        assert_eq!(timeout_from_wire(0), Timeout::Explicit(Duration::ZERO));
        assert_eq!(
            timeout_from_wire(125),
            Timeout::Explicit(Duration::from_millis(125))
        );
        assert_eq!(timeout_from_wire(-2), Timeout::SenderDefault);
    }

    fn parsed(expression: &str) -> Result<NotificationRequest, ()> {
        let parameters = Variant::parsed(expression).expect("a complete GVariant literal");
        parse_notify(&parameters)
    }

    #[test]
    fn notify_accepts_every_bounded_optional_field() {
        let request = parsed(
            "('app', uint32 0, 'icon', 'summary', 'body', ['open', 'Open'], {'urgency': <byte 2>}, int32 -1)",
        )
        .expect("valid Notify parameters should parse");

        assert_eq!(request.summary, "summary");
        assert_eq!(request.body, "body");
        assert_eq!(request.actions.len(), 1);
    }

    fn actions_of(array: &str) -> Vec<NotificationAction> {
        let expression = format!(
            "('app', uint32 0, 'icon', 'summary', 'body', {array}, @a{{sv}} {{}}, int32 -1)"
        );
        parsed(&expression)
            .expect("valid Notify parameters should parse")
            .actions
    }

    fn keys(array: &str) -> Vec<String> {
        actions_of(array)
            .into_iter()
            .map(|action| action.key)
            .collect()
    }

    #[test]
    fn actions_decode_as_key_and_label_pairs() {
        let actions = actions_of("['default', 'Open', 'archive', 'Archive it']");

        assert_eq!(
            actions,
            vec![
                NotificationAction {
                    key: "default".into(),
                    label: "Open".into(),
                },
                NotificationAction {
                    key: "archive".into(),
                    label: "Archive it".into(),
                },
            ]
        );
        assert!(actions_of("@as []").is_empty());
    }

    #[test]
    fn a_malformed_action_array_costs_only_its_own_buttons() {
        // A trailing unpaired key is dropped; the notification itself still arrives.
        assert_eq!(keys("['default', 'Open', 'orphan']"), vec!["default"]);
        assert!(keys("['orphan']").is_empty());
        // An empty key could never be matched by an invocation.
        assert_eq!(keys("['', 'Nameless', 'real', 'Real']"), vec!["real"]);
    }

    #[test]
    fn every_text_field_is_bounded_and_an_over_long_one_costs_the_notification() {
        // The bound exists so a sender cannot make this process retain what it likes. Refusing
        // the notification is the honest answer for a field: a summary truncated to eight
        // kilobytes is a different summary, and showing one nobody wrote is worse than showing
        // none.
        let long = "a".repeat(MAX_NOTIFY_STRING_BYTES + 1);
        let fits = "a".repeat(MAX_NOTIFY_STRING_BYTES);
        let notify = |app: &str, icon: &str, summary: &str, body: &str| {
            let expression = format!(
                "('{app}', uint32 0, '{icon}', '{summary}', '{body}', @as [], @a{{sv}} {{}}, int32 -1)"
            );
            parsed(&expression).is_ok()
        };

        assert!(notify("app", "icon", "summary", "body"));
        // Every one of the four, not just the two anyone thinks of.
        assert!(!notify(&long, "icon", "summary", "body"));
        assert!(!notify("app", &long, "summary", "body"));
        assert!(!notify("app", "icon", &long, "body"));
        assert!(!notify("app", "icon", "summary", &long));
        // And exactly at the bound is inside it, so the number means what it says.
        assert!(notify("app", "icon", &fits, "body"));
    }

    #[test]
    fn an_over_long_action_string_costs_only_its_own_button() {
        // Unlike a field. Losing one button is the smaller failure, and rejecting the whole
        // notification for it would cost the user the summary and body as well.
        let long = "a".repeat(MAX_NOTIFY_STRING_BYTES + 1);

        let kept = keys(&format!("['first', 'First', '{long}', 'Second']"));

        assert_eq!(kept, vec!["first"]);
    }

    #[test]
    fn the_mailbox_is_the_ingress_cap_and_the_per_turn_cap_at_once() {
        // A turn drains exactly what was admitted, so one number bounds both. Two numbers could
        // drift apart, and the one that drifted would be the one nobody was watching.
        assert!(admits(0));
        assert!(admits(MAX_MAILBOX - 1));
        assert!(!admits(MAX_MAILBOX));
        assert!(!admits(usize::MAX));
    }

    #[test]
    fn the_action_pair_count_is_capped() {
        let pairs: Vec<_> = (0..MAX_ACTION_PAIRS + 5)
            .map(|index| format!("'key{index}', 'Label {index}'"))
            .collect();

        let keys = keys(&format!("[{}]", pairs.join(", ")));

        assert_eq!(keys.len(), MAX_ACTION_PAIRS);
        assert_eq!(keys[0], "key0");
        assert_eq!(
            keys[MAX_ACTION_PAIRS - 1],
            format!("key{}", MAX_ACTION_PAIRS - 1)
        );
    }

    fn with_hints(hints: &str) -> NotificationRequest {
        let expression =
            format!("('app', uint32 0, 'icon', 'summary', 'body', @as [], {hints}, int32 -1)");
        parsed(&expression).expect("valid Notify parameters should parse")
    }

    #[test]
    fn the_body_is_sanitized_before_it_leaves_the_adapter() {
        let body = |raw: &str| {
            let expression = format!(
                "('app', uint32 0, 'icon', 'summary', '{raw}', @as [], @a{{sv}} {{}}, int32 -1)"
            );
            parsed(&expression)
                .expect("valid Notify parameters should parse")
                .body
        };

        assert_eq!(body("<b>bold</b> plain"), "bold plain");
        assert_eq!(body("Rock &amp; Roll"), "Rock & Roll");
        assert_eq!(body("<span foreground=\"red\">colored</span>"), "colored");
        // No downstream consumer ever sees a raw tag.
        assert!(!body("<script>x</script>").contains('<'));
    }

    #[test]
    fn body_links_reach_the_reducer_with_ranges_into_the_sanitized_text() {
        let expression = "('app', uint32 0, 'icon', 'summary', \
            'see <a href=\"https://example.com\">the site</a> now', @as [], @a{sv} {}, int32 -1)";
        let request = parsed(expression).expect("valid Notify parameters should parse");

        assert_eq!(request.body, "see the site now");
        assert_eq!(request.body_links.len(), 1);
        assert_eq!(
            &request.body[request.body_links[0].range.clone()],
            "the site"
        );
        assert_eq!(request.body_links[0].target, "https://example.com");
    }

    #[test]
    fn a_named_picture_outranks_the_applications_own_icon() {
        // The specification's order: a notification that names a picture is showing that
        // picture, not the logo of whatever sent it.
        let request = with_hints("{'image-path': <'/usr/share/pixmaps/example.png'>}");
        assert_eq!(request.app_icon, "/usr/share/pixmaps/example.png");

        // The spelling older senders still use answers the same.
        assert_eq!(
            with_hints("{'image_path': <'/usr/share/pixmaps/example.png'>}").app_icon,
            "/usr/share/pixmaps/example.png"
        );

        // With none of it, the application's icon is what there is.
        assert_eq!(with_hints("@a{sv} {}").app_icon, "icon");
        // And a hint of the wrong type is not a picture.
        assert_eq!(with_hints("{'image-path': <uint32 1>}").app_icon, "icon");
    }

    #[test]
    fn a_picture_named_as_a_uri_arrives_as_a_path() {
        assert_eq!(
            with_hints("{'image-path': <'file:///usr/share/pixmaps/example.png'>}").app_icon,
            "/usr/share/pixmaps/example.png"
        );
        // A path with a space in it is where the escapes come from, and looking for a file whose
        // name literally contains `%20` finds nothing.
        assert_eq!(
            with_hints("{'image-path': <'file:///home/a/My%20Pictures/a.png'>}").app_icon,
            "/home/a/My Pictures/a.png"
        );
        // Not a local path once the scheme is off, so it is handed on as the name it looks like
        // and fails as one. Deciding a sender is wrong is not this function's job.
        assert_eq!(
            with_hints("{'image-path': <'file://example.com/a.png'>}").app_icon,
            "file://example.com/a.png"
        );
        // A theme icon name passes straight through, which is the third form the hint allows.
        assert_eq!(
            with_hints("{'image-path': <'face-smile'>}").app_icon,
            "face-smile"
        );
    }

    #[test]
    fn a_malformed_escape_is_left_exactly_as_it_arrived() {
        // Undoing escapes must never be able to invent a different string than the one sent.
        assert_eq!(percent_decoded("100%"), "100%");
        assert_eq!(percent_decoded("%zz"), "%zz");
        assert_eq!(percent_decoded("%2"), "%2");
        assert_eq!(percent_decoded("a%2Fb"), "a/b");
        // Bytes no encoding explains come back untouched rather than half-decoded.
        assert_eq!(percent_decoded("%ff"), "%ff");
    }

    #[test]
    fn the_icon_identity_reaches_the_reducer() {
        let request = parsed(
            "('spotify', uint32 0, 'audio-x-generic', 'summary', 'body', @as [], \
              {'desktop-entry': <'spotify'>}, int32 -1)",
        )
        .expect("valid Notify parameters should parse");

        assert_eq!(request.app_name, "spotify");
        assert_eq!(request.app_icon, "audio-x-generic");
        assert_eq!(request.desktop_entry, "spotify");

        // Both halves are optional, and an absent desktop entry is not a guess worth making.
        let bare = with_hints("@a{sv} {}");
        assert_eq!(bare.desktop_entry, "");
        assert_eq!(
            with_hints("{'desktop-entry': <uint32 1>}").desktop_entry,
            ""
        );
    }

    #[test]
    fn a_client_retrying_a_malformed_call_cannot_flood_the_log() {
        let state = CallbackState {
            mailbox: std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::new())),
            node: ptr::null_mut(),
            connection: Cell::new(ptr::null_mut()),
            registration: Cell::new(0),
            feature_lost: Cell::new(false),
            transport_lost: Cell::new(false),
            owned: Cell::new(false),
            name_released: Cell::new(false),
            refused_at: [Cell::new(None), Cell::new(None)],
        };
        let start = std::time::Instant::now();

        assert!(state.admit_refusal(Refusal::Malformed, start));
        // A client in a retry loop would otherwise turn the diagnostic into its own flood.
        assert!(!state.admit_refusal(Refusal::Malformed, start));
        assert!(!state.admit_refusal(
            Refusal::Malformed,
            start + crate::platform::log::Log::INTERVAL / 2
        ));
        assert!(state.admit_refusal(
            Refusal::Malformed,
            start + crate::platform::log::Log::INTERVAL
        ));

        // A flood holds its own clock. Sharing one would let a sender filling the mailbox
        // silence the report about another sender's malformed call — and that is the report
        // worth having, because it names a bug rather than a burst.
        assert!(state.admit_refusal(Refusal::Flooded, start));
        assert!(!state.admit_refusal(Refusal::Flooded, start));
        assert!(state.admit_refusal(
            Refusal::Flooded,
            start + crate::platform::log::Log::INTERVAL
        ));
    }

    /// The two refusals must not describe each other: one names a client to fix, the other names
    /// this server declining work it has no room for.
    #[test]
    fn a_full_mailbox_is_not_reported_as_a_malformed_call() {
        assert_ne!(Refusal::Flooded.describe(), Refusal::Malformed.describe());
        assert_ne!(Refusal::Flooded.slot(), Refusal::Malformed.slot());
        // The sender is told too, not only the log. A server out of room answers with the
        // specification's name for exactly that, so "send it again in a moment" is a response
        // the caller can tell apart from "your call was wrong".
        assert_eq!(
            Refusal::Flooded.error().to_str(),
            Ok("org.freedesktop.DBus.Error.LimitsExceeded")
        );
        assert_eq!(
            Refusal::Malformed.error().to_str(),
            Ok("org.freedesktop.DBus.Error.Failed")
        );
        assert!(
            !Refusal::Flooded.describe().contains("specification"),
            "backpressure is not a specification failure: {}",
            Refusal::Flooded.describe()
        );
        // And the gate that separates them is the mailbox being full rather than the call
        // being wrong, which is what `admits` alone decides.
        assert!(admits(MAX_MAILBOX - 1));
        assert!(!admits(MAX_MAILBOX));
    }

    #[test]
    fn an_attached_image_no_longer_costs_the_user_the_notification() {
        // Senders that show an avatar attach it as `image-data`: tens of kilobytes of raw
        // bitmap. Rhyven ignores the pixels by design, but it used to weigh the whole hints
        // dictionary against a byte budget first and refuse the entire call — the user simply
        // never saw the notification, and nothing said why.
        let pixels: String = std::iter::repeat_n('A', 64 * 1024).collect();
        let heavy = with_hints(&format!(
            "@a{{sv}} {{'image-data': <'{pixels}'>, 'urgency': <byte 2>}}"
        ));

        assert_eq!(heavy.summary, "summary");
        assert_eq!(heavy.body, "body");
        // The hints that matter are still read out of a dictionary that large.
        assert_eq!(heavy.urgency, Urgency::Critical);
    }

    /// A hint whose value is not the type the specification gives it is ignored, not coerced.
    ///
    /// The check that does this sits between the lookup and the read, and it is the only thing
    /// standing between a sender's typo and a value read as something it is not. Every reader
    /// here falls back to a documented default, so a mistyped hint costs the hint and nothing
    /// else — the notification still arrives.
    #[test]
    fn a_hint_of_the_wrong_type_is_ignored_rather_than_coerced() {
        // Urgency is a byte. Sent as text, as a number of another width, or boxed twice, it is
        // not read, and the notification keeps the default the specification names.
        assert_eq!(
            with_hints("{'urgency': <'critical'>}").urgency,
            Urgency::Normal
        );
        assert_eq!(
            with_hints("{'urgency': <uint32 2>}").urgency,
            Urgency::Normal
        );
        // And sent correctly it is read, so the test above is refusing a type rather than
        // failing to read at all.
        assert_eq!(
            with_hints("{'urgency': <byte 2>}").urgency,
            Urgency::Critical
        );

        // The flags are booleans.
        assert!(!with_hints("{'resident': <uint32 1>}").resident);
        assert!(!with_hints("{'transient': <'yes'>}").transient);
        assert!(with_hints("{'resident': <true>}").resident);

        // And the text hints are strings.
        assert!(
            with_hints("{'desktop-entry': <byte 65>}")
                .desktop_entry
                .is_empty()
        );
        assert_eq!(
            with_hints("{'desktop-entry': <'org.example.App'>}").desktop_entry,
            "org.example.App"
        );
    }

    #[test]
    fn a_hint_value_too_long_to_retain_is_dropped_without_the_notification() {
        // Bounding what Rhyven *keeps* is still the rule; it just cannot cost the record.
        let overlong: String = std::iter::repeat_n('n', MAX_NOTIFY_STRING_BYTES + 1).collect();
        let request = with_hints(&format!("@a{{sv}} {{'desktop-entry': <'{overlong}'>}}"));

        assert_eq!(request.desktop_entry, "");
        assert_eq!(request.summary, "summary");
    }

    #[test]
    fn the_resident_and_transient_hints_reach_the_reducer() {
        let plain = with_hints("@a{sv} {}");
        assert!(!plain.resident);
        assert!(!plain.transient);

        let resident = with_hints("{'resident': <true>}");
        assert!(resident.resident);
        assert!(!resident.transient);

        let both = with_hints("{'resident': <true>, 'transient': <true>}");
        assert!(both.resident);
        assert!(both.transient);

        assert!(!with_hints("{'transient': <false>}").transient);
        // A mistyped flag is a guess waiting to happen, so it stays false.
        assert!(!with_hints("{'resident': <uint32 1>}").resident);
        assert!(!with_hints("{'transient': <'yes'>}").transient);
    }

    #[test]
    fn the_urgency_hint_reaches_the_reducer() {
        let urgency = |hints: &CStr| {
            let expression = format!(
                "('app', uint32 0, 'icon', 'summary', 'body', @as [], {}, int32 -1)",
                hints.to_str().expect("utf-8 hint literal")
            );
            parsed(&expression)
                .expect("valid Notify parameters should parse")
                .urgency
        };

        assert_eq!(urgency(c"{'urgency': <byte 0>}"), Urgency::Low);
        assert_eq!(urgency(c"{'urgency': <byte 1>}"), Urgency::Normal);
        assert_eq!(urgency(c"{'urgency': <byte 2>}"), Urgency::Critical);
    }

    #[test]
    fn an_absent_unknown_or_mistyped_urgency_falls_back_to_normal() {
        let urgency = |hints: &CStr| {
            let expression = format!(
                "('app', uint32 0, 'icon', 'summary', 'body', @as [], {}, int32 -1)",
                hints.to_str().expect("utf-8 hint literal")
            );
            parsed(&expression)
                .expect("valid Notify parameters should parse")
                .urgency
        };

        assert_eq!(urgency(c"@a{sv} {}"), Urgency::Normal);
        // Out-of-range and non-byte urgencies are guesses waiting to happen.
        assert_eq!(urgency(c"{'urgency': <byte 9>}"), Urgency::Normal);
        assert_eq!(urgency(c"{'urgency': <uint32 2>}"), Urgency::Normal);
        assert_eq!(urgency(c"{'category': <'im.received'>}"), Urgency::Normal);
    }

    fn shape(width: i32, height: i32, rowstride: i32, has_alpha: bool) -> ImageShape {
        ImageShape {
            width,
            height,
            rowstride,
            has_alpha,
            bits: 8,
            channels: if has_alpha { 4 } else { 3 },
        }
    }

    #[test]
    fn an_attached_avatar_reaches_the_reducer_through_the_real_wire_format() {
        // The struct is decoded field by field out of a GVariant this test does not build by
        // hand — GLib parses the same text form a sender's message becomes.
        let pixels = "[byte 10, 20, 30, 40]";
        let request = with_hints(&format!(
            "{{'image-data': <(1, 1, 4, true, 8, 4, @ay {pixels})>}}"
        ));

        let image = request
            .image
            .expect("an attached image reaches the reducer");
        assert_eq!((image.width, image.height), (1, 1));
        assert_eq!(image.pixels, vec![10, 20, 30, 40]);
    }

    #[test]
    fn the_older_spelling_of_the_hint_is_still_read() {
        // Senders that predate the rename are still in use, and the structure behind both names
        // is identical.
        let request = with_hints("{'icon_data': <(1, 1, 3, false, 8, 3, @ay [byte 1, 2, 3])>}");

        assert!(request.image.is_some());
    }

    #[test]
    fn a_notification_with_no_picture_carries_none() {
        assert!(with_hints("@a{sv} {}").image.is_none());
    }

    #[test]
    fn a_malformed_picture_costs_only_the_picture() {
        // The notification is what the user came for. Refusing the whole thing because its
        // avatar was wrong would lose the message to a decoration.
        let request = with_hints(
            "{'image-data': <(4, 4, 16, true, 8, 4, @ay [byte 1, 2])>, 'urgency': <byte 2>}",
        );

        assert!(request.image.is_none());
        assert_eq!(request.urgency, Urgency::Critical);
        assert_eq!(request.summary, "summary");
    }

    #[test]
    fn a_hint_of_the_wrong_shape_entirely_is_ignored() {
        // A sender that sends a string where the structure belongs must not take the
        // notification down with it.
        let request = with_hints("{'image-data': <'not a picture'>}");

        assert!(request.image.is_none());
        assert_eq!(request.summary, "summary");
    }

    #[test]
    fn a_row_that_is_padded_is_unpacked_by_its_stride_and_not_by_its_width() {
        // Senders pad rows to an alignment. Reading by width would walk the padding into the
        // next row and shear the picture.
        let padded = shape(2, 2, 8, false);
        let bytes = vec![
            1, 2, 3, 4, 5, 6, 0, 0, // first row: two pixels then two bytes of padding
            7, 8, 9, 10, 11, 12, 0, 0,
        ];

        let rgba = to_rgba(padded, &bytes).expect("a padded image unpacks");

        assert_eq!(
            rgba,
            vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );
    }

    #[test]
    fn a_sender_without_alpha_means_opaque_rather_than_transparent() {
        // The difference between an avatar and an empty slot.
        let rgba = to_rgba(shape(1, 1, 3, false), &[9, 9, 9]).expect("an opaque pixel unpacks");

        assert_eq!(rgba, vec![9, 9, 9, 255]);
    }

    #[test]
    fn a_sender_with_alpha_keeps_it() {
        let rgba = to_rgba(shape(1, 1, 4, true), &[9, 9, 9, 40]).expect("a pixel unpacks");

        assert_eq!(rgba, vec![9, 9, 9, 40]);
    }

    #[test]
    fn an_image_shorter_than_it_claims_is_refused_rather_than_read_past() {
        // The width, the stride and the byte count are three independent numbers from the same
        // untrusted message, and this is the one that would be a read out of bounds.
        assert!(to_rgba(shape(4, 4, 16, false), &[0; 8]).is_none());
        assert!(to_rgba(shape(1, 1, 3, false), &[]).is_none());
    }

    #[test]
    fn the_last_row_does_not_have_to_carry_its_padding() {
        // Padding after the final row is not required to be sent, and demanding it would refuse
        // images that are perfectly well formed.
        let exact = vec![1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12];

        assert!(to_rgba(shape(2, 2, 8, false), &exact).is_some());
    }

    #[test]
    fn a_stride_narrower_than_a_row_is_refused() {
        // It cannot be true, and honouring it would read each row from inside the one before.
        assert!(to_rgba(shape(4, 2, 4, false), &[0; 64]).is_none());
    }

    #[test]
    fn a_depth_or_channel_count_the_specification_does_not_define_is_refused() {
        // Guessing at the layout would reinterpret somebody's picture as noise.
        let mut sixteen_bit = shape(1, 1, 6, false);
        sixteen_bit.bits = 16;
        assert!(to_rgba(sixteen_bit, &[0; 8]).is_none());

        let mut greyscale = shape(1, 1, 1, false);
        greyscale.channels = 1;
        assert!(to_rgba(greyscale, &[0; 4]).is_none());

        // Alpha claimed with three channels, or denied with four: the two fields disagree.
        let mut mismatched = shape(1, 1, 4, true);
        mismatched.channels = 3;
        assert!(to_rgba(mismatched, &[0; 8]).is_none());
    }

    #[test]
    fn a_picture_too_large_to_be_an_avatar_is_refused_before_it_is_copied() {
        // A sender chooses its own size. One that sends a photograph would otherwise have this
        // process allocating megabytes per notification.
        let enormous = shape(MAX_IMAGE_EDGE + 1, 1, (MAX_IMAGE_EDGE + 1) * 3, false);

        assert!(to_rgba(enormous, &[0; 16]).is_none());
    }

    #[test]
    fn an_empty_image_is_refused() {
        assert!(to_rgba(shape(0, 4, 0, false), &[0; 16]).is_none());
        assert!(to_rgba(shape(4, 0, 12, false), &[0; 16]).is_none());
        assert!(to_rgba(shape(-1, 4, 12, false), &[0; 16]).is_none());
    }

    #[test]
    fn what_is_retained_is_bounded_whatever_arrived() {
        // The cap is on what is kept, not on what is accepted: an avatar sent at 512 pixels is
        // still an avatar, and it is drawn in a slot a fraction of that.
        let large = crate::platform::icon::fit_rgba(512, 512, vec![0; 512 * 512 * 4], IMAGE_EDGE)
            .expect("a square image fits");

        assert_eq!(large.width, IMAGE_EDGE as i32);
        assert_eq!(large.height, IMAGE_EDGE as i32);
    }

    #[test]
    fn a_picture_that_already_fits_is_kept_exactly_as_it_arrived() {
        // Rescaling one that needs no rescaling would soften it for nothing.
        let small = crate::platform::icon::fit_rgba(32, 24, vec![7; 32 * 24 * 4], IMAGE_EDGE)
            .expect("a small image fits");

        assert_eq!((small.width, small.height), (32, 24));
        assert!(small.pixels.iter().all(|byte| *byte == 7));
    }

    #[test]
    fn a_wide_picture_keeps_its_proportions() {
        // Squaring it would show the sender something they never drew.
        let wide = crate::platform::icon::fit_rgba(256, 128, vec![0; 256 * 128 * 4], IMAGE_EDGE)
            .expect("a wide image fits");

        assert_eq!((wide.width, wide.height), (IMAGE_EDGE as i32, 32));
    }
}
