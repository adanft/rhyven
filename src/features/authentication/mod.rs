//! Authentication conversation policy, independent of native objects and protected input memory.

pub(crate) const TEXT_LIMIT: usize = 4096;
pub(crate) mod enrichment;
pub(crate) mod layout;
pub(crate) const IDENTITY_LIMIT: usize = 16;
pub(crate) const EVENT_LIMIT: usize = 64;

/// Plain presentation text, never markup. Refusal preserves meaning instead of truncating it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Text(String);

impl Text {
    pub(crate) fn new(value: &str) -> Option<Self> {
        (value.len() <= TEXT_LIMIT
            && !value.chars().any(|c| {
                (c.is_control() && c != '\n' && c != '\t')
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            }))
        .then(|| Self(value.to_owned()))
    }
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RequestId(pub(crate) u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SessionId {
    pub(crate) request: RequestId,
    pub(crate) generation: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PromptId {
    pub(crate) session: SessionId,
    pub(crate) generation: u64,
}

/// Only an offered Unix uid is actionable; optional display names never replace its authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity(pub(crate) u32);

#[derive(Debug, Clone)]
pub(crate) struct Request {
    pub(crate) id: RequestId,
    pub(crate) action: Text,
    pub(crate) message: Text,
    identities: Vec<Identity>,
}

impl Request {
    pub(crate) fn new(
        id: RequestId,
        action: Text,
        message: Text,
        identities: Vec<Identity>,
    ) -> Option<Self> {
        if id.0 == 0
            || action.as_str().is_empty()
            || identities.is_empty()
            || identities.len() > IDENTITY_LIMIT
            || identities
                .iter()
                .enumerate()
                .any(|(i, uid)| identities[..i].contains(uid))
        {
            return None;
        }
        Some(Self {
            id,
            action,
            message,
            identities,
        })
    }
    pub(crate) fn identities(&self) -> &[Identity] {
        &self.identities
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The helper authenticated the selected identity; this does not prove operation success.
    Authenticated,
    Cancelled,
    Failed,
    ResourceLimit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    Waiting,
    Prompt {
        id: PromptId,
        text: Text,
        echo: bool,
    },
    Submitted,
    AttemptFailed,
    Preparing,
    Cancelling,
    Finished(Outcome),
}

/// No credentials or cookie are held in the pure model or its debug representation.
#[derive(Clone)]
pub(crate) struct Conversation {
    request: Request,
    selected: Identity,
    session: SessionId,
    last_prompt: u64,
    phase: Phase,
    notice: Option<(bool, Text)>,
    failure: Option<Text>,
    enrichment: Option<enrichment::Enrichment>,
}

impl Conversation {
    pub(crate) fn new(request: Request, current_user: Identity) -> Self {
        // Request construction guarantees at least one identity.
        let selected = request
            .identities
            .iter()
            .copied()
            .find(|uid| *uid == current_user)
            .unwrap_or(request.identities[0]);
        let session = SessionId {
            request: request.id,
            generation: 1,
        };
        Self {
            request,
            selected,
            session,
            last_prompt: 0,
            phase: Phase::Waiting,
            notice: None,
            failure: None,
            enrichment: None,
        }
    }
    pub(crate) fn request(&self) -> &Request {
        &self.request
    }
    pub(crate) fn enrich(&mut self, extra: enrichment::Enrichment) -> bool {
        if !extra.applies(&self.request, &self.phase) {
            return false;
        }
        self.enrichment = Some(extra);
        true
    }
    pub(crate) fn enrichment(&self) -> Option<&enrichment::Enrichment> {
        self.enrichment.as_ref()
    }
    pub(crate) fn account_label(&self) -> String {
        self.enrichment.as_ref().map_or_else(
            || self.selected.0.to_string(),
            |extra| extra.account_label(self.selected),
        )
    }
    pub(crate) fn selected(&self) -> Identity {
        self.selected
    }
    pub(crate) fn session(&self) -> SessionId {
        self.session
    }
    pub(crate) fn phase(&self) -> &Phase {
        &self.phase
    }
    pub(crate) fn notice(&self) -> Option<(bool, &Text)> {
        self.notice.as_ref().map(|(error, text)| (*error, text))
    }

    pub(crate) fn attempt_failed(&mut self, session: SessionId) -> bool {
        if session != self.session
            || !matches!(
                self.phase,
                Phase::Waiting | Phase::Prompt { .. } | Phase::Submitted
            )
        {
            return false;
        }
        self.phase = Phase::AttemptFailed;
        self.failure = self
            .notice
            .as_ref()
            .filter(|(error, text)| *error && !text.as_str().is_empty())
            .map(|(_, text)| text.clone())
            .or_else(|| self.failure.clone())
            .or_else(|| Text::new("Authentication failed"));
        true
    }

    pub(crate) fn failure(&self) -> Option<&Text> {
        self.failure.as_ref()
    }

    pub(crate) fn prepare(&mut self) {
        if self.phase == Phase::AttemptFailed {
            self.phase = Phase::Preparing;
        }
    }

    /// Commit this proposed transition only after the fresh-session command is admitted.
    pub(crate) fn retry(&mut self) -> Option<SessionId> {
        if !matches!(self.phase, Phase::AttemptFailed | Phase::Preparing) {
            return None;
        }
        self.session.generation = self.session.generation.checked_add(1)?;
        self.last_prompt = 0;
        self.phase = Phase::Waiting;
        Some(self.session)
    }

    /// Return the next session command. The adapter cancels and cleans the previous session first.
    pub(crate) fn select(&mut self, identity: Identity) -> Option<SessionId> {
        if !self.request.identities.contains(&identity)
            || identity == self.selected
            || matches!(self.phase, Phase::Cancelling | Phase::Finished(_))
        {
            return None;
        }
        self.session.generation = self.session.generation.checked_add(1)?;
        self.selected = identity;
        self.last_prompt = 0;
        self.notice = None;
        self.failure = None;
        self.phase = Phase::Waiting;
        Some(self.session)
    }

    pub(crate) fn prompt(&mut self, id: PromptId, text: Text, echo: bool) -> bool {
        if id.session != self.session
            || id.generation <= self.last_prompt
            || !matches!(self.phase, Phase::Waiting | Phase::Submitted)
        {
            return false;
        }
        self.last_prompt = id.generation;
        self.phase = Phase::Prompt { id, text, echo };
        true
    }

    /// Call only after the command was admitted; queue refusal leaves the prompt editable.
    pub(crate) fn submitted(&mut self, id: PromptId) -> bool {
        if !matches!(&self.phase, Phase::Prompt { id: current, .. } if *current == id) {
            return false;
        }
        self.phase = Phase::Submitted;
        self.failure = None;
        self.notice = None;
        true
    }

    pub(crate) fn inform(&mut self, session: SessionId, error: bool, text: Text) -> bool {
        if session != self.session || matches!(self.phase, Phase::Cancelling | Phase::Finished(_)) {
            return false;
        }
        self.notice = Some((error, text));
        true
    }

    pub(crate) fn cancel(&mut self) -> Option<RequestId> {
        if matches!(self.phase, Phase::Cancelling | Phase::Finished(_)) {
            return None;
        }
        self.phase = Phase::Cancelling;
        self.notice = None;
        self.failure = None;
        Some(self.request.id)
    }

    /// Terminal request delivery, not an old identity-session completion.
    pub(crate) fn finish(&mut self, request: RequestId, outcome: Outcome) -> bool {
        if request != self.request.id || matches!(self.phase, Phase::Finished(_)) {
            return false;
        }
        self.phase = Phase::Finished(outcome);
        self.failure = None;
        if outcome == Outcome::ResourceLimit {
            self.notice = Text::new(
                "Authentication service event limit reached. This request cannot continue.",
            )
            .map(|text| (true, text));
        } else if outcome == Outcome::Failed {
            if !self
                .notice
                .as_ref()
                .is_some_and(|(error, text)| *error && !text.as_str().is_empty())
            {
                self.notice = Text::new("Authentication failed").map(|text| (true, text));
            }
        } else {
            self.notice = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_retry_keeps_identity_and_request_but_invalidates_old_session_events() {
        let mut model = conversation(1000);
        let first = model.session();
        assert_eq!(model.retry(), None);
        assert!(model.attempt_failed(first));
        assert!(!model.attempt_failed(first));
        let next = model.retry().unwrap();
        assert_eq!(next.request, first.request);
        assert_eq!(next.generation, first.generation + 1);
        assert_eq!(model.selected(), Identity(1000));
        assert_eq!(model.retry(), None);
        assert!(!model.attempt_failed(first));
        assert!(!model.inform(first, true, text("late")));
        assert!(model.attempt_failed(next));
        assert_eq!(model.cancel(), Some(first.request));
        assert_eq!(model.cancel(), None);
        assert_eq!(model.retry(), None);
        assert!(!model.attempt_failed(next));
    }

    #[test]
    fn event_budget_terminal_is_not_an_account_lock_or_retryable_attempt() {
        let mut model = conversation(1000);
        let id = model.request().id;
        assert!(model.finish(id, Outcome::ResourceLimit));
        assert_eq!(model.retry(), None);
        assert_eq!(
            model.notice().unwrap().1.as_str(),
            "Authentication service event limit reached. This request cannot continue."
        );
    }
    fn text(s: &str) -> Text {
        Text::new(s).unwrap()
    }
    fn conversation(uid: u32) -> Conversation {
        Conversation::new(
            Request::new(
                RequestId(1),
                text("org.example.action"),
                text("Authenticate"),
                vec![Identity(0), Identity(1000)],
            )
            .unwrap(),
            Identity(uid),
        )
    }
    #[test]
    fn selection_uses_current_user_only_if_offered_and_invalid_choice_is_inert() {
        assert_eq!(conversation(1000).selected(), Identity(1000));
        let mut model = conversation(999);
        assert_eq!(model.selected(), Identity(0));
        assert_eq!(model.select(Identity(999)), None);
        assert_eq!(model.select(Identity(1000)).unwrap().generation, 2);
    }
    #[test]
    fn multiple_prompts_preserve_echo_and_repeated_submission_is_rejected() {
        let mut model = conversation(1000);
        let first = PromptId {
            session: model.session(),
            generation: 1,
        };
        assert!(model.prompt(first, text("Password:"), false));
        assert!(model.submitted(first));
        assert!(!model.submitted(first));
        assert!(!model.prompt(first, text("late"), false));
        let second = PromptId {
            generation: 2,
            ..first
        };
        assert!(model.prompt(second, text("Verification code:"), true));
        assert!(matches!(model.phase(), Phase::Prompt { echo: true, .. }));
    }
    #[test]
    fn identity_change_and_cancellation_make_late_events_inert() {
        let mut model = conversation(1000);
        let old = PromptId {
            session: model.session(),
            generation: 1,
        };
        model.select(Identity(0));
        assert!(!model.prompt(old, text("old"), false));
        assert!(!model.inform(old.session, true, text("old")));
        assert_eq!(model.cancel(), Some(RequestId(1)));
        assert_eq!(model.cancel(), None);
        assert!(!model.prompt(
            PromptId {
                session: model.session(),
                generation: 1
            },
            text("late"),
            false
        ));
        assert!(model.finish(RequestId(1), Outcome::Cancelled));
        assert!(!model.finish(RequestId(1), Outcome::Authenticated));
        assert_eq!(model.select(Identity(1000)), None);
    }
    #[test]
    fn text_and_identity_limits_refuse_rather_than_truncate() {
        assert!(Text::new(&"x".repeat(TEXT_LIMIT + 1)).is_none());
        assert!(Text::new("hidden\0suffix").is_none());
        assert!(Text::new("spoof\u{202e}").is_none());
        assert!(Request::new(RequestId(1), text("a"), text("m"), vec![]).is_none());
        assert!(
            Request::new(
                RequestId(1),
                text("a"),
                text("m"),
                vec![Identity(1), Identity(1)]
            )
            .is_none()
        );
    }

    #[test]
    fn cancellation_is_available_before_during_and_after_response_submission() {
        for step in 0..3 {
            let mut model = conversation(1000);
            let prompt = PromptId {
                session: model.session(),
                generation: 1,
            };
            if step > 0 {
                assert!(model.prompt(prompt, text("Question"), false));
            }
            if step > 1 {
                assert!(model.submitted(prompt));
            }
            assert_eq!(model.cancel(), Some(RequestId(1)));
            assert!(!model.inform(model.session(), true, text("late")));
            assert!(model.finish(RequestId(1), Outcome::Cancelled));
            assert_eq!(model.phase(), &Phase::Finished(Outcome::Cancelled));
        }
    }
}
