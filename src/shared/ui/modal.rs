//! The shell's one modal: a scrim over the whole surface, and a dialog centered on it.
//!
//! Geometry and the two surfaces under it. What a modal asks — a field, an error, a pair of
//! answers — is the caller's, and it says so by handing over the height of each block it wants
//! stacked. The heading is not: both questions this shell raises wrote the same one, and one of
//! them carried a test named for agreeing with the other. That is a decision with two copies and
//! no owner, so it lives here now, the way [`ANSWER_PILL`] already does and for the same reason. The reference this was adapted from has no modal component at
//! all: the same scrim and the same centered box are hand-rolled in seven of its files, and its own
//! two dialogs already disagree about how wide a dialog is. One place to ask means the next one
//! cannot fork.
//!
//! Sourced from [`crate::theme`] for the reason [`super::field`] gives: the ladder is the shell's
//! vocabulary, and a surface that named its own measurements would be a copy wearing a shared name.

use super::control;
use super::pill::{self, Pill};
use super::{Color, CornerRadii, Rect, RoundedRect};
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

/// The air the dialog keeps on all four sides. One token, so no edge of a dialog is closer to its
/// contents than another — the reference uses a single number here for the same reason, and this is
/// the rung of our own ladder nearest to it. It is also the air a field keeps at either end, so the
/// text inside a modal's field lines up with the sheet holding it.
pub(crate) const PADDING: f32 = METRICS.space.xl;
/// Between any two blocks of a modal's content. Shorter than [`PADDING`] on purpose: blocks of one
/// question belong together more than the question belongs to its own edge.
pub(crate) const GAP: f32 = METRICS.space.lg;
/// The dialog's corners: the shell's panel step, which is what a sheet this size is.
pub(crate) const RADIUS: f32 = METRICS.radius.xl;
/// What one of a modal's answers measures: the shell's labelled pill, at a dialog's own padding.
///
/// Height and the rule — an answer is its word plus its padding, rounded to a capsule — are
/// [`pill`]'s, shared with the rows a question opens over. Only the padding is a dialog's own: a
/// pair of answers is the one thing on screen being asked for, and it carries more air around its
/// words than a row of commands packed across a card does.
///
/// Here rather than in one of the two questions that draw them, because that is what the last two
/// dialogs proved: the pairing question restated every one of these numbers slightly differently
/// and read as a second program's window opening over the first.
pub(crate) const ANSWER_PILL: Pill = Pill::new(pill::HEIGHT, METRICS.space.lg * 2.0);
/// A word on an answer, at the size this shell sets every action word in.
pub(crate) const ANSWER_TEXT_SIZE: f32 = METRICS.typography.caption;

/// Only the primary answer starts filled. Disabled and pending actions
/// are not hover targets; the host resolves those before asking for paint.
pub(crate) const fn answer_colors(
    palette: &Palette,
    primary: bool,
    hovered: bool,
) -> (Color, Color) {
    super::role::ChoiceColors::resolve(palette).paint(
        primary,
        hovered,
        control::ControlColors::resolve(palette).background,
        palette.text,
    )
}

/// The closest the dialog may come to a screen edge. A modal is not anchored to anything, so it
/// keeps the same air outside it that it keeps inside it, and a short display shrinks the dialog
/// rather than pushing it off the screen.
pub(crate) const MARGIN: f32 = METRICS.space.xl;

/// The act, at the shell's heading step.
pub(crate) const TITLE_SIZE: f32 = METRICS.typography.title;
/// Who the act is about, one rung down. A name under a question reads as one thing being asked
/// about; the same name folded into a sentence reads as prose.
pub(crate) const SUBTITLE_SIZE: f32 = METRICS.typography.caption;
/// Between the two lines: the shell's smallest step, because they are one heading and not two.
const TITLE_GAP: f32 = METRICS.space.xxs;
/// The heading band, which both lines and the way out share.
pub(crate) const HEADING_HEIGHT: f32 = TITLE_SIZE + TITLE_GAP + SUBTITLE_SIZE;
/// The mark that abandons the question: the shell's one such shape, taken from where it is
/// defined rather than restated.
pub(crate) const CLOSE_GLYPH: &str = control::DISMISS_GLYPH;
/// The band is taller than the mark beside it, so the mark centers in the band rather than the
/// band growing around it. Held at compile time because every rule below assumes it.
const _: () = assert!(HEADING_HEIGHT >= control::SIZE);

/// A modal question's heading: an act, who it is about, and a way out.
///
/// Built from the band the dialog gave it, so a question decides where its heading sits and this
/// decides what is in it. Both questions had all of this written out, identically, down to the
/// arithmetic that keeps the words clear of the mark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Heading {
    band: Rect,
}

impl Heading {
    pub(crate) const fn new(band: Rect) -> Self {
        Self { band }
    }

    /// What the words get once the mark has taken its side.
    ///
    /// Short of it by a gap rather than up against it: a title that ran under the mark would be
    /// ellipsised behind something the eye reads as part of the sentence.
    fn column(self) -> Rect {
        Rect::new(
            self.band.x,
            self.band.y,
            (self.band.width - control::SIZE - GAP).max(0.0),
            self.band.height,
        )
    }

    pub(crate) fn title(self) -> Rect {
        let column = self.column();
        Rect::new(column.x, column.y, column.width, TITLE_SIZE)
    }

    pub(crate) fn subtitle(self) -> Rect {
        let column = self.column();
        Rect::new(
            column.x,
            column.y + TITLE_SIZE + TITLE_GAP,
            column.width,
            SUBTITLE_SIZE,
        )
    }

    /// The way out, centered in the band at its far edge.
    pub(crate) fn close(self) -> Rect {
        Rect::new(
            self.band.x + self.band.width - control::SIZE,
            self.band.y + (self.band.height - control::SIZE) * 0.5,
            control::SIZE,
            control::SIZE,
        )
    }
}

/// The scrim and the dialog on it, for one surface size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Modal {
    /// The whole surface. It takes every press the dialog does not, which is what makes whatever is
    /// behind unreachable while the question is up.
    pub scrim: Rect,
    pub dialog: Rect,
}

impl Modal {
    /// Centers a dialog holding `blocks`, clamped so it can never leave the screen.
    ///
    /// The height follows the content rather than being fixed: a question with an error line to
    /// show is one line taller than the same question without one, and a fixed box would either
    /// leave a hole or hide the line.
    pub(crate) fn centered(width: i32, height: i32, maximum_width: f32, blocks: &[f32]) -> Self {
        let scrim = Rect::new(0.0, 0.0, width as f32, height as f32);
        let dialog_width = maximum_width.min(scrim.width - MARGIN * 2.0).max(0.0);
        let dialog_height = (Self::content_height(blocks) + PADDING * 2.0)
            .min(scrim.height - MARGIN * 2.0)
            .max(0.0);
        Self {
            scrim,
            dialog: Rect::centered(scrim.width, scrim.height, dialog_width, dialog_height),
        }
    }

    /// How tall a stack of `blocks` is, one gap between each pair.
    pub(crate) fn content_height(blocks: &[f32]) -> f32 {
        blocks.iter().sum::<f32>() + GAP * blocks.len().saturating_sub(1) as f32
    }

    /// What is left of the dialog once its padding is taken.
    pub(crate) fn content(self) -> Rect {
        Rect::new(
            self.dialog.x + PADDING,
            self.dialog.y + PADDING,
            (self.dialog.width - PADDING * 2.0).max(0.0),
            (self.dialog.height - PADDING * 2.0).max(0.0),
        )
    }

    /// One block of the content column: the full width, its own height, one gap below the block
    /// above it.
    pub(crate) fn block(self, blocks: &[f32], index: usize) -> Rect {
        let content = self.content();
        let above: f32 = blocks.iter().take(index).sum();
        Rect::new(
            content.x,
            content.y + above + GAP * index as f32,
            content.width,
            blocks.get(index).copied().unwrap_or(0.0),
        )
    }

    /// One of a row of controls packed against a band's trailing edge, `widths` in the order they
    /// are read left to right.
    ///
    /// A row of answers is right-aligned everywhere in this shell, and each answer is as wide as
    /// what it says rather than as wide as its neighbour.
    pub(crate) fn trailing_row(band: Rect, widths: &[f32], index: usize) -> Rect {
        let trailing: f32 = widths.iter().skip(index).sum::<f32>()
            + GAP * widths.len().saturating_sub(index + 1) as f32;
        Rect::new(
            band.x + band.width - trailing,
            band.y,
            widths.get(index).copied().unwrap_or(0.0),
            band.height,
        )
    }

    /// Whether a press here lands on the backdrop rather than on the dialog, which is what closes
    /// the question. The scrim covers the whole surface, so everything outside the dialog is on it.
    pub(crate) fn dismisses(self, x: f32, y: f32) -> bool {
        !self.dialog.contains(x, y)
    }

    /// The wash over everything behind the dialog, in the role the palette names for exactly this.
    pub(crate) fn scrim_shape(self, palette: &Palette) -> RoundedRect {
        Self::backdrop(self.scrim, palette)
    }

    /// The same wash for a surface whose panel this type did not lay out.
    ///
    /// Square-cornered and undimmed: it is the screen, not a shape on it. Taken as a rect rather
    /// than read off a [`Modal`], because the shell's other full-screen surfaces place their own
    /// panels and borrow only what dims behind them — and a second wash written beside one of them
    /// would be a second depth for the same job.
    pub(crate) fn backdrop(bounds: Rect, palette: &Palette) -> RoundedRect {
        RoundedRect::new(bounds, CornerRadii::all(0.0), Self::scrim_color(palette))
    }

    pub(crate) const fn scrim_color(palette: &Palette) -> Color {
        palette.scrim
    }

    /// The sheet the question is asked on: opaque, and a fill and nothing else.
    ///
    /// No border, because the scrim under it already separates it from everything behind — a
    /// hairline exists on the anchored panels to part them from arbitrary wallpaper, and there is
    /// no wallpaper here. No shadow, because this shell draws none anywhere.
    ///
    /// A sheet is a panel that happens to be centered, so it is filled with the role every panel in
    /// this shell is filled with — the launcher's, the control center's, the notification center's.
    /// A field sunk into it is therefore filled by [`super::field::fill`]'s own rule — the panel
    /// well every other surface in this shell draws — rather than by a tone chosen to look right.
    pub(crate) fn dialog_shape(self, palette: &Palette) -> RoundedRect {
        RoundedRect::new(
            self.dialog,
            CornerRadii::all(RADIUS),
            Self::dialog_color(palette),
        )
    }

    pub(crate) const fn dialog_color(palette: &Palette) -> Color {
        palette.background
    }
}

#[cfg(test)]
mod tests {

    /// The heading is one shape, which is the whole reason it is here.
    ///
    /// Both questions this shell raises had this written out, and the pairing question carried a
    /// test named for agreeing with the other one — a test that could only ever check the copy it
    /// was written beside. Asserted as relationships, not as numbers: a retune of the type ladder
    /// should move the heading, not fail this.
    #[test]
    fn a_heading_stacks_two_lines_and_keeps_them_clear_of_the_way_out() {
        let band = Rect::new(40.0, 60.0, 320.0, HEADING_HEIGHT);
        let heading = Heading::new(band);
        let (title, subtitle, close) = (heading.title(), heading.subtitle(), heading.close());

        // Two lines stacked at the shell's own step, both inside the band.
        assert_eq!(title.height, TITLE_SIZE);
        assert_eq!(subtitle.height, SUBTITLE_SIZE);
        assert_eq!(subtitle.y, title.y + TITLE_SIZE + TITLE_GAP);
        assert_eq!(title.y, band.y);
        assert_eq!(
            subtitle.y + subtitle.height,
            band.y + band.height,
            "the two lines are exactly the band"
        );

        // The words stop short of the mark rather than running under it.
        assert_eq!(title.x, band.x);
        assert_eq!(title.x + title.width + GAP, close.x);
        assert_eq!(subtitle.width, title.width);

        // And the mark is the shell's one control shape, centered in the band beside them.
        assert_eq!((close.width, close.height), (control::SIZE, control::SIZE));
        assert_eq!(close.y + close.height * 0.5, band.y + band.height * 0.5);
        assert_eq!(close.x + close.width, band.x + band.width);
    }

    /// A band too narrow for the mark yields no negative column.
    ///
    /// The dialog clamps its own width to the screen, so a very short display can hand the heading
    /// a band narrower than the mark it must hold. A width computed by subtraction would go
    /// negative there and a rectangle of negative width hit-tests as nothing at all.
    #[test]
    fn a_band_narrower_than_the_way_out_still_yields_a_usable_column() {
        let heading = Heading::new(Rect::new(0.0, 0.0, control::SIZE * 0.5, HEADING_HEIGHT));
        assert_eq!(heading.title().width, 0.0);
        assert_eq!(heading.subtitle().width, 0.0);
        assert!(heading.close().width > 0.0, "the way out never disappears");
    }
    use super::*;

    const BLOCKS: [f32; 3] = [30.0, 42.0, 28.0];
    const WIDTH: f32 = 420.0;

    #[test]
    fn a_dialog_is_centered_and_never_leaves_the_screen_at_any_size() {
        // Every size a Rhyven surface is ever given, from a phone-sized panel to a desk of them.
        for (width, height) in [
            (240, 180),
            (320, 240),
            (640, 480),
            (800, 600),
            (1366, 768),
            (1920, 1080),
            (3840, 2160),
        ] {
            let modal = Modal::centered(width, height, WIDTH, &BLOCKS);
            let dialog = modal.dialog;

            assert!(dialog.x >= 0.0 && dialog.y >= 0.0, "{width}x{height}");
            assert!(dialog.x + dialog.width <= width as f32, "{width}x{height}");
            assert!(
                dialog.y + dialog.height <= height as f32,
                "{width}x{height}"
            );
            // Centered to within the half pixel an odd remainder costs.
            let off_x = (dialog.x + dialog.width * 0.5) - width as f32 * 0.5;
            let off_y = (dialog.y + dialog.height * 0.5) - height as f32 * 0.5;
            assert!(off_x.abs() <= 0.5 && off_y.abs() <= 0.5, "{width}x{height}");
        }
    }

    #[test]
    fn a_narrow_screen_shrinks_the_dialog_rather_than_cutting_it() {
        // The margin is kept before the width is: a dialog that held its 420 on a 320px display
        // would hang off both edges, and the half of it that is off screen is the half nobody can
        // press.
        let wide = Modal::centered(1920, 1080, WIDTH, &BLOCKS);
        let narrow = Modal::centered(320, 1080, WIDTH, &BLOCKS);

        assert_eq!(wide.dialog.width, WIDTH);
        assert_eq!(narrow.dialog.width, 320.0 - MARGIN * 2.0);
        assert_eq!(narrow.dialog.x, MARGIN);

        // And a display too short for the content clamps the same way rather than growing past it.
        let short = Modal::centered(1920, 120, WIDTH, &BLOCKS);
        assert_eq!(short.dialog.height, 120.0 - MARGIN * 2.0);
        assert!(short.dialog.y >= MARGIN);
    }

    #[test]
    fn the_scrim_covers_the_whole_surface_and_takes_every_press_outside_the_dialog() {
        let modal = Modal::centered(800, 600, WIDTH, &BLOCKS);
        let scrim = modal.scrim_shape(&Theme::DEFAULT.palette);

        assert_eq!(scrim.bounds, Rect::new(0.0, 0.0, 800.0, 600.0));
        assert_eq!(scrim.radii, CornerRadii::all(0.0));
        assert_eq!(scrim.fill, Theme::DEFAULT.palette.scrim);

        let dialog = modal.dialog;
        assert!(!modal.dismisses(dialog.x + 1.0, dialog.y + 1.0));
        assert!(!modal.dismisses(
            dialog.x + dialog.width * 0.5,
            dialog.y + dialog.height * 0.5
        ));
        for (x, y) in [
            (1.0, 1.0),
            (799.0, 599.0),
            (dialog.x - 1.0, dialog.y + 1.0),
            (dialog.x + dialog.width * 0.5, dialog.y - 1.0),
            (
                dialog.x + dialog.width * 0.5,
                dialog.y + dialog.height + 1.0,
            ),
        ] {
            assert!(modal.dismisses(x, y), "({x}, {y}) did not reach the scrim");
        }
    }

    #[test]
    fn the_dialog_is_a_fill_and_nothing_else_on_every_shipped_palette() {
        let modal = Modal::centered(800, 600, WIDTH, &BLOCKS);
        for theme in crate::theme::Catalogue::built_in().themes() {
            let palette = theme.palette();
            let sheet = modal.dialog_shape(&palette);

            assert_eq!(sheet.radii, CornerRadii::all(RADIUS));
            assert_eq!(sheet.border, None, "{}", theme.key());
            // The role every panel in this shell is filled with, so a question does not read as a
            // second program's window opening over the first.
            assert_eq!(sheet.fill, palette.background, "{}", theme.key());
            // The sheet is opaque, or the panel behind it would read straight through the question.
            assert_eq!(sheet.fill.alpha, 1.0, "{}", theme.key());
            // And the scrim is not, or it would hide the screen instead of hushing it.
            assert!(Modal::scrim_color(&palette).alpha < 1.0, "{}", theme.key());
        }
    }

    #[test]
    fn blocks_stack_inside_the_padding_with_one_gap_between_them() {
        let modal = Modal::centered(1920, 1080, WIDTH, &BLOCKS);
        let content = modal.content();
        let bands: Vec<Rect> = (0..BLOCKS.len())
            .map(|index| modal.block(&BLOCKS, index))
            .collect();

        assert_eq!(content.x, modal.dialog.x + PADDING);
        assert_eq!(content.width, modal.dialog.width - PADDING * 2.0);
        assert_eq!(
            modal.dialog.height,
            Modal::content_height(&BLOCKS) + PADDING * 2.0
        );

        for (index, band) in bands.iter().enumerate() {
            assert_eq!(band.x, content.x);
            assert_eq!(band.width, content.width);
            assert_eq!(band.height, BLOCKS[index]);
        }
        for pair in bands.windows(2) {
            assert_eq!(pair[1].y - (pair[0].y + pair[0].height), GAP);
        }
        // The stack starts at the top of the content and ends at its bottom: no block is outside
        // the padding, and none of the padding is spent twice.
        assert_eq!(bands[0].y, content.y);
        let last = bands.last().expect("three blocks");
        assert_eq!(last.y + last.height, content.y + content.height);
    }

    #[test]
    fn a_trailing_row_packs_against_the_bands_end_in_reading_order() {
        let band = Rect::new(100.0, 40.0, 300.0, 28.0);
        let widths = [80.0, 120.0];
        let first = Modal::trailing_row(band, &widths, 0);
        let second = Modal::trailing_row(band, &widths, 1);

        assert_eq!(second.x + second.width, band.x + band.width);
        assert_eq!(first.x + first.width + GAP, second.x);
        assert_eq!(first.width, widths[0]);
        assert_eq!(second.width, widths[1]);
        assert_eq!(first.y, band.y);
        assert_eq!(first.height, band.height);
        assert!(first.x >= band.x, "the row overflowed its own band");
    }
}
