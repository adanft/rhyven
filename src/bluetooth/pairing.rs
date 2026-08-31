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
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairingPrompt {
    /// Both sides display the same code and the user confirms they match. The common case for a
    /// phone or a modern headset, and the only one that is actually secure against interception.
    Confirm { passkey: u32 },
    /// This machine displays a code and the other device types it. `entered` counts how many
    /// digits have landed so far, which is what makes the display feel live.
    DisplayPasskey { passkey: u32, entered: u16 },
    /// This machine displays a legacy PIN and the other device types it.
    ///
    /// Kept apart from a passkey rather than folded into it: a PIN is a string. It can carry
    /// leading zeros, and nothing in the specification says it is decimal — parsing one into a
    /// number drops exactly the characters the user has to read off the screen.
    DisplayPin { pin: String },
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
}

/// One open question, and the device it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PairingRequest {
    /// The BlueZ object path of the device asking. Kept because the reply is routed by it and
    /// because a name can change under us while the question is open.
    pub device: String,
    /// What to call it, taken once when the question opened.
    ///
    /// Taken once for the same reason the path is kept: a device may be renamed, or stop
    /// answering, while somebody is reading the question — and a question that changed who it
    /// was about halfway through would be worse than one that named nothing.
    ///
    /// `None` when BlueZ knows no name for it. The wording then falls back to what it always
    /// said, because a path is not a name and showing one would be answering "which device" with
    /// something nobody can check against the thing in their hand.
    pub name: Option<String>,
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

    /// Opens a question, or refuses it because one is already open.
    ///
    /// Refusing rather than replacing. A second request means another device is asking while the
    /// user is still deciding about the first, and BlueZ treats a refusal as "this agent is busy"
    /// — it can fall back to another handler. Replacing would drop the open question silently and
    /// leave the first device waiting on an answer nobody is going to give.
    pub(crate) fn ask(&mut self, request: PairingRequest) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.pending = Some(request);
        true
    }

    /// Closes the open question, handing it back so the caller can route the reply.
    pub(crate) fn resolve(&mut self, end: PairingEnd) -> Option<(PairingRequest, PairingEnd)> {
        self.pending.take().map(|request| (request, end))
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
        matches!(
            (&request.prompt, answer),
            (_, PairingAnswer::Reject)
                | (PairingPrompt::RequestPasskey, PairingAnswer::Passkey(_))
                | (PairingPrompt::RequestPin, PairingAnswer::Pin(_))
                | (
                    PairingPrompt::Confirm { .. }
                        | PairingPrompt::DisplayPasskey { .. }
                        | PairingPrompt::DisplayPin { .. }
                        | PairingPrompt::Authorize
                        | PairingPrompt::AuthorizeService { .. },
                    PairingAnswer::Accept,
                )
        )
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
            name: None,
            device: device.into(),
            prompt,
        }
    }

    #[test]
    fn a_second_question_is_refused_rather_than_replacing_the_open_one() {
        let mut state = PairingState::default();
        assert!(state.ask(request(
            "/dev/a",
            PairingPrompt::Confirm { passkey: 123_456 },
        )));

        // Refused, so the caller can tell BlueZ this agent is busy and let it fall back. Taking
        // the new one would drop the open question silently and leave the first device waiting.
        assert!(!state.ask(request("/dev/b", PairingPrompt::Authorize)));
        assert_eq!(
            state.pending().map(|request| request.device.as_str()),
            Some("/dev/a")
        );
    }

    #[test]
    fn resolving_hands_back_what_the_reply_has_to_be_routed_to() {
        let mut state = PairingState::default();
        let _ = state.ask(request("/dev/a", PairingPrompt::Confirm { passkey: 42 }));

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
        let _ = state.ask(request("/dev/a", PairingPrompt::Confirm { passkey: 42 }));

        // Honouring a typed passkey here would confirm a pairing the user never saw a code for.
        assert!(!state.accepts(&PairingAnswer::Passkey(42)));
        assert!(!state.accepts(&PairingAnswer::Pin("0000".into())));
        assert!(state.accepts(&PairingAnswer::Accept));
    }

    #[test]
    fn a_typed_question_takes_only_what_it_asked_for() {
        let mut state = PairingState::default();
        let _ = state.ask(request("/dev/a", PairingPrompt::RequestPasskey));
        assert!(state.accepts(&PairingAnswer::Passkey(1)));
        assert!(!state.accepts(&PairingAnswer::Accept));

        // Resolved first: a second question is refused while one is open.
        state.resolve(PairingEnd::Answered);
        let _ = state.ask(request("/dev/a", PairingPrompt::RequestPin));
        assert!(state.accepts(&PairingAnswer::Pin("1234".into())));
        assert!(!state.accepts(&PairingAnswer::Passkey(1)));
    }

    #[test]
    fn refusing_is_always_a_valid_answer() {
        let mut state = PairingState::default();

        for prompt in [
            PairingPrompt::Confirm { passkey: 1 },
            PairingPrompt::DisplayPasskey {
                passkey: 1,
                entered: 0,
            },
            PairingPrompt::DisplayPin { pin: "0000".into() },
            PairingPrompt::RequestPasskey,
            PairingPrompt::RequestPin,
            PairingPrompt::Authorize,
            PairingPrompt::AuthorizeService { uuid: "x".into() },
        ] {
            state.resolve(PairingEnd::Cancelled);
            let _ = state.ask(request("/dev/a", prompt));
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
        // A code already on screen is compared, not typed.
        assert!(!PairingPrompt::DisplayPin { pin: "0042".into() }.needs_input());
    }
}

/// How often to ask the adapter whether a bonding has landed.
///
/// Short because the answer is expected almost at once: this is the gap between saying yes and
/// two radios that have already agreed finishing their handshake.
const LINK_POLL: Duration = Duration::from_millis(400);

/// How long that is worth waiting for. Bonding after an answer is a handshake between two radios
/// that have already agreed — it takes a moment or it is not going to happen.
const LINK_DEADLINE: Duration = Duration::from_secs(20);

/// A pairing that was accepted and is being followed through to a working link.
///
/// `Pair` bonds and stops, so an accepted question leaves half an act done: the link still has to
/// go up, and the panel that asked is already gone by then, because taking the compositor's grab
/// dismisses whatever held it. This carries what is left.
///
/// Owns its own schedule. The runtime that polls it asks whether a look is due and tells it a
/// look happened; when to look again and when to stop are this type's business, which is what
/// keeps two constants out of a loop that has no other reason to know them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PairingLink {
    device: String,
    /// When to ask the adapter again whether the bonding landed.
    next: Duration,
    /// When to stop asking.
    deadline: Duration,
}

impl PairingLink {
    /// Starts following a device through, with the first look one poll away.
    pub(crate) fn following(device: String, now: Duration) -> Self {
        Self {
            device,
            next: now.saturating_add(LINK_POLL),
            deadline: now.saturating_add(LINK_DEADLINE),
        }
    }

    /// The object path to ask the adapter about.
    pub(crate) fn device(&self) -> &str {
        &self.device
    }

    /// Whether the moment to ask again has come.
    pub(crate) fn is_due(&self, now: Duration) -> bool {
        now >= self.next
    }

    /// Whether it has run out of time to land.
    pub(crate) fn has_expired(&self, now: Duration) -> bool {
        now >= self.deadline
    }

    /// Records that a look happened and nothing had landed yet.
    pub(crate) fn looked(&mut self, now: Duration) {
        self.next = now.saturating_add(LINK_POLL);
    }

    /// How long the loop may sleep before this is owed a look.
    ///
    /// Nothing else will wake it for this: BlueZ announces the bonding to nobody on this side, so
    /// the only thing that notices is the loop coming back to ask.
    pub(crate) fn until_due(&self, now: Duration) -> Duration {
        self.next.saturating_sub(now)
    }
}

/// What to do about a pairing being followed through, on one turn of the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkStep {
    /// Not yet: either the moment to ask again has not come, or the answer was "not bonded".
    Wait,
    /// Bonded. Bring the link up, which is the half of the act `Pair` does not do.
    Connect,
    /// It was never going to. Stop asking rather than asking for the rest of the session.
    GiveUp,
}

/// One turn's decision, as a function of the clock and what the adapter says.
///
/// Pure so the policy can be read and tested without an adapter: the only thing this side does
/// with a bus is ask one question and make one call, and neither belongs in the deciding.
pub(crate) const fn link_step(paired: bool, due: bool, expired: bool) -> LinkStep {
    match (paired, expired, due) {
        // A bonding that landed is followed through even on the turn it runs out of time: the
        // deadline exists to stop asking, not to refuse an answer already in hand.
        (true, _, true) => LinkStep::Connect,
        (_, true, _) => LinkStep::GiveUp,
        _ => LinkStep::Wait,
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    /// A pairing the user accepted is followed through to a working link.
    ///
    /// `Pair` bonds and stops, so saying yes leaves half an act done — and the panel that asked
    /// for it is gone by then, because the question took the compositor's grab and taking one
    /// dismisses whatever held it. This side has to finish what it started.
    #[test]
    fn an_accepted_pairing_is_followed_through_to_a_link() {
        // Before the moment to look, nothing is asked of the adapter at all.
        assert_eq!(link_step(false, false, false), LinkStep::Wait);
        assert_eq!(link_step(true, false, false), LinkStep::Wait);

        // Bonded: bring the link up, which is the half `Pair` does not do.
        assert_eq!(link_step(true, true, false), LinkStep::Connect);

        // Not bonded yet: look again next turn rather than giving up on the first no.
        assert_eq!(link_step(false, true, false), LinkStep::Wait);

        // Out of time and still not bonded: stop asking. A device that was never going to bond
        // must not be polled for the rest of the session.
        assert_eq!(link_step(false, true, true), LinkStep::GiveUp);
        assert_eq!(link_step(false, false, true), LinkStep::GiveUp);

        // And a bonding that landed on the very turn the clock ran out is still followed through:
        // the deadline is there to stop asking, not to refuse an answer already in hand.
        assert_eq!(link_step(true, true, true), LinkStep::Connect);
    }

    /// The schedule the link keeps for itself, which used to be two constants a loop had to know.
    #[test]
    fn a_link_is_looked_at_often_and_given_up_on_before_the_session_ends() {
        let start = Duration::from_secs(100);
        let link = PairingLink::following("/org/bluez/hci0/dev_AA".to_owned(), start);

        // Nothing is asked the instant the answer is given: the handshake has not had a moment.
        assert!(!link.is_due(start));
        assert!(!link.has_expired(start));

        // Looked at often enough to be worth calling a follow-through.
        assert!(
            link.until_due(start) < Duration::from_secs(1),
            "a follow-through nobody looks at within a second is not one"
        );
        assert!(link.is_due(start + link.until_due(start)));

        // And given up on long before a device could sit there being asked about all session.
        assert!(link.has_expired(start + Duration::from_secs(60)));
        assert!(!link.has_expired(start + Duration::from_secs(1)));
    }

    /// A look that found nothing schedules the next one from now, not from when the last was due,
    /// so a loop that was busy does not come straight back with a burst of catch-up reads.
    #[test]
    fn a_look_that_found_nothing_waits_again_from_the_moment_it_looked() {
        let start = Duration::from_secs(100);
        let mut link = PairingLink::following("/org/bluez/hci0/dev_AA".to_owned(), start);
        let gap = link.until_due(start);

        // The loop came back late — much later than the look was owed.
        let late = start + Duration::from_secs(5);
        assert!(link.is_due(late));
        link.looked(late);

        assert!(!link.is_due(late), "the look just happened");
        assert_eq!(link.until_due(late), gap, "the next one is a full gap away");
    }

    #[test]
    fn a_link_answers_for_the_device_it_was_started_for() {
        let link = PairingLink::following("/org/bluez/hci0/dev_AA".to_owned(), Duration::ZERO);
        assert_eq!(link.device(), "/org/bluez/hci0/dev_AA");
    }
}
