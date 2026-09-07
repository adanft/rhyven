use super::*;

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
        (layout.response, Focus::Response, 1, palette.surface_hover),
        (layout.cancel, Focus::Cancel, 2, palette.surface_hover),
        (layout.proceed, Focus::Continue, 3, palette.secondary),
        (layout.identity, Focus::Identity, 4, palette.surface_hover),
    ] {
        s.pointer_position = Some((bounds.x as i32 + 1, bounds.y as i32 + 1));
        assert!(s.refresh_hover());
        let dialog = s.dialog.as_ref().unwrap();
        assert_eq!(dialog.hovered, Some(control));
        assert_eq!(dialog.focus, Focus::Response);
        assert_eq!(dialog.shapes(layout, &palette)[shape].fill, color);
        s.clear_pointer();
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
                let layout = Layout::new(220, 224).unwrap();
                let bounds = Field::new(layout.response, FieldLead::Plain)
                    .layout()
                    .text_bounds();
                let request = TextRunRequest {
                    content: &shown,
                    font_stack: FontStack::UI,
                    pixel_size: (field::TEXT_SIZE * scale) as u32,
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
