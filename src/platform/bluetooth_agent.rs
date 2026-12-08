//! The object BlueZ calls when a device wants to pair.
//!
//! Every other D-Bus surface in this shell asks questions. This one answers them: BlueZ invokes
//! `org.bluez.Agent1` and then *waits*, sometimes for as long as it takes a person to compare six
//! digits against a phone screen. So the callback here decodes and hands the question on without
//! answering it, keeping the invocation until a decision arrives — the same shape the notification
//! service uses, for the same reason.
//!
//! The agent is registered with the `KeyboardDisplay` capability. That is what a machine with a
//! screen and a keyboard actually is, and BlueZ picks which question to ask from it: declaring
//! anything narrower would make some devices unpairable rather than simply less convenient.
//!
//! Registering it makes BlueZ route every pairing question here, so it is registered only while
//! the control center is open — which is the only time there is somewhere to draw one.

use super::gvariant::Variant;
use crate::features::pairing::link::{PairingAnswer, PairingPrompt, PairingRequest};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::ptr;
use std::rc::Rc;

/// The interface BlueZ expects, complete. A method left out is a device that cannot pair, since
/// BlueZ chooses among these by what both sides can do rather than by what we prefer.
const AGENT_XML: &CStr = c"<node><interface name='org.bluez.Agent1'>\
<method name='Release'/>\
<method name='RequestPinCode'><arg type='o' direction='in'/><arg type='s' direction='out'/></method>\
<method name='DisplayPinCode'><arg type='o' direction='in'/><arg type='s' direction='in'/></method>\
<method name='RequestPasskey'><arg type='o' direction='in'/><arg type='u' direction='out'/></method>\
<method name='DisplayPasskey'><arg type='o' direction='in'/><arg type='u' direction='in'/><arg type='q' direction='in'/></method>\
<method name='RequestConfirmation'><arg type='o' direction='in'/><arg type='u' direction='in'/></method>\
<method name='RequestAuthorization'><arg type='o' direction='in'/></method>\
<method name='AuthorizeService'><arg type='o' direction='in'/><arg type='s' direction='in'/></method>\
<method name='Cancel'/>\
</interface></node>";

const AGENT_INTERFACE: &CStr = c"org.bluez.Agent1";
const AGENT_PATH: &CStr = c"/org/rhyven/BluetoothAgent";
/// A screen and a keyboard, which is what this machine has. BlueZ reads it to decide which
/// question to ask.
const CAPABILITY: &str = "KeyboardDisplay";

/// The error BlueZ understands as "the user said no".
const ERROR_REJECTED: &CStr = c"org.bluez.Error.Rejected";
/// And as "nobody is going to answer this".
const ERROR_CANCELED: &CStr = c"org.bluez.Error.Canceled";

/// The most questions kept while nothing drains them. Small on purpose: a device asks one thing
/// at a time, and a queue that grew would be holding invocations BlueZ has long since abandoned.
const MAX_PENDING: usize = 8;

/// Byte-identical to the one the notification service declares, and named the same, so the two
/// `extern` declarations of `g_dbus_connection_register_object` agree on the signature rather than
/// each describing the same C function differently.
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
    fn g_variant_new(format: *const c_char, ...) -> *mut c_void;
    fn g_clear_error(error: *mut *mut c_void);
    fn g_object_ref(object: *mut c_void) -> *mut c_void;
    fn g_object_unref(object: *mut c_void);
}

/// A question BlueZ asked, with the reply channel it is still waiting on.
pub(crate) struct PendingCall {
    pub request: PairingRequest,
    /// The invocation to answer. Held rather than replied to, which is the whole point of this
    /// module — nothing here knows what the user will say.
    invocation: *mut c_void,
    /// Whether the reply carries a value, and which. A method declared with an out argument must
    /// be answered with one; answering `RequestPasskey` with an empty tuple is a protocol error,
    /// not a refusal.
    reply: ReplyShape,
}

/// What an accepted answer has to look like on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplyShape {
    /// `Release`, `Cancel`, and every confirm-style method: an empty tuple.
    Empty,
    Passkey,
    Pin,
}

impl PendingCall {
    /// Sends the user's decision back to BlueZ.
    ///
    /// Consumes the call: an invocation may be answered exactly once, and a second reply on the
    /// same one aborts the process from inside GLib rather than returning an error.
    pub(crate) fn answer(self, answer: &PairingAnswer) {
        match (self.reply, answer) {
            (_, PairingAnswer::Reject) => self.fail(ERROR_REJECTED),
            (ReplyShape::Empty, PairingAnswer::Accept) => {
                // SAFETY: a null parameter is how GDBus spells an empty reply tuple.
                unsafe { g_dbus_method_invocation_return_value(self.invocation, ptr::null_mut()) };
            }
            (ReplyShape::Passkey, PairingAnswer::Passkey(passkey)) => {
                let Ok(format) = CString::new("(u)") else {
                    return self.fail(ERROR_CANCELED);
                };
                // SAFETY: the format names exactly the one integer that follows it, and the
                // constructed tuple is consumed by the reply.
                unsafe {
                    let value = g_variant_new(format.as_ptr(), *passkey);
                    g_dbus_method_invocation_return_value(self.invocation, value);
                }
            }
            (ReplyShape::Pin, PairingAnswer::Pin(pin)) => {
                let (Ok(format), Ok(pin)) = (CString::new("(s)"), CString::new(pin.as_str()))
                else {
                    return self.fail(ERROR_CANCELED);
                };
                // SAFETY: as above, for one string.
                unsafe {
                    let value = g_variant_new(format.as_ptr(), pin.as_ptr());
                    g_dbus_method_invocation_return_value(self.invocation, value);
                }
            }
            // An answer of the wrong shape is refused rather than reshaped. Sending an empty
            // reply where a passkey was asked for would leave BlueZ parsing a tuple that is not
            // there, and guessing a value would confirm a pairing nobody agreed to.
            _ => self.fail(ERROR_REJECTED),
        }
    }

    /// Tells BlueZ nobody is going to answer, which is what a withdrawn question needs.
    pub(crate) fn abandon(self) {
        self.fail(ERROR_CANCELED);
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

/// What the callback puts in the mailbox for the runtime to drain.
pub(crate) enum AgentEvent {
    /// A question, waiting on an answer.
    Ask(PendingCall),
    /// BlueZ withdrew whatever was open. Carries no reply channel: `Cancel` is answered
    /// immediately, because there is nothing to decide.
    Cancel,
    /// The agent was unregistered from the other side.
    Released,
}

type Mailbox = Rc<RefCell<VecDeque<AgentEvent>>>;

/// The exported agent object.
pub(crate) struct BluetoothAgent {
    /// This agent's own reference to the connection, not a pointer borrowed from the bus it was
    /// exported on. Unregistering needs the connection, and nothing orders this object's release
    /// before the bus's: an owner holding both drops its fields in declaration order, and a
    /// borrowed pointer would be unregistered against a freed connection.
    connection: *mut c_void,
    node: *mut c_void,
    registration: c_uint,
    mailbox: Mailbox,
}

impl BluetoothAgent {
    /// Exports the agent and registers it with BlueZ.
    ///
    /// Registration and the default-agent request are separate asks, and only the first is
    /// required: another agent may already hold the default, and losing that race still leaves a
    /// working agent for devices this shell initiates pairing with.
    pub(crate) fn register(bus: &super::system_bus::SystemBus) -> Option<(Self, bool)> {
        let agent = Self::export(bus)?;
        if !agent.tell_bluez("RegisterAgent", bus) {
            return None;
        }
        // Best effort, and reported. Another agent already holding the default still leaves this
        // one usable for pairings this shell starts itself — but not for the ones it does not,
        // and those are the ones that arrive unasked from the other device. Losing this used to
        // cost nothing visible and exactly that: a phone showing a code and a desktop showing
        // nothing, with no way to tell that from a shell that never registered at all.
        let default = agent.tell_bluez("RequestDefaultAgent", bus);
        Some((agent, default))
    }

    /// Exports the object, without telling BlueZ it is there.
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
            // SAFETY: the node is owned here and released exactly once.
            unsafe { g_dbus_node_info_unref(node) };
            return None;
        }

        let mailbox: Mailbox = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_PENDING)));
        let vtable = GDbusInterfaceVTable {
            method_call: Some(on_method_call),
            get_property: None,
            set_property: 0,
            padding: [0; 8],
        };
        let user_data = Rc::into_raw(Rc::clone(&mailbox)).cast_mut().cast();
        // SAFETY: the vtable outlives the call because GLib copies it; `user_data` is a leaked
        // `Rc` reclaimed by `drop_mailbox` when the object is unregistered or when registration
        // itself fails (GIO invokes `user_data_free_func` before returning 0).
        let registration = unsafe {
            g_dbus_connection_register_object(
                connection,
                AGENT_PATH.as_ptr(),
                interface,
                &raw const vtable,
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

    /// Calls one `AgentManager1` method that takes this agent's path.
    fn tell_bluez(&self, method: &str, bus: &super::system_bus::SystemBus) -> bool {
        let path = AGENT_PATH.to_str().unwrap_or_default();
        let parameters = if method == "RegisterAgent" {
            super::system_bus::SystemBus::path_and_string_argument(path, CAPABILITY)
        } else {
            super::system_bus::SystemBus::path_argument(path)
        };
        bus.call(
            super::system_bus::Call {
                service: "org.bluez",
                path: "/org/bluez",
                interface: "org.bluez.AgentManager1",
                method,
            },
            parameters,
        )
    }

    /// Takes whatever BlueZ asked since the last drain.
    pub(crate) fn drain(&self) -> Vec<AgentEvent> {
        self.mailbox.borrow_mut().drain(..).collect()
    }
}

impl Drop for BluetoothAgent {
    fn drop(&mut self) {
        // Anything still waiting is told nobody is coming, rather than being left to time out.
        for event in self.mailbox.borrow_mut().drain(..) {
            if let AgentEvent::Ask(call) = event {
                call.abandon();
            }
        }
        // The connection is held open here by this agent's own reference — the bus it was exported
        // on may already be gone.
        // SAFETY: all three handles were produced by the calls in `export`, and the reference is
        // released last so the unregister still has a live connection.
        unsafe {
            g_dbus_connection_unregister_object(self.connection, self.registration);
            g_dbus_node_info_unref(self.node);
            g_object_unref(self.connection);
        }
    }
}

/// Reclaims the mailbox reference handed to GLib.
unsafe extern "C" fn drop_mailbox(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` came from `Rc::into_raw` on this exact type and is reclaimed once.
    drop(unsafe { Rc::from_raw(data.cast::<RefCell<VecDeque<AgentEvent>>>()) });
}

/// Decodes one call and queues it. Decides nothing.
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
    // SAFETY: `data` is the mailbox this object was registered with, alive for the object's life.
    let Some(mailbox) = (unsafe { data.cast::<RefCell<VecDeque<AgentEvent>>>().as_ref() }) else {
        return;
    };
    // Defense in depth beyond the system-bus XML policy: only accept BlueZ pairing calls from the
    // actual owner of `org.bluez`.
    // SAFETY: `connection` and `sender` are supplied live by GDBus for this invocation.
    if !unsafe {
        super::system_bus::SystemBus::sender_owns_service(connection, sender, c"org.bluez")
    } {
        // SAFETY: the invocation is live and answered exactly once.
        unsafe {
            g_dbus_method_invocation_return_dbus_error(
                invocation,
                ERROR_REJECTED.as_ptr(),
                c"unexpected sender".as_ptr(),
            );
        }
        return;
    }
    // SAFETY: GLib passes a NUL-terminated method name.
    let method = unsafe { CStr::from_ptr(method) }
        .to_str()
        .unwrap_or_default();

    // `Cancel` and `Release` are answered here: there is nothing to decide, and holding them
    // would leave BlueZ waiting on a question nobody asked.
    if method == "Cancel" || method == "Release" {
        // SAFETY: the invocation is live and answered exactly once.
        unsafe { g_dbus_method_invocation_return_value(invocation, ptr::null_mut()) };
        let event = if method == "Cancel" {
            AgentEvent::Cancel
        } else {
            AgentEvent::Released
        };
        push(mailbox, event, invocation, false);
        return;
    }

    // SAFETY: BlueZ holds the arguments for this call, and the borrow releases the reference it
    // took when it goes out of scope.
    let arguments = unsafe { Variant::borrowed(parameters) };
    let device = arguments
        .as_ref()
        .and_then(|arguments| arguments.child(0))
        .and_then(|device| device.as_string());
    let Some((device, arguments)) = device.zip(arguments.as_ref()) else {
        // SAFETY: as above.
        unsafe {
            g_dbus_method_invocation_return_dbus_error(
                invocation,
                ERROR_CANCELED.as_ptr(),
                c"".as_ptr(),
            );
        }
        return;
    };

    let Some((prompt, reply)) = prompt_for(method, arguments) else {
        // SAFETY: as above.
        unsafe {
            g_dbus_method_invocation_return_dbus_error(
                invocation,
                ERROR_REJECTED.as_ptr(),
                c"".as_ptr(),
            );
        }
        return;
    };

    push(
        mailbox,
        AgentEvent::Ask(PendingCall {
            // Nameless here: this runs on the bus callback and has no connection of its own to
            // ask BlueZ with. Whoever opens the question resolves it, once.
            request: PairingRequest {
                device,
                name: None,
                prompt,
            },
            invocation,
            reply,
        }),
        invocation,
        true,
    );
}

/// Queues an event, refusing rather than growing without bound.
fn push(
    mailbox: &RefCell<VecDeque<AgentEvent>>,
    event: AgentEvent,
    invocation: *mut c_void,
    holds_invocation: bool,
) {
    let Ok(mut queue) = mailbox.try_borrow_mut() else {
        return;
    };
    if queue.len() >= MAX_PENDING {
        if holds_invocation {
            // SAFETY: the invocation is live and answered exactly once, here.
            unsafe {
                g_dbus_method_invocation_return_dbus_error(
                    invocation,
                    ERROR_CANCELED.as_ptr(),
                    c"".as_ptr(),
                );
            }
        }
        return;
    }
    queue.push_back(event);
}

/// What BlueZ is asking, read out of one agent method call.
///
/// Split from the callback because this is the whole decision and none of it needs a bus: which
/// method carries which arguments, and what each one means to the person about to be shown a
/// dialog. The callback around it owns answering the invocation.
///
/// `None` is a method this agent does not implement, which BlueZ is told to take elsewhere.
fn prompt_for(method: &str, arguments: &Variant) -> Option<(PairingPrompt, ReplyShape)> {
    Some(match method {
        "RequestConfirmation" => (
            PairingPrompt::Confirm {
                passkey: arguments.child(1).and_then(|v| v.as_u32()).unwrap_or(0),
            },
            ReplyShape::Empty,
        ),
        "DisplayPasskey" => (
            PairingPrompt::DisplayPasskey {
                passkey: arguments.child(1).and_then(|v| v.as_u32()).unwrap_or(0),
                entered: arguments.child(2).and_then(|v| v.as_u16()).unwrap_or(0),
            },
            ReplyShape::Empty,
        ),
        // A displayed PIN keeps its string. Parsing one into a number drops leading zeros and
        // anything non-decimal — exactly the characters the user has to read off the screen.
        "DisplayPinCode" => (
            PairingPrompt::DisplayPin {
                pin: arguments
                    .child(1)
                    .and_then(|v| v.as_string())
                    .unwrap_or_default(),
            },
            ReplyShape::Empty,
        ),
        "RequestPasskey" => (PairingPrompt::RequestPasskey, ReplyShape::Passkey),
        "RequestPinCode" => (PairingPrompt::RequestPin, ReplyShape::Pin),
        "RequestAuthorization" => (PairingPrompt::Authorize, ReplyShape::Empty),
        "AuthorizeService" => (
            PairingPrompt::AuthorizeService {
                uuid: arguments
                    .child(1)
                    .and_then(|v| v.as_string())
                    .unwrap_or_default(),
            },
            ReplyShape::Empty,
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(signature: &str) -> Variant {
        Variant::parsed(signature).expect("GLib parses this literal")
    }

    /// Which argument each BlueZ method carries, and what it means on screen.
    ///
    /// The indices are the whole risk here: every one of these tuples starts with the device
    /// path, so a passkey read from argument zero would show the user an object path where a
    /// six-digit code belongs, and they would confirm a pairing against a number that matches
    /// nothing on the other device.
    #[test]
    fn each_method_reads_the_argument_it_declares() {
        let confirm = call("(@o '/org/bluez/hci0/dev_AA', @u 123456)");
        assert!(matches!(
            prompt_for("RequestConfirmation", &confirm),
            Some((
                PairingPrompt::Confirm { passkey: 123456 },
                ReplyShape::Empty
            ))
        ));

        let display = call("(@o '/org/bluez/hci0/dev_AA', @u 654321, @q 3)");
        assert!(matches!(
            prompt_for("DisplayPasskey", &display),
            Some((
                PairingPrompt::DisplayPasskey {
                    passkey: 654321,
                    entered: 3
                },
                ReplyShape::Empty
            ))
        ));

        let service = call("(@o '/org/bluez/hci0/dev_AA', '0000110b-0000-1000-8000-00805f9b34fb')");
        let Some((PairingPrompt::AuthorizeService { uuid }, ReplyShape::Empty)) =
            prompt_for("AuthorizeService", &service)
        else {
            panic!("a service authorization carries its uuid");
        };
        assert_eq!(uuid, "0000110b-0000-1000-8000-00805f9b34fb");
    }

    /// A PIN stays a string all the way through, because the characters are what the user reads
    /// off the screen and types into the other device.
    #[test]
    fn a_displayed_pin_keeps_the_zeros_it_was_given() {
        let pin = call("(@o '/org/bluez/hci0/dev_AA', '007021')");
        let Some((PairingPrompt::DisplayPin { pin }, ReplyShape::Empty)) =
            prompt_for("DisplayPinCode", &pin)
        else {
            panic!("a displayed pin carries its text");
        };
        assert_eq!(pin, "007021", "a leading zero is a character, not a value");
    }

    /// The three that ask without carrying anything, and the reply shape each one owes BlueZ.
    #[test]
    fn a_request_with_nothing_to_show_still_names_the_reply_it_owes() {
        let bare = call("(@o '/org/bluez/hci0/dev_AA',)");
        assert!(matches!(
            prompt_for("RequestPasskey", &bare),
            Some((PairingPrompt::RequestPasskey, ReplyShape::Passkey))
        ));
        assert!(matches!(
            prompt_for("RequestPinCode", &bare),
            Some((PairingPrompt::RequestPin, ReplyShape::Pin))
        ));
        assert!(matches!(
            prompt_for("RequestAuthorization", &bare),
            Some((PairingPrompt::Authorize, ReplyShape::Empty))
        ));
    }

    /// A method this agent does not implement is refused rather than answered with a guess, and
    /// a call whose arguments are not the declared shape falls back rather than reading garbage.
    #[test]
    fn an_unknown_method_or_a_missing_argument_is_not_invented() {
        let bare = call("(@o '/org/bluez/hci0/dev_AA',)");
        assert!(prompt_for("RequestSomethingElse", &bare).is_none());
        assert!(prompt_for("", &bare).is_none());

        // The passkey argument is absent, so the prompt shows zero rather than whatever the
        // next read off the end of the tuple would have produced.
        assert!(matches!(
            prompt_for("RequestConfirmation", &bare),
            Some((PairingPrompt::Confirm { passkey: 0 }, _))
        ));
    }

    unsafe extern "C" {
        fn g_object_add_weak_pointer(object: *mut c_void, location: *mut *mut c_void);
        fn g_object_remove_weak_pointer(object: *mut c_void, location: *mut *mut c_void);
    }

    const ORDERING_CHILD: &str = "RHYVEN_TEST_BLUETOOTH_AGENT_ORDERING_CHILD";

    #[test]
    #[ignore = "live session: exports on the system bus in a child; cargo test -- --ignored"]
    fn the_agent_outlives_the_bus_it_was_exported_on() {
        // Struct fields drop in declaration order, and the resident runtime declares its system
        // bus above this agent — so the bus goes first and the unregister below would run against
        // a freed connection. The order is written out rather than left to a field list, which a
        // later reorder would silently change.
        if std::env::var_os(ORDERING_CHILD).is_some() {
            let Some(bus) = super::super::system_bus::SystemBus::connect() else {
                return;
            };
            let connection = bus.connection();
            let Some(agent) = BluetoothAgent::export(&bus) else {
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
            // And the unregister still has a connection to name. A freed one is a crash on
            // teardown, which the child's fatal criticals turn into a failure here.
            drop(agent);
            return;
        }

        // In its own process: the system bus is a shared singleton, so a test running beside this
        // one would hold the connection open whatever this agent does.
        let output = std::process::Command::new(
            std::env::current_exe().expect("the test binary's path"),
        )
        .arg("--exact")
        .arg("platform::bluetooth_agent::tests::the_agent_outlives_the_bus_it_was_exported_on")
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
    fn the_declared_interface_carries_every_method_bluez_can_call() {
        let xml = AGENT_XML.to_str().expect("the interface is text");

        // BlueZ chooses among these by what both sides can do. One left out is a device that
        // cannot pair rather than one that pairs less conveniently.
        for method in [
            "Release",
            "RequestPinCode",
            "DisplayPinCode",
            "RequestPasskey",
            "DisplayPasskey",
            "RequestConfirmation",
            "RequestAuthorization",
            "AuthorizeService",
            "Cancel",
        ] {
            assert!(
                xml.contains(&format!("name='{method}'")),
                "{method} is not declared"
            );
        }
    }

    #[test]
    fn the_methods_that_answer_with_a_value_declare_one() {
        let xml = AGENT_XML.to_str().expect("the interface is text");

        // A method declared with an out argument must be answered with one; an empty reply there
        // is a protocol error rather than a refusal.
        assert!(xml.contains("<method name='RequestPinCode'><arg type='o' direction='in'/><arg type='s' direction='out'/>"));
        assert!(xml.contains("<method name='RequestPasskey'><arg type='o' direction='in'/><arg type='u' direction='out'/>"));
    }

    #[test]
    fn the_capability_is_what_this_machine_actually_is() {
        // A screen and a keyboard. Anything narrower makes some devices unpairable.
        assert_eq!(CAPABILITY, "KeyboardDisplay");
    }

    #[test]
    fn the_agent_path_is_this_shells_own() {
        // Two agents at one path would be one agent, and the other shell's.
        let path = AGENT_PATH.to_str().expect("the path is text");
        assert!(path.starts_with('/'));
        assert!(path.contains("rhyven"));
    }

    #[test]
    fn refusal_and_withdrawal_are_different_words_to_bluez() {
        // "The user said no" and "nobody is coming" mean different things to a device deciding
        // whether to ask again.
        assert_ne!(ERROR_REJECTED, ERROR_CANCELED);
        assert!(
            ERROR_REJECTED
                .to_str()
                .expect("text")
                .starts_with("org.bluez.Error.")
        );
    }

    #[test]
    fn a_duplicate_export_fails_cleanly_without_double_freeing_the_mailbox() {
        let output =
            std::process::Command::new(std::env::current_exe().expect("the test binary's path"))
                .args([
                    "--exact",
                    "platform::bluetooth_agent::tests::duplicate_export_fixture",
                ])
                .env("RHYVEN_BT_DUPLICATE_EXPORT_FIXTURE", "1")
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
        if std::env::var_os("RHYVEN_BT_DUPLICATE_EXPORT_FIXTURE").is_none() {
            return;
        }
        let Some(bus) = super::super::system_bus::SystemBus::connect_session_private()
            .or_else(super::super::system_bus::SystemBus::connect)
        else {
            return;
        };
        let first = BluetoothAgent::export(&bus).expect("first export succeeds");
        assert!(
            BluetoothAgent::export(&bus).is_none(),
            "second export on the same object path must fail cleanly"
        );
        drop(first);
    }
}
