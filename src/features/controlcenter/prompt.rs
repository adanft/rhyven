//! The wireless password question, drawn as a modal over the whole screen.
//!
//! It used to be a row wedged into the control centre's list, which asked the user to type a secret
//! into something that looked exactly like the switches around it and scrolled away with them.
//! Entering a password is a modal act: everything else stops until it is answered, and the surface
//! says so by hushing the panel behind a scrim and putting the question in the middle of the
//! screen.
//!
//! The scrim, the centred sheet and the content column are [`Modal`]'s, shared so the next question
//! this shell has to ask — the Bluetooth pairing prompt is the obvious one — cannot fork them. What
//! lives here is only what this particular question is made of.

use super::model::{Control, ControlKind};
use crate::runtime::overlay::editor;
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::{
    Color, CornerRadii, Field, FieldGround, FieldLead, FontStack, FontWeight, InputLayout,
    LineMetrics, Modal, Rect, RoundedRect, TextAlignment, TextConstraint, TextCursorMap, TextInput,
    TextOverflow, TextStyle, field, modal,
};
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

/// The widest the dialog is drawn. The reference's own 420, which is also the control centre's
/// panel width: the question is the same measure as the panel it came out of, so it does not read
/// as a second program's window opening over the first.
const MAX_WIDTH: f32 = 420.0;

/// What the question is called. Fixed rather than taken from the row, because the row's label is
/// the line under this one — "Connect to Wi-Fi" names the act, and the subtitle names the network.
const TITLE: &str = "Connect to Wi-Fi";
/// The act, at the size a control label takes. Medium is the shell's default weight, which is the
/// weight the reference sets this line in.
const TITLE_SIZE: f32 = METRICS.typography.title;
/// The network, at the size supporting detail takes, and one weight lighter so the two lines read
/// as a name over a note rather than as two headings.
const SUBTITLE_SIZE: f32 = METRICS.typography.caption;
/// Between a name and the line under it, exactly as every other pair in this shell keeps it.
const TITLE_GAP: f32 = METRICS.space.xxs;
/// The heading band: both lines, which is taller than the close control beside them, so the control
/// centres in the band rather than the band growing around it.
const HEADER_HEIGHT: f32 = TITLE_SIZE + TITLE_GAP + SUBTITLE_SIZE;
const _: () = assert!(HEADER_HEIGHT >= CONTROL_SIZE);

/// What went wrong last time, said between the field and the answers. Supporting detail's size, in
/// the palette's error tone.
const ERROR_SIZE: f32 = METRICS.typography.caption;

/// A glyph control that answers a press. The measurement a notification card and this panel's own
/// rescan control already share, rather than the reference's 30: a shell with two nearly-matching
/// control shapes reads as two accidents, and the whole point of one shape is being learned once.
const CONTROL_SIZE: f32 = 24.0;
/// How much air the reveal mark keeps at the field's trailing end: whatever centring it vertically
/// already costs, so it sits the same distance from the end as from the top and bottom.
const REVEAL_INSET: f32 = (field::HEIGHT - CONTROL_SIZE) * 0.5;

/// An answer pill: the height this shell's action words already wear.
const BUTTON_HEIGHT: f32 = 28.0;
/// The air an answer keeps on each side of its word.
const BUTTON_PADDING: f32 = METRICS.space.lg;
/// The per-character budget an answer's width is measured with.
///
/// A budget rather than a measurement, because the scene has no font: the renderer measures text a
/// frame later, and a pill cannot wait a frame to know how wide it is. The bar's own module
/// readings are sized this way for the same reason. Both words here are fixed and short — "Cancel"
/// and "Connect" — so the estimate is only ever spending a pixel or two of extra pill.
const BUTTON_CHAR: f32 = 7.5;
/// A word on an answer, at the size this panel already sets its action words in.
const BUTTON_TEXT_SIZE: f32 = METRICS.typography.caption;
/// What the question abandons on: the reference's word for the second answer, in every dialog.
const CANCEL: &str = "Cancel";

/// The type a band being typed into is set in: the shell's field size, so this question is the same
/// control the launcher's search is rather than a row that happens to accept keys.
pub(crate) const FIELD_TEXT_SIZE: f32 = field::TEXT_SIZE;

/// What the reveal control shows. The mark names the act, not the state: an open eye offers to show
/// what is hidden.
const GLYPH_EYE: &str = "\u{f0208}";
const GLYPH_EYE_OFF: &str = "\u{f0209}";
/// The mark that abandons the question, the same one a notification card closes with.
const GLYPH_CLOSE: &str = "\u{f0156}";

/// Every colour the modal draws.
///
/// Its own set rather than the panel's, because it is its own surface: the panel is a floor with
/// cards on it, and this is one sheet lifted off a scrim. Resolved from the same palette, so the
/// two still belong to one shell.
#[derive(Debug, Clone, Copy)]
struct Colors {
    text: Color,
    text_muted: Color,
    accent: Color,
    on_accent: Color,
    /// Behind a glyph control that answers a press, and under the pointer.
    control: Color,
    control_hover: Color,
    control_hover_ink: Color,
    /// Flush with the sheet: what a control refusing a press is drawn in, so nothing is raised that
    /// will not answer.
    recessed: Color,
    danger: Color,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            text: palette.text,
            text_muted: palette.text_muted,
            accent: palette.primary,
            on_accent: palette.on_accent,
            control: palette.surface_raised,
            control_hover: palette.secondary,
            control_hover_ink: palette.on_accent,
            recessed: Modal::dialog_color(palette),
            danger: palette.danger,
        }
    }
}

/// Which part of the question the pointer is addressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptTarget {
    /// The control that lifts the mask, inside the secret field's trailing end.
    Reveal,
    /// The circle that abandons the question, at the heading's trailing end.
    Close,
    /// One of the two answers, in the order [`Control::press_intent`] already reads them: nought
    /// accepts, one cancels.
    Answer(usize),
}

/// The one field this question takes typing into, and what is needed to draw it.
#[derive(Debug)]
pub(crate) struct EditingField<'a> {
    /// Which band it is: the first, or the one under it. An account asks for two things and the
    /// answer moves between them, so which one takes the keys is a fact the caller states.
    pub band: usize,
    pub query: &'a TextInput,
    pub cursor_map: Option<&'a TextCursorMap>,
    pub caret_visible: bool,
    pub metrics: Option<LineMetrics>,
}

/// The modal's geometry for one surface size and one question.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PromptLayout {
    /// The scrim and the sheet on it, which are the shell's and not this question's.
    pub modal: Modal,
    /// How many bands the question has: one for a passphrase, two for an account.
    fields: usize,
    /// Whether an error line takes a band of its own. Absent rather than empty, so the answers move
    /// up when there is nothing to report instead of leaving a hole where a line would go.
    failed: bool,
    /// Whether the secret band carries the reveal mark.
    reveal: bool,
    /// Whether accepting would send anything at all.
    ready: bool,
    /// What accepting is called here.
    accept: &'static str,
}

impl PromptLayout {
    /// The modal for this question, or nothing when the control is not one.
    pub(crate) fn new(
        width: i32,
        height: i32,
        control: &Control,
        error: Option<&str>,
    ) -> Option<Self> {
        let ControlKind::Prompt {
            detail,
            secondary,
            accept,
            ready,
            reveal,
        } = &control.kind
        else {
            return None;
        };
        let fields = usize::from(detail.is_some()) + usize::from(secondary.is_some());
        let mut layout = Self {
            modal: Modal::centered(width, height, MAX_WIDTH, &[]),
            fields,
            failed: error.is_some(),
            reveal: reveal.is_some(),
            ready: *ready,
            accept,
        };
        // Measured once the blocks are known, because the dialog's height is the sum of them.
        layout.modal = Modal::centered(width, height, MAX_WIDTH, &layout.blocks());
        Some(layout)
    }

    /// The content column, in the order it is read: the heading, one band per field, the error line
    /// when there is one, and the answers.
    fn blocks(self) -> Vec<f32> {
        let mut blocks = Vec::with_capacity(self.fields + 3);
        blocks.push(HEADER_HEIGHT);
        blocks.resize(1 + self.fields, field::HEIGHT);
        if self.failed {
            blocks.push(ERROR_SIZE);
        }
        blocks.push(BUTTON_HEIGHT);
        blocks
    }

    fn block(self, index: usize) -> Rect {
        self.modal.block(&self.blocks(), index)
    }

    /// The heading band: the two lines and the close control share it, and therefore its centre.
    pub(crate) fn header(self) -> Rect {
        self.block(0)
    }

    /// What the heading's text gets once the close control has taken its side.
    fn heading_column(self) -> Rect {
        let header = self.header();
        Rect::new(
            header.x,
            header.y,
            (header.width - CONTROL_SIZE - modal::GAP).max(0.0),
            header.height,
        )
    }

    pub(crate) fn title(self) -> Rect {
        let column = self.heading_column();
        Rect::new(column.x, column.y, column.width, TITLE_SIZE)
    }

    pub(crate) fn subtitle(self) -> Rect {
        let column = self.heading_column();
        Rect::new(
            column.x,
            column.y + TITLE_SIZE + TITLE_GAP,
            column.width,
            SUBTITLE_SIZE,
        )
    }

    /// The circle that abandons the question, centred in the heading at its trailing end.
    pub(crate) fn close(self) -> Rect {
        let header = self.header();
        Rect::new(
            header.x + header.width - CONTROL_SIZE,
            header.y + (header.height - CONTROL_SIZE) * 0.5,
            CONTROL_SIZE,
            CONTROL_SIZE,
        )
    }

    /// One field's band.
    pub(crate) fn band(self, offset: usize) -> Rect {
        self.block(1 + offset.min(self.fields.saturating_sub(1)))
    }

    /// Which band holds the secret: the last one the question has. An account is a name and then a
    /// password; a plain network is a password alone.
    pub(crate) const fn secret_band(self) -> usize {
        self.fields.saturating_sub(1)
    }

    /// The part of a band the text itself gets.
    ///
    /// The band carrying the reveal mark gives up that mark's own width, so a caret run to the end
    /// of a sixty-three character passphrase stops beside the eye rather than under it. Shared with
    /// the hit test, because a field the pointer measures differently from the one drawn puts the
    /// caret where the user did not click.
    pub(crate) fn text_band(self, offset: usize) -> Rect {
        let band = self.band(offset);
        if !self.reveal || offset != self.secret_band() {
            return band;
        }
        Rect::new(
            band.x,
            band.y,
            (band.width - CONTROL_SIZE - REVEAL_INSET * 2.0).max(0.0),
            band.height,
        )
    }

    /// The eye that lifts the mask, inside the secret field's trailing end.
    pub(crate) fn reveal(self) -> Option<Rect> {
        if !self.reveal {
            return None;
        }
        let band = self.band(self.secret_band());
        Some(Rect::new(
            band.x + band.width - CONTROL_SIZE - REVEAL_INSET,
            band.y + (band.height - CONTROL_SIZE) * 0.5,
            CONTROL_SIZE,
            CONTROL_SIZE,
        ))
    }

    /// Where the error line goes, when there is one to say.
    pub(crate) fn error_line(self) -> Option<Rect> {
        self.failed.then(|| self.block(1 + self.fields))
    }

    /// The band the answers share, along the bottom of the content.
    pub(crate) fn answers(self) -> Rect {
        self.block(self.blocks().len().saturating_sub(1))
    }

    /// The two words, in the order they are read: abandoning first, then accepting.
    fn labels(self) -> [&'static str; 2] {
        [CANCEL, self.accept]
    }

    fn widths(self) -> [f32; 2] {
        self.labels()
            .map(|label| label.chars().count() as f32 * BUTTON_CHAR + BUTTON_PADDING * 2.0)
    }

    /// One answer's pill. Accepting sits on the right, where every other confirm in this shell puts
    /// it, so a user pressing by muscle memory does not abandon a question they meant to answer.
    pub(crate) fn answer(self, option: usize) -> Rect {
        Modal::trailing_row(self.answers(), &self.widths(), 1 - option.min(1))
    }

    /// The word inside one answer.
    fn answer_label(self, option: usize) -> &'static str {
        self.labels()[1 - option.min(1)]
    }

    /// Whether a press here lands on the backdrop, which abandons the question.
    pub(crate) fn dismisses(self, x: f32, y: f32) -> bool {
        self.modal.dismisses(x, y)
    }

    /// Which part of the question a press here reaches, or nothing where it reaches none.
    pub(crate) fn target_at(self, x: f32, y: f32) -> Option<PromptTarget> {
        if self.close().contains(x, y) {
            return Some(PromptTarget::Close);
        }
        if self.reveal().is_some_and(|eye| eye.contains(x, y)) {
            return Some(PromptTarget::Reveal);
        }
        for option in 0..2 {
            // An accept with nothing to send answers nothing, so it is not here to be hit: hover
            // would light a button whose press is already refused.
            if option == 0 && !self.ready {
                continue;
            }
            if self.answer(option).contains(x, y) {
                return Some(PromptTarget::Answer(option));
            }
        }
        None
    }
}

/// A prompt's band as the shell's field: the same control the launcher's search is, keeping no
/// leading slot because a question already asks itself in the heading above the band.
///
/// Sunk into a card, which is what the dialog is: the sheet stands one rung off the floor, so a well
/// cut into it has to stand one higher again or it would be flush with the sheet.
pub(crate) fn prompt_field(band: Rect) -> Field {
    Field::new(band, FieldLead::Plain, FieldGround::Card)
}

/// The insets a typed band's text sits inside, so a press and the caret agree on where it is.
pub(crate) fn field_layout(band: Rect) -> InputLayout {
    prompt_field(band).layout()
}

/// Everything one frame of the question draws.
pub(crate) struct PromptView<'a> {
    pub control: &'a Control,
    /// What the last attempt reported, shown between the field and the answers.
    pub error: Option<&'a str>,
    pub hover: Option<PromptTarget>,
    pub editing: Option<EditingField<'a>>,
    pub palette: &'a Palette,
}

/// Draws the scrim, the sheet, and everything on it.
pub(crate) fn compose(scene: &mut OverlayScene, width: i32, height: i32, view: PromptView<'_>) {
    let PromptView {
        control,
        error,
        hover,
        editing,
        palette,
    } = view;
    let Some(layout) = PromptLayout::new(width, height, control, error) else {
        return;
    };
    let colors = Colors::resolve(palette);
    let hovered = |target| hover == Some(target);
    // Everything the sheet says is cut by the sheet, and drawn in the layer that clears both the
    // surface behind and the scrim over it.
    let sheet = layout.modal.dialog;

    // The scrim IS the backdrop: it hushes the whole screen and takes every press the dialog does
    // not, which is what puts the panel behind out of reach for as long as the question is up.
    scene.overlays.push(layout.modal.scrim_shape(palette));
    scene.overlays.push(layout.modal.dialog_shape(palette));

    let title = layout.title();
    confine(
        scene,
        sheet,
        text(
            TITLE,
            title,
            title.text_baseline(TITLE_SIZE),
            TITLE_SIZE,
            colors.text,
            TextAlignment::Start,
        ),
    );
    let subtitle = layout.subtitle();
    // The row's own label, which already names the network this is about.
    let mut note = text(
        &control.label,
        subtitle,
        subtitle.text_baseline(SUBTITLE_SIZE),
        SUBTITLE_SIZE,
        colors.text_muted,
        TextAlignment::Start,
    );
    note.style = note.style.with_weight(FontWeight::Regular);
    confine(scene, sheet, note);

    draw_control(
        scene,
        sheet,
        layout.close(),
        GLYPH_CLOSE,
        hovered(PromptTarget::Close),
        colors,
    );

    let ControlKind::Prompt {
        detail,
        secondary,
        reveal,
        ready,
        ..
    } = &control.kind
    else {
        return;
    };
    for (offset, held) in [detail, secondary].into_iter().flatten().enumerate() {
        let band = layout.band(offset);
        // Which band the next keystroke reaches. Asked of the field itself rather than of the
        // caret: the caret waits on the measurements the last frame returned, and a band that
        // stayed unmarked until they arrived would take the keyboard one frame before it admitted
        // to holding it.
        let focused = editing
            .as_ref()
            .is_some_and(|editing| editing.band == offset);
        // A fill and nothing else, at every depth and in either state. No focus ring: the field
        // holds the keyboard from the frame the question opens, so a ring would be a permanent
        // border rather than a mark, and the caret is what says the field is live.
        scene
            .overlays
            .push(prompt_field(band).focused(focused).rounded_rect(palette));

        let secret = offset == layout.secret_band();
        let text_band = layout.text_band(offset);
        // Where the glyphs go in either state. A field is typed into from its leading edge, so both
        // branches lay out from the same inset bounds: measured out of one and centred in the
        // other, the same string would shift the moment focus arrived.
        let text_bounds = field_layout(text_band).text_bounds();
        let typed = editing
            .as_ref()
            .and_then(|editing| editing.metrics.map(|metrics| (editing, metrics)))
            .filter(|(editing, _)| editing.band == offset);
        if let Some((editing, metrics)) = typed {
            editor::compose(
                scene,
                editor::Editor {
                    viewport: field_layout(text_band).viewport(metrics),
                    query: editing.query,
                    cursor_map: editing.cursor_map,
                    caret_visible: editing.caret_visible,
                    placeholder: if secret { "Password" } else { "Username" },
                    size: FIELD_TEXT_SIZE,
                    colors: editor::EditorColors {
                        text: colors.text,
                        placeholder: colors.text_muted,
                        selection: colors.accent,
                        selected_text: colors.on_accent,
                        caret: colors.text,
                    },
                },
            );
        } else {
            confine(
                scene,
                sheet,
                text(
                    held,
                    text_bounds,
                    text_bounds.text_baseline(FIELD_TEXT_SIZE),
                    FIELD_TEXT_SIZE,
                    colors.text,
                    TextAlignment::Start,
                ),
            );
        }

        if let (Some(shown), Some(eye)) = (secret.then_some(*reveal).flatten(), layout.reveal()) {
            // A bare mark, not the pill the same control wears out on the panel. Inside the field
            // the pill would be invisible: a well one rung up the surface ladder is filled with
            // exactly the tone this shell draws its control circles in, so the shape would be
            // advertised and unseeable. The mark lights instead, which says the same thing and can
            // actually be seen.
            //
            // The mark says what pressing it would do, not what the field is doing: an open eye
            // over marks offers to show them, and a struck-through one over a passphrase in clear
            // text offers to put it away.
            confine(
                scene,
                sheet,
                glyph_text(
                    if shown { GLYPH_EYE_OFF } else { GLYPH_EYE },
                    eye,
                    eye.glyph_baseline(CONTROL_SIZE),
                    CONTROL_SIZE,
                    if hovered(PromptTarget::Reveal) {
                        colors.accent
                    } else {
                        colors.text_muted
                    },
                ),
            );
        }
    }

    // Only when there is something to report. A wrong password used to say nothing at all — the
    // question simply reappeared, which reads as the shell losing the keystrokes.
    if let (Some(band), Some(reported)) = (layout.error_line(), error) {
        confine(
            scene,
            sheet,
            text(
                reported,
                band,
                band.text_baseline(ERROR_SIZE),
                ERROR_SIZE,
                colors.danger,
                TextAlignment::Start,
            ),
        );
    }

    for option in 0..2 {
        let button = layout.answer(option);
        let accepting = option == 0;
        // An answer with nothing in it is not sent, so accepting it refuses the press — both
        // `press_intent` and `target_at` do. Drawn recessed for the reason the busy rescan control
        // is: keeping the pressable tone on a button that answers nothing is the shell advertising
        // a control it will not honour, and the pointer cannot correct the impression, because a
        // refused button is not a hover target and nothing lights up to say otherwise.
        let refuses = accepting && !ready;
        let lit = hovered(PromptTarget::Answer(option));
        scene.overlays.push(RoundedRect::new(
            button,
            CornerRadii::all(BUTTON_HEIGHT * 0.5),
            // Accepting is the only filled answer. A pair of equally weighted buttons on a security
            // question invites the press that finishes fastest.
            if refuses {
                colors.recessed
            } else if accepting {
                colors.accent
            } else if lit {
                colors.control_hover
            } else {
                colors.control
            },
        ));
        confine(
            scene,
            sheet,
            text(
                layout.answer_label(option),
                button,
                button.text_baseline(BUTTON_TEXT_SIZE),
                BUTTON_TEXT_SIZE,
                if refuses {
                    colors.text_muted
                } else if accepting {
                    colors.on_accent
                } else {
                    colors.text
                },
                TextAlignment::Center,
            ),
        );
    }
}

/// A glyph on a circle that answers a press.
///
/// Drawn at rest as well as hovered: a mark with no surface under it does not say it can be pressed
/// until the pointer is already on it, and a surface that only appears on hover changes shape as it
/// arrives. The sheet is one rung below the circle, so unlike inside a field the shape is visible.
fn draw_control(
    scene: &mut OverlayScene,
    sheet: Rect,
    bounds: Rect,
    glyph: &str,
    hovered: bool,
    colors: Colors,
) {
    scene.overlays.push(RoundedRect::new(
        bounds,
        CornerRadii::all(bounds.width * 0.5),
        if hovered {
            colors.control_hover
        } else {
            colors.control
        },
    ));
    confine(
        scene,
        sheet,
        glyph_text(
            glyph,
            bounds,
            bounds.glyph_baseline(CONTROL_SIZE),
            CONTROL_SIZE,
            if hovered {
                colors.control_hover_ink
            } else {
                colors.text_muted
            },
        ),
    );
}

/// One run of the modal's own words, cut by the sheet they are said on.
///
/// The editor's layer rather than the surface's, because a modal stands over a surface that has
/// already drawn its own text: a word left in the ordinary layer would be painted over by the very
/// panel this dialog is in front of.
fn confine(scene: &mut OverlayScene, sheet: Rect, run: OverlayText) {
    scene.scissored_text.push((sheet, run));
}

/// One symbol glyph, clipped and never ellipsized: a mark must overflow its box by a pixel of air,
/// not turn into the three dots that mean cut text.
fn glyph_text(content: &str, within: Rect, baseline: f32, size: f32, color: Color) -> OverlayText {
    let mut run = text(
        content,
        within,
        baseline,
        size,
        color,
        TextAlignment::Center,
    );
    if let Some(constraint) = run.constraint.as_mut() {
        constraint.overflow = TextOverflow::Clip;
    }
    run
}

fn text(
    content: &str,
    within: Rect,
    baseline: f32,
    size: f32,
    color: Color,
    alignment: TextAlignment,
) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (within.x, baseline),
        style: TextStyle::new(FontStack::UI, size, color),
        constraint: Some(TextConstraint {
            maximum_width: within.width,
            maximum_lines: 1,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::controlcenter::model::{enterprise_control, secret_control};

    const PALETTE: Palette = Theme::DEFAULT.palette;
    const COLORS: Colors = Colors::resolve(&PALETTE);

    /// What the renderer measured last frame, which is what a drawn field lays itself out from.
    ///
    /// The UI face's own numbers at [`FIELD_TEXT_SIZE`], not at some other size: a baseline centred
    /// from metrics of a size nobody is drawing sits off the middle of the band by the difference
    /// between the two ascenders.
    const FIELD_METRICS: LineMetrics = LineMetrics {
        ascender: 16.0,
        descender: -4.0,
        line_height: 20.0,
    };

    /// A field the way the launcher places one: its own width, and the shared height.
    const REFERENCE_FIELD: Rect = Rect::new(32.0, 302.0, 424.0, field::HEIGHT);

    /// The password question exactly as `secret_control` builds it.
    fn secret(typed: &str, revealed: bool) -> Control {
        secret_control("Cafe", typed, revealed)
    }

    /// The account question, which is the one that has two bands to tell apart.
    fn account() -> Control {
        enterprise_control("Campus", "student", "secret")
    }

    fn layout_of(control: &Control) -> PromptLayout {
        PromptLayout::new(1920, 1080, control, None).expect("the control is a question")
    }

    fn view<'a>(control: &'a Control) -> PromptView<'a> {
        PromptView {
            control,
            error: None,
            hover: None,
            editing: None,
            palette: &PALETTE,
        }
    }

    fn drawn(view: PromptView<'_>) -> OverlayScene {
        drawn_at(1920, 1080, view)
    }

    fn drawn_at(width: i32, height: i32, view: PromptView<'_>) -> OverlayScene {
        let mut scene = OverlayScene::default();
        compose(&mut scene, width, height, view);
        scene
    }

    fn shape_at(scene: &OverlayScene, bounds: Rect) -> Option<RoundedRect> {
        scene
            .overlays
            .iter()
            .find(|shape| shape.bounds == bounds)
            .copied()
    }

    fn ink(scene: &OverlayScene, content: &str) -> Option<Color> {
        scene
            .scissored_text
            .iter()
            .find(|(_, item)| item.content == content)
            .map(|(_, item)| item.style.color)
    }

    #[test]
    fn the_question_is_centred_on_any_screen_and_never_leaves_it() {
        // A modal that hung off an edge would put the answers where nobody can press them, and this
        // is the one surface in the shell nothing else can be reached around.
        for (width, height) in [
            (320, 240),
            (640, 480),
            (800, 600),
            (1280, 720),
            (1920, 1080),
            (3840, 2160),
        ] {
            for control in [secret("hunter2", false), account()] {
                let layout = PromptLayout::new(width, height, &control, Some("Wrong password"))
                    .expect("a question");
                let dialog = layout.modal.dialog;

                assert!(dialog.x >= 0.0 && dialog.y >= 0.0, "{width}x{height}");
                assert!(dialog.x + dialog.width <= width as f32, "{width}x{height}");
                assert!(
                    dialog.y + dialog.height <= height as f32,
                    "{width}x{height}"
                );
                let off_x = (dialog.x + dialog.width * 0.5) - width as f32 * 0.5;
                let off_y = (dialog.y + dialog.height * 0.5) - height as f32 * 0.5;
                assert!(off_x.abs() <= 0.5 && off_y.abs() <= 0.5, "{width}x{height}");
                assert!(dialog.width <= MAX_WIDTH);
                // And everything it holds is inside it, at every one of those sizes.
                for band in [
                    layout.header(),
                    layout.close(),
                    layout.band(0),
                    layout.answer(0),
                    layout.answer(1),
                ] {
                    assert!(
                        band.x >= dialog.x && band.x + band.width <= dialog.x + dialog.width + 0.01,
                        "{band:?} runs out of the dialog at {width}x{height}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_scrim_covers_the_screen_and_only_the_backdrop_dismisses() {
        // The backdrop takes every press the dialog does not — which is what puts the panel behind
        // out of reach — and a press that lands on it means the question is abandoned. A press
        // inside the dialog must never mean that: a user aiming at their own password would lose it.
        let control = secret("hunter2", false);
        let layout = PromptLayout::new(800, 600, &control, None).expect("a question");
        let scene = drawn_at(800, 600, view(&control));
        let scrim = scene.overlays.first().expect("the scrim is drawn first");

        assert_eq!(layout.modal.scrim, Rect::new(0.0, 0.0, 800.0, 600.0));
        assert_eq!(scrim.bounds, layout.modal.scrim);
        assert_eq!(scrim.fill, PALETTE.scrim);
        // The same wash the five surfaces that are not questions draw, from the same place.
        assert_eq!(*scrim, Modal::backdrop(layout.modal.scrim, &PALETTE));
        assert!(scrim.fill.alpha < 1.0, "the scrim hides the screen");

        let dialog = layout.modal.dialog;
        for (x, y) in [
            (1.0, 1.0),
            (799.0, 599.0),
            (dialog.x - 1.0, dialog.y + dialog.height * 0.5),
            (dialog.x + dialog.width * 0.5, dialog.y - 1.0),
        ] {
            assert!(layout.dismisses(x, y), "({x}, {y}) did not reach the scrim");
        }
        for (x, y) in [
            (dialog.x + 1.0, dialog.y + 1.0),
            (
                dialog.x + dialog.width * 0.5,
                dialog.y + dialog.height * 0.5,
            ),
            (
                dialog.x + dialog.width - 1.0,
                dialog.y + dialog.height - 1.0,
            ),
        ] {
            assert!(!layout.dismisses(x, y), "({x}, {y}) abandoned the question");
        }
    }

    #[test]
    fn the_sheet_is_opaque_and_wears_neither_border_nor_shadow() {
        // The scrim under it already parts it from everything behind. A hairline exists on the
        // anchored panels because they float over arbitrary wallpaper, and there is none here.
        let control = secret("hunter2", false);
        let layout = layout_of(&control);
        let scene = drawn(view(&control));
        let sheet = shape_at(&scene, layout.modal.dialog).expect("the sheet");

        assert_eq!(sheet.radii, CornerRadii::all(modal::RADIUS));
        assert_eq!(sheet.border, None);
        assert_eq!(sheet.fill.alpha, 1.0);
        assert_eq!(sheet.fill, Modal::dialog_color(&PALETTE));
    }

    #[test]
    fn the_heading_names_the_act_over_the_network_it_is_about() {
        let control = secret("hunter2", false);
        let layout = layout_of(&control);
        let scene = drawn(view(&control));

        assert!(ink(&scene, TITLE).is_some());
        assert_eq!(
            ink(&scene, "Enter password for Cafe"),
            Some(COLORS.text_muted)
        );
        // Two lines, close enough to read as one block and far enough apart to read as two.
        assert_eq!(
            layout.subtitle().y - layout.title().y,
            TITLE_SIZE + TITLE_GAP
        );
        // And neither of them runs under the control that closes the question.
        let column = layout.title();
        assert!(column.x + column.width <= layout.close().x);
        assert_eq!(
            layout.close().y + layout.close().height * 0.5,
            layout.header().y + layout.header().height * 0.5,
            "the close control sits off the heading's centre"
        );
    }

    #[test]
    fn the_field_is_the_shells_one_field_and_holds_the_keyboard_from_the_first_frame() {
        // Not a lookalike assembled from the same numbers: the height, the pill, the size the text
        // is set in and the tone the well takes all come from `shared::ui::field`. And the field is
        // marked as the one taking keys the moment the question opens, so nothing here draws a
        // focus ring — a ring on a field that is always focused is a permanent border.
        let control = secret("", false);
        let layout = layout_of(&control);
        let query = TextInput::default();
        let mut typing = view(&control);
        typing.editing = Some(EditingField {
            band: 0,
            query: &query,
            cursor_map: None,
            caret_visible: true,
            metrics: Some(FIELD_METRICS),
        });
        let scene = drawn(typing);
        let band = layout.band(0);
        let well = shape_at(&scene, band).expect("the band's own well");
        let placeholder = scene
            .clipped_text
            .iter()
            .find(|item| item.content == "Password")
            .expect("the field taking keys");

        assert_eq!(band.height, field::HEIGHT);
        assert_eq!(well.radii, CornerRadii::all(field::RADIUS));
        assert_eq!(well.border, None);
        assert_eq!(well.fill, field::fill(FieldGround::Card, true, &PALETTE));
        assert_eq!(placeholder.style.size, field::TEXT_SIZE);
        assert_eq!(FIELD_TEXT_SIZE, field::TEXT_SIZE);
    }

    #[test]
    fn a_field_in_the_dialog_lays_its_line_out_exactly_as_the_launchers_does() {
        let control = secret("hunter2", false);
        let layout = layout_of(&control);

        for bounds in [layout.text_band(0), REFERENCE_FIELD] {
            let viewport = field_layout(bounds).viewport(FIELD_METRICS);
            let line = viewport.line_bounds;
            let off_centre = (line.y + line.height * 0.5) - (bounds.y + bounds.height * 0.5);

            assert_eq!(viewport.clip_bounds.height, bounds.height);
            assert!(
                off_centre.abs() <= 0.5,
                "the line sits {off_centre}px off the middle of a {}px band",
                bounds.height
            );
        }
    }

    #[test]
    fn the_reveal_mark_sits_inside_the_field_and_the_text_stops_beside_it() {
        // Bare rather than on the pill the same control wears out on the panel: the well is filled
        // with the exact tone this shell draws its control circles in, so a circle there would be
        // advertised and invisible. The mark lights instead.
        let control = secret("hunter2", false);
        let layout = layout_of(&control);
        let band = layout.band(0);
        let eye = layout.reveal().expect("the secret band carries the eye");
        let text = field_layout(layout.text_band(0)).text_bounds();

        assert!(eye.x + eye.width <= band.x + band.width);
        assert_eq!(eye.y + eye.height * 0.5, band.y + band.height * 0.5);
        assert!(eye.y >= band.y && eye.y + eye.height <= band.y + band.height);
        assert!(text.x + text.width <= eye.x);
        assert_eq!(text.height, band.height);

        let mut hovering = view(&control);
        hovering.hover = Some(PromptTarget::Reveal);
        assert_eq!(
            ink(&drawn(view(&control)), GLYPH_EYE),
            Some(COLORS.text_muted)
        );
        assert_eq!(ink(&drawn(hovering), GLYPH_EYE), Some(COLORS.accent));
        // No circle under it in either state.
        assert_eq!(shape_at(&drawn(view(&control)), eye), None);

        // And the mark says what pressing it would do, not what the field is doing.
        let lifted = secret("hunter2", true);
        assert!(ink(&drawn(view(&lifted)), GLYPH_EYE_OFF).is_some());
        assert!(ink(&drawn(view(&lifted)), GLYPH_EYE).is_none());
    }

    #[test]
    fn only_the_two_answers_the_eye_and_the_close_control_take_a_press() {
        // Everything else on the sheet is inert on purpose: a stray press anywhere near a security
        // question must not be able to answer one.
        let control = secret("hunter2", false);
        let layout = layout_of(&control);
        let centre = |bounds: Rect| {
            (
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            )
        };
        let at = |bounds: Rect| {
            let (x, y) = centre(bounds);
            layout.target_at(x, y)
        };

        assert_eq!(at(layout.close()), Some(PromptTarget::Close));
        assert_eq!(
            at(layout.reveal().expect("the eye")),
            Some(PromptTarget::Reveal)
        );
        assert_eq!(at(layout.answer(0)), Some(PromptTarget::Answer(0)));
        assert_eq!(at(layout.answer(1)), Some(PromptTarget::Answer(1)));
        // The heading, and the field the eye sits in.
        assert_eq!(at(layout.title()), None);
        assert_eq!(at(layout.text_band(0)), None);
    }

    #[test]
    fn accepting_sits_where_every_other_confirm_in_this_shell_sits() {
        // On the right, abandoning to its left, and never overlapping: a user pressing by muscle
        // memory must not throw away a password they meant to send.
        for control in [secret("hunter2", false), account()] {
            let layout = layout_of(&control);
            let accept = layout.answer(0);
            let cancel = layout.answer(1);
            let band = layout.answers();

            assert!(accept.x > cancel.x);
            assert!(cancel.x + cancel.width + modal::GAP <= accept.x + 0.01);
            assert_eq!(accept.x + accept.width, band.x + band.width);
            assert!(cancel.x >= band.x, "the answers overflow their own band");
            assert_eq!(accept.height, BUTTON_HEIGHT);
            // Each answer is as wide as what it says, not as wide as its neighbour.
            assert_ne!(accept.width, cancel.width);
        }
    }

    #[test]
    fn an_empty_question_draws_its_connect_as_the_refusal_it_is() {
        // The rule the busy rescan control established: a control that refuses a press is drawn
        // recessed, and hover does not light it, because nothing can correct the impression a
        // raised surface leaves — a refused button is not a hover target at all.
        let empty = secret("", false);
        let filled = secret("hunter2", false);
        let layout = layout_of(&empty);
        let accept = layout.answer(0);
        let pill = |control: &Control, hover| {
            let mut view = view(control);
            view.hover = hover;
            shape_at(&drawn(view), accept).expect("the accept button")
        };

        assert_eq!(pill(&filled, None).fill, COLORS.accent);
        assert_eq!(pill(&empty, None).fill, COLORS.recessed);
        // Flush with the sheet it sits on, which is what "recessed" means here.
        assert_eq!(pill(&empty, None).fill, Modal::dialog_color(&PALETTE));

        let hover = Some(PromptTarget::Answer(0));
        assert_eq!(pill(&empty, hover).fill, COLORS.recessed);
        let (x, y) = (
            accept.x + accept.width * 0.5,
            accept.y + accept.height * 0.5,
        );
        assert_eq!(layout.target_at(x, y), None);
        // Abandoning is untouched: a question that could neither be answered nor abandoned would be
        // a screen the user cannot get out of.
        let cancel = layout.answer(1);
        assert_eq!(
            layout.target_at(
                cancel.x + cancel.width * 0.5,
                cancel.y + cancel.height * 0.5
            ),
            Some(PromptTarget::Answer(1))
        );
        assert!(
            !layout.dismisses(x, y),
            "a refused button is still the dialog"
        );
    }

    #[test]
    fn the_error_line_shows_only_when_there_is_one_and_pushes_the_answers_down() {
        // A wrong password used to say nothing at all: the question simply reappeared, which reads
        // as the shell having lost the keystrokes rather than as the network refusing them. The
        // line takes a band of its own rather than being drawn over the answers.
        let control = secret("hunter2", false);
        let quiet = PromptLayout::new(1920, 1080, &control, None).expect("a question");
        let failed =
            PromptLayout::new(1920, 1080, &control, Some("Wrong password")).expect("a question");

        assert_eq!(quiet.error_line(), None);
        let line = failed.error_line().expect("the line has a band");
        let band = failed.band(0);
        assert!(line.y >= band.y + band.height + modal::GAP - 0.01);
        assert!(line.y + line.height + modal::GAP <= failed.answers().y + 0.01);
        // The sheet grew to hold it rather than the answers moving over the field.
        assert_eq!(
            failed.modal.dialog.height - quiet.modal.dialog.height,
            ERROR_SIZE + modal::GAP
        );
        assert_eq!(failed.band(0).height, quiet.band(0).height);

        let mut reporting = view(&control);
        reporting.error = Some("Wrong password");
        assert_eq!(
            ink(&drawn(reporting), "Wrong password"),
            Some(COLORS.danger)
        );
        assert!(ink(&drawn(view(&control)), "Wrong password").is_none());
    }

    #[test]
    fn an_account_stacks_its_two_bands_and_marks_the_one_taking_keys() {
        // The caret alone cannot say which of two bands the next keystroke reaches: it blinks, so
        // for half of every second the form would be telling the user nothing. The tone says it.
        let control = account();
        let layout = layout_of(&control);
        let query = TextInput::default();
        let well = |focus: usize, offset: usize| {
            let mut view = view(&control);
            view.editing = Some(EditingField {
                band: focus,
                query: &query,
                cursor_map: None,
                caret_visible: true,
                metrics: Some(FIELD_METRICS),
            });
            shape_at(&drawn(view), layout.band(offset)).expect("the band's own well")
        };
        let listening = field::fill(FieldGround::Card, true, &PALETTE);
        let waiting = field::fill(FieldGround::Card, false, &PALETTE);

        assert_eq!(layout.secret_band(), 1);
        // Stacked, never overlapping, one gap apart like every other pair of blocks.
        assert_eq!(
            layout.band(1).y - (layout.band(0).y + layout.band(0).height),
            modal::GAP
        );
        assert_ne!(listening, waiting);
        assert_eq!(well(0, 0).fill, listening);
        assert_eq!(well(0, 1).fill, waiting);
        assert_eq!(well(1, 1).fill, listening);
        assert_eq!(well(1, 0).fill, waiting);
        // The account form carries no eye: one mark over a pair of fields cannot say which of them
        // it belongs to.
        assert_eq!(layout.reveal(), None);
        assert_eq!(layout.text_band(1), layout.band(1));
    }

    #[test]
    fn the_close_control_wears_the_shells_one_circle() {
        let control = secret("hunter2", false);
        let layout = layout_of(&control);
        let close = layout.close();
        let pill = |hover| {
            let mut view = view(&control);
            view.hover = hover;
            shape_at(&drawn(view), close).expect("a circle under the close mark")
        };

        assert_eq!(close.width, CONTROL_SIZE);
        assert_eq!(close.height, CONTROL_SIZE);
        assert_eq!(pill(None).radii, CornerRadii::all(CONTROL_SIZE * 0.5));
        assert_eq!(pill(None).fill, COLORS.control);
        assert_eq!(
            ink(&drawn(view(&control)), GLYPH_CLOSE),
            Some(COLORS.text_muted)
        );

        let hover = Some(PromptTarget::Close);
        assert_eq!(pill(hover).fill, COLORS.control_hover);
        let mut hovering = view(&control);
        hovering.hover = hover;
        assert_eq!(
            ink(&drawn(hovering), GLYPH_CLOSE),
            Some(COLORS.control_hover_ink)
        );
    }
}
