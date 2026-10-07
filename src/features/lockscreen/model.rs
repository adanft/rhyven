//! What the lock screen knows and how it answers, apart from anything that draws or asks.
//!
//! The model never holds the checker. It says `Submit` and the session does the asking, then
//! tells the model which question it asked through [`Lockscreen::submitted`]; the answer comes
//! back as an [`Event::Outcome`] carrying that same number, so an answer to a question the field
//! has since been cleared and retyped for is recognised as old and dropped. Keeping the checker
//! out of here is what lets every rule below be tested without a fork or a pipe.
//!
//! The password lives in a [`Secret`] — one locked page — and this type keeps only a character
//! count beside it, for the dots the field draws. Nothing here ever reads the bytes.

use crate::platform::pam::{Generation, Outcome, Secret};
use std::path::PathBuf;

/// What the field says when the stack refused a password and gave no words of its own.
const WRONG_PASSWORD: &str = "Wrong password";
/// What the field says when a question could not be asked and the failure carried no text.
const AUTHENTICATION_FAILED: &str = "Authentication failed";
/// What the field says once the checker itself is gone. Permanent: no password can be checked
/// again in this process, and saying so beats rejecting the right one in silence.
const AUTHENTICATION_UNAVAILABLE: &str = "Authentication is unavailable";

/// Where the lock is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// The lock was requested and the compositor has not yet said the outputs are covered.
    /// Nothing typed here is kept: a keystroke before `locked` may still reach another client.
    Locking,
    /// Covered and listening.
    Locked,
    /// One password is with the checker; the number says which question.
    Checking(Generation),
    /// The stack accepted a password. The session unlocks and ends; nothing else is heard.
    Unlocking,
}

/// Everything that can reach the model, from the compositor, the keyboard, the clock and the
/// checker alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// The compositor covered every output.
    Locked,
    /// The compositor refused or revoked the lock. Terminal.
    Finished,
    Text(char),
    Backspace,
    Submit,
    Escape,
    Clock {
        clock: String,
        date: String,
    },
    /// The keyboard layout's name, or `None` when the keymap does not carry one.
    Layout(Option<String>),
    CapsLock(bool),
    /// The checker's answer to the question numbered `Generation`.
    Outcome(Generation, Outcome),
    /// The checker is gone for good.
    CheckerLost,
}

/// What the session does after handing the model one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Effect {
    None,
    Redraw,
    /// Ask the checker about [`Lockscreen::password`], then call [`Lockscreen::submitted`] with
    /// the number it gave, or [`Event::CheckerLost`] if it gave none.
    Submit,
    /// Send `unlock_and_destroy` and end.
    Unlock,
    /// End without unlocking: the compositor already took the lock away.
    Exit,
}

/// The lock screen's state, for every output alike.
pub(crate) struct Lockscreen {
    phase: Phase,
    password: Secret,
    /// Characters typed, kept beside the secret so the mask never has to decode it.
    typed: usize,
    failure: Option<String>,
    caps_lock: bool,
    layout: Option<String>,
    clock: String,
    date: String,
    user: String,
    avatar: Option<PathBuf>,
    wallpaper: Option<PathBuf>,
    checker_lost: bool,
}

impl Lockscreen {
    /// A lock screen for `user`, before the compositor has covered anything. `None` when the
    /// process cannot map the page the password lives in — a lock that would keep the password
    /// in ordinary memory is not one this shell shows.
    pub(crate) fn new(
        user: impl Into<String>,
        avatar: Option<PathBuf>,
        wallpaper: Option<PathBuf>,
    ) -> Option<Self> {
        Some(Self {
            phase: Phase::Locking,
            password: Secret::new()?,
            typed: 0,
            failure: None,
            caps_lock: false,
            layout: None,
            clock: String::new(),
            date: String::new(),
            user: user.into(),
            avatar,
            wallpaper,
            checker_lost: false,
        })
    }

    /// Applies one event and says what to do about it.
    pub(crate) fn handle(&mut self, event: Event) -> Effect {
        match event {
            Event::Locked => {
                if self.phase != Phase::Locking {
                    return Effect::None;
                }
                self.phase = Phase::Locked;
                Effect::Redraw
            }
            Event::Finished => Effect::Exit,
            Event::Text(character) => self.type_character(character),
            Event::Backspace => {
                if self.phase != Phase::Locked || self.typed == 0 {
                    return Effect::None;
                }
                self.password.pop_char();
                self.typed -= 1;
                Effect::Redraw
            }
            Event::Submit => {
                if self.phase != Phase::Locked || self.typed == 0 || self.checker_lost {
                    return Effect::None;
                }
                Effect::Submit
            }
            Event::Escape => self.wipe(),
            Event::Clock { clock, date } => {
                if self.clock == clock && self.date == date {
                    return Effect::None;
                }
                self.clock = clock;
                self.date = date;
                Effect::Redraw
            }
            Event::Layout(layout) => {
                if self.layout == layout {
                    return Effect::None;
                }
                self.layout = layout;
                Effect::Redraw
            }
            Event::CapsLock(active) => {
                if self.caps_lock == active {
                    return Effect::None;
                }
                self.caps_lock = active;
                Effect::Redraw
            }
            Event::Outcome(generation, outcome) => self.answer(generation, outcome),
            Event::CheckerLost => {
                self.checker_lost = true;
                if let Phase::Checking(_) = self.phase {
                    self.phase = Phase::Locked;
                }
                self.clear_password();
                self.failure = Some(AUTHENTICATION_UNAVAILABLE.to_owned());
                Effect::Redraw
            }
        }
    }

    /// The session asked the checker; the answer will carry `generation`.
    pub(crate) fn submitted(&mut self, generation: Generation) {
        if self.phase == Phase::Locked {
            self.phase = Phase::Checking(generation);
        }
    }

    fn type_character(&mut self, character: char) -> Effect {
        if self.phase != Phase::Locked {
            return Effect::None;
        }
        if !self.password.push_char(character) {
            return Effect::None;
        }
        self.typed += 1;
        // A refusal's words go with the first key of the next attempt: the message was about the
        // last one. The checker being gone is not about any attempt, and stays.
        if !self.checker_lost {
            self.failure = None;
        }
        Effect::Redraw
    }

    /// Escape: the field and the last refusal, gone. Only while listening — clearing under a
    /// question in flight would let the answer land on an empty field and mean nothing.
    fn wipe(&mut self) -> Effect {
        if self.phase != Phase::Locked {
            return Effect::None;
        }
        let had_failure = self.failure.is_some() && !self.checker_lost;
        if self.typed == 0 && !had_failure {
            return Effect::None;
        }
        self.clear_password();
        if had_failure {
            self.failure = None;
        }
        Effect::Redraw
    }

    fn answer(&mut self, generation: Generation, outcome: Outcome) -> Effect {
        if self.phase != Phase::Checking(generation) {
            return Effect::None;
        }
        self.clear_password();
        match outcome {
            Outcome::Accepted => {
                self.phase = Phase::Unlocking;
                Effect::Unlock
            }
            Outcome::Rejected(message) => {
                self.phase = Phase::Locked;
                self.failure = Some(words_or(message, WRONG_PASSWORD));
                Effect::Redraw
            }
            Outcome::Failed(message) => {
                self.phase = Phase::Locked;
                self.failure = Some(words_or(message, AUTHENTICATION_FAILED));
                Effect::Redraw
            }
        }
    }

    fn clear_password(&mut self) {
        self.password.clear();
        self.typed = 0;
    }

    pub(crate) fn phase(&self) -> Phase {
        self.phase
    }

    /// Replaces the name and portrait with better ones once they are known.
    ///
    /// The lock screen is built from what costs nothing to read, so that covering the screen
    /// never waits on a service, and the account's own name and picture arrive afterwards. An
    /// absent or empty answer changes nothing: the local name is already a real one, and taking
    /// a worse answer over it would be a step backwards.
    pub(crate) fn decorate(&mut self, name: Option<String>, avatar: Option<PathBuf>) -> bool {
        let mut changed = false;
        if let Some(name) = name
            && !name.is_empty()
            && name != self.user
        {
            self.user = name;
            changed = true;
        }
        if avatar.is_some() && avatar != self.avatar {
            self.avatar = avatar;
            changed = true;
        }
        changed
    }

    /// The bytes to ask about. Only the session reads this, and only to hand it to the checker.
    pub(crate) fn password(&self) -> &Secret {
        &self.password
    }

    /// How many characters the field masks.
    pub(crate) fn typed(&self) -> usize {
        self.typed
    }

    pub(crate) fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub(crate) fn caps_lock(&self) -> bool {
        self.caps_lock
    }

    pub(crate) fn layout(&self) -> Option<&str> {
        self.layout.as_deref()
    }

    pub(crate) fn clock(&self) -> &str {
        &self.clock
    }

    pub(crate) fn date(&self) -> &str {
        &self.date
    }

    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    pub(crate) fn avatar(&self) -> Option<&std::path::Path> {
        self.avatar.as_deref()
    }

    pub(crate) fn wallpaper(&self) -> Option<&std::path::Path> {
        self.wallpaper.as_deref()
    }

    pub(crate) fn checker_lost(&self) -> bool {
        self.checker_lost
    }
}

/// By hand, because the secret has no `Debug` on purpose: a log line or a test failure that
/// printed the model must show how many characters are typed, never which.
impl std::fmt::Debug for Lockscreen {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Lockscreen")
            .field("phase", &self.phase)
            .field("typed", &self.typed)
            .field("failure", &self.failure)
            .field("caps_lock", &self.caps_lock)
            .field("layout", &self.layout)
            .field("clock", &self.clock)
            .field("date", &self.date)
            .field("user", &self.user)
            .field("avatar", &self.avatar)
            .field("wallpaper", &self.wallpaper)
            .field("checker_lost", &self.checker_lost)
            .finish_non_exhaustive()
    }
}

/// The stack's own words when it gave any, and this shell's when it did not.
fn words_or(message: String, fallback: &str) -> String {
    if message.trim().is_empty() {
        fallback.to_owned()
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::pam::PASSWORD_LIMIT;

    fn locked() -> Lockscreen {
        let mut model = Lockscreen::new("cachy", None, None).expect("a page for the password");
        assert_eq!(model.handle(Event::Locked), Effect::Redraw);
        model
    }

    fn type_word(model: &mut Lockscreen, word: &str) {
        for character in word.chars() {
            assert_eq!(model.handle(Event::Text(character)), Effect::Redraw);
        }
    }

    /// Asks with `word` typed and returns the question's number, the way the session would.
    fn ask(model: &mut Lockscreen, word: &str) -> Generation {
        type_word(model, word);
        assert_eq!(model.handle(Event::Submit), Effect::Submit);
        let generation = Generation::nth(1);
        model.submitted(generation);
        assert_eq!(model.phase(), Phase::Checking(generation));
        generation
    }

    #[test]
    fn a_later_reading_replaces_the_local_name_and_adds_the_portrait_but_never_undoes_them() {
        let mut model = locked();
        assert_eq!(model.user(), "cachy");
        assert!(model.avatar().is_none());

        // What the account service knows, once the screen is already covered.
        let face = std::path::PathBuf::from("/home/cachy/.face");
        assert!(model.decorate(Some("Cachy Dev".into()), Some(face.clone())));
        assert_eq!(model.user(), "Cachy Dev");
        assert_eq!(model.avatar(), Some(face.as_path()));

        // A service that answered with nothing, or with the same thing, changes nothing — and
        // must not take the name already on screen away to say so.
        assert!(!model.decorate(None, None));
        assert!(!model.decorate(Some(String::new()), None));
        assert!(!model.decorate(Some("Cachy Dev".into()), Some(face.clone())));
        assert_eq!(model.user(), "Cachy Dev");
        assert_eq!(model.avatar(), Some(face.as_path()));
    }

    /// The session hands the name and the portrait over separately — the name when the account
    /// is read, the portrait only once its decode has arrived — so each half of a reading is
    /// answered on its own, and the half it does not know is left as it was.
    #[test]
    fn a_reading_that_knows_only_one_half_never_takes_the_other_away() {
        let mut model = locked();
        let face = std::path::PathBuf::from("/home/cachy/.face");
        assert!(model.decorate(Some("Cachy Dev".into()), Some(face.clone())));

        // Nothing at all, and the same portrait again with no name, keep both.
        assert!(!model.decorate(None, None));
        assert!(!model.decorate(None, Some(face.clone())));
        assert_eq!(model.user(), "Cachy Dev");
        assert_eq!(model.avatar(), Some(face.as_path()));

        // A new portrait alone keeps the name.
        let icon = std::path::PathBuf::from("/var/lib/AccountsService/icons/cachy");
        assert!(model.decorate(None, Some(icon.clone())));
        assert_eq!(model.user(), "Cachy Dev");
        assert_eq!(model.avatar(), Some(icon.as_path()));

        // A new name alone keeps the portrait.
        assert!(model.decorate(Some("Cachy".into()), None));
        assert_eq!(model.user(), "Cachy");
        assert_eq!(model.avatar(), Some(icon.as_path()));
    }

    #[test]
    fn nothing_typed_before_the_compositor_says_locked_is_kept() {
        let mut model = Lockscreen::new("cachy", None, None).expect("a page for the password");

        // A keystroke before `locked` may still be going to another client; the lock has no
        // business collecting it, and a submit of nothing asks nothing.
        assert_eq!(model.handle(Event::Text('a')), Effect::None);
        assert_eq!(model.handle(Event::Backspace), Effect::None);
        assert_eq!(model.handle(Event::Submit), Effect::None);
        assert_eq!(model.typed(), 0);
        assert_eq!(model.phase(), Phase::Locking);

        assert_eq!(model.handle(Event::Locked), Effect::Redraw);
        assert_eq!(model.phase(), Phase::Locked);
        // Said twice, it changes nothing the second time.
        assert_eq!(model.handle(Event::Locked), Effect::None);
    }

    #[test]
    fn typing_counts_characters_and_backspace_uncounts_them() {
        let mut model = locked();

        type_word(&mut model, "héllo");
        assert_eq!(model.typed(), 5);
        assert_eq!(model.password().len(), 6, "é is two bytes, one character");
        assert_eq!(model.handle(Event::Backspace), Effect::Redraw);
        assert_eq!(model.typed(), 4);
        assert_eq!(model.password().len(), 5, "héll");
        for _ in 0..3 {
            assert_eq!(model.handle(Event::Backspace), Effect::Redraw);
        }
        assert_eq!(model.typed(), 1);
        assert_eq!(model.password().len(), 1, "the whole é went with one key");
        assert_eq!(model.handle(Event::Backspace), Effect::Redraw);
        assert_eq!(model.handle(Event::Backspace), Effect::None);
        assert!(model.password().is_empty());
    }

    #[test]
    fn a_password_over_the_limit_is_refused_without_change() {
        let mut model = locked();

        for _ in 0..PASSWORD_LIMIT {
            assert_eq!(model.handle(Event::Text('x')), Effect::Redraw);
        }
        assert_eq!(model.handle(Event::Text('x')), Effect::None);
        assert_eq!(model.typed(), PASSWORD_LIMIT);
        assert_eq!(model.password().len(), PASSWORD_LIMIT);
    }

    #[test]
    fn submit_asks_only_with_something_typed_and_only_once_at_a_time() {
        let mut model = locked();

        assert_eq!(model.handle(Event::Submit), Effect::None);
        let generation = ask(&mut model, "secret");
        // While the question is out, keys do nothing: a field that kept collecting would have
        // the answer land on a different password than the one it was about.
        assert_eq!(model.handle(Event::Text('x')), Effect::None);
        assert_eq!(model.handle(Event::Backspace), Effect::None);
        assert_eq!(model.handle(Event::Submit), Effect::None);
        assert_eq!(model.handle(Event::Escape), Effect::None);
        assert_eq!(model.typed(), 6);
        assert_eq!(model.phase(), Phase::Checking(generation));
    }

    #[test]
    fn escape_wipes_the_field_and_the_last_refusal() {
        let mut model = locked();

        assert_eq!(model.handle(Event::Escape), Effect::None);
        let generation = ask(&mut model, "wrong");
        assert_eq!(
            model.handle(Event::Outcome(generation, Outcome::Rejected(String::new()))),
            Effect::Redraw
        );
        assert_eq!(model.failure(), Some(WRONG_PASSWORD));
        type_word(&mut model, "ab");
        assert_eq!(model.handle(Event::Escape), Effect::Redraw);
        assert_eq!(model.typed(), 0);
        assert!(model.password().is_empty());
        assert_eq!(model.failure(), None);
    }

    #[test]
    fn a_refusal_clears_the_field_and_keeps_the_stacks_words() {
        let mut model = locked();

        let generation = ask(&mut model, "wrong");
        assert_eq!(
            model.handle(Event::Outcome(
                generation,
                Outcome::Rejected("Account locked due to 3 failed logins".into())
            )),
            Effect::Redraw
        );
        assert_eq!(model.phase(), Phase::Locked);
        assert_eq!(model.typed(), 0);
        assert!(model.password().is_empty());
        assert_eq!(
            model.failure(),
            Some("Account locked due to 3 failed logins")
        );
        // The words are about the last attempt; the first key of the next one takes them down.
        assert_eq!(model.handle(Event::Text('a')), Effect::Redraw);
        assert_eq!(model.failure(), None);
    }

    #[test]
    fn a_failure_reads_its_own_message_or_this_shells() {
        let mut model = locked();

        let generation = ask(&mut model, "x");
        assert_eq!(
            model.handle(Event::Outcome(
                generation,
                Outcome::Failed("Module is unknown".into())
            )),
            Effect::Redraw
        );
        assert_eq!(model.failure(), Some("Module is unknown"));

        let generation = ask(&mut model, "x");
        assert_eq!(
            model.handle(Event::Outcome(generation, Outcome::Failed("  ".into()))),
            Effect::Redraw
        );
        assert_eq!(model.failure(), Some(AUTHENTICATION_FAILED));
    }

    #[test]
    fn an_answer_to_an_older_question_is_dropped() {
        let mut model = locked();

        let generation = ask(&mut model, "x");
        let stale = Generation::nth(0);
        assert_ne!(stale, generation);
        assert_eq!(
            model.handle(Event::Outcome(stale, Outcome::Accepted)),
            Effect::None
        );
        assert_eq!(model.phase(), Phase::Checking(generation));
        assert_eq!(model.typed(), 1);
        // And an answer while nothing is out is no answer at all.
        assert_eq!(
            model.handle(Event::Outcome(generation, Outcome::Rejected(String::new()))),
            Effect::Redraw
        );
        assert_eq!(
            model.handle(Event::Outcome(generation, Outcome::Accepted)),
            Effect::None
        );
        assert_eq!(model.phase(), Phase::Locked);
    }

    #[test]
    fn acceptance_unlocks_and_hears_nothing_more() {
        let mut model = locked();

        let generation = ask(&mut model, "right");
        assert_eq!(
            model.handle(Event::Outcome(generation, Outcome::Accepted)),
            Effect::Unlock
        );
        assert_eq!(model.phase(), Phase::Unlocking);
        assert!(model.password().is_empty());
        assert_eq!(model.handle(Event::Text('a')), Effect::None);
        assert_eq!(model.handle(Event::Submit), Effect::None);
        assert_eq!(model.handle(Event::Locked), Effect::None);
    }

    #[test]
    fn finished_ends_the_session_whatever_it_was_doing() {
        let mut model = Lockscreen::new("cachy", None, None).expect("a page for the password");
        assert_eq!(model.handle(Event::Finished), Effect::Exit);

        let mut model = locked();
        ask(&mut model, "x");
        assert_eq!(model.handle(Event::Finished), Effect::Exit);
    }

    #[test]
    fn a_lost_checker_says_so_and_takes_no_more_questions() {
        let mut model = locked();

        let generation = ask(&mut model, "x");
        assert_eq!(model.handle(Event::CheckerLost), Effect::Redraw);
        assert!(model.checker_lost());
        assert_eq!(model.phase(), Phase::Locked);
        assert_eq!(model.typed(), 0);
        assert_eq!(model.failure(), Some(AUTHENTICATION_UNAVAILABLE));
        // The late answer to the question that was out is nothing now.
        assert_eq!(
            model.handle(Event::Outcome(generation, Outcome::Accepted)),
            Effect::None
        );
        // Typing still works — the field is honest about what it can do, not dead — but the
        // message stays, and nothing is ever asked again.
        type_word(&mut model, "again");
        assert_eq!(model.failure(), Some(AUTHENTICATION_UNAVAILABLE));
        assert_eq!(model.handle(Event::Submit), Effect::None);
        assert_eq!(model.handle(Event::Escape), Effect::Redraw);
        assert_eq!(model.failure(), Some(AUTHENTICATION_UNAVAILABLE));
    }

    #[test]
    fn readings_redraw_only_when_they_change() {
        let mut model = locked();

        let clock = || Event::Clock {
            clock: "10:44".into(),
            date: "sábado, 16 mayo 2026".into(),
        };
        assert_eq!(model.handle(clock()), Effect::Redraw);
        assert_eq!(model.handle(clock()), Effect::None);
        assert_eq!(model.clock(), "10:44");
        assert_eq!(model.date(), "sábado, 16 mayo 2026");

        assert_eq!(
            model.handle(Event::Layout(Some("English (US)".into()))),
            Effect::Redraw
        );
        assert_eq!(
            model.handle(Event::Layout(Some("English (US)".into()))),
            Effect::None
        );
        assert_eq!(model.layout(), Some("English (US)"));
        assert_eq!(model.handle(Event::Layout(None)), Effect::Redraw);
        assert_eq!(model.layout(), None);

        assert_eq!(model.handle(Event::CapsLock(false)), Effect::None);
        assert_eq!(model.handle(Event::CapsLock(true)), Effect::Redraw);
        assert_eq!(model.handle(Event::CapsLock(true)), Effect::None);
        assert!(model.caps_lock());
    }

    #[test]
    fn the_readings_and_identity_are_what_the_scene_reads() {
        let model = Lockscreen::new(
            "cachy",
            Some(PathBuf::from("/var/lib/AccountsService/icons/cachy")),
            Some(PathBuf::from("/home/cachy/wallpapers/eyes.png")),
        )
        .expect("a page for the password");

        assert_eq!(model.user(), "cachy");
        assert_eq!(
            model.avatar(),
            Some(std::path::Path::new("/var/lib/AccountsService/icons/cachy"))
        );
        assert_eq!(
            model.wallpaper(),
            Some(std::path::Path::new("/home/cachy/wallpapers/eyes.png"))
        );
        assert_eq!(model.clock(), "");
        assert_eq!(model.failure(), None);
    }
}
