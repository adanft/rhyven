//! Production turn scheduling with local tasks and non-initiated session objects only.
use super::*;

fn with_owner(
    capacity: usize,
    test: impl FnOnce(&Owner<'_>, Ptr, &Results, &Receiver<Event>, &GlibContext),
) {
    let context = GlibContext::new().unwrap();
    context.with_thread_default(|| {
        let shared = shared();
        shared.status(Status::Ready);
        let (sender, events) = mpsc::sync_channel(capacity);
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
        // SAFETY: local GObject/GTask source only, never registered with any authority or bus.
        let listener = Object(unsafe { g_object_new(listener_type(), ptr::null::<c_char>()) });
        unsafe {
            g_object_set_data(
                listener.0,
                OWNER_KEY.as_ptr(),
                (&owner as *const Owner<'_>).cast_mut().cast(),
            );
        }
        test(&owner, listener.0, &results, &events, &context);
        for _ in 0..8 {
            context.iterate();
        }
        assert_eq!(owner.pending_tasks.get(), 0);
        assert!(owner.incoming.borrow().is_none());
        // SAFETY: every task finished before its owner pointer is removed.
        unsafe {
            g_object_set_data(listener.0, OWNER_KEY.as_ptr(), ptr::null_mut());
        }
    });
}

fn offer(owner: &Owner<'_>, listener: Ptr, results: &Results, id: u64) -> bool {
    if owner.busy.get() || owner.closing.get() {
        return false;
    }
    let mut cookie = Secret::protected().unwrap();
    cookie.push_char('x');
    // SAFETY: local task and identity allocation; no listener/session initiation occurs.
    let task = Task(Object(unsafe {
        g_task_new(
            listener,
            ptr::null_mut(),
            Some(ready),
            (results as *const Results).cast_mut().cast(),
        )
    }));
    let identity = Object(unsafe { polkit_unix_user_new(0) });
    owner.pending_tasks.set(owner.pending_tasks.get() + 1);
    owner.busy.set(true);
    owner.next_request.set(id);
    *owner.incoming.borrow_mut() = Some(Active {
        request: Request::new(
            RequestId(id),
            Text::new("test.action").unwrap(),
            Text::new("Local scheduling fixture").unwrap(),
            vec![Identity(0)],
        )
        .unwrap(),
        identities: vec![(Identity(0), identity)],
        cookie,
        task,
        cancellable: None,
        generation: 0,
        event_count: Rc::new(Cell::new(0)),
        session: None,
    });
    true
}

fn no_start(_: Ptr) {
    panic!("unexpected session initiation effect");
}
fn no_send(_: Ptr, _: *const c_char) {
    panic!("unexpected response I/O effect");
}
fn session(id: u64) -> SessionId {
    SessionId {
        request: RequestId(id),
        generation: 1,
    }
}

#[test]
fn request_publication_precedes_cancellation_and_ack_alone_reopens_admission() {
    with_owner(16, |owner, listener, results, events, context| {
        let (_commands, commands) = mpsc::sync_channel(1);
        let (terminal, terminals) = mpsc::sync_channel(1);
        let mut scheduling = Scheduling::default();
        assert!(offer(owner, listener, results, 1));
        owner.shared.cancel.store(1, Ordering::Release);
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        assert!(
            matches!(events.try_recv().unwrap(), Event::Request(request) if request.id == RequestId(1))
        );
        assert_eq!(
            terminals.try_recv().unwrap(),
            (RequestId(1), Outcome::Cancelled)
        );
        assert!(
            !offer(owner, listener, results, 2),
            "taking terminal is not acknowledgement"
        );
        for _ in 0..8 {
            context.iterate();
        }
        assert_eq!(results.calls.get(), 1);
        owner.shared.acknowledged.store(99, Ordering::Release);
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        assert!(
            !offer(owner, listener, results, 2),
            "foreign ack cannot reopen admission"
        );
        owner.shared.acknowledged.store(1, Ordering::Release);
        owner.shared.input.signal();
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        assert!(offer(owner, listener, results, 2));
        owner.shared.cancel.store(2, Ordering::Release);
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        assert!(
            matches!(events.try_recv().unwrap(), Event::Request(request) if request.id == RequestId(2))
        );
        assert_eq!(
            terminals.try_recv().unwrap(),
            (RequestId(2), Outcome::Cancelled)
        );
        assert!(
            owner.busy.get(),
            "previous ack cannot release the next request"
        );
    });
}

#[test]
fn synchronous_signals_and_coalesced_commands_never_require_a_second_wake() {
    with_owner(16, |owner, listener, results, events, context| {
        let (send, commands) = mpsc::sync_channel(2);
        let (terminal, terminals) = mpsc::sync_channel(1);
        let mut scheduling = Scheduling::default();
        assert!(offer(owner, listener, results, 1));
        send.try_send(Command::Select {
            session: session(1),
            identity: Identity(0),
        })
        .ok()
        .unwrap();
        let prompt = PromptId {
            session: session(1),
            generation: 1,
        };
        let mut response = Response::new(false).unwrap();
        response.insert("fixture");
        send.try_send(Command::Respond { prompt, response })
            .ok()
            .unwrap();
        owner.shared.input.signal();
        owner.shared.input.signal();
        let result = scheduling.turn(
            owner,
            &commands,
            &terminal,
            |raw| {
                // SAFETY: synthetic signal on a local, non-initiated object; no helper exists.
                unsafe {
                    g_signal_emit_by_name(
                        raw,
                        c"request".as_ptr(),
                        c"Password:".as_ptr(),
                        0 as c_int,
                    );
                }
            },
            no_send,
        );
        assert_eq!(result, Turn::Dispatch);
        assert!(matches!(events.try_recv().unwrap(), Event::Request(_)));
        assert!(matches!(events.try_recv().unwrap(), Event::Prompt { id, .. } if id == prompt));
        assert!(!crate::platform::wake::probe::is_woken(
            owner.shared.input.as_raw_fd()
        ));
        context.iterate(); // The production Dispatch branch is explicitly nonblocking.
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, |raw, value| {
                // SAFETY: protected response is borrowed for this call only; complete synchronously.
                unsafe {
                    assert_eq!(std::ffi::CStr::from_ptr(value), c"fixture");
                    g_signal_emit_by_name(raw, c"completed".as_ptr(), 1 as c_int);
                }
            }),
            Turn::Again
        );
        assert!(
            terminals.try_recv().is_err(),
            "completion is reduced only after I/O returns"
        );
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        assert_eq!(
            terminals.try_recv().unwrap(),
            (RequestId(1), Outcome::Authenticated)
        );
        assert!(scheduling.active.is_none());
        assert!(owner.busy.get());
        for _ in 0..8 {
            context.iterate();
        }
        assert_eq!(results.calls.get(), 1);
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        assert!(terminals.try_recv().is_err(), "no duplicate terminal");
    });
}

#[test]
fn full_event_and_terminal_queues_stop_admission_without_blocking() {
    for full_terminal in [false, true] {
        with_owner(1, |owner, listener, results, events, _context| {
            let (_send, commands) = mpsc::sync_channel(1);
            let (terminal, terminals) = mpsc::sync_channel(1);
            if full_terminal {
                terminal
                    .try_send((RequestId(99), Outcome::Cancelled))
                    .unwrap();
            }
            owner
                .sender
                .try_send(Event::Notice {
                    session: session(99),
                    error: false,
                    text: Text::new("full").unwrap(),
                })
                .ok()
                .unwrap();
            assert!(offer(owner, listener, results, 1));
            let mut scheduling = Scheduling::default();
            assert_eq!(
                scheduling.turn(owner, &commands, &terminal, no_start, no_send),
                Turn::Stop
            );
            assert!(owner.closing.get());
            assert_eq!(
                owner.shared.status.load(Ordering::Acquire),
                Status::Overloaded as u8
            );
            assert!(!offer(owner, listener, results, 2));
            assert!(matches!(events.try_recv().unwrap(), Event::Notice { .. }));
            assert_eq!(
                terminals.try_recv().unwrap().0,
                RequestId(if full_terminal { 99 } else { 1 })
            );
            assert!(scheduling.active.is_none());
        });
    }
}

#[test]
fn full_command_queue_and_synchronous_event_overflow_preserve_terminal_priority() {
    with_owner(1, |owner, listener, results, events, _context| {
        let (send, commands) = mpsc::sync_channel(1);
        let (terminal, terminals) = mpsc::sync_channel(1);
        assert!(offer(owner, listener, results, 1));
        let mut scheduling = Scheduling::default();
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        events.try_recv().unwrap();
        send.try_send(Command::Select {
            session: session(1),
            identity: Identity(0),
        })
        .ok()
        .unwrap();
        assert!(
            send.try_send(Command::Select {
                session: session(1),
                identity: Identity(0)
            })
            .is_err()
        );
        assert_eq!(
            scheduling.turn(
                owner,
                &commands,
                &terminal,
                |raw| {
                    // SAFETY: two synchronous public signals deliberately overflow the single event slot.
                    unsafe {
                        g_signal_emit_by_name(
                            raw,
                            c"request".as_ptr(),
                            c"Password:".as_ptr(),
                            0 as c_int,
                        );
                        g_signal_emit_by_name(raw, c"show-info".as_ptr(), c"overflow".as_ptr());
                    }
                },
                no_send
            ),
            Turn::Again
        );
        let response = Response::new(false).unwrap();
        send.try_send(Command::Respond {
            prompt: PromptId {
                session: session(1),
                generation: 1,
            },
            response,
        })
        .ok()
        .unwrap();
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        assert_eq!(
            terminals.try_recv().unwrap(),
            (RequestId(1), Outcome::Failed)
        );
        // The queued protected response was not sent while ending. Idle cleanup consumes it.
        owner.shared.wake.drain();
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Dispatch
        );
        assert!(
            crate::platform::wake::probe::is_woken(owner.shared.wake.as_raw_fd()),
            "freeing command capacity wakes the UI"
        );
        assert_eq!(
            scheduling.turn(owner, &commands, &terminal, no_start, no_send),
            Turn::Wait
        );
        assert!(owner.busy.get());
    });
}
