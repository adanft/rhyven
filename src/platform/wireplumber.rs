//! The sound server asked directly, through the session manager that already models it.
//!
//! Everything this shell knows about audio has come through `pactl` — a fork, an exec and a page
//! of text per reading, from a shim that answers for the PulseAudio protocol and drops what
//! natively-connected programs publish. WirePlumber is the session manager PipeWire actually runs
//! under, and it holds all of it already: the nodes, their properties, their levels.
//!
//! It is GObject, which is why it lands here rather than on raw `libpipewire`. Levels live behind
//! `mixer-api`, a module that answers in `GVariant` and spares this shell the SPA pod builder —
//! the one part of the PipeWire interface with no exported symbols at all, and the one that would
//! have needed C of our own. And a WirePlumber core is driven by a `GMainContext`, which is the
//! machinery [`GlibContext`] was already written for.
//!
//! Nothing here is asynchronous to its caller. The connection, the module and the object manager
//! all arrive by callback, and each is waited for by turning the context a bounded step at a time
//! — the same bargain the rest of this shell makes with a reading it cannot draw without.

// Ordinary tests close the audio session path so they cannot change the developer's volume.
// The isolated startup fixture explicitly redirects PipeWire to a private, inert peer.
// What is unused in that build is
// unused because of that decision rather than because it was left behind.
#![cfg_attr(test, allow(dead_code))]

use crate::platform::glib_context::GlibContext;
use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_uint, c_void};
use std::ptr;
use std::sync::Once;
use std::time::{Duration, Instant};

/// `WP_INIT_PIPEWIRE` — start the sound server library.
const WP_INIT_PIPEWIRE: c_int = 1 << 0;
/// `WP_INIT_SPA_TYPES` — the dynamic type registry the loaded components expect to find already
/// standing. Nothing in this file builds a SPA pod itself, because `mixer-api` answers in
/// `GVariant` instead; this is here for the plugin rather than for us.
const WP_INIT_SPA_TYPES: c_int = 1 << 1;

/// What this shell asks `wp_init` for: the library and its type registry, and neither of the two
/// flags that move logs.
///
/// The two left out are `WP_INIT_SET_PW_LOG` and `WP_INIT_SET_GLIB_LOG`. The second is the one
/// that mattered: it installs `wp_log_writer_default` as **GLib's process-wide** writer, so every
/// GLib message this shell produces — from GIO, from the notification server, from anything —
/// would leave through the sound server's logger. Where the log goes belongs to whoever reads it,
/// and this constant used to be `WP_INIT_ALL`, which is every flag there is, under a comment
/// saying it was only the first.
const INIT_FLAGS: c_int = WP_INIT_PIPEWIRE | WP_INIT_SPA_TYPES;

/// `WP_PROXY_FEATURE_BOUND | WP_PIPEWIRE_OBJECT_FEATURE_INFO` — an id and a property list, which
/// is what a row is drawn from. The parameter features beyond these carry formats, profiles and
/// routes that nothing here reads yet, and each is another round trip per object.
const FEATURES_MINIMAL: u32 = (1 << 0) | (1 << 4);

/// How long the machinery may take to answer before a reading gives up and says it has nothing.
///
/// Generous next to the eight milliseconds this measures at, because it covers a session manager
/// that is still starting rather than the ordinary case — and short enough that a panel which
/// opens on a keypress cannot be held by it.
/// `WP_MIXER_API_VOLUME_SCALE_CUBIC` — the perceptual scale, which is the one a slider is drawn
/// on and the one every other reading in this shell already uses.
const SCALE_CUBIC: c_int = 1;

/// The nodes that play and the clients that own them.
const WATCHES: u8 = 2;

/// How many turns a reading will take before it stops waiting for the context to go quiet.
const DRAIN_LIMIT: usize = 64;

/// How long a write waits for the machine to report back what it was told.
///
/// Sized against the quarter of a second a slider waits before reading itself back, because that
/// reading is what this exists to be correct for.
const CONFIRM_TIMEOUT: Duration = Duration::from_millis(200);

pub(super) const READY_TIMEOUT: Duration = Duration::from_millis(1500);

/// One place sound can go or come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceReading {
    /// The internal name, which is what a selection sends back.
    pub name: String,
    /// What a reader sees. The nickname when the card gave one, because it names the device in
    /// use where the long description spells out the card and the profile together.
    pub description: String,
    pub is_default: bool,
}

/// What one playing program looks like to the session manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeReading {
    /// `object.serial`, which is what the PulseAudio shim calls this stream and therefore what
    /// every write in this shell still addresses. The session manager's own bound id is a
    /// different number and stays inside this module, where the mixer wants it.
    pub id: u32,
    pub name: String,
    pub volume: u8,
    pub muted: bool,
    pub media: Option<String>,
    pub binary: Option<String>,
    pub app_id: Option<String>,
    pub icon_name: Option<String>,
}

#[link(name = "wireplumber-0.5")]
unsafe extern "C" {
    fn wp_init(flags: c_int);
    fn wp_core_new(context: *mut c_void, conf: *mut c_void, properties: *mut c_void)
    -> *mut c_void;
    fn wp_core_connect(core: *mut c_void) -> c_int;
    fn wp_core_disconnect(core: *mut c_void);
    fn wp_core_is_connected(core: *mut c_void) -> c_int;
    fn wp_core_load_component(
        core: *mut c_void,
        component: *const c_char,
        kind: *const c_char,
        arguments: *mut c_void,
        provides: *const c_char,
        cancellable: *mut c_void,
        callback: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void)>,
        data: *mut c_void,
    );
    fn wp_core_install_object_manager(core: *mut c_void, manager: *mut c_void);
    #[cfg(test)]
    fn wp_core_register_object(core: *mut c_void, object: *mut c_void);
    fn wp_plugin_find(core: *mut c_void, name: *const c_char) -> *mut c_void;
    fn wp_object_manager_new() -> *mut c_void;
    fn wp_object_manager_add_interest_full(manager: *mut c_void, interest: *mut c_void);
    fn wp_object_manager_request_object_features(
        manager: *mut c_void,
        object_type: usize,
        features: u32,
    );
    fn wp_object_manager_new_iterator(manager: *mut c_void) -> *mut c_void;
    fn wp_object_interest_new_type(object_type: usize) -> *mut c_void;
    fn wp_node_get_type() -> usize;
    fn wp_client_get_type() -> usize;
    fn wp_global_proxy_get_type() -> usize;
    fn wp_proxy_get_bound_id(proxy: *mut c_void) -> c_uint;
    fn wp_pipewire_object_get_property(object: *mut c_void, key: *const c_char) -> *const c_char;
    fn wp_iterator_next(iterator: *mut c_void, item: *mut GValue) -> c_int;
    fn wp_iterator_unref(iterator: *mut c_void);
}

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    #[cfg(test)]
    fn g_object_ref(object: *mut c_void) -> *mut c_void;
    #[cfg(test)]
    fn g_type_from_name(name: *const c_char) -> usize;
    #[cfg(test)]
    fn g_object_new(type_: usize, first_property: *const c_char, ...) -> *mut c_void;
    fn g_object_unref(object: *mut c_void);
    fn g_value_unset(value: *mut GValue);
    fn g_value_get_object(value: *const GValue) -> *mut c_void;
    /// Variadic, and declared as one: the arguments a signal takes are the signal's own, and a
    /// fixed signature here would be a different calling convention than the one being called.
    fn g_signal_emit_by_name(instance: *mut c_void, signal: *const c_char, ...);
    /// Variadic like the signal emitter, and for the same reason.
    fn g_object_set(object: *mut c_void, property: *const c_char, ...);
    fn g_signal_connect_data(
        instance: *mut c_void,
        signal: *const c_char,
        handler: *mut c_void,
        data: *mut c_void,
        destroy: *mut c_void,
        flags: c_int,
    ) -> std::ffi::c_ulong;
    fn g_signal_handler_disconnect(instance: *mut c_void, handler: std::ffi::c_ulong);
    #[cfg(test)]
    fn g_signal_handler_is_connected(instance: *mut c_void, handler: std::ffi::c_ulong) -> c_int;
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_variant_lookup(
        variant: *mut c_void,
        key: *const c_char,
        format: *const c_char,
        ...
    ) -> c_int;
    fn g_variant_unref(variant: *mut c_void);
    /// Variadic, and used here with no placeholders at all: every value this module sends is
    /// written into the text itself, so there is nothing for the varargs to carry.
    fn g_variant_new_parsed(format: *const c_char, ...) -> *mut c_void;
    fn g_variant_ref_sink(variant: *mut c_void) -> *mut c_void;
}

/// `GValue` is opaque here — it is only ever zeroed, filled by the iterator and read back through
/// `g_value_get_object`. Its size is fixed by the GObject ABI: a type tag and two eight-byte
/// slots.
#[repr(C)]
#[derive(Default)]
struct GValue {
    type_: usize,
    data: [u64; 2],
}

/// What the callbacks below have to say back to whoever is waiting for them.
/// How many of the two watches have reported themselves installed.
///
/// Counted rather than flagged because both are waited for: returning while the client watch is
/// still empty would hand back a first reading in which every natively-connected program is
/// missing its executable, which is the whole reason that watch exists.
#[derive(Default)]
struct Ready {
    installed: Cell<u8>,
    /// Set by every signal that means a reading would now say something different: a level moved,
    /// a program started or stopped playing, a device appeared. Cleared by whoever asks.
    changed: Cell<bool>,
}

/// A live session: the connection, the nodes it is watching, and the module that knows their
/// levels.
pub(crate) struct Session {
    /// Owned when this session turns its own context, absent when it was built against one the
    /// caller already folds into a poll and therefore already turns.
    ///
    /// Two shapes because there are two uses. A reading taken from a worker thread has nobody
    /// else driving anything and has to drive itself; a subscription that lives beside a poll
    /// cycle must not turn that cycle's context behind its back.
    owned: Option<GlibContext>,
    core: *mut c_void,
    manager: *mut c_void,
    /// A second watch, on the objects that own the first.
    ///
    /// A natively-connected program publishes its executable on its client and not on the node
    /// that plays its audio — the node only points back with `client.id`. Without this the row
    /// for such a program carries the toolkit's name and nothing to look an icon up by.
    clients: *mut c_void,
    mixer: *mut c_void,
    /// The module that says which device sound goes to when nothing else was chosen.
    defaults: *mut c_void,
    ready: Box<Ready>,
    /// Emitter references outlive these connections. Remove callbacks before releasing Ready,
    /// including when startup is cancelled while native object installation is still pending.
    handlers: Vec<(*mut c_void, std::ffi::c_ulong)>,
}

impl Session {
    /// Connects, loads what is needed and waits for all of it.
    ///
    /// `None` on any failure, which the caller reads as "ask the way you used to": a shell that
    /// refused to show a mixer because a session manager was slow would be worse than one that
    /// shows the reading it already had.
    pub(crate) fn start() -> Option<Self> {
        let context = GlibContext::new()?;
        let mut session = Self::build(&context)?;
        session.wait_until_ready(&context);
        if !session.poll_ready() {
            return None;
        }
        session.owned = Some(context);
        Some(session)
    }

    /// Opens a session against a context the caller already turns.
    ///
    /// For a subscription living beside a poll cycle: the descriptors are already in that poll,
    /// so this needs none of its own and must never turn the context itself. Returns pending:
    /// the caller checks poll_ready after dispatch and owns the readiness deadline and fallback.
    pub(crate) fn start_on(context: &GlibContext) -> Option<Self> {
        Self::build(context)
    }

    fn build(context: &GlibContext) -> Option<Self> {
        static INIT: Once = Once::new();
        INIT.call_once(|| unsafe { wp_init(INIT_FLAGS) });

        // Everything below captures whichever context is thread-default when it is created, which
        // is what binds the callbacks to this session's own turning rather than to a context
        // nobody iterates.
        let mut session = context
            .with_thread_default(|| {
                // Named rather than left to the thread-default, and pushed as thread-default anyway:
                // the core dispatches where it is told, and the tasks its later calls create capture
                // whatever is default when they are made. Getting either wrong puts the callbacks on
                // a context nothing here turns, and the wait below then only ever times out.
                let core =
                    unsafe { wp_core_new(context.as_ptr(), ptr::null_mut(), ptr::null_mut()) };
                if core.is_null() {
                    return None;
                }
                if unsafe { wp_core_connect(core) } == 0 {
                    unsafe { g_object_unref(core) };
                    return None;
                }
                let manager = unsafe { wp_object_manager_new() };
                let clients = unsafe { wp_object_manager_new() };
                if manager.is_null() || clients.is_null() {
                    if !clients.is_null() {
                        unsafe { g_object_unref(clients) };
                    }
                    if !manager.is_null() {
                        unsafe { g_object_unref(manager) };
                    }
                    unsafe { g_object_unref(core) };
                    return None;
                }
                Some((core, manager, clients))
            })
            .map(|(core, manager, clients)| Self {
                owned: None,
                core,
                manager,
                clients,
                mixer: ptr::null_mut(),
                defaults: ptr::null_mut(),
                ready: Box::default(),
                handlers: Vec::new(),
            })?;

        session.watch_nodes(context);
        session.load_modules(context);
        Some(session)
    }

    /// Asks to be told about every node, with the id and properties a row needs.
    fn watch_nodes(&mut self, context: &GlibContext) {
        context.with_thread_default(|| unsafe {
            let interest = wp_object_interest_new_type(wp_node_get_type());
            wp_object_manager_add_interest_full(self.manager, interest);
            // Asked of the proxy interface rather than of nodes specifically, because that is
            // where an id and a property list are defined.
            wp_object_manager_request_object_features(
                self.manager,
                wp_global_proxy_get_type(),
                FEATURES_MINIMAL,
            );
            let handler = g_signal_connect_data(
                self.manager,
                c"installed".as_ptr(),
                on_installed as *mut c_void,
                ptr::from_mut(self.ready.as_mut()).cast(),
                ptr::null_mut(),
                0,
            );
            self.handlers.push((self.manager, handler));
            let interest = wp_object_interest_new_type(wp_client_get_type());
            wp_object_manager_add_interest_full(self.clients, interest);
            wp_object_manager_request_object_features(
                self.clients,
                wp_global_proxy_get_type(),
                FEATURES_MINIMAL,
            );
            let handler = g_signal_connect_data(
                self.clients,
                c"installed".as_ptr(),
                on_installed as *mut c_void,
                ptr::from_mut(self.ready.as_mut()).cast(),
                ptr::null_mut(),
                0,
            );
            self.handlers.push((self.clients, handler));
            // Both installed together, so neither is waited for while the other is still being
            // described.
            // What a subscription is for. A watch reports its own list changing, and the mixer
            // reports a level moving — between them that is every reason a reading would now say
            // something different.
            for manager in [self.manager, self.clients] {
                let handler = g_signal_connect_data(
                    manager,
                    c"objects-changed".as_ptr(),
                    on_objects_changed as *mut c_void,
                    ptr::from_mut(self.ready.as_mut()).cast(),
                    ptr::null_mut(),
                    0,
                );
                self.handlers.push((manager, handler));
            }
            wp_core_install_object_manager(self.core, self.manager);
            wp_core_install_object_manager(self.core, self.clients);
        });
    }

    /// One property of the client that owns a node, when there is one.
    fn client_property(&self, client_id: u32, key: &CStr) -> Option<String> {
        let iterator = unsafe { wp_object_manager_new_iterator(self.clients) };
        if iterator.is_null() {
            return None;
        }
        let mut found = None;
        let mut item = GValue::default();
        while unsafe { wp_iterator_next(iterator, &raw mut item) } != 0 {
            let client = unsafe { g_value_get_object(&raw const item) };
            if !client.is_null() && unsafe { wp_proxy_get_bound_id(client) } == client_id {
                found = unsafe {
                    let value = wp_pipewire_object_get_property(client, key.as_ptr());
                    (!value.is_null())
                        .then(|| CStr::from_ptr(value).to_string_lossy().into_owned())
                        .filter(|value| !value.is_empty())
                };
            }
            unsafe { g_value_unset(&raw mut item) };
            if found.is_some() {
                break;
            }
        }
        unsafe { wp_iterator_unref(iterator) };
        found
    }

    /// Loads the two modules that know what a node's properties do not say: what it is set to,
    /// and whether it is the one sound goes to.
    fn load_modules(&mut self, context: &GlibContext) {
        context.with_thread_default(|| unsafe {
            for module in [
                c"libwireplumber-module-mixer-api",
                c"libwireplumber-module-default-nodes-api",
            ] {
                wp_core_load_component(
                    self.core,
                    module.as_ptr(),
                    c"module".as_ptr(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null_mut(),
                    // No completion callback: what this wants to know is whether the plugin is
                    // there, and poll_ready asks the core that directly after dispatch.
                    None,
                    ptr::null_mut(),
                );
            }
        });
    }

    /// Turns the context until both halves are usable, or the budget runs out.
    ///
    /// The module is waited for by looking for it rather than by being told about it. Loading a
    /// component both loads and enables it, so the plugin appearing in the core is the same news
    /// the completion callback would have carried — and it is the news this actually needs, which
    /// is that levels can be read now.
    fn wait_until_ready(&mut self, context: &GlibContext) {
        let deadline = Instant::now() + READY_TIMEOUT;
        while Instant::now() < deadline {
            context.with_thread_default(|| context.iterate());
            if self.poll_ready() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Advances preparation without iterating the caller's context or waiting for the backend.
    pub(crate) fn poll_ready(&mut self) -> bool {
        if self.mixer.is_null() {
            // SAFETY: core is our live owner-thread object; find returns an owned plugin ref.
            self.mixer = unsafe { wp_plugin_find(self.core, c"mixer-api".as_ptr()) };
            if !self.mixer.is_null() {
                // SAFETY: the callback matches the plugin signal and Ready has a stable address.
                // Drop disconnects this handler before either object or callback data is freed.
                let handler = unsafe {
                    g_signal_connect_data(
                        self.mixer,
                        c"changed".as_ptr(),
                        on_mixer_changed as *mut c_void,
                        ptr::from_mut(self.ready.as_mut()).cast(),
                        ptr::null_mut(),
                        0,
                    )
                };
                self.handlers.push((self.mixer, handler));
                // The module answers on a linear amplitude scale by default, and every other
                // reading in this shell is the perceptual one — `pactl` reports 83% where the
                // linear value is 0.58, because 0.83 cubed is 0.58. Asking for cubic here is
                // what makes a level read back as the number that was written.
                // SAFETY: mixer-api's scale property is an enum, followed by the null sentinel.
                unsafe {
                    g_object_set(
                        self.mixer,
                        c"scale".as_ptr(),
                        SCALE_CUBIC,
                        ptr::null::<c_void>(),
                    )
                };
            }
        }
        if self.defaults.is_null() {
            // SAFETY: as above; retain the returned reference until Session is dropped.
            self.defaults = unsafe { wp_plugin_find(self.core, c"default-nodes-api".as_ptr()) };
            if !self.defaults.is_null() {
                // A default-device switch is metadata, not a level or object-list change.
                // SAFETY: this signal takes no arguments; Drop disconnects before freeing Ready.
                let handler = unsafe {
                    g_signal_connect_data(
                        self.defaults,
                        c"changed".as_ptr(),
                        on_objects_changed as *mut c_void,
                        ptr::from_mut(self.ready.as_mut()).cast(),
                        ptr::null_mut(),
                        0,
                    )
                };
                self.handlers.push((self.defaults, handler));
            }
        }
        self.ready.installed.get() == WATCHES && !self.mixer.is_null() && !self.defaults.is_null()
    }

    /// Whether anything has changed since this was last asked, clearing the answer.
    pub(crate) fn take_changed(&self) -> bool {
        self.ready.changed.replace(false)
    }

    /// Whether the connection is still up. A session manager that restarted takes its objects
    /// with it, and a subscription to nothing reports nothing forever unless somebody notices.
    pub(crate) fn connected(&self) -> bool {
        unsafe { wp_core_is_connected(self.core) != 0 }
    }

    /// Takes in whatever the session manager has said since the last reading.
    ///
    /// The watches are live, but only while something turns the context, and between readings
    /// nothing does — this thread is asleep on a condvar. So a reading begins by catching up.
    pub(crate) fn refresh(&self) {
        self.drain();
    }

    /// Turns the context until it has nothing left to dispatch.
    ///
    /// Nothing at all when the context belongs to a poll cycle: that cycle turns it as part of
    /// its own dispatch, and turning it from here would run its sources behind its back.
    fn drain(&self) {
        let Some(context) = self.owned.as_ref() else {
            return;
        };
        context.with_thread_default(|| {
            // Drained rather than turned a fixed number of times. What arrives on the socket is
            // not the answer: a level reaches this shell through the node, then through the
            // module's own watch, then into the cache a reading asks — each hop scheduled behind
            // the last. Four turns left a slider reading its old value for the better part of a
            // second after the machine had already moved.
            //
            // Capped all the same, because a busy server can always have produced one more thing
            // by the time the last was dispatched, and a reading cannot wait for silence that
            // never comes.
            for _ in 0..DRAIN_LIMIT {
                if !context.iterate() {
                    break;
                }
            }
        });
    }

    /// Every program currently playing something.
    pub(crate) fn streams(&self) -> Vec<NodeReading> {
        let mut readings = Vec::new();
        let iterator = unsafe { wp_object_manager_new_iterator(self.manager) };
        if iterator.is_null() {
            return readings;
        }
        let mut item = GValue::default();
        while unsafe { wp_iterator_next(iterator, &raw mut item) } != 0 {
            let node = unsafe { g_value_get_object(&raw const item) };
            if !node.is_null()
                && let Some(reading) = self.read_node(node)
            {
                readings.push(reading);
            }
            unsafe { g_value_unset(&raw mut item) };
        }
        unsafe { wp_iterator_unref(iterator) };
        readings
    }

    /// Every place sound can go, or come from, in one direction.
    ///
    /// The class is the session manager's own — `Audio/Sink` for where sound goes, `Audio/Source`
    /// for where it comes from — and the same watch already holds both, so this is a filter over
    /// what has been read rather than another round trip.
    pub(crate) fn devices(&self, media_class: &CStr) -> Vec<DeviceReading> {
        let default = self.default_node(media_class);
        let mut devices = Vec::new();
        let iterator = unsafe { wp_object_manager_new_iterator(self.manager) };
        if iterator.is_null() {
            return devices;
        }
        let mut item = GValue::default();
        while unsafe { wp_iterator_next(iterator, &raw mut item) } != 0 {
            let node = unsafe { g_value_get_object(&raw const item) };
            if !node.is_null()
                && let Some(device) = self.read_device(node, media_class, default)
            {
                devices.push(device);
            }
            unsafe { g_value_unset(&raw mut item) };
        }
        unsafe { wp_iterator_unref(iterator) };
        devices
    }

    /// Which node sound goes to in one direction when nothing else was chosen.
    ///
    /// Asked by id rather than by the configured name, because a name is only set once somebody
    /// has chosen one — a machine nobody has configured still has a default, and it is this.
    fn default_node(&self, media_class: &CStr) -> u32 {
        let mut id: c_uint = c_uint::MAX;
        unsafe {
            g_signal_emit_by_name(
                self.defaults,
                c"get-default-node".as_ptr(),
                media_class.as_ptr(),
                &raw mut id,
            );
        }
        id
    }

    /// One node, if it is a device in the direction being asked about.
    fn read_device(
        &self,
        node: *mut c_void,
        media_class: &CStr,
        default: u32,
    ) -> Option<DeviceReading> {
        let property = |key: &CStr| unsafe { node_property(node, key) };
        if property(c"media.class").as_deref() != media_class.to_str().ok() {
            return None;
        }
        let name = property(c"node.name")?;
        Some(DeviceReading {
            // The nickname first: a card names the device in use and has half a panel to do it
            // in, where the long form is the card plus the profile spelled out and what a reader
            // loses to that is the end — the half that says which device it is.
            description: property(c"node.nick").or_else(|| property(c"node.description"))?,
            is_default: unsafe { wp_proxy_get_bound_id(node) } == default,
            name,
        })
    }

    /// One node, if it is a program playing rather than somewhere sound goes.
    fn read_node(&self, node: *mut c_void) -> Option<NodeReading> {
        let property = |key: &CStr| unsafe { node_property(node, key) };
        if property(c"media.class").as_deref() != Some("Stream/Output/Audio") {
            return None;
        }
        // Two identities, and they are not interchangeable. The mixer is asked by bound id; the
        // row is keyed by the serial, because that is the number a level is written against for
        // as long as writes still go through `pactl`.
        let bound = unsafe { wp_proxy_get_bound_id(node) };
        let id = property(c"object.serial").and_then(|serial| serial.parse().ok())?;
        let (volume, muted) = self.level(bound);
        Some(NodeReading {
            id,
            // The node's own name is the floor. Every stream has one, and a row without a name is
            // one nobody can tell from the row above it.
            name: property(c"application.name")
                .or_else(|| property(c"node.name"))
                .unwrap_or_default(),
            volume,
            muted,
            media: property(c"media.name"),
            // The node first, then the client it belongs to: the node is the stream and describes
            // it best, and the client is where a natively-connected program put its executable.
            binary: property(c"application.process.binary").or_else(|| {
                property(c"client.id")
                    .and_then(|id| id.parse().ok())
                    .and_then(|id| self.client_property(id, c"application.process.binary"))
            }),
            app_id: property(c"application.id"),
            icon_name: property(c"application.icon-name"),
        })
    }

    /// What the mixer says one node is set to.
    ///
    /// Full and unmuted with no module to ask, which [`Session::start`] refuses to hand back a
    /// session without — this is the guard behind that promise rather than a fallback anyone is
    /// expected to reach.
    fn level(&self, id: u32) -> (u8, bool) {
        if self.mixer.is_null() {
            return (100, false);
        }
        let mut variant: *mut c_void = ptr::null_mut();
        unsafe {
            g_signal_emit_by_name(
                self.mixer,
                c"get-volume".as_ptr(),
                id as c_uint,
                &raw mut variant,
            );
        }
        if variant.is_null() {
            return (100, false);
        }
        let mut volume: c_double = 1.0;
        let mut muted: c_int = 0;
        unsafe {
            g_variant_lookup(variant, c"volume".as_ptr(), c"d".as_ptr(), &raw mut volume);
            g_variant_lookup(variant, c"mute".as_ptr(), c"b".as_ptr(), &raw mut muted);
            g_variant_unref(variant);
        }
        let percent = (volume * 100.0).round().clamp(0.0, 100.0) as u8;
        (percent, muted != 0)
    }
}

/// The writing half.
impl Session {
    /// The id the mixer answers for, from the serial a row is keyed by.
    ///
    /// The two numbers are different and this is the only place they meet. A write sent against
    /// the wrong one lands on another program or on nothing, and neither says so.
    fn bound_for_serial(&self, serial: u32) -> Option<u32> {
        let iterator = unsafe { wp_object_manager_new_iterator(self.manager) };
        if iterator.is_null() {
            return None;
        }
        let mut found = None;
        let mut item = GValue::default();
        while unsafe { wp_iterator_next(iterator, &raw mut item) } != 0 {
            let node = unsafe { g_value_get_object(&raw const item) };
            if !node.is_null()
                && unsafe { node_property(node, c"object.serial") }
                    .and_then(|value| value.parse::<u32>().ok())
                    == Some(serial)
            {
                found = Some(unsafe { wp_proxy_get_bound_id(node) });
            }
            unsafe { g_value_unset(&raw mut item) };
            if found.is_some() {
                break;
            }
        }
        unsafe { wp_iterator_unref(iterator) };
        found
    }

    /// The node sound goes to in one direction, which is what a device control addresses.
    fn endpoint_bound(&self, media_class: &CStr) -> Option<u32> {
        let id = self.default_node(media_class);
        (id != c_uint::MAX).then_some(id)
    }

    /// What one endpoint is set to, for the reading a device slider is drawn from.
    pub(crate) fn endpoint(&self, media_class: &CStr) -> Option<(u8, bool)> {
        self.endpoint_bound(media_class).map(|id| self.level(id))
    }

    /// Sets one stream's level, leaving every other program alone.
    pub(crate) fn set_stream_level(&self, serial: u32, percent: u8) -> bool {
        self.bound_for_serial(serial)
            .is_some_and(|id| self.write_level(id, Some(percent), None))
    }

    /// Flips one stream's mute.
    pub(crate) fn toggle_stream_mute(&self, serial: u32) -> bool {
        self.bound_for_serial(serial)
            .is_some_and(|id| self.write_level(id, None, Some(!self.level(id).1)))
    }

    /// Sets the level of whatever sound is going to, or coming from.
    pub(crate) fn set_endpoint_level(&self, media_class: &CStr, percent: u8) -> bool {
        self.endpoint_bound(media_class)
            .is_some_and(|id| self.write_level(id, Some(percent), None))
    }

    /// Sets only the supplied absolute fields on the current default endpoint.
    pub(crate) fn set_endpoint_state(
        &self,
        media_class: &CStr,
        percent: Option<u8>,
        muted: Option<bool>,
    ) -> bool {
        self.endpoint_bound(media_class)
            .is_some_and(|id| self.write_level(id, percent, muted))
    }

    /// Flips the mute of whatever sound is going to, or coming from.
    pub(crate) fn toggle_endpoint_mute(&self, media_class: &CStr) -> bool {
        self.endpoint_bound(media_class)
            .is_some_and(|id| self.write_level(id, None, Some(!self.level(id).1)))
    }

    /// Chooses which device sound goes to.
    ///
    /// Confirmed like a level is, and for the same reason: the signal returning true says the
    /// choice was taken, not that a reading would show it. Left unconfirmed, a panel asked twice
    /// in a row lands on the wrong device — the first press appears to do nothing because the
    /// reading beside it is from before, and the second is then made against that stale answer.
    pub(crate) fn set_default_device(&self, media_class: &CStr, name: &str) -> bool {
        let Ok(text) = CString::new(name) else {
            return false;
        };
        let chosen = self.bound_for_name(name);
        let mut accepted: c_int = 0;
        unsafe {
            g_signal_emit_by_name(
                self.defaults,
                c"set-default-configured-node-name".as_ptr(),
                media_class.as_ptr(),
                text.as_ptr(),
                &raw mut accepted,
            );
        }
        if accepted == 0 {
            return false;
        }
        let Some(chosen) = chosen else {
            // Nothing to watch for. The choice was taken, and saying otherwise would report a
            // refusal that did not happen.
            return true;
        };
        let deadline = Instant::now() + CONFIRM_TIMEOUT;
        while Instant::now() < deadline {
            self.drain();
            if self.default_node(media_class) == chosen {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }

    /// The id of the node a selection names.
    fn bound_for_name(&self, name: &str) -> Option<u32> {
        let iterator = unsafe { wp_object_manager_new_iterator(self.manager) };
        if iterator.is_null() {
            return None;
        }
        let mut found = None;
        let mut item = GValue::default();
        while unsafe { wp_iterator_next(iterator, &raw mut item) } != 0 {
            let node = unsafe { g_value_get_object(&raw const item) };
            if !node.is_null()
                && unsafe { node_property(node, c"node.name") }.as_deref() == Some(name)
            {
                found = Some(unsafe { wp_proxy_get_bound_id(node) });
            }
            unsafe { g_value_unset(&raw mut item) };
            if found.is_some() {
                break;
            }
        }
        unsafe { wp_iterator_unref(iterator) };
        found
    }

    /// Writes a level, a mute, or both, to one node the mixer knows.
    ///
    /// The value is on the cubic scale the module was set to at connect, so the number written is
    /// the number a slider is showing rather than the amplitude behind it.
    fn write_level(&self, id: u32, percent: Option<u8>, muted: Option<bool>) -> bool {
        let mut fields = Vec::new();
        if let Some(percent) = percent {
            fields.push(format!(
                "'volume': <{:.6}>",
                f64::from(percent.min(100)) / 100.0
            ));
        }
        if let Some(muted) = muted {
            fields.push(format!("'mute': <{muted}>"));
        }
        if fields.is_empty() {
            return false;
        }
        let Ok(text) = CString::new(format!("{{{}}}", fields.join(", "))) else {
            return false;
        };
        let mut accepted: c_int = 0;
        unsafe {
            // Parsed literals are floating; sinking makes this one owned, so the release below
            // drops exactly the reference taken here rather than one the signal took.
            let variant = g_variant_ref_sink(g_variant_new_parsed(text.as_ptr()));
            if variant.is_null() {
                return false;
            }
            g_signal_emit_by_name(
                self.mixer,
                c"set-volume".as_ptr(),
                id as c_uint,
                variant,
                &raw mut accepted,
            );
            g_variant_unref(variant);
        }
        if accepted == 0 {
            return false;
        }
        self.confirm(id, percent, muted)
    }

    /// Waits for the module to report back what was just written to it.
    ///
    /// The module answers from a cache, and the cache is filled by the change coming back around
    /// through the server — so the signal returning true only means the request was taken, not
    /// that a reading would show it. A caller reads back a quarter of a second later to see what
    /// the machine actually did with what it was told, and without this that reading is the value
    /// from before the write: the slider snaps back to where it was, and the log says the machine
    /// refused something it had already done.
    ///
    /// Bounded, and a timeout is not a failure. The write was accepted; only the confirmation is
    /// missing, and reporting that as a refusal would undo a change that had already happened.
    fn confirm(&self, id: u32, percent: Option<u8>, muted: Option<bool>) -> bool {
        let deadline = Instant::now() + CONFIRM_TIMEOUT;
        while Instant::now() < deadline {
            self.drain();
            let (level, is_muted) = self.level(id);
            if percent.is_none_or(|percent| level == percent.min(100))
                && muted.is_none_or(|muted| is_muted == muted)
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: these emitters still have our references. Disconnect before releasing Ready:
        // a pending installation may retain a manager beyond a cancelled startup's lifetime.
        unsafe {
            for (object, handler) in self.handlers.drain(..) {
                g_signal_handler_disconnect(object, handler);
            }
            if !self.defaults.is_null() {
                g_object_unref(self.defaults);
            }
            if !self.mixer.is_null() {
                g_object_unref(self.mixer);
            }
            g_object_unref(self.clients);
            g_object_unref(self.manager);
            wp_core_disconnect(self.core);
            g_object_unref(self.core);
        }
    }
}

/// One property of one object, or nothing when it published none.
unsafe fn node_property(object: *mut c_void, key: &CStr) -> Option<String> {
    unsafe {
        let value = wp_pipewire_object_get_property(object, key.as_ptr());
        (!value.is_null())
            .then(|| CStr::from_ptr(value).to_string_lossy().into_owned())
            .filter(|value| !value.is_empty())
    }
}

unsafe extern "C" fn on_objects_changed(_manager: *mut c_void, data: *mut c_void) {
    let ready = unsafe { &*data.cast::<Ready>() };
    ready.changed.set(true);
}

/// The mixer names the node whose level moved. Which one is not read: a subscription says that
/// something changed, and what changed is what the reading after it is for.
unsafe extern "C" fn on_mixer_changed(_mixer: *mut c_void, _id: c_uint, data: *mut c_void) {
    let ready = unsafe { &*data.cast::<Ready>() };
    ready.changed.set(true);
}

unsafe extern "C" fn on_installed(_manager: *mut c_void, data: *mut c_void) {
    let ready = unsafe { &*data.cast::<Ready>() };
    ready.installed.set(ready.installed.get().saturating_add(1));
}

#[cfg(test)]
mod tests {
    use super::{INIT_FLAGS, WP_INIT_PIPEWIRE, WP_INIT_SPA_TYPES};
    use std::ffi::c_int;

    #[test]
    fn unresponsive_native_backend_returns_a_pending_session() {
        use std::os::unix::net::UnixListener;
        use std::time::{Duration, Instant};
        let path =
            std::env::temp_dir().join(format!("rhyven-audio-pending-{}", std::process::id()));
        let listener = UnixListener::bind(&path).expect("private fake PipeWire socket");
        listener.set_nonblocking(true).unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "platform::wireplumber::tests::pending_native_fixture",
                "--nocapture",
            ])
            .env("RHYVEN_PENDING_AUDIO_FIXTURE", "1")
            .env("PIPEWIRE_REMOTE", &path);
        let result = crate::platform::process::status_until(
            command,
            Instant::now() + Duration::from_secs(5),
        );
        let connected = listener.accept().is_ok();
        let reconnected = listener.accept().is_ok();
        drop(listener);
        std::fs::remove_file(path).unwrap();
        assert!(
            connected && reconnected,
            "both preparations must use the private peer"
        );
        assert!(
            result
                .unwrap()
                .expect("fixture must not wait for readiness")
                .success()
        );
    }

    #[test]
    fn pending_native_fixture() {
        if std::env::var_os("RHYVEN_PENDING_AUDIO_FIXTURE").is_none() {
            return;
        }
        let context = super::GlibContext::new().unwrap();
        use crate::platform::audio::AudioEvents;
        use crate::platform::process::Helpers;
        use std::sync::{Arc, atomic::AtomicBool};
        // No fallback process may contact the real machine if the controlled deadline expires.
        let helpers = Helpers::new(Arc::new(AtomicBool::new(true)));
        // The private peer accepts a connection but sends no protocol replies. The previous
        // start_on waited 1500 ms and returned None here, stalling its caller all the while.
        let mut events =
            AudioEvents::start(&context, &helpers).expect("startup returns while pending");
        assert!(matches!(events, AudioEvents::Preparing(..)));
        let deadline_fd = events.fd().expect("pending startup has a deadline wake");
        assert!(!crate::platform::wake::probe::is_woken(deadline_fd));
        for _ in 0..4 {
            context.with_thread_default(|| context.iterate());
            assert_eq!(events.drain(&helpers), Some(false));
            assert_eq!(events.fd(), Some(deadline_fd));
        }
        let mut retained_handlers = Vec::new();
        if let AudioEvents::Preparing(session, _, deadline) = &mut events {
            // Loading the module registers its native type even though this private, silent
            // server never lets it activate. Instantiate an unenabled plugin to exercise the
            // real no-argument signal without changing any server's metadata or devices.
            let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
            let default_type = loop {
                // SAFETY: a static NUL-terminated type name; lookup creates no object.
                let type_ = unsafe { super::g_type_from_name(c"WpDefaultNodesApi".as_ptr()) };
                if type_ != 0 {
                    break type_;
                }
                assert!(
                    std::time::Instant::now() < until,
                    "default-nodes module type was not loaded"
                );
                context.with_thread_default(|| context.iterate());
                std::thread::sleep(std::time::Duration::from_millis(1));
            };
            assert!(session.defaults.is_null());
            // SAFETY: the registered native plugin takes a name and a live WpCore property.
            let defaults = unsafe {
                super::g_object_new(
                    default_type,
                    c"name".as_ptr(),
                    c"default-nodes-api".as_ptr(),
                    c"core".as_ptr(),
                    session.core,
                    std::ptr::null::<std::ffi::c_char>(),
                )
            };
            assert!(!defaults.is_null());
            // SAFETY: register consumes the constructor's owned reference. poll_ready finds
            // that local object through the production path and retains its own reference.
            unsafe { super::wp_core_register_object(session.core, defaults) };
            let handlers = session.handlers.len();
            session.poll_ready();
            assert_eq!(session.defaults, defaults);
            assert_eq!(session.handlers.len(), handlers + 1);
            session.poll_ready();
            assert_eq!(
                session.handlers.len(),
                handlers + 1,
                "only one subscription"
            );
            session.take_changed();
            // SAFETY: this emits a notification on our unenabled local plugin, not an action.
            unsafe { super::g_signal_emit_by_name(session.defaults, c"changed".as_ptr()) };
            assert!(
                session.take_changed(),
                "a default-device change must invalidate the reading"
            );
            assert!(
                !session.take_changed(),
                "one notification is consumed exactly once"
            );
            for &(object, handler) in &session.handlers {
                // SAFETY: the session still owns every emitter. Retain them to model native
                // callbacks keeping a manager alive beyond cancellation, without emitting a
                // signal against potentially retired Rust data in a failing regression.
                unsafe { super::g_object_ref(object) };
                retained_handlers.push((object, handler));
            }
            *deadline = std::time::Instant::now();
        }
        assert_eq!(events.drain(&helpers), None);
        assert!(matches!(events, AudioEvents::Ended));
        assert!(events.fd().is_none());
        assert!(!retained_handlers.is_empty());
        let mut any_connected = false;
        for (object, handler) in retained_handlers {
            // SAFETY: the fixture owns one reference per entry, and releases each exactly once.
            unsafe {
                any_connected |= super::g_signal_handler_is_connected(object, handler) != 0;
                super::g_object_unref(object);
            }
        }
        assert!(
            !any_connected,
            "cancelled startup must retire every Rust callback"
        );
        // Queued native completions may outlive cancellation, but no longer point at Ready.
        for _ in 0..4 {
            context.with_thread_default(|| context.iterate());
        }
        // Cancellation does not poison the caller's context or leave a stale startup timer.
        let retry = AudioEvents::start(&context, &helpers).expect("fresh preparation");
        assert!(matches!(retry, AudioEvents::Preparing(..)));
    }

    /// The upstream enum, kept in the tree so this check cannot depend on what a machine happens
    /// to have installed. The installed header is compared too where it exists.
    const VENDORED: &str = include_str!("../../vendor/wp-init-flags.h");
    const HEADER: &str = "/usr/include/wireplumber-0.5/wp/wp.h";

    /// Every `NAME = (1<<N),` the text declares, and `WP_INIT_ALL`'s literal beside them.
    ///
    /// Deliberately narrow: this file's whole interest in that header is a set of single-bit
    /// flags and the all-ones value that hides among them, and a parser that read more shapes
    /// than the enum uses would be a parser nothing proves.
    fn flags(text: &str) -> Vec<(String, c_int)> {
        text.lines()
            .filter_map(|line| {
                let line = line.trim().trim_end_matches(',');
                let (name, value) = line.split_once(" = ")?;
                if !name.starts_with("WP_INIT_") {
                    return None;
                }
                let value = match value.strip_prefix("(1<<").and_then(|v| v.strip_suffix(')')) {
                    Some(shift) => 1 << shift.parse::<u32>().ok()?,
                    None => c_int::from_str_radix(value.strip_prefix("0x")?, 16).ok()?,
                };
                Some((name.to_owned(), value))
            })
            .collect()
    }

    fn value_of(text: &str, name: &str) -> Option<c_int> {
        flags(text)
            .into_iter()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value)
    }

    #[test]
    fn the_two_flags_this_shell_asks_for_are_the_ones_upstream_names() {
        assert_eq!(
            value_of(VENDORED, "WP_INIT_PIPEWIRE"),
            Some(WP_INIT_PIPEWIRE)
        );
        assert_eq!(
            value_of(VENDORED, "WP_INIT_SPA_TYPES"),
            Some(WP_INIT_SPA_TYPES)
        );
        if let Ok(header) = std::fs::read_to_string(HEADER) {
            assert_eq!(
                value_of(&header, "WP_INIT_PIPEWIRE"),
                Some(WP_INIT_PIPEWIRE),
                "WP_INIT_PIPEWIRE disagrees with {HEADER}"
            );
            assert_eq!(
                value_of(&header, "WP_INIT_SPA_TYPES"),
                Some(WP_INIT_SPA_TYPES),
                "WP_INIT_SPA_TYPES disagrees with {HEADER}"
            );
        }
    }

    /// The check that would have caught the defect this test was written for.
    ///
    /// The constant said `WP_INIT_PIPEWIRE` in its comment and held `0xf`, which is every flag
    /// there is — including the one that hands GLib's process-wide log writer to the sound
    /// server. Naming the two we refuse is what keeps the comment and the number together.
    #[test]
    fn neither_flag_that_moves_a_log_is_asked_for() {
        for name in ["WP_INIT_SET_PW_LOG", "WP_INIT_SET_GLIB_LOG"] {
            let flag = value_of(VENDORED, name).expect("the excerpt declares it");
            assert_eq!(INIT_FLAGS & flag, 0, "{name} must not be set");
        }
        // And the value is not quietly the all-ones one under another name.
        let all = value_of(VENDORED, "WP_INIT_ALL").expect("the excerpt declares it");
        assert_ne!(INIT_FLAGS, all);
        assert_eq!(INIT_FLAGS, WP_INIT_PIPEWIRE | WP_INIT_SPA_TYPES);
    }
}
