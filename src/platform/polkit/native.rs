//! All native objects and callback storage are constructed and destroyed on this thread.
mod enrichment;
use super::ffi::*;
use super::{Command, Event, Outcome, PromptId, RequestId, Response, SessionId, Shared, Status};
use crate::features::authentication::{
    EVENT_LIMIT, IDENTITY_LIMIT, Identity, Request, TEXT_LIMIT, Text,
};
use crate::platform::{glib_context::GlibContext, secret::Secret};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_char, c_int},
    ptr,
    rc::Rc,
    sync::{
        OnceLock,
        atomic::Ordering,
        mpsc::{Receiver, SyncSender},
    },
};

const OWNER_KEY: &CStr = c"rhyven-auth-owner";
const COOKIE_LIMIT: usize = 1024;
const DETAIL_LIMIT: usize = 32;

struct Object(Ptr);
impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: each Object represents exactly one owned GObject reference on this thread.
        unsafe { g_object_unref(self.0) };
    }
}

/// Returning consumes the task, ensuring every accepted and rejected initiation completes once.
struct Task(Object);
impl Task {
    fn complete(self, outcome: Outcome) {
        // SAFETY: a live GTask receives exactly one result. Error text is fixed, never a cookie.
        unsafe {
            match outcome {
                Outcome::Authenticated => g_task_return_boolean(self.0.0, 1),
                Outcome::Cancelled | Outcome::Failed | Outcome::ResourceLimit => {
                    let code = if outcome == Outcome::Cancelled { 1 } else { 0 };
                    let error = g_error_new_literal(
                        polkit_error_quark(),
                        code,
                        c"authentication request ended".as_ptr(),
                    );
                    g_task_return_error(self.0.0, error);
                }
            }
        }
    }
}

struct Active {
    request: Request,
    identities: Vec<(Identity, Object)>,
    cookie: Secret,
    task: Task,
    cancellable: Option<Object>,
    generation: u64,
    event_count: Rc<Cell<usize>>,
    session: Option<Session>,
}

struct Session {
    object: Object,
    signals: Box<Signals>,
}
impl Session {
    fn cancel(self) {
        // SAFETY: session is live and only used on this thread. Completion may be synchronous,
        // so callback storage remains alive through cancel and the final unref.
        unsafe { polkit_agent_session_cancel(self.object.0) };
        drop(self);
    }
}
// Fields drop in declaration order: native object (and callbacks) before signal storage.
struct Signals {
    id: SessionId,
    sender: SyncSender<Event>,
    shared: *const Shared,
    count: Rc<Cell<usize>>,
    next_prompt: Cell<u64>,
    prompt: Cell<Option<PromptId>>,
    completed: Cell<Option<bool>>,
    invalid: Cell<bool>,
    response_submitted: Cell<bool>,
}
impl Signals {
    fn publish(&self, event: Event) {
        if self.count.get() >= EVENT_LIMIT || self.sender.try_send(event).is_err() {
            self.invalid.set(true);
        } else {
            self.count.set(self.count.get() + 1);
        }
        // SAFETY: Shared is owned by the worker's Arc until all Sessions are destroyed.
        unsafe { &*self.shared }.wake.signal();
    }
}

struct Owner<'a> {
    shared: &'a Shared,
    sender: SyncSender<Event>,
    next_request: Cell<u64>,
    busy: Cell<bool>,
    incoming: RefCell<Option<Active>>,
    pending_tasks: Cell<usize>,
    closing: Cell<bool>,
}

/// # Safety
/// A non-null pointer must address a NUL-terminated allocation readable through its
/// terminator and immutable throughout `consume`. The limit does not validate pointers.
/// The higher-ranked borrow cannot escape into the result or captured safe state.
unsafe fn bounded<R>(
    value: *const c_char,
    limit: usize,
    consume: impl for<'a> FnOnce(&'a str) -> R,
) -> Option<R> {
    if value.is_null() {
        return None;
    }
    for len in 0..=limit {
        // SAFETY: read only through the first terminator; native strings are valid until it.
        if unsafe { value.add(len).read() } == 0 {
            // SAFETY: all len preceding bytes were readable and the caller holds their owner.
            return std::str::from_utf8(unsafe { std::slice::from_raw_parts(value.cast(), len) })
                .ok()
                .map(consume);
        }
    }
    None
}

fn query(id: usize) -> TypeQuery {
    let mut result = TypeQuery {
        type_id: 0,
        name: ptr::null(),
        class_size: 0,
        instance_size: 0,
    };
    // SAFETY: initialized writable query for a registered native GType.
    unsafe { g_type_query(id, &mut result) };
    result
}

unsafe extern "C" fn class_init(class: Ptr, _: Ptr) {
    // SAFETY: PolkitAgentListenerClass embeds GObjectClass first, followed by its two public
    // vfuncs. Query the parent size instead of duplicating its private fields or padding.
    let base = query(unsafe { g_object_get_type() });
    unsafe {
        class
            .cast::<u8>()
            .add(base.class_size as usize)
            .cast::<Vfuncs>()
            .write(Vfuncs {
                initiate: Some(initiate),
                finish: Some(finish),
            })
    };
}

fn listener_type() -> usize {
    // An immutable process-wide type ID, not mutable authentication/session state.
    static TYPE: OnceLock<usize> = OnceLock::new();
    *TYPE.get_or_init(|| {
        // SAFETY: native type registration and queried sizes. The subclass adds no instance data.
        let parent = unsafe { polkit_agent_listener_get_type() };
        let layout = query(parent);
        unsafe {
            g_type_register_static_simple(
                parent,
                c"RhyvenAuthenticationListener".as_ptr(),
                layout.class_size,
                Some(class_init),
                layout.instance_size,
                None,
                0,
            )
        }
    })
}

unsafe extern "C" fn finish(listener: Ptr, result: Ptr, error: *mut Ptr) -> c_int {
    // SAFETY: native callback arguments are borrowed for this call; reject a foreign result.
    if unsafe { g_task_is_valid(result, listener) } == 0 {
        return 0;
    }
    let owner = unsafe { g_object_get_data(listener, OWNER_KEY.as_ptr()) }.cast::<Owner<'_>>();
    if !owner.is_null() {
        // SAFETY: the worker retains Owner until every task's finish callback ran.
        let owner = unsafe { &*owner };
        owner
            .pending_tasks
            .set(owner.pending_tasks.get().saturating_sub(1));
    }
    // SAFETY: validated GTask, writable GError out-pointer supplied by the native caller.
    unsafe { g_task_propagate_boolean(result, error) }
}

unsafe extern "C" fn initiate(
    listener: Ptr,
    action: *const c_char,
    message: *const c_char,
    icon: *const c_char,
    details: Ptr,
    cookie: *const c_char,
    identities: *mut List,
    cancellable: Ptr,
    callback: Ready,
    user_data: Ptr,
) {
    // SAFETY: listener is our subclass, with worker-owned callback data installed before export.
    let raw = unsafe { g_object_get_data(listener, OWNER_KEY.as_ptr()) }.cast::<Owner<'_>>();
    if raw.is_null() {
        return;
    } // Cannot occur for an exported listener.
    let owner = unsafe { &*raw };
    // SAFETY: GTask retains source and cancellable and dispatches completion on this context.
    let task = Task(Object(unsafe {
        g_task_new(listener, cancellable, callback, user_data)
    }));
    owner
        .pending_tasks
        .set(owner.pending_tasks.get().saturating_add(1));
    if owner.closing.get() || owner.busy.get() || owner.pending_tasks.get() > EVENT_LIMIT {
        if owner.pending_tasks.get() > EVENT_LIMIT {
            owner.closing.set(true);
            owner.shared.status(Status::Overloaded);
        }
        task.complete(Outcome::Failed);
        return;
    }
    let Some(id) = owner.next_request.get().checked_add(1) else {
        task.complete(Outcome::Failed);
        return;
    };
    // SAFETY: native metadata and identities remain borrowed for this invocation only.
    let parsed = unsafe {
        decode(
            RequestId(id),
            action,
            message,
            icon,
            details,
            cookie,
            identities,
        )
    };
    let Some((request, identities, cookie)) = parsed else {
        task.complete(Outcome::Failed);
        return;
    };
    if !cancellable.is_null() && unsafe { g_cancellable_is_cancelled(cancellable) } != 0 {
        task.complete(Outcome::Cancelled);
        return;
    }
    let Ok(mut slot) = owner.incoming.try_borrow_mut() else {
        task.complete(Outcome::Failed);
        return;
    };
    owner.next_request.set(id);
    owner.busy.set(true);
    *slot = Some(Active {
        request,
        identities,
        cookie,
        task,
        // SAFETY: retain the cancellable beyond the native callback's borrow.
        cancellable: (!cancellable.is_null()).then(|| Object(unsafe { g_object_ref(cancellable) })),
        generation: 0,
        event_count: Rc::new(Cell::new(0)),
        session: None,
    });
}

type Decoded = (Request, Vec<(Identity, Object)>, Secret);
unsafe fn decode(
    id: RequestId,
    action: *const c_char,
    message: *const c_char,
    icon: *const c_char,
    details: Ptr,
    cookie: *const c_char,
    mut list: *mut List,
) -> Option<Decoded> {
    // SAFETY: all values are borrowed native callback arguments. Nothing is retained unchecked.
    let (action, message, cookie) = unsafe {
        (
            bounded(action, 512, Text::new)??,
            bounded(message, TEXT_LIMIT, Text::new)??,
            bounded(cookie, COOKIE_LIMIT, |cookie| {
                if cookie.is_empty() || cookie.chars().any(char::is_control) {
                    return None;
                }
                let mut protected = Secret::protected()?;
                for ch in cookie.chars() {
                    if !protected.push_char(ch) {
                        return None;
                    }
                }
                Some(protected)
            })??,
        )
    };
    if !icon.is_null() {
        unsafe { bounded(icon, 512, |_| ()) }?;
    }
    if !details.is_null() {
        // SAFETY: PolkitDetails is provided by the native listener and returns owned strv keys.
        let keys = unsafe { polkit_details_get_keys(details) };
        let valid = (|| {
            if keys.is_null() {
                return Some(());
            }
            for index in 0..=DETAIL_LIMIT {
                // SAFETY: stop at the first strv terminator; cap processing before any retention.
                let key = unsafe { *keys.add(index) };
                if key.is_null() {
                    return Some(());
                }
                if index == DETAIL_LIMIT {
                    return None;
                }
                unsafe { bounded(key, 512, |_| ()) }?;
                unsafe { bounded(polkit_details_lookup(details, key), TEXT_LIMIT, |_| ()) }?;
            }
            None
        })()
        .is_some();
        // SAFETY: release the entire native-owned strv even when admission was refused.
        unsafe { g_strfreev(keys) };
        if !valid {
            return None;
        }
    }
    let mut kept = Vec::new();
    while !list.is_null() {
        if kept.len() == IDENTITY_LIMIT {
            return None;
        }
        // SAFETY: native callback gives a live GList of identity objects.
        let identity = unsafe { (*list).data };
        if identity.is_null()
            || unsafe { g_type_check_instance_is_a(identity, polkit_unix_user_get_type()) } == 0
        {
            return None;
        }
        let uid = u32::try_from(unsafe { polkit_unix_user_get_uid(identity) }).ok()?;
        // SAFETY: take our own reference only after the type/uid checks.
        kept.push((Identity(uid), Object(unsafe { g_object_ref(identity) })));
        list = unsafe { (*list).next };
    }
    let request = Request::new(
        id,
        action,
        message,
        kept.iter().map(|(id, _)| *id).collect(),
    )?;
    Some((request, kept, cookie))
}

unsafe extern "C" fn request_signal(_: Ptr, text: *const c_char, echo: c_int, data: Ptr) {
    // SAFETY: data is the stable Signals allocation owned through native session destruction.
    let signals = unsafe { &*data.cast::<Signals>() };
    if signals.completed.get().is_some() || signals.prompt.get().is_some() {
        signals.invalid.set(true);
        return;
    }
    let Some(text) = (unsafe { bounded(text, TEXT_LIMIT, Text::new) }).flatten() else {
        signals.invalid.set(true);
        return;
    };
    let Some(generation) = signals.next_prompt.get().checked_add(1) else {
        signals.invalid.set(true);
        return;
    };
    let id = PromptId {
        session: signals.id,
        generation,
    };
    signals.next_prompt.set(generation);
    signals.prompt.set(Some(id));
    signals.publish(Event::Prompt {
        id,
        text,
        echo: echo != 0,
    });
}
unsafe extern "C" fn info_signal(_: Ptr, text: *const c_char, data: Ptr) {
    // SAFETY: same lifetime as request_signal.
    unsafe { notice(text, data, false) };
}
unsafe extern "C" fn error_signal(_: Ptr, text: *const c_char, data: Ptr) {
    // SAFETY: same lifetime as request_signal.
    unsafe { notice(text, data, true) };
}
unsafe fn notice(text: *const c_char, data: Ptr, error: bool) {
    // SAFETY: native signal data and string remain valid for this invocation.
    let signals = unsafe { &*data.cast::<Signals>() };
    let Some(text) = (unsafe { bounded(text, TEXT_LIMIT, Text::new) }).flatten() else {
        signals.invalid.set(true);
        return;
    };
    signals.publish(Event::Notice {
        session: signals.id,
        error,
        text,
    });
}
unsafe extern "C" fn completed_signal(_: Ptr, success: c_int, data: Ptr) {
    // SAFETY: callback storage outlives session. Never unref from inside this signal: native
    // io_watch_have_data can still examine the session after emitting completed.
    let signals = unsafe { &*data.cast::<Signals>() };
    if signals.completed.get().is_none() {
        signals.completed.set(Some(success != 0));
    }
}

fn connect_session(session: Ptr, signals: &mut Signals) {
    let data = (signals as *mut Signals).cast();
    // SAFETY: GLib erases callback types. Each conversion matches its documented signal ABI;
    // the signal data remains valid until after the object has been unreferenced.
    unsafe {
        g_signal_connect_data(
            session,
            c"request".as_ptr(),
            Some(std::mem::transmute::<
                unsafe extern "C" fn(Ptr, *const c_char, c_int, Ptr),
                unsafe extern "C" fn(),
            >(request_signal)),
            data,
            None,
            0,
        );
        for (name, callback) in [
            (
                c"show-info",
                info_signal as unsafe extern "C" fn(Ptr, *const c_char, Ptr),
            ),
            (c"show-error", error_signal),
        ] {
            g_signal_connect_data(
                session,
                name.as_ptr(),
                Some(std::mem::transmute::<
                    unsafe extern "C" fn(Ptr, *const c_char, Ptr),
                    unsafe extern "C" fn(),
                >(callback)),
                data,
                None,
                0,
            );
        }
        g_signal_connect_data(
            session,
            c"completed".as_ptr(),
            Some(std::mem::transmute::<
                unsafe extern "C" fn(Ptr, c_int, Ptr),
                unsafe extern "C" fn(),
            >(completed_signal)),
            data,
            None,
            0,
        );
    }
}

/// Only initiation is substituted by local native-object tests; ownership and IDs are real.
fn select_with(
    active: &mut Active,
    id: SessionId,
    identity: Identity,
    owner: &Owner<'_>,
    initiate: impl FnOnce(Ptr),
) -> bool {
    if request_cancelled(active, owner)
        || active.event_count.get() >= EVENT_LIMIT
        || id.request != active.request.id
        || active.generation.checked_add(1) != Some(id.generation)
    {
        return false;
    }
    let Some((_, offered)) = active.identities.iter().find(|(uid, _)| *uid == identity) else {
        return false;
    };
    if let Some(old) = active.session.take() {
        old.cancel();
    }
    let Some(cookie) = active.cookie.as_cstr() else {
        return false;
    };
    // SAFETY: both offered identity and cookie borrow are live, checked, and thread-local.
    let raw = unsafe { polkit_agent_session_new(offered.0, cookie.as_ptr()) };
    if raw.is_null() {
        owner.closing.set(true);
        owner.shared.status(Status::Failed);
        return false;
    }
    let mut session = Session {
        object: Object(raw),
        signals: Box::new(Signals {
            id,
            sender: owner.sender.clone(),
            shared: owner.shared,
            count: Rc::clone(&active.event_count),
            next_prompt: Cell::new(0),
            prompt: Cell::new(None),
            completed: Cell::new(None),
            invalid: Cell::new(false),
            response_submitted: Cell::new(false),
        }),
    };
    connect_session(raw, &mut session.signals);
    active.generation = id.generation;
    active.session = Some(session);
    if request_cancelled(active, owner) {
        return false;
    }
    initiate(raw);
    true
}

fn request_cancelled(active: &Active, owner: &Owner<'_>) -> bool {
    owner.closing.get()
        || owner.shared.stop.load(Ordering::Acquire)
        || owner.shared.cancel.load(Ordering::Acquire) == active.request.id.0
        || active.cancellable.as_ref().is_some_and(|c| {
            // SAFETY: the worker owns this retained native cancellable.
            (unsafe { g_cancellable_is_cancelled(c.0) }) != 0
        })
}

/// Called outside signal dispatch. A failed session is retired, not the outer request.
fn advance_attempt(active: &mut Active, owner: &Owner<'_>) -> Option<Outcome> {
    if request_cancelled(active, owner) {
        return Some(Outcome::Cancelled);
    }
    if active.session.is_none() && active.event_count.get() >= EVENT_LIMIT {
        return Some(Outcome::ResourceLimit);
    }
    let session = active.session.as_ref()?;
    if session.signals.invalid.get() {
        return Some(if active.event_count.get() >= EVENT_LIMIT {
            Outcome::ResourceLimit
        } else {
            Outcome::Failed
        });
    }
    match session.signals.completed.get()? {
        true => Some(Outcome::Authenticated),
        false => {
            session.signals.publish(Event::AttemptFailed {
                session: session.signals.id,
                response_submitted: session.signals.response_submitted.get(),
            });
            let failed_delivery =
                session.signals.invalid.get() || session.signals.count.get() >= EVENT_LIMIT;
            // Final unref happens after the callback returned. Task/cookie/cancellable/identities
            // and the request-wide event counter stay owned until a genuine outer terminal.
            drop(active.session.take());
            failed_delivery.then_some(Outcome::ResourceLimit)
        }
    }
}

fn respond_with(
    active: &mut Active,
    prompt: PromptId,
    response: Response,
    send: impl FnOnce(Ptr, *const c_char),
) {
    let Some(session) = &active.session else {
        return;
    };
    if session.signals.prompt.get() != Some(prompt) || session.signals.completed.get().is_some() {
        return;
    }
    let Some(value) = response.secret.as_cstr() else {
        return;
    };
    session.signals.prompt.set(None);
    send(session.object.0, value.as_ptr());
    // Completion may have been emitted synchronously; the owner examines it only after return.
    session.signals.response_submitted.set(true);
    // Response is wiped on drop, including stale/refused commands.
}

unsafe extern "C" fn authority_changed(_: Ptr, _: Ptr, data: Ptr) {
    // SAFETY: observer is disconnected before Owner is destroyed.
    let owner = unsafe { &*data.cast::<Owner<'_>>() };
    owner.closing.set(true);
    owner.shared.status(Status::AuthorityLost);
}
unsafe extern "C" fn input_ready(_: c_int, _: u32, _: Ptr) -> c_int {
    1
}

pub(super) fn run(
    shared: &Shared,
    commands: Receiver<Command>,
    sender: SyncSender<Event>,
    terminal: SyncSender<(RequestId, Outcome)>,
    extra: SyncSender<crate::features::authentication::enrichment::Enrichment>,
) {
    let Some(context) = GlibContext::new() else {
        shared.status(Status::Failed);
        return;
    };
    context.with_thread_default(|| {
        let owner = Owner {
            shared,
            sender,
            next_request: Cell::new(0),
            busy: Cell::new(false),
            incoming: RefCell::new(None),
            pending_tasks: Cell::new(0),
            closing: Cell::new(false),
        };
        // SAFETY: native objects are allocated and retained in this scope on this thread only.
        let listener = Object(unsafe { g_object_new(listener_type(), ptr::null::<c_char>()) });
        let data = (&owner as *const Owner<'_>).cast_mut().cast();
        unsafe { g_object_set_data(listener.0, OWNER_KEY.as_ptr(), data) };
        let mut error = ptr::null_mut();
        // Session subject is derived from this PID, never widened to a user subject.
        let pid = match c_int::try_from(std::process::id()) {
            Ok(pid) => pid,
            Err(_) => {
                shared.status(Status::Failed);
                return;
            }
        };
        let subject =
            unsafe { polkit_unix_session_new_for_process_sync(pid, ptr::null_mut(), &mut error) };
        if subject.is_null() {
            free_error(error);
            shared.status(Status::Failed);
            return;
        }
        let subject = Object(subject);
        let authority = unsafe { polkit_authority_get_sync(ptr::null_mut(), &mut error) };
        if authority.is_null() {
            free_error(error);
            shared.status(Status::Failed);
            return;
        }
        let authority = Object(authority);
        // SAFETY: observer signature is notify(object, pspec, data); only public signal API used.
        let observer = unsafe {
            g_signal_connect_data(
                authority.0,
                c"notify::owner".as_ptr(),
                Some(std::mem::transmute::<
                    unsafe extern "C" fn(Ptr, Ptr, Ptr),
                    unsafe extern "C" fn(),
                >(authority_changed)),
                data,
                None,
                0,
            )
        };
        let registration = unsafe {
            polkit_agent_listener_register(
                listener.0,
                0,
                subject.0,
                c"/org/rhyven/AuthenticationAgent".as_ptr(),
                ptr::null_mut(),
                &mut error,
            )
        };
        if registration.is_null() {
            free_error(error);
            unsafe { g_signal_handler_disconnect(authority.0, observer) };
            shared.status(Status::Failed);
            return;
        }
        let authority_owner = unsafe { polkit_authority_get_owner(authority.0) };
        if authority_owner.is_null() {
            owner.closing.set(true);
            shared.status(Status::AuthorityLost);
        }
        unsafe { g_free(authority_owner.cast()) };
        // The command eventfd joins the private context; no repeated timer or spin poll.
        let source = unsafe { g_unix_fd_source_new(shared.input.as_raw_fd(), 1) };
        unsafe {
            g_source_set_callback(
                source,
                Some(std::mem::transmute::<
                    unsafe extern "C" fn(c_int, u32, Ptr) -> c_int,
                    unsafe extern "C" fn(Ptr) -> c_int,
                >(input_ready)),
                ptr::null_mut(),
                None,
            );
            g_source_attach(source, context.as_ptr());
        }
        if !owner.closing.get() {
            shared.status(Status::Ready);
        }
        let mut scheduling = Scheduling::default();
        let mut enrichment = enrichment::Enricher::new(extra);
        loop {
            let turn = scheduling.turn(
                &owner,
                &commands,
                &terminal,
                |raw| {
                    // SAFETY: the selected session and callback storage remain owner-thread local.
                    unsafe { polkit_agent_session_initiate(raw) };
                },
                |raw, value| {
                    // SAFETY: one-use prompt and protected NUL-terminated response borrow.
                    unsafe { polkit_agent_session_response(raw, value) };
                },
            );
            let request = scheduling
                .active
                .as_ref()
                .filter(|request| !request_cancelled(request, &owner))
                .map(|request| &request.request);
            enrichment.poll(request, authority.0, &context, shared);
            match turn {
                Turn::Stop => break,
                Turn::Again => continue,
                Turn::Dispatch => {
                    context.iterate();
                }
                // SAFETY: private context with command eventfd attached for cancellation.
                Turn::Wait => {
                    unsafe { g_main_context_iteration(context.as_ptr(), 1) };
                }
            }
        }
        enrichment.cancel();
        // Complete GTasks before unregistering; their native finish callback still uses Owner.
        while owner.pending_tasks.get() != 0 || enrichment.pending() {
            unsafe { g_main_context_iteration(context.as_ptr(), 1) };
        }
        // SAFETY: stop source/observer before freeing registration and callback data. The native
        // unregister can block, but the UI only holds Arc<Shared> and can time out safely.
        unsafe {
            g_source_destroy(source);
            g_source_unref(source);
            g_signal_handler_disconnect(authority.0, observer);
            polkit_agent_listener_unregister(registration);
            g_object_set_data(listener.0, OWNER_KEY.as_ptr(), ptr::null_mut());
        }
        if shared.status.load(Ordering::Acquire) == Status::Ready as u8 {
            shared.status(Status::Stopped);
        }
    });
}

#[derive(Default)]
struct Scheduling {
    active: Option<Active>,
    awaiting_ack: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Turn {
    Stop,
    Again,
    Dispatch,
    Wait,
}

impl Scheduling {
    /// One production owner turn. Only native initiation/response I/O vary in local tests;
    /// admission, command routing, synchronous signal reduction, cleanup and ack fencing do not.
    fn turn(
        &mut self,
        owner: &Owner<'_>,
        commands: &Receiver<Command>,
        terminal: &SyncSender<(RequestId, Outcome)>,
        initiate: impl FnOnce(Ptr),
        send: impl FnOnce(Ptr, *const c_char),
    ) -> Turn {
        let shared = owner.shared;
        shared.input.drain();
        if shared.stop.load(Ordering::Acquire) {
            owner.closing.set(true);
        }
        if self.active.is_none() {
            self.active = owner.incoming.borrow_mut().take();
            if let Some(request) = &self.active {
                if owner
                    .sender
                    .try_send(Event::Request(request.request.clone()))
                    .is_err()
                {
                    owner.closing.set(true);
                    shared.status(Status::Overloaded);
                }
                shared.wake.signal();
            }
        }
        if self.awaiting_ack != 0
            && shared.acknowledged.load(Ordering::Acquire) == self.awaiting_ack
        {
            self.awaiting_ack = 0;
            owner.busy.set(false);
        }
        let mut outcome = None;
        let consumed;
        if let Some(request) = &mut self.active {
            outcome = advance_attempt(request, owner);
            if outcome.is_none()
                && let Ok(command) = commands.try_recv()
            {
                match command {
                    Command::Select { session, identity } => {
                        select_with(request, session, identity, owner, initiate);
                    }
                    Command::Respond { prompt, response } => {
                        respond_with(request, prompt, response, send)
                    }
                }
                consumed = true;
            } else {
                consumed = false;
            }
        } else {
            // Stale protected responses are dropped even while awaiting terminal acknowledgement.
            consumed = commands.try_recv().is_ok();
        }
        if consumed {
            shared.wake.signal();
        }
        if let Some(outcome) = outcome
            && let Some(mut request) = self.active.take()
        {
            if let Some(session) = request.session.take() {
                session.cancel();
            }
            self.awaiting_ack = request.request.id.0;
            request.task.complete(outcome);
            if terminal.try_send((request.request.id, outcome)).is_err() {
                owner.closing.set(true);
                shared.status(Status::Overloaded);
            }
            shared.wake.signal();
        }
        if owner.closing.get() && self.active.is_none() {
            return Turn::Stop;
        }
        if owner.closing.get()
            || self
                .active
                .as_ref()
                .and_then(|a| a.session.as_ref())
                .is_some_and(|s| s.signals.completed.get().is_some() || s.signals.invalid.get())
        {
            return Turn::Again;
        }
        // A consumed command buys one nonblocking GLib dispatch and another turn. Coalesced
        // eventfd writes cannot strand the next queued command, and an empty queue never spins.
        if consumed { Turn::Dispatch } else { Turn::Wait }
    }
}

fn free_error(error: Ptr) {
    if !error.is_null() {
        // SAFETY: transfer-full error from the preceding failed native call; never log its text.
        unsafe { g_error_free(error.cast()) };
    }
}

#[cfg(test)]
mod tests;
