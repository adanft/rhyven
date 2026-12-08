//! The `org.kde.StatusNotifierWatcher` this shell runs when nobody else does.
//!
//! A tray only exists while some process owns the watcher name: applications register their
//! items *with the watcher*, and a session without one has no tray for any host to read. This
//! shell used to be a host and nothing more, which worked exactly as long as another shell was
//! running alongside it to be the watcher — and left the tray permanently empty the day it ran
//! alone.
//!
//! The name is claimed without elbowing anyone. Ownership is requested with no replacement
//! flags, so with another watcher alive this process waits in the daemon's queue and takes over
//! only when that owner exits — at which point every application's tray library sees the name
//! change hands and registers its item again, here.

use super::gvariant::Variant;
use super::system_bus::SystemBus;
use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::ptr;
use std::rc::Rc;

/// The watcher interface, complete. Hosts read the item list and the two facts beside it;
/// applications call the two register methods and listen for the three signals.
const WATCHER_XML: &CStr = c"<node><interface name='org.kde.StatusNotifierWatcher'>\
<method name='RegisterStatusNotifierItem'><arg type='s' direction='in'/></method>\
<method name='RegisterStatusNotifierHost'><arg type='s' direction='in'/></method>\
<property name='RegisteredStatusNotifierItems' type='as' access='read'/>\
<property name='IsStatusNotifierHostRegistered' type='b' access='read'/>\
<property name='ProtocolVersion' type='i' access='read'/>\
<signal name='StatusNotifierItemRegistered'><arg type='s'/></signal>\
<signal name='StatusNotifierItemUnregistered'><arg type='s'/></signal>\
<signal name='StatusNotifierHostRegistered'/>\
</interface></node>";

const WATCHER_NAME: &CStr = c"org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &CStr = c"/StatusNotifierWatcher";
const WATCHER_INTERFACE: &CStr = c"org.kde.StatusNotifierWatcher";

const DBUS_SERVICE: &CStr = c"org.freedesktop.DBus";
const DBUS_PATH: &CStr = c"/org/freedesktop/DBus";
const NAME_OWNER_CHANGED: &CStr = c"NameOwnerChanged";

/// How many items the watcher will hold, all applications together.
///
/// A tray with more than a handful of icons in it is already unreadable, and every entry beyond
/// the visible ones is not free: a host reads seven properties off each one, over the bus, on
/// every refresh. Sixty-four is far past any real desktop and still bounded, which is what the
/// number is for — the list is filled by whoever is on the session bus, and before this it had
/// no ceiling at all.
const MAX_ITEMS: usize = 64;

/// How many an application gets of that, so one cannot crowd out everyone else.
///
/// The dedup is on the whole `{sender}{path}` string, so one process publishing a fresh object
/// path per event — `/item/1`, `/item/2` — used to add a new entry every time and only lose them
/// when it exited. A total cap alone would let such a process fill the table and leave no room
/// for the applications the user actually wants a tray icon from; this is what keeps the failure
/// with the process causing it. Four, because an application publishing more than one item is
/// already unusual and one publishing five is telling us something.
const MAX_ITEMS_PER_SENDER: usize = 4;

const SIGNAL_FLAGS_NONE: c_int = 0;
const OWNER_FLAGS_NONE: c_uint = 0;

/// Byte-identical to the agents' declaration, with the property slot actually filled: the
/// watcher is the one exported object in this shell whose properties anyone reads.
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

unsafe extern "C" {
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
    fn g_dbus_connection_unregister_object(connection: *mut c_void, id: c_uint) -> c_int;
    fn g_clear_error(error: *mut *mut c_void);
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
    fn g_bus_own_name_on_connection(
        connection: *mut c_void,
        name: *const c_char,
        flags: c_uint,
        name_acquired: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void)>,
        name_lost: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void)>,
        user_data: *mut c_void,
        user_data_free: Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_uint;
    fn g_bus_unown_name(owner_id: c_uint);
    fn g_variant_new(format: *const c_char, ...) -> *mut c_void;
    fn g_variant_new_strv(strv: *const *const c_char, length: isize) -> *mut c_void;
    fn g_object_ref(object: *mut c_void) -> *mut c_void;
    fn g_object_unref(object: *mut c_void);
}

/// What the exported object and every callback share.
struct WatcherState {
    /// Whether this process holds the name right now. Until it does, the registered entries stay
    /// whatever the *real* watcher says, and this list is dormant.
    active: bool,
    /// Entries exactly as a remote read of `RegisteredStatusNotifierItems` would return them:
    /// a bare bus name, or a bus name with the item's object path appended.
    items: Vec<String>,
    /// When each kind of refusal was last reported, so an application registering in a loop is
    /// noted rather than narrated. One clock per kind: a full table must not silence the line
    /// naming the process that filled it.
    refused_at: [Option<std::time::Instant>; 2],
}

impl WatcherState {
    /// Whether a refusal of this kind may be reported now, at the rate every recurring
    /// diagnostic in this shell speaks at.
    fn admit_refusal(&mut self, slot: usize, now: std::time::Instant) -> bool {
        let quiet = self.refused_at[slot].is_some_and(|last| {
            now.saturating_duration_since(last) < crate::platform::log::Log::INTERVAL
        });
        if quiet {
            return false;
        }
        self.refused_at[slot] = Some(now);
        true
    }
}

type Shared = Rc<RefCell<WatcherState>>;

/// This shell's claim on the watcher name, and the object answering for it.
pub(crate) struct TrayWatcher {
    /// This claim's own reference to the connection, not a pointer borrowed from the bus it was
    /// exported on. Every teardown call below names the connection, and nothing orders this
    /// object's release before the bus's: an owner holding both drops its fields in declaration
    /// order, and a borrowed pointer would be torn down against a freed connection.
    connection: *mut c_void,
    node: *mut c_void,
    registration: c_uint,
    /// Zero until the name is queued for, which is a step [`TrayWatcher::export`] leaves out.
    owner_id: c_uint,
    subscription: c_uint,
    state: Shared,
}

impl TrayWatcher {
    /// Exports the watcher object and queues for its name.
    ///
    /// Never forceful: with another watcher alive, the claim waits in the daemon's queue and
    /// this shell keeps reading that watcher like any other host until it exits.
    pub(crate) fn claim(bus: &SystemBus) -> Option<Self> {
        let mut watcher = Self::export(bus)?;
        // SAFETY: the connection is held by the watcher's own reference, released after the name
        // is given back in `Drop`; the leaked clone is reclaimed by the claim's own free func.
        watcher.owner_id = unsafe {
            g_bus_own_name_on_connection(
                watcher.connection,
                WATCHER_NAME.as_ptr(),
                OWNER_FLAGS_NONE,
                Some(on_name_acquired),
                Some(on_name_lost),
                leak(&watcher.state),
                Some(drop_state),
            )
        };
        Some(watcher)
    }

    /// Exports the object and its signal subscription, without queueing for the name.
    ///
    /// Split from [`Self::claim`] so the connection's ownership can be exercised on its own:
    /// exporting is what takes the reference, and queueing for the name puts this process in line
    /// for something another shell may be holding.
    fn export(bus: &SystemBus) -> Option<Self> {
        let connection = bus.connection();
        let mut error: *mut c_void = ptr::null_mut();
        // SAFETY: the XML is static and NUL-terminated; GLib returns an owned node on success.
        let node = unsafe { g_dbus_node_info_new_for_xml(WATCHER_XML.as_ptr(), &mut error) };
        if node.is_null() {
            // SAFETY: `error` was initialized to null and may hold a GLib-allocated GError.
            unsafe { g_clear_error(&mut error) };
            return None;
        }
        // SAFETY: the node is live and the interface name is the one it declares.
        let interface =
            unsafe { g_dbus_node_info_lookup_interface(node, WATCHER_INTERFACE.as_ptr()) };
        if interface.is_null() {
            // SAFETY: the node is owned here and released exactly once.
            unsafe { g_dbus_node_info_unref(node) };
            return None;
        }

        let state: Shared = Rc::new(RefCell::new(WatcherState {
            active: false,
            items: Vec::new(),
            refused_at: [None; 2],
        }));
        let vtable = GDbusInterfaceVTable {
            method_call: Some(on_method_call),
            get_property: Some(on_get_property),
            set_property: 0,
            padding: [0; 8],
        };
        // SAFETY: the vtable outlives the call because GLib copies it; each leaked clone is
        // reclaimed by `drop_state` when its registration is torn down.
        let registration = unsafe {
            g_dbus_connection_register_object(
                connection,
                WATCHER_PATH.as_ptr(),
                interface,
                &raw const vtable,
                leak(&state),
                Some(drop_state),
                &mut error,
            )
        };
        if registration == 0 {
            // SAFETY: nothing took ownership of the node; the leaked clone was reclaimed by the
            // failed registration's free func or never taken, so only the error and node are
            // released here.
            unsafe {
                g_clear_error(&mut error);
                g_dbus_node_info_unref(node);
            }
            return None;
        }

        // Items whose owners die must leave the list, or a host would be handed entries no
        // process answers for. The daemon says so with one signal.
        // SAFETY: every pointer is live for the call; the leaked clone is reclaimed on
        // unsubscribe.
        let subscription = unsafe {
            g_dbus_connection_signal_subscribe(
                connection,
                DBUS_SERVICE.as_ptr(),
                DBUS_SERVICE.as_ptr(),
                NAME_OWNER_CHANGED.as_ptr(),
                DBUS_PATH.as_ptr(),
                ptr::null(),
                SIGNAL_FLAGS_NONE,
                Some(on_name_owner_changed),
                leak(&state),
                Some(drop_state),
            )
        };

        Some(Self {
            // Taken here rather than borrowed from the bus, and released by `Drop` after every
            // call that still needs a connection to name.
            // SAFETY: the bus is alive for this call, so its connection is a live GObject.
            connection: unsafe { g_object_ref(connection) },
            node,
            registration,
            owner_id: 0,
            subscription,
            state,
        })
    }

    /// Whether this process is the watcher right now.
    pub(crate) fn active(&self) -> bool {
        self.state.borrow().active
    }

    /// The registered entries, exactly as a remote property read would return them.
    ///
    /// Read directly rather than over the bus: a synchronous call to a name this same thread
    /// answers for would wait on itself until the timeout.
    pub(crate) fn items(&self) -> Vec<String> {
        self.state.borrow().items.clone()
    }

    /// Whether the registered entries differ from what the caller last saw.
    ///
    /// Asked on every loop turn, so it compares in place rather than handing out a copy to be
    /// compared against. The list is short, but a clone per turn to answer a question that almost
    /// always comes back "nothing moved" is a clone per turn for nothing.
    pub(crate) fn items_differ(&self, previous: &[String]) -> bool {
        self.state.borrow().items != previous
    }
}

impl Drop for TrayWatcher {
    fn drop(&mut self) {
        // Giving the name back, unsubscribing and unregistering all name the connection, and it is
        // held open here by this claim's own reference — the bus it was exported on may already be
        // gone.
        // SAFETY: each id was produced by this type on this connection and is released once, and
        // the reference goes last so every call above still has a live connection.
        unsafe {
            if self.owner_id != 0 {
                g_bus_unown_name(self.owner_id);
            }
            if self.subscription != 0 {
                g_dbus_connection_signal_unsubscribe(self.connection, self.subscription);
            }
            g_dbus_connection_unregister_object(self.connection, self.registration);
            g_dbus_node_info_unref(self.node);
            g_object_unref(self.connection);
        }
    }
}

/// A leaked clone for one GLib registration, reclaimed by [`drop_state`].
fn leak(state: &Shared) -> *mut c_void {
    Rc::into_raw(Rc::clone(state)).cast_mut().cast()
}

/// Reclaims one leaked clone.
unsafe extern "C" fn drop_state(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` came from `leak` on this exact type and is reclaimed once.
    drop(unsafe { Rc::from_raw(data.cast::<RefCell<WatcherState>>()) });
}

/// The shared state behind one callback's user data.
///
/// # Safety
/// `data` must be a pointer produced by [`leak`] whose registration is still alive.
unsafe fn state_from(data: *mut c_void) -> Option<Shared> {
    if data.is_null() {
        return None;
    }
    // SAFETY: the caller guarantees `data` came from `leak` and its clone is still owed to
    // GLib, so the count is borrowed here and immediately restored.
    let state = unsafe { Rc::from_raw(data.cast::<RefCell<WatcherState>>()) };
    let shared = Rc::clone(&state);
    std::mem::forget(state);
    Some(shared)
}

unsafe extern "C" fn on_name_acquired(_: *mut c_void, _: *const c_char, data: *mut c_void) {
    // SAFETY: `data` is the claim's leaked clone, alive until the claim is released.
    if let Some(state) = unsafe { state_from(data) } {
        state.borrow_mut().active = true;
    }
}

unsafe extern "C" fn on_name_lost(_: *mut c_void, _: *const c_char, data: *mut c_void) {
    // Fires both for "someone else has it" at claim time and for genuinely losing it later.
    // Either way this process is not the watcher, and the remote one is what hosts should read.
    // SAFETY: as above.
    if let Some(state) = unsafe { state_from(data) } {
        state.borrow_mut().active = false;
    }
}

/// One string argument out of a method call or signal's parameter tuple.
///
/// # Safety
/// `parameters` must be null or a live tuple variant GDBus holds for this call.
unsafe fn string_at(parameters: *mut c_void, index: usize) -> Option<String> {
    // SAFETY: the caller guarantees a live tuple, and the borrow releases the reference it took
    // when it goes out of scope here.
    unsafe { Variant::borrowed(parameters) }?
        .child(index)?
        .as_string()
}

/// Which bus name a `NameOwnerChanged` signal says has gone, if it says one has.
///
/// The signal carries `(name, old_owner, new_owner)` and fires for arrivals as well as
/// departures. An empty new owner is the departure: the name has no process behind it any more.
/// Split out from the callback because the indices and that emptiness rule are the whole decision
/// — reading argument one instead of two would quietly turn every arrival into a departure and
/// clear the tray, and nothing about a live bus is needed to prove which is which.
fn departed_name(parameters: &Variant) -> Option<String> {
    let name = parameters.child(0)?.as_string()?;
    let new_owner = parameters.child(2)?.as_string()?;
    (new_owner.is_empty() && !name.is_empty()).then_some(name)
}

/// Emits one watcher signal, with `parameters` consumed or null for none.
unsafe fn emit(connection: *mut c_void, name: &CStr, parameters: *mut c_void) {
    let mut error: *mut c_void = ptr::null_mut();
    // SAFETY: every pointer is live; a null destination broadcasts; floating parameters are
    // consumed by the call.
    unsafe {
        g_dbus_connection_emit_signal(
            connection,
            ptr::null(),
            WATCHER_PATH.as_ptr(),
            WATCHER_INTERFACE.as_ptr(),
            name.as_ptr(),
            parameters,
            &mut error,
        );
    }
    // A failed broadcast is a host missing one nudge, and the next poll corrects it.
    // SAFETY: `error` was initialized to null and may hold a GLib-allocated GError.
    unsafe { g_clear_error(&mut error) };
}

/// Whether one more item may be registered, and why not when it may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admission {
    /// Room for it, and nobody has published it yet.
    Accept,
    /// Already in the list. Not a refusal — an application re-registering after the watcher name
    /// changed hands is doing exactly what the protocol asks of it.
    Known,
    /// The table is full.
    Full,
    /// This sender already has as many as it gets.
    SenderFull,
}

/// The part of an entry that names who published it.
///
/// An entry is either a bare bus name or a bus name with the item's object path appended, so the
/// sender is everything before the first `/` — the same split the departure sweep makes when it
/// decides which entries a vanished name took with it.
fn sender_of(entry: &str) -> &str {
    entry.split('/').next().unwrap_or(entry)
}

/// The admission policy, over the list as it stands.
fn admits(items: &[String], entry: &str) -> Admission {
    if items.iter().any(|held| held == entry) {
        return Admission::Known;
    }
    if items.len() >= MAX_ITEMS {
        return Admission::Full;
    }
    let sender = sender_of(entry);
    let held = items
        .iter()
        .filter(|entry| sender_of(entry) == sender)
        .count();
    if held >= MAX_ITEMS_PER_SENDER {
        return Admission::SenderFull;
    }
    Admission::Accept
}

unsafe extern "C" fn on_method_call(
    connection: *mut c_void,
    sender: *const c_char,
    _path: *const c_char,
    _interface: *const c_char,
    method: *const c_char,
    parameters: *mut c_void,
    invocation: *mut c_void,
    data: *mut c_void,
) {
    // SAFETY: GDBus hands a NUL-terminated method name for the duration of the call.
    let method = unsafe { CStr::from_ptr(method) }.to_string_lossy();
    // SAFETY: `data` is the registration's leaked clone, alive while the object is registered.
    let Some(state) = (unsafe { state_from(data) }) else {
        // SAFETY: an invocation must be answered exactly once; this is that answer.
        unsafe { g_dbus_method_invocation_return_value(invocation, ptr::null_mut()) };
        return;
    };

    if method == "RegisterStatusNotifierItem" {
        // SAFETY: the method declares one string argument; the sender is NUL-terminated.
        let argument = unsafe { string_at(parameters, 0) }.unwrap_or_default();
        let sender = if sender.is_null() {
            String::new()
        } else {
            // SAFETY: as above.
            unsafe { CStr::from_ptr(sender) }
                .to_string_lossy()
                .into_owned()
        };
        // The specification lets an item send either its bus name or only its object path; a
        // bare path means "me, at this path", and the sender is who "me" is.
        let entry = if argument.starts_with('/') {
            format!("{sender}{argument}")
        } else {
            argument
        };
        let admission = if entry.is_empty() {
            Admission::Known
        } else {
            admits(&state.borrow().items, &entry)
        };
        match admission {
            Admission::Accept => {
                state.borrow_mut().items.push(entry.clone());
                if let Ok(format) = CString::new("(s)")
                    && let Ok(text) = CString::new(entry)
                {
                    // SAFETY: the format names exactly the one string that follows it.
                    let parameters = unsafe { g_variant_new(format.as_ptr(), text.as_ptr()) };
                    // SAFETY: `emit` consumes the floating tuple.
                    unsafe { emit(connection, c"StatusNotifierItemRegistered", parameters) };
                }
            }
            // Already there, or nothing to add. The list is left exactly as it was: an
            // application re-registering after the name changed hands is doing what it should.
            Admission::Known => {}
            Admission::Full | Admission::SenderFull => {
                let (slot, said) = if admission == Admission::SenderFull {
                    (
                        1,
                        "one application has registered as many tray items as it may; refusing more",
                    )
                } else {
                    (0, "the tray is full; refusing further items")
                };
                if state
                    .borrow_mut()
                    .admit_refusal(slot, std::time::Instant::now())
                {
                    crate::platform::log::line(
                        crate::platform::log::Level::Error,
                        "tray.watcher",
                        said,
                    );
                }
            }
        }
    } else if method == "RegisterStatusNotifierHost" {
        // No bookkeeping: this shell is itself a host, so the "is a host registered" answer is
        // already an unconditional yes. The signal still goes out for anyone waiting on it.
        // SAFETY: a null parameter list is a signal with no arguments.
        unsafe { emit(connection, c"StatusNotifierHostRegistered", ptr::null_mut()) };
    }

    // SAFETY: both methods reply with an empty tuple, exactly once.
    unsafe { g_dbus_method_invocation_return_value(invocation, ptr::null_mut()) };
}

unsafe extern "C" fn on_get_property(
    _connection: *mut c_void,
    _sender: *const c_char,
    _path: *const c_char,
    _interface: *const c_char,
    property: *const c_char,
    _error: *mut *mut c_void,
    data: *mut c_void,
) -> *mut c_void {
    // SAFETY: GDBus hands a NUL-terminated property name for the duration of the call.
    let property = unsafe { CStr::from_ptr(property) }.to_string_lossy();
    // SAFETY: `data` is the registration's leaked clone, alive while the object is registered.
    let Some(state) = (unsafe { state_from(data) }) else {
        return ptr::null_mut();
    };
    match property.as_ref() {
        "RegisteredStatusNotifierItems" => {
            let owned: Vec<CString> = state
                .borrow()
                .items
                .iter()
                .filter_map(|item| CString::new(item.as_str()).ok())
                .collect();
            let mut pointers: Vec<*const c_char> = owned.iter().map(|item| item.as_ptr()).collect();
            pointers.push(ptr::null());
            // SAFETY: the array is NUL-terminated and every string outlives the call; GLib
            // copies the contents into the returned variant.
            unsafe { g_variant_new_strv(pointers.as_ptr(), -1) }
        }
        // Unconditionally: this shell reads its own watcher, so a host exists as long as the
        // watcher does.
        "IsStatusNotifierHostRegistered" => {
            // SAFETY: the format names exactly the one integer that follows it.
            unsafe { g_variant_new(c"b".as_ptr(), 1 as c_int) }
        }
        "ProtocolVersion" => {
            // SAFETY: as above.
            unsafe { g_variant_new(c"i".as_ptr(), 0 as c_int) }
        }
        // Unreachable in practice: GDBus validates names against the introspection first.
        _ => ptr::null_mut(),
    }
}

unsafe extern "C" fn on_name_owner_changed(
    connection: *mut c_void,
    _sender: *const c_char,
    _path: *const c_char,
    _interface: *const c_char,
    _member: *const c_char,
    parameters: *mut c_void,
    data: *mut c_void,
) {
    // SAFETY: the daemon holds the signal's arguments for this call, and the borrow releases the
    // reference it took when it goes out of scope.
    let Some(name) = unsafe { Variant::borrowed(parameters) }
        .as_ref()
        .and_then(departed_name)
    else {
        return;
    };
    // SAFETY: `data` is the subscription's leaked clone, alive while subscribed.
    let Some(state) = (unsafe { state_from(data) }) else {
        return;
    };
    let dead: Vec<String> = {
        let mut state = state.borrow_mut();
        let (dead, live): (Vec<String>, Vec<String>) = state
            .items
            .drain(..)
            .partition(|entry| entry == &name || entry.starts_with(&format!("{name}/")));
        state.items = live;
        dead
    };
    for entry in dead {
        if let Ok(format) = CString::new("(s)")
            && let Ok(text) = CString::new(entry)
        {
            // SAFETY: the format names exactly the one string that follows it, and `emit`
            // consumes the floating tuple.
            unsafe {
                let parameters = g_variant_new(format.as_ptr(), text.as_ptr());
                emit(connection, c"StatusNotifierItemUnregistered", parameters);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn g_object_add_weak_pointer(object: *mut c_void, location: *mut *mut c_void);
        fn g_object_remove_weak_pointer(object: *mut c_void, location: *mut *mut c_void);
    }

    /// The list is filled by whoever is on the session bus, so it needs a ceiling like every
    /// other ingress in this shell has one.
    #[test]
    fn the_table_stops_accepting_once_it_is_full() {
        let full: Vec<String> = (0..MAX_ITEMS)
            .map(|index| format!(":1.{index}/Item"))
            .collect();
        assert_eq!(admits(&full, ":1.999/Item"), Admission::Full);

        let nearly = &full[..MAX_ITEMS - 1];
        assert_eq!(admits(nearly, ":1.999/Item"), Admission::Accept);
    }

    /// A total cap alone would let one process fill the table, so the failure is kept with the
    /// process causing it: a greedy application runs out of room while everyone else still fits.
    #[test]
    fn one_application_cannot_crowd_out_the_others() {
        let greedy: Vec<String> = (0..MAX_ITEMS_PER_SENDER)
            .map(|index| format!(":1.7/item/{index}"))
            .collect();
        assert_eq!(admits(&greedy, ":1.7/item/spare"), Admission::SenderFull);
        assert_eq!(
            admits(&greedy, ":1.8/Item"),
            Admission::Accept,
            "another application is not the greedy one and still has room"
        );
    }

    /// Registering the same item twice is what the protocol asks for when the watcher name
    /// changes hands, so it must not read as an overload.
    #[test]
    fn an_item_registering_again_is_known_rather_than_refused() {
        let held = vec![":1.7/Item".to_owned()];
        assert_eq!(admits(&held, ":1.7/Item"), Admission::Known);

        // Even with no room left, since nothing is being added.
        let full: Vec<String> = (0..MAX_ITEMS)
            .map(|index| format!(":1.{index}/Item"))
            .collect();
        assert_eq!(admits(&full, ":1.0/Item"), Admission::Known);
    }

    /// The sender is read the same way the departure sweep reads it, since the two must agree
    /// about which entries belong to a name that has gone.
    #[test]
    fn the_sender_is_everything_before_the_path() {
        assert_eq!(sender_of(":1.42/StatusNotifierItem"), ":1.42");
        assert_eq!(
            sender_of(":1.42"),
            ":1.42",
            "a bare bus name is its own sender"
        );
        assert_eq!(sender_of(":1.42/item/3"), ":1.42");
    }

    /// A refusal is reported once per interval, not once per attempt: an application retrying in
    /// a loop is what fills a table, and it must not also fill the log.
    #[test]
    fn a_refusal_is_reported_at_most_once_an_interval() {
        let mut state = WatcherState {
            active: true,
            items: Vec::new(),
            refused_at: [None; 2],
        };
        let start = std::time::Instant::now();
        assert!(state.admit_refusal(0, start));
        assert!(!state.admit_refusal(0, start), "the same instant is quiet");
        assert!(
            state.admit_refusal(1, start),
            "the other kind has its own clock, so a full table does not silence a greedy app"
        );
        assert!(state.admit_refusal(0, start + crate::platform::log::Log::INTERVAL));
    }

    const ORDERING_CHILD: &str = "RHYVEN_TEST_TRAY_WATCHER_ORDERING_CHILD";

    fn signal(name: &str, old_owner: &str, new_owner: &str) -> Variant {
        Variant::parsed(&format!("('{name}', '{old_owner}', '{new_owner}')"))
            .expect("GLib parses this literal")
    }

    /// A departure is an empty third argument, and the third is the one that has to be read.
    ///
    /// Reading the second instead would report a departure for every arrival — every old owner is
    /// empty when a name is first taken — and the tray would clear itself as applications started.
    #[test]
    fn a_name_with_no_owner_left_is_the_one_reported_gone() {
        assert_eq!(
            departed_name(&signal("org.example.Item", ":1.42", "")).as_deref(),
            Some("org.example.Item")
        );
    }

    #[test]
    fn a_name_that_just_arrived_is_not_a_departure() {
        // The shape of every arrival: nothing owned it before, something owns it now.
        assert_eq!(
            departed_name(&signal("org.example.Item", "", ":1.42")),
            None
        );
        // And a change of owner is not a departure either.
        assert_eq!(
            departed_name(&signal("org.example.Item", ":1.41", ":1.42")),
            None
        );
    }

    #[test]
    fn a_signal_without_a_name_is_ignored_rather_than_matched_against_everything() {
        assert_eq!(departed_name(&signal("", ":1.42", "")), None);
    }

    #[test]
    fn a_signal_that_is_not_the_declared_shape_reports_nothing() {
        let wrong = Variant::parsed("('org.example.Item',)").expect("GLib parses this literal");
        assert_eq!(departed_name(&wrong), None);
    }

    #[test]
    #[ignore = "live session: exports on the session bus in a child; cargo test -- --ignored"]
    fn the_watcher_outlives_the_bus_it_was_exported_on() {
        // Struct fields drop in declaration order, and the resident runtime declares its session
        // bus above this watcher — so the bus goes first and every teardown call below would run
        // against a freed connection. The order is written out rather than left to a field list,
        // which a later reorder would silently change.
        if std::env::var_os(ORDERING_CHILD).is_some() {
            let Some(bus) = SystemBus::connect_session() else {
                return;
            };
            let connection = bus.connection();
            let Some(watcher) = TrayWatcher::export(&bus) else {
                return;
            };

            let mut alive: *mut c_void = connection;
            // SAFETY: the connection is live, and the location is a local this scope outlives —
            // the weak pointer is removed below before the frame goes away.
            unsafe { g_object_add_weak_pointer(connection, &raw mut alive) };
            drop(bus);
            let survived = !alive.is_null();
            if survived {
                // SAFETY: paired with the add above, on an object still holding a reference.
                unsafe { g_object_remove_weak_pointer(connection, &raw mut alive) };
            }

            assert!(survived, "the bus took the connection away with it");
            // And the unsubscribe and the unregister both still have a connection to name. A freed
            // one is a crash on teardown, which the child's fatal criticals turn into a failure
            // here.
            drop(watcher);
            return;
        }

        // In its own process: the session bus is a shared singleton, so a test running beside this
        // one would hold the connection open whatever this watcher does.
        let output = std::process::Command::new(
            std::env::current_exe().expect("the test binary's path"),
        )
        .arg("--exact")
        .arg("platform::tray_watcher::tests::the_watcher_outlives_the_bus_it_was_exported_on")
        // The test is ignored by default; without this the child would run nothing.
        .arg("--include-ignored")
        .arg("--nocapture")
        .env(ORDERING_CHILD, "1")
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
