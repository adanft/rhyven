//! Pure/fake completions and private local GLib dispatch only: no service calls.
use super::*;
use std::sync::mpsc;

fn request(id: u64, identities: &[u32]) -> Request {
    Request::new(
        RequestId(id),
        Text::new("test.action").unwrap(),
        Text::new("Caller text is not policy metadata").unwrap(),
        identities.iter().copied().map(Identity).collect(),
    )
    .unwrap()
}
fn complete(work: &mut Work, step: Step, reply: Completion) {
    assert_eq!(work.next(), Some(step));
    assert_eq!(work.next(), None, "only one lookup can be pending");
    assert!(work.complete(work.result.request, step, reply));
}

#[test]
fn optional_failures_keep_numeric_labels_and_single_identity_never_queries_accounts() {
    for identities in [&[1][..], &[1, 2][..]] {
        let req = request(1, identities);
        let mut work = Work::new(&req);
        complete(
            &mut work,
            Step::Policy,
            Completion::Policy(Policy::default()),
        );
        if identities.len() > 1 {
            complete(&mut work, Step::Bus, Completion::Bus(false));
        }
        assert_eq!(work.next(), None);
        let result = work.publication().unwrap();
        assert!(result.accounts.is_empty());
        assert_eq!(result.account_label(Identity(1)), "1");
        assert!(result.applies(&req, &crate::features::authentication::Phase::Waiting));
        assert!(
            work.publication().is_none(),
            "at most one optional snapshot"
        );
    }
}

#[test]
fn production_poll_waits_for_cancelled_completion_before_starting_the_replacement() {
    let context = GlibContext::new().unwrap();
    let fixture = crate::platform::polkit::test_agent();
    let shared = &fixture.agent.shared;
    let (sender, results) = mpsc::sync_channel(1);
    let mut enricher = Enricher::new(sender);
    let first = request(1, &[1, 2]);
    let next = request(2, &[1, 2]);
    let starts = Cell::new(0);
    let start = |_: &Enricher, _: RequestId, step: Step| {
        assert_eq!(step, Step::Policy);
        starts.set(starts.get() + 1);
    };
    enricher.poll_with(Some(&first), &context, shared, start);
    assert!(enricher.pending());
    enricher.poll_with(Some(&next), &context, shared, |_, _, _| {
        panic!("overlapping native lookup")
    });
    assert_eq!(starts.get(), 1);
    assert!(enricher.state.borrow().work.as_ref().unwrap().cancelled);
    assert!(
        !enricher.state.borrow_mut().work.as_mut().unwrap().complete(
            first.id,
            Step::Policy,
            Completion::Policy(Policy::default())
        )
    );
    enricher.poll_with(Some(&next), &context, shared, start);
    assert_eq!(starts.get(), 2);
    assert!(
        !enricher.state.borrow_mut().work.as_mut().unwrap().complete(
            first.id,
            Step::Policy,
            Completion::Policy(Policy::default())
        )
    );
    assert!(
        enricher.pending(),
        "old completion cannot clear replacement's pending slot"
    );
    assert!(enricher.state.borrow_mut().work.as_mut().unwrap().complete(
        next.id,
        Step::Policy,
        Completion::Policy(Policy::default())
    ));
    enricher.poll_with(Some(&next), &context, shared, |_, id, step| {
        assert_eq!(id, next.id);
        assert_eq!(step, Step::Bus);
    });
    assert!(enricher.state.borrow_mut().work.as_mut().unwrap().complete(
        next.id,
        Step::Bus,
        Completion::Bus(false)
    ));
    enricher.poll_with(Some(&next), &context, shared, |_, _, _| {
        panic!("completed batch restarted")
    });
    assert_eq!(results.try_recv().unwrap().request, next.id);
    assert!(enricher.deadline.is_none());
    assert!(crate::platform::wake::probe::is_woken(
        shared.wake.as_raw_fd()
    ));
    enricher.poll_with(Some(&next), &context, shared, |_, _, _| {
        panic!("duplicate lookup")
    });
    assert!(results.try_recv().is_err());
}

#[test]
fn offered_lookups_are_serial_bounded_and_preserve_partial_results_on_deadline() {
    let mut work = Work::new(&request(1, &[1, 2, 3]));
    complete(
        &mut work,
        Step::Policy,
        Completion::Policy(Policy::default()),
    );
    complete(&mut work, Step::Bus, Completion::Bus(true));
    complete(
        &mut work,
        Step::Account(Identity(1)),
        Completion::Account(Some(Text::new("First").unwrap())),
    );
    complete(
        &mut work,
        Step::Account(Identity(2)),
        Completion::Account(None),
    );
    assert_eq!(work.next(), Some(Step::Account(Identity(3))));
    work.expired = true;
    assert!(!work.complete(
        RequestId(1),
        Step::Account(Identity(3)),
        Completion::Account(Some(Text::new("Late").unwrap()))
    ));
    let result = work.publication().unwrap();
    assert_eq!(result.accounts.len(), 1);
    assert_eq!(result.account_label(Identity(3)), "3");
    assert!(work.next().is_none());
}

#[test]
fn cancellation_generation_and_step_identity_make_late_completions_inert() {
    let mut work = Work::new(&request(2, &[1, 2]));
    assert_eq!(work.next(), Some(Step::Policy));
    assert!(!work.complete(
        RequestId(1),
        Step::Policy,
        Completion::Policy(Policy::default())
    ));
    assert!(!work.complete(RequestId(2), Step::Bus, Completion::Bus(true)));
    assert_eq!(work.pending, Some(Step::Policy));
    work.cancelled = true;
    assert!(!work.complete(
        RequestId(2),
        Step::Policy,
        Completion::Policy(Policy::default())
    ));
    assert!(work.pending.is_none());
    assert!(work.next().is_none());
    assert!(work.publication().is_none());
}

#[test]
fn optional_queue_overflow_is_not_a_conversation_failure_or_retry_loop() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let req = request(1, &[1]);
    sender.try_send(Enrichment::empty(&req)).unwrap();
    let mut work = Work::new(&request(2, &[1]));
    complete(
        &mut work,
        Step::Policy,
        Completion::Policy(Policy::default()),
    );
    assert!(sender.try_send(work.publication().unwrap()).is_err());
    assert!(work.publication().is_none());
    assert_eq!(receiver.try_recv().unwrap().request, req.id);
    assert!(receiver.try_recv().is_err());
}

#[test]
fn accounts_reply_requires_exact_offered_uid_type_shape_and_sanitized_bounded_text() {
    let decode = |text: &str| account_from_reply(&Variant::parsed(text).unwrap(), Identity(42));
    assert_eq!(
        decode("({'Uid': <uint64 42>, 'RealName': <'  Zoë  '>, 'UserName': <'zoe'>},)")
            .unwrap()
            .as_str(),
        "Zoë"
    );
    for text in [
        "()",
        "('not a dictionary',)",
        "({'Uid': <uint64 43>, 'RealName': <'Wrong account'>},)",
        "({'Uid': <uint32 42>, 'RealName': <'Wrong type'>},)",
        "({'RealName': <'Missing UID'>},)",
    ] {
        assert!(decode(text).is_none());
    }
    assert_eq!(
        decode("({'Uid': <uint64 42>, 'RealName': <'bad\\nname'>, 'UserName': <'safe'>},)")
            .unwrap()
            .as_str(),
        "safe"
    );
    assert!(decode("({'Uid': <uint64 42>, 'RealName': <'bad\\tname'>},)").is_none());
    assert!(
        decode(&format!(
            "({{'Uid': <uint64 42>, 'RealName': <'{}'>}},)",
            "x".repeat(LABEL_LIMIT + 1)
        ))
        .is_none()
    );
    let properties = (0..PROPERTY_LIMIT)
        .map(|i| format!("'extra{i}': <'value'>"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(
        decode(&format!(
            "({{'Uid': <uint64 42>, 'RealName': <'name'>,{properties}}},)"
        ))
        .is_none()
    );
}

#[test]
fn local_async_completion_after_cancellation_releases_slot_without_publishing() {
    struct Local {
        state: Rc<RefCell<State>>,
        calls: Rc<Cell<usize>>,
        accepted: Rc<Cell<bool>>,
    }
    unsafe extern "C" fn ready(_: Ptr, _: Ptr, data: Ptr) {
        // SAFETY: this Box is transferred to one local GTask callback.
        let local = unsafe { Box::from_raw(data.cast::<Local>()) };
        local.calls.set(local.calls.get() + 1);
        if let Ok(mut state) = local.state.try_borrow_mut() {
            local.accepted.set(state.work.as_mut().is_some_and(|work| {
                work.complete(
                    RequestId(1),
                    Step::Policy,
                    Completion::Policy(Policy::default()),
                )
            }));
        }
    }
    let context = GlibContext::new().unwrap();
    context.with_thread_default(|| {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let mut enricher = Enricher::new(sender);
        let mut work = Work::new(&request(1, &[1, 2]));
        work.next();
        enricher.state.borrow_mut().work = Some(work);
        let calls = Rc::new(Cell::new(0));
        let accepted = Rc::new(Cell::new(false));
        let callback = Box::into_raw(Box::new(Local {
            state: Rc::clone(&enricher.state),
            calls: Rc::clone(&calls),
            accepted: Rc::clone(&accepted),
        }))
        .cast();
        // SAFETY: GTask only schedules our local completion; no bus or polkit request is made.
        let task =
            Object(unsafe { g_task_new(ptr::null_mut(), ptr::null_mut(), Some(ready), callback) });
        unsafe {
            g_task_return_boolean(task.0, 1);
        }
        enricher.cancel();
        assert!(enricher.pending());
        for _ in 0..8 {
            context.iterate();
        }
        assert!(!enricher.pending());
        assert_eq!(calls.get(), 1);
        assert!(!accepted.get());
        assert!(
            enricher
                .state
                .borrow_mut()
                .work
                .as_mut()
                .unwrap()
                .publication()
                .is_none()
        );
    });
}

#[test]
fn deadline_cancels_local_cancellable_once_and_never_rearms_itself() {
    let context = GlibContext::new().unwrap();
    let (sender, _receiver) = mpsc::sync_channel(1);
    let mut enricher = Enricher::new(sender);
    // SAFETY: local cancellable allocation only.
    let cancellable = Object(unsafe { g_cancellable_new() });
    enricher.state.borrow_mut().cancellable = Some(cancellable);
    enricher.state.borrow_mut().work = Some(Work::new(&request(1, &[1])));
    enricher.arm_deadline(&context);
    let data = Box::into_raw(Box::new(Rc::clone(&enricher.state))).cast();
    // SAFETY: invoke the production timeout callback using its exact boxed-Rc shape.
    unsafe {
        assert_eq!(expired(data), 0);
        drop_deadline(data);
    }
    assert!(enricher.state.borrow().work.as_ref().unwrap().expired);
    assert!(enricher.state.borrow().cancellation_sent);
    let raw = enricher.state.borrow().cancellable.as_ref().unwrap().0;
    assert_ne!(unsafe { g_cancellable_is_cancelled(raw) }, 0);
    enricher.cancel();
    assert!(enricher.deadline.is_none());
}

#[test]
fn policy_strings_require_exact_action_and_refuse_invalid_utf8_or_control_text() {
    let invalid = [0xff_u8, 0];
    let large = std::ffi::CString::new("x".repeat(POLICY_LIMIT + 1)).unwrap();
    // SAFETY: all test strings are local immutable terminated arrays, not service objects.
    unsafe {
        assert!(
            policy_strings(
                "real.action",
                c"other.action".as_ptr(),
                c"Wrong policy".as_ptr(),
                c"Wrong vendor".as_ptr()
            )
            .is_none()
        );
        let policy = policy_strings(
            "real.action",
            c"real.action".as_ptr(),
            c"Description".as_ptr(),
            c"Publisher".as_ptr(),
        )
        .unwrap();
        assert_eq!(policy.description.unwrap().as_str(), "Description");
        assert_eq!(policy.vendor.unwrap().as_str(), "Publisher");
        assert_eq!(
            policy_strings(
                "real.action",
                c"real.action".as_ptr(),
                invalid.as_ptr().cast(),
                c"bad\nvendor".as_ptr()
            )
            .unwrap(),
            Policy::default()
        );
        assert_eq!(
            policy_strings(
                "real.action",
                c"real.action".as_ptr(),
                large.as_ptr(),
                ptr::null()
            )
            .unwrap(),
            Policy::default()
        );
        assert!(
            policy_strings(
                "real.action",
                invalid.as_ptr().cast(),
                ptr::null(),
                ptr::null()
            )
            .is_none()
        );
    }
}

#[test]
fn enumeration_walk_is_bounded_and_missing_action_is_omitted() {
    let mut nodes: Vec<_> = (0..POLICY_SCAN_LIMIT + 1)
        .map(|_| List {
            data: std::ptr::NonNull::<u8>::dangling().as_ptr().cast(),
            next: ptr::null_mut(),
            prev: ptr::null_mut(),
        })
        .collect();
    for index in 0..nodes.len() - 1 {
        nodes[index].next = &mut nodes[index + 1];
    }
    let mut reads = 0;
    // SAFETY: nodes are a stable vector of linked native-layout entries; fake data is never read.
    let result = unsafe {
        scan_policy(nodes.as_mut_ptr(), |_| {
            reads += 1;
            None
        })
    };
    assert_eq!(result, Policy::default());
    assert_eq!(reads, POLICY_SCAN_LIMIT);
    let result = unsafe {
        scan_policy(nodes.as_mut_ptr(), |_| {
            Some(Policy {
                description: None,
                vendor: Some(Text::new("Matched policy").unwrap()),
            })
        })
    };
    assert_eq!(result.vendor.unwrap().as_str(), "Matched policy");
}
