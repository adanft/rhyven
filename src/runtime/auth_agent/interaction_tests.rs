use super::*;

#[test]
fn cancel_or_blur_removes_preparation_waiting_on_a_full_queue() {
    for blur in [false, true] {
        let fixture = crate::platform::polkit::test_agent();
        let mut state = responding(false);
        let first = state.dialog.as_ref().unwrap().model.session();
        state.dialog.as_mut().unwrap().focused_once = true;
        state.agent = Some(fixture.agent);
        state
            .agent
            .as_ref()
            .unwrap()
            .command(Command::Select {
                session: first,
                identity: Identity(0),
            })
            .ok()
            .unwrap();
        fixture
            .events
            .try_send(Event::AttemptFailed {
                session: first,
                response_submitted: true,
            })
            .ok()
            .unwrap();
        state.backend_events().unwrap();
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Preparing
        );
        if blur {
            state.leave_focus();
        } else {
            state.action(KeyAction::Dismiss);
        }
        fixture.commands.try_recv().unwrap();
        state.backend_events().unwrap();
        assert_eq!(
            state.dialog.as_ref().unwrap().model.phase(),
            &Phase::Cancelling
        );
        assert!(fixture.commands.try_recv().is_err());
        assert!(
            state
                .agent
                .as_ref()
                .unwrap()
                .cancelled_for_test(first.request)
        );
    }
}

#[test]
fn automatic_preparation_waits_for_queue_capacity_and_cancel_preempts_the_new_prompt() {
    use crate::features::authentication::{SessionId, Text as Message};
    let fixture = crate::platform::polkit::test_agent();
    let mut state = responding(false);
    let first = state.dialog.as_ref().unwrap().model.session();
    state.agent = Some(fixture.agent);
    state
        .agent
        .as_ref()
        .unwrap()
        .command(Command::Select {
            session: first,
            identity: Identity(0),
        })
        .ok()
        .unwrap();
    for _ in 0..2 {
        fixture
            .events
            .try_send(Event::AttemptFailed {
                session: first,
                response_submitted: true,
            })
            .ok()
            .unwrap();
    }
    state.backend_events().unwrap();
    assert_eq!(
        state.dialog.as_ref().unwrap().model.phase(),
        &Phase::Preparing
    );
    assert!(!state.dialog.as_ref().unwrap().can_authenticate());
    assert_eq!(state.dialog.as_ref().unwrap().model.session(), first);
    state.backend_events().unwrap();
    assert_eq!(
        state.dialog.as_ref().unwrap().model.phase(),
        &Phase::Preparing
    );
    assert!(
        matches!(fixture.commands.try_recv().unwrap(), Command::Select { session, .. } if session == first)
    );
    state.backend_events().unwrap(); // Represents the wake after native command consumption.
    let next = SessionId {
        generation: first.generation + 1,
        ..first
    };
    assert!(
        matches!(fixture.commands.try_recv().unwrap(), Command::Select { session, .. } if session == next)
    );
    assert!(fixture.commands.try_recv().is_err());
    assert_eq!(
        state.dialog.as_ref().unwrap().model.phase(),
        &Phase::Waiting
    );
    assert!(state.dialog.as_ref().unwrap().response.is_none());
    state.action(KeyAction::Dismiss);
    fixture
        .events
        .try_send(Event::Prompt {
            id: PromptId {
                session: next,
                generation: 1,
            },
            text: Message::new("late").unwrap(),
            echo: true,
        })
        .ok()
        .unwrap();
    fixture
        .events
        .try_send(Event::AttemptFailed {
            session: next,
            response_submitted: true,
        })
        .ok()
        .unwrap();
    state.backend_events().unwrap();
    assert_eq!(
        state.dialog.as_ref().unwrap().model.phase(),
        &Phase::Cancelling
    );
    assert!(state.dialog.as_ref().unwrap().response.is_none());
    assert!(fixture.commands.try_recv().is_err());
}

#[test]
fn manual_retry_is_transactional_and_waits_for_the_next_generation_prompt() {
    use crate::features::authentication::{SessionId, Text as Message};
    let fixture = crate::platform::polkit::test_agent();
    let mut state = responding(false);
    let first = state.dialog.as_ref().unwrap().model.session();
    state.agent = Some(fixture.agent);
    fixture
        .events
        .try_send(Event::AttemptFailed {
            session: first,
            response_submitted: false,
        })
        .ok()
        .unwrap();
    state.backend_events().unwrap();
    state
        .agent
        .as_ref()
        .unwrap()
        .command(Command::Select {
            session: first,
            identity: Identity(0),
        })
        .ok()
        .unwrap();
    state.action(KeyAction::Activate);
    assert_eq!(
        state.dialog.as_ref().unwrap().model.phase(),
        &Phase::AttemptFailed
    );
    assert_eq!(state.dialog.as_ref().unwrap().model.session(), first);
    fixture.commands.try_recv().unwrap();
    let layout = Layout::new(640, 480).unwrap();
    state.dialog.as_mut().unwrap().layout = Some(layout);
    state.click(layout.proceed.x as i32 + 1, layout.proceed.y as i32 + 1);
    state.action(KeyAction::Activate);
    let next = SessionId {
        generation: first.generation + 1,
        ..first
    };
    assert!(
        matches!(fixture.commands.try_recv().unwrap(), Command::Select { session, identity: Identity(0) } if session == next)
    );
    assert!(fixture.commands.try_recv().is_err());
    assert!(state.dialog.as_ref().unwrap().response.is_none());
    fixture
        .events
        .try_send(Event::AttemptFailed {
            session: first,
            response_submitted: false,
        })
        .ok()
        .unwrap();
    fixture
        .events
        .try_send(Event::Prompt {
            id: PromptId {
                session: first,
                generation: 9,
            },
            text: Message::new("stale").unwrap(),
            echo: false,
        })
        .ok()
        .unwrap();
    state.backend_events().unwrap();
    assert_eq!(
        state.dialog.as_ref().unwrap().model.phase(),
        &Phase::Waiting
    );
    fixture
        .events
        .try_send(Event::Prompt {
            id: PromptId {
                session: next,
                generation: 1,
            },
            text: Message::new("Verification code:").unwrap(),
            echo: true,
        })
        .ok()
        .unwrap();
    state.backend_events().unwrap();
    assert_eq!(
        state
            .dialog
            .as_ref()
            .unwrap()
            .response
            .as_ref()
            .unwrap()
            .1
            .echo_text(),
        Some("")
    );
    assert!(state.insert_text("fixture"));
}

#[test]
fn checking_cancel_ignores_hover_and_keeps_neutral_fill() {
    let mut state = responding(false);
    let dialog = state.dialog.as_mut().unwrap();
    let prompt = dialog.response.as_ref().unwrap().0;
    dialog.model.prompt(
        prompt,
        crate::features::authentication::Text::new("Password:").unwrap(),
        false,
    );
    dialog.model.submitted(prompt);
    dialog.response = None;
    dialog.focus = Focus::Cancel;
    dialog.hovered = Some(Focus::Cancel);
    let palette = Theme::DEFAULT.palette;
    let shapes = dialog.shapes(dialog.layout.unwrap(), &palette);
    assert_eq!(
        shapes[2].fill,
        crate::shared::ui::ControlColors::resolve(&palette).background
    );
    assert_eq!(shapes[3].fill, palette.background);
    assert_eq!(shapes[2].border, None);
    assert_eq!(shapes.len(), 4);
    assert_eq!(
        presentation::cancel_colors(true, true, &palette).1,
        palette.primary
    );
}

#[test]
fn early_terminal_failure_keeps_first_presentation_and_focus_obligations() {
    let fixture = crate::platform::polkit::test_agent();
    let mut state = responding(false);
    let id = state.dialog.as_ref().unwrap().model.request().id;
    let now = state.started;
    state.timing = RequestTiming::open(now);
    state.agent = Some(fixture.agent);
    fixture
        .terminal
        .try_send((id, crate::features::authentication::Outcome::Failed))
        .unwrap();
    state.backend_events().unwrap();
    assert_eq!(state.next_deadline(), Some(now + STARTUP_LIMIT));
    state.timing.presented();
    assert_eq!(state.next_deadline(), Some(now + STARTUP_LIMIT));
    state.enter_focus(now + Duration::from_secs(1));
    assert_eq!(state.next_deadline(), None);
    assert!(state.dialog.is_some());
}

#[test]
fn ended_service_failure_keeps_latest_error_and_clears_input_until_explicit_dismissal() {
    use crate::features::authentication::{Outcome, Text as Message};
    let fixture = crate::platform::polkit::test_agent();
    let mut state = responding(false);
    let session = state.dialog.as_ref().unwrap().model.session();
    state
        .dialog
        .as_mut()
        .unwrap()
        .response
        .as_mut()
        .unwrap()
        .1
        .insert("fixture");
    state.agent = Some(fixture.agent);
    fixture
        .events
        .try_send(Event::Notice {
            session,
            error: true,
            text: Message::new("Native authentication error").unwrap(),
        })
        .ok()
        .unwrap();
    fixture
        .events
        .try_send(Event::Notice {
            session,
            error: false,
            text: Message::new("Later informational notice").unwrap(),
        })
        .ok()
        .unwrap();
    fixture
        .terminal
        .try_send((session.request, Outcome::Failed))
        .unwrap();
    state.backend_events().unwrap();
    let dialog = state
        .dialog
        .as_ref()
        .expect("a failed request stays visible");
    assert!(dialog.response.is_none());
    assert_eq!(
        dialog.model.notice().unwrap().1.as_str(),
        "Native authentication error"
    );
    assert!(
        state
            .agent
            .as_ref()
            .unwrap()
            .acknowledged_for_test(session.request)
    );
    state.dialog.as_mut().unwrap().focused_once = true;
    state.leave_focus();
    assert!(
        state.dialog.is_some(),
        "an ended failure is not an active request to cancel on blur"
    );
    state.enter_focus(state.started + Duration::from_secs(1));
    assert!(state.dialog.as_ref().unwrap().focused);
    state.dialog.as_mut().unwrap().focus = Focus::Continue;
    state.action(KeyAction::Activate);
    assert!(
        fixture.commands.try_recv().is_err(),
        "an ended task cannot be retried"
    );
    state.action(KeyAction::Dismiss);
    assert!(state.dialog.is_none());
    assert!(
        state
            .agent
            .as_ref()
            .unwrap()
            .acknowledged_for_test(session.request)
    );
    assert!(
        !state
            .agent
            .as_ref()
            .unwrap()
            .cancelled_for_test(session.request)
    );
}

#[test]
fn action_button_focus_never_draws_a_decorative_underline() {
    let mut state = responding(false);
    let dialog = state.dialog.as_mut().unwrap();
    let layout = dialog.layout.unwrap();
    for focus in [Focus::Cancel, Focus::Continue] {
        dialog.focus = focus;
        assert_eq!(dialog.shapes(layout, &Theme::DEFAULT.palette).len(), 4);
    }
    dialog.response = None;
    dialog.focus = Focus::Cancel;
    assert_eq!(dialog.shapes(layout, &Theme::DEFAULT.palette).len(), 4);
}

#[test]
fn terminal_failure_cannot_accept_late_prompts_or_restart_an_identity() {
    use crate::features::authentication::{Outcome, Text as Message};
    let fixture = crate::platform::polkit::test_agent();
    let mut state = responding(false);
    let session = state.dialog.as_ref().unwrap().model.session();
    state.agent = Some(fixture.agent);
    fixture
        .terminal
        .try_send((session.request, Outcome::Failed))
        .unwrap();
    state.backend_events().unwrap();
    fixture
        .events
        .try_send(Event::Prompt {
            id: PromptId {
                session,
                generation: 2,
            },
            text: Message::new("late").unwrap(),
            echo: true,
        })
        .ok()
        .unwrap();
    fixture
        .events
        .try_send(Event::Notice {
            session,
            error: false,
            text: Message::new("late info").unwrap(),
        })
        .ok()
        .unwrap();
    state.backend_events().unwrap();
    let dialog = state.dialog.as_mut().unwrap();
    assert!(dialog.response.is_none());
    assert_eq!(
        dialog.model.notice().unwrap().1.as_str(),
        "Authentication failed"
    );
    dialog.focus = Focus::Identity;
    state.action(KeyAction::Down);
    assert!(fixture.commands.try_recv().is_err());
    assert!(!state.insert_text("fixture"));
    state.dialog.as_mut().unwrap().layout = Layout::new(640, 480);
    let cancel = state.dialog.as_ref().unwrap().layout.unwrap().cancel;
    state.click(cancel.x as i32 + 1, cancel.y as i32 + 1);
    assert!(state.dialog.is_none());
    assert!(
        state
            .agent
            .as_ref()
            .unwrap()
            .acknowledged_for_test(session.request)
    );
}

#[test]
fn explicit_or_authority_cancellation_never_leaves_a_failure_card() {
    use crate::features::authentication::Outcome;
    for (cancel_first, outcome) in [(false, Outcome::Cancelled), (true, Outcome::Failed)] {
        let fixture = crate::platform::polkit::test_agent();
        let mut state = responding(false);
        let id = state.dialog.as_ref().unwrap().model.request().id;
        state.agent = Some(fixture.agent);
        if cancel_first {
            state.action(KeyAction::Dismiss);
        }
        fixture.terminal.try_send((id, outcome)).unwrap();
        state.backend_events().unwrap();
        assert!(state.dialog.is_none());
        assert!(state.agent.as_ref().unwrap().acknowledged_for_test(id));
        assert!(fixture.commands.try_recv().is_err());
    }
}

fn responding(echo: bool) -> State {
    let mut state = State::new(Theme::DEFAULT, 1000);
    let mut dialog = super::tests::dialog();
    dialog.focused = true;
    dialog.layout = Layout::new(640, 480);
    dialog.response = Some((
        PromptId {
            session: dialog.model.session(),
            generation: 1,
        },
        Response::new(echo).unwrap(),
    ));
    state.dialog = Some(dialog);
    state.output_ready = true;
    state
}

#[test]
fn optional_enrichment_is_request_scoped_and_never_changes_authentication_commands() {
    use crate::features::authentication::{
        RequestId, Text as Message,
        enrichment::{Enrichment, Policy},
    };
    let fixture = crate::platform::polkit::test_agent();
    let mut state = responding(false);
    let request = Request::new(
        RequestId(1),
        Message::new("real.action").unwrap(),
        Message::new("Caller message").unwrap(),
        vec![Identity(1000), Identity(1001)],
    )
    .unwrap();
    state.dialog.as_mut().unwrap().model = Conversation::new(request.clone(), Identity(1000));
    state.agent = Some(fixture.agent);
    let mut extra = Enrichment::empty(&request);
    extra
        .accounts
        .push((Identity(1000), Message::new("Alice").unwrap()));
    extra.policy = Policy {
        description: Some(Message::new("Policy description").unwrap()),
        vendor: Some(Message::new("Policy publisher").unwrap()),
    };
    fixture.enrichment.try_send(extra.clone()).unwrap();
    state.backend_events().unwrap();
    let dialog = state.dialog.as_ref().unwrap();
    assert_eq!(dialog.model.account_label(), "1000 — Alice");
    assert!(dialog.layout.is_none());
    assert!(fixture.commands.try_recv().is_err());
    let lines =
        presentation::public_lines(&dialog.model, false, |text| Ok(vec![text.to_owned()])).unwrap();
    assert_eq!(
        lines.body,
        [
            "Caller message",
            "Policy: Policy description",
            "Policy vendor: Policy publisher",
            "real.action"
        ]
    );
    assert_eq!(
        &lines.body[lines.message_end..],
        ["real.action"],
        "only the real action ID occupies the accent range"
    );
    let mut next = request.clone();
    next.id = RequestId(2);
    state.dialog = Some(Dialog::new(next, 1000));
    fixture.enrichment.try_send(extra).unwrap();
    state.backend_events().unwrap();
    assert_eq!(state.dialog.as_ref().unwrap().model.account_label(), "1000");
    assert!(state.dialog.as_ref().unwrap().model.enrichment().is_none());
    let extra = Enrichment::empty(state.dialog.as_ref().unwrap().model.request());
    state.cancel();
    fixture.enrichment.try_send(extra).unwrap();
    state.backend_events().unwrap();
    assert!(state.dialog.as_ref().unwrap().model.enrichment().is_none());
    assert!(fixture.commands.try_recv().is_err());
}

#[test]
fn policy_metadata_does_not_create_a_single_identity_row_or_invent_missing_fields() {
    use crate::features::authentication::enrichment::{Enrichment, Policy};
    let mut state = responding(false);
    let dialog = state.dialog.as_mut().unwrap();
    let mut extra = Enrichment::empty(dialog.model.request());
    extra.policy = Policy {
        description: Some(crate::features::authentication::Text::new("Available policy").unwrap()),
        vendor: None,
    };
    assert!(dialog.model.enrich(extra));
    assert!(!dialog.identities_enabled());
    let lines =
        presentation::public_lines(&dialog.model, false, |text| Ok(vec![text.to_owned()])).unwrap();
    assert!(
        lines
            .body
            .iter()
            .any(|line| line == "Policy: Available policy")
    );
    assert!(
        lines
            .body
            .iter()
            .all(|line| !line.contains("vendor") && !line.contains("application"))
    );
    assert_eq!(
        dialog
            .shapes(dialog.layout.unwrap(), &Theme::DEFAULT.palette)
            .len(),
        4
    );
}

#[test]
fn hover_uses_presented_layout_without_moving_keyboard_focus() {
    let mut s = responding(false);
    let layout = s.dialog.as_ref().unwrap().layout.unwrap();
    s.pointer_position = Some((layout.cancel.x as i32 + 1, layout.cancel.y as i32 + 1));
    assert!(s.refresh_hover());
    assert_eq!(s.dialog.as_ref().unwrap().hovered, Some(Focus::Cancel));
    assert_eq!(s.dialog.as_ref().unwrap().focus, Focus::Response);
    assert!(!s.refresh_hover());
    s.dialog.as_mut().unwrap().layout = Layout::new(1920, 1080);
    assert!(s.refresh_hover());
    assert_eq!(s.dialog.as_ref().unwrap().hovered, None);
    s.clear_pointer();
    assert!(s.pointer_position.is_none());
}

#[test]
fn disabled_controls_have_no_hover_or_click_action() {
    let mut s = responding(false);
    s.dialog.as_mut().unwrap().response = None;
    let layout = s.dialog.as_ref().unwrap().layout.unwrap();
    for bounds in [layout.proceed, layout.response, layout.identity] {
        let (x, y) = (bounds.x as i32 + 1, bounds.y as i32 + 1);
        s.pointer_position = Some((x, y));
        assert!(!s.refresh_hover());
        s.click(x, y);
        assert_eq!(s.dialog.as_ref().unwrap().focus, Focus::Response);
    }
}

#[test]
fn each_actionable_control_has_visual_feedback_independent_of_keyboard_focus() {
    let mut s = responding(false);
    let request = Request::new(
        crate::features::authentication::RequestId(2),
        crate::features::authentication::Text::new("action").unwrap(),
        crate::features::authentication::Text::new("message").unwrap(),
        vec![Identity(0), Identity(1000)],
    )
    .unwrap();
    s.dialog.as_mut().unwrap().model = Conversation::new(request, Identity(1000));
    let layout = s.dialog.as_ref().unwrap().layout.unwrap();
    let palette = Theme::DEFAULT.palette;
    for (bounds, control, shape, color) in [
        (
            layout.response,
            Focus::Response,
            1,
            role::focused_field_hover(&palette),
        ),
        (
            layout.cancel,
            Focus::Cancel,
            2,
            crate::shared::ui::ControlColors::resolve(&palette).hover,
        ),
        (
            layout.proceed,
            Focus::Continue,
            3,
            crate::shared::ui::ControlColors::resolve(&palette).hover,
        ),
        (
            layout.identity,
            Focus::Identity,
            4,
            role::neutral_hover(&palette),
        ),
    ] {
        let rest = s.dialog.as_ref().unwrap().shapes(layout, &palette)[shape];
        s.pointer_position = Some((bounds.x as i32 + 1, bounds.y as i32 + 1));
        assert!(s.refresh_hover());
        let dialog = s.dialog.as_ref().unwrap();
        assert_eq!(dialog.hovered, Some(control));
        assert_eq!(dialog.focus, Focus::Response);
        assert_ne!(rest.fill, color);
        assert_eq!(dialog.shapes(layout, &palette)[shape].fill, color);
        s.clear_pointer();
    }
}

#[test]
fn disabled_response_and_single_account_are_not_tab_stops() {
    let mut state = responding(false);
    state.dialog.as_mut().unwrap().response = None;
    let dialog = state.dialog.as_mut().unwrap();
    for _ in 0..12 {
        dialog.tab(false);
        assert!(!matches!(
            dialog.focus,
            Focus::Response | Focus::Continue | Focus::Identity
        ));
    }
}

#[test]
fn header_has_no_disclosure_hit_target_or_keyboard_stop() {
    let mut state = responding(false);
    let layout = state.dialog.as_ref().unwrap().layout.unwrap();
    let x = (layout.heading.x + layout.heading.width - 20.0) as i32;
    let y = (layout.heading.y + 1.0) as i32;
    state.pointer_position = Some((x, y));
    state.refresh_hover();
    assert_eq!(state.dialog.as_ref().unwrap().hovered, None);
    state.click(x, y);
    assert_eq!(state.dialog.as_ref().unwrap().focus, Focus::Response);
    for expected in [Focus::Cancel, Focus::Continue, Focus::Response] {
        state.action(KeyAction::Tab);
        assert_eq!(state.dialog.as_ref().unwrap().focus, expected);
    }
}

#[test]
fn public_regions_scroll_independently_and_only_overflowing_regions_take_focus() {
    let mut state = responding(false);
    let dialog = state.dialog.as_mut().unwrap();
    dialog.scroll_limits = TextRows {
        body: 5,
        above: 7,
        error: 9,
    };
    dialog.focus = Focus::Above;
    state.action(KeyAction::Down);
    let dialog = state.dialog.as_mut().unwrap();
    assert_eq!(
        (dialog.scroll, dialog.above_scroll, dialog.error_scroll),
        (0, 1, 0)
    );
    dialog.focus = Focus::Error;
    state.action(KeyAction::Down);
    let dialog = state.dialog.as_mut().unwrap();
    assert_eq!(
        (dialog.scroll, dialog.above_scroll, dialog.error_scroll),
        (0, 1, 1)
    );
    dialog.scroll_limits = Default::default();
    for _ in 0..12 {
        dialog.tab(false);
        assert!(!matches!(
            dialog.focus,
            Focus::Body | Focus::Above | Focus::Error
        ));
    }
}

#[test]
fn both_buttons_keep_focus_without_preempting_hover_or_adding_shapes() {
    let mut state = responding(false);
    let dialog = state.dialog.as_mut().unwrap();
    let palette = Theme::DEFAULT.palette;
    let layout = dialog.layout.unwrap();
    for (focus, index, fill) in [
        (Focus::Cancel, 2, palette.surface_raised),
        (Focus::Continue, 3, palette.primary),
    ] {
        dialog.focus = focus;
        dialog.hovered = Some(focus);
        let shapes = dialog.shapes(layout, &palette);
        assert_eq!(
            shapes[index].fill,
            crate::shared::ui::ControlColors::resolve(&palette).hover
        );
        assert_ne!(shapes[index].border.unwrap().color, shapes[index].fill);
        assert_eq!(shapes.len(), 4);
        dialog.hovered = None;
        let rest = dialog.shapes(layout, &palette)[index];
        assert_eq!(rest.fill, fill);
        assert_ne!(rest.border.unwrap().color, rest.fill);
    }
}

#[test]
fn an_empty_current_response_is_still_submitted_once() {
    let fixture = crate::platform::polkit::test_agent();
    let mut state = responding(false);
    let id = state.dialog.as_ref().unwrap().response.as_ref().unwrap().0;
    state.dialog.as_mut().unwrap().model.prompt(
        id,
        crate::features::authentication::Text::new("Password:").unwrap(),
        false,
    );
    state.agent = Some(fixture.agent);
    state.action(KeyAction::Activate);
    let Command::Respond { prompt, response } = fixture.commands.try_recv().unwrap() else {
        panic!("expected empty response");
    };
    assert_eq!(prompt, id);
    assert_eq!(response.characters(), 0);
    state.action(KeyAction::Activate);
    assert!(fixture.commands.try_recv().is_err());
}

#[test]
fn actual_sixteen_pixel_measurements_fit_content_height_below_the_old_minimum() {
    use crate::platform::font::{FontRasterizer, TextRunRequest};
    let mut font = FontRasterizer::new().unwrap();
    for scale in [1.0, 2.0, 8.0] {
        let style = presentation::style(scale, Theme::DEFAULT.palette.text);
        let request = TextRunRequest {
            content: "Ag",
            font_stack: style.font_stack,
            pixel_size: style.size as u32,
            maximum_width: None,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
            weight: style.weight,
            color: style.color,
            tints: &[],
        };
        let metrics = font
            .line_metrics(request)
            .unwrap()
            .scaled(1.0 / scale)
            .unwrap();
        let buttons = ["Cancel", "Authenticate"].map(|content| {
            modal::ANSWER_PILL.around(
                font.run_width(TextRunRequest { content, ..request })
                    .unwrap()
                    / scale,
            )
        });
        for identities in [false, true] {
            let layout = Layout::with_metrics(
                320,
                300,
                metrics.line_height.ceil().max(18.0),
                buttons,
                identities,
            )
            .unwrap();
            for (bounds, content) in [(layout.cancel, "Cancel"), (layout.proceed, "Authenticate")] {
                let label = modal::ANSWER_PILL.label_box(bounds);
                assert!(
                    label.width * scale
                        >= font
                            .run_width(TextRunRequest { content, ..request })
                            .unwrap()
                );
            }
        }
    }
}

#[test]
fn mask_ink_not_the_linebox_is_centered_under_the_painted_ellipsis_constraint() {
    use crate::platform::font::{FontRasterizer, TextRunRequest};
    let mut font = FontRasterizer::new().unwrap();
    for stack in [FontStack::UI, FontStack::SYMBOLS] {
        for scale in [1.0, 2.0, 8.0] {
            for count in [0, 1, 64, 100] {
                let mut secret = Response::new(false).unwrap();
                if count != 0 {
                    assert!(secret.insert(&"x".repeat(count)));
                }
                let mask = response_text(Some(&secret));
                assert_eq!(mask.chars().count(), count.min(64));
                for width in [40.0, 256.0] {
                    let field = Rect::new(30.0, 100.0, width, field::HEIGHT);
                    let text_bounds = Field::new(field, FieldLead::Plain).layout().text_bounds();
                    let style = TextStyle {
                        font_stack: stack,
                        ..presentation::style(scale, Theme::DEFAULT.palette.text)
                    };
                    let request = TextRunRequest {
                        content: &mask,
                        font_stack: style.font_stack,
                        pixel_size: style.size as u32,
                        maximum_width: Some((text_bounds.width * scale) as i32),
                        maximum_lines: 1,
                        alignment: TextAlignment::Start,
                        overflow: TextOverflow::EndEllipsis,
                        weight: style.weight,
                        color: style.color,
                        tints: &[],
                    };
                    let metrics = font
                        .line_metrics(TextRunRequest {
                            content: "Ag",
                            ..request
                        })
                        .unwrap()
                        .scaled(1.0 / scale)
                        .unwrap();
                    let normal = Field::new(field, FieldLead::Plain)
                        .viewport(metrics)
                        .baseline_y;
                    let ink =
                        (!mask.is_empty()).then(|| font.run_ink_center(request).unwrap() / scale);
                    let baseline = presentation::response_baseline(field, normal, ink);
                    if mask.is_empty() {
                        assert_eq!(baseline, normal);
                    } else {
                        let bitmap = font.rasterize(request).unwrap();
                        assert!(bitmap.pixels.iter().any(|alpha| *alpha != 0));
                        let center = baseline
                            + (bitmap.offset_y as f32 + bitmap.height as f32 * 0.5) / scale;
                        assert!((center - field.y - field.height * 0.5).abs() < 0.001);
                    }
                    // Echo-on text always takes the original line-metric baseline.
                    assert_eq!(presentation::response_baseline(field, normal, None), normal);
                }
            }
        }
    }
}

#[test]
fn caret_deadline_is_event_driven_and_resets_without_repeat_text() {
    for echo in [false, true] {
        let mut s = responding(echo);
        let now = s.started;
        s.sync_caret(now, false);
        assert!(s.caret.caret_is_visible());
        assert_eq!(s.next_deadline(), Some(now + Duration::from_millis(500)));
        s.advance_caret(now + Duration::from_millis(500));
        assert!(!s.caret.caret_is_visible());
        assert!(s.insert_text_at("fixture", now + Duration::from_millis(600)));
        assert!(s.caret.caret_is_visible());
        s.advance_caret(now + Duration::from_millis(1100));
        assert!(!s.caret.caret_is_visible());
        s.action_at(
            KeyAction::Backspace { by_word: false },
            now + Duration::from_millis(1200),
        );
        assert!(s.caret.caret_is_visible());
        assert_eq!(s.next_deadline(), Some(now + Duration::from_millis(1700)));
        s.advance_caret(now + Duration::from_millis(1700));
        assert!(!s.caret.caret_is_visible());
        s.advance_caret(now + Duration::from_millis(2200));
        assert!(s.caret.caret_is_visible());
        s.dialog.as_mut().unwrap().focus = Focus::Cancel;
        s.sync_caret(now + Duration::from_millis(2300), false);
        assert!(!s.caret.caret_is_visible());
        assert!(s.next_deadline().is_none());
        s.dialog.as_mut().unwrap().focus = Focus::Response;
        s.sync_caret(now + Duration::from_secs(3), false);
        assert!(s.caret.caret_is_visible());
        s.cancel_at(now + Duration::from_secs(4));
        assert!(!s.caret.caret_is_visible());
        assert!(s.caret.next_deadline().is_none());
    }
}

#[test]
fn cursor_requests_require_current_enter_and_optional_device() {
    let mut s = responding(false);
    s.dialog.as_mut().unwrap().hovered = Some(Focus::Response);
    assert_eq!(s.cursor_request(), None);
    s.pointer_serial = Some(17);
    assert_eq!(
        s.cursor_request(),
        Some((17, WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT))
    );
    // Optional manager/device absent: no protocol request and no crash.
    s.update_cursor();
    assert!(s.cursor_announced.is_none());
    s.clear_pointer();
    assert_eq!(s.cursor_request(), None);
    s.pointer_serial = Some(29);
    assert_eq!(
        s.cursor_request(),
        Some((29, WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT))
    );
    s.close_surface();
    assert_eq!(s.cursor_request(), None);
}

#[test]
fn displayed_mask_and_echo_carets_follow_constrained_pango_at_each_scale() {
    use crate::platform::font::{FontRasterizer, TextRunRequest};
    let mut font = FontRasterizer::new().unwrap();
    for echo in [false, true] {
        for content in ["", "日本語é", "אבג", &"long response ".repeat(60)] {
            let mut response = Response::new(echo).unwrap();
            if !content.is_empty() {
                assert!(response.insert(content));
            }
            let shown = response_text(Some(&response));
            if !echo {
                assert!(shown.chars().all(|c| c == '•'));
            }
            for scale in [1.0, 2.0, 8.0] {
                let layout = Layout::new(320, 360).unwrap();
                let bounds = Field::new(layout.response, FieldLead::Plain)
                    .layout()
                    .text_bounds();
                let request = TextRunRequest {
                    content: &shown,
                    font_stack: FontStack::UI,
                    pixel_size: (presentation::TEXT_SIZE * scale) as u32,
                    maximum_width: Some((bounds.width * scale) as i32),
                    maximum_lines: 1,
                    alignment: TextAlignment::Start,
                    overflow: TextOverflow::EndEllipsis,
                    weight: FontWeight::Medium,
                    color: Theme::DEFAULT.palette.text,
                    tints: &[],
                };
                let tail = font.tail_cursor_x(request).unwrap();
                if shown.len() < 32 {
                    let map = font.cursor_map(request, 0, None).unwrap();
                    assert_eq!(Some(tail), map.caret_x(shown.len()));
                }
                let metrics = font
                    .line_metrics(TextRunRequest {
                        content: "Ag",
                        maximum_width: None,
                        overflow: TextOverflow::Clip,
                        ..request
                    })
                    .unwrap()
                    .scaled(1.0 / scale)
                    .unwrap();
                let x = tail / scale;
                let caret = layout.response_caret(x, metrics);
                assert!(caret.x >= bounds.x);
                assert!(caret.x + caret.width <= bounds.x + bounds.width + 0.001);
                assert!(caret.y >= bounds.y && caret.y + caret.height <= bounds.y + bounds.height);
                assert!(
                    (caret.x - bounds.x - x.clamp(0.0, bounds.width - field::CARET_WIDTH)).abs()
                        < 0.001
                );
                if shown.is_empty() {
                    assert_eq!(caret.x, bounds.x);
                }
                let physical =
                    RoundedRect::new(caret, CornerRadii::all(0.0), Theme::DEFAULT.palette.text)
                        .scaled(scale);
                assert!((physical.bounds.width - field::CARET_WIDTH * scale).abs() < 0.001);
            }
        }
    }
}

#[test]
fn blink_while_frame_blocked_retains_dirty_without_drawing() {
    let mut s = responding(false);
    s.surface.width = 640;
    s.surface.height = 480;
    s.surface.configured = true;
    s.surface.pacing.mark_render_succeeded();
    s.surface.pacing.mark_frame_submitted();
    s.sync_caret(s.started, false);
    s.advance_caret(s.started + Duration::from_millis(500));
    // The real draw path must exit before renderer/Wayland access, retaining invalidation.
    s.draw().unwrap();
    assert!(!s.surface.can_render());
    let surface = std::ptr::NonNull::<wl_surface>::dangling().as_ptr();
    let frame = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
    s.surface.surface = surface;
    s.surface.frame = frame;
    s.surface.retire_frame(frame);
    assert!(s.surface.can_render());
    s.surface.surface = ptr::null_mut();
}

#[test]
fn output_choice_is_fresh_per_request_and_stable_until_teardown() {
    let mut s = State::new(Theme::DEFAULT, 1000);
    assert!(s.begin_output_selection().is_err());
    let mut token_a = 1_u8;
    let mut token_b = 2_u8;
    let a = (&mut token_a as *mut u8).cast();
    let b = (&mut token_b as *mut u8).cast();
    s.outputs = vec![
        Output {
            name: 8,
            raw: a,
            scale: 2,
        },
        Output {
            name: 3,
            raw: b,
            scale: 1,
        },
    ];
    for (raw, name, scale) in [(a, 8, 2), (b, 3, 1)] {
        s.begin_output_selection().unwrap();
        assert_eq!(s.selected_output, None);
        assert!(!s.output_ready);
        assert!(!s.press(30));
        // Only the compositor's entered output, not registry order, determines the request.
        assert_eq!(s.entered_output(raw), Ok(scale));
        assert_eq!(s.selected_output, Some(name));
        assert_eq!(s.surface.scale, SurfaceScale::Integer(scale));
        assert!(
            !s.output_ready,
            "the corrected frame must be presented first"
        );
        let other = if raw == a { b } else { a };
        assert!(s.entered_output(other).is_err());
        assert_eq!(s.selected_output, Some(name));
        s.close_surface();
    }
    assert!(s.entered_output(ptr::null_mut()).is_err());
    s.outputs.clear(); // Address tokens must never reach native proxy destruction.
}
