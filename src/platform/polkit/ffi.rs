//! Native ABI used only by the authentication owner thread. See docs/authentication-backend.md.
use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};

pub(super) type Ptr = *mut c_void;
pub(super) type Ready = Option<unsafe extern "C" fn(Ptr, Ptr, Ptr)>;
pub(super) type Callback = Option<unsafe extern "C" fn()>;
unsafe extern "C" {
    pub fn getuid() -> u32;
    pub fn _exit(status: c_int) -> !;
}

#[repr(C)]
pub(super) struct Error {
    domain: u32,
    code: c_int,
    message: *mut c_char,
}

#[repr(C)]
pub(super) struct TypeQuery {
    pub type_id: usize,
    pub name: *const c_char,
    pub class_size: c_uint,
    pub instance_size: c_uint,
}
#[repr(C)]
pub(super) struct List {
    pub data: Ptr,
    pub next: *mut List,
    pub prev: *mut List,
}

pub(super) type Initiate = unsafe extern "C" fn(
    Ptr,
    *const c_char,
    *const c_char,
    *const c_char,
    Ptr,
    *const c_char,
    *mut List,
    Ptr,
    Ready,
    Ptr,
);
#[repr(C)]
pub(super) struct Vfuncs {
    pub initiate: Option<Initiate>,
    pub finish: Option<unsafe extern "C" fn(Ptr, Ptr, *mut Ptr) -> c_int>,
}

#[link(name = "polkit-agent-1")]
unsafe extern "C" {
    pub fn polkit_agent_listener_get_type() -> usize;
    pub fn polkit_agent_listener_register(
        listener: Ptr,
        flags: c_int,
        subject: Ptr,
        path: *const c_char,
        cancellable: Ptr,
        error: *mut Ptr,
    ) -> Ptr;
    pub fn polkit_agent_listener_unregister(handle: Ptr);
    pub fn polkit_agent_session_new(identity: Ptr, cookie: *const c_char) -> Ptr;
    pub fn polkit_agent_session_initiate(session: Ptr);
    pub fn polkit_agent_session_response(session: Ptr, response: *const c_char);
    pub fn polkit_agent_session_cancel(session: Ptr);
}
#[link(name = "polkit-gobject-1")]
unsafe extern "C" {
    pub fn polkit_unix_session_new_for_process_sync(
        pid: c_int,
        cancellable: Ptr,
        error: *mut Ptr,
    ) -> Ptr;
    pub fn polkit_unix_user_get_type() -> usize;
    pub fn polkit_unix_user_get_uid(identity: Ptr) -> c_int;
    pub fn polkit_details_get_keys(details: Ptr) -> *mut *mut c_char;
    pub fn polkit_details_lookup(details: Ptr, key: *const c_char) -> *const c_char;
    pub fn polkit_authority_get_sync(cancellable: Ptr, error: *mut Ptr) -> Ptr;
    pub fn polkit_authority_get_owner(authority: Ptr) -> *mut c_char;
    pub fn polkit_authority_enumerate_actions(
        authority: Ptr,
        cancellable: Ptr,
        callback: Ready,
        data: Ptr,
    );
    pub fn polkit_authority_enumerate_actions_finish(
        authority: Ptr,
        result: Ptr,
        error: *mut Ptr,
    ) -> *mut List;
    pub fn polkit_action_description_get_action_id(description: Ptr) -> *const c_char;
    pub fn polkit_action_description_get_description(description: Ptr) -> *const c_char;
    pub fn polkit_action_description_get_vendor_name(description: Ptr) -> *const c_char;
    pub fn polkit_error_quark() -> c_uint;
}
#[link(name = "gobject-2.0")]
unsafe extern "C" {
    pub fn g_object_get_type() -> usize;
    pub fn g_type_query(type_id: usize, query: *mut TypeQuery);
    pub fn g_type_register_static_simple(
        parent: usize,
        name: *const c_char,
        class_size: c_uint,
        class_init: Option<unsafe extern "C" fn(Ptr, Ptr)>,
        instance_size: c_uint,
        instance_init: Option<unsafe extern "C" fn(Ptr, Ptr)>,
        flags: c_uint,
    ) -> usize;
    pub fn g_type_check_instance_is_a(instance: Ptr, type_id: usize) -> c_int;
    pub fn g_object_new(type_id: usize, first_property: *const c_char, ...) -> Ptr;
    pub fn g_object_ref(object: Ptr) -> Ptr;
    pub fn g_object_unref(object: Ptr);
    pub fn g_object_set_data(object: Ptr, key: *const c_char, data: Ptr);
    pub fn g_object_get_data(object: Ptr, key: *const c_char) -> Ptr;
    #[link_name = "g_signal_connect_data"]
    fn connect_raw(
        object: Ptr,
        signal: *const c_char,
        callback: Ptr,
        data: Ptr,
        destroy: Ptr,
        flags: c_int,
    ) -> c_ulong;
    pub fn g_signal_handler_disconnect(object: Ptr, id: c_ulong);
}
#[link(name = "gio-2.0")]
unsafe extern "C" {
    pub fn g_task_new(source: Ptr, cancellable: Ptr, callback: Ready, data: Ptr) -> Ptr;
    pub fn g_task_return_boolean(task: Ptr, result: c_int);
    pub fn g_task_return_error(task: Ptr, error: Ptr);
    pub fn g_task_propagate_boolean(task: Ptr, error: *mut Ptr) -> c_int;
    pub fn g_task_is_valid(task: Ptr, source: Ptr) -> c_int;
    pub fn g_cancellable_is_cancelled(cancellable: Ptr) -> c_int;
    pub fn g_cancellable_new() -> Ptr;
    pub fn g_cancellable_cancel(cancellable: Ptr);
    pub fn g_bus_get(kind: c_int, cancellable: Ptr, callback: Ready, data: Ptr);
    pub fn g_bus_get_finish(result: Ptr, error: *mut Ptr) -> Ptr;
    pub fn g_dbus_connection_call(
        connection: Ptr,
        name: *const c_char,
        path: *const c_char,
        interface: *const c_char,
        method: *const c_char,
        parameters: Ptr,
        reply_type: *const c_void,
        flags: c_int,
        timeout_ms: c_int,
        cancellable: Ptr,
        callback: Ready,
        data: Ptr,
    );
    pub fn g_dbus_connection_call_finish(connection: Ptr, result: Ptr, error: *mut Ptr) -> Ptr;
}
#[link(name = "glib-2.0")]
unsafe extern "C" {
    pub fn g_error_new_literal(domain: c_uint, code: c_int, message: *const c_char) -> Ptr;
    pub fn g_error_free(error: *mut Error);
    pub fn g_free(memory: Ptr);
    pub fn g_strfreev(strings: *mut *mut c_char);
    pub fn g_unix_fd_source_new(fd: c_int, condition: c_uint) -> Ptr;
    pub fn g_source_set_callback(
        source: Ptr,
        callback: Option<unsafe extern "C" fn(Ptr) -> c_int>,
        data: Ptr,
        destroy: Option<unsafe extern "C" fn(Ptr)>,
    );
    pub fn g_source_attach(source: Ptr, context: Ptr) -> c_uint;
    pub fn g_source_destroy(source: Ptr);
    pub fn g_source_unref(source: Ptr);
    pub fn g_main_context_iteration(context: Ptr, may_block: c_int) -> c_int;
    pub fn g_timeout_source_new(milliseconds: u32) -> Ptr;
    pub fn g_variant_new(format: *const c_char, ...) -> Ptr;
    pub fn g_list_free_full(list: *mut List, free: Option<unsafe extern "C" fn(Ptr)>);
}

/// # Safety
/// Callback and data must match the named signal and outlive the connected object.
pub(super) unsafe fn g_signal_connect_data(
    object: Ptr,
    signal: *const c_char,
    callback: Callback,
    data: Ptr,
    destroy: Option<unsafe extern "C" fn(Ptr, Ptr)>,
    flags: c_uint,
) -> c_ulong {
    // SAFETY: preserve the repository's erased-pointer declaration of this shared Linux ABI;
    // retain typed callbacks at this module's call sites to make each signal conversion explicit.
    unsafe {
        connect_raw(
            object,
            signal,
            callback.map_or(std::ptr::null_mut(), |f| f as Ptr),
            data,
            destroy.map_or(std::ptr::null_mut(), |f| f as Ptr),
            flags as c_int,
        )
    }
}
