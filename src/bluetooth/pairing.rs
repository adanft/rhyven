//! What a pairing conversation looks like, with no D-Bus in it.
//!
//! Pairing is the one place in this shell where something outside asks *us* a question and waits.
//! BlueZ calls the agent, the agent has nothing to answer with until a person decides, and the
//! reply goes back minutes later or never. So the state here is shaped around that: a question
//! that is open, an answer that has not arrived yet, and the fact that either side can abandon it.

/// What BlueZ is asking on behalf of the device.
///
/// These are exactly the questions the agent interface can be asked. Which one arrives depends on
/// what both sides can do — a headset with no keypad produces a different question than a phone —
/// so none of them can be left unhandled without making some device unpairable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairingPrompt {
    /// Both sides display the same code and the user confirms they match. The common case for a
    /// phone or a modern headset, and the only one that is actually secure against interception.
    Confirm { passkey: u32 },
    /// This machine displays a code and the other device types it. `entered` counts how many
    /// digits have landed so far, which is what makes the display feel live.
    Display { passkey: u32, entered: u16 },
    /// The other device displays a code and the user types it here.
    RequestPasskey,
    /// A device too old for passkeys wants a PIN string.
    RequestPin,
    /// No code on either side. The user is only being asked whether they meant this at all.
    Authorize,
    /// An already-paired device wants access to one more service.
    AuthorizeService { uuid: String },
}

impl PairingPrompt {
    /// Whether answering this needs something typed rather than only a yes.
    pub(crate) const fn needs_input(&self) -> bool {
        matches!(self, Self::RequestPasskey | Self::RequestPin)
    }

    /// Whether the prompt shows a code the user has to compare against another screen.
    pub(crate) const fn shows_code(&self) -> bool {
        matches!(self, Self::Confirm { .. } | Self::Display { .. })
    }
}

/// One open question, and the device it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PairingRequest {
    /// The BlueZ object path of the device asking. Kept because the reply is routed by it and
    /// because a name can change under us while the question is open.
    pub device: String,
    pub prompt: PairingPrompt,
}

/// What the user decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairingAnswer {
    /// Yes, for a question that needed no value.
    Accept,
    /// A passkey the user typed.
    Passkey(u32),
    /// A PIN the user typed.
    Pin(String),
    /// No. The device is told it was refused rather than left waiting.
    Reject,
}

/// Why a pending question stopped being one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PairingEnd {
    /// The user answered.
    Answered,
    /// The other side gave up, or BlueZ withdrew the request.
    Cancelled,
}

/// The pairing conversation this shell is currently having, if any.
///
/// At most one. BlueZ asks one question at a time per agent, and a second prompt stacked on the
/// first would be asking a user to compare two codes with no way to tell which screen either
/// belongs to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PairingState {
    pending: Option<PairingRequest>,
}

impl PairingState {
    pub(crate) fn pending(&self) -> Option<&PairingRequest> {
        self.pending.as_ref()
    }

    /// Opens a question.
    ///
    /// A request arriving while one is already open replaces it. That is not a policy choice so
    /// much as the only honest option: the earlier one is already unanswerable — whoever asked it
    /// has moved on — and keeping it would leave a dialog on screen that no longer routes
    /// anywhere.
    pub(crate) fn ask(&mut self, request: PairingRequest) -> Option<PairingRequest> {
        self.pending.replace(request)
    }

    /// Closes the open question, handing it back so the caller can route the reply.
    pub(crate) fn resolve(&mut self, end: PairingEnd) -> Option<(PairingRequest, PairingEnd)> {
        self.pending.take().map(|request| (request, end))
    }

    /// Closes a question only if it is still the one about this device.
    ///
    /// Guarded because a cancel can arrive after the request it refers to was already replaced.
    /// Taking the current one on that signal would dismiss a dialog the user is looking at, for a
    /// device they are no longer being asked about.
    pub(crate) fn cancel(&mut self, device: &str) -> Option<PairingRequest> {
        if self
            .pending
            .as_ref()
            .is_some_and(|open| open.device == device)
        {
            return self.pending.take();
        }
        None
    }

    /// Whether an answer is one this question can take.
    ///
    /// A passkey typed into a yes-or-no prompt is not a mistake worth guessing at — it means the
    /// answer was routed to the wrong question, and honouring it would confirm a pairing the user
    /// never saw the code for.
    pub(crate) fn accepts(&self, answer: &PairingAnswer) -> bool {
        let Some(request) = self.pending.as_ref() else {
            return false;
        };
        match (&request.prompt, answer) {
            (_, PairingAnswer::Reject) => true,
            (PairingPrompt::RequestPasskey, PairingAnswer::Passkey(_)) => true,
            (PairingPrompt::RequestPin, PairingAnswer::Pin(_)) => true,
            (
                PairingPrompt::Confirm { .. }
                | PairingPrompt::Display { .. }
                | PairingPrompt::Authorize
                | PairingPrompt::AuthorizeService { .. },
                PairingAnswer::Accept,
            ) => true,
            _ => false,
        }
    }
}

/// Whether a typed passkey is one BlueZ will take.
///
/// Six decimal digits, which is what the specification defines and what every device displays. A
/// longer number would be truncated somewhere on its way to the radio, which is worse than being
/// refused here.
pub(crate) fn parse_passkey(typed: &str) -> Option<u32> {
    let trimmed = typed.trim();
    if trimmed.is_empty() || trimmed.len() > 6 || !trimmed.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    trimmed.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(device: &str, prompt: PairingPrompt) -> PairingRequest {
        PairingRequest {
            device: device.into(),
            prompt,
        }
    }

    #[test]
    fn only_one_question_is_open_at_a_time() {
        let mut state = PairingState::default();
        state.ask(request(
            "/dev/a",
            PairingPrompt::Confirm { passkey: 123_456 },
        ));

        // The earlier one is already unanswerable, and keeping it would leave a dialog that no
        // longer routes anywhere.
        let displaced = state.ask(request("/dev/b", PairingPrompt::Authorize));

        assert_eq!(
            displaced.map(|request| request.device),
            Some("/dev/a".into())
        );
        assert_eq!(
            state.pending().map(|request| request.device.as_str()),
            Some("/dev/b")
        );
    }

    #[test]
    fn a_cancel_for_a_replaced_request_leaves_the_open_one_alone() {
        let mut state = PairingState::default();
        state.ask(request("/dev/a", PairingPrompt::Authorize));
        state.ask(request("/dev/b", PairingPrompt::Authorize));

        // Otherwise a late cancel would dismiss a dialog the user is looking at, for a device
        // they are no longer being asked about.
        assert!(state.cancel("/dev/a").is_none());
        assert_eq!(
            state.pending().map(|request| request.device.as_str()),
            Some("/dev/b")
        );

        assert!(state.cancel("/dev/b").is_some());
        assert!(state.pending().is_none());
    }

    #[test]
    fn resolving_hands_back_what_the_reply_has_to_be_routed_to() {
        let mut state = PairingState::default();
        state.ask(request("/dev/a", PairingPrompt::Confirm { passkey: 42 }));

        let (resolved, end) = state
            .resolve(PairingEnd::Answered)
            .expect("a pending request");

        assert_eq!(resolved.device, "/dev/a");
        assert_eq!(end, PairingEnd::Answered);
        assert!(state.pending().is_none());
        // Resolving twice answers nothing rather than answering the same question again.
        assert!(state.resolve(PairingEnd::Answered).is_none());
    }

    #[test]
    fn an_answer_meant_for_another_question_is_refused() {
        let mut state = PairingState::default();
        state.ask(request("/dev/a", PairingPrompt::Confirm { passkey: 42 }));

        // Honouring a typed passkey here would confirm a pairing the user never saw a code for.
        assert!(!state.accepts(&PairingAnswer::Passkey(42)));
        assert!(!state.accepts(&PairingAnswer::Pin("0000".into())));
        assert!(state.accepts(&PairingAnswer::Accept));
    }

    #[test]
    fn a_typed_question_takes_only_what_it_asked_for() {
        let mut state = PairingState::default();
        state.ask(request("/dev/a", PairingPrompt::RequestPasskey));
        assert!(state.accepts(&PairingAnswer::Passkey(1)));
        assert!(!state.accepts(&PairingAnswer::Accept));

        state.ask(request("/dev/a", PairingPrompt::RequestPin));
        assert!(state.accepts(&PairingAnswer::Pin("1234".into())));
        assert!(!state.accepts(&PairingAnswer::Passkey(1)));
    }

    #[test]
    fn refusing_is_always_a_valid_answer() {
        let mut state = PairingState::default();

        for prompt in [
            PairingPrompt::Confirm { passkey: 1 },
            PairingPrompt::Display {
                passkey: 1,
                entered: 0,
            },
            PairingPrompt::RequestPasskey,
            PairingPrompt::RequestPin,
            PairingPrompt::Authorize,
            PairingPrompt::AuthorizeService { uuid: "x".into() },
        ] {
            state.ask(request("/dev/a", prompt));
            assert!(state.accepts(&PairingAnswer::Reject));
        }
    }

    #[test]
    fn nothing_is_accepted_when_nothing_was_asked() {
        let state = PairingState::default();

        assert!(!state.accepts(&PairingAnswer::Accept));
        assert!(!state.accepts(&PairingAnswer::Reject));
    }

    #[test]
    fn a_passkey_is_six_digits_or_it_is_not_one() {
        assert_eq!(parse_passkey("123456"), Some(123_456));
        // Leading zeros are real: a code shown as 000042 is forty-two.
        assert_eq!(parse_passkey("000042"), Some(42));
        assert_eq!(parse_passkey(" 42 "), Some(42));

        // Longer than the specification allows would be truncated somewhere on its way to the
        // radio, which is worse than being refused here.
        assert!(parse_passkey("1234567").is_none());
        assert!(parse_passkey("").is_none());
        assert!(parse_passkey("12a4").is_none());
        assert!(parse_passkey("-1").is_none());
    }

    #[test]
    fn each_prompt_knows_what_it_needs_from_the_user() {
        assert!(PairingPrompt::RequestPasskey.needs_input());
        assert!(PairingPrompt::RequestPin.needs_input());
        assert!(!PairingPrompt::Authorize.needs_input());
        assert!(!PairingPrompt::Confirm { passkey: 1 }.needs_input());

        // A code on screen is what the user compares against the other device.
        assert!(PairingPrompt::Confirm { passkey: 1 }.shows_code());
        assert!(
            PairingPrompt::Display {
                passkey: 1,
                entered: 0
            }
            .shows_code()
        );
        assert!(!PairingPrompt::Authorize.shows_code());
        assert!(!PairingPrompt::RequestPasskey.shows_code());
    }
}
