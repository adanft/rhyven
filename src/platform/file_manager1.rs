//! `org.freedesktop.FileManager1`: how a browser asks for a download to be shown in its folder.
//!
//! The only module that knows the interface. It answers for the name and says which files were asked
//! about; what window that becomes is not its business. The paths come from another application and
//! are taken only if they are on this computer.
//!
//! Specified at <https://www.freedesktop.org/wiki/Specifications/file-manager-interface/>.

use super::gvariant::Variant;
use super::system_bus::SystemBus;
use super::uri;
use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::path::PathBuf;
use std::ptr;
use std::rc::Rc;

pub(crate) const NAME: &str = "org.freedesktop.FileManager1";
const BUS_NAME: &CStr = c"org.freedesktop.FileManager1";
const PATH: &CStr = c"/org/freedesktop/FileManager1";
const XML: &CStr = c"<node><interface name='org.freedesktop.FileManager1'>\
<method name='ShowFolders'><arg type='as' name='URIs' direction='in'/>\
<arg type='s' name='StartupId' direction='in'/></method>\
<method name='ShowItems'><arg type='as' name='URIs' direction='in'/>\
<arg type='s' name='StartupId' direction='in'/></method>\
<method name='ShowItemProperties'><arg type='as' name='URIs' direction='in'/>\
<arg type='s' name='StartupId' direction='in'/></method>\
</interface></node>";

const NOT_SUPPORTED: &CStr = c"org.freedesktop.DBus.Error.NotSupported";
const INVALID_ARGS: &CStr = c"org.freedesktop.DBus.Error.InvalidArgs";
const OWNER_FLAGS_NONE: c_uint = 0;
/// More than anybody picks by hand. What is past it is not looked at.
const MAX_FILES: usize = 1000;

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
    fn g_dbus_method_invocation_return_value(invocation: *mut c_void, parameters: *mut c_void);
    fn g_dbus_method_invocation_return_dbus_error(
        invocation: *mut c_void,
        error_name: *const c_char,
        error_message: *const c_char,
    );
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
    fn g_object_ref(object: *mut c_void) -> *mut c_void;
    fn g_object_unref(object: *mut c_void);
}

/// What an application asked to have shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    Folders(Vec<PathBuf>),
    /// Each picked, in the folder it is in.
    Items(Vec<PathBuf>),
}

#[derive(Default)]
struct State {
    requests: Vec<Request>,
    /// Another file manager answers for the name.
    lost: bool,
}

type Shared = Rc<RefCell<State>>;

/// This process answering for the name.
pub(crate) struct FileManager1 {
    /// Its own reference, so that nothing depends on the bus being released after this.
    connection: *mut c_void,
    node: *mut c_void,
    registration: c_uint,
    /// Zero once the name was given back.
    owner: c_uint,
    state: Shared,
}

impl FileManager1 {
    /// Exports the object and asks for the name. Never takes it from a file manager that has it.
    pub(crate) fn claim(bus: &SystemBus) -> Option<Self> {
        let connection = bus.connection();
        let state = Shared::default();
        let vtable = GDbusInterfaceVTable {
            method_call: Some(on_method_call),
            get_property: None,
            set_property: 0,
            padding: [0; 8],
        };
        let mut error: *mut c_void = ptr::null_mut();
        // SAFETY: the XML and the names are static. The node is owned here and outlives the
        // registration that borrows its interface; GLib copies the vtable. Each leaked clone of the
        // state is reclaimed by `drop_state`, which GLib also runs when registering fails.
        unsafe {
            let node = g_dbus_node_info_new_for_xml(XML.as_ptr(), &mut error);
            if node.is_null() {
                g_clear_error(&mut error);
                return None;
            }
            let interface = g_dbus_node_info_lookup_interface(node, BUS_NAME.as_ptr());
            let registration = if interface.is_null() {
                0
            } else {
                g_dbus_connection_register_object(
                    connection,
                    PATH.as_ptr(),
                    interface,
                    &raw const vtable,
                    leak(&state),
                    Some(drop_state),
                    &mut error,
                )
            };
            if registration == 0 {
                g_clear_error(&mut error);
                g_dbus_node_info_unref(node);
                return None;
            }
            let owner = g_bus_own_name_on_connection(
                connection,
                BUS_NAME.as_ptr(),
                OWNER_FLAGS_NONE,
                None,
                Some(on_name_lost),
                leak(&state),
                Some(drop_state),
            );
            Some(Self {
                connection: g_object_ref(connection),
                node,
                registration,
                owner,
                state,
            })
        }
    }

    pub(crate) fn drain(&self) -> Vec<Request> {
        std::mem::take(&mut self.state.borrow_mut().requests)
    }

    pub(crate) fn lost(&self) -> bool {
        self.state.borrow().lost
    }

    /// Gives the name back while still answering what was already on its way. The bus starts another
    /// process for whatever comes after.
    pub(crate) fn retire(&mut self) {
        let owner = std::mem::take(&mut self.owner);
        if owner != 0 {
            // SAFETY: the id came from this claim and is released once.
            unsafe { g_bus_unown_name(owner) };
        }
    }
}

impl Drop for FileManager1 {
    fn drop(&mut self) {
        self.retire();
        // SAFETY: each was produced by `claim` and is released once, the connection last.
        unsafe {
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

unsafe extern "C" fn drop_state(data: *mut c_void) {
    if !data.is_null() {
        // SAFETY: `data` came from `leak` on this exact type and is reclaimed once.
        drop(unsafe { Rc::from_raw(data.cast::<RefCell<State>>()) });
    }
}

unsafe extern "C" fn on_name_lost(_: *mut c_void, _: *const c_char, data: *mut c_void) {
    if !data.is_null() {
        // SAFETY: the claim's leaked clone is alive until the claim is released, and nothing holds
        // a borrow of it while GLib dispatches.
        unsafe { &*data.cast::<RefCell<State>>() }.borrow_mut().lost = true;
    }
}

unsafe extern "C" fn on_method_call(
    _connection: *mut c_void,
    _sender: *const c_char,
    _path: *const c_char,
    _interface: *const c_char,
    method: *const c_char,
    parameters: *mut c_void,
    invocation: *mut c_void,
    data: *mut c_void,
) {
    let refuse = |name: &CStr, message: &CStr| {
        // SAFETY: the invocation is live, and each path through here answers it exactly once.
        unsafe {
            g_dbus_method_invocation_return_dbus_error(invocation, name.as_ptr(), message.as_ptr());
        }
    };
    if data.is_null() || method.is_null() {
        return refuse(NOT_SUPPORTED, c"not available");
    }
    // SAFETY: GDBus hands over a NUL-terminated name and parameters of the declared signature, both
    // alive for the length of the call.
    let (method, parameters) = unsafe { (CStr::from_ptr(method), Variant::borrowed(parameters)) };
    let show: fn(Vec<PathBuf>) -> Request = match method.to_bytes() {
        b"ShowFolders" => Request::Folders,
        b"ShowItems" => Request::Items,
        _ => return refuse(NOT_SUPPORTED, c"rhyven only shows files in their folder"),
    };
    let paths = parameters.as_ref().map(paths).unwrap_or_default();
    if paths.is_empty() {
        return refuse(INVALID_ARGS, c"no file on this computer was named");
    }
    // SAFETY: as in `on_name_lost`; the borrow ends before GLib is called again.
    unsafe { &*data.cast::<RefCell<State>>() }
        .borrow_mut()
        .requests
        .push(show(paths));
    // SAFETY: the one answer to this invocation; null is how GDBus spells an empty reply.
    unsafe { g_dbus_method_invocation_return_value(invocation, ptr::null_mut()) };
}

/// The files on this computer among the addresses of a call.
fn paths(parameters: &Variant) -> Vec<PathBuf> {
    let Some(addresses) = parameters.child(0) else {
        return Vec::new();
    };
    (0..addresses.count().min(MAX_FILES))
        .filter_map(|index| addresses.child(index)?.as_string())
        .filter_map(|address| uri::to_path(address.as_bytes()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_on_this_computer_are_taken_from_a_call() {
        let named = |text: &str| paths(&Variant::parsed(text).expect("a variant"));
        assert_eq!(
            named("(['file:///a%20b', 'sftp://far/x', '/plain', 'file:///c'], 'token')"),
            [PathBuf::from("/a b"), PathBuf::from("/c")]
        );
        assert!(named("(@as [], '')").is_empty());
        assert!(named("('file:///a', '')").is_empty(), "not a list");
    }
}
