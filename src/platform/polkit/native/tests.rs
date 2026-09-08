//! Native object and async-finish seams only: never register or initiate an authentication helper.
use super::*;
use crate::platform::wake::WakeChannel;
use std::sync::{
    atomic::{AtomicBool, AtomicU8, AtomicU64},
    mpsc,
};

unsafe extern "C" {
    fn polkit_unix_user_new(uid: c_int) -> Ptr;
    fn g_cancellable_new() -> Ptr;
    fn g_cancellable_cancel(cancellable: Ptr);
    fn g_signal_emit_by_name(instance: Ptr, signal: *const c_char, ...);
}

mod scheduling;

fn shared() -> Shared {
    Shared {
        wake: WakeChannel::new().unwrap(),
        input: WakeChannel::new().unwrap(),
        stop: AtomicBool::new(false),
        finished: AtomicBool::new(false),
        cancel: AtomicU64::new(0),
        acknowledged: AtomicU64::new(0),
        status: AtomicU8::new(Status::Starting as u8),
    }
}

#[test]
fn authority_notification_closes_admission_and_publishes_loss_without_registration() {
    let shared = shared();
    let (sender, _events) = mpsc::sync_channel(1);
    let owner = Owner {
        shared: &shared,
        sender,
        next_request: Cell::new(0),
        busy: Cell::new(false),
        incoming: RefCell::new(None),
        pending_tasks: Cell::new(0),
        closing: Cell::new(false),
    };
    // SAFETY: actual callback data stays alive; the unused native arguments are null.
    unsafe {
        authority_changed(
            ptr::null_mut(),
            ptr::null_mut(),
            (&owner as *const Owner<'_>).cast_mut().cast(),
        )
    };
    assert!(owner.closing.get());
    assert_eq!(
        Status::decode(shared.status.load(Ordering::Acquire)),
        Status::AuthorityLost
    );
    assert!(owner.incoming.borrow().is_none());
}

#[derive(Default)]
struct Results {
    calls: Cell<usize>,
    accepted: Cell<usize>,
}
unsafe extern "C" fn ready(source: Ptr, result: Ptr, data: Ptr) {
    // SAFETY: Results is kept alive until the private context drained all tasks.
    let results = unsafe { &*data.cast::<Results>() };
    let mut error = ptr::null_mut();
    // SAFETY: this callback receives precisely the source/result of our listener's GTask.
    let succeeded = unsafe { finish(source, result, &mut error) } != 0;
    free_error(error);
    results.calls.set(results.calls.get() + 1);
    results
        .accepted
        .set(results.accepted.get() + usize::from(succeeded));
}

#[test]
fn native_listener_finishes_busy_and_cancelled_requests_exactly_once_without_registration() {
    let context = GlibContext::new().unwrap();
    context.with_thread_default(|| {
        let shared = shared();
        let (sender, _events) = mpsc::sync_channel(16);
        let owner = Owner {
            shared: &shared,
            sender,
            next_request: Cell::new(0),
            busy: Cell::new(false),
            incoming: RefCell::new(None),
            pending_tasks: Cell::new(0),
            closing: Cell::new(false),
        };
        let results = Results::default();
        // SAFETY: only local native allocations; no session initiate, authority, or bus calls.
        let listener = Object(unsafe { g_object_new(listener_type(), ptr::null::<c_char>()) });
        let identity = Object(unsafe { polkit_unix_user_new(0) });
        let cancellable = Object(unsafe { g_cancellable_new() });
        let mut list = List {
            data: identity.0,
            next: ptr::null_mut(),
            prev: ptr::null_mut(),
        };
        unsafe {
            g_object_set_data(
                listener.0,
                OWNER_KEY.as_ptr(),
                (&owner as *const Owner<'_>).cast_mut().cast(),
            )
        };
        for _ in 0..2 {
            unsafe {
                initiate(
                    listener.0,
                    c"org.example.test".as_ptr(),
                    c"Test".as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    c"synthetic-cookie".as_ptr(),
                    &mut list,
                    cancellable.0,
                    Some(ready),
                    (&results as *const Results).cast_mut().cast(),
                )
            };
        }
        assert_eq!(owner.pending_tasks.get(), 2);
        let request = owner.incoming.borrow_mut().take().unwrap();
        assert!(request.session.is_none());
        unsafe { g_cancellable_cancel(cancellable.0) };
        request.task.complete(Outcome::Cancelled);
        for _ in 0..8 {
            context.iterate();
        }
        assert_eq!(owner.pending_tasks.get(), 0);
        assert_eq!(results.calls.get(), 2);
        assert_eq!(results.accepted.get(), 0);
        for _ in 0..8 {
            context.iterate();
        }
        assert_eq!(results.calls.get(), 2);
        unsafe { g_object_set_data(listener.0, OWNER_KEY.as_ptr(), ptr::null_mut()) };
    });
}

#[test]
fn real_native_signals_keep_terminal_state_when_event_queue_is_full() {
    let shared = shared();
    let (sender, events) = mpsc::sync_channel(1);
    let id = SessionId {
        request: RequestId(1),
        generation: 1,
    };
    let mut signals = Box::new(Signals {
        id,
        sender,
        shared: &shared,
        count: Rc::new(Cell::new(0)),
        next_prompt: Cell::new(0),
        prompt: Cell::new(None),
        completed: Cell::new(None),
        invalid: Cell::new(false),
        response_submitted: Cell::new(false),
    });
    // SAFETY: create a session only; never invoke initiate, so it cannot start a helper.
    let identity = Object(unsafe { polkit_unix_user_new(0) });
    let object =
        Object(unsafe { polkit_agent_session_new(identity.0, c"synthetic-cookie".as_ptr()) });
    connect_session(object.0, &mut signals);
    let original = std::ffi::CString::new("Actual prompt").unwrap();
    unsafe {
        g_signal_emit_by_name(object.0, c"request".as_ptr(), original.as_ptr(), 1 as c_int);
        g_signal_emit_by_name(object.0, c"show-info".as_ptr(), c"Queue is full".as_ptr());
        g_signal_emit_by_name(object.0, c"completed".as_ptr(), 0 as c_int);
    }
    drop(original);
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::Prompt { echo: true, text, .. } if text.as_str() == "Actual prompt"
    ));
    assert!(signals.invalid.get());
    assert_eq!(signals.completed.get(), Some(false));
    drop(object); // Native object is always destroyed before its callback storage.
}

#[test]
fn failed_outer_task_finishes_once_without_a_live_retry_capability() {
    let context = GlibContext::new().unwrap();
    context.with_thread_default(|| {
        let results = Results::default();
        // SAFETY: local listener/task allocation only, no registration, session or helper.
        let listener = Object(unsafe { g_object_new(listener_type(), ptr::null::<c_char>()) });
        // SAFETY: listener and callback storage outlive all private-context task dispatch.
        let task = Task(Object(unsafe {
            g_task_new(
                listener.0,
                ptr::null_mut(),
                Some(ready),
                (&results as *const Results).cast_mut().cast(),
            )
        }));
        task.complete(Outcome::Failed); // Consumes the task; UI dismissal cannot complete it again.
        for _ in 0..8 {
            context.iterate();
        }
        assert_eq!(results.calls.get(), 1);
        assert_eq!(results.accepted.get(), 0);
        for _ in 0..8 {
            context.iterate();
        }
        assert_eq!(results.calls.get(), 1);
    });
}

#[test]
fn failed_session_keeps_outer_task_pending_until_manual_retry_or_real_terminal() {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Ending {
        RetryAuthenticated,
        UiCancelled,
        RetryCancelled,
        AuthorityLost,
        EventLimit,
    }
    for ending in [
        Ending::RetryAuthenticated,
        Ending::UiCancelled,
        Ending::RetryCancelled,
        Ending::AuthorityLost,
        Ending::EventLimit,
    ] {
        let context = GlibContext::new().unwrap();
        context.with_thread_default(|| {
            let shared = shared();
            let (sender, events) = mpsc::sync_channel(16);
            let owner = Owner { shared: &shared, sender, next_request: Cell::new(0), busy: Cell::new(false), incoming: RefCell::new(None), pending_tasks: Cell::new(0), closing: Cell::new(false) };
            let results = Results::default();
            // SAFETY: local native objects, not registration or helper initiation.
            let listener = Object(unsafe { g_object_new(listener_type(), ptr::null::<c_char>()) });
            let identity = Object(unsafe { polkit_unix_user_new(0) });
            let cancellable = Object(unsafe { g_cancellable_new() });
            let mut list = List { data: identity.0, next: ptr::null_mut(), prev: ptr::null_mut() };
            let owner_data = (&owner as *const Owner<'_>).cast_mut().cast();
            // SAFETY: owner/results live until all GTasks have dispatched on this private context.
            unsafe {
                g_object_set_data(listener.0, OWNER_KEY.as_ptr(), owner_data);
                initiate(listener.0, c"action".as_ptr(), c"message".as_ptr(), ptr::null(), ptr::null_mut(), c"synthetic-cookie".as_ptr(), &mut list, cancellable.0, Some(ready), (&results as *const Results).cast_mut().cast());
            }
            let mut active = owner.incoming.borrow_mut().take().unwrap();
            let first = SessionId { request: active.request.id, generation: 1 };
            let starts = Cell::new(0);
            assert!(select_with(&mut active, first, Identity(0), &owner, |_| starts.set(starts.get() + 1)));
            let raw = active.session.as_ref().unwrap().object.0;
            // SAFETY: emit only synthetic signals on a non-initiated real session.
            unsafe {
                g_signal_emit_by_name(raw, c"request".as_ptr(), c"Password:".as_ptr(), 0 as c_int);
                g_signal_emit_by_name(raw, c"show-error".as_ptr(), c"Actual backend failure".as_ptr());
            }
            if ending == Ending::RetryAuthenticated {
                let prompt = active.session.as_ref().unwrap().signals.prompt.get().unwrap();
                let mut response = Response::new(false).unwrap();
                assert!(response.insert("fixture"));
                respond_with(&mut active, prompt, response, |raw, _| {
                    // SAFETY: synchronous synthetic completion while the real response owner is borrowed.
                    unsafe { g_signal_emit_by_name(raw, c"completed".as_ptr(), 0 as c_int); }
                });
            }
            // SAFETY: duplicate synthetic completion still addresses the live original session.
            unsafe {
                g_signal_emit_by_name(raw, c"completed".as_ptr(), 0 as c_int);
                g_signal_emit_by_name(raw, c"completed".as_ptr(), 1 as c_int);
            }
            assert_eq!(advance_attempt(&mut active, &owner), None);
            assert!(active.session.is_none());
            assert!(owner.busy.get());
            assert_eq!(owner.pending_tasks.get(), 1, "{ending:?}: failed session retains its outer task");
            assert_eq!(results.calls.get(), 0, "{ending:?}: attempt failure is not terminal");
            assert_eq!(active.event_count.get(), 3);
            assert!(active.cookie.as_cstr().is_some());
            assert!(matches!(events.try_recv().unwrap(), Event::Prompt { .. }));
            assert!(matches!(events.try_recv().unwrap(), Event::Notice { error: true, .. }));
            assert!(matches!(events.try_recv().unwrap(), Event::AttemptFailed { session, response_submitted } if session == first && response_submitted == (ending == Ending::RetryAuthenticated)), "{ending:?}: native response delivery controls preparation eligibility");
            assert_eq!(advance_attempt(&mut active, &owner), None);
            assert_eq!(starts.get(), 1, "no automatic session restart");
            assert!(events.try_recv().is_err());
            let next = SessionId { generation: 2, ..first };
            let expected = match ending {
                Ending::RetryAuthenticated | Ending::RetryCancelled => {
                    assert!(select_with(&mut active, next, Identity(0), &owner, |_| starts.set(starts.get() + 1)));
                    assert!(!select_with(&mut active, next, Identity(0), &owner, |_| panic!("duplicate initiation")));
                    assert_eq!(starts.get(), 2);
                    assert!(!active.session.as_ref().unwrap().signals.response_submitted.get(), "fresh sessions never inherit submission eligibility");
                    respond_with(&mut active, PromptId { session: first, generation: 1 }, Response::new(false).unwrap(), |_, _| panic!("stale response delivery"));
                    assert!(!active.session.as_ref().unwrap().signals.response_submitted.get());
                    assert_eq!(active.event_count.get(), 3, "retry does not reset the request event budget");
                    assert_eq!(owner.pending_tasks.get(), 1);
                    // SAFETY: test-owned cancellable and live non-initiated session.
                    unsafe {
                        if ending == Ending::RetryCancelled { g_cancellable_cancel(cancellable.0); }
                        g_signal_emit_by_name(active.session.as_ref().unwrap().object.0, c"completed".as_ptr(), (ending == Ending::RetryAuthenticated) as c_int);
                    }
                    if ending == Ending::RetryAuthenticated { Outcome::Authenticated } else { Outcome::Cancelled }
                }
                Ending::UiCancelled => { shared.cancel.store(first.request.0, Ordering::Release); Outcome::Cancelled }
                Ending::AuthorityLost => {
                    // SAFETY: real authority callback only reads this live Owner; native args unused.
                    unsafe { authority_changed(ptr::null_mut(), ptr::null_mut(), owner_data); }
                    Outcome::Cancelled
                }
                Ending::EventLimit => { active.event_count.set(EVENT_LIMIT); Outcome::ResourceLimit }
            };
            assert_eq!(advance_attempt(&mut active, &owner), Some(expected), "{ending:?}: expected terminal outcome");
            assert!(events.try_recv().is_err(), "cancellation is never an attempt failure");
            if ending != Ending::RetryAuthenticated {
                let later = SessionId { generation: active.generation + 1, ..first };
                assert!(!select_with(&mut active, later, Identity(0), &owner, |_| panic!("ended request restart")));
            }
            if let Some(session) = active.session.take() { session.cancel(); }
            active.task.complete(expected);
            for _ in 0..8 { context.iterate(); }
            assert_eq!(results.calls.get(), 1, "{ending:?}: outer completion is delivered once");
            assert_eq!(owner.pending_tasks.get(), 0);
            assert_eq!(results.accepted.get(), usize::from(expected == Outcome::Authenticated));
            for _ in 0..8 { context.iterate(); }
            assert_eq!(results.calls.get(), 1, "{ending:?}: further context dispatch cannot complete twice");
            // SAFETY: remove the borrowed owner pointer before its allocation leaves scope.
            unsafe { g_object_set_data(listener.0, OWNER_KEY.as_ptr(), ptr::null_mut()); }
        });
    }
}

#[test]
fn native_string_admission_refuses_invalid_utf8_and_oversize() {
    assert_eq!(unsafe { bounded(c"abcd".as_ptr(), 3, str::to_owned) }, None);
    assert_eq!(
        unsafe { bounded(c"abcd".as_ptr(), 4, str::to_owned) }.as_deref(),
        Some("abcd")
    );
    let invalid = [0xff_u8, 0];
    assert_eq!(
        unsafe { bounded(invalid.as_ptr().cast(), 4, str::to_owned) },
        None
    );
    assert_eq!(unsafe { bounded(ptr::null(), 0, str::to_owned) }, None);
    assert_eq!(
        unsafe { bounded(c"".as_ptr(), 0, str::to_owned) }.as_deref(),
        Some("")
    );
    let owned = {
        let original = std::ffi::CString::new("owned notice").unwrap();
        // SAFETY: original remains live throughout the closure.
        unsafe { bounded(original.as_ptr(), TEXT_LIMIT, Text::new) }
            .flatten()
            .unwrap()
    };
    assert_eq!(owned.as_str(), "owned notice");
}

#[test]
fn installed_headers_prove_listener_offsets_and_function_signatures() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let flags = Command::new("pkg-config")
        .args(["--cflags", "polkit-agent-1"])
        .output()
        .unwrap();
    assert!(flags.status.success());
    let base = query(unsafe { g_object_get_type() });
    let listener = query(unsafe { polkit_agent_listener_get_type() });
    let source = format!(
        r#"
#define POLKIT_AGENT_I_KNOW_API_IS_SUBJECT_TO_CHANGE
#include <polkitagent/polkitagent.h>
#include <stddef.h>
_Static_assert(sizeof(GTypeQuery) == {}, "GTypeQuery size");
_Static_assert(sizeof(GList) == {}, "GList size");
_Static_assert(sizeof(PolkitAgentListenerClass) == {}, "listener class size");
_Static_assert(sizeof(PolkitAgentListener) == {}, "listener instance size");
_Static_assert(offsetof(PolkitAgentListenerClass, initiate_authentication) == {}, "initiate offset");
_Static_assert(offsetof(PolkitAgentListenerClass, initiate_authentication_finish) == {}, "finish offset");
typedef void (*Initiate)(PolkitAgentListener*, const gchar*, const gchar*, const gchar*, PolkitDetails*, const gchar*, GList*, GCancellable*, GAsyncReadyCallback, gpointer);
_Static_assert(_Generic(((PolkitAgentListenerClass*)0)->initiate_authentication, Initiate: 1, default: 0), "initiate signature");
typedef gpointer (*Register)(PolkitAgentListener*, PolkitAgentRegisterFlags, PolkitSubject*, const gchar*, GCancellable*, GError**);
_Static_assert(_Generic(&polkit_agent_listener_register, Register: 1, default: 0), "register signature");
typedef void (*Respond)(PolkitAgentSession*, const gchar*);
_Static_assert(_Generic(&polkit_agent_session_response, Respond: 1, default: 0), "response signature");
typedef GTask *(*TaskNew)(gpointer, GCancellable*, GAsyncReadyCallback, gpointer);
_Static_assert(_Generic(&g_task_new, TaskNew: 1, default: 0), "task signature");
typedef void (*Enumerate)(PolkitAuthority*, GCancellable*, GAsyncReadyCallback, gpointer);
typedef GList *(*EnumerateFinish)(PolkitAuthority*, GAsyncResult*, GError**);
typedef const gchar *(*PolicyText)(PolkitActionDescription*);
typedef void (*BusGet)(GBusType, GCancellable*, GAsyncReadyCallback, gpointer);
typedef void (*BusCall)(GDBusConnection*, const gchar*, const gchar*, const gchar*, const gchar*, GVariant*, const GVariantType*, GDBusCallFlags, gint, GCancellable*, GAsyncReadyCallback, gpointer);
_Static_assert(_Generic(&polkit_authority_enumerate_actions, Enumerate: 1, default: 0), "enumerate signature");
_Static_assert(_Generic(&polkit_authority_enumerate_actions_finish, EnumerateFinish: 1, default: 0), "enumerate finish signature");
_Static_assert(_Generic(&polkit_action_description_get_action_id, PolicyText: 1, default: 0), "action id signature");
_Static_assert(_Generic(&polkit_action_description_get_description, PolicyText: 1, default: 0), "description signature");
_Static_assert(_Generic(&polkit_action_description_get_vendor_name, PolicyText: 1, default: 0), "vendor signature");
_Static_assert(_Generic(&g_bus_get, BusGet: 1, default: 0), "async bus signature");
_Static_assert(_Generic(&g_dbus_connection_call, BusCall: 1, default: 0), "async call signature");
_Static_assert(G_BUS_TYPE_SYSTEM == 1 && G_DBUS_CALL_FLAGS_NO_AUTO_START == 1, "bus constants");
"#,
        size_of::<TypeQuery>(),
        size_of::<List>(),
        listener.class_size,
        listener.instance_size,
        base.class_size,
        base.class_size as usize + size_of::<Option<Initiate>>()
    );
    // Syntax-only compilation writes no executable and cannot contact any authority.
    let mut child = Command::new("cc")
        .args(["-std=c11", "-Werror", "-fsyntax-only", "-x", "c", "-"])
        .args(
            std::str::from_utf8(&flags.stdout)
                .unwrap()
                .split_whitespace(),
        )
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
