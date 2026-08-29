//! What the sound server knows about a stream that the PulseAudio shim will not repeat.
//!
//! `pactl` is a client of `pipewire-pulse`, and that shim only forwards a stream's identity for
//! programs that speak the PulseAudio protocol. A program that connects to PipeWire natively —
//! which is every SDL game, and a growing share of everything else — reaches `pactl` as a
//! synthesised sink input with its name reduced to whatever the toolkit called itself. Dota 2
//! arrives as "SDL Application" nominating the generic games icon, and the executable that would
//! have named it is dropped in the translation.
//!
//! It is not dropped by PipeWire. The executable is on the *client* object, the stream's node
//! points at it by `client.id`, and both are one registry away. So this module keeps a registry
//! connection open beside the `pactl` reads rather than replacing them: the levels a mixer writes
//! are still the shim's, because `pactl`'s sink-input id is the node's `object.serial` and the two
//! agree, and only the identity comes from here.
//!
//! The connection owns no thread and no loop. Its own is driven a bounded step at a time from
//! whichever thread asked a question, which is the panel's refresh worker — a thread that is
//! asleep on a condvar between readings and has no poll cycle to join. Costed against the reading
//! it accompanies, a step is free: `pactl list sink-inputs` is a fork, an exec and a page of text
//! to parse, and the round trip that answers this arrives inside that.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::sync::Once;
use std::time::{Duration, Instant};

/// Interface names the registry announces globals under.
const NODE_TYPE: &CStr = c"PipeWire:Interface:Node";
const CLIENT_TYPE: &CStr = c"PipeWire:Interface:Client";

/// Interface versions this build is written against, from the installed headers.
const VERSION_REGISTRY: u32 = 3;
const VERSION_NODE: u32 = 3;
const VERSION_CLIENT: u32 = 3;
/// `PW_ID_CORE` — the core's own id, which is what a sync is issued against.
const ID_CORE: u32 = 0;

/// How long the first enumeration may take before the panel gives up waiting and draws what it
/// has. A round trip to a local socket is well under this; the bound is here so a server that
/// never answers cannot hold a keypress.
const SETTLE_TIMEOUT: Duration = Duration::from_millis(200);

#[repr(C)]
struct SpaDictItem {
    key: *const c_char,
    value: *const c_char,
}

#[repr(C)]
struct SpaDict {
    flags: u32,
    n_items: u32,
    items: *const SpaDictItem,
}

/// `struct spa_hook` — a list link, a callbacks pair, a removal callback and a private pointer.
///
/// Opaque here because nothing in this module reads it: PipeWire writes it when the listener is
/// registered and walks it from its own list. It is carried as pointer-sized cells so its size
/// and alignment match the C struct exactly, and it is boxed by every caller because the server
/// keeps the address it was given.
#[repr(C)]
#[derive(Default)]
struct SpaHook([usize; 6]);

#[repr(C)]
struct RegistryEvents {
    version: u32,
    global: Option<unsafe extern "C" fn(*mut c_void, u32, u32, *const c_char, u32, *const SpaDict)>,
    global_remove: Option<unsafe extern "C" fn(*mut c_void, u32)>,
}

#[repr(C)]
struct NodeInfo {
    id: u32,
    max_input_ports: u32,
    max_output_ports: u32,
    change_mask: u64,
    n_input_ports: u32,
    n_output_ports: u32,
    state: c_int,
    error: *const c_char,
    props: *const SpaDict,
    params: *const c_void,
    n_params: u32,
}

#[repr(C)]
struct NodeEvents {
    version: u32,
    info: Option<unsafe extern "C" fn(*mut c_void, *const NodeInfo)>,
    /// `param`, which this module does not ask for and so never receives.
    param: *const c_void,
}

#[repr(C)]
struct ClientInfo {
    id: u32,
    change_mask: u64,
    props: *const SpaDict,
}

#[repr(C)]
struct ClientEvents {
    version: u32,
    info: Option<unsafe extern "C" fn(*mut c_void, *const ClientInfo)>,
    /// `permissions`, which follows a request this module never makes.
    permissions: *const c_void,
}

/// Every core event, declared in full because the version below promises they are all present.
///
/// Only `done` is answered. The rest are named for what they are rather than left as padding, so
/// a reader can see that the slot order is the header's and not an invention.
#[repr(C)]
struct CoreEvents {
    version: u32,
    info: *const c_void,
    done: Option<unsafe extern "C" fn(*mut c_void, u32, c_int)>,
    ping: *const c_void,
    error: *const c_void,
    remove_id: *const c_void,
    bound_id: *const c_void,
    add_mem: *const c_void,
    remove_mem: *const c_void,
    bound_props: *const c_void,
}

// The server only reads these, and only from the loop this process drives, but they are `static`
// so the address handed to `add_listener` outlives the registration.
unsafe impl Sync for RegistryEvents {}
unsafe impl Sync for NodeEvents {}
unsafe impl Sync for ClientEvents {}
unsafe impl Sync for CoreEvents {}

static REGISTRY_EVENTS: RegistryEvents = RegistryEvents {
    version: 0,
    global: Some(on_global),
    global_remove: Some(on_global_remove),
};

static NODE_EVENTS: NodeEvents = NodeEvents {
    version: 0,
    info: Some(on_node_info),
    param: ptr::null(),
};

static CLIENT_EVENTS: ClientEvents = ClientEvents {
    version: 0,
    info: Some(on_client_info),
    permissions: ptr::null(),
};

static CORE_EVENTS: CoreEvents = CoreEvents {
    version: 1,
    info: ptr::null(),
    done: Some(on_core_done),
    ping: ptr::null(),
    error: ptr::null(),
    remove_id: ptr::null(),
    bound_id: ptr::null(),
    add_mem: ptr::null(),
    remove_mem: ptr::null(),
    bound_props: ptr::null(),
};

#[link(name = "pipewire-0.3")]
unsafe extern "C" {
    fn pw_init(argc: *mut c_int, argv: *mut *mut *mut c_char);
    fn pw_main_loop_new(properties: *const SpaDict) -> *mut c_void;
    fn pw_main_loop_destroy(loop_: *mut c_void);
    fn pw_main_loop_get_loop(loop_: *mut c_void) -> *mut c_void;
    /// Timeout in milliseconds; zero dispatches whatever is ready and returns.
    fn pw_loop_iterate(loop_: *mut c_void, timeout: c_int) -> c_int;
    fn pw_context_new(
        loop_: *mut c_void,
        properties: *mut c_void,
        user_data_size: usize,
    ) -> *mut c_void;
    fn pw_context_destroy(context: *mut c_void);
    fn pw_context_connect(
        context: *mut c_void,
        properties: *mut c_void,
        user_data_size: usize,
    ) -> *mut c_void;
    fn pw_core_disconnect(core: *mut c_void) -> c_int;
    fn pw_core_get_registry(core: *mut c_void, version: u32, user_data_size: usize) -> *mut c_void;
    fn pw_core_add_listener(
        core: *mut c_void,
        listener: *mut SpaHook,
        events: *const CoreEvents,
        data: *mut c_void,
    ) -> c_int;
    fn pw_core_sync(core: *mut c_void, id: u32, seq: c_int) -> c_int;
    fn pw_registry_add_listener(
        registry: *mut c_void,
        listener: *mut SpaHook,
        events: *const RegistryEvents,
        data: *mut c_void,
    ) -> c_int;
    fn pw_registry_bind(
        registry: *mut c_void,
        id: u32,
        type_: *const c_char,
        version: u32,
        user_data_size: usize,
    ) -> *mut c_void;
    fn pw_node_add_listener(
        node: *mut c_void,
        listener: *mut SpaHook,
        events: *const NodeEvents,
        data: *mut c_void,
    ) -> c_int;
    fn pw_client_add_listener(
        client: *mut c_void,
        listener: *mut SpaHook,
        events: *const ClientEvents,
        data: *mut c_void,
    ) -> c_int;
    fn pw_proxy_destroy(proxy: *mut c_void);
}

/// Everything the desktop database can be asked about one stream.
///
/// Every field is what the server said and none of it is guessed: an absent one means the program
/// published nothing there, which is the answer a lookup needs rather than an invented default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Identity {
    pub name: Option<String>,
    pub binary: Option<String>,
    pub app_id: Option<String>,
    pub icon_name: Option<String>,
    pub media: Option<String>,
}

impl Identity {
    /// Fills empty fields from another answer, leaving filled ones alone.
    ///
    /// Which is how a node's own properties beat its client's: the node is the stream, and a
    /// client that carries several of them describes all of them equally.
    fn back_with(&mut self, other: &Self) {
        for (mine, theirs) in [
            (&mut self.name, &other.name),
            (&mut self.binary, &other.binary),
            (&mut self.app_id, &other.app_id),
            (&mut self.icon_name, &other.icon_name),
            (&mut self.media, &other.media),
        ] {
            if mine.is_none() {
                *mine = theirs.clone();
            }
        }
    }

    /// Whether this says anything at all. An empty answer is worse than none, because it would
    /// shadow the `pactl` reading it was meant to improve on.
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// One stream node, as the registry describes it.
#[derive(Default)]
struct NodeRecord {
    /// `object.serial`, which is the id `pactl` addresses this same stream by.
    serial: Option<u32>,
    client: Option<u32>,
    identity: Identity,
}

/// The state the callbacks write and the panel reads.
///
/// Boxed by [`StreamIdentities`] and handed to every listener as its data pointer, so the address
/// PipeWire keeps stays valid for as long as the connection does.
#[derive(Default)]
struct Inner {
    /// The registry a new global is bound through. Kept here rather than beside it because the
    /// binding happens inside the callback, which is handed this and nothing else.
    registry: *mut c_void,
    nodes: HashMap<u32, NodeRecord>,
    clients: HashMap<u32, Identity>,
    /// Every proxy this connection opened, released together with it.
    bound: Vec<Bound>,
    /// Set by the core's `done`, which is what says the first enumeration is complete.
    settled: bool,
}

/// One proxy and the listener registered against it, released together.
struct Bound {
    /// The global this was bound for, so it can be released when that global goes away.
    id: u32,
    proxy: *mut c_void,
    /// Boxed rather than stored inline: PipeWire keeps this address in its own list, so it cannot
    /// move when the vector holding it grows.
    _hook: Box<SpaHook>,
}

/// A live registry connection, and what it has learned so far.
pub(crate) struct StreamIdentities {
    main_loop: *mut c_void,
    loop_: *mut c_void,
    context: *mut c_void,
    core: *mut c_void,
    registry: *mut c_void,
    _core_hook: Box<SpaHook>,
    _registry_hook: Box<SpaHook>,
    inner: Box<Inner>,
}

impl StreamIdentities {
    /// Opens a connection, or reports nothing when the machine has no PipeWire to talk to.
    ///
    /// Every failure here is the same answer: the caller keeps the `pactl` reading it already had.
    /// A shell that refused to draw a mixer because a second opinion was unavailable would be
    /// worse than one that draws the first.
    pub(crate) fn start() -> Option<Self> {
        static INIT: Once = Once::new();
        // Once per process, and never undone: `pw_deinit` is documented as safe only when nothing
        // else in the process still holds a connection, which this module cannot know.
        INIT.call_once(|| unsafe { pw_init(ptr::null_mut(), ptr::null_mut()) });

        let mut session = unsafe {
            let main_loop = pw_main_loop_new(ptr::null());
            if main_loop.is_null() {
                return None;
            }
            let loop_ = pw_main_loop_get_loop(main_loop);
            let context = pw_context_new(loop_, ptr::null_mut(), 0);
            if context.is_null() {
                pw_main_loop_destroy(main_loop);
                return None;
            }
            let core = pw_context_connect(context, ptr::null_mut(), 0);
            if core.is_null() {
                pw_context_destroy(context);
                pw_main_loop_destroy(main_loop);
                return None;
            }
            let registry = pw_core_get_registry(core, VERSION_REGISTRY, 0);
            if registry.is_null() {
                pw_core_disconnect(core);
                pw_context_destroy(context);
                pw_main_loop_destroy(main_loop);
                return None;
            }
            Self {
                main_loop,
                loop_,
                context,
                core,
                registry,
                _core_hook: Box::default(),
                _registry_hook: Box::default(),
                inner: Box::default(),
            }
        };

        // Before either listener is registered, because a global may be delivered by the first
        // dispatch and binding it needs this.
        session.inner.registry = session.registry;
        let data = ptr::from_mut(session.inner.as_mut()).cast::<c_void>();
        unsafe {
            pw_core_add_listener(
                session.core,
                ptr::from_mut(session._core_hook.as_mut()),
                &raw const CORE_EVENTS,
                data,
            );
            pw_registry_add_listener(
                session.registry,
                ptr::from_mut(session._registry_hook.as_mut()),
                &raw const REGISTRY_EVENTS,
                data,
            );
        }
        Some(session)
    }

    /// Waits for the first enumeration, which is the one reading that cannot come back empty.
    ///
    /// Two questions rather than one. The first sync is answered once the registry has finished
    /// listing what exists — but a listing is only ids and types, so every one of them is bound
    /// while it arrives, and an object describes itself only afterwards. The second round is what
    /// collects those descriptions, and the rounds continue until one binds nothing new.
    ///
    /// Bounded throughout, because a panel opens on a keypress and a server that never answers
    /// must cost a fifth of a second rather than the press.
    pub(crate) fn settle(&mut self) {
        let deadline = Instant::now() + SETTLE_TIMEOUT;
        let mut counted = usize::MAX;
        while Instant::now() < deadline && self.inner.bound.len() != counted {
            counted = self.inner.bound.len();
            self.inner.settled = false;
            unsafe { pw_core_sync(self.core, ID_CORE, 0) };
            while !self.inner.settled && Instant::now() < deadline {
                // Milliseconds rather than zero: a spin over an empty socket would burn the whole
                // budget without ever letting the reply arrive.
                unsafe { pw_loop_iterate(self.loop_, 10) };
            }
        }
    }

    /// Everything one stream published, addressed the way `pactl` addresses it.
    pub(crate) fn identity(&self, sink_input_id: u32) -> Option<Identity> {
        let node = self
            .inner
            .nodes
            .values()
            .find(|record| record.serial == Some(sink_input_id))?;
        let mut identity = node.identity.clone();
        // The client is where a natively-connected program's executable is published; the node
        // that plays its audio only points at it.
        if let Some(client) = node.client.and_then(|id| self.inner.clients.get(&id)) {
            identity.back_with(client);
        }
        (!identity.is_empty()).then_some(identity)
    }
}

impl Drop for StreamIdentities {
    /// Released newest first: a proxy outliving the core it was bound through would be a listener
    /// registered against freed memory.
    fn drop(&mut self) {
        unsafe {
            for bound in self.inner.bound.drain(..).rev() {
                pw_proxy_destroy(bound.proxy);
            }
            pw_proxy_destroy(self.registry);
            pw_core_disconnect(self.core);
            pw_context_destroy(self.context);
            pw_main_loop_destroy(self.main_loop);
        }
    }
}

/// Reads one key out of a properties dictionary.
///
/// `spa_dict_lookup` is the only part of this interface with no exported symbol — it is a `static
/// inline` scan over the item array — so it is that same scan, written here rather than reached
/// for through a C shim that would exist for one loop.
unsafe fn dict_get(props: *const SpaDict, key: &CStr) -> Option<String> {
    if props.is_null() {
        return None;
    }
    let dict = unsafe { &*props };
    if dict.items.is_null() {
        return None;
    }
    let items = unsafe { std::slice::from_raw_parts(dict.items, dict.n_items as usize) };
    items
        .iter()
        .find(|item| !item.key.is_null() && unsafe { CStr::from_ptr(item.key) } == key)
        .and_then(|item| {
            (!item.value.is_null()).then(|| {
                unsafe { CStr::from_ptr(item.value) }
                    .to_string_lossy()
                    .into_owned()
            })
        })
        .filter(|value| !value.is_empty())
}

/// What both a node and a client publish about the program behind them.
unsafe fn read_identity(props: *const SpaDict) -> Identity {
    unsafe {
        Identity {
            name: dict_get(props, c"application.name"),
            binary: dict_get(props, c"application.process.binary"),
            app_id: dict_get(props, c"application.id"),
            // The native spelling, which is hyphenated where the PulseAudio property this shell
            // reads elsewhere is not.
            icon_name: dict_get(props, c"application.icon-name"),
            media: dict_get(props, c"media.name"),
        }
    }
}

unsafe extern "C" fn on_core_done(data: *mut c_void, id: u32, _seq: c_int) {
    if id != ID_CORE {
        return;
    }
    let inner = unsafe { &mut *data.cast::<Inner>() };
    inner.settled = true;
}

/// Binds every node and client the registry announces.
///
/// Both, and unfiltered, because the announcement itself carries almost nothing: a node's global
/// names its serial and its client and not its media class, so whether it is a playing program or
/// a sound card is only knowable after binding it. [`on_node_info`] drops the ones that turn out
/// not to be streams.
unsafe extern "C" fn on_global(
    data: *mut c_void,
    id: u32,
    _permissions: u32,
    type_: *const c_char,
    _version: u32,
    _props: *const SpaDict,
) {
    if type_.is_null() {
        return;
    }
    let type_ = unsafe { CStr::from_ptr(type_) };
    let inner = unsafe { &mut *data.cast::<Inner>() };
    if inner.registry.is_null() {
        return;
    }
    let mut hook = Box::<SpaHook>::default();
    let proxy = unsafe {
        if type_ == NODE_TYPE {
            let proxy = pw_registry_bind(inner.registry, id, NODE_TYPE.as_ptr(), VERSION_NODE, 0);
            if proxy.is_null() {
                return;
            }
            pw_node_add_listener(
                proxy,
                ptr::from_mut(hook.as_mut()),
                &raw const NODE_EVENTS,
                data,
            );
            proxy
        } else if type_ == CLIENT_TYPE {
            let proxy =
                pw_registry_bind(inner.registry, id, CLIENT_TYPE.as_ptr(), VERSION_CLIENT, 0);
            if proxy.is_null() {
                return;
            }
            pw_client_add_listener(
                proxy,
                ptr::from_mut(hook.as_mut()),
                &raw const CLIENT_EVENTS,
                data,
            );
            proxy
        } else {
            return;
        }
    };
    inner.bound.push(Bound {
        id,
        proxy,
        _hook: hook,
    });
}

/// Releases everything a departed global was costing.
///
/// The proxy as well as the record. A panel left open while programs come and go would otherwise
/// accumulate one binding per stream that ever played, none of which describe anything any more.
unsafe extern "C" fn on_global_remove(data: *mut c_void, id: u32) {
    let inner = unsafe { &mut *data.cast::<Inner>() };
    inner.nodes.remove(&id);
    inner.clients.remove(&id);
    if let Some(index) = inner.bound.iter().position(|bound| bound.id == id) {
        let bound = inner.bound.remove(index);
        unsafe { pw_proxy_destroy(bound.proxy) };
    }
}

unsafe extern "C" fn on_node_info(data: *mut c_void, info: *const NodeInfo) {
    if info.is_null() {
        return;
    }
    let info = unsafe { &*info };
    let inner = unsafe { &mut *data.cast::<Inner>() };
    // Every node was bound because the registry would not say which were streams. This is where
    // that is answered, and a sound card is forgotten rather than kept as a row nobody can play.
    let is_stream = unsafe { dict_get(info.props, c"media.class") }
        .is_some_and(|class| class == "Stream/Output/Audio");
    if !is_stream {
        inner.nodes.remove(&info.id);
        return;
    }
    let record = inner.nodes.entry(info.id).or_default();
    unsafe {
        record.serial = dict_get(info.props, c"object.serial").and_then(|v| v.parse().ok());
        record.client = dict_get(info.props, c"client.id").and_then(|v| v.parse().ok());
        record.identity = read_identity(info.props);
    }
}

unsafe extern "C" fn on_client_info(data: *mut c_void, info: *const ClientInfo) {
    if info.is_null() {
        return;
    }
    let info = unsafe { &*info };
    let inner = unsafe { &mut *data.cast::<Inner>() };
    let identity = unsafe { read_identity(info.props) };
    inner.clients.insert(info.id, identity);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a properties dictionary the way the server hands one over, so the scan below reads
    /// real pointers rather than a Rust structure standing in for them.
    fn dict(pairs: &[(&CStr, &CStr)]) -> (Vec<SpaDictItem>, SpaDict) {
        let items: Vec<_> = pairs
            .iter()
            .map(|(key, value)| SpaDictItem {
                key: key.as_ptr(),
                value: value.as_ptr(),
            })
            .collect();
        let dict = SpaDict {
            flags: 0,
            n_items: items.len() as u32,
            items: items.as_ptr(),
        };
        (items, dict)
    }

    /// `spa_dict_lookup` is the one part of this interface with no symbol to link, so its
    /// replacement is the one part that has to be checked rather than trusted.
    #[test]
    fn a_property_scan_reads_what_is_there_and_invents_nothing() {
        let (_items, props) = dict(&[
            (c"application.name", c"SDL Application"),
            (c"application.process.binary", c"dota2"),
            // A key the server published with nothing behind it. Absent and empty are the same
            // answer to a lookup, because a row cannot be drawn from either.
            (c"application.id", c""),
        ]);
        let props = &raw const props;

        assert_eq!(
            unsafe { dict_get(props, c"application.process.binary") },
            Some("dota2".to_owned()),
        );
        assert_eq!(unsafe { dict_get(props, c"application.id") }, None);
        assert_eq!(unsafe { dict_get(props, c"media.name") }, None);
        // A prefix of a real key is not that key.
        assert_eq!(unsafe { dict_get(props, c"application") }, None);
    }

    /// The server is allowed to hand over nothing, and a scan of nothing must not read it.
    #[test]
    fn an_absent_dictionary_is_answered_rather_than_walked() {
        assert_eq!(unsafe { dict_get(ptr::null(), c"application.name") }, None);
        let empty = SpaDict {
            flags: 0,
            n_items: 0,
            items: ptr::null(),
        };
        assert_eq!(
            unsafe { dict_get(&raw const empty, c"application.name") },
            None
        );
    }

    /// The whole point of keeping both objects: the node is the stream, the client is the program.
    #[test]
    fn a_clients_answer_fills_the_nodes_gaps_and_overrules_none_of_it() {
        let mut node = Identity {
            name: Some("SDL Application".to_owned()),
            icon_name: Some("applications-games".to_owned()),
            ..Identity::default()
        };
        let client = Identity {
            // The client's name is the same reduced one, and must not be preferred over the
            // node's just because it arrived second.
            name: Some("something else".to_owned()),
            binary: Some("dota2".to_owned()),
            ..Identity::default()
        };

        node.back_with(&client);

        assert_eq!(node.name.as_deref(), Some("SDL Application"));
        assert_eq!(node.binary.as_deref(), Some("dota2"));
        assert_eq!(node.icon_name.as_deref(), Some("applications-games"));
        assert_eq!(node.app_id, None, "neither of them said one");
    }

    /// An answer with nothing in it would shadow the reading it was meant to improve on.
    #[test]
    fn an_empty_answer_is_not_an_answer() {
        assert!(Identity::default().is_empty());
        assert!(
            !Identity {
                binary: Some("dota2".to_owned()),
                ..Identity::default()
            }
            .is_empty()
        );
    }
}
