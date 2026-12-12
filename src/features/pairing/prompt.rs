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

use crate::features::pairing::link::{PairingPrompt, PairingRequest};
use crate::shared::ui::{
    Color, CornerRadii, FontStack, FontWeight, Rect, RoundedRect, Text, TextAlignment,
    TextConstraint, TextOverflow, TextStyle,
};
use crate::shared::ui::{ControlColors, Modal, control, field, modal};
use crate::theme::Palette;

/// How wide the dialog is drawn.
///
/// The measure the control center's own question is drawn at, taken from it rather than restated.
/// Two questions this shell asks are one width, or one of them reads as a second program's window
/// opening over the first — and a number copied here would agree until somebody changed the other.
///
/// There is no matching height, and that is the point: the dialog is as tall as the blocks it
/// holds, exactly as the passphrase question next door is. A fixed one was what left a question
/// with no code to show holding a band's worth of nothing.
pub(crate) const WIDTH: f32 = crate::features::controlcenter::scene::PANEL_WIDTH;

/// A code has to be read off one screen and compared against another, so it is set larger than
/// anything else here: a six-digit number in label type is a number people get wrong. The one
/// measurement this surface owns, and the only thing about it that is not the passphrase question.
const CODE_SIZE: f32 = 22.0;
// Larger than the question over it and the answers under it, which is the whole reason it is not
// simply the reading size: at label type a six-digit code is a code people compare wrong.
const _: () = assert!(CODE_SIZE > modal::TITLE_SIZE);
// Larger than the size the same band takes when it is being typed into, which is the whole of
// why the two readings are not one.
const _: () = assert!(CODE_SIZE > field::TEXT_SIZE);
const _: () = assert!(CODE_SIZE > modal::ANSWER_TEXT_SIZE);
/// The word that refuses. Its partner is the question's own, because what accepting is called
/// depends on what is being asked.
const REJECT: &str = "Reject";
/// What marks where typing lands.
const CARET: char = '\u{2502}';

/// Which part of the surface a pointer is addressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptZone {
    Accept,
    Reject,
    /// The circle at the heading's trailing end. It refuses, which is what abandoning a question
    /// a device is waiting on means — the same thing this shell's other dialog's cross does.
    Close,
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
    /// Whether this question shows a code at all. Two of the seven ask only for a yes, and a
    /// fixed shape gave them a band's worth of empty sheet to hold.
    banded: bool,
    /// What refusing and accepting are called, which is what their pills are measured around.
    reject: &'static str,
    accept: &'static str,
}

impl PromptLayout {
    /// Measured from the strings the frame will draw, for the reason the passphrase question is:
    /// what a question holds decides how tall it stands, and how wide an answer is depends on the
    /// word written on it.
    pub(crate) fn new(width: i32, height: i32, scratch: &PromptStrings) -> Self {
        let mut layout = Self {
            modal: Modal::centered(width, height, WIDTH, &[]),
            panel: Rect::new(0.0, 0.0, 0.0, 0.0),
            banded: scratch.detail.is_some(),
            reject: scratch.reject,
            accept: scratch.accept,
        };
        layout.modal = Modal::centered(width, height, WIDTH, &layout.blocks());
        layout.panel = layout.modal.dialog;
        layout
    }

    /// The content column, in the order it is read: the question, the band when there is one, and
    /// the two answers.
    pub(crate) fn blocks(self) -> Vec<f32> {
        let mut blocks = Vec::with_capacity(3);
        blocks.push(modal::HEADING_HEIGHT);
        if self.banded {
            blocks.push(field::HEIGHT);
        }
        blocks.push(modal::ANSWER_PILL.height);
        blocks
    }

    fn block(self, index: usize) -> Rect {
        self.modal.block(&self.blocks(), index)
    }

    /// The heading band, which is [`modal::Heading`]'s to lay out and this question's to place.
    pub(crate) fn heading(self) -> modal::Heading {
        modal::Heading::new(self.header())
    }

    /// The heading band: both lines and the close control share it, and therefore its center.
    pub(crate) fn header(self) -> Rect {
        self.block(0)
    }

    /// The band holding the code, or the field it is typed into. The band a passphrase is typed
    /// into, at its height and its corners: one shell, one thing that holds a secret.
    pub(crate) fn band(self) -> Rect {
        self.block(1)
    }

    fn answers(self) -> Rect {
        self.block(self.blocks().len() - 1)
    }

    /// The two words, in the order they are read: refusing first, then accepting.
    fn labels(self) -> [&'static str; 2] {
        [self.reject, self.accept]
    }

    fn widths(self) -> [f32; 2] {
        self.labels()
            .map(|label| modal::ANSWER_PILL.budgeted(label))
    }

    /// The two answers, packed against the trailing edge and each as wide as its own word.
    ///
    /// Accepting sits on the right, where every other confirm in this shell puts it, so a user
    /// pressing by muscle memory cannot refuse a pairing they meant to accept.
    pub(crate) fn button(self, zone: PromptZone) -> Rect {
        let index = match zone {
            PromptZone::Reject => 0,
            PromptZone::Accept => 1,
            // Not an answer in the row; it has its own place in the heading.
            PromptZone::Close => return Rect::new(0.0, 0.0, 0.0, 0.0),
        };
        Modal::trailing_row(self.answers(), &self.widths(), index)
    }

    /// What a press lands on, or nothing.
    ///
    /// Only the two buttons answer. The question and the code are deliberately inert: a stray
    /// press anywhere near a pairing dialog must not be able to confirm one.
    pub(crate) fn zone_at(self, x: f32, y: f32) -> Option<PromptZone> {
        if self.heading().close().contains(x, y) {
            return Some(PromptZone::Close);
        }
        [PromptZone::Accept, PromptZone::Reject]
            .into_iter()
            .find(|zone| self.button(*zone).contains(x, y))
    }

    /// Whether a press here lands on the backdrop, which abandons the question — the rule the
    /// panel's own dialog keeps, and the one thing a scrim covering the screen is for.
    pub(crate) fn dismisses(self, x: f32, y: f32) -> bool {
        self.modal.dismisses(x, y)
    }
}

/// The act, the value under it, and the word on the accepting button.
///
/// One place, so the surface and any test of it agree on what a given prompt says. Split into an
/// act and a subject for the reason the panel's own dialog is: "Connect to Wi-Fi" over a network
/// name reads as one question about one thing, and a paragraph naming the thing inline reads as
/// a sentence somebody has to parse before they can act.
pub(crate) fn wording(
    request: &PairingRequest,
    typed: &str,
) -> (&'static str, Option<String>, &'static str) {
    match &request.prompt {
        PairingPrompt::Confirm { passkey } => (
            "Does this code match?",
            Some(format!("{passkey:06}")),
            "Confirm",
        ),
        PairingPrompt::DisplayPasskey { passkey, entered } => (
            "Type this code on the device",
            // The digits already accepted are dropped rather than dimmed: what is left is what
            // the user still has to type, which is the only part they can act on.
            Some(format!("{passkey:06}")[usize::from(*entered).min(6)..].to_owned()),
            "Done",
        ),
        PairingPrompt::DisplayPin { pin } => {
            ("Type this PIN on the device", Some(pin.clone()), "Done")
        }
        PairingPrompt::RequestPasskey => (
            "Enter the code shown on the device",
            Some(typed.to_owned()),
            "Send",
        ),
        PairingPrompt::RequestPin => ("Enter the device's PIN", Some(typed.to_owned()), "Send"),
        PairingPrompt::Authorize => ("Pair with this device?", None, "Pair"),
        PairingPrompt::AuthorizeService { .. } => ("Allow another service?", None, "Allow"),
    }
}

/// Who is asking, by the name they will be recognised under.
///
/// A device BlueZ knows no name for says so rather than showing a path: a path is not a name, and
/// nobody can check one against the thing in their hand.
#[cfg(test)]
pub(crate) fn subject(request: &PairingRequest) -> String {
    request
        .name
        .clone()
        .unwrap_or_else(|| "Unknown device".to_owned())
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
    // The shell's control tones, resolved once, exactly as the passphrase question resolves them.
    let controls = ControlColors::resolve(palette);
    // The scrim first, under everything. It is what makes this modal rather than merely on top:
    // whatever is behind is hushed, and every press the dialog does not take lands here instead
    // of on the desktop somebody can no longer see properly.
    scene
        .shapes
        .push(layout.modal.scrim_shape(palette).scaled(factor));
    // The shell's sheet, and no border of its own: the scrim already parts it from everything
    // behind, which is the reason the shared sheet gives for drawing none.
    scene
        .shapes
        .push(layout.modal.dialog_shape(palette).scaled(factor));

    // The act, then who is asking, then the way out — the heading the panel's own dialog draws,
    // in the same order and at the same measures.
    let title = layout.heading().title();
    scene.text.push(run(
        scratch.title,
        title,
        modal::TITLE_SIZE,
        palette.text,
        TextAlignment::Start,
        FontWeight::Medium,
        factor,
    ));
    let subtitle = layout.heading().subtitle();
    scene.text.push(run(
        &scratch.subject,
        subtitle,
        modal::SUBTITLE_SIZE,
        palette.text_muted,
        TextAlignment::Start,
        FontWeight::Regular,
        factor,
    ));

    let close = layout.heading().close();
    let closing = hovered == Some(PromptZone::Close);
    scene
        .shapes
        .push(control::circle(close, controls.fill(closing)).scaled(factor));
    scene.text.push(mark(
        modal::CLOSE_GLYPH,
        close,
        control::GLYPH_SIZE,
        controls.mark(closing),
        factor,
    ));

    if let Some(detail) = scratch.detail.as_ref() {
        let band = layout.band();
        scene.shapes.push(
            RoundedRect::new(
                band,
                CornerRadii::all(field::RADIUS),
                field::fill(false, palette),
            )
            .scaled(factor),
        );
        // A band being typed into is the field the panel's own question is: the shell's reading
        // size, laid out from the leading edge, inside the same padding. A code being read off
        // one screen and compared against another is not — it is set larger and centered, because
        // at label type a six-digit number is a number people get wrong.
        let (size, alignment, weight, column) = match scratch.typed {
            true => (
                field::TEXT_SIZE,
                TextAlignment::Start,
                FontWeight::Medium,
                Rect::new(
                    band.x + field::PADDING,
                    band.y,
                    (band.width - field::PADDING * 2.0).max(0.0),
                    band.height,
                ),
            ),
            false => (CODE_SIZE, TextAlignment::Center, FontWeight::Semibold, band),
        };
        scene.text.push(run(
            detail,
            column,
            size,
            palette.text,
            alignment,
            weight,
            factor,
        ));
    }

    for (zone, label) in [
        (PromptZone::Reject, scratch.reject),
        (PromptZone::Accept, scratch.accept),
    ] {
        let bounds = layout.button(zone);
        let lit = hovered == Some(zone);
        // Under the pointer both answers take the shell's one hover accent. Accepting used to
        // wear the same tone lit or not, so the only way to find out whether the pointer was even
        // on it was to press and watch — and what follows a press is the question closing, which
        // is also what a press that missed looks like.
        //
        // At rest accepting keeps the accent, so the two are told apart without reading them,
        // which is what stops a hurried press from being the wrong one.
        let fill = match (zone, lit) {
            (_, true) => controls.hover,
            (PromptZone::Accept, false) => palette.primary,
            (PromptZone::Reject, false) => controls.background,
            // Drawn in the heading, not in the answers row.
            (PromptZone::Close, false) => continue,
        };
        // A capsule, which is what every answer and every pill in this shell is.
        scene.shapes.push(
            RoundedRect::new(bounds, CornerRadii::all(bounds.height * 0.5), fill).scaled(factor),
        );
        scene.text.push(run(
            label,
            bounds,
            modal::ANSWER_TEXT_SIZE,
            // The fill and the ink are one decision: a word left in the resting tone over the
            // hover accent was never measured against what is now behind it.
            match (zone, lit) {
                (_, true) => controls.hover_ink,
                (PromptZone::Accept, false) => palette.on_accent,
                (PromptZone::Reject, false) => palette.text,
                (PromptZone::Close, false) => palette.text,
            },
            TextAlignment::Center,
            FontWeight::Medium,
            factor,
        ));
    }
    scene
}

/// The strings one frame draws, owned for as long as that frame borrows them.
#[derive(Debug, Default)]
pub(crate) struct PromptStrings {
    /// Whether the band is typed into or read off. A band being typed into is the shell's field
    /// and reads like one; a code being compared against another screen is not, and is the one
    /// thing on this surface that is legitimately its own.
    pub typed: bool,
    pub title: &'static str,
    pub subject: String,
    pub detail: Option<String>,
    pub reject: &'static str,
    pub accept: &'static str,
}

impl PromptStrings {
    #[cfg(test)]
    pub(crate) fn new(request: &PairingRequest, typed: &str, cursor: usize) -> Self {
        Self::in_language(request, typed, cursor, crate::shared::i18n::Language::En)
    }

    pub(crate) fn in_language(
        request: &PairingRequest,
        typed: &str,
        cursor: usize,
        language: crate::shared::i18n::Language,
    ) -> Self {
        let (title, detail, accept) = wording(request, typed);
        // Only the prompts being typed into carry a caret. On a code this machine is displaying,
        // a caret would be a character the user tries to type on the other device.
        let detail = match request.prompt.needs_input() {
            true => Some(with_caret(typed, cursor)),
            false => detail,
        };
        let subject_text = request
            .name
            .clone()
            .unwrap_or_else(|| crate::shared::i18n::tr(language, "Unknown device").to_owned());
        Self {
            typed: request.prompt.needs_input(),
            title: crate::shared::i18n::tr(language, title),
            subject: subject_text,
            detail,
            reject: crate::shared::i18n::tr(language, REJECT),
            accept: crate::shared::i18n::tr(language, accept),
        }
    }
}

/// One line of the question's words, laid out in `bounds`.
///
/// The baseline is taken from the rect rather than passed: every caller computed
/// `bounds.text_baseline(size)` from the two arguments it was already handing over, which is a
/// third value to keep in agreement with the other two for no decision gained. The band the code
/// sits in proves it costs nothing — it passes an inset column while reading the baseline off the
/// band, and the two are the same number because a baseline depends on `y` and `height` alone.
///
/// One line, because a question's title, its subject, its code and its answers are each one line
/// and a second would grow the sheet after it was measured.
fn run(
    content: &str,
    bounds: Rect,
    size: f32,
    color: Color,
    alignment: TextAlignment,
    weight: FontWeight,
    factor: f32,
) -> Text<'_> {
    Text {
        content,
        baseline: (bounds.x * factor, bounds.text_baseline(size) * factor),
        style: TextStyle::new(FontStack::UI, size * factor, color).with_weight(weight),
        constraint: Some(TextConstraint {
            maximum_width: (bounds.width * factor).max(0.0),
            maximum_lines: 1,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: &[],
    }
}

/// One symbol centered in the square it names.
///
/// Its own function rather than an argument on [`run`]: a symbol is centered by a different rule —
/// the symbols face carries line metrics far taller than its ink, so the text rule lands a glyph
/// visibly low — and it is always centered and always at the one weight. Passing those three as
/// arguments would ask every caller to restate what "a mark" means.
fn mark(content: &str, bounds: Rect, size: f32, color: Color, factor: f32) -> Text<'_> {
    Text {
        content,
        baseline: (bounds.x * factor, bounds.glyph_baseline(size) * factor),
        style: TextStyle::new(FontStack::UI, size * factor, color).with_weight(FontWeight::Medium),
        constraint: Some(TextConstraint {
            maximum_width: (bounds.width * factor).max(0.0),
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: &[],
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
            // The act is the heading and the device is the line under it, which is where the
            // panel's own dialog puts the network it is about.
            assert_eq!(subject(&named), "Redragon Gaming Headset");
            assert!(!wording(&named, "").0.is_empty());

            // And a device BlueZ knows no name for says so, never a path: a path is not a name,
            // and nobody can check one against the thing in their hand.
            let nameless = PairingRequest {
                name: None,
                ..named
            };
            let said = subject(&nameless);
            assert!(
                said.contains("device"),
                "{prompt:?} lost its wording: {said:?}"
            );
            assert!(
                !said.contains("/org/bluez"),
                "a path is not a name: {said:?}"
            );
        }
    }

    /// The question every geometry test below is measured against, and the strings it draws.
    fn confirming() -> PromptStrings {
        PromptStrings::new(&request(PairingPrompt::Confirm { passkey: 42 }), "", 0)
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
        let layout = PromptLayout::new(1920, 1080, &confirming());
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
        let layout = PromptLayout::new(1920, 1080, &confirming());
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
            let (title, _, accept) = wording(&request(prompt), "");
            assert!(!title.is_empty());
            assert!(!accept.is_empty());
        }
    }

    /// The sizes a surface actually passes through: nothing, then whatever the output is.
    #[test]
    fn a_question_composes_at_every_size_a_surface_goes_through() {
        for (width, height) in [(0, 0), (1, 1), (200, 120), (1920, 1080), (3840, 2160)] {
            let layout = PromptLayout::new(width, height, &confirming());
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
        let layout = PromptLayout::new(1920, 1080, &confirming());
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

        // And the dialog is smaller than the surface and centered in it, rather than being it.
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
        // The act, the device, the mark that abandons, the code, and both answers.
        assert_eq!(scene.text.len(), 6);
    }

    /// Where each line sits, which nothing here asserted.
    ///
    /// The tests reached into `scene.text` already, but only ever for the x. Both baselines could
    /// be replaced by the top of their rect and every one of them still passed — so the rule that
    /// centers a line in its band was carried by no test at all.
    ///
    /// Two rules, and the difference is the point: a symbol centered by the text rule lands
    /// visibly low, because the symbols face carries line metrics far taller than its ink.
    #[test]
    fn every_line_sits_on_the_rule_its_own_rect_gives_it() {
        let scratch = confirming();
        let layout = PromptLayout::new(1920, 1080, &scratch);
        let scene = compose(layout, None, 1.0, &Theme::DEFAULT.palette, &scratch);
        let heading = layout.heading();

        // The act and the device, each centered in its own line of the heading.
        assert_eq!(
            scene.text[0].baseline.1,
            heading.title().text_baseline(modal::TITLE_SIZE)
        );
        assert_eq!(
            scene.text[1].baseline.1,
            heading.subtitle().text_baseline(modal::SUBTITLE_SIZE)
        );

        // The mark that abandons the question, on the symbol rule rather than the text one.
        let close = heading.close();
        assert_eq!(
            scene.text[2].baseline.1,
            close.glyph_baseline(control::GLYPH_SIZE)
        );
        assert_ne!(
            scene.text[2].baseline.1,
            close.text_baseline(control::GLYPH_SIZE),
            "a symbol centered by the text rule sits visibly low"
        );

        // And none of them at the top of its rect, which is where a dropped rule would put them.
        assert_ne!(scene.text[0].baseline.1, heading.title().y);
        assert_ne!(scene.text[2].baseline.1, close.y);
    }

    #[test]
    fn a_code_stays_centered_and_larger_than_everything_around_it() {
        // This is the one band in the shell that is read rather than typed into, so it keeps the
        // size and the centering that a comparison needs. A password field elsewhere takes its own
        // panel's reading size and lays out from its leading edge; the two are not the same thing.
        let layout = PromptLayout::new(1920, 1080, &confirming());
        let scratch = PromptStrings::new(&request(PairingPrompt::Confirm { passkey: 42 }), "", 0);
        let scene = compose(layout, None, 1.0, &Theme::DEFAULT.palette, &scratch);
        let code = scene
            .text
            .iter()
            .find(|text| text.content == "000042")
            .expect("the code");

        assert_eq!(code.style.size, CODE_SIZE);
        assert_eq!(
            code.constraint.expect("the code is constrained").alignment,
            TextAlignment::Center
        );
    }

    /// Both answers answer the pointer, because a button that never reacts reads as a button
    /// that never took the press.
    ///
    /// Accepting wore the accent at rest and the same accent under the pointer, so the only way
    /// to learn whether it was even reachable was to press it and watch what happened next — and
    /// what happened next was a question closing, which is also what a missed press looks like.
    #[test]
    fn both_answers_answer_the_pointer() {
        let palette = &Theme::DEFAULT.palette;
        let scratch = confirming();
        let layout = PromptLayout::new(1920, 1080, &scratch);
        let answers = |hovered| {
            let scene = compose(layout, hovered, 1.0, palette, &scratch);
            let shapes = &scene.shapes[scene.shapes.len() - 2..];
            [shapes[0].fill, shapes[1].fill]
        };

        let [reject, accept] = answers(None);
        let [reject_lit, _] = answers(Some(PromptZone::Reject));
        let [_, accept_lit] = answers(Some(PromptZone::Accept));

        assert_ne!(reject, reject_lit, "refusing already reacted");
        assert_ne!(accept, accept_lit, "accepting reacts to the pointer too");
        // And both take the shell's one hover accent, rather than each inventing a tone.
        let hover = ControlColors::resolve(palette).hover;
        assert_eq!(accept_lit, hover);
        assert_eq!(reject_lit, hover);
    }

    /// The question puts its heading first, and gives it the band a heading needs.
    ///
    /// What is *in* a heading is [`modal::Heading`]'s and tested there. What this decides is that
    /// the pairing question leads with one — it used to lead with a paragraph, the act and the
    /// device folded into a sentence, with no way out but the answers.
    #[test]
    fn the_question_leads_with_a_heading() {
        let scratch = confirming();
        let layout = PromptLayout::new(1920, 1080, &scratch);
        let band = layout.header();

        assert_eq!(
            band.y,
            layout.panel.y + modal::PADDING,
            "first in the sheet"
        );
        assert_eq!(band.height, modal::HEADING_HEIGHT);
        assert_eq!(band.width, layout.panel.width - modal::PADDING * 2.0);
    }

    /// Both ways out of the other dialog exist here, and both refuse.
    #[test]
    fn a_question_can_be_abandoned_the_way_the_other_dialog_is_abandoned() {
        let scratch = confirming();
        let layout = PromptLayout::new(1920, 1080, &scratch);
        let close = layout.heading().close();

        assert_eq!(
            layout.zone_at(close.x + close.width * 0.5, close.y + close.height * 0.5),
            Some(PromptZone::Close)
        );
        // A press on the backdrop is outside the sheet, and a press on the sheet is not.
        assert!(layout.dismisses(2.0, 2.0));
        assert!(!layout.dismisses(layout.panel.x + 2.0, layout.panel.y + 2.0));
        // The sheet itself still answers nothing: a stray press on it must not confirm a pairing.
        assert_eq!(
            layout.zone_at(layout.panel.x + 2.0, layout.panel.y + 2.0),
            None
        );
    }

    /// A band being typed into is the field the other dialog types into.
    ///
    /// The two bands were one size and one alignment: a PIN somebody was typing was set at the
    /// size of a code being compared off another screen, and centered, which is not what typing
    /// into a field looks like anywhere else in this shell.
    #[test]
    fn a_band_being_typed_into_reads_like_the_other_dialog_s_field() {
        let palette = &Theme::DEFAULT.palette;
        // The band's own run: the fourth thing said, after the act, the device and the cross.
        let drawn = |prompt| {
            let scratch = PromptStrings::new(&request(prompt), "1234", 4);
            let layout = PromptLayout::new(1920, 1080, &scratch);
            let scene = compose(layout, None, 1.0, palette, &scratch);
            let band = &scene.text[3];
            (layout, band.style.size, band.constraint, band.baseline.0)
        };

        // Typed: the shell's reading size, from the leading edge, inside the field's own padding.
        let (layout, size, constraint, x) = drawn(PairingPrompt::RequestPin);
        assert_eq!(size, field::TEXT_SIZE);
        assert_eq!(
            constraint.expect("the band is constrained").alignment,
            TextAlignment::Start
        );
        assert_eq!(x, layout.band().x + field::PADDING);

        // Read: larger and centered, which is the one measurement this surface owns.
        let (_, size, constraint, _) = drawn(PairingPrompt::Confirm { passkey: 42 });
        assert_eq!(size, CODE_SIZE);
        assert_eq!(
            constraint.expect("the code is constrained").alignment,
            TextAlignment::Center
        );
    }

    /// The one rule this surface owes the shell: it is measured like the other question.
    ///
    /// A pairing question and a Wi-Fi passphrase are the same act — the shell stopping to ask one
    /// thing over a dimmed screen — so they are laid out by the same vocabulary rather than by two
    /// sets of numbers that happen to look close. Everything asserted here is read from the shared
    /// modules, so the day one of them moves this fails rather than the two drifting apart.
    #[test]
    fn a_pairing_question_is_measured_like_the_shell_s_other_question() {
        use crate::shared::ui::{field, pill};
        let palette = &Theme::DEFAULT.palette;
        let layout = PromptLayout::new(1920, 1080, &confirming());
        let scratch = PromptStrings::new(&request(PairingPrompt::Confirm { passkey: 42 }), "", 0);
        let scene = compose(layout, None, 1.0, palette, &scratch);

        // The sheet is the shell's sheet. No border of its own: the scrim under it is what parts
        // it from everything behind, which is the reason `dialog_shape` gives for having none.
        assert_eq!(scene.shapes[1], layout.modal.dialog_shape(palette));

        // The dialog is as tall as what it holds, like every other modal here, rather than a
        // number that has to be edited by hand when a block changes.
        assert_eq!(
            layout.panel.height,
            Modal::content_height(&layout.blocks()) + modal::PADDING * 2.0
        );

        // The band a code is read from is the band a passphrase is typed into.
        let band = layout.band();
        assert_eq!(band.height, field::HEIGHT);
        assert_eq!(band, layout.modal.block(&layout.blocks(), 1));

        // The answers are the shell's pills, packed against the trailing edge and each as wide as
        // its own word — not two halves of the sheet.
        let accept = layout.button(PromptZone::Accept);
        let reject = layout.button(PromptZone::Reject);
        for button in [accept, reject] {
            assert_eq!(button.height, pill::HEIGHT);
        }
        assert_eq!(accept.width, modal::ANSWER_PILL.budgeted("Confirm"));
        assert_eq!(reject.width, modal::ANSWER_PILL.budgeted("Reject"));
        let content = layout.modal.content();
        assert_eq!(accept.x + accept.width, content.x + content.width);
        assert_eq!(reject.x + reject.width + modal::GAP, accept.x);
    }
}
