//! Bounded synthetic conversation, not a compositor or native authentication test.
//! Never calls run/run_session, Agent::start, draw, or any Wayland constructor.
use super::*;
use crate::features::authentication::{Outcome, RequestId, SessionId, Text as Message};
use std::sync::mpsc::{Receiver, SyncSender};

struct Harness {
    state: State,
    commands: Receiver<Command>,
    events: SyncSender<Event>,
    terminal: SyncSender<(RequestId, Outcome)>,
    now: Instant,
    pending: Option<RequestId>,
    openings: usize,
    turns: usize,
    delivered_session: Option<SessionId>,
}

impl Harness {
    fn new() -> Self {
        // This constructor allocates channels/eventfds only, never a native owner thread.
        let fixture = crate::platform::polkit::test_agent();
        let mut state = State::new(Theme::DEFAULT, 1000);
        state.agent = Some(fixture.agent);
        Self {
            state,
            commands: fixture.commands,
            events: fixture.events,
            terminal: fixture.terminal,
            now: Instant::now(),
            pending: None,
            openings: 0,
            turns: 0,
            delivered_session: None,
        }
    }

    fn agent(&self) -> &Agent {
        self.state.agent.as_ref().unwrap()
    }

    fn turn(&mut self) {
        self.turns += 1;
        assert!(
            self.turns <= 32,
            "fake conversation exceeded its turn budget"
        );
        let now = self.now;
        let openings = &mut self.openings;
        self.state
            .backend_events_with(|state| {
                *openings += 1;
                // Substitute allocation/configure only. Every native handle stays null; teardown
                // follows the real null-safe path. No fake pointer ever reaches an FFI call.
                assert!(state.display.is_null() && state.surface.surface.is_null());
                assert!(!state.surface.configured);
                state.surface.width = 640;
                state.surface.height = 480;
                state.surface.configured = true;
                state.timing = RequestTiming::open(now);
                Ok(())
            })
            .unwrap();
        self.state.advance_timing(self.now).unwrap();
        self.state.check().unwrap();
        assert!(self.state.display.is_null());
        assert!(self.state.surface.renderer.is_none());
    }

    fn offer(&mut self, id: u64) -> bool {
        if !self.offer_pending(id) {
            return false;
        }
        self.turn();
        true
    }

    fn offer_pending(&mut self, id: u64) -> bool {
        // Fake the backend's admission fence; inspect the REAL UI acknowledgement atomic.
        // This does not claim to execute native::run's own admission branch.
        if self
            .pending
            .is_some_and(|old| !self.agent().acknowledged_for_test(old))
        {
            return false;
        }
        let id = RequestId(id);
        self.events
            .try_send(Event::Request(
                Request::new(
                    id,
                    Message::new("org.rhyven.fake-test").unwrap(),
                    Message::new("Fake/Test authentication fixture; no privileged operation")
                        .unwrap(),
                    vec![Identity(1000), Identity(1001)],
                )
                .unwrap(),
            ))
            .ok()
            .unwrap();
        self.pending = Some(id);
        true
    }

    fn selected(&self, generation: u64, identity: u32) -> SessionId {
        let Command::Select {
            session,
            identity: selected,
        } = self.commands.try_recv().unwrap()
        else {
            panic!("fake backend expected identity selection");
        };
        assert_eq!(session.request, self.pending.unwrap());
        assert_eq!(session.generation, generation);
        assert_eq!(selected, Identity(identity));
        session
    }

    fn present_and_focus(&mut self) {
        assert!(self.state.surface.configured);
        // Substitute successful first-frame presentation, NOT draw/prepare_frame or GLES.
        self.state.surface.pacing.mark_render_succeeded();
        self.state.output_ready = true; // Substitute the entered output's corrected frame as well.
        self.state.timing.presented();
        self.state.enter_focus(self.now);
        assert!(self.state.timing.deadline().is_none());
    }

    fn prompt(&mut self, session: SessionId, generation: u64, echo: bool) -> PromptId {
        let id = PromptId {
            session,
            generation,
        };
        self.events
            .try_send(Event::Prompt {
                id,
                text: Message::new("Fake/Test response:").unwrap(),
                echo,
            })
            .ok()
            .unwrap();
        self.turn();
        id
    }

    fn submit(&mut self, expected: PromptId, echo: bool) {
        assert!(self.state.insert_text("fixture"));
        let response = &self
            .state
            .dialog
            .as_ref()
            .unwrap()
            .response
            .as_ref()
            .unwrap()
            .1;
        assert_eq!(response.echo_text(), echo.then_some("fixture"));
        self.state.action(KeyAction::Activate);
        assert_eq!(
            self.state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Submitted
        );
        assert!(self.state.dialog.as_ref().unwrap().response.is_none());
        let Command::Respond { prompt, response } = self.commands.try_recv().unwrap() else {
            panic!("fake backend expected one response");
        };
        assert_eq!(prompt, expected);
        self.delivered_session = Some(prompt.session);
        assert_eq!(response.characters(), 7);
        assert_eq!(response.echo_text(), echo.then_some("fixture"));
        drop(response); // Actual protected mapping destruction, not a fake secret implementation.
        self.state.action(KeyAction::Activate);
        assert!(
            self.commands.try_recv().is_err(),
            "response was submitted twice"
        );
    }

    fn fail_attempt(&mut self, session: SessionId) -> Option<SessionId> {
        let response_submitted = self.delivered_session == Some(session);
        let identity = self.state.dialog.as_ref().unwrap().model.selected().0;
        self.events
            .try_send(Event::Notice {
                session,
                error: true,
                text: Message::new("Actual backend failure").unwrap(),
            })
            .ok()
            .unwrap();
        self.events
            .try_send(Event::AttemptFailed {
                session,
                response_submitted,
            })
            .ok()
            .unwrap();
        self.turn();
        let dialog = self.state.dialog.as_ref().unwrap();
        assert_eq!(
            dialog.model.phase(),
            if response_submitted {
                &Phase::Waiting
            } else {
                &Phase::AttemptFailed
            }
        );
        assert_eq!(
            dialog.model.notice().unwrap().1.as_str(),
            "Actual backend failure"
        );
        assert!(dialog.response.is_none());
        assert!(self.state.caret.next_deadline().is_none());
        assert!(!self.agent().acknowledged_for_test(session.request));
        let next = response_submitted.then(|| self.selected(session.generation + 1, identity));
        assert!(
            self.commands.try_recv().is_err(),
            "no response or second preparation is automatic"
        );
        next
    }

    fn complete(&mut self, outcome: Outcome) {
        let id = self.pending.unwrap();
        assert!(!self.agent().acknowledged_for_test(id));
        self.terminal.try_send((id, outcome)).unwrap();
        assert!(
            !self.offer(id.0 + 1),
            "terminal send alone must not release admission"
        );
        self.turn();
        if matches!(outcome, Outcome::Failed | Outcome::ResourceLimit) {
            let dialog = self
                .state
                .dialog
                .as_ref()
                .expect("terminal failure remains visible");
            assert_eq!(dialog.model.phase(), &Phase::Finished(outcome));
            assert!(dialog.response.is_none());
            assert!(self.agent().acknowledged_for_test(id));
            self.state.action(KeyAction::Dismiss);
        }
        assert!(self.agent().acknowledged_for_test(id));
        assert!(self.state.dialog.is_none());
        assert!(!self.state.surface.configured);
        assert!(self.state.repeat.is_none());
        assert!(self.state.caret.next_deadline().is_none());
        assert!(self.state.pointer_serial.is_none());
        assert!(self.state.timing.deadline().is_none());
        assert!(
            self.commands.try_recv().is_err(),
            "terminal must not retry or issue an operation"
        );
    }

    fn finish(self, openings: usize) {
        assert_eq!(self.openings, openings);
        assert!(self.state.dialog.is_none());
        assert!(self.agent().event().is_none());
        assert!(self.agent().terminal().is_none());
        assert!(self.commands.try_recv().is_err());
        assert_eq!(self.agent().status(), Status::Ready);
        // Dropping State only closes empty native handles and drops channel ownership.
    }
}

#[test]
fn unseen_terminal_is_reconciled_without_applying_it_to_a_retained_card() {
    for retained in [Some(Outcome::Failed), Some(Outcome::ResourceLimit), None] {
        for outcome in [Outcome::Cancelled, Outcome::Failed, Outcome::ResourceLimit] {
            let mut h = Harness::new();
            if let Some(old_outcome) = retained {
                assert!(h.offer(1));
                h.selected(1, 1000);
                h.present_and_focus();
                h.terminal.try_send((RequestId(1), old_outcome)).unwrap();
                h.turn();
            }
            let openings = h.openings;
            assert!(h.offer_pending(2));
            let session = SessionId {
                request: RequestId(2),
                generation: 1,
            };
            h.events
                .try_send(Event::Prompt {
                    id: PromptId {
                        session,
                        generation: 1,
                    },
                    text: Message::new("Late question").unwrap(),
                    echo: false,
                })
                .ok()
                .unwrap();
            h.events
                .try_send(Event::Notice {
                    session,
                    error: true,
                    text: Message::new("Second request failed").unwrap(),
                })
                .ok()
                .unwrap();
            h.terminal.try_send((RequestId(2), outcome)).unwrap();
            h.turn();
            assert!(h.agent().acknowledged_for_test(RequestId(2)));
            assert!(h.commands.try_recv().is_err());
            if outcome == Outcome::Cancelled {
                assert_eq!(h.openings, openings);
                assert_eq!(
                    h.state.dialog.as_ref().map(|d| d.model.request().id),
                    retained.map(|_| RequestId(1))
                );
                if let Some(old_outcome) = retained {
                    assert_eq!(
                        h.state.dialog.as_ref().unwrap().model.phase(),
                        &Phase::Finished(old_outcome)
                    );
                }
            } else {
                assert_eq!(h.openings, openings + 1);
                assert_eq!(
                    h.state.dialog.as_ref().unwrap().model.request().id,
                    RequestId(2)
                );
                assert_eq!(
                    h.state.dialog.as_ref().unwrap().model.phase(),
                    &Phase::Finished(outcome)
                );
                assert!(h.state.dialog.as_ref().unwrap().response.is_none());
                if outcome == Outcome::Failed {
                    assert_eq!(
                        h.state
                            .dialog
                            .as_ref()
                            .unwrap()
                            .model
                            .notice()
                            .unwrap()
                            .1
                            .as_str(),
                        "Second request failed"
                    );
                }
                h.present_and_focus();
            }
            // Admission immediately after ack must survive the next UI turn.
            assert!(h.offer_pending(3));
            let sentinel = RequestId(99);
            h.agent().acknowledge(sentinel);
            h.turn();
            assert!(
                h.agent().acknowledged_for_test(sentinel),
                "no repeated acknowledgement"
            );
            h.selected(1, 1000);
            assert_eq!(
                h.state.dialog.as_ref().unwrap().model.request().id,
                RequestId(3)
            );
            h.present_and_focus();
            h.complete(Outcome::Cancelled);
        }
    }
}

#[test]
fn duplicate_terminal_cannot_acknowledge_again_or_consume_the_next_request() {
    for retained in [false, true] {
        let mut h = Harness::new();
        if retained {
            assert!(h.offer(1));
            h.selected(1, 1000);
            h.present_and_focus();
            h.terminal
                .try_send((RequestId(1), Outcome::Failed))
                .unwrap();
            h.turn();
        }
        assert!(h.offer_pending(2));
        h.terminal
            .try_send((RequestId(2), Outcome::Cancelled))
            .unwrap();
        h.turn();
        assert!(h.offer_pending(3));
        let sentinel = RequestId(99);
        h.agent().acknowledge(sentinel);
        h.terminal
            .try_send((RequestId(2), Outcome::Failed))
            .unwrap();
        assert_eq!(
            h.state
                .backend_events_with(|_| panic!("stale terminal opened a surface")),
            Err("stale authentication terminal result".into())
        );
        assert!(h.agent().acknowledged_for_test(sentinel));
        h.turn();
        h.selected(1, 1000);
        h.present_and_focus();
        h.complete(Outcome::Cancelled);
    }
}

#[test]
fn terminal_after_request_presentation_and_live_overlap_remain_distinct() {
    let mut h = Harness::new();
    assert!(h.offer(1));
    h.selected(1, 1000);
    h.present_and_focus();
    h.terminal
        .try_send((RequestId(1), Outcome::Failed))
        .unwrap();
    h.turn();
    assert!(h.offer(2)); // Opposite scheduling: Request(B) is processed before terminal(B).
    h.selected(1, 1000);
    h.present_and_focus();
    h.complete(Outcome::Cancelled);
    assert!(h.offer(3));
    h.selected(1, 1000);
    h.present_and_focus();
    // Deliberately violate fake admission to prove a terminal cannot launder live overlap.
    h.pending = None;
    assert!(h.offer_pending(4));
    h.terminal
        .try_send((RequestId(4), Outcome::Cancelled))
        .unwrap();
    assert_eq!(
        h.state
            .backend_events_with(|_| panic!("overlap opened a surface")),
        Err("overlapping authentication request".into())
    );
    assert_eq!(
        h.state.dialog.as_ref().unwrap().model.request().id,
        RequestId(3)
    );
    assert!(!h.agent().acknowledged_for_test(RequestId(4)));
    h.terminal
        .try_send((RequestId(4), Outcome::Cancelled))
        .unwrap();
    assert_eq!(
        h.state
            .backend_events_with(|_| panic!("stale terminal opened a surface")),
        Err("stale authentication terminal result".into())
    );
    assert!(!h.agent().acknowledged_for_test(RequestId(4)));
}

#[test]
fn terminal_failure_releases_admission_without_dismissing_its_error_card() {
    for outcome in [Outcome::Failed, Outcome::ResourceLimit] {
        let mut h = Harness::new();
        assert!(h.offer(1));
        let old = h.selected(1, 1000);
        h.present_and_focus();
        h.prompt(old, 1, false);
        assert!(h.state.insert_text("fixture"));
        h.terminal.try_send((old.request, outcome)).unwrap();
        h.turn();
        assert!(h.agent().acknowledged_for_test(old.request));
        assert_eq!(
            h.state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Finished(outcome)
        );
        assert!(h.state.dialog.as_ref().unwrap().response.is_none());
        assert!(h.state.caret.next_deadline().is_none());
        h.turn();
        assert!(
            h.state.dialog.is_some(),
            "the error remains until dismissal or replacement"
        );
        assert!(h.offer(2));
        let next = h.selected(1, 1000);
        let dialog = h.state.dialog.as_ref().unwrap();
        assert!(!dialog.focused && !dialog.focused_once);
        assert!(dialog.layout.is_none() && dialog.response.is_none());
        assert!(dialog.model.notice().is_none());
        assert!(!h.state.output_ready);
        assert!(h.state.timing.deadline().is_some());
        h.prompt(old, 2, true);
        assert!(h.state.dialog.as_ref().unwrap().response.is_none());
        assert!(!h.agent().cancelled_for_test(next.request));
        h.present_and_focus();
        h.prompt(next, 1, false);
        h.state.action(KeyAction::Dismiss);
        h.complete(Outcome::Cancelled);
        h.state.action(KeyAction::Dismiss);
        assert!(h.agent().acknowledged_for_test(next.request));
        h.finish(2);
    }
}

#[test]
fn dismissing_ended_card_preserves_request_queued_after_acknowledgement() {
    let mut h = Harness::new();
    assert!(h.offer(1));
    let old = h.selected(1, 1000);
    h.present_and_focus();
    h.terminal.try_send((old.request, Outcome::Failed)).unwrap();
    h.turn();
    assert!(h.agent().acknowledged_for_test(old.request));
    // Model native admission immediately following the real UI acknowledgement, before
    // another event turn. Dismissal must not consume or cancel this queued new request.
    let next = RequestId(2);
    h.events
        .try_send(Event::Request(
            Request::new(
                next,
                Message::new("org.rhyven.fake-test").unwrap(),
                Message::new("New fake request").unwrap(),
                vec![Identity(1000)],
            )
            .unwrap(),
        ))
        .ok()
        .unwrap();
    h.pending = Some(next);
    // A sentinel makes a second acknowledgement of the old card observable.
    let sentinel = RequestId(99);
    h.agent().acknowledge(sentinel);
    h.state.action(KeyAction::Dismiss);
    h.state.action(KeyAction::Dismiss);
    assert!(h.agent().acknowledged_for_test(sentinel));
    assert!(!h.agent().cancelled_for_test(next));
    h.turn();
    h.selected(1, 1000);
    assert_eq!(h.state.dialog.as_ref().unwrap().model.request().id, next);
    h.present_and_focus();
    h.complete(Outcome::Authenticated);
    h.finish(2);
}

#[test]
fn failed_human_response_prepares_prompt_automatically_and_preserves_error_until_submission() {
    let mut h = Harness::new();
    assert!(h.offer(1));
    let first = h.selected(1, 1000);
    h.present_and_focus();
    let prompt = h.prompt(first, 1, false);
    h.submit(prompt, false);
    let second = h.fail_attempt(first).unwrap();
    assert!(!h.offer(2), "pending failed request still owns admission");
    assert_eq!(second.request, first.request);
    assert!(h.commands.try_recv().is_err());
    assert_eq!(
        h.state.dialog.as_ref().unwrap().model.phase(),
        &Phase::Waiting
    );
    assert!(
        !h.state.insert_text("fixture"),
        "only a real fresh prompt opens input"
    );
    h.prompt(first, 2, true);
    assert!(h.state.dialog.as_ref().unwrap().response.is_none());
    let prompt = h.prompt(second, 1, true);
    let dialog = h.state.dialog.as_ref().unwrap();
    assert_eq!(dialog.focus, Focus::Response);
    assert_eq!(dialog.response.as_ref().unwrap().1.characters(), 0);
    assert!(h.state.caret.caret_is_visible());
    assert_eq!(
        dialog.model.failure().unwrap().as_str(),
        "Actual backend failure"
    );
    assert!(
        h.commands.try_recv().is_err(),
        "preparation must not submit even an empty response"
    );
    h.submit(prompt, true);
    assert!(h.state.dialog.as_ref().unwrap().model.failure().is_none());
    h.complete(Outcome::Authenticated);
    h.finish(1);
}

#[test]
fn cancellation_remains_available_after_failure_during_retry_and_after_response() {
    for stage in 0..3 {
        let mut h = Harness::new();
        assert!(h.offer(1));
        let first = h.selected(1, 1000);
        h.present_and_focus();
        h.prompt(first, 1, false);
        assert!(h.state.insert_text("fixture"));
        h.fail_attempt(first);
        if stage > 0 {
            h.state.action(KeyAction::Activate);
            let next = h.selected(2, 1000);
            if stage > 1 {
                let prompt = h.prompt(next, 1, false);
                h.submit(prompt, false);
            }
        }
        h.state.action(KeyAction::Dismiss);
        h.state.action(KeyAction::Dismiss);
        assert!(h.agent().cancelled_for_test(first.request));
        h.events
            .try_send(Event::AttemptFailed {
                session: first,
                response_submitted: true,
            })
            .ok()
            .unwrap();
        h.turn();
        assert_eq!(
            h.state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Cancelling
        );
        h.complete(Outcome::Cancelled);
        h.finish(1);
    }
}

#[test]
fn preparation_failure_before_a_response_never_cascades_into_another_preparation() {
    let mut h = Harness::new();
    assert!(h.offer(1));
    let first = h.selected(1, 1000);
    h.present_and_focus();
    let prompt = h.prompt(first, 1, false);
    h.submit(prompt, false);
    let second = h.fail_attempt(first).unwrap();
    assert!(h.fail_attempt(second).is_none());
    assert_eq!(
        h.state.dialog.as_ref().unwrap().model.phase(),
        &Phase::AttemptFailed
    );
    h.turn();
    assert!(h.commands.try_recv().is_err());
    assert!(h.state.dialog.as_ref().unwrap().response.is_none());
    h.state.action(KeyAction::Activate); // Only this explicit action can try again now.
    let third = h.selected(3, 1000);
    assert_eq!(third.request, first.request);
    h.state.action(KeyAction::Dismiss);
    h.complete(Outcome::Cancelled);
    h.finish(1);
}

#[test]
fn multiprompt_identity_restart_cancel_acknowledge_and_next_request() {
    let mut h = Harness::new();
    assert!(h.offer(1));
    let first = h.selected(1, 1000);
    h.present_and_focus();
    let hidden = h.prompt(first, 1, false);
    h.submit(hidden, false);
    let public = h.prompt(first, 2, true);
    h.submit(public, true);

    h.prompt(first, 3, false);
    assert!(h.state.insert_text("fixture"));
    h.state.dialog.as_mut().unwrap().focus = Focus::Identity;
    h.state.action(KeyAction::Down);
    let replacement = h.selected(2, 1001);
    assert!(h.state.dialog.as_ref().unwrap().response.is_none());
    h.prompt(first, 4, true); // Late prompt from the replaced identity must be inert.
    assert!(h.state.dialog.as_ref().unwrap().response.is_none());
    let replacement_prompt = h.prompt(replacement, 1, false);
    assert_eq!(
        h.state
            .dialog
            .as_ref()
            .unwrap()
            .response
            .as_ref()
            .unwrap()
            .0,
        replacement_prompt
    );
    assert!(h.state.insert_text("fixture"));
    h.state.repeat = Some((30, h.now));
    h.state.action(KeyAction::Dismiss);
    assert!(h.agent().cancelled_for_test(RequestId(1)));
    h.turn();
    assert!(!h.state.surface.configured);
    assert!(h.state.repeat.is_none());
    assert!(h.state.dialog.as_ref().unwrap().response.is_none());
    assert!(!h.state.insert_text("fixture"));
    let deadline = h.state.timing.deadline();
    h.state.action(KeyAction::Dismiss);
    assert_eq!(h.state.timing.deadline(), deadline);
    h.prompt(replacement, 2, true);
    assert!(h.state.dialog.as_ref().unwrap().response.is_none());
    // Terminal has priority over stale queued request events and discards them before ack.
    h.events
        .try_send(Event::Notice {
            session: replacement,
            error: false,
            text: Message::new("Fake/Test late notice").unwrap(),
        })
        .ok()
        .unwrap();
    h.complete(Outcome::Cancelled);
    assert!(h.offer(2));
    let next = h.selected(1, 1000);
    h.present_and_focus();
    let prompt = h.prompt(next, 1, false);
    h.submit(prompt, false);
    h.fail_attempt(next);
    h.state.action(KeyAction::Dismiss);
    h.complete(Outcome::Cancelled);
    h.finish(2);
}

#[test]
fn authenticated_and_failed_attempts_have_distinct_request_lifetimes() {
    let mut h = Harness::new();
    for (index, outcome) in [Outcome::Authenticated, Outcome::Cancelled]
        .into_iter()
        .enumerate()
    {
        assert!(h.offer(index as u64 + 1));
        let session = h.selected(1, 1000);
        h.present_and_focus();
        let prompt = h.prompt(session, 1, false);
        h.submit(prompt, false);
        if outcome == Outcome::Cancelled {
            h.fail_attempt(session);
            h.state.action(KeyAction::Dismiss);
        }
        h.complete(outcome);
    }
    h.finish(2);
}

#[test]
fn interrupted_presentation_wipes_input_and_admits_a_fresh_request_after_cleanup() {
    for output_removed in [false, true] {
        let mut h = Harness::new();
        assert!(h.offer(1));
        let first = h.selected(1, 1000);
        h.present_and_focus();
        h.prompt(first, 1, false);
        assert!(h.state.insert_text("fixture"));
        if output_removed {
            h.state.selected_output = Some(42);
            // SAFETY: only a registry name, with no output/native proxies in this fixture.
            unsafe {
                (wayland::REGISTRY.global_remove)(h.state.data(), ptr::null_mut(), 42);
            }
        } else {
            h.state.presentation_lost("synthetic compositor closure");
        }
        assert!(h.state.failure.is_none());
        assert!(h.state.dialog.as_ref().unwrap().response.is_none());
        assert!(!h.state.surface.configured);
        assert!(h.agent().cancelled_for_test(first.request));
        assert!(!h.offer(2), "interruption cannot bypass native cleanup");
        // Queued old prompt events may not recreate response storage or a surface.
        h.prompt(first, 2, false);
        assert!(h.state.dialog.as_ref().unwrap().response.is_none());
        h.complete(Outcome::Cancelled);
        assert!(h.offer(2));
        h.selected(1, 1000);
        assert!(h.state.dialog.as_ref().unwrap().response.is_none());
        h.present_and_focus();
        h.complete(Outcome::Authenticated);
        h.finish(2);
    }
}

#[test]
fn request_without_keyboard_or_output_is_cancelled_without_starting_authentication() {
    for terminal_first in [false, true] {
        let mut h = Harness::new();
        assert!(h.offer_pending(1));
        if terminal_first {
            h.terminal
                .try_send((RequestId(1), Outcome::Failed))
                .unwrap();
        }
        // Production surface admission refuses this headless, keyboardless fixture before FFI.
        h.state.backend_events().unwrap();
        assert!(h.state.failure.is_none());
        assert!(h.commands.try_recv().is_err());
        assert!(h.state.surface.surface.is_null());
        assert!(
            h.state
                .dialog
                .as_ref()
                .is_none_or(|dialog| dialog.response.is_none())
        );
        if terminal_first {
            assert!(h.state.dialog.is_none());
            assert!(h.agent().acknowledged_for_test(RequestId(1)));
        } else {
            assert!(h.agent().cancelled_for_test(RequestId(1)));
            h.complete(Outcome::Cancelled);
        }
        // The next request can use a fresh presentation once capabilities return.
        assert!(h.offer(2));
        h.selected(1, 1000);
        h.present_and_focus();
        h.complete(Outcome::Authenticated);
        h.finish(1);
    }
}

#[test]
fn presentation_timeout_cancels_then_allows_a_later_request() {
    let mut h = Harness::new();
    assert!(h.offer(1));
    h.selected(1, 1000);
    h.now += STARTUP_LIMIT;
    h.turn();
    assert!(h.state.failure.is_none());
    assert!(h.agent().cancelled_for_test(RequestId(1)));
    assert!(!h.state.surface.configured);
    h.complete(Outcome::Cancelled);
    assert!(h.offer(2));
    h.selected(1, 1000);
    h.present_and_focus();
    h.complete(Outcome::Authenticated);
    h.finish(2);
}

#[test]
fn synthetic_focus_timeout_clears_request_then_admits_following_request() {
    let mut h = Harness::new();
    assert!(h.offer(1));
    let session = h.selected(1, 1000);
    h.state.timing.presented(); // Frame but no focus: do not call present_and_focus.
    h.prompt(session, 1, false);
    h.now += STARTUP_LIMIT;
    h.turn();
    assert!(h.agent().cancelled_for_test(RequestId(1)));
    assert!(h.state.dialog.as_ref().unwrap().response.is_none());
    h.complete(Outcome::Cancelled);
    assert!(h.offer(2));
    h.selected(1, 1000);
    h.present_and_focus();
    h.complete(Outcome::Authenticated);
    h.finish(2);
}

#[test]
fn prompt_submission_identity_change_and_blur_retire_hover_and_caret() {
    let mut h = Harness::new();
    assert!(h.offer(1));
    let first = h.selected(1, 1000);
    h.present_and_focus();
    assert!(h.state.caret.next_deadline().is_none());
    let prompt = h.prompt(first, 1, false);
    assert!(h.state.caret.caret_is_visible());
    let layout = Layout::new(640, 480).unwrap();
    h.state.dialog.as_mut().unwrap().layout = Some(layout);
    h.state.pointer_position = Some((layout.proceed.x as i32 + 1, layout.proceed.y as i32 + 1));
    h.state.refresh_hover();
    assert_eq!(
        h.state.dialog.as_ref().unwrap().hovered,
        Some(Focus::Continue)
    );
    h.submit(prompt, false);
    assert!(h.state.caret.next_deadline().is_none());
    assert!(h.state.dialog.as_ref().unwrap().hovered.is_none());
    h.prompt(first, 2, true);
    assert!(h.state.caret.caret_is_visible());
    assert!(h.state.dialog.as_ref().unwrap().layout.is_none());
    h.state.dialog.as_mut().unwrap().focus = Focus::Identity;
    h.state.action(KeyAction::Down);
    let next = h.selected(2, 1001);
    assert!(h.state.caret.next_deadline().is_none());
    h.prompt(next, 1, false);
    assert!(h.state.caret.caret_is_visible());
    h.state.leave_focus();
    assert!(h.state.caret.next_deadline().is_none());
    assert!(h.state.dialog.as_ref().unwrap().response.is_none());
    h.complete(Outcome::Cancelled);
    h.finish(1);
}
