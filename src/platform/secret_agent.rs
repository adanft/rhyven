//! The object NetworkManager calls when a network needs a password.
//!
//! The same shape as the Bluetooth agent, for the same reason: NetworkManager invokes
//! `GetSecrets` and then waits while a person types. So the callback decodes the request, hands it
//! on, and keeps the invocation until an answer arrives.
//!
//! Two secrets are answered, and both because a single field carries them: a network's pre-shared
//! key, and an enterprise network's password when the profile already holds everything else.
//!
//! Nothing beyond that. An enterprise network being set up for the first time needs an identity, a
//! method and often a certificate — a form rather than a field, and one this shell has no business
//! guessing at. Those are refused so NetworkManager falls back to whatever else is registered
//! rather than being answered badly.

use super::gvariant::Variant;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::ptr;
use std::rc::Rc;

/// Only the two methods that can be answered are declared. NetworkManager tolerates an agent that
/// does not implement the rest — it stores secrets itself when nobody claims them — and declaring
/// `SaveSecrets` without somewhere to save to would be claiming that.
const AGENT_XML: &CStr = c"<node><interface name='org.freedesktop.NetworkManager.SecretAgent'>\
<method name='GetSecrets'>\
<arg type='a{sa{sv}}' direction='in'/><arg type='o' direction='in'/><arg type='s' direction='in'/>\
<arg type='as' direction='in'/><arg type='u' direction='in'/>\
<arg type='a{sa{sv}}' direction='out'/></method>\
<method name='CancelGetSecrets'><arg type='o' direction='in'/><arg type='s' direction='in'/></method>\
</interface></node>";

const AGENT_INTERFACE: &CStr = c"org.freedesktop.NetworkManager.SecretAgent";
/// NetworkManager only looks for an agent at this exact path. It is not a choice.
const AGENT_PATH: &CStr = c"/org/freedesktop/NetworkManager/SecretAgent";
/// What NetworkManager files this agent's registration under. Reverse-DNS, like every other one.
const IDENTIFIER: &str = "org.rhyven.SecretAgent";

/// The settings whose secrets this agent can answer, and the one key inside each that a single
/// field carries.
const WIRELESS_SECURITY: &str = "802-11-wireless-security";
const PSK: &str = "psk";
/// An enterprise network. Only its password, and only when the profile already holds the identity
/// and the method — see the note at the top.
const ENTERPRISE: &str = "802-1x";
const PASSWORD: &str = "password";

/// `NM_SECRET_AGENT_GET_SECRETS_FLAG_ALLOW_INTERACTION`. Without it NetworkManager is asking what
/// this agent already knows, and this agent stores nothing — so the answer is that it has none.
const ALLOW_INTERACTION: u32 = 0x1;

/// The error NetworkManager understands as "this agent cannot answer that".
const ERROR_NO_SECRETS: &CStr = c"org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
/// And as "the user said no".
const ERROR_USER_CANCELED: &CStr = c"org.freedesktop.NetworkManager.SecretAgent.UserCanceled";

/// One request at a time is all a person can answer. More would be invocations NetworkManager has
/// already given up on.
const MAX_PENDING: usize = 4;

/// Byte-identical to the ones the other two exported objects declare, so every `extern`
/// declaration of `g_dbus_connection_register_object` describes the same C function the same way.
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
    fn g_dbus_method_invocation_return_value(invocation: *mut c_void, parameters: *mut c_void);
    fn g_dbus_method_invocation_return_dbus_error(
        invocation: *mut c_void,
        error_name: *const c_char,
        message: *const c_char,
    );
    fn g_variant_new_string(value: *const c_char) -> *mut c_void;
    fn g_variant_new_variant(value: *mut c_void) -> *mut c_void;
    fn g_variant_new_dict_entry(key: *mut c_void, value: *mut c_void) -> *mut c_void;
    fn g_variant_new_array(
        element_type: *const c_void,
        children: *const *mut c_void,
        n_children: usize,
    ) -> *mut c_void;
    // Declared exactly as the notification adapter declares it, so the two `extern` blocks
    // describe the same C function the same way.
    fn g_variant_new_tuple(children: *mut *mut c_void, n_children: usize) -> *mut c_void;
    fn g_clear_error(error: *mut *mut c_void);
    fn g_object_ref(object: *mut c_void) -> *mut c_void;
    fn g_object_unref(object: *mut c_void);
}

static VTABLE: GDbusInterfaceVTable = GDbusInterfaceVTable {
    method_call: Some(on_method_call),
    get_property: None,
    set_property: 0,
    padding: [0; 8],
};

/// A network NetworkManager wants a password for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SecretRequest {
    /// The connection profile's own name, which for a wireless network is its SSID. This is what
    /// the prompt shows: an object path would tell the user nothing about which network it is.
    pub name: String,
    /// The connection's object path, which is how a later cancellation names the same request.
    pub path: String,
    /// The setting being asked about, kept so the reply is filed under what was asked rather than
    /// under what this module assumed.
    pub setting: String,
    /// The key inside that setting the answer belongs under. Carried rather than derived at reply
    /// time, so the decision about what this agent is willing to answer is made in exactly one
    /// place — the one that also decided to accept the request at all.
    pub key: String,
}

/// A request, with the reply channel NetworkManager is still waiting on.
pub(crate) struct PendingSecret {
    pub request: SecretRequest,
    invocation: *mut c_void,
}

impl PendingSecret {
    /// Sends the password back, filed under the setting that was asked for.
    ///
    /// Consumes the request: an invocation may be answered once, and a second reply on the same
    /// one aborts the process from inside GLib rather than returning an error.
    pub(crate) fn answer(self, password: &str) {
        let (Ok(setting), Ok(key), Ok(password)) = (
            CString::new(self.request.setting.as_str()),
            CString::new(self.request.key.as_str()),
            CString::new(password),
        ) else {
            // A NUL inside either is not something to strip and send anyway — it would file the
            // secret under a name that is not the one asked about.
            return self.fail(ERROR_NO_SECRETS);
        };
        // SAFETY: the reply is a floating variant, consumed by the invocation.
        unsafe {
            g_dbus_method_invocation_return_value(
                self.invocation,
                secrets(&setting, &key, &password),
            )
        };
    }

    /// Tells NetworkManager the user declined, which is what stops it retrying.
    pub(crate) fn decline(self) {
        self.fail(ERROR_USER_CANCELED);
    }

    /// Tells it nobody is going to answer.
    pub(crate) fn abandon(self) {
        self.fail(ERROR_NO_SECRETS);
    }

    fn fail(self, error: &CStr) {
        // SAFETY: the invocation is live and answered exactly once, here or in `answer`.
        unsafe {
            g_dbus_method_invocation_return_dbus_error(
                self.invocation,
                error.as_ptr(),
                c"".as_ptr(),
            );
        }
    }
}

/// Builds the `(a{sa{sv}})` a `GetSecrets` reply has to be.
///
/// Its own function because the shape is the whole risk here: three levels of nesting, and one of
/// them wrong means every password is refused by NetworkManager with nothing on screen to say why.
/// The test below reads the type back out of it rather than trusting the construction.
///
/// # Safety
/// The returned variant is floating and must be consumed exactly once by its caller.
unsafe fn secrets(setting: &CStr, key: &CStr, password: &CStr) -> *mut c_void {
    // SAFETY: every variant below is floating and consumed by the container it goes into, so
    // nothing here is referenced after it is handed over.
    unsafe {
        let secret = g_variant_new_dict_entry(
            g_variant_new_string(key.as_ptr()),
            g_variant_new_variant(g_variant_new_string(password.as_ptr())),
        );
        // A null element type is allowed only because there is at least one child to take the
        // type from, which there always is here.
        let inner = g_variant_new_array(ptr::null(), &secret, 1);
        let entry = g_variant_new_dict_entry(g_variant_new_string(setting.as_ptr()), inner);
        let mut outer = g_variant_new_array(ptr::null(), &entry, 1);
        g_variant_new_tuple(&mut outer, 1)
    }
}

/// What the callback puts in the mailbox.
pub(crate) enum SecretEvent {
    /// A password is wanted, and something is waiting for it.
    Ask(PendingSecret),
    /// NetworkManager withdrew the request for this connection and setting.
    Cancel { path: String, setting: String },
}

type Mailbox = Rc<RefCell<VecDeque<SecretEvent>>>;

/// The exported agent object.
pub(crate) struct SecretAgent {
    /// This agent's own reference to the connection, not a pointer borrowed from the bus it was
    /// exported on. Unregistering needs the connection, and nothing orders this object's release
    /// before the bus's: an owner holding both drops its fields in declaration order, and a
    /// borrowed pointer would be unregistered against a freed connection.
    connection: *mut c_void,
    node: *mut c_void,
    registration: c_uint,
    mailbox: Mailbox,
}

impl SecretAgent {
    /// Exports the agent and registers it with NetworkManager.
    pub(crate) fn register(bus: &super::system_bus::SystemBus) -> Option<Self> {
        let agent = Self::export(bus)?;
        agent.tell_network_manager("Register", bus).then_some(agent)
    }

    /// Exports the object, without telling NetworkManager it is there.
    ///
    /// Split from [`Self::register`] so the connection's ownership can be exercised on its own:
    /// exporting is what takes the reference, and registering is a call to a daemon a machine may
    /// not be running.
    fn export(bus: &super::system_bus::SystemBus) -> Option<Self> {
        let connection = bus.connection();
        let mut error: *mut c_void = ptr::null_mut();
        // SAFETY: the XML is static and NUL-terminated; GLib returns an owned node on success.
        let node = unsafe { g_dbus_node_info_new_for_xml(AGENT_XML.as_ptr(), &mut error) };
        if node.is_null() {
            // SAFETY: `error` was initialized to null and may now hold a GLib-allocated GError.
            unsafe { g_clear_error(&mut error) };
            return None;
        }
        // SAFETY: the node is live and the interface name is the one it declares.
        let interface =
            unsafe { g_dbus_node_info_lookup_interface(node, AGENT_INTERFACE.as_ptr()) };
        if interface.is_null() {
            // SAFETY: the node was created above and is released exactly once.
            unsafe { g_dbus_node_info_unref(node) };
            return None;
        }
        let mailbox: Mailbox = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_PENDING)));
        let user_data = Rc::into_raw(mailbox.clone()).cast_mut().cast();
        // SAFETY: the mailbox is handed over with the free function that releases it when
        // unregistered or when registration itself fails (GIO invokes `user_data_free_func`
        // before returning 0), and the vtable is static.
        let registration = unsafe {
            g_dbus_connection_register_object(
                connection,
                AGENT_PATH.as_ptr(),
                interface,
                &VTABLE,
                user_data,
                Some(drop_mailbox),
                &mut error,
            )
        };
        if registration == 0 {
            // SAFETY: GIO already invoked `drop_mailbox(user_data)` before returning 0; calling it
            // again here would drop `mailbox` while the local `Rc` is still live on the stack.
            unsafe {
                g_clear_error(&mut error);
                g_dbus_node_info_unref(node);
            }
            return None;
        }
        Some(Self {
            // Taken here rather than borrowed from the bus, and released by `Drop` after the
            // object is unregistered.
            // SAFETY: the bus is alive for this call, so its connection is a live GObject.
            connection: unsafe { g_object_ref(connection) },
            node,
            registration,
            mailbox,
        })
    }

    /// Calls one `AgentManager` method.
    fn tell_network_manager(&self, method: &str, bus: &super::system_bus::SystemBus) -> bool {
        let parameters = if method == "Register" {
            super::system_bus::SystemBus::string_argument(IDENTIFIER)
        } else {
            ptr::null_mut()
        };
        bus.call(
            super::system_bus::Call {
                service: "org.freedesktop.NetworkManager",
                path: "/org/freedesktop/NetworkManager/AgentManager",
                interface: "org.freedesktop.NetworkManager.AgentManager",
                method,
            },
            parameters,
        )
    }

    /// Takes everything collected since the last drain.
    pub(crate) fn drain(&self) -> Vec<SecretEvent> {
        self.mailbox.borrow_mut().drain(..).collect()
    }
}

impl Drop for SecretAgent {
    fn drop(&mut self) {
        // Unregistering the object is what matters. NetworkManager drops an agent whose connection
        // goes away on its own, and the connection is held open here by this agent's own
        // reference — the bus it was exported on may already be gone.
        // SAFETY: all three handles were produced by the calls in `export`, and the reference is
        // released last so the unregister still has a live connection.
        unsafe {
            g_dbus_connection_unregister_object(self.connection, self.registration);
            g_dbus_node_info_unref(self.node);
            g_object_unref(self.connection);
        }
    }
}

/// Releases the mailbox handed to GDBus.
///
/// # Safety
/// `data` must be the pointer produced by `Rc::into_raw` in `register`, released exactly once.
unsafe extern "C" fn drop_mailbox(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    // SAFETY: the pointer came from `Rc::into_raw` on this exact type.
    drop(unsafe { Rc::from_raw(data.cast::<RefCell<VecDeque<SecretEvent>>>()) });
}

/// Decodes an incoming call and queues it, without answering.
///
/// # Safety
/// Called by GDBus with a live invocation and the mailbox this object was registered with.
unsafe extern "C" fn on_method_call(
    connection: *mut c_void,
    sender: *const c_char,
    _path: *const c_char,
    _interface: *const c_char,
    method: *const c_char,
    parameters: *mut c_void,
    invocation: *mut c_void,
    user_data: *mut c_void,
) {
    if user_data.is_null() {
        return;
    }
    // Defense in depth beyond the system-bus XML policy: only NetworkManager itself may ask this
    // agent for Wi-Fi secrets or cancel an active prompt.
    // SAFETY: `connection` and `sender` are supplied live by GDBus for this invocation.
    if !unsafe {
        super::system_bus::SystemBus::sender_owns_service(
            connection,
            sender,
            c"org.freedesktop.NetworkManager",
        )
    } {
        refuse(invocation, ERROR_NO_SECRETS);
        return;
    }
    // SAFETY: the mailbox outlives this call; it is released by `drop_mailbox`.
    let mailbox = unsafe { &*user_data.cast::<RefCell<VecDeque<SecretEvent>>>() };
    // SAFETY: GDBus passes a NUL-terminated method name.
    let method = unsafe { CStr::from_ptr(method) }
        .to_string_lossy()
        .to_string();

    match method.as_str() {
        "GetSecrets" => {
            // SAFETY: the parameters match the declared signature, checked by GDBus before this.
            match unsafe { decode_get_secrets(parameters) } {
                Some(request) if mailbox.borrow().len() < MAX_PENDING => {
                    mailbox
                        .borrow_mut()
                        .push_back(SecretEvent::Ask(PendingSecret {
                            request,
                            invocation,
                        }));
                }
                // Either the request is one this agent cannot answer, or nothing is draining the
                // ones already asked. Both mean NetworkManager should look elsewhere now rather
                // than wait for an answer that is not coming.
                _ => refuse(invocation, ERROR_NO_SECRETS),
            }
        }
        "CancelGetSecrets" => {
            // SAFETY: as above.
            if let Some((path, setting)) = unsafe { decode_cancel(parameters) } {
                mailbox
                    .borrow_mut()
                    .push_back(SecretEvent::Cancel { path, setting });
            }
            // Answered immediately: there is nothing to decide, and NetworkManager is waiting on
            // the acknowledgement rather than on a value.
            // SAFETY: a null parameter is how GDBus spells an empty reply tuple.
            unsafe { g_dbus_method_invocation_return_value(invocation, ptr::null_mut()) };
        }
        _ => refuse(invocation, ERROR_NO_SECRETS),
    }
}

fn refuse(invocation: *mut c_void, error: &CStr) {
    // SAFETY: the invocation is live and answered exactly once.
    unsafe {
        g_dbus_method_invocation_return_dbus_error(invocation, error.as_ptr(), c"".as_ptr());
    }
}

/// Reads a `GetSecrets` call, or `None` when it is one this agent must not answer.
///
/// # Safety
/// `parameters` must be the tuple GDBus validated against the declared signature.
unsafe fn decode_get_secrets(parameters: *mut c_void) -> Option<SecretRequest> {
    // SAFETY: GDBus holds the arguments for the duration of the call, so a reference taken here
    // is live, and it is released when this borrow goes out of scope.
    let parameters = unsafe { Variant::borrowed(parameters) }?;
    let setting = parameters.child(2)?.as_string()?;
    let key = answerable(&setting, &string_array(&parameters, 3))?;
    let flags = parameters.child(4)?.as_u32()?;
    // Without interaction NetworkManager is asking what this agent has stored, and it stores
    // nothing. Prompting anyway would put a dialog on screen for a question nobody asked.
    if flags & ALLOW_INTERACTION == 0 {
        return None;
    }
    Some(SecretRequest {
        name: connection_id(&parameters).unwrap_or_else(|| "this network".to_owned()),
        path: parameters.child(1)?.as_string()?,
        setting,
        key,
    })
}

/// Which key this agent will answer for a setting, or `None` when it will not answer at all.
///
/// The hints are what NetworkManager is actually missing. An enterprise network that only wants a
/// password is one whose profile already holds its identity and its method, and that is a field.
/// One that wants an identity, a certificate or a PIN alongside it is a form, and answering part
/// of a form is worse than declining the whole thing: NetworkManager would take the password,
/// fail, and never reach an agent that could have supplied the rest.
fn answerable(setting: &str, hints: &[String]) -> Option<String> {
    match setting {
        WIRELESS_SECURITY => Some(PSK.to_owned()),
        // No hints at all means "whatever this setting needs", which for an enterprise network is
        // more than one field.
        ENTERPRISE if hints.iter().all(|hint| hint == PASSWORD) && !hints.is_empty() => {
            Some(PASSWORD.to_owned())
        }
        _ => None,
    }
}

/// Every entry of a string-array argument, or nothing when that argument is not one.
fn string_array(parameters: &Variant, index: usize) -> Vec<String> {
    let Some(array) = parameters.child(index) else {
        return Vec::new();
    };
    (0..array.count())
        .filter_map(|position| array.child(position)?.as_string())
        .collect()
}

/// Reads a `CancelGetSecrets` call.
///
/// # Safety
/// As above.
unsafe fn decode_cancel(parameters: *mut c_void) -> Option<(String, String)> {
    // SAFETY: as above — the arguments outlive this call and the borrow releases what it took.
    let parameters = unsafe { Variant::borrowed(parameters) }?;
    Some((
        parameters.child(0)?.as_string()?,
        parameters.child(1)?.as_string()?,
    ))
}

/// The profile's own name, dug out of the nested `a{sa{sv}}` settings map at argument zero.
fn connection_id(parameters: &Variant) -> Option<String> {
    parameters
        .child(0)?
        .lookup("connection")?
        .lookup("id")?
        .as_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn g_variant_ref_sink(value: *mut c_void) -> *mut c_void;
        fn g_object_add_weak_pointer(object: *mut c_void, location: *mut *mut c_void);
        fn g_object_remove_weak_pointer(object: *mut c_void, location: *mut *mut c_void);
    }

    const ORDERING_CHILD: &str = "RHYVEN_TEST_SECRET_AGENT_ORDERING_CHILD";

    #[test]
    #[ignore = "live session: exports on the system bus in a child; cargo test -- --ignored"]
    fn the_agent_outlives_the_bus_it_was_exported_on() {
        // Struct fields drop in declaration order, and the panel declares its bus above this
        // agent — so the bus goes first and the unregister below used to run against a freed
        // connection. The order is written out rather than left to a field list, which a later
        // reorder would silently change.
        if std::env::var_os(ORDERING_CHILD).is_some() {
            let Some(bus) = super::super::system_bus::SystemBus::connect() else {
                return;
            };
            let connection = bus.connection();
            let Some(agent) = SecretAgent::export(&bus) else {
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
            // And the unregister still has a connection to name. A freed one is what crashed the
            // shell on teardown, which the child's fatal criticals turn into a failure here.
            drop(agent);
            return;
        }

        // In its own process: the system bus is a shared singleton, so a test running beside this
        // one would hold the connection open whatever this agent does.
        let output =
            std::process::Command::new(std::env::current_exe().expect("the test binary's path"))
                .arg("--exact")
                .arg("platform::secret_agent::tests::the_agent_outlives_the_bus_it_was_exported_on")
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

    #[test]
    fn a_reply_has_the_exact_shape_network_manager_declared() {
        // Three levels of nesting, and one of them wrong means every password is refused with
        // nothing on screen to say why. Read back out of the built variant, not asserted about
        // the code that builds it.
        // SAFETY: sinking the floating reply is what makes this reference owned, and the
        // wrapper releases exactly that one.
        let reply = unsafe {
            Variant::own(g_variant_ref_sink(secrets(
                c"802-11-wireless-security",
                c"psk",
                c"hunter2",
            )))
        }
        .expect("the reply is built");

        assert!(reply.is("(a{sa{sv}})"), "the shape NetworkManager declared");
    }

    /// The name on the prompt, read out of the settings map NetworkManager actually sends.
    ///
    /// Two levels down and boxed at the bottom: the map is `a{sa{sv}}`, so `connection` holds a
    /// plain `a{sv}` and `id` inside it holds a `v` that has to be unboxed before it is text.
    #[test]
    fn the_prompt_is_named_after_the_profile_being_asked_about() {
        let settings = Variant::parsed(
            "({'connection': {'id': <'Cafe WiFi'>, 'type': <'802-11-wireless'>}},)",
        )
        .expect("GLib parses this literal");
        assert_eq!(connection_id(&settings).as_deref(), Some("Cafe WiFi"));
    }

    /// A profile with no name is answered with the generic wording rather than nothing at all.
    #[test]
    fn a_profile_without_a_name_falls_back_instead_of_failing() {
        let settings = Variant::parsed("({'connection': {'type': <'802-11-wireless'>}},)")
            .expect("GLib parses this literal");
        assert_eq!(connection_id(&settings), None);

        let empty = Variant::parsed("(@a{sa{sv}} {},)").expect("GLib parses this literal");
        assert_eq!(connection_id(&empty), None);
    }

    #[test]
    fn the_agent_lives_where_network_manager_looks_for_it() {
        // Not a choice: NetworkManager only inspects this one path, so a different one is an
        // agent that registers successfully and is never called.
        assert_eq!(
            AGENT_PATH.to_str(),
            Ok("/org/freedesktop/NetworkManager/SecretAgent")
        );
    }

    #[test]
    fn the_declared_interface_is_the_one_in_the_exported_xml() {
        // A mismatch makes the lookup in `register` fail, which reads as "no agent" rather than
        // as the typo it is.
        let xml = AGENT_XML.to_str().expect("the XML is valid UTF-8");
        let interface = AGENT_INTERFACE.to_str().expect("valid UTF-8");

        assert!(xml.contains(&format!("name='{interface}'")));
    }

    #[test]
    fn only_a_request_that_allows_interaction_can_become_a_prompt() {
        // The flag is what separates "ask the user" from "tell me what you already have". This
        // agent stores nothing, so the second one has no answer but the empty one.
        let can_ask = |flags: u32| flags & ALLOW_INTERACTION != 0;

        assert!(can_ask(0x1));
        // USER_REQUESTED alongside it.
        assert!(can_ask(0x5));
        assert!(!can_ask(0x0));
        // REQUEST_NEW without interaction: a retry that still may not prompt.
        assert!(!can_ask(0x2));
    }

    fn hints(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_pre_shared_key_is_answered_whatever_is_hinted() {
        // There is one secret in that setting, so the hints add nothing to decide with.
        assert_eq!(
            answerable(WIRELESS_SECURITY, &hints(&[])).as_deref(),
            Some(PSK)
        );
        assert_eq!(
            answerable(WIRELESS_SECURITY, &hints(&["psk"])).as_deref(),
            Some(PSK)
        );
    }

    #[test]
    fn an_enterprise_network_is_answered_only_when_a_password_is_all_it_wants() {
        // That is a profile which already holds its identity and its method, and a password is a
        // field. Anything more is a form.
        assert_eq!(
            answerable(ENTERPRISE, &hints(&["password"])).as_deref(),
            Some(PASSWORD)
        );
        assert!(answerable(ENTERPRISE, &hints(&["identity", "password"])).is_none());
        assert!(answerable(ENTERPRISE, &hints(&["private-key-password"])).is_none());
        assert!(answerable(ENTERPRISE, &hints(&["pin"])).is_none());
    }

    #[test]
    fn an_enterprise_request_with_no_hints_is_refused() {
        // No hints means "whatever this setting needs", which here is more than one field.
        // Answering part of a form is worse than declining it: NetworkManager would take the
        // password, fail, and never reach an agent that could have supplied the rest.
        assert!(answerable(ENTERPRISE, &hints(&[])).is_none());
    }

    #[test]
    fn a_setting_this_agent_knows_nothing_about_is_refused() {
        assert!(answerable("vpn", &hints(&["password"])).is_none());
        assert!(answerable("gsm", &hints(&[])).is_none());
    }

    #[test]
    fn the_pending_budget_is_what_one_person_can_answer() {
        assert_eq!(MAX_PENDING, 4);
    }

    #[test]
    fn a_duplicate_export_fails_cleanly_without_double_freeing_the_mailbox() {
        let output =
            std::process::Command::new(std::env::current_exe().expect("the test binary's path"))
                .args([
                    "--exact",
                    "platform::secret_agent::tests::duplicate_export_fixture",
                ])
                .env("RHYVEN_SECRET_DUPLICATE_EXPORT_FIXTURE", "1")
                .env("G_DEBUG", "fatal-criticals")
                .output()
                .expect("duplicate export fixture runs");
        assert!(
            output.status.success(),
            "duplicate export fixture failed ({})\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn duplicate_export_fixture() {
        if std::env::var_os("RHYVEN_SECRET_DUPLICATE_EXPORT_FIXTURE").is_none() {
            return;
        }
        let Some(bus) = super::super::system_bus::SystemBus::connect_session_private()
            .or_else(super::super::system_bus::SystemBus::connect)
        else {
            return;
        };
        let first = SecretAgent::export(&bus).expect("first export succeeds");
        assert!(
            SecretAgent::export(&bus).is_none(),
            "second export on the same object path must fail cleanly"
        );
        drop(first);
    }
}
