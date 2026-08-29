//! What a pairing question looks like on screen, as a pure function of the question.
//!
//! Its own surface rather than a row in a panel. A pairing question is the one thing in this
//! shell that arrives without anyone asking for it and waits on a person: the device is holding a
//! connection open, and BlueZ will give up on it. Putting it inside a panel means it can only be
//! answered while that panel happens to be open, which is exactly the case a question nobody
//! asked for does not satisfy.
//!
//! No D-Bus and no state in here. What the surface draws is decided from the request and what has
//! been typed, so every rule below can be asserted without a Bluetooth adapter.

use crate::bluetooth::pairing::{PairingPrompt, PairingRequest};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, FontWeight, Rect, RoundedRect, Text, TextAlignment,
    TextConstraint, TextOverflow, TextStyle,
};
use crate::shared::ui::{Modal, modal};
use crate::theme::Palette;

/// How wide the dialog is drawn, and how tall.
///
/// The measure the control centre's own question is drawn at, taken from it rather than restated.
/// Two questions this shell asks are one width, or one of them reads as a second program's window
/// opening over the first — and a number copied here would agree until somebody changed the other.
pub(crate) const WIDTH: f32 = crate::features::controlcenter::scene::PANEL_WIDTH;
pub(crate) const HEIGHT: f32 = 176.0;

const PADDING: f32 = 16.0;
const BORDER: f32 = 1.0;
/// The question itself, which is the one line the user has to read before deciding.
const QUESTION_SIZE: f32 = 14.0;
const QUESTION_TOP: f32 = 20.0;
const QUESTION_LINES: u16 = 2;
const QUESTION_LINE_HEIGHT: f32 = 19.0;
/// The band holding the code, or the field it is typed into.
const BAND_HEIGHT: f32 = 38.0;
const BAND_RADIUS: f32 = 10.0;
/// A code has to be read off one screen and compared against another, so it is set larger than
/// anything else here: a six-digit number in label type is a number people get wrong.
const CODE_SIZE: f32 = 22.0;
const BUTTON_HEIGHT: f32 = 32.0;
const BUTTON_GAP: f32 = 8.0;
const BUTTON_RADIUS: f32 = 10.0;
const BUTTON_SIZE: f32 = 13.0;
/// What marks where typing lands.
const CARET: char = '\u{2502}';

/// Which part of the surface a pointer is addressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptZone {
    Accept,
    Reject,
}

/// Everything the surface draws, in the order it draws it.
#[derive(Debug, Default)]
pub(crate) struct PromptScene<'a> {
    pub shapes: Vec<RoundedRect>,
    pub text: Vec<Text<'a>>,
}

/// The surface's geometry, which never depends on the question — only on the surface size.
///
/// The surface is the whole output and the dialog sits in the middle of it, which is what makes
/// this a question rather than a small window that happened to open: the scrim takes every press
/// the dialog does not, so nothing behind it can be reached while a device is waiting. It used to
/// be a three-hundred-and-sixty pixel surface of its own, with nothing behind it dimmed and
/// nothing saying it was owed an answer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PromptLayout {
    pub modal: Modal,
    pub panel: Rect,
}

impl PromptLayout {
    pub(crate) fn new(width: i32, height: i32) -> Self {
        // Its own height rather than one grown from its blocks: every question here is the same
        // shape — a line, a band, two answers — and one that changed height between them would
        // move the buttons under a hand already reaching for them.
        let modal = Modal::centered(width, height, WIDTH, &[HEIGHT - modal::PADDING * 2.0]);
        Self {
            modal,
            panel: modal.dialog,
        }
    }

    fn band(self) -> Rect {
        Rect::new(
            self.panel.x + PADDING,
            self.panel.y + QUESTION_TOP + f32::from(QUESTION_LINES) * QUESTION_LINE_HEIGHT,
            (self.panel.width - PADDING * 2.0).max(0.0),
            BAND_HEIGHT,
        )
    }

    /// The two answers, laid out along the bottom.
    ///
    /// Accepting sits on the right, where every other confirm in this shell puts it, so a user
    /// pressing by muscle memory cannot refuse a pairing they meant to accept.
    pub(crate) fn button(self, zone: PromptZone) -> Rect {
        let available = (self.panel.width - PADDING * 2.0 - BUTTON_GAP).max(0.0);
        let width = available * 0.5;
        let left = match zone {
            PromptZone::Reject => self.panel.x + PADDING,
            PromptZone::Accept => self.panel.x + PADDING + width + BUTTON_GAP,
        };
        Rect::new(
            left,
            self.panel.y + self.panel.height - PADDING - BUTTON_HEIGHT,
            width,
            BUTTON_HEIGHT,
        )
    }

    /// What a press lands on, or nothing.
    ///
    /// Only the two buttons answer. The question and the code are deliberately inert: a stray
    /// press anywhere near a pairing dialog must not be able to confirm one.
    pub(crate) fn zone_at(self, x: f32, y: f32) -> Option<PromptZone> {
        [PromptZone::Accept, PromptZone::Reject]
            .into_iter()
            .find(|zone| self.button(*zone).contains(x, y))
    }
}

/// The question, the value beside it, and the word on the accepting button.
///
/// One place, so the surface and any test of it agree on what a given prompt says.
pub(crate) fn wording(
    request: &PairingRequest,
    typed: &str,
) -> (String, Option<String>, &'static str) {
    // Whoever is asking, by the name they will be recognised under. Nameless — a device that has
    // told BlueZ nothing about itself yet — falls back to the words this always used, because a
    // path is not a name and nobody can check one against the thing in their hand.
    let named = |with: &str, without: &'static str| {
        request
            .name
            .as_deref()
            .map_or_else(|| without.to_owned(), |name| with.replace("{}", name))
    };
    match &request.prompt {
        PairingPrompt::Confirm { passkey } => (
            named(
                "Does this code match {}?",
                "Does this code match the other device?",
            ),
            Some(format!("{passkey:06}")),
            "Confirm",
        ),
        PairingPrompt::DisplayPasskey { passkey, entered } => (
            named("Type this code on {}", "Type this code on the other device"),
            // The digits already accepted are dropped rather than dimmed: what is left is what
            // the user still has to type, which is the only part they can act on.
            Some(format!("{passkey:06}")[usize::from(*entered).min(6)..].to_owned()),
            "Done",
        ),
        PairingPrompt::DisplayPin { pin } => (
            named("Type this PIN on {}", "Type this PIN on the other device"),
            Some(pin.clone()),
            "Done",
        ),
        PairingPrompt::RequestPasskey => (
            named(
                "Type the code shown on {}",
                "Type the code shown on the other device",
            ),
            Some(typed.to_owned()),
            "Send",
        ),
        PairingPrompt::RequestPin => (
            named("Type {}'s PIN", "Type the other device's PIN"),
            Some(typed.to_owned()),
            "Send",
        ),
        PairingPrompt::Authorize => (
            named("Pair with {}?", "Pair with this device?"),
            None,
            "Pair",
        ),
        PairingPrompt::AuthorizeService { .. } => (
            named(
                "Let {} use another service?",
                "Let this device use another service?",
            ),
            None,
            "Allow",
        ),
    }
}

/// The typed value with a caret in it, for the prompts that are being typed into.
pub(crate) fn with_caret(text: &str, cursor: usize) -> String {
    let before = text[..cursor.min(text.len())].chars().count();
    let mut shown: String = text.chars().take(before).collect();
    shown.push(CARET);
    shown.extend(text.chars().skip(before));
    shown
}

/// Draws the whole surface.
///
/// `scratch` holds the strings this frame needs, because the text runs borrow what they draw and
/// the wording is computed rather than read.
pub(crate) fn compose<'a>(
    layout: PromptLayout,
    hovered: Option<PromptZone>,
    factor: f32,
    palette: &Palette,
    scratch: &'a PromptStrings,
) -> PromptScene<'a> {
    let mut scene = PromptScene::default();
    // The scrim first, under everything. It is what makes this modal rather than merely on top:
    // whatever is behind is hushed, and every press the dialog does not take lands here instead
    // of on the desktop somebody can no longer see properly.
    scene
        .shapes
        .push(Modal::backdrop(layout.modal.scrim, palette).scaled(factor));
    let mut panel = RoundedRect::new(
        layout.panel,
        CornerRadii::all(modal::RADIUS),
        Modal::dialog_color(palette),
    );
    // Outlined, for the same reason every other floating panel here is: it lands over arbitrary
    // wallpaper, and a hairline is what separates it from a backdrop that shares its tone.
    panel.border = Some(Border {
        width: BORDER,
        color: palette.border,
    });
    scene.shapes.push(panel.scaled(factor));

    scene.text.push(run(
        &scratch.question,
        Rect::new(
            layout.panel.x + PADDING,
            layout.panel.y + QUESTION_TOP,
            (layout.panel.width - PADDING * 2.0).max(0.0),
            f32::from(QUESTION_LINES) * QUESTION_LINE_HEIGHT,
        ),
        layout.panel.y + QUESTION_TOP,
        QUESTION_SIZE,
        palette.text,
        TextAlignment::Start,
        QUESTION_LINES,
        FontWeight::Medium,
        factor,
    ));

    if let Some(detail) = scratch.detail.as_ref() {
        let band = layout.band();
        scene.shapes.push(
            RoundedRect::new(band, CornerRadii::all(BAND_RADIUS), palette.surface).scaled(factor),
        );
        scene.text.push(run(
            detail,
            band,
            band.y + band.height * 0.5 + CODE_SIZE * 0.35,
            CODE_SIZE,
            palette.text,
            TextAlignment::Center,
            1,
            FontWeight::Semibold,
            factor,
        ));
    }

    for (zone, label) in [
        (PromptZone::Reject, "Reject"),
        (PromptZone::Accept, scratch.accept),
    ] {
        let bounds = layout.button(zone);
        let hovered = hovered == Some(zone);
        // The accepting button wears the accent so the two are told apart without reading them,
        // which is what stops a hurried press from being the wrong one.
        let fill = match (zone, hovered) {
            (PromptZone::Accept, _) => palette.primary,
            (PromptZone::Reject, true) => palette.surface_hover,
            (PromptZone::Reject, false) => palette.surface,
        };
        scene
            .shapes
            .push(RoundedRect::new(bounds, CornerRadii::all(BUTTON_RADIUS), fill).scaled(factor));
        scene.text.push(run(
            label,
            bounds,
            bounds.y + bounds.height * 0.5 + BUTTON_SIZE * 0.35,
            BUTTON_SIZE,
            match zone {
                PromptZone::Accept => palette.on_accent,
                PromptZone::Reject => palette.text,
            },
            TextAlignment::Center,
            1,
            FontWeight::Medium,
            factor,
        ));
    }
    scene
}

/// The strings one frame draws, owned for as long as that frame borrows them.
#[derive(Debug, Default)]
pub(crate) struct PromptStrings {
    pub question: String,
    pub detail: Option<String>,
    pub accept: &'static str,
}

impl PromptStrings {
    pub(crate) fn new(request: &PairingRequest, typed: &str, cursor: usize) -> Self {
        let (question, detail, accept) = wording(request, typed);
        // Only the prompts being typed into carry a caret. On a code this machine is displaying,
        // a caret would be a character the user tries to type on the other device.
        let detail = match request.prompt.needs_input() {
            true => Some(with_caret(typed, cursor)),
            false => detail,
        };
        Self {
            question,
            detail,
            accept,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    content: &str,
    bounds: Rect,
    baseline: f32,
    size: f32,
    color: Color,
    alignment: TextAlignment,
    lines: u16,
    weight: FontWeight,
    factor: f32,
) -> Text<'_> {
    Text {
        content,
        baseline: (bounds.x * factor, baseline * factor),
        style: TextStyle::new(FontStack::UI, size * factor, color).with_weight(weight),
        constraint: Some(TextConstraint {
            maximum_width: (bounds.width * factor).max(0.0),
            maximum_lines: lines,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    /// Every question names who is asking, or says the same thing it always said.
    #[test]
    fn a_question_names_the_device_asking_when_bluez_knows_its_name() {
        let prompts = [
            PairingPrompt::Confirm { passkey: 42 },
            PairingPrompt::DisplayPasskey {
                passkey: 42,
                entered: 0,
            },
            PairingPrompt::DisplayPin { pin: "1234".into() },
            PairingPrompt::RequestPasskey,
            PairingPrompt::RequestPin,
            PairingPrompt::Authorize,
            PairingPrompt::AuthorizeService {
                uuid: "0000110b-0000-1000-8000-00805f9b34fb".into(),
            },
        ];
        for prompt in prompts {
            let named = PairingRequest {
                device: "/org/bluez/hci0/dev_AA".into(),
                name: Some("Redragon Gaming Headset".into()),
                prompt: prompt.clone(),
            };
            let question = wording(&named, "").0;
            assert!(
                question.contains("Redragon Gaming Headset"),
                "{prompt:?} asked about nothing in particular: {question:?}"
            );

            // And a device BlueZ knows no name for says what it always said, never a path.
            let nameless = PairingRequest {
                name: None,
                ..named
            };
            let question = wording(&nameless, "").0;
            assert!(
                question.contains("device"),
                "{prompt:?} lost its wording: {question:?}"
            );
            assert!(
                !question.contains("/org/bluez"),
                "a path is not a name: {question:?}"
            );
        }
    }

    fn request(prompt: PairingPrompt) -> PairingRequest {
        PairingRequest {
            name: None,
            device: "/org/bluez/hci0/dev_00_11_22_33_44_55".to_owned(),
            prompt,
        }
    }

    #[test]
    fn accepting_sits_where_every_other_confirm_in_this_shell_sits() {
        // On the right. A user pressing by muscle memory must not refuse a pairing they meant to
        // accept, and the two must not overlap at all.
        let layout = PromptLayout::new(1920, 1080);
        let accept = layout.button(PromptZone::Accept);
        let reject = layout.button(PromptZone::Reject);

        assert!(accept.x > reject.x);
        assert!(reject.x + reject.width <= accept.x);
        for button in [accept, reject] {
            assert!(button.x >= layout.panel.x);
            assert!(button.x + button.width <= layout.panel.x + layout.panel.width);
            assert!(button.y + button.height <= layout.panel.y + layout.panel.height);
        }
    }

    #[test]
    fn only_the_two_answers_answer() {
        // The question and the code are inert. A stray press anywhere near a pairing dialog must
        // not be able to confirm one.
        let layout = PromptLayout::new(1920, 1080);
        let accept = layout.button(PromptZone::Accept);

        assert_eq!(
            layout.zone_at(accept.x + 2.0, accept.y + 2.0),
            Some(PromptZone::Accept)
        );
        assert_eq!(
            layout.zone_at(layout.panel.x + 2.0, layout.panel.y + 2.0),
            None
        );
        assert_eq!(layout.zone_at(-1.0, -1.0), None);
        let band = layout.band();
        assert_eq!(layout.zone_at(band.x + 2.0, band.y + 2.0), None);
    }

    #[test]
    fn a_code_is_shown_with_its_leading_zeros() {
        // A passkey is a six-digit code the user compares against another screen. Dropping a
        // leading zero makes the two disagree on a pairing that is actually fine.
        let (_, detail, accept) = wording(&request(PairingPrompt::Confirm { passkey: 42 }), "");

        assert_eq!(detail.as_deref(), Some("000042"));
        assert_eq!(accept, "Confirm");
    }

    #[test]
    fn a_pin_is_shown_exactly_as_bluez_sent_it() {
        // A PIN is a string, not a number: it can carry leading zeros and nothing says it is
        // decimal, so reformatting one drops the characters the user has to read off.
        let (_, detail, _) = wording(
            &request(PairingPrompt::DisplayPin {
                pin: "0042abc".to_owned(),
            }),
            "",
        );

        assert_eq!(detail.as_deref(), Some("0042abc"));
    }

    #[test]
    fn a_displayed_code_shrinks_as_the_other_device_accepts_it() {
        // What is left is what the user still has to type, which is the only part they can act
        // on. Past the end it empties rather than panicking on a count BlueZ overshot.
        let shown = |entered| {
            wording(
                &request(PairingPrompt::DisplayPasskey {
                    passkey: 123_456,
                    entered,
                }),
                "",
            )
            .1
        };

        assert_eq!(shown(0).as_deref(), Some("123456"));
        assert_eq!(shown(3).as_deref(), Some("456"));
        assert_eq!(shown(6).as_deref(), Some(""));
        assert_eq!(shown(99).as_deref(), Some(""));
    }

    #[test]
    fn only_a_prompt_being_typed_into_carries_a_caret() {
        // On a code this machine is displaying, a caret is a character the user tries to type on
        // the other device.
        let typed = PromptStrings::new(&request(PairingPrompt::RequestPin), "12", 2);
        assert_eq!(typed.detail.as_deref(), Some("12\u{2502}"));

        let displayed = PromptStrings::new(
            &request(PairingPrompt::DisplayPin {
                pin: "1234".to_owned(),
            }),
            "",
            0,
        );
        assert_eq!(displayed.detail.as_deref(), Some("1234"));

        // And the caret sits where typing will land, not always at the end.
        assert_eq!(with_caret("1234", 2), "12\u{2502}34");
        assert_eq!(with_caret("1234", 0), "\u{2502}1234");
        // A cursor past the end is clamped rather than slicing outside the string.
        assert_eq!(with_caret("12", 99), "12\u{2502}");
    }

    #[test]
    fn every_answer_the_agent_can_be_asked_for_says_something() {
        // None of these can be left unhandled without making some device unpairable, so each one
        // has to produce a question a person can act on.
        for prompt in [
            PairingPrompt::Confirm { passkey: 1 },
            PairingPrompt::DisplayPasskey {
                passkey: 1,
                entered: 0,
            },
            PairingPrompt::DisplayPin {
                pin: "1".to_owned(),
            },
            PairingPrompt::RequestPasskey,
            PairingPrompt::RequestPin,
            PairingPrompt::Authorize,
            PairingPrompt::AuthorizeService {
                uuid: "0000110b-0000-1000-8000-00805f9b34fb".to_owned(),
            },
        ] {
            let (question, _, accept) = wording(&request(prompt), "");
            assert!(!question.is_empty());
            assert!(!accept.is_empty());
        }
    }

    /// The sizes a surface actually passes through: nothing, then whatever the output is.
    #[test]
    fn a_question_composes_at_every_size_a_surface_goes_through() {
        for (width, height) in [(0, 0), (1, 1), (200, 120), (1920, 1080), (3840, 2160)] {
            let layout = PromptLayout::new(width, height);
            let scratch =
                PromptStrings::new(&request(PairingPrompt::Confirm { passkey: 42 }), "", 0);
            let scene = compose(layout, None, 1.0, &Theme::DEFAULT.palette, &scratch);
            assert!(
                !scene.shapes.is_empty(),
                "{width}x{height} drew nothing at all"
            );
            for shape in &scene.shapes {
                assert!(
                    shape.bounds.width >= 0.0 && shape.bounds.height >= 0.0,
                    "{width}x{height} produced a negative rectangle: {:?}",
                    shape.bounds
                );
            }
            // And a press has to be answerable without leaving the surface.
            let _ = layout.zone_at(0.0, 0.0);
            let _ = layout.zone_at(width as f32, height as f32);
        }
    }

    #[test]
    fn the_dialog_sits_on_a_scrim_that_covers_the_whole_surface() {
        let layout = PromptLayout::new(1920, 1080);
        let scratch = PromptStrings::new(&request(PairingPrompt::Confirm { passkey: 42 }), "", 0);
        let scene = compose(layout, None, 1.0, &Theme::DEFAULT.palette, &scratch);

        // The scrim is the surface, and it is drawn first so everything else lands on it. This
        // is what makes the question modal rather than merely on top: what is behind is hushed,
        // and a press that misses the dialog lands here instead of on the desktop.
        let scrim = scene.shapes.first().expect("something is drawn");
        assert_eq!(scrim.bounds, Rect::new(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(
            *scrim,
            Modal::backdrop(layout.modal.scrim, &Theme::DEFAULT.palette)
        );

        // And the dialog is smaller than the surface and centred in it, rather than being it.
        assert!(layout.panel.width < layout.modal.scrim.width);
        assert!(layout.panel.height < layout.modal.scrim.height);
        let inset = |a: f32, b: f32| (a - b).abs() < 0.5;
        assert!(inset(
            layout.panel.x,
            layout.modal.scrim.width - (layout.panel.x + layout.panel.width)
        ));

        // Everything after the scrim stays inside the dialog.
        for shape in scene.shapes.iter().skip(1) {
            assert!(shape.bounds.x >= layout.panel.x);
            assert!(shape.bounds.y >= layout.panel.y);
            assert!(shape.bounds.x + shape.bounds.width <= layout.panel.x + layout.panel.width);
            assert!(shape.bounds.y + shape.bounds.height <= layout.panel.y + layout.panel.height);
        }
        // The question, the code, and both answers.
        assert_eq!(scene.text.len(), 4);
    }

    #[test]
    fn a_code_stays_centred_and_larger_than_everything_around_it() {
        // This is the one band in the shell that is read rather than typed into, so it keeps the
        // size and the centring that a comparison needs. A password field elsewhere takes its own
        // panel's reading size and lays out from its leading edge; the two are not the same thing.
        let layout = PromptLayout::new(1920, 1080);
        let scratch = PromptStrings::new(&request(PairingPrompt::Confirm { passkey: 42 }), "", 0);
        let scene = compose(layout, None, 1.0, &Theme::DEFAULT.palette, &scratch);
        let code = scene
            .text
            .iter()
            .find(|text| text.content == "000042")
            .expect("the code");

        assert_eq!(code.style.size, CODE_SIZE);
        assert!(CODE_SIZE > QUESTION_SIZE);
        assert!(CODE_SIZE > BUTTON_SIZE);
        assert_eq!(
            code.constraint.expect("the code is constrained").alignment,
            TextAlignment::Center
        );
    }
}
