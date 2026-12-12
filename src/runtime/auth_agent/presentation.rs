//! Polkit-local typography and public presentation; no backend enrichment or secret storage.
use super::*;
use crate::shared::ui::Color;

pub(super) const TEXT_SIZE: f32 = 16.0;

pub(super) struct PublicLines {
    pub body: Vec<String>,
    pub above: Vec<String>,
    pub error: Vec<String>,
    pub message_end: usize,
    pub prompt_start: usize,
}

#[cfg(test)]
pub(super) fn public_lines(
    model: &Conversation,
    caps_lock: bool,
    wrap: impl FnMut(&str) -> Result<Vec<String>, String>,
) -> Result<PublicLines, String> {
    public_lines_in(model, caps_lock, crate::shared::i18n::Language::En, wrap)
}

/// Uses only the public conversation fields. The caller shapes every section with one style.
pub(super) fn public_lines_in(
    model: &Conversation,
    caps_lock: bool,
    language: crate::shared::i18n::Language,
    mut wrap: impl FnMut(&str) -> Result<Vec<String>, String>,
) -> Result<PublicLines, String> {
    use crate::shared::i18n::{tr, tr_str};
    let mut body = if model.request().message.as_str().is_empty() {
        Vec::new()
    } else {
        wrap(model.request().message.as_str())?
    };
    if let Some(extra) = model.enrichment() {
        if let Some(description) = &extra.policy.description {
            body.extend(wrap(&format!(
                "{}: {}",
                tr(language, "Policy"),
                description.as_str()
            ))?);
        }
        if let Some(vendor) = &extra.policy.vendor {
            body.extend(wrap(&format!(
                "{}: {}",
                tr(language, "Policy vendor"),
                vendor.as_str()
            ))?);
        }
    }
    let message_end = body.len();
    body.extend(wrap(model.request().action.as_str())?);
    let mut above = Vec::new();
    let mut error_lines = Vec::new();
    if let Some(failure) = model.failure() {
        let failed = tr(language, "Authentication failed");
        error_lines.extend(wrap(failed)?);
        if !failure.as_str().is_empty() && failure.as_str() != "Authentication failed" {
            let localized = tr_str(language, failure.as_str()).unwrap_or(failure.as_str());
            error_lines.extend(wrap(localized)?);
        }
    }
    if let Some((error, notice)) = model.notice() {
        if notice.as_str().is_empty()
            || error && model.failure().is_some_and(|failure| failure == notice)
        {
            // Empty notices have no visual band.
        } else if error {
            let localized = tr_str(language, notice.as_str()).unwrap_or(notice.as_str());
            error_lines.extend(wrap(localized)?);
        } else {
            let localized = tr_str(language, notice.as_str()).unwrap_or(notice.as_str());
            above.extend(wrap(localized)?);
        }
    }
    if let Some(status) = processing(model.phase()) {
        above.extend(wrap(tr(language, status))?);
    }
    if caps_lock && matches!(model.phase(), Phase::Prompt { .. }) {
        above.extend(wrap(tr(language, "Caps Lock is on"))?);
    }
    let prompt_start = above.len();
    if let Some(prompt) = prompt_label(model.phase()).filter(|text| !text.is_empty()) {
        above.extend(wrap(prompt)?);
    }
    Ok(PublicLines {
        body,
        above,
        error: error_lines,
        message_end,
        prompt_start,
    })
}

pub(super) fn style(scale: f32, color: Color) -> TextStyle {
    TextStyle::new(FontStack::UI, TEXT_SIZE * scale, color)
}

pub(super) fn prompt_label(phase: &Phase) -> Option<&str> {
    match phase {
        Phase::Prompt { text, echo, .. } => {
            let trimmed = text.as_str().trim();
            let generic = trimmed.eq_ignore_ascii_case("Password")
                || trimmed.eq_ignore_ascii_case("Password:");
            (*echo || !generic).then_some(text.as_str())
        }
        _ => None,
    }
}

pub(super) fn processing(phase: &Phase) -> Option<&'static str> {
    match phase {
        Phase::Waiting | Phase::Preparing => Some("Waiting for authentication…"),
        Phase::Submitted => Some("Checking response…"),
        Phase::Cancelling => Some("Cancelling authentication…"),
        Phase::Finished(crate::features::authentication::Outcome::Failed) => {
            Some("Request ended. Close this dialog and retry the operation.")
        }
        Phase::Finished(crate::features::authentication::Outcome::ResourceLimit) => {
            Some("Request ended. Close this dialog and retry the operation.")
        }
        _ => None,
    }
}

pub(super) fn continue_colors(
    enabled: bool,
    hovered: bool,
    palette: &crate::theme::Palette,
) -> (Color, Color) {
    if !enabled {
        (palette.background, palette.text_muted)
    } else if hovered {
        let controls = crate::shared::ui::ControlColors::resolve(palette);
        (controls.hover, controls.hover_ink)
    } else {
        (palette.primary, palette.on_accent)
    }
}

pub(super) fn cancel_colors(
    checking: bool,
    hovered: bool,
    palette: &crate::theme::Palette,
) -> (Color, Color) {
    let controls = crate::shared::ui::ControlColors::resolve(palette);
    if checking {
        (controls.background, palette.primary)
    } else if hovered {
        (controls.hover, controls.hover_ink)
    } else {
        (controls.background, palette.text)
    }
}

/// Ink center is measured from the baseline upward, under the exact painted constraint.
pub(super) fn response_baseline(field: Rect, normal: f32, mask_ink: Option<f32>) -> f32 {
    mask_ink.map_or(normal, |ink| field.y + field.height * 0.5 + ink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::authentication::{RequestId, SessionId, Text as Message};

    #[test]
    fn only_recognized_hidden_password_labels_are_suppressed() {
        for echo in [false, true] {
            for content in [
                "Password",
                " PASSWORD: ",
                "OTP:",
                "PIN:",
                "Contraseña:",
                "Password for root:",
            ] {
                let phase = Phase::Prompt {
                    id: PromptId {
                        session: SessionId {
                            request: RequestId(1),
                            generation: 1,
                        },
                        generation: 1,
                    },
                    text: Message::new(content).unwrap(),
                    echo,
                };
                let generic = matches!(content, "Password" | " PASSWORD: ");
                assert_eq!(prompt_label(&phase), (echo || !generic).then_some(content));
            }
        }
    }

    #[test]
    fn polkit_styles_are_sixteen_pixels_and_hover_matches_shared_controls() {
        let palette = Theme::DEFAULT.palette;
        for scale in [1.0, 2.0, 8.0] {
            assert_eq!(style(scale, palette.text).size, 16.0 * scale);
            assert_eq!(style(scale, palette.text).weight, FontWeight::Medium);
        }
        assert_eq!(
            continue_colors(true, true, &palette),
            (
                crate::shared::ui::ControlColors::resolve(&palette).hover,
                palette.on_accent
            )
        );
        assert_eq!(
            continue_colors(true, false, &palette),
            (palette.primary, palette.on_accent)
        );
        assert_eq!(
            continue_colors(false, true, &palette),
            (palette.background, palette.text_muted)
        );
        assert_eq!(processing(&Phase::Submitted), Some("Checking response…"));
        assert_eq!(
            cancel_colors(false, true, &palette),
            continue_colors(true, true, &palette)
        );
    }

    #[test]
    fn sections_keep_real_message_action_prompt_and_latest_notice_without_invented_metadata() {
        let request = Request::new(
            RequestId(1),
            Message::new("org.example.action").unwrap(),
            Message::new("Supplied message intact").unwrap(),
            vec![Identity(0)],
        )
        .unwrap();
        let mut model = Conversation::new(request, Identity(0));
        let id = PromptId {
            session: model.session(),
            generation: 1,
        };
        model.prompt(id, Message::new("One-time code:").unwrap(), false);
        model.inform(
            model.session(),
            false,
            Message::new("Use your token").unwrap(),
        );
        let wrap = |text: &str| Ok(vec![text.to_owned()]);
        let initial = public_lines(&model, false, wrap).unwrap();
        assert_eq!(
            initial.body,
            ["Supplied message intact", "org.example.action"]
        );
        assert_eq!(initial.above, ["Use your token", "One-time code:"]);
        assert!(initial.error.is_empty());
        model.inform(
            model.session(),
            true,
            Message::new("Token rejected").unwrap(),
        );
        let latest = public_lines(&model, false, wrap).unwrap();
        assert_eq!(
            latest.body,
            ["Supplied message intact", "org.example.action"]
        );
        assert_eq!(latest.above, ["One-time code:"]);
        assert_eq!(latest.error, ["Token rejected"]);
        assert_eq!(latest.message_end, 1);
        assert_eq!(latest.prompt_start, 0);
    }

    #[test]
    fn checking_and_terminal_failure_are_public_text_not_button_decoration() {
        let request = Request::new(
            RequestId(1),
            Message::new("action").unwrap(),
            Message::new("message").unwrap(),
            vec![Identity(0)],
        )
        .unwrap();
        let mut model = Conversation::new(request, Identity(0));
        let prompt = PromptId {
            session: model.session(),
            generation: 1,
        };
        model.prompt(prompt, Message::new("Password:").unwrap(), false);
        model.submitted(prompt);
        let wrap = |text: &str| Ok(vec![text.to_owned()]);
        let checking = public_lines(&model, false, wrap).unwrap();
        assert_eq!(checking.above, ["Checking response…"]);
        assert!(checking.error.is_empty());
        model.finish(
            RequestId(1),
            crate::features::authentication::Outcome::Failed,
        );
        let failed = public_lines(&model, false, wrap).unwrap();
        assert_eq!(failed.error, ["Authentication failed"]);
        assert_eq!(
            failed.above,
            ["Request ended. Close this dialog and retry the operation."]
        );
        let layout = Layout::content(
            640,
            360,
            20.0,
            [80.0, 100.0],
            false,
            crate::features::authentication::layout::TextRows {
                body: failed.body.len(),
                above: failed.above.len(),
                error: failed.error.len(),
            },
        )
        .unwrap();
        assert!(layout.above.y + layout.above.height <= layout.response.y);
        assert!(layout.response.y + layout.response.height <= layout.error.y);
        assert!(layout.error.y + layout.error.height <= layout.cancel.y);
    }

    #[test]
    fn failed_attempt_keeps_information_out_of_the_error_band() {
        for (error, notice) in [
            (false, "Use your token"),
            (true, "Token rejected"),
            (false, ""),
            (true, ""),
            (false, "Authentication failed"),
        ] {
            let request = Request::new(
                RequestId(1),
                Message::new("action").unwrap(),
                Message::new("message").unwrap(),
                vec![Identity(0), Identity(1)],
            )
            .unwrap();
            let mut model = Conversation::new(request, Identity(0));
            model.inform(model.session(), error, Message::new(notice).unwrap());
            assert!(model.attempt_failed(model.session()));
            let wrap = |text: &str| Ok(vec![text.to_owned()]);
            let lines = public_lines(&model, false, wrap).unwrap();
            let mut expected_error = vec!["Authentication failed"];
            if error && !notice.is_empty() {
                expected_error.push(notice);
            }
            let expected_info: Vec<_> = (!error && !notice.is_empty())
                .then_some(notice)
                .into_iter()
                .collect();
            assert_eq!(
                lines.error, expected_error,
                "notice: {notice:?}, error: {error}"
            );
            assert_eq!(
                lines.above, expected_info,
                "notice: {notice:?}, error: {error}"
            );
            model.prepare();
            let next = model.retry().unwrap();
            let prompt = PromptId {
                session: next,
                generation: 1,
            };
            assert!(model.prompt(prompt, Message::new("Password:").unwrap(), false));
            assert_eq!(
                public_lines(&model, false, wrap).unwrap().error,
                expected_error
            );
            model.inform(next, false, Message::new("New information").unwrap());
            let updated = public_lines(&model, false, wrap).unwrap();
            assert_eq!(updated.above, ["New information"]);
            assert_eq!(updated.error, expected_error);
            assert!(model.submitted(prompt));
            assert!(public_lines(&model, false, wrap).unwrap().error.is_empty());
        }
    }

    #[test]
    fn sticky_failure_and_new_notices_keep_their_classifications_without_duplicates() {
        let request = Request::new(
            RequestId(1),
            Message::new("action").unwrap(),
            Message::new("message").unwrap(),
            vec![Identity(0), Identity(1)],
        )
        .unwrap();
        let mut model = Conversation::new(request, Identity(0));
        let wrap = |text: &str| Ok(vec![text.to_owned()]);
        model.inform(
            model.session(),
            true,
            Message::new("Policy notice").unwrap(),
        );
        assert!(model.attempt_failed(model.session()));
        let next = model.retry().unwrap();
        for (error, text, expected_info, expected_errors) in [
            (
                false,
                "Policy notice",
                vec!["Policy notice", "Waiting for authentication…"],
                vec!["Authentication failed", "Policy notice"],
            ),
            (
                true,
                "Policy notice",
                vec!["Waiting for authentication…"],
                vec!["Authentication failed", "Policy notice"],
            ),
            (
                true,
                "New error",
                vec!["Waiting for authentication…"],
                vec!["Authentication failed", "Policy notice", "New error"],
            ),
            (
                false,
                "",
                vec!["Waiting for authentication…"],
                vec!["Authentication failed", "Policy notice"],
            ),
        ] {
            model.inform(next, error, Message::new(text).unwrap());
            let lines = public_lines(&model, false, wrap).unwrap();
            assert_eq!(
                lines.above, expected_info,
                "notice {text:?}, error: {error}"
            );
            assert_eq!(
                lines.error, expected_errors,
                "notice {text:?}, error: {error}"
            );
        }
        assert!(model.attempt_failed(next));
        assert_eq!(
            public_lines(&model, false, wrap).unwrap().error,
            ["Authentication failed", "Policy notice"]
        );
        let mut cancelled = model.clone();
        assert!(cancelled.cancel().is_some());
        assert!(
            public_lines(&cancelled, false, wrap)
                .unwrap()
                .error
                .is_empty()
        );
        assert!(model.select(Identity(1)).is_some());
        assert!(public_lines(&model, false, wrap).unwrap().error.is_empty());
    }

    #[test]
    fn failed_attempt_preserves_backend_policy_text_without_inventing_a_timeout() {
        let request = Request::new(
            RequestId(1),
            Message::new("action").unwrap(),
            Message::new("message").unwrap(),
            vec![Identity(0)],
        )
        .unwrap();
        let mut model = Conversation::new(request, Identity(0));
        model.inform(
            model.session(),
            true,
            Message::new("Backend policy: try later").unwrap(),
        );
        assert!(model.attempt_failed(model.session()));
        let lines = public_lines(&model, false, |text| Ok(vec![text.to_owned()])).unwrap();
        assert_eq!(
            lines.error,
            ["Authentication failed", "Backend policy: try later"]
        );
        assert!(lines.above.is_empty());
        let old = model.session();
        let next = model.retry().unwrap();
        assert_eq!(next.request, old.request);
        assert_eq!(next.generation, old.generation + 1);
        assert!(model.retry().is_none());
        assert!(!model.attempt_failed(old));
        assert_eq!(model.phase(), &Phase::Waiting);
    }
}
