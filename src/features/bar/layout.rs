//! Pure status-bar geometry: where each module sits and what a press on it means.
//!
//! The bar owns no state and reads no clock. It is handed the workspaces of its own output, the
//! already-formatted time, and the indicator state, and it returns primitives and hit targets.

use super::model::{ModuleContent, ModuleId, ModuleReading, ModuleTint, Workspace, WorkspaceState};
use crate::theme::Palette;

/// Every color below names a role; the shades themselves live in [`crate::theme`].
use crate::shared::ui::{
    Color, CornerRadii, FontStack, IconGlyph, Rect, RoundedRect, Text, TextAlignment,
    TextConstraint, TextOverflow, TextStyle, role,
};

/// The bar claims this much of the screen edge. The islands are shorter than it: the difference
/// is the margin they float in, which is what lets the wallpaper read as continuous behind them.
/// The bar's inset from the screen, on each side.
///
/// Stated rather than derived, which is the inversion this type exists for. The height used to be
/// the number written down and the inset beneath the row fell out of it as a remainder — three
/// pixels nobody chose, against nine above. That was defensible while the bar was its islands and
/// nothing else: an island hanging from the screen's own edge sits closer to it than to the row's
/// far side. It stops being defensible the moment the bar paints a ground, because then the thing
/// hanging is one plate, and a plate hangs evenly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Edges {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

impl Edges {
    /// Nothing on any side, which is what the bar's own padding is until a file asks otherwise.
    pub(crate) const ZERO: Self = Self {
        top: 0.0,
        bottom: 0.0,
        left: 0.0,
        right: 0.0,
    };
}

/// The margin this shell draws when a file says nothing, which is not one answer.
///
/// Without a ground it is exactly what the bar has always drawn, remainder and all — the row
/// hangs from the screen edge and the deeper inset above is what makes it read that way. With a
/// ground the plate is what hangs, and it hangs evenly.
pub(crate) const fn standard_margin(ground: bool) -> Edges {
    if ground {
        Edges {
            top: EDGE_PADDING,
            bottom: EDGE_PADDING,
            left: EDGE_PADDING,
            right: EDGE_PADDING,
        }
    } else {
        Edges {
            top: EDGE_PADDING + HANG,
            bottom: HANG,
            left: EDGE_PADDING,
            right: EDGE_PADDING,
        }
    }
}

/// What the bar measures top to bottom, which is what its contents ask for.
///
/// A ground does not add to it. The bar's plate is the row it holds — the same height, painted
/// under it rather than around it — so turning one on changes what is drawn and not how much room
/// the bar takes. Both ways of hanging come to the same total: the islands hang nine above and
/// three below, a plate hangs six and six, and either is a row of thirty in a bar of forty-two.
///
/// The exclusive zone is this too: the bar reserves the room it actually occupies, margins
/// included, so a floating bar leaves a strip of wallpaper the windows below do not reach into.
pub(crate) fn bar_height(margin: Edges, padding: Edges) -> u32 {
    (margin.top + padding.top + ISLAND_HEIGHT + padding.bottom + margin.bottom).ceil() as u32
}

/// The hairline between an island and the bar's far side, which is what made the old inset
/// asymmetric. Not a step on the spacing scale — a seam between two surfaces.
const HANG: f32 = 3.0;

/// The bar's own inset, on the left, the right, and the top. Nothing at the bottom — an island
/// sits closer to the screen edge than to the window's, which is what makes the row read as
/// hanging from the top rather than as a band drawn across it.
const EDGE_PADDING: f32 = 6.0;
/// An island's height, and with it the ceiling on every radius the bar turns: a capsule is half
/// its own height, so [`Rounding`] derives that ceiling from the shape rather than from a second
/// constant that could drift from it.
const ISLAND_HEIGHT: f32 = 30.0;
/// How far the bar's corners are turned, on its own plate and on every plate that sits on it.
///
/// One number for both, because they are the same shape at two depths: a ground with square
/// corners under capsule islands reads as two designs sharing a bar. The pills inside a plate are
/// not part of it — they are a size down and a shape of their own, and the same absolute radius
/// on an eighteen-tall pill is not the same shape it is on a thirty-tall plate.
///
/// Clamped to half the height it is turning, which is what makes a capsule the ceiling rather
/// than a value somebody has to know: anything at or past it is fully round, so a number too big
/// is a capsule rather than a fault, and none can bend a corner back into the shape.
///
/// A number and nothing else. There was a word for the ceiling and it earned nothing the clamp
/// was not already doing — a second spelling for a value any large number already reaches, and
/// one more thing to be wrong about in a file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rounding(f32);

impl Rounding {
    /// A capsule, which is what this shell has always drawn.
    ///
    /// Derived from the height it turns rather than written down, so it stays a capsule if that
    /// height ever changes — which is what the radius constant it replaced was for.
    pub(crate) const CAPSULE: Self = Self(ISLAND_HEIGHT * 0.5);

    pub(crate) const fn new(radius: f32) -> Self {
        Self(radius)
    }

    /// The stored logical radius before clamping to a particular plate's height.
    pub(crate) const fn radius(self) -> f32 {
        self.0
    }

    /// The radius a shape of this height actually gets.
    fn of(self, height: f32) -> f32 {
        self.0.clamp(0.0, height * 0.5)
    }

    fn corners(self, height: f32) -> CornerRadii {
        CornerRadii::all(self.of(height))
    }
}

/// How far apart everything on the bar sits, which is the file's to say.
///
/// Five measures, because five is how many kinds of "between" the row actually has — and none of
/// them ever separates fewer than two things. A module with no reading has no reading gap, a
/// plate holding one module has no module gap, a lane of one plate has no seam: every gap here
/// exists only where both of its sides do, so setting one never invents space in a row that has
/// nothing to separate.
///
/// The three plate paddings are one measure and two offsets rather than three numbers. A plate
/// holding one short reading swims in a full run's air, so a solo plate carries six less; the
/// workspace pills are shorter than their plate, so theirs carries two less. Those relations are
/// this shell's design — a file says how much air, not how the kinds of plate relate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Spacing {
    /// Between two plates: the seam. Deliberately narrower than the padding inside one, so a gap
    /// reads as a seam between groups rather than as more of the same row.
    pub plate: f32,
    /// Between two modules sharing a plate. There is no plate between them to separate — they sit
    /// on one — so this is the whole separation. Two tray icons keep half of it: icon-only
    /// neighbours read as a set, not a list.
    pub module: f32,
    /// Between a module's mark and the reading beside it, and nothing at all for a module that is
    /// only a mark.
    pub reading: f32,
    /// Inside a plate holding a run of modules, each side.
    pub padding: f32,
    /// Between two workspace pills.
    pub pills: f32,
}

impl Spacing {
    /// The bar as this shell draws it when a file says nothing.
    pub(crate) const STANDARD: Self = Self {
        plate: 6.0,
        module: 12.0,
        reading: 6.0,
        padding: 18.0,
        pills: 4.0,
    };

    /// Inside a plate holding exactly one module: six less than a run's, floored at nothing.
    fn padding_solo(self) -> f32 {
        (self.padding - 6.0).max(0.0)
    }

    /// Inside the workspace pills' plate: two less than a run's, floored at nothing.
    fn padding_pills(self) -> f32 {
        (self.padding - 2.0).max(0.0)
    }

    /// Between two tray icons: half a module gap, because icons alone sit as a set.
    fn tray(self) -> f32 {
        self.module * 0.5
    }
}

const PILL_HEIGHT: f32 = 18.0;
/// The active workspace's pill grows rather than merely recoloring, so it reads as the one
/// you're on even at a glance. Capsule radius is always half the pill's own height — there is
/// no separate radius to keep in sync with it.
const PILL_ACTIVE_WIDTH_FACTOR: f32 = 2.0;
/// Every module is as tall as the island it sits in, so a run reads as one plate rather than as
/// a set of separately-sized controls stacked on a backing.
const MODULE_HEIGHT: f32 = ISLAND_HEIGHT;
/// Breathing room inside a module, on each side of its contents. Zero: a module no longer draws
/// a plate of its own, so its bounds are exactly its contents and the island supplies the room.
const MODULE_PADDING_X: f32 = 0.0;
/// The space a mark is given. Wide enough for the widest ink the icon font paints at the row's
/// size — a mark is composed into this box, and a box narrower than the shape would shrink that
/// one mark to fit while its neighbours stayed whole. A test holds it to that.
const MODULE_GLYPH_WIDTH: f32 = 20.0;
/// The two marks flanking the clock are drawn a size up, exactly as the reference sizes them:
/// they are the bar's only controls-without-readings, and the larger mark is what says so.
const FLANK_SLOT_WIDTH: f32 = 24.0;
const FLANK_GLYPH_SIZE: f32 = 24.0;
/// A tray icon's slot, matching the reference's own icon size.
const TRAY_ICON_SIZE: f32 = 24.0;
/// Logical pixels of clipping insurance a reading's paint box carries past its measured width.
///
/// In the box only, never in the layout: a reading is measured once at logical size and drawn
/// per output at that output's integer scale, and the rounding between the two can differ by a
/// hair — enough to ellipsize a value that plainly fits. This used to ride in the stored width
/// itself, which made every plate two pixels wider than the words on it: the module ended, the
/// plate went on, and a person saw air after the text that no measure of theirs explained. Paid
/// here instead, the worst case is ink reaching two pixels into the plate's own padding, which
/// twelve pixels of padding absorb without anything clipping or moving.
const READING_CLIP_SLACK: f32 = 2.0;

/// The width one value character is budgeted. Module readings are short and digit-dominated, so
/// a per-character budget places the row deterministically without a text measurement pass that
/// a pure layout has no rasterizer to run.
const MODULE_VALUE_CHAR_WIDTH: f32 = 7.5;
/// The narrowest a window title's words are drawn, in logical pixels.
///
/// The title is the one module whose length is somebody else's prose, so it is the one module
/// the row squeezes rather than drops: it takes every pixel its lane has left and the renderer
/// ellipsizes what does not fit. The floor is where squeezing stops being worth it — about
/// sixteen characters at the row's own budget, enough for an application's name and the start of
/// what it is showing. Under that the module is dropped like any other, because a mark beside a
/// lone ellipsis names no window.
const MIN_TITLE_WIDTH: f32 = MODULE_VALUE_CHAR_WIDTH * 16.0;
/// A hair shaved off the room a squeezed module is given, in logical pixels.
///
/// The row sizes a module against the room it has left and then asks whether it fits. A module
/// sized to exactly that room answers in floating point, where the same arithmetic run twice can
/// differ by an ulp — and the answer decides whether the title is drawn at all. A hundredth of a
/// pixel makes it arithmetic rather than luck, and nothing on this row is drawn that finely.
const SQUEEZE_SLACK: f32 = 0.01;
/// A small badge dot, not sized to match anything else — it only ever needs to read as "there is
/// something," never to be legible on its own.
const MODULE_BADGE_SIZE: f32 = 6.0;
/// Every module reading and glyph, at the reference bar's own text size.
const LABEL_SIZE: f32 = 16.0;
/// The number inside a workspace pill, which is smaller than every other label on the bar.
///
/// The pill is eighteen across at rest, and a body-sized number inside it leaves almost no ring
/// of colour around the digit — the shape stops reading as a pill and starts reading as a
/// number with a smudge behind it. The reference makes the same exception for the same slot.
const WORKSPACE_LABEL_SIZE: f32 = 12.0;
/// The budget for how far a baseline sits below its line box's center, as a share of the text's
/// size, until a paint has measured the real thing from the font.
///
/// A budget like the reading's per-character one, and for the same reason: this layout is pure
/// and cannot ask a font anything. What centering text actually needs is the font's own line —
/// ascent above the baseline, descent below, the box `align-items: center` centers — and the
/// renderer measures exactly that once per style and hands it in. This number only ever decides
/// a frame that nothing has measured yet.
const CAP_CENTER: f32 = 0.35;

/// The baseline that centers text of one size in a box of one height.
///
/// The offset is a share of the text's OWN size, not of the box's, so text drawn at another size
/// needs its own baseline to sit on the same center line as its neighbours. Every caller passes
/// the size it actually draws at — which is the entire reason this takes one — and the anchor
/// the font was measured to, or the budget when nothing has measured it yet.
fn centered_baseline(top: f32, height: f32, size: f32, anchor: Option<f32>) -> f32 {
    top + height * 0.5 + size * anchor.unwrap_or(CAP_CENTER)
}

/// How much an empty workspace's fill dims relative to an occupied one — the two share a hue and
/// are told apart only by this.
const PILL_EMPTY_ALPHA: f32 = 0.5;

/// Every colour a bar draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is chosen at run time now. Each
/// drawing site still reads a named field, exactly as it read a named constant before.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BarColors {
    /// The plate a run of controls floats on. The bar itself paints nothing — the wallpaper
    /// shows through everywhere an island is not — so this is the only ground the bar has.
    /// What the bar paints under everything, or nothing when the wallpaper shows through.
    pub(crate) ground: Option<Color>,
    island: Color,
    pill_focused: Color,
    pill_occupied: Color,
    /// An unoccupied workspace shares the occupied hue, dimmed — not a colour of its own, so it
    /// can never drift from what "occupied" already means everywhere else.
    pill_empty: Color,
    pill_urgent: Color,
    /// The same accent fills a workspace pill and tints a control's ink.
    hover: Color,
    text_primary: Color,
    text_on_focus: Color,
    /// A module that is present but switched off — a muted speaker, a powered-down radio, an
    /// empty bell. Drawn in the outline tone rather than the secondary text tone: "off" has to
    /// read at a glance as clearly dimmer than every reading around it, exactly as the
    /// reference paints its disabled modules.
    module_muted: Color,
    module_accent: Color,
    /// A connected radio, a charging battery: the strongest hue the shell has.
    module_engaged: Color,
    /// The deliberately gentle stance — the power profile that slows the machine on purpose.
    module_calm: Color,
    module_warning: Color,
    module_danger: Color,
    module_badge: Color,
}

impl BarColors {
    /// A plate is one rung above whatever it sits on.
    ///
    /// With no ground the plates sit on the wallpaper, and the theme's floor is what tells them
    /// apart from it. With a ground they sit on that floor, so the floor can no longer be their
    /// own colour — a strip of one tone, and every group a file spells out invisible inside it.
    /// They take the rung above, which is what the three surface rungs are for.
    pub(crate) const fn resolve(palette: &Palette, background: bool) -> Self {
        Self {
            ground: if background {
                Some(palette.background)
            } else {
                None
            },
            island: if background {
                palette.surface
            } else {
                palette.background
            },
            pill_focused: palette.primary,
            // The reference paints occupied pills in its `secondary` and hovers in its
            // `hover`; across the imported palettes those land in this theme's `warning` and
            // `secondary` slots respectively. Read the slots that hold the right colors, not
            // the ones that share a name.
            pill_occupied: palette.warning,
            pill_empty: palette.warning.multiplied_alpha(PILL_EMPTY_ALPHA),
            pill_urgent: palette.danger,
            hover: role::under_pointer(palette),
            text_primary: palette.text,
            text_on_focus: role::on_accent_fill(palette),
            module_muted: palette.border,
            module_accent: palette.info,
            module_engaged: palette.primary,
            module_calm: palette.secondary,
            module_warning: palette.warning,
            module_danger: palette.danger,
            module_badge: palette.danger,
        }
    }
}

/// Everything one bar draws for a frame, already scaled to physical pixels.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct BarScene<'a> {
    pub shapes: Vec<RoundedRect>,
    pub text: Vec<Text<'a>>,
    /// Every mark on the row. Composed into a box rather than set from a baseline like the
    /// readings beside them: a mark is a shape, not a letter — it has no cap height to be lined
    /// up on, and the renderer is the only thing that knows what its ink actually fills.
    pub icon_glyphs: Vec<IconGlyph<'a>>,
    /// Glyph slots a module asked to have filled with a bitmap, named by the module that owns
    /// each one. The host matches them back to the pixels it already holds.
    pub bitmap_slots: Vec<(ModuleId, Rect)>,
}

/// What a press on a bar means. The reducer decides the effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarIntent {
    ActivateWorkspace(i32),
    /// A right-side module was pressed. The layout reports only which one; what that press does
    /// is the runtime's decision, which is why no module's behavior appears in this file.
    ActivateModule(ModuleId),
}

/// Which control the pointer sits over, for hover feedback.
///
/// A module is named by its identity and a pill by its position, because that is what each one
/// actually has: module ids are unique across both clusters, so an identity survives the row
/// being reordered or a neighbour disappearing, while workspaces repeat no such thing and are
/// only ever "the third pill".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarZone {
    Module(ModuleId),
    WorkspacePill(usize),
}

/// The three module lanes a bar draws, in each lane's own reading order.
///
/// Bundled rather than passed as three slices so a caller cannot silently swap them, and so the
/// scene, hit-test, and hover paths all take exactly the same thing.
///
/// Three lists of the same kind. The center used to be a pair either side of a clock the layout
/// carried itself, which is what made the time the one module a lane could not move.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BarModules<'a> {
    /// Sits after the workspace pills and grows rightward.
    pub left: &'a [ModuleContent],
    /// Centered on the bar itself, so it stays put as workspaces come and go.
    pub center: &'a [ModuleContent],
    /// Anchored to the bar's right edge and grows leftward.
    pub right: &'a [ModuleContent],
}

/// Everything a file says about the bar's own shape.
///
/// One value rather than three fields read separately. A frame builds its geometry outside the
/// borrow it takes on its surface, so it cannot go through the runtime's own accessor and copies
/// what it needs by hand — three copies are three chances to leave one behind, and leaving one
/// behind is a bar drawn with half the file it was given.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BarShape {
    pub margin: Edges,
    /// How far apart everything on the bar sits.
    pub spacing: Spacing,
    /// How far the bar holds its row in from its own edge, on each side.
    ///
    /// The inside of the box the margin is outside of. Nothing on any side until a file asks,
    /// which is what keeps the row exactly where it has always been.
    pub padding: Edges,
    pub rounding: Rounding,
    /// Whether the bar paints a plate of its own under the islands.
    ///
    /// Off is what this shell has always drawn: islands floating on whatever is behind them. On
    /// is one strip, and the plates move a rung up so the groups a file spells out stay legible —
    /// a plate is one rung above whatever it sits on, and with a ground beneath it that is no
    /// longer the wallpaper. This is the one answer: `background` in the file writes here.
    pub ground: bool,
}

impl BarShape {
    /// The bar as this shell draws it when a file says nothing.
    pub(crate) const fn standard() -> Self {
        Self {
            margin: standard_margin(false),
            spacing: Spacing::STANDARD,
            padding: Edges::ZERO,
            rounding: Rounding::CAPSULE,
            ground: false,
        }
    }
}

/// Bar geometry for one output width, in logical surface coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BarLayout {
    width: f32,
    shape: BarShape,
    /// Where the font's baseline sits below its line's center, per unit of size.
    ///
    /// A measurement, not configuration — which is why it is not on [`BarShape`]. The renderer
    /// measures it once per style, the way it measures a reading's width, and the layout carries
    /// it the way it once carried the clock's measured text.
    text_anchor: Option<f32>,
}

impl BarLayout {
    /// The bar as this shell draws it when a file says nothing.
    ///
    /// Only tests reach for it. Every production path builds its geometry from the file, through
    /// the runtime's one `bar_layout`, so a shell that answered to this in a frame would be a
    /// shell ignoring what it was told.
    #[cfg(test)]
    pub(crate) const fn new(width: f32) -> Self {
        Self::sized(width, BarShape::standard())
    }

    pub(crate) const fn sized(width: f32, shape: BarShape) -> Self {
        Self {
            width,
            shape,
            text_anchor: None,
        }
    }

    /// The same layout with the font's measured line anchor, when a paint has taken one.
    pub(crate) const fn with_text_anchor(mut self, anchor: Option<f32>) -> Self {
        self.text_anchor = anchor;
        self
    }

    fn spacing(self) -> Spacing {
        self.shape.spacing
    }

    /// Where the islands begin, which is the margin and nothing else.
    ///
    /// A ground is under the row rather than around it: none of the row's height, and none of its
    /// width either. Every edge of the plate at each end lands on the ground's own, which is what
    /// makes the two read as one shape in two tones rather than as a plate with a band of
    /// something else showing around it.
    fn island_top(self) -> f32 {
        self.shape.margin.top + self.shape.padding.top
    }

    fn content_left(self) -> f32 {
        self.shape.margin.left + self.shape.padding.left
    }

    fn content_right(self) -> f32 {
        self.width - self.shape.margin.right - self.shape.padding.right
    }

    /// The bar's own plate as it is actually painted, with any end a plate already caps left to
    /// that plate.
    ///
    /// Two shapes with the same outline in two colours do not composite to the one on top. A
    /// smoothed edge is a coverage, and drawing a cap on its own twin adds the two: at half
    /// coverage the pixel comes out three-quarters opaque instead of half, and its colour a
    /// mixture of both tones. That is up to nine tenths too much edge, and it is what a person
    /// sees as a flaw at the two ends of the bar and nowhere else.
    ///
    /// So each end is painted once. Where a plate already reaches an end, the ground stops a
    /// radius short of it with that corner squared — under the plate's own opaque middle, where
    /// nothing of it can be seen — and the plate's cap is the only cap there. Where no plate
    /// reaches, the ground keeps its own.
    fn ground_plate(self, plates: &[Rect], fill: Color) -> RoundedRect {
        let bounds = self.bar_box();
        let (near, far) = (bounds.x, bounds.x + bounds.width);
        let radius = self.shape.rounding.of(bounds.height);
        let capped_near = plates.iter().any(|plate| plate.x <= near);
        let capped_far = plates.iter().any(|plate| plate.x + plate.width >= far);

        let left = if capped_near { radius } else { 0.0 };
        let right = if capped_far { radius } else { 0.0 };
        let radii = CornerRadii {
            top_left: if capped_near { 0.0 } else { radius },
            bottom_left: if capped_near { 0.0 } else { radius },
            top_right: if capped_far { 0.0 } else { radius },
            bottom_right: if capped_far { 0.0 } else { radius },
        };
        RoundedRect::new(
            Rect::new(
                bounds.x + left,
                bounds.y,
                bounds.width - left - right,
                bounds.height,
            ),
            radii,
            fill,
        )
    }

    /// The bar's own box, whether or not it paints one.
    ///
    /// Derived from the same margin the islands are placed against, so the plate and what sits on
    /// it cannot disagree about where the bar begins.
    ///
    /// Public because it is what everything else the shell opens is placed against. A panel or a
    /// column lining up with the screen's edge lines up with nothing a person can see; lining up
    /// with this lines it up with the bar, which is the thing it belongs to and the thing that
    /// moves when a file moves it.
    pub(crate) fn bar_box(self) -> Rect {
        let padding = self.shape.padding;
        Rect::new(
            self.shape.margin.left,
            self.shape.margin.top,
            self.width - self.shape.margin.left - self.shape.margin.right,
            padding.top + ISLAND_HEIGHT + padding.bottom,
        )
    }

    /// What the center lane occupies, its plates' padding and the seams between them included.
    ///
    /// Derived from the modules the caller handed over rather than remembered on the layout. It
    /// was remembered once, and a layout built without them placed its center as though it were
    /// empty while the geometry placed real modules there — two answers to one question, which is
    /// exactly what a caller cannot check.
    ///
    /// Walked the same way [`Self::center_row`] walks it, and a test holds the two together: the
    /// width is what the row it produces actually spans, or the clusters stop against an edge
    /// nothing is drawn at.
    fn center_width(shape: BarShape, modules: BarModules<'_>) -> f32 {
        let spacing = shape.spacing;
        let mut span = 0.0;
        for run in runs(modules.center) {
            span += spacing.slice_padding(run) * 2.0 + spacing.row_width(run) + spacing.plate;
        }
        // The seam belongs between two runs, never past the last one.
        (span - spacing.plate).max(0.0)
    }

    /// Where the center begins, which is what the left cluster and the pills stop against.
    ///
    /// The center is centered on the bar itself and not on the space left over by its neighbours,
    /// so it stays put as workspaces appear and disappear.
    fn center_left(self, modules: BarModules<'_>) -> f32 {
        (self.width - Self::center_width(self.shape, modules)) * 0.5
    }

    /// The right-side module row, placed right to left so the last module in the slice ends at
    /// the bar's right edge and the row grows leftward as modules appear.
    ///
    /// A module that would reach back past the clock is dropped rather than drawn underneath it,
    /// and dropping proceeds leftward — the modules nearest the edge survive a narrow bar, which
    /// keeps a module's position stable as its neighbours come and go.
    ///
    /// The rightmost module is the one exception and is always placed, however narrow the bar
    /// gets. It is the notification indicator, and reaching the center is the whole reason the
    /// bar exists: an unreachable indicator is a worse failure than one drawn tight against the
    /// clock on a display nobody has.
    /// Dropping stays per module even though modules now share a plate. The island is derived
    /// from whatever survived rather than reserved up front, so a run that loses its leftmost
    /// readings gets a shorter plate instead of the row losing the whole group at once.
    fn right_row<'a>(self, modules: BarModules<'a>) -> Vec<ModuleGeometry<'a>> {
        // The row stops against the center's own far edge, whatever the center holds.
        let limit = self.center_left(modules)
            + Self::center_width(self.shape, modules)
            + self.spacing().plate;
        let modules = modules.right;
        let mut right = self.content_right();
        let mut placed = Vec::new();
        for run in runs(modules).into_iter().rev() {
            let padding = self.spacing().slice_padding(run);
            let mut x = right - padding;
            let mut placed_here = 0;
            let mut neighbour: Option<&ModuleContent> = None;
            for (index, module) in run.iter().enumerate().rev() {
                if let Some(neighbour) = neighbour {
                    x -= self.spacing().gap_between(module, neighbour);
                }
                // Placed from this end: everything left of this module is still waiting for room.
                let reserved = self.spacing().reserved_for(
                    &run[..index],
                    index.checked_sub(1).map(|before| (&run[before], module)),
                );
                let width =
                    self.spacing()
                        .module_width_within(module, x - limit - padding, reserved);
                if x - width < limit + padding && !placed.is_empty() {
                    break;
                }
                placed.push(ModuleGeometry {
                    bounds: Rect::new(x - width, self.island_top(), width, MODULE_HEIGHT),
                    module,
                });
                x -= width;
                neighbour = Some(module);
                placed_here += 1;
            }
            if placed_here == 0 {
                break;
            }
            // From the leftmost survivor out past this island's own padding and the seam to the
            // next one.
            right = x - padding - self.spacing().plate;
        }
        // Rebuilt left to right so the row is drawn in the slice's own reading order.
        placed.sort_by(|left, right| left.bounds.x.total_cmp(&right.bounds.x));
        placed
    }

    /// The left cluster, starting after the workspace pills and growing rightward.
    ///
    /// It follows the pills rather than claiming a fixed offset, so the two never collide however
    /// many workspaces exist. A module that would reach the clock is dropped, and unlike the
    /// right cluster nothing here is exempt: these are readings, and a reading nobody can see is
    /// only a missing number, not an unreachable control.
    fn left_row<'a>(self, modules: BarModules<'a>) -> Vec<ModuleGeometry<'a>> {
        // Stops against the center's own near edge, exactly as the right row does on its side.
        let limit = self.center_left(modules) - self.spacing().plate;
        let mut left = self.content_left();
        let modules = modules.left;
        let mut placed = Vec::new();
        for run in runs(modules) {
            let padding = self.spacing().slice_padding(run);
            let mut x = left + padding;
            let mut placed_here = 0;
            let mut neighbour: Option<&ModuleContent> = None;
            for (index, module) in run.iter().enumerate() {
                if let Some(neighbour) = neighbour {
                    x += self.spacing().gap_between(neighbour, module);
                }
                // Only the pills and the title answer to the room; everything else is dropped
                // whole below. What the title may take is bounded by the modules after it.
                let reserved = self.spacing().reserved_for(
                    &run[index + 1..],
                    run.get(index + 1).map(|after| (module, after)),
                );
                let width =
                    self.spacing()
                        .module_width_within(module, limit - padding - x, reserved);
                if x + width > limit - padding {
                    break;
                }
                placed.push(ModuleGeometry {
                    bounds: Rect::new(x, self.island_top(), width, MODULE_HEIGHT),
                    module,
                });
                x += width;
                neighbour = Some(module);
                placed_here += 1;
            }
            if placed_here == 0 {
                break;
            }
            // From the rightmost survivor out past this island's own padding and the seam to
            // the next one.
            left = x + padding + self.spacing().plate;
        }
        placed
    }

    /// The center lane, laid left to right from where the center begins.
    ///
    /// Nothing is dropped here. The center is what the other two stop against, so a module it let
    /// go would move the edge they measure themselves from — the crowding belongs on the clusters,
    /// which already drop from the inside out.
    fn center_row<'a>(self, modules: BarModules<'a>) -> Vec<ModuleGeometry<'a>> {
        let mut placed = Vec::with_capacity(modules.center.len());
        let mut x = self.center_left(modules);
        for run in runs(modules.center) {
            let padding = self.spacing().slice_padding(run);
            x += padding;
            for (index, module) in run.iter().enumerate() {
                if index > 0 {
                    x += self.spacing().gap_between(&run[index - 1], module);
                }
                // The center is the anchor the clusters stop against, so nothing here is
                // crowded and every module gets the room it asks for.
                let width = self.spacing().module_width(module);
                placed.push(ModuleGeometry {
                    bounds: Rect::new(x, self.island_top(), width, MODULE_HEIGHT),
                    module,
                });
                x += width;
            }
            x += padding + self.spacing().plate;
        }
        placed
    }

    /// The pills, laid out inside the module the lane placed for them.
    ///
    /// Derived from that module's own bounds rather than from an edge of the bar, because the
    /// workspaces go wherever a lane names them now. The width was already decided when the row
    /// placed it — a lane too narrow got a shorter module — so what is left here is only where
    /// each pill sits inside the room that module was given.
    ///
    /// The active pill is wider than the rest, so — unlike a fixed grid — a pill's position
    /// cannot be derived from its index alone; `scene`, `hit`, and `hover` all call this once and
    /// share the result, so the three can never disagree about where a pill actually sits.
    fn visible_pills<'a>(self, modules: BarModules<'a>) -> Vec<PillGeometry<'a>> {
        let Some(placed) = self.workspaces_geometry(modules) else {
            return Vec::new();
        };
        let limit = placed.bounds.x + placed.bounds.width;
        let mut x = placed.bounds.x;
        let mut pills = Vec::new();
        for workspace in &placed.module.pills {
            let width = pill_width(workspace);
            if x + width > limit + 0.001 {
                break;
            }
            pills.push(PillGeometry {
                bounds: Rect::new(
                    x,
                    placed.bounds.y + (MODULE_HEIGHT - PILL_HEIGHT) * 0.5,
                    width,
                    PILL_HEIGHT,
                ),
                workspace,
            });
            x += width + self.spacing().pills;
        }
        pills
    }

    /// Where the lane put the workspaces, whichever lane that was.
    fn workspaces_geometry<'a>(self, modules: BarModules<'a>) -> Option<ModuleGeometry<'a>> {
        self.left_row(modules)
            .into_iter()
            .chain(self.center_row(modules))
            .chain(self.right_row(modules))
            .find(|placed| placed.module.id == ModuleId::Workspaces)
    }

    /// `hover` names at most one control. Urgent workspaces keep their alert
    /// color; other pills change fill and interactive modules change ink, except the tray's.
    ///
    /// `labels` is caller-owned scratch storage for this frame's pill text: an owned `id`
    /// formats into a `String` with nothing long-lived enough to borrow from, so every visible
    /// label is written here first and the scene's own text borrows from this buffer instead.
    pub(crate) fn scene<'a>(
        self,
        modules: BarModules<'a>,
        hover: Option<BarZone>,
        factor: f32,
        labels: &'a mut Vec<String>,
        colors: BarColors,
    ) -> BarScene<'a> {
        let pills = self.visible_pills(modules);
        labels.clear();
        labels.extend(pills.iter().map(|pill| pill.workspace.id.to_string()));

        let left_row = self.left_row(modules);
        let center_row = self.center_row(modules);
        let right_row = self.right_row(modules);

        let mut shapes = Vec::with_capacity(4 + pills.len());
        let mut icon_glyphs: Vec<IconGlyph<'_>> = Vec::new();
        let mut text = Vec::with_capacity(1 + pills.len());
        let mut bitmap_slots = Vec::new();

        let plates: Vec<Rect> = module_islands(self.spacing(), &left_row)
            .into_iter()
            .chain(module_islands(self.spacing(), &center_row))
            .chain(module_islands(self.spacing(), &right_row))
            .collect();

        // The bar's own plate under everything, when it has one. A plate like any other: held in
        // from the screen by the margin on all four sides, and rounded, so the wallpaper reads
        // around it and the bar reads as floating on it. Drawn edge to edge and square it would
        // be a band painted across the screen, which is the one thing a floating bar is not.
        shapes.extend(
            colors
                .ground
                .map(|fill| self.ground_plate(&plates, fill).scaled(factor)),
        );

        // Then every plate, so nothing that sits on one can be painted under it. With no ground
        // the bar contributes no shape at all: what is not an island is the wallpaper.
        shapes.extend(plates.iter().map(|&bounds| {
            RoundedRect::new(
                bounds,
                self.shape.rounding.corners(bounds.height),
                colors.island,
            )
            .scaled(factor)
        }));

        for (index, pill) in pills.iter().enumerate() {
            let state = WorkspaceState::resolve(
                pill.workspace.focused,
                pill.workspace.output_focused,
                pill.workspace.urgent,
                pill.workspace.windows,
            );
            let hovered = hover == Some(BarZone::WorkspacePill(index));
            // Urgent stays urgent under the pointer: hovering an alert must not hide it.
            let fill = if hovered && state != WorkspaceState::Urgent {
                colors.hover
            } else {
                match state {
                    WorkspaceState::Active => colors.pill_focused,
                    WorkspaceState::Urgent => colors.pill_urgent,
                    WorkspaceState::Occupied => colors.pill_occupied,
                    WorkspaceState::Empty => colors.pill_empty,
                }
            };
            shapes.push(
                RoundedRect::new(pill.bounds, CornerRadii::all(PILL_HEIGHT * 0.5), fill)
                    .scaled(factor),
            );
            // Every pill fill is a strong, saturated tone — hover included — so the label reads
            // the same dark color no matter what state or hover put behind it. Only the fill
            // carries state; the number itself never changes color.
            text.push(label(
                &labels[index],
                (
                    pill.bounds.x,
                    centered_baseline(
                        pill.bounds.y,
                        PILL_HEIGHT,
                        WORKSPACE_LABEL_SIZE,
                        self.text_anchor,
                    ),
                ),
                bar_text_style(
                    WORKSPACE_LABEL_SIZE,
                    colors.text_on_focus,
                    crate::shared::ui::FontWeight::Semibold,
                ),
                pill.bounds.width,
                TextAlignment::Center,
                factor,
            ));
        }

        // All three lanes draw through the same code, so a module cannot look different for
        // where it sits. The time used to be the exception, drawn here by hand.
        for placed in left_row
            .iter()
            .chain(center_row.iter())
            .chain(right_row.iter())
        {
            draw_module(
                Paint {
                    spacing: self.spacing(),
                    factor,
                    colors,
                    hovered: hover == Some(BarZone::Module(placed.module.id))
                        && placed.module.id.is_control(),
                    text_anchor: self.text_anchor,
                },
                placed,
                &mut shapes,
                &mut text,
                &mut icon_glyphs,
                &mut bitmap_slots,
            );
        }

        BarScene {
            shapes,
            text,
            icon_glyphs,
            bitmap_slots,
        }
    }

    /// Resolves a press. Bar space that is not a control stays inert.
    /// The pills are asked first, because they sit inside a module of their own and a module
    /// walk that reached the workspaces would swallow every press meant for a pill.
    pub(crate) fn hit(self, x: f32, y: f32, modules: BarModules<'_>) -> Option<BarIntent> {
        if let Some(pill) = self
            .visible_pills(modules)
            .iter()
            .find(|pill| pill.bounds.contains(x, y))
        {
            return Some(BarIntent::ActivateWorkspace(pill.workspace.id));
        }
        self.module_at(x, y, modules).map(BarIntent::ActivateModule)
    }

    /// The control under a point, mirroring [`Self::hit`] exactly. Bar space that is not a
    /// control stays inert here too.
    pub(crate) fn hover(self, x: f32, y: f32, modules: BarModules<'_>) -> Option<BarZone> {
        if let Some((index, _)) = self
            .visible_pills(modules)
            .iter()
            .enumerate()
            .find(|(_, pill)| pill.bounds.contains(x, y))
        {
            return Some(BarZone::WorkspacePill(index));
        }
        self.module_at(x, y, modules).map(BarZone::Module)
    }

    /// The module under a point, across both clusters. Shared by press and hover so the two can
    /// never resolve a point to different modules.
    fn module_at(self, x: f32, y: f32, modules: BarModules<'_>) -> Option<ModuleId> {
        self.module_geometry_at(x, y, modules).map(|(id, _)| id)
    }

    /// The module under a point together with where it is drawn.
    ///
    /// The bounds are what lets something opened by a module appear under that module rather than
    /// in the middle of the screen. Resolved here rather than by the caller re-deriving the row,
    /// so the thing that opens and the thing that was pressed can never disagree about which
    /// module they mean.
    pub(crate) fn module_geometry_at(
        self,
        x: f32,
        y: f32,
        modules: BarModules<'_>,
    ) -> Option<(ModuleId, Rect)> {
        self.left_row(modules)
            .iter()
            .chain(self.center_row(modules).iter())
            .chain(self.right_row(modules).iter())
            // The workspaces module is its pills. A point inside it that is not on one is the
            // plate around them, as inert as the padding of any other island — and reported as a
            // module it would have swallowed every press meant for a pill.
            .filter(|placed| placed.module.id != ModuleId::Workspaces)
            .find(|placed| placed.bounds.contains(x, y))
            .map(|placed| (placed.module.id, placed.bounds))
    }
}

/// One module's drawn bounds and the content behind it, computed together so the scene,
/// hit-test, and hover paths can never disagree about where a module actually sits.
struct ModuleGeometry<'a> {
    bounds: Rect,
    module: &'a ModuleContent,
}

/// A cluster's modules split into the runs that each share one plate.
fn runs(modules: &[ModuleContent]) -> Vec<&[ModuleContent]> {
    let mut runs = Vec::new();
    let mut start = 0;
    for (index, module) in modules.iter().enumerate() {
        if index > start && breaks_run(&modules[index - 1], module) {
            runs.push(&modules[start..index]);
            start = index;
        }
    }
    if start < modules.len() {
        runs.push(&modules[start..]);
    }
    runs
}

/// Where one run of modules ends and the next begins.
///
/// A run breaks when a module opens an island of its own, and wherever plated and unplated
/// modules meet — a plate cannot stretch under something that is not meant to have one.
fn breaks_run(previous: &ModuleContent, next: &ModuleContent) -> bool {
    let pills = |module: &ModuleContent| module.id == ModuleId::Workspaces;
    next.opens_plate
        || previous.plated != next.plated
        // The pills keep a plate of their own, at both ends. It is padded for them rather than
        // for a reading, and it is the edge the cluster after it follows — a reading sharing it
        // would start inside padding that belongs to the pills.
        || pills(previous) != pills(next)
}

impl Spacing {
    /// What one run's plate keeps around its contents.
    ///
    /// Taken from what the run begins with and how long it is, rather than from the slice,
    /// because the plates are derived from a row of placed geometry and the placers walk a row of
    /// content. Those were two copies of this rule and they had already drifted: the plate under
    /// the pills was drawn with the padding of a lone reading while the row placed them with
    /// their own.
    fn run_padding(self, first: &ModuleContent, len: usize) -> f32 {
        // Nothing to pad when there is no plate: the run's own gaps are the whole separation.
        if !first.plated {
            return 0.0;
        }
        // The pills' plate and a lone module's each keep their own offset from the run's air —
        // relations this shell decided once, whatever the file makes the air itself.
        if first.id == ModuleId::Workspaces {
            return self.padding_pills();
        }
        if len == 1 {
            self.padding_solo()
        } else {
            self.padding
        }
    }

    /// The same answer for a run the caller holds as content.
    fn slice_padding(self, run: &[ModuleContent]) -> f32 {
        run.first()
            .map_or(0.0, |first| self.run_padding(first, run.len()))
    }
}

/// The plates under one cluster, derived from the modules already placed on them.
///
/// Read back out of the placed row rather than remembered from placing it, so a plate cannot
/// end up describing a run the row no longer holds — a module dropped for want of room takes
/// its share of the island with it.
fn module_islands(spacing: Spacing, placed: &[ModuleGeometry<'_>]) -> Vec<Rect> {
    let mut islands = Vec::new();
    let mut start = 0;
    for index in 1..=placed.len() {
        if index < placed.len() && !breaks_run(placed[index - 1].module, placed[index].module) {
            continue;
        }
        let run = &placed[start..index];
        let (Some(first), Some(last)) = (run.first(), run.last()) else {
            continue;
        };
        // A run that floats free draws nothing. It is in the row and spaced by it; it simply has
        // no ground of its own.
        if !first.module.plated {
            start = index;
            continue;
        }
        let padding = spacing.run_padding(first.module, run.len());
        let left = first.bounds.x - padding;
        let right = last.bounds.x + last.bounds.width + padding;
        // Taken from the row it was placed on rather than from a constant: the plate and the
        // modules on it are then one answer, whatever inset the bar was drawn with.
        islands.push(Rect::new(left, first.bounds.y, right - left, ISLAND_HEIGHT));
        start = index;
    }
    islands
}

/// Paint for a module's glyph, optional readings and badge.
#[derive(Clone, Copy)]
struct Paint {
    spacing: Spacing,
    factor: f32,
    colors: BarColors,
    hovered: bool,
    /// Where this font's baseline sits below its line's center, per unit of size — measured, or
    /// nothing while the budget stands.
    text_anchor: Option<f32>,
}

fn draw_module<'a>(
    paint: Paint,
    placed: &ModuleGeometry<'a>,
    shapes: &mut Vec<RoundedRect>,
    text: &mut Vec<Text<'a>>,
    icon_glyphs: &mut Vec<IconGlyph<'a>>,
    bitmap_slots: &mut Vec<(ModuleId, Rect)>,
) {
    let Paint {
        spacing,
        factor,
        colors,
        hovered,
        text_anchor: _,
    } = paint;
    // The pills are placed, plated, measured and hit-tested as this module; what they are not is
    // a glyph and a reading, so they are painted by the one loop that knows a workspace's state
    // colours and its label. Nothing to draw here, and an empty mark would be pushed otherwise.
    if placed.module.id == ModuleId::Workspaces {
        return;
    }
    let bounds = placed.bounds;
    // A slot only for a mark that is actually drawn — the same rule the width was measured by,
    // or the paint and the placement would disagree about where the readings start.
    let drawn = placed.module.bitmap_slot || !placed.module.glyph.is_empty();
    let slot = if drawn {
        glyph_slot_width(placed.module)
    } else {
        0.0
    };
    let baseline_y = centered_baseline(bounds.y, MODULE_HEIGHT, LABEL_SIZE, paint.text_anchor);
    let glyph_slot = Rect::new(
        bounds.x + MODULE_PADDING_X,
        bounds.y + (MODULE_HEIGHT - slot) * 0.5,
        slot,
        slot,
    );
    // Artwork belongs to the application that published it and may say something in its own
    // colors, so the pointer never recolors it. A tray item without any stays as still as the
    // icons beside it.
    let hovered = hovered && !matches!(placed.module.id, ModuleId::Tray(_));
    let ink = |tint| {
        let resting = tint_color(tint, colors);
        // Performance uses the danger hue as a profile, not as an alert.
        let alert = matches!(tint, ModuleTint::Warning | ModuleTint::Danger)
            && placed.module.id != ModuleId::PowerProfile;
        if !hovered || alert {
            resting
        } else if resting == colors.hover {
            // Power saver already wears the pointer accent.
            colors.text_primary
        } else {
            colors.hover
        }
    };
    if placed.module.bitmap_slot {
        // Reported unscaled: the host scales it alongside every other icon it draws, using the
        // same factor, so a tray icon cannot end up sized differently from the rest.
        bitmap_slots.push((placed.module.id, glyph_slot));
    } else if drawn {
        icon_glyphs.push(mark(
            placed.module.glyph,
            glyph_slot,
            glyph_size(placed.module),
            ink(placed.module.tint),
            factor,
        ));
    }

    let mut x = bounds.x + MODULE_PADDING_X + slot;
    // Where the readings must end, which is the module's own edge. Every module but one was
    // placed at exactly the width its readings measure, so this changes nothing for them; the
    // title is the one the row squeezes, and its words are cut against this box.
    let edge = bounds.x + bounds.width - MODULE_PADDING_X;
    for (index, reading) in placed.module.readings.iter().enumerate() {
        // The gap belongs to the mark, not to the run of readings: it is what holds a mark and
        // the reading it belongs to apart. Two readings running on are two words, and what goes
        // between two words is a space — which the reading carries in its own text, where the
        // font measures it along with everything else. No mark, no gap: the readings start at
        // the module's own edge, exactly as the width was measured.
        if index == 0 && drawn {
            x += spacing.reading;
        }
        let measured = reading_width(reading);
        let room = (edge - x).max(0.0);
        let width = measured.min(room);
        // The insurance rides in the paint box alone; the row reserved exactly `width`. A
        // reading the row squeezed gets none of it: it is being cut on purpose, so it has
        // nothing to lose to an output's rounding, and two pixels past its box would be ink
        // outside the plate rather than inside the padding.
        let box_width = if measured > room {
            room
        } else {
            measured + READING_CLIP_SLACK
        };
        text.push(label(
            &reading.text,
            (x, baseline_y),
            bar_text_style(LABEL_SIZE, ink(reading.tint), reading.weight),
            box_width,
            TextAlignment::Start,
            factor,
        ));
        x += width;
    }

    // A badge is for something genuinely unread. Every other state a module can be in is already
    // carried by its glyph and tint, which is why nothing else sets one. Anchored to the glyph's
    // own top-right corner rather than to the plate's: the dot annotates the bell, and one placed
    // against the plate edge floats above the mark it is annotating with the plate's own padding
    // between them.
    if placed.module.badge {
        shapes.push(
            RoundedRect::new(
                Rect::new(
                    glyph_slot.x + glyph_slot.width - MODULE_BADGE_SIZE,
                    glyph_slot.y,
                    MODULE_BADGE_SIZE,
                    MODULE_BADGE_SIZE,
                ),
                CornerRadii::all(MODULE_BADGE_SIZE * 0.5),
                colors.module_badge,
            )
            .scaled(factor),
        );
    }
}

/// The box a module's mark is composed into: tray icons and the clock's flanking controls are
/// drawn a size up, exactly as the reference sizes them, and every reading's mark shares one box.
///
/// One box whatever the mark is spelled with. A mark drawn from two glyphs is still one mark and
/// still paints one shape — throughput's pair of arrows measures no wider than the widest single
/// mark on the row — and giving it a box per glyph only centered that shape in twice the room it
/// needed, holding it half a slot away from the reading it belongs to.
fn glyph_slot_width(module: &ModuleContent) -> f32 {
    if module.bitmap_slot {
        TRAY_ICON_SIZE
    } else if matches!(
        module.id,
        ModuleId::ControlCenter | ModuleId::PowerProfile | ModuleId::WindowTitle
    ) {
        // The marks drawn a size up keep their stated slot: it is the size that says what they
        // are. The window's mark joins the pair because a title is prose, and prose beside a
        // reading-sized mark read as one more reading — the larger mark is what says "this names
        // a window, it measures nothing".
        FLANK_SLOT_WIDTH
    } else {
        MODULE_GLYPH_WIDTH
    }
}

/// The pixel size the mark is drawn at, following its slot.
fn glyph_size(module: &ModuleContent) -> f32 {
    if matches!(
        module.id,
        ModuleId::ControlCenter | ModuleId::PowerProfile | ModuleId::WindowTitle
    ) {
        FLANK_GLYPH_SIZE
    } else {
        LABEL_SIZE
    }
}

/// The horizontal space one reading is given: the width the renderer measured for it when one
/// has, and the per-character budget until then. The budget is only a bootstrap — an estimate
/// cut against a real font truncates real readings, which is exactly what happened when it was
/// the only source.
fn reading_width(reading: &ModuleReading) -> f32 {
    reading
        .width
        .unwrap_or_else(|| reading.text.chars().count() as f32 * MODULE_VALUE_CHAR_WIDTH)
}

impl Spacing {
    /// The distance between two neighbouring modules. Tray icons pack tighter between themselves,
    /// exactly as the reference spaces them; every other pair keeps the plate's own gap.
    fn gap_between(self, left: &ModuleContent, right: &ModuleContent) -> f32 {
        if matches!(left.id, ModuleId::Tray(_)) && matches!(right.id, ModuleId::Tray(_)) {
            self.tray()
        } else {
            self.module
        }
    }

    /// What a row of modules measures, its own gaps included.
    fn row_width(self, modules: &[ModuleContent]) -> f32 {
        modules
            .windows(2)
            .map(|pair| self.gap_between(&pair[0], &pair[1]))
            .sum::<f32>()
            + modules
                .iter()
                .map(|module| self.module_width(module))
                .sum::<f32>()
    }

    /// What a module measures with all the room it wants, which is every module but one.
    fn module_width(self, module: &ModuleContent) -> f32 {
        self.module_width_within(module, f32::INFINITY, 0.0)
    }

    /// What a module measures inside the room it is actually given.
    ///
    /// Two modules answer to it, for two different reasons. A lane too narrow for every pill
    /// shows fewer rather than none, which is the behaviour the pills have always had and the
    /// reason this parameter exists. The window's title answers because its length is prose a
    /// third party writes: it asks for its whole reading, takes whatever of that the lane has
    /// left, and never goes under [`Self::min_title_width`] — the ellipsis is the renderer's,
    /// cut against the box the row hands it rather than against a count of characters.
    ///
    /// Every other module is as wide as its own content and ignores the room entirely: a module
    /// the row cannot fit is dropped by the row, not squeezed.
    /// `reserved` is what the modules sharing this plate still need. Only the title subtracts
    /// it, and it has to: a run is placed from one end, so a title taking every pixel left would
    /// have the lane dropping whoever it went before. The pills' answer stays as it was.
    fn module_width_within(self, module: &ModuleContent, room: f32, reserved: f32) -> f32 {
        match module.id {
            ModuleId::Workspaces => self.pill_span(&module.pills, room),
            ModuleId::Media => self.intrinsic_width(module).min(220.0).min(
                (room - reserved - SQUEEZE_SLACK)
                    .max(glyph_slot_width(module) + 2.0 * MODULE_PADDING_X + self.reading + 32.0),
            ),
            ModuleId::WindowTitle => self
                .intrinsic_width(module)
                .min((room - reserved - SQUEEZE_SLACK).max(self.min_title_width(module))),
            _ => self.intrinsic_width(module),
        }
    }

    /// What the modules of a run still to be placed measure, plus the gap joining them to the
    /// one being placed — `join` is that pair, in the run's own left-to-right order.
    fn reserved_for(
        self,
        pending: &[ModuleContent],
        join: Option<(&ModuleContent, &ModuleContent)>,
    ) -> f32 {
        let Some((left, right)) = join else {
            return 0.0;
        };
        self.row_width(pending) + self.gap_between(left, right)
    }

    /// The narrowest the title module is drawn: its mark, the gap after it, and
    /// [`MIN_TITLE_WIDTH`] of words.
    ///
    /// Built from the same parts [`Self::intrinsic_width`] is, and out of the same functions, so
    /// a floor and a full width cannot end up disagreeing about what a module is made of.
    fn min_title_width(self, module: &ModuleContent) -> f32 {
        MODULE_PADDING_X * 2.0 + glyph_slot_width(module) + self.reading + MIN_TITLE_WIDTH
    }

    /// What the pills that fit in `room` measure, their own gaps included.
    ///
    /// Truncation proceeds rightward, so the pills nearest the start survive a narrow bar and a
    /// pill's position stays put as its neighbours come and go.
    fn pill_span(self, pills: &[Workspace], room: f32) -> f32 {
        let mut span = 0.0;
        for (index, pill) in pills.iter().enumerate() {
            let next = span + if index > 0 { self.pills } else { 0.0 } + pill_width(pill);
            if next > room {
                break;
            }
            span = next;
        }
        span
    }

    fn intrinsic_width(self, module: &ModuleContent) -> f32 {
        // A slot only for a mark that is actually drawn: a glyph, or a bitmap the host fills. A
        // module with neither starts at its readings, rather than holding an invisible box open.
        let mark = if module.bitmap_slot || !module.glyph.is_empty() {
            glyph_slot_width(module)
        } else {
            0.0
        };
        let readings: f32 = module.readings.iter().map(reading_width).sum();
        // One gap, for the one place a gap goes: between the mark and the run of readings after
        // it. Whatever separates two of those readings rides in their own text, so it is already
        // counted — and the gap exists only when both of its sides do. A module that is only a
        // mark, only readings, or whose readings measure nothing has nothing to hold apart, so
        // no value of [`Self::reading`] can put air in it.
        let gap = if mark > 0.0 && readings > 0.0 {
            self.reading
        } else {
            0.0
        };
        MODULE_PADDING_X * 2.0 + mark + gap + readings
    }
}

const fn tint_color(tint: ModuleTint, colors: BarColors) -> Color {
    match tint {
        ModuleTint::Normal => colors.text_primary,
        ModuleTint::Muted => colors.module_muted,
        ModuleTint::Warning => colors.module_warning,
        ModuleTint::Danger => colors.module_danger,
        ModuleTint::Accent => colors.module_accent,
        ModuleTint::Engaged => colors.module_engaged,
        ModuleTint::Calm => colors.module_calm,
    }
}

/// One pill's own drawn bounds and the workspace behind it, computed together so the scene,
/// hit-test, and hover paths can never disagree about where a pill actually sits.
struct PillGeometry<'a> {
    bounds: Rect,
    workspace: &'a Workspace,
}

/// How wide one pill is drawn.
///
/// Interpolated rather than switched. The active pill is the widest thing on the bar, and a
/// width that jumped between two values on every workspace change is a bar that flinches — the
/// eye reads the jump as the whole island moving, because everything to the right of it does.
fn pill_width(workspace: &Workspace) -> f32 {
    PILL_HEIGHT * (1.0 + workspace.growth.clamp(0.0, 1.0) * (PILL_ACTIVE_WIDTH_FACTOR - 1.0))
}

/// The style one module value is drawn in, at logical scale, for the host to measure it with.
/// Color plays no part in shaping, so any serves; the weight does, so the caller states the
/// reading's own — a width measured in another weight is the width of another string.
pub(crate) fn value_measure_style(weight: crate::shared::ui::FontWeight) -> TextStyle {
    bar_text_style(LABEL_SIZE, Color::TRANSPARENT, weight)
}

/// Every word this bar sets, in the one face it sets them in.
///
/// One place, because a reading is measured through this and painted through this, and the two
/// have to agree about everything that changes an advance. They did not: measuring took the
/// style's default weight and painting asked for Semibold, which is wider, so every reading was
/// budgeted a little narrower than it would be drawn. The ones whose overflow landed past that
/// edge came out as an ellipsis where a number should have been.
///
/// The reference's bar text is Semibold throughout; Medium reads a weight lighter.
fn bar_text_style(size: f32, color: Color, weight: crate::shared::ui::FontWeight) -> TextStyle {
    TextStyle::new(FontStack::UI, size, color).with_weight(weight)
}

/// One mark, composed into the box it is given rather than set from a baseline.
///
/// Which is the whole difference between a mark and a reading. A letter is placed by its
/// baseline, so a descender never shifts the line it sits on; a mark has no baseline that means
/// anything and no cap height to be centered on — only the shape it paints. The renderer crops it
/// to that shape and centers what is left in this box, so the bar states where a mark belongs
/// and never how far down to nudge it.
fn mark(content: &str, box_: Rect, size: f32, color: Color, factor: f32) -> IconGlyph<'_> {
    IconGlyph::new(
        content,
        Rect::new(
            box_.x * factor,
            box_.y * factor,
            box_.width * factor,
            box_.height * factor,
        ),
        TextStyle::new(FontStack::UI, size * factor, color)
            .with_weight(crate::shared::ui::FontWeight::Semibold),
    )
}

fn label(
    content: &str,
    baseline: (f32, f32),
    style: TextStyle,
    maximum_width: f32,
    alignment: TextAlignment,
    factor: f32,
) -> Text<'_> {
    Text {
        content,
        baseline: (baseline.0 * factor, baseline.1 * factor),
        // The style arrives at logical scale, like every other measure here; the factor is
        // this function's to apply, exactly once, to everything the output's scale touches.
        style: TextStyle {
            size: style.size * factor,
            ..style
        },
        constraint: Some(TextConstraint {
            maximum_width: (maximum_width * factor).max(0.0),
            maximum_lines: 1,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: &[],
    }
}

#[cfg(test)]
mod tests {
    /// Each power-profile stance resolves to its semantic palette hue on the bar.
    #[test]
    fn each_power_profile_resolves_to_its_palette_role_on_the_bar() {
        use super::{BarColors, tint_color};
        use crate::features::bar::modules::power_profile;
        use crate::platform::system_services::PowerProfile;
        use crate::theme::Theme;

        let palette = &Theme::DEFAULT.palette;
        let colors = BarColors::resolve(palette, false);
        assert_eq!(
            tint_color(power_profile(PowerProfile::PowerSaver).tint, colors),
            palette.secondary
        );
        assert_eq!(
            tint_color(power_profile(PowerProfile::Balanced).tint, colors),
            palette.info
        );
        assert_eq!(
            tint_color(power_profile(PowerProfile::Performance).tint, colors),
            palette.danger
        );
    }

    /// A reading is measured in the face it is drawn in, or the measurement is of another string.
    ///
    /// The bar sizes each reading from a real shaping pass and then draws it clipped to that
    /// width with an ellipsis. So the two have to agree about everything that changes an advance,
    /// and they did not: measuring took the style's default weight and drawing asked for
    /// Semibold, which is wider. Every reading was therefore budgeted a little narrower than it
    /// would be painted, and the ones whose overflow landed past the edge — a percentage that had
    /// grown a digit, a longer throughput — came out as an ellipsis instead of a number.
    #[test]
    fn a_reading_is_measured_in_the_face_it_is_drawn_in() {
        use crate::shared::ui::FontWeight;
        // Both weights the row actually sets: the readings' Semibold and the title's Medium.
        for weight in [FontWeight::Semibold, FontWeight::Medium] {
            let drawn = label(
                "100%",
                (0.0, 0.0),
                bar_text_style(LABEL_SIZE, Color::TRANSPARENT, weight),
                1000.0,
                TextAlignment::Start,
                1.0,
            );
            let measured = value_measure_style(weight);
            let painted = drawn.style;

            assert_eq!(
                painted.weight, measured.weight,
                "measured in another weight"
            );
            assert_eq!(painted.size, measured.size, "measured at another size");
            assert_eq!(
                painted.font_stack, measured.font_stack,
                "measured in another family"
            );
        }
    }
    use super::*;

    /// Where an island sits on the bar this shell draws, which is what these tests mean when
    /// they place one. Read off the layout rather than restated, so a test cannot hold the row
    /// to a top the bar no longer uses.
    fn standard_island_top() -> f32 {
        BarLayout::new(1920.0).island_top()
    }

    fn standard_bar_height() -> f32 {
        bar_height(standard_margin(false), Edges::ZERO) as f32
    }

    use crate::features::bar::model::IndicatorState;
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: BarColors = BarColors::resolve(&Theme::DEFAULT.palette, false);

    /// Every non-focused workspace defaults to one window, so it reads as occupied — matching
    /// what most tests here actually want to hold constant while they vary focus.
    fn workspaces(count: usize, focused: usize) -> Vec<Workspace> {
        (0..count)
            .map(|index| Workspace {
                id: index as i32 + 1,
                output: "DP-1".into(),
                focused: index == focused,
                growth: f32::from(u8::from(index == focused)),
                output_focused: true,
                windows: 1,
                urgent: false,
            })
            .collect()
    }

    /// A lane stamped the way `arrange` stamps a flat one.
    ///
    /// The layout is handed a row and told where the plates open; it has no file to read. A row
    /// built here without the stamp is a row whose runs never break, which is not a bar anybody
    /// gets and quietly makes every plate assertion meaningless.
    fn flat(mut lane: Vec<ModuleContent>) -> Vec<ModuleContent> {
        for module in &mut lane {
            module.opens_plate = crate::features::bar::model::starts_island(module.id);
        }
        lane
    }

    /// The workspaces as the module a lane holds them in — the only way onto the bar now.
    fn pills(workspaces: &[Workspace]) -> Vec<ModuleContent> {
        flat(vec![ModuleContent::workspaces(workspaces.to_vec())])
    }

    /// The whole bar, all three lanes: the pills on the left, the time in the middle, a row on
    /// the right. Which is what this shell draws when nothing has said otherwise.
    fn whole_bar<'a>(
        held: &'a [ModuleContent],
        center: &'a [ModuleContent],
        row: &'a [ModuleContent],
    ) -> BarModules<'a> {
        BarModules {
            left: held,
            center,
            right: row,
        }
    }

    /// The whole bar as this shell arranges it: the pills on the left, a row on the right.
    fn bar<'a>(held: &'a [ModuleContent], row: &'a [ModuleContent]) -> BarModules<'a> {
        BarModules {
            left: held,
            center: &[],
            right: row,
        }
    }

    /// That module in the left lane, which is where this shell puts it.
    fn on_the_left(module: &[ModuleContent]) -> BarModules<'_> {
        BarModules {
            left: module,
            ..Default::default()
        }
    }

    fn nth_pill(layout: BarLayout, workspaces: &[Workspace], index: usize) -> Rect {
        let module = pills(workspaces);
        layout.visible_pills(on_the_left(&module))[index].bounds
    }

    fn active_workspace(output: &str, output_focused: bool, windows: u32) -> Workspace {
        Workspace {
            id: 1,
            output: output.into(),
            focused: true,
            growth: 1.0,
            output_focused,
            windows,
            urgent: false,
        }
    }

    fn first_pill_fill(workspaces: &[Workspace]) -> Color {
        let row = bell(IndicatorState::Empty);
        let module = pills(workspaces);
        let modules = BarModules {
            left: &module,
            center: &[],
            right: &row,
        };
        let mut labels = Vec::new();
        let scene = BarLayout::new(1920.0).scene(modules, None, 1.0, &mut labels, COLORS);
        on_islands(&scene)[0].fill
    }

    /// The one-module row every layout test that is not itself about the row uses: the
    /// notification indicator, which is the module the bar was built for.
    fn bell(state: IndicatorState) -> Vec<ModuleContent> {
        vec![crate::features::bar::modules::notifications(state)]
    }

    /// The end of the shell's own right lane, stamped as a flat lane stamps it: the indicator on
    /// the reading plate, the date alone at the edge.
    fn product_right_edge() -> Vec<ModuleContent> {
        flat(crate::features::bar::modules::right_edge(
            "08-12",
            Some(IndicatorState::Empty),
        ))
    }

    fn nth_module(layout: BarLayout, modules: &[ModuleContent], index: usize) -> Rect {
        layout.right_row(right(modules))[index].bounds
    }

    /// The shapes a scene draws *on* its islands, with the islands themselves dropped.
    ///
    /// Islands are all laid down first and all wear the one island fill, so skipping that run
    /// leaves the pills and any badge — and leaves a test free to say which
    /// pill it means without also having to know how many plates went underneath.
    fn on_islands(scene: &BarScene<'_>) -> Vec<RoundedRect> {
        scene
            .shapes
            .iter()
            .skip_while(|shape| shape.fill == COLORS.island)
            .cloned()
            .collect()
    }

    /// A right-cluster-only arrangement, which is what every test that is not itself about the
    /// left cluster wants.
    fn right(modules: &[ModuleContent]) -> BarModules<'_> {
        BarModules {
            left: &[],
            right: modules,
            ..Default::default()
        }
    }

    /// The time on a plate of its own: the center this shell comes with, and what the tests
    /// below mean when they say "the clock". It is an ordinary module now, so a test that wants
    /// one in the middle has to put it there.
    fn a_clock() -> Vec<ModuleContent> {
        vec![crate::features::bar::modules::clock("14:32")]
    }

    /// That center, with a right cluster beside it.
    fn clock_and_right<'a>(
        center: &'a [ModuleContent],
        modules: &'a [ModuleContent],
    ) -> BarModules<'a> {
        BarModules {
            left: &[],
            center,
            right: modules,
        }
    }

    /// Where the center's plate begins and ends, for a center holding one plated run.
    fn center_island(layout: BarLayout, modules: BarModules<'_>) -> Rect {
        module_islands(Spacing::STANDARD, &layout.center_row(modules))
            .into_iter()
            .next()
            .expect("the center draws a plate")
    }

    /// A reading is painted at the weight it carries, not at the row's.
    ///
    /// The title is the one prose-weight reading. Its weight already decides its measured width;
    /// a paint that fell back to the row's Semibold would draw wider ink into a Medium-sized
    /// box, and the clip this bar measures to avoid would be back for the title alone.
    #[test]
    fn a_reading_paints_at_the_weight_it_carries() {
        use crate::shared::ui::FontWeight;
        let lane = flat(vec![
            crate::features::bar::modules::window_title("Firefox").expect("a named window"),
            crate::features::bar::modules::processor(37),
        ]);
        let mut labels = Vec::new();
        let scene = BarLayout::new(1920.0).scene(right(&lane), None, 1.0, &mut labels, COLORS);

        let weight_of = |needle: &str| {
            scene
                .text
                .iter()
                .find(|text| text.content.contains(needle))
                .unwrap_or_else(|| panic!("{needle} is on the row"))
                .style
                .weight
        };
        assert_eq!(
            weight_of("Firefox"),
            FontWeight::Medium,
            "the title is prose"
        );
        assert_eq!(
            weight_of("37"),
            FontWeight::Semibold,
            "a reading beside it keeps the row's weight"
        );
    }

    /// Every mark the bar draws — both clusters, the pills, the clock, and the two flanks that
    /// are the only things on the row drawn a size up.
    #[test]
    fn every_mark_on_the_row_paints_its_ink_on_one_center_line() {
        let workspaces = workspaces(3, 0);
        let left = vec![
            crate::features::bar::modules::processor(37),
            crate::features::bar::modules::ram(61),
        ];
        let right_modules = vec![
            crate::features::bar::modules::network_throughput(
                crate::platform::network::Throughput {
                    transmitted: 152,
                    received: 208,
                },
            ),
            crate::features::bar::modules::notifications(IndicatorState::Empty),
            crate::features::bar::modules::date("08-12"),
        ];
        let center = flat(vec![
            crate::features::bar::modules::control_center(),
            crate::features::bar::modules::clock("14:32"),
            crate::features::bar::modules::power_profile(
                crate::platform::system_services::PowerProfile::Balanced,
            ),
        ]);
        let mut lane = vec![ModuleContent::workspaces(workspaces)];
        lane.extend(left);
        let lane = flat(lane);
        let mut labels = Vec::new();
        let scene = BarLayout::new(1920.0).scene(
            BarModules {
                left: &lane,
                center: &center,
                right: &right_modules,
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );

        // Every size the bar draws is present, which is the whole point: the flanks are marks a
        // size up, and anything that centered by one figure would put the others off the line.
        let mark_sizes: Vec<f32> = scene
            .icon_glyphs
            .iter()
            .map(|glyph| glyph.style.size)
            .collect();
        assert!(mark_sizes.contains(&FLANK_GLYPH_SIZE));
        assert!(mark_sizes.contains(&LABEL_SIZE));
        let text_sizes: Vec<f32> = scene.text.iter().map(|text| text.style.size).collect();
        assert!(text_sizes.contains(&LABEL_SIZE));
        assert!(text_sizes.contains(&WORKSPACE_LABEL_SIZE));

        let center = standard_island_top() + ISLAND_HEIGHT * 0.5;
        // A reading is placed by its baseline and centered on its cap height, deliberately, and
        // never on the box its ink happens to fill: it is not allowed to jump up the row because
        // the string it is showing this second has no descender in it.
        for text in &scene.text {
            assert_eq!(text.baseline.1 - text.style.size * CAP_CENTER, center);
        }
        // A mark carries no baseline at all. It states the box it belongs in, and the renderer
        // crops it to its own ink and centers that — so there is no figure here to get wrong,
        // and the box's center is the whole of what this has to check.
        for glyph in &scene.icon_glyphs {
            assert_eq!(
                glyph.visual_bounds.y + glyph.visual_bounds.height * 0.5,
                center,
                "{:?} is composed into a box that is not on the row's center line",
                glyph.content
            );
        }
    }

    /// No mark is ever shrunk to fit the box the row gives it.
    ///
    /// Composing into a box means a box too small for the ink scales that mark down — one icon
    /// drawn smaller than its neighbours, for no reason a person could name. The row's slot has
    /// to be at least as wide as the widest thing the icon font paints into it, and the only way
    /// to know that is to ask the font.
    #[test]
    fn no_mark_on_the_row_is_scaled_down_to_fit_its_slot() {
        let mut fonts = crate::platform::font::FontRasterizer::new()
            .expect("font rasterizer should initialize");
        for (label, glyph, size, slot) in every_mark_the_bar_draws() {
            let ink = fonts
                .ink_extents(crate::platform::font::TextRunRequest {
                    weight: crate::shared::ui::FontWeight::Semibold,
                    content: glyph,
                    font_stack: FontStack::UI,
                    pixel_size: size as u32,
                    maximum_width: None,
                    maximum_lines: 1,
                    alignment: TextAlignment::Start,
                    overflow: TextOverflow::EndEllipsis,
                    color: Color::srgb8(255, 255, 255),
                    tints: &[],
                })
                .expect("every mark the bar draws should measure");
            assert!(
                ink.width as f32 <= slot && ink.height as f32 <= slot,
                "{label} paints {}x{} ink into a {slot} slot and would be scaled to fit",
                ink.width,
                ink.height
            );
        }
    }

    /// Every mark the bar can put on the row, with the size and the slot it gets.
    fn every_mark_the_bar_draws() -> Vec<(&'static str, &'static str, f32, f32)> {
        let mut marks = vec![(
            "the control-center button",
            crate::features::bar::modules::control_center().glyph,
            FLANK_GLYPH_SIZE,
            FLANK_SLOT_WIDTH,
        )];
        // Straight out of the modules themselves, so a mark added there cannot escape this.
        let profiles = [
            crate::platform::system_services::PowerProfile::PowerSaver,
            crate::platform::system_services::PowerProfile::Balanced,
            crate::platform::system_services::PowerProfile::Performance,
        ];
        for profile in profiles {
            marks.push((
                "a power profile",
                crate::features::bar::modules::power_profile(profile).glyph,
                FLANK_GLYPH_SIZE,
                FLANK_SLOT_WIDTH,
            ));
        }
        marks.push((
            "the window's mark",
            crate::features::bar::modules::window_title("x")
                .expect("a named window has a mark")
                .glyph,
            FLANK_GLYPH_SIZE,
            FLANK_SLOT_WIDTH,
        ));
        for glyph in every_module_mark() {
            marks.push(("a module's mark", glyph, LABEL_SIZE, MODULE_GLYPH_WIDTH));
        }
        marks
    }

    /// Every mark a reading module can show, taken from the modules themselves across the whole
    /// state each of them ramps through — so a level added to a ramp cannot slip past this.
    fn every_module_mark() -> Vec<&'static str> {
        use crate::features::bar::modules;
        use crate::platform::audio::Endpoint;
        use crate::platform::backlight::Brightness;
        use crate::platform::battery::{Battery, ChargeState};
        use crate::platform::system_services::{BluetoothState, WirelessConnection};

        let mut marks = vec![
            modules::processor(37).glyph,
            modules::ram(61).glyph,
            modules::temperature(48).glyph,
            modules::network_throughput(crate::platform::network::Throughput::default()).glyph,
            modules::date("08-12").glyph,
            modules::clock("14:32").glyph,
            modules::bluetooth(BluetoothState::Powered, 0).glyph,
            modules::bluetooth(BluetoothState::Powered, 2).glyph,
            modules::bluetooth(BluetoothState::Off, 0).glyph,
        ];
        for state in [
            IndicatorState::Empty,
            IndicatorState::Holding,
            IndicatorState::Silenced { holding: false },
            IndicatorState::Silenced { holding: true },
        ] {
            marks.push(modules::notifications(state).glyph);
        }
        let connection = WirelessConnection {
            ssid: Some("net".into()),
            strength: 70,
        };
        marks.extend(modules::wifi(Some(&connection), Some(true)).map(|module| module.glyph));
        marks.extend(modules::wifi(None, Some(true)).map(|module| module.glyph));
        marks.extend(modules::wifi(None, Some(false)).map(|module| module.glyph));
        for muted in [false, true] {
            for volume in [0, 1, 33, 66, 100] {
                let endpoint = Endpoint {
                    volume,
                    muted,
                    available: true,
                };
                marks.push(modules::sound(endpoint).glyph);
                marks.push(modules::microphone(endpoint).glyph);
            }
        }
        // Every step of both ramps, and every charge state the battery can report.
        for percentage in 0..=100 {
            marks.push(modules::backlight(Brightness { percentage }).glyph);
            for state in [
                ChargeState::Charging,
                ChargeState::Discharging,
                ChargeState::Full,
                ChargeState::NotCharging,
                ChargeState::Unknown,
            ] {
                marks.push(modules::battery(Battery { percentage, state }).glyph);
            }
        }
        marks.sort_unstable();
        marks.dedup();
        marks
    }

    /// The row keeps three distances, and only three: one between plates, one between the
    /// modules sharing a plate, and one between a mark and the reading it belongs to. Two
    /// readings running on keep none of them — they are two words, and a space separates words.
    #[test]
    fn the_row_keeps_one_gap_for_a_mark_and_none_between_two_readings() {
        let throughput = crate::features::bar::modules::network_throughput(
            crate::platform::network::Throughput {
                transmitted: 152,
                received: 208,
            },
        );
        assert_eq!(throughput.readings.len(), 2);
        // The second reading carries its own separator, so it is measured and drawn with it.
        assert!(throughput.readings[1].text.starts_with(' '));
        assert!(!throughput.readings[0].text.starts_with(' '));
        // And the module is exactly its mark, one gap, and the readings — no second gap hiding
        // in the width that the drawing would then have to agree about.
        assert_eq!(
            Spacing::STANDARD.module_width(&throughput),
            MODULE_PADDING_X * 2.0
                + glyph_slot_width(&throughput)
                + Spacing::STANDARD.reading
                + reading_width(&throughput.readings[0])
                + reading_width(&throughput.readings[1])
        );

        // What is drawn agrees with what was measured: the first reading one gap past the mark,
        // the second hard against the first.
        let row = vec![throughput];
        let placed = BarLayout::new(1920.0).right_row(right(&row));
        let module = &placed[0];
        let mut labels = Vec::new();
        let scene = BarLayout::new(1920.0).scene(right(&row), None, 1.0, &mut labels, COLORS);
        let readings: Vec<&Text<'_>> = scene
            .text
            .iter()
            .filter(|text| text.content.contains("B/s"))
            .collect();
        assert_eq!(readings.len(), 2);
        assert_eq!(
            readings[0].baseline.0 - module.bounds.x,
            glyph_slot_width(module.module) + Spacing::STANDARD.reading
        );
        assert_eq!(
            readings[1].baseline.0 - readings[0].baseline.0,
            reading_width(&module.module.readings[0])
        );
    }

    /// The time, measured, on a plate of its own.
    fn measured_clock(width: f32) -> ModuleContent {
        let mut clock = crate::features::bar::modules::clock("14:32");
        clock.readings[0].width = Some(width);
        clock
    }

    /// A mark and its reading are one thing, and the clock is not the exception it used to be.
    ///
    /// It was drawn by hand, beside the row rather than in it, which is what let its face drift
    /// away from its own digits. Now it goes through the same code as everything else, and this
    /// holds the result to what that code produces.
    #[test]
    fn the_clock_is_spaced_exactly_as_a_module_and_its_reading() {
        let measured = 42.0;
        let center = vec![measured_clock(measured)];
        let modules = BarModules {
            center: &center,
            ..Default::default()
        };
        let layout = BarLayout::new(1920.0);

        // The plate is derived from what sits on it, so it cannot end up deeper on one side.
        let placed = layout.center_row(modules);
        let clock = placed.first().expect("the clock is placed").bounds;
        let island = module_islands(Spacing::STANDARD, &placed)
            .into_iter()
            .next()
            .expect("on a plate of its own");
        assert_eq!(
            clock.x - island.x,
            (island.x + island.width) - (clock.x + clock.width)
        );

        let mut labels = Vec::new();
        let scene = layout.scene(modules, None, 1.0, &mut labels, COLORS);
        let face = scene
            .icon_glyphs
            .iter()
            .find(|glyph| glyph.content == crate::features::bar::modules::clock("").glyph)
            .expect("the clock draws its face");
        let digits = scene
            .text
            .iter()
            .find(|text| text.content == "14:32")
            .expect("the clock draws its time");

        // One gap after the face's own slot, and drawn from that edge — the same two facts that
        // hold for every module's reading. Centered instead, the box's slack would be split and
        // pushed in between, which is what had the face sitting a gap and a half from its time.
        assert_eq!(
            digits.baseline.0 - face.visual_bounds.x,
            MODULE_GLYPH_WIDTH + Spacing::STANDARD.reading
        );
        let constraint = digits.constraint.expect("the time is given a box");
        assert_eq!(constraint.alignment, TextAlignment::Start);
        // The box carries the clipping insurance; the row reserved the measured width alone.
        assert_eq!(constraint.maximum_width, measured + READING_CLIP_SLACK);
    }

    #[test]
    fn the_clock_plate_follows_the_digits_without_leaving_the_center() {
        // A measured plate is a plate that changes width. It must still be the same plate in the
        // same place, or a center holding only the time would walk with the minutes.
        for measured in [37.0, 42.0, 46.0] {
            let center = vec![measured_clock(measured)];
            let modules = BarModules {
                center: &center,
                ..Default::default()
            };
            let island = module_islands(
                Spacing::STANDARD,
                &BarLayout::new(1920.0).center_row(modules),
            )
            .into_iter()
            .next()
            .expect("the time is on a plate");
            assert_eq!(island.x + island.width * 0.5, 960.0);
        }
    }

    /// The time is budgeted like every other reading until something shapes it.
    ///
    /// It used to carry a budget of its own, twice what its digits measure, because it was the
    /// one reading the shared per-character estimate never covered. It is covered now: it is a
    /// reading on the row like the date beside it, which has the same five characters.
    ///
    /// The estimate never governs a painted frame — a paint measures every reading first, and a
    /// bar with no renderer paints nothing — so what this holds is that the clock is not given a
    /// different rule from the module next to it.
    #[test]
    fn the_unmeasured_clock_is_budgeted_like_every_other_reading() {
        let clock = crate::features::bar::modules::clock("14:32");
        let date = crate::features::bar::modules::date("08-31");
        assert!(clock.readings[0].width.is_none(), "nothing has shaped it");
        assert_eq!(
            Spacing::STANDARD.module_width(&clock),
            Spacing::STANDARD.module_width(&date),
            "the same five characters get the same room"
        );
        assert_eq!(
            reading_width(&clock.readings[0]),
            "14:32".chars().count() as f32 * MODULE_VALUE_CHAR_WIDTH
        );
    }

    /// The mirror of [`right`], for the tests that are about the left cluster.
    fn left_only(modules: &[ModuleContent]) -> BarModules<'_> {
        BarModules {
            left: modules,
            right: &[],
            ..Default::default()
        }
    }

    /// One tray item, enough to place a mark with.
    fn tray_item() -> crate::platform::tray::TrayItem {
        crate::platform::tray::TrayItem {
            service: ":1.42".into(),
            path: "/StatusNotifierItem".into(),
            id: "example".into(),
            title: "Example".into(),
            icon_name: Some("example".into()),
            icon_theme_path: None,
            icon_pixels: None,
            only_menu: false,
            has_menu: false,
            status: crate::platform::tray::ItemStatus::Active,
        }
    }

    #[test]
    fn a_tray_icon_gets_no_plate_but_keeps_its_place() {
        let layout = BarLayout::new(1920.0);
        let row = vec![
            crate::features::bar::modules::processor(12),
            crate::features::bar::modules::tray(0, &tray_item()),
        ];
        let placed = layout.left_row(left_only(&row));
        assert_eq!(placed.len(), 2);

        // One plate, under the reading. The icon is an application's own mark and already a
        // shape somebody else designed; framing it in the shell's furniture is not the shell's
        // to do.
        let islands = module_islands(Spacing::STANDARD, &placed);
        assert_eq!(islands.len(), 1);
        let plate = islands[0];
        let icon = placed[1].bounds;
        assert!(plate.x + plate.width <= icon.x);

        // It still takes its place in the row and its gap from it — what it gives up is the
        // ground under it, not its position.
        assert!(icon.x > placed[0].bounds.x);
        assert_eq!(icon.y, standard_island_top());
    }

    /// What is centered is the center, not the clock's plate.
    ///
    /// With one flank present and not the other, centering the plate alone left the group visibly
    /// off to one side — and nothing here noticed: the flanks could stop counting toward the
    /// center entirely and every test still passed. Measured as symmetry, because that is what
    /// "centered" means and it holds whatever the clock happens to measure.
    #[test]
    fn the_whole_center_is_centered_rather_than_the_clock_alone() {
        let button = crate::features::bar::modules::control_center();
        let profile = crate::features::bar::modules::power_profile(
            crate::platform::system_services::PowerProfile::Balanced,
        );

        let clock = crate::features::bar::modules::clock("14:32");
        for center in [
            vec![button.clone(), clock.clone(), profile.clone()],
            vec![button.clone(), clock.clone()],
            vec![clock.clone(), profile.clone()],
            vec![clock.clone()],
            vec![button.clone()],
            Vec::new(),
        ] {
            let modules = BarModules {
                center: &center,
                ..Default::default()
            };
            let layout = BarLayout::new(1920.0);
            let left = layout.center_left(modules);
            let right = left + BarLayout::center_width(BarShape::standard(), modules);
            let (before_air, after_air) = (left, layout.width - right);
            assert!(
                (before_air - after_air).abs() < 0.001,
                "the center sits {before_air} from one edge and {after_air} from the other"
            );
        }
    }

    /// The width the clusters stop against is the width the center actually draws.
    ///
    /// Two walks over the same lane: one measures it, the other places it. They are what makes
    /// the center an edge at all, and nothing else can catch them drifting — a row placed wider
    /// than the width reserved for it simply runs under whatever stops there, which reads as a
    /// crowded bar rather than as a fault.
    #[test]
    fn what_the_center_measures_is_what_it_places() {
        let button = crate::features::bar::modules::control_center();
        let profile = crate::features::bar::modules::power_profile(
            crate::platform::system_services::PowerProfile::Balanced,
        );
        let clock = crate::features::bar::modules::clock("14:32");
        let date = crate::features::bar::modules::date("08-31");

        for center in [
            vec![clock.clone()],
            vec![button.clone(), clock.clone(), profile.clone()],
            vec![clock.clone(), date.clone()],
            vec![button.clone(), profile.clone()],
        ] {
            let modules = BarModules {
                center: &center,
                ..Default::default()
            };
            let layout = BarLayout::new(1920.0);
            let placed = layout.center_row(modules);
            assert_eq!(placed.len(), center.len(), "the center drops nothing");

            let first = placed.first().expect("something was placed");
            let last = placed.last().expect("something was placed");
            // Out past each end plate's own padding, which is inside the reserved width.
            let runs = runs(&center);
            let opening = Spacing::STANDARD.slice_padding(runs.first().expect("a run"));
            let closing = Spacing::STANDARD.slice_padding(runs.last().expect("a run"));
            let left = first.bounds.x - opening;
            let right = last.bounds.x + last.bounds.width + closing;

            assert!(
                (left - layout.center_left(modules)).abs() < 0.001,
                "placed from {left}, reserved from {}",
                layout.center_left(modules)
            );
            assert!(
                (right - left - BarLayout::center_width(BarShape::standard(), modules)).abs()
                    < 0.001,
                "placed {} wide, reserved {}",
                right - left,
                BarLayout::center_width(BarShape::standard(), modules)
            );
        }
    }

    /// The pills stop before the center's first module, not before the plate behind the time.
    ///
    /// They took their limit from that plate, and a module beside it sits outside it — so the row
    /// was allowed one pill too many and it landed under the button that opens the control
    /// center.
    ///
    /// Swept rather than asserted at one width, because at most widths the overlap is not
    /// reachable: the row has to end within a pill of the flank for the extra room to matter, and
    /// at 1920 it stops thirty-five pixels short. Asserting there proved nothing. The narrow bars
    /// are where it bites — eight pixels of it at six hundred and ninety — and the sweep refuses
    /// to pass if no width ever ran the row out of room.
    #[test]
    fn the_pills_stop_clear_of_whatever_flanks_the_clock() {
        let button = crate::features::bar::modules::control_center();
        let workspaces = workspaces(60, 0);
        let center = vec![button, crate::features::bar::modules::clock("14:32")];
        let modules = BarModules {
            center: &center,
            ..Default::default()
        };

        let mut truncated = false;
        for width in (600..=1920).step_by(10) {
            let layout = BarLayout::new(width as f32);
            let placed = layout.center_row(modules);
            let Some(flank) = placed.first() else {
                continue;
            };
            let pills = layout.visible_pills(modules);
            truncated |= pills.len() < workspaces.len();
            for pill in pills {
                let end = pill.bounds.x + pill.bounds.width;
                assert!(
                    end <= flank.bounds.x,
                    "at {width} wide a pill runs under the button that opens the control center"
                );
            }
        }
        assert!(
            truncated,
            "no width ran out of room, so the limit was never what stopped the row"
        );
    }

    /// The plates fall where the row says they do.
    ///
    /// The row is stamped as the lanes are arranged — by the file when it grouped its modules and
    /// by this shell's own rule when it did not — and the layout reads that stamp. It could stop
    /// reading it entirely and every test still passed: the grouping was proved where it is
    /// decided and nowhere where it is drawn.
    #[test]
    fn a_row_gets_one_plate_for_each_group_it_names() {
        let mut row = vec![
            crate::features::bar::modules::processor(12),
            crate::features::bar::modules::ram(40),
            crate::features::bar::modules::sound(crate::platform::audio::Endpoint {
                volume: 50,
                muted: false,
                available: true,
            }),
            crate::features::bar::modules::date("08-12"),
        ];
        // Two groups: the two loads together, then the other two.
        row[0].opens_plate = true;
        row[2].opens_plate = true;

        let layout = BarLayout::new(1920.0);
        let placed = layout.left_row(left_only(&row));
        let islands = module_islands(Spacing::STANDARD, &placed);
        assert_eq!(islands.len(), 2, "one plate for each group named");

        // And with nothing named, the row is one plate until the shell's own rule breaks it.
        for module in &mut row {
            module.opens_plate = false;
        }
        let placed = layout.left_row(left_only(&row));
        assert_eq!(module_islands(Spacing::STANDARD, &placed).len(), 1);
    }

    #[test]
    fn a_plate_never_stretches_under_something_meant_to_have_none() {
        let layout = BarLayout::new(1920.0);
        // A reading, then a free-floating mark, then a reading again: the plates either side must
        // stop at the mark rather than running behind it.
        let row = vec![
            crate::features::bar::modules::processor(12),
            crate::features::bar::modules::tray(0, &tray_item()),
            crate::features::bar::modules::ram(40),
        ];
        let placed = layout.left_row(left_only(&row));
        let islands = module_islands(Spacing::STANDARD, &placed);

        assert_eq!(islands.len(), 2);
        let icon = placed[1].bounds;
        for plate in islands {
            let clear = plate.x + plate.width <= icon.x || plate.x >= icon.x + icon.width;
            assert!(clear, "{plate:?} runs under the free-floating mark");
        }
    }

    #[test]
    fn modules_claim_their_own_edges_without_overlapping() {
        let layout = BarLayout::new(1920.0);
        let center = a_clock();
        let modules = BarModules {
            center: &center,
            ..Default::default()
        };
        let clock = layout.center_row(modules)[0].bounds;
        let row = bell(IndicatorState::Empty);
        let indicator = nth_module(layout, &row, 0);
        let list = workspaces(1, 0);
        let first = nth_pill(layout, &list, 0);

        // The bar itself paints nothing; it is the islands that claim the edges, and each one
        // holds its contents a padding's width in from its own.
        let held = pills(&list);
        let pill_island = module_islands(Spacing::STANDARD, &layout.left_row(on_the_left(&held)))
            .into_iter()
            .next()
            .expect("a pill fits");
        assert_eq!(pill_island.x, EDGE_PADDING);
        assert_eq!(first.x, EDGE_PADDING + Spacing::STANDARD.padding_pills());
        assert_eq!(
            indicator.x + indicator.width,
            1920.0 - EDGE_PADDING - Spacing::STANDARD.padding_solo()
        );
        // The clock is centered on the bar, not on the leftover space.
        assert_eq!(clock.x + clock.width * 0.5, 960.0);
        assert!(first.x + first.width < clock.x);
        assert!(clock.x + clock.width < indicator.x);
        // Everything sits inside the bar's own height.
        for module in [first, indicator] {
            assert!(module.y >= 0.0);
            assert!(module.y + module.height <= standard_bar_height());
        }
    }

    #[test]
    fn the_product_right_edge_keeps_its_order_at_ordinary_width() {
        let layout = BarLayout::new(1920.0);
        let row = product_right_edge();

        let placed = layout.right_row(right(&row));

        assert_eq!(placed.len(), 2);
        // Index order matches the slice: the indicator reads to the left of the date.
        assert_eq!(placed[0].module.id, ModuleId::Notifications);
        assert_eq!(placed[1].module.id, ModuleId::Date);
        assert!(placed[0].bounds.x < placed[1].bounds.x);
        // The last module in the slice is the one anchored to the edge — its own solo plate's
        // padding in from it, which is where that island's edge lands on the bar's.
        assert_eq!(
            placed[1].bounds.x + placed[1].bounds.width,
            1920.0 - EDGE_PADDING - Spacing::STANDARD.padding_solo()
        );
        // Two plates, not one: the date opens an island of its own, so what separates the pair
        // is the seam between islands and each plate's own padding rather than a module gap.
        assert_eq!(
            placed[1].bounds.x,
            placed[0].bounds.x
                + placed[0].bounds.width
                + Spacing::STANDARD.slice_padding(&row[..1])
                + Spacing::STANDARD.plate
                + Spacing::STANDARD.padding_solo()
        );
    }

    #[test]
    fn the_left_cluster_follows_the_pills_rather_than_a_fixed_offset() {
        let layout = BarLayout::new(1920.0);
        let load = vec![
            crate::features::bar::modules::processor(12),
            crate::features::bar::modules::ram(40),
        ];
        // The lane, exactly as this shell writes it: the pills first, then the readings.
        let lane = |count: usize| {
            let mut lane = vec![ModuleContent::workspaces(workspaces(count, 0))];
            lane.extend(load.iter().cloned());
            flat(lane)
        };

        let (two, six) = (lane(2), lane(6));
        let few = layout.left_row(on_the_left(&two));
        let many = layout.left_row(on_the_left(&six));

        let readings = |placed: &[ModuleGeometry<'_>]| {
            placed
                .iter()
                .filter(|item| item.module.id != ModuleId::Workspaces)
                .map(|item| (item.module.id, item.bounds.x))
                .collect::<Vec<_>>()
        };
        let few_readings = readings(&few);
        let many_readings = readings(&many);
        assert_eq!(few_readings.len(), 2);
        assert_eq!(few_readings[0].0, ModuleId::Processor);
        assert_eq!(few_readings[1].0, ModuleId::Ram);
        // More workspaces push the cluster right; it never overlaps them or claims a fixed slot.
        assert!(many_readings[0].1 > few_readings[0].1);
        // It follows the workspace island's edge, not the last pill's: the padding between the
        // two belongs to the island, and a reading starting inside it would sit on their plate.
        let island = module_islands(Spacing::STANDARD, &many)
            .into_iter()
            .next()
            .expect("the pills are on a plate");
        assert_eq!(
            many_readings[0].1,
            island.x
                + island.width
                + Spacing::STANDARD.plate
                + Spacing::STANDARD.slice_padding(&load)
        );
    }

    #[test]
    fn with_no_workspaces_the_left_cluster_starts_at_the_edge() {
        let layout = BarLayout::new(1920.0);
        let load = vec![crate::features::bar::modules::processor(12)];

        // An absent compositor empties the workspace module; the load readings must not be left
        // hanging in space where the pills would have been. Their island claims the bar's edge,
        // and the reading sits a padding's width inside it.
        assert_eq!(
            layout.left_row(left_only(&load))[0].bounds.x,
            EDGE_PADDING + Spacing::STANDARD.slice_padding(&load)
        );
    }

    #[test]
    fn the_left_cluster_stops_at_the_clock_and_keeps_nothing_by_exception() {
        let layout = BarLayout::new(1920.0);
        let load = [
            crate::features::bar::modules::processor(12),
            crate::features::bar::modules::ram(40),
        ];

        // Enough workspaces to fill the space up to the center: unlike the indicator, a reading
        // nobody can see is only a missing number, never an unreachable control.
        let mut lane = vec![ModuleContent::workspaces(workspaces(40, 0))];
        lane.extend(load.iter().cloned());
        let lane = flat(lane);
        let placed = layout.left_row(on_the_left(&lane));

        assert_eq!(
            placed
                .iter()
                .filter(|item| item.module.id != ModuleId::Workspaces)
                .count(),
            0,
            "the readings are dropped rather than drawn under what stops them"
        );
    }

    #[test]
    fn both_clusters_resolve_a_press_and_never_collide() {
        let layout = BarLayout::new(1920.0);
        let load = vec![crate::features::bar::modules::processor(12)];
        let row = bell(IndicatorState::Empty);
        let modules = BarModules {
            left: &load,
            right: &row,
            ..Default::default()
        };

        let left = layout.left_row(left_only(&load))[0].bounds;
        let right = layout.right_row(right(&row))[0].bounds;

        assert!(left.x + left.width < right.x);
        assert_eq!(
            layout.hit(left.x + 1.0, left.y + 1.0, modules),
            Some(BarIntent::ActivateModule(ModuleId::Processor))
        );
        assert_eq!(
            layout.hit(right.x + 1.0, right.y + 1.0, modules),
            Some(BarIntent::ActivateModule(ModuleId::Notifications))
        );
        // Hover names the same identity a press resolves, on either side.
        assert_eq!(
            layout.hover(left.x + 1.0, left.y + 1.0, modules),
            Some(BarZone::Module(ModuleId::Processor))
        );
    }

    #[test]
    fn hovering_a_read_only_module_draws_nothing_extra() {
        let layout = BarLayout::new(1920.0);
        let load = vec![
            crate::features::bar::modules::processor(12),
            crate::features::bar::modules::ram(40),
        ];
        let row = bell(IndicatorState::Empty);
        let center = a_clock();
        let modules = BarModules {
            left: &load,
            center: &center,
            right: &row,
        };

        let mut labels = Vec::new();
        let hovered = layout.scene(
            modules,
            Some(BarZone::Module(ModuleId::Ram)),
            1.0,
            &mut labels,
            COLORS,
        );

        // A RAM reading is not a control. Neither its ink nor its plate changes.
        let mut labels = Vec::new();
        assert_eq!(
            hovered,
            layout.scene(modules, None, 1.0, &mut labels, COLORS)
        );
    }

    #[test]
    fn a_module_with_a_reading_is_wider_than_a_glyph_alone() {
        let bare = crate::features::bar::modules::notifications(IndicatorState::Empty);
        let valued = crate::features::bar::modules::date("08-12");

        assert!(Spacing::STANDARD.module_width(&valued) > Spacing::STANDARD.module_width(&bare));
        // The extra width is exactly the gap plus the reading's own character budget.
        assert_eq!(
            Spacing::STANDARD.module_width(&valued) - Spacing::STANDARD.module_width(&bare),
            Spacing::STANDARD.reading + reading_width(&valued.readings[0])
        );
    }

    #[test]
    fn a_measured_reading_overrides_the_character_budget() {
        let mut module = crate::features::bar::modules::date("08-12");
        let budgeted = reading_width(&module.readings[0]);
        module.readings[0].width = Some(97.0);

        assert_eq!(reading_width(&module.readings[0]), 97.0);
        assert_ne!(budgeted, 97.0);
        // And the module's own width follows the measurement, so the row and the text agree.
        assert_eq!(
            Spacing::STANDARD.module_width(&module),
            MODULE_PADDING_X * 2.0 + MODULE_GLYPH_WIDTH + Spacing::STANDARD.reading + 97.0
        );
    }

    #[test]
    fn the_throughput_pair_wears_a_color_per_direction() {
        let module = crate::features::bar::modules::network_throughput(
            crate::platform::network::Throughput {
                transmitted: 152,
                received: 208,
            },
        );

        assert_eq!(module.readings.len(), 2);
        assert_eq!(module.readings[0].text, "152 B/s");
        // The received rate runs on from the transmitted one, so it carries the space between
        // them: two readings side by side are two words, not a mark and its reading.
        assert_eq!(module.readings[1].text, " 208 B/s");
        assert_eq!(module.tint, ModuleTint::Normal);
        assert_eq!(module.readings[0].tint, ModuleTint::Danger);
        assert_eq!(module.readings[1].tint, ModuleTint::Accent);
    }

    #[test]
    fn a_mark_spelled_with_two_glyphs_still_gets_one_box() {
        let pair = crate::features::bar::modules::network_throughput(
            crate::platform::network::Throughput {
                transmitted: 152,
                received: 208,
            },
        );
        let single = crate::features::bar::modules::date("08-12");

        // One box per mark, however many glyphs spell it. The pair paints no wider than the
        // widest single mark on the row, so a box per glyph left it centered in twice the room it
        // needed — half a slot of nothing between the arrows and the rate they belong to.
        assert_eq!(pair.glyph.chars().count(), 2);
        assert_eq!(glyph_slot_width(&pair), MODULE_GLYPH_WIDTH);
        assert_eq!(glyph_slot_width(&single), glyph_slot_width(&pair));
    }

    #[test]
    fn a_narrow_bar_keeps_whatever_the_lane_put_at_its_edge() {
        let row = product_right_edge();

        // Wide enough for both.
        assert_eq!(BarLayout::new(1920.0).right_row(right(&row)).len(), 2);

        // Too narrow for the pair: the inner one goes first, so the survivor keeps its position
        // against the edge rather than sliding right as its neighbour disappears. The guarantee
        // is positional — the lane's last module is the row's anchor — and which module that is
        // became the file's decision when the lanes did. This shell's own lane ends at the date.
        let cramped = BarLayout::new(200.0);
        let placed = cramped.right_row(right(&row));
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].module.id, ModuleId::Date);
        assert_eq!(
            placed[0].bounds.x + placed[0].bounds.width,
            200.0 - EDGE_PADDING - Spacing::STANDARD.padding_solo()
        );

        // Absurdly narrow still draws it: a bar with nothing at its own edge is a bar that reads
        // as broken, whatever the file put there.
        let sliver = BarLayout::new(64.0);
        let placed = sliver.right_row(right(&row));
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].module.id, ModuleId::Date);
    }

    #[test]
    fn the_clock_stays_put_as_workspaces_come_and_go() {
        let row = bell(IndicatorState::Empty);
        let center = a_clock();
        let modules = clock_and_right(&center, &row);
        let layout = BarLayout::new(1920.0);
        let mut labels = Vec::new();

        let one = layout
            .scene(modules, None, 1.0, &mut labels, COLORS)
            .text
            .iter()
            .find(|text| text.content == "14:32")
            .expect("the time is drawn")
            .baseline;
        let mut labels = Vec::new();
        let six = layout
            .scene(modules, None, 1.0, &mut labels, COLORS)
            .text
            .iter()
            .find(|text| text.content == "14:32")
            .expect("the time is drawn")
            .baseline;

        // A centered clock that moved with its neighbours would twitch on every workspace change.
        assert_eq!(one, six);
    }

    /// With no ground the bar paints nothing of its own: what is not a plate is the wallpaper.
    #[test]
    fn a_bar_without_a_ground_paints_nothing_behind_its_plates() {
        let row = bell(IndicatorState::Empty);
        let mut labels = Vec::new();
        let scene = BarLayout::new(1920.0).scene(right(&row), None, 1.0, &mut labels, COLORS);

        assert!(
            scene.shapes.iter().all(|shape| shape.bounds.width < 1920.0),
            "nothing spans the bar"
        );
    }

    /// A ground floats: the wallpaper reads around it on all four sides, and it moves the
    /// plates a rung up.
    ///
    /// Both halves matter. Drawn edge to edge and square it is a band painted across the screen,
    /// which is the one thing a floating bar is not — and a plate keeping the floor's own colour
    /// makes the whole bar one flat tone, with every group a file spells out invisible inside it.
    #[test]
    fn a_ground_floats_clear_of_every_edge_and_lifts_the_plates_off_it() {
        let palette = &Theme::DEFAULT.palette;
        let grounded = BarColors::resolve(palette, true);
        let floating = BarColors::resolve(palette, false);

        assert_eq!(grounded.ground, Some(palette.background));
        assert_eq!(floating.ground, None);
        assert_eq!(floating.island, palette.background, "on the wallpaper");
        assert_ne!(
            grounded.island, palette.background,
            "a plate the colour of the ground under it is not a plate"
        );
        assert_eq!(grounded.island, palette.surface, "one rung up");

        let margin = standard_margin(true);
        let layout = BarLayout::sized(
            1920.0,
            BarShape {
                margin,
                spacing: Spacing::STANDARD,
                padding: Edges::ZERO,
                rounding: Rounding::CAPSULE,
                ground: true,
            },
        );
        let height = bar_height(margin, Edges::ZERO) as f32;
        let row = bell(IndicatorState::Empty);
        let mut labels = Vec::new();
        let scene = layout.scene(right(&row), None, 1.0, &mut labels, grounded);

        // The outline the bar occupies, which is what "floating" is about. The shape actually
        // painted may be shorter than it — see `the_ground_is_painted_once_at_each_end`.
        let ground = layout.bar_box();
        assert_eq!(
            scene.shapes[0].fill, palette.background,
            "painted first, under all"
        );
        // Held in from all four edges, which is the whole of what "floating" means: whatever is
        // behind the bar reads around it rather than being covered to the screen's own edge.
        assert!(ground.x > 0.0, "clear of the left edge");
        assert!(ground.y > 0.0, "clear of the top");
        assert!(ground.x + ground.width < 1920.0, "clear of the right edge");
        assert!(ground.y + ground.height < height, "clear of the bottom");
        // Evenly, because with a ground it is the plate that hangs rather than the islands.
        assert_eq!(ground.x, 1920.0 - (ground.x + ground.width));
        assert_eq!(ground.y, height - (ground.y + ground.height));

        // The ground is the row, not a frame around it: same top, same height. A plate that held
        // its contents in the way an island holds its readings would be a second inset nobody
        // asked for, and the bar would be taller for it.
        assert_eq!(ground.y, layout.island_top(), "the row's own top");
        assert_eq!(ground.height, ISLAND_HEIGHT, "and its own height");

        // What sits on it is told apart by colour alone, the ends included. This scene names
        // only a right lane, so it is the far end its one plate reaches.
        let island = scene.shapes[1];
        assert_eq!(island.bounds.y, ground.y, "the same row");
        assert_eq!(
            island.bounds.x + island.bounds.width,
            ground.x + ground.width,
            "and the same far end"
        );
        assert!(
            scene.shapes[1..]
                .iter()
                .all(|shape| shape.fill != palette.background),
            "nothing else is painted in the ground's own colour"
        );
    }

    /// The row begins and ends exactly where the ground does.
    ///
    /// Not held in from it. A plate that started a padding inside the ground would leave a band
    /// of the floor showing before the first module and after the last — something extra between
    /// two things that are meant to read as one shape in two tones. The ground is the row's own
    /// ground: same top, same height, same ends.
    ///
    /// The caps do land on the same pixels, and one is drawn over the other. That is the whole
    /// intent, and it is what this holds: it was tried the other way and the gap read worse than
    /// the seam it was avoiding.
    #[test]
    fn the_row_begins_and_ends_exactly_where_the_ground_does() {
        let list = workspaces(3, 0);
        let held = pills(&list);
        let row = flat(crate::features::bar::modules::right_edge(
            "08-12",
            Some(IndicatorState::Empty),
        ));
        let center = a_clock();
        let modules = BarModules {
            left: &held,
            center: &center,
            right: &row,
        };
        let shape = BarShape {
            margin: standard_margin(true),
            spacing: Spacing::STANDARD,
            padding: Edges::ZERO,
            rounding: Rounding::CAPSULE,
            ground: true,
        };
        let layout = BarLayout::sized(1920.0, shape);
        let ground = layout.bar_box();

        assert_eq!(layout.content_left(), ground.x, "the row's own near end");
        assert_eq!(
            layout.content_right(),
            ground.x + ground.width,
            "and its own far end"
        );

        // Read off the plates the lanes actually drew, not off the numbers above: the row's edges
        // are where a module may start, and a plate's own padding is what reaches back to them.
        let first = module_islands(Spacing::STANDARD, &layout.left_row(modules))
            .into_iter()
            .next()
            .expect("the left lane drew a plate");
        let last = module_islands(Spacing::STANDARD, &layout.right_row(modules))
            .into_iter()
            .next_back()
            .expect("the right lane drew a plate");
        assert_eq!(first.x, ground.x, "flush at the near end");
        assert_eq!(
            last.x + last.width,
            ground.x + ground.width,
            "and at the far end"
        );
        assert_eq!(first.y, ground.y, "and on the same row");
        assert_eq!(first.height, ground.height);
    }

    /// Each end of the bar is painted once.
    ///
    /// Two shapes with the same outline in two colours do not composite to the one on top. A
    /// smoothed edge is a coverage, so a cap drawn over its own twin adds the two: at half
    /// coverage the pixel lands three-quarters opaque instead of half, in a mixture of both
    /// tones. Up to nine tenths too much edge, at the two ends of the bar and nowhere else —
    /// exactly where a person sees a flaw and cannot say what it is.
    ///
    /// So where a plate already caps an end, the ground stops a radius short of it and squares
    /// that corner. A radius short is under the plate's own opaque middle: at the far side of a
    /// cap the plate covers the whole row, so nothing of the ground's squared edge can be seen.
    /// Where no plate reaches, the ground keeps its own cap and is the only thing drawn there.
    #[test]
    fn the_ground_is_painted_once_at_each_end() {
        let list = workspaces(3, 0);
        let held = pills(&list);
        let row = flat(crate::features::bar::modules::right_edge(
            "08-12",
            Some(IndicatorState::Empty),
        ));
        let center = a_clock();
        let shape = BarShape {
            margin: standard_margin(true),
            spacing: Spacing::STANDARD,
            padding: Edges::ZERO,
            rounding: Rounding::CAPSULE,
            ground: true,
        };
        let layout = BarLayout::sized(1920.0, shape);
        let colors = BarColors::resolve(&Theme::DEFAULT.palette, true);
        let outline = layout.bar_box();
        let radius = Rounding::CAPSULE.of(ISLAND_HEIGHT);

        let painted = |modules: BarModules<'_>| {
            let mut labels = Vec::new();
            let scene = layout.scene(modules, None, 1.0, &mut labels, colors);
            (scene.shapes[0].bounds, scene.shapes[0].radii)
        };

        // Both ends capped: the ground draws no cap at all, and stops where the plates are solid.
        let (bounds, radii) = painted(BarModules {
            left: &held,
            center: &center,
            right: &row,
        });
        assert_eq!(bounds.x, outline.x + radius, "a radius inside the near end");
        assert_eq!(
            bounds.x + bounds.width,
            outline.x + outline.width - radius,
            "and inside the far one"
        );
        assert_eq!(
            radii,
            CornerRadii::all(0.0),
            "so it turns no corner of its own"
        );

        // One end bare: that cap is the ground's, because nothing else is drawing it.
        let (bounds, radii) = painted(BarModules {
            left: &[],
            center: &center,
            right: &row,
        });
        assert_eq!(bounds.x, outline.x, "the near end is the ground's own");
        assert_eq!(radii.top_left, radius);
        assert_eq!(radii.bottom_left, radius);
        assert_eq!(radii.top_right, 0.0, "the far one is still the plate's");

        // Nothing on the bar: the ground is the whole shape, as it always was.
        let (bounds, radii) = painted(BarModules::default());
        assert_eq!(bounds, outline);
        assert_eq!(radii, CornerRadii::all(radius));
    }

    /// Padding is the inside of the box the margin is outside of.
    ///
    /// It holds the row in from the bar's own edge on every side, and the two vertical sides take
    /// room: a bar told to keep air above and below its row is a taller bar, and reserves it.
    /// Nothing at all until a file asks, which is what keeps the row where it has always been.
    #[test]
    fn padding_holds_the_row_in_from_the_bar_s_own_edge() {
        let margin = standard_margin(true);
        let bare = BarShape {
            margin,
            spacing: Spacing::STANDARD,
            padding: Edges::ZERO,
            rounding: Rounding::CAPSULE,
            ground: true,
        };
        let padded = BarShape {
            padding: Edges {
                top: 4.0,
                bottom: 4.0,
                left: 10.0,
                right: 10.0,
            },
            ..bare
        };

        let (a, b) = (
            BarLayout::sized(1920.0, bare),
            BarLayout::sized(1920.0, padded),
        );
        assert_eq!(b.island_top() - a.island_top(), 4.0, "down from the top");
        assert_eq!(
            b.content_left() - a.content_left(),
            10.0,
            "in from the left"
        );
        assert_eq!(a.content_right() - b.content_right(), 10.0, "and the right");

        // The bar's own plate keeps its ends where they were — padding is inside it, not outside.
        let (ga, gb) = (a.bar_box(), b.bar_box());
        assert_eq!(gb.x, ga.x, "the plate begins where the margin says");
        assert_eq!(gb.width, ga.width, "and ends there");
        assert_eq!(
            gb.height - ga.height,
            8.0,
            "and grows to hold what it holds in"
        );

        // Vertical padding is room the bar takes, so it is room the bar reserves.
        assert_eq!(
            bar_height(margin, padded.padding),
            bar_height(margin, Edges::ZERO) + 8
        );
        // Sideways costs nothing: the bar is as wide as the output either way.
        let sideways = Edges {
            left: 20.0,
            right: 20.0,
            ..Edges::ZERO
        };
        assert_eq!(
            bar_height(margin, sideways),
            bar_height(margin, Edges::ZERO)
        );
    }

    /// With padding, no plate reaches the ground's ends — so the ground draws its own caps again.
    ///
    /// The end that a plate used to cap is bare now, and the rule that decides which caps are
    /// drawn reads the plates rather than the file: it answers this without being told.
    #[test]
    fn a_padded_bar_caps_its_own_ends() {
        let list = workspaces(3, 0);
        let held = pills(&list);
        let row = flat(crate::features::bar::modules::right_edge(
            "08-12",
            Some(IndicatorState::Empty),
        ));
        let modules = BarModules {
            left: &held,
            center: &[],
            right: &row,
        };
        let shape = BarShape {
            margin: standard_margin(true),
            spacing: Spacing::STANDARD,
            padding: Edges {
                left: 8.0,
                right: 8.0,
                ..Edges::ZERO
            },
            rounding: Rounding::CAPSULE,
            ground: true,
        };
        let layout = BarLayout::sized(1920.0, shape);
        let colors = BarColors::resolve(&Theme::DEFAULT.palette, true);
        let mut labels = Vec::new();
        let scene = layout.scene(modules, None, 1.0, &mut labels, colors);

        let outline = layout.bar_box();
        let ground = scene.shapes[0];
        assert_eq!(ground.bounds, outline, "the whole plate is painted");
        assert_eq!(
            ground.radii,
            CornerRadii::all(Rounding::CAPSULE.of(outline.height)),
            "and both caps are its own, because nothing else reaches them"
        );
        for plate in scene.shapes[1..].iter() {
            assert!(plate.bounds.x > outline.x, "no plate reaches the near end");
            assert!(
                plate.bounds.x + plate.bounds.width < outline.x + outline.width,
                "nor the far one"
            );
        }
    }

    /// A bar with no ground puts its row in exactly the same place.
    ///
    /// The ground changes what is painted, never where anything sits — which is what lets a
    /// person turn it on and off without every module moving under them.
    #[test]
    fn a_ground_moves_nothing_on_the_row() {
        let bare = BarLayout::new(1920.0);
        let grounded = BarLayout::sized(
            1920.0,
            BarShape {
                margin: standard_margin(false),
                spacing: Spacing::STANDARD,
                padding: Edges::ZERO,
                rounding: Rounding::CAPSULE,
                ground: true,
            },
        );
        assert_eq!(bare.content_left(), grounded.content_left());
        assert_eq!(bare.content_right(), grounded.content_right());
        assert_eq!(bare.island_top(), grounded.island_top());
    }

    /// Every gap separates two things, so no measure can put air where there is only one.
    ///
    /// The half of the file's new powers that matters most: a person raising `reading` must not
    /// widen a module that is only a mark, and a lone module's plate must hold no module gap.
    /// The spaces exist between pairs — set to anything, they appear nowhere a pair does not.
    #[test]
    fn no_measure_puts_air_where_there_is_only_one_thing() {
        let wide = Spacing {
            reading: 40.0,
            module: 40.0,
            ..Spacing::STANDARD
        };

        // A mark-only module is exactly a slot wide, whatever the reading gap is set to.
        let bare = crate::features::bar::modules::notifications(IndicatorState::Empty);
        assert_eq!(
            wide.module_width(&bare),
            Spacing::STANDARD.module_width(&bare),
            "a module with no reading has nothing to hold apart"
        );
        // And one with a reading grows by exactly the difference, once.
        let valued = crate::features::bar::modules::date("08-12");
        assert_eq!(
            wide.module_width(&valued) - Spacing::STANDARD.module_width(&valued),
            40.0 - Spacing::STANDARD.reading,
            "one gap, for the one seam it names"
        );

        // A single pill spans its own width alone, whatever the pill gap is set to.
        let one = workspaces(1, 0);
        assert_eq!(
            Spacing {
                pills: 40.0,
                ..Spacing::STANDARD
            }
            .pill_span(&one, f32::INFINITY),
            Spacing::STANDARD.pill_span(&one, f32::INFINITY)
        );
    }

    /// The reading gap exists only when a drawn mark and a measurable reading both do.
    ///
    /// All four combinations, because "is there really a gap" is a question about the missing
    /// halves: a mark alone, readings alone, and a reading that measures nothing all have one
    /// side absent, and air beside an absent thing is a hole a person sees and cannot name. The
    /// paint follows the same rule as the width, or the two would disagree about where the
    /// readings start.
    #[test]
    fn the_reading_gap_needs_both_of_its_sides_visible() {
        let spacing = Spacing {
            reading: 40.0,
            ..Spacing::STANDARD
        };
        let slot = MODULE_GLYPH_WIDTH;

        // Mark and reading: the gap, once.
        let both = crate::features::bar::modules::date("08-12");
        let words: f32 = both.readings.iter().map(reading_width).sum();
        assert_eq!(spacing.intrinsic_width(&both), slot + 40.0 + words);

        // A mark alone: exactly its slot.
        let mark_only = crate::features::bar::modules::notifications(IndicatorState::Empty);
        assert_eq!(spacing.intrinsic_width(&mark_only), slot);

        // Readings alone: exactly their words, from the module's own edge.
        let mut wordy = crate::features::bar::modules::date("08-12");
        wordy.glyph = "";
        assert_eq!(spacing.intrinsic_width(&wordy), words);

        // A reading that measures nothing is not a side either.
        let mut hollow = crate::features::bar::modules::date("");
        hollow.readings[0].width = Some(0.0);
        assert_eq!(spacing.intrinsic_width(&hollow), slot);

        // And the paint follows the width's rule, not one of its own: a glyphless module's
        // reading starts at the module's own edge, and no empty mark reaches the renderer.
        let center = flat(vec![wordy.clone()]);
        let modules = BarModules {
            center: &center,
            ..Default::default()
        };
        let layout = BarLayout::sized(
            1920.0,
            BarShape {
                spacing,
                ..BarShape::standard()
            },
        );
        let mut labels = Vec::new();
        let scene = layout.scene(modules, None, 1.0, &mut labels, COLORS);
        let placed = layout.center_row(modules)[0].bounds;
        let reading = scene
            .text
            .iter()
            .find(|text| text.content == "08-12")
            .expect("the reading is drawn");
        assert_eq!(
            reading.baseline.0, placed.x,
            "no slot and no gap before a reading with no mark beside it"
        );
        assert!(
            !scene
                .icon_glyphs
                .iter()
                .any(|glyph| glyph.content.is_empty()),
            "an empty mark never reaches the renderer"
        );
    }

    /// Text centers on the measured line anchor once a paint has taken one, and on the budget
    /// until then.
    ///
    /// The anchor is what `align-items: center` centers: the font's own line, ascent above the
    /// baseline and descent below, measured once per style. The budget is a share of the size
    /// declared for faces nobody measured — it only ever decides a frame no renderer has seen.
    #[test]
    fn text_centers_on_the_measured_anchor_once_one_exists() {
        assert_eq!(
            centered_baseline(0.0, 30.0, 16.0, None),
            15.0 + 16.0 * CAP_CENTER,
            "the budget stands until something measures"
        );
        assert_eq!(
            centered_baseline(0.0, 30.0, 16.0, Some(0.30)),
            15.0 + 16.0 * 0.30,
            "and the measurement replaces it, scaled by the size it centers"
        );
        // The anchor is per unit of size, so both label sizes share one measurement.
        assert_eq!(
            centered_baseline(0.0, 18.0, 12.0, Some(0.30)),
            9.0 + 12.0 * 0.30
        );

        // The layout hands its own anchor to the scene's words.
        let with_anchor = BarLayout::new(1920.0).with_text_anchor(Some(0.25));
        let row = bell(IndicatorState::Empty);
        let held = pills(&workspaces(1, 0));
        let modules = bar(&held, &row);
        let mut labels = Vec::new();
        let anchored = with_anchor.scene(modules, None, 1.0, &mut labels, COLORS);
        let mut labels = Vec::new();
        let budgeted = BarLayout::new(1920.0).scene(modules, None, 1.0, &mut labels, COLORS);
        let pill_label = |scene: &BarScene<'_>| scene.text[0].baseline.1;
        assert_ne!(
            pill_label(&anchored),
            pill_label(&budgeted),
            "a measured font moves every word to its real center"
        );
    }

    /// A plate hugs exactly what is on it: a mark, some words, or the two and one gap.
    ///
    /// The three drawings that define the row. `|mark|` and `|words|` carry nothing on the side
    /// the other half would have taken, and `|mark gap words|` ends where the words end — no
    /// trailing air. The measured width used to carry two pixels of clipping insurance, which put
    /// exactly that air after every reading: the module ended, the plate went on, and nothing a
    /// person could point at explained the difference.
    #[test]
    fn a_plate_hugs_exactly_what_is_on_it() {
        let spacing = Spacing::STANDARD;

        // |mark|: the slot, nothing else.
        let mark_only = crate::features::bar::modules::notifications(IndicatorState::Empty);
        assert_eq!(spacing.intrinsic_width(&mark_only), MODULE_GLYPH_WIDTH);

        // |words|: the measured words, nothing else.
        let mut words_only = crate::features::bar::modules::date("08-12");
        words_only.glyph = "";
        words_only.readings[0].width = Some(37.0);
        assert_eq!(spacing.intrinsic_width(&words_only), 37.0);

        // |mark gap words|: the sum of the three, and the words' own edge is the module's.
        let mut both = crate::features::bar::modules::date("08-12");
        both.readings[0].width = Some(37.0);
        assert_eq!(
            spacing.intrinsic_width(&both),
            MODULE_GLYPH_WIDTH + spacing.reading + 37.0
        );

        // And the paint agrees: the last thing drawn ends where the module does, so the plate's
        // padding is the only air after it. The clip box may reach further — that is insurance
        // against an output's scale rounding, not room the row reserved.
        let center = flat(vec![both.clone()]);
        let modules = BarModules {
            center: &center,
            ..Default::default()
        };
        let layout = BarLayout::new(1920.0);
        let mut labels = Vec::new();
        let scene = layout.scene(modules, None, 1.0, &mut labels, COLORS);
        let placed = layout.center_row(modules)[0].bounds;
        let words = scene
            .text
            .iter()
            .find(|text| text.content == "08-12")
            .expect("the reading is drawn");
        assert_eq!(
            words.baseline.0 + 37.0,
            placed.x + placed.width,
            "the words end exactly where the module does"
        );
    }

    /// The relations between the plates are this shell's, whatever the file makes the air.
    ///
    /// One `padding` moves all three kinds of plate together: a solo plate keeps six less than a
    /// run's — one short reading swims in a full run's air — and the pills' plate two less. The
    /// tray keeps half the module gap, because icons alone sit as a set rather than a list. A
    /// file says how much; how the kinds relate is design, and floored at nothing so a small
    /// number cannot turn an inset negative.
    #[test]
    fn the_relations_between_the_measures_are_the_shells_own() {
        for padding in [0.0, 4.0, 18.0, 30.0] {
            let spacing = Spacing {
                padding,
                ..Spacing::STANDARD
            };
            assert_eq!(spacing.padding_solo(), (padding - 6.0).max(0.0));
            assert_eq!(spacing.padding_pills(), (padding - 2.0).max(0.0));
        }
        for module in [0.0, 6.0, 12.0, 40.0] {
            let spacing = Spacing {
                module,
                ..Spacing::STANDARD
            };
            assert_eq!(spacing.tray(), module * 0.5);
            let tray = [
                crate::features::bar::modules::tray(1, &tray_item()),
                crate::features::bar::modules::tray(2, &tray_item()),
            ];
            assert_eq!(
                spacing.gap_between(&tray[0], &tray[1]),
                module * 0.5,
                "two icons keep half of {module}"
            );
        }
    }

    /// The two marks the row draws a size up carry no plate.
    ///
    /// Three decisions about the same pair — the slot each is given, the size each is set at, and
    /// whether anything is drawn under it. They agreed on the first two and parted on the third,
    /// with nothing anywhere saying why: the door into the control center sat on a plate and the
    /// power profile beside it did not.
    ///
    /// Neither is a reading. The profile is one glyph that is entirely its own state, the door is
    /// a way through, and a plate around either says "here is a control" about something already
    /// saying so. A file may still ask for one — that is what naming them outside `bare` means.
    #[test]
    fn the_marks_drawn_a_size_up_carry_no_plate() {
        let flanks = [ModuleId::ControlCenter, ModuleId::PowerProfile];
        for id in flanks {
            let module = ModuleContent::glyph(id, "x", ModuleTint::Normal);
            assert_eq!(
                glyph_slot_width(&module),
                FLANK_SLOT_WIDTH,
                "{id:?} is given the wider slot"
            );
            assert_eq!(
                glyph_size(&module),
                FLANK_GLYPH_SIZE,
                "{id:?} is set larger"
            );
            assert!(
                !module.plated,
                "{id:?} is drawn a size up and still sits on a plate"
            );
        }

        // The window's mark is the third drawn a size up — and the only one that keeps its
        // plate and its words. The flanks say "control" with their size; this one says "a
        // window's name, not a reading", so the size travels alone while the plate stays.
        let window =
            crate::features::bar::modules::window_title("Firefox").expect("a named window");
        assert_eq!(
            glyph_slot_width(&window),
            FLANK_SLOT_WIDTH,
            "the window's mark is given the wider slot"
        );
        assert_eq!(glyph_size(&window), FLANK_GLYPH_SIZE, "and set larger");
        assert!(window.plated, "while its plate stays under the words");

        // And the row's readings are the other way on all three, which is what makes it a pair
        // rather than a list of exceptions.
        for id in [ModuleId::Processor, ModuleId::Date, ModuleId::Clock] {
            let module = ModuleContent::glyph(id, "x", ModuleTint::Normal);
            assert_eq!(glyph_slot_width(&module), MODULE_GLYPH_WIDTH);
            assert_eq!(glyph_size(&module), LABEL_SIZE);
            assert!(module.plated, "{id:?} is a reading and reads on a plate");
        }
    }

    /// A title nothing has measured, long enough that a narrow lane cannot hold all of it.
    fn a_long_title() -> Vec<ModuleContent> {
        flat(vec![
            crate::features::bar::modules::window_title(&"a long window title ".repeat(5))
                .expect("a named window"),
        ])
    }

    /// The title is measured against the room, not against a count of characters.
    ///
    /// It is the one module on the row whose length somebody else writes, so it is the one the
    /// row squeezes: a wide bar draws all of it, a narrow one draws what it can, and neither
    /// loses it. What the words end against is a box, which is where the ellipsis comes from.
    #[test]
    fn the_title_takes_the_room_its_lane_has_and_no_more() {
        let row = a_long_title();
        let wide = BarLayout::new(2560.0).right_row(right(&row));
        let narrow = BarLayout::new(900.0).right_row(right(&row));

        assert_eq!(wide.len(), 1, "a wide lane keeps the title");
        assert_eq!(narrow.len(), 1, "and so does a narrow one");
        assert_eq!(
            wide[0].bounds.width,
            Spacing::STANDARD.intrinsic_width(&row[0]),
            "asked for its whole reading and got it"
        );
        assert!(
            narrow[0].bounds.width < wide[0].bounds.width,
            "the narrow lane gave back what it had to"
        );
        assert!(
            narrow[0].bounds.width >= Spacing::STANDARD.min_title_width(&row[0]),
            "and never went under the floor"
        );
        // Squeezed against its lane's own limit and no further: what it gave back is exactly
        // what the lane did not have.
        let limit = BarLayout::new(900.0).center_left(right(&row))
            + Spacing::STANDARD.plate
            + Spacing::STANDARD.padding_solo();
        assert!(
            narrow[0].bounds.x >= limit,
            "and stopped at the center's edge"
        );
    }

    /// A title takes the room its lane has left, never the room its plate mates stand in: a run
    /// is placed from one end, so a greedy title there drops them whenever a name grows. Both
    /// ends, because one lane passing is not evidence about the other.
    #[test]
    fn a_squeezed_title_leaves_its_plate_mates_their_room() {
        let mate = crate::features::bar::modules::network_throughput(
            crate::platform::network::Throughput {
                transmitted: 152,
                received: 208,
            },
        );
        let mate_width = Spacing::STANDARD.intrinsic_width(&mate);
        let title = a_long_title().remove(0);
        let intrinsic = Spacing::STANDARD.intrinsic_width(&title);
        let layout = BarLayout::new(900.0);
        let ends = flat(vec![mate.clone(), title.clone()]);
        let starts = flat(vec![title, mate]);

        for (lane, placed) in [
            ("right", layout.right_row(right(&ends))),
            ("left", layout.left_row(on_the_left(&starts))),
        ] {
            let width = |id| {
                let found = placed.iter().find(|module| module.module.id == id)?;
                Some(found.bounds.width)
            };
            assert_eq!(
                width(ModuleId::NetworkThroughput),
                Some(mate_width),
                "{lane}: the plate mate still measures its own reading"
            );
            let title_width =
                width(ModuleId::WindowTitle).unwrap_or_else(|| panic!("{lane}: the title is kept"));
            assert!(
                title_width < intrinsic,
                "{lane}: and the title is the one that gave room back"
            );
        }
    }

    /// Under the floor the title is dropped like any other module, rather than drawn as a mark
    /// beside an ellipsis that names nothing.
    #[test]
    fn a_lane_with_no_room_for_words_drops_the_title() {
        let mut row = a_long_title();
        row.extend(flat(vec![crate::features::bar::modules::clock("14:32")]));
        let placed = BarLayout::new(320.0).right_row(right(&row));

        assert!(
            placed
                .iter()
                .all(|module| module.module.id != ModuleId::WindowTitle),
            "a sliver of a title is not a title"
        );
        assert!(
            placed
                .iter()
                .any(|module| module.module.id == ModuleId::Clock),
            "and the module beside it is still drawn"
        );
    }

    /// What is painted agrees with what was placed: a squeezed title's words are cut against the
    /// module's own edge, with none of the insurance a reading that fits carries past it.
    #[test]
    fn a_squeezed_title_is_cut_against_its_own_box() {
        let row = a_long_title();
        let layout = BarLayout::new(900.0);
        let placed = layout.right_row(right(&row));
        let module = &placed[0];
        let mut labels = Vec::new();
        let scene = layout.scene(right(&row), None, 1.0, &mut labels, COLORS);

        let title = scene
            .text
            .iter()
            .find(|text| text.content.starts_with("a long window title"))
            .expect("the title is drawn");
        let constraint = title.constraint.expect("cut against a box");
        assert_eq!(
            constraint.maximum_width,
            module.bounds.x + module.bounds.width - MODULE_PADDING_X - title.baseline.0,
            "the words end exactly where the module's own padding does"
        );
        assert_eq!(constraint.overflow, TextOverflow::EndEllipsis);
    }

    /// A ground costs the bar no room at all.
    ///
    /// It is painted under the row rather than around it, so turning one on changes what is drawn
    /// and not how much of the screen the bar takes. Both ways of hanging come to the same total:
    /// the islands hang nine above and three below, a plate hangs six and six.
    #[test]
    fn a_ground_takes_no_room_of_its_own() {
        let bare = standard_margin(false);
        let floating = standard_margin(true);

        assert_eq!(
            bar_height(bare, Edges::ZERO),
            42,
            "unchanged, which is the point"
        );
        assert_eq!(
            bar_height(floating, Edges::ZERO),
            bar_height(bare, Edges::ZERO)
        );
        assert_ne!(bare.top, floating.top, "and they do not hang the same way");

        // A margin somebody widened is room the bar actually takes, which is the one thing that
        // does move it.
        let wider = Edges {
            top: floating.top + 10.0,
            ..floating
        };
        assert_eq!(
            bar_height(wider, Edges::ZERO),
            bar_height(floating, Edges::ZERO) + 10
        );
    }

    /// One turn of the corners for the bar's own plate and for the plates on it.
    ///
    /// A ground with square corners under capsule islands reads as two designs sharing a bar.
    #[test]
    fn the_ground_and_the_plates_turn_their_corners_together() {
        let palette = &Theme::DEFAULT.palette;
        let colors = BarColors::resolve(palette, true);
        let row = bell(IndicatorState::Empty);

        for (written, wanted) in [
            (Rounding::new(0.0), 0.0),
            (Rounding::new(8.0), 8.0),
            (Rounding::CAPSULE, ISLAND_HEIGHT * 0.5),
            // Anything past half the height is a capsule, which is why a number is the whole
            // vocabulary: there is nothing a word for the ceiling would add.
            (Rounding::new(999.0), ISLAND_HEIGHT * 0.5),
        ] {
            let layout = BarLayout::sized(
                1920.0,
                BarShape {
                    margin: standard_margin(true),
                    spacing: Spacing::STANDARD,
                    padding: Edges::ZERO,
                    rounding: written,
                    ground: true,
                },
            );
            let mut labels = Vec::new();
            let scene = layout.scene(right(&row), None, 1.0, &mut labels, colors);

            assert_eq!(
                scene.shapes[1].radii,
                CornerRadii::all(wanted),
                "{written:?}: every plate on the bar, the same turn"
            );
            // The ground here is capped by the plate at each end, so what it draws of its own is
            // squared and hidden. Where it keeps a cap, it keeps this turn.
            let mut bare = Vec::new();
            let alone = layout.scene(BarModules::default(), None, 1.0, &mut bare, colors);
            assert_eq!(
                alone.shapes[0].radii,
                CornerRadii::all(wanted),
                "{written:?}: and the bar's own plate, where nothing caps it"
            );
        }
    }

    /// A corner is never turned past the shape it is turning.
    ///
    /// Past half the height the two corners of one side meet and keep going, which does not round
    /// the shape further — it bends the edge back into it.
    #[test]
    fn a_corner_never_bends_back_into_its_own_shape() {
        for height in [4.0, 18.0, 30.0, 42.0] {
            assert_eq!(Rounding::new(1_000.0).of(height), height * 0.5);
            assert_eq!(Rounding::new(0.0).of(height), 0.0);
            assert_eq!(Rounding::new(height * 0.25).of(height), height * 0.25);
        }
    }

    /// The pills are drawn wherever the lane put them, which is the whole point of their being a
    /// module at all.
    ///
    /// They were anchored to the bar's left edge, and every measurement about them started from
    /// that edge rather than from where they sat. A lane naming them anywhere else was read,
    /// accepted, and then drawn in the same place regardless — which is exactly what a person
    /// writing the name would never see reported.
    #[test]
    fn the_pills_are_drawn_where_the_lane_puts_them() {
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 0);
        let held = pills(&list);
        let center = a_clock();

        let on_left = layout.visible_pills(BarModules {
            left: &held,
            center: &center,
            right: &[],
        });
        let on_right = layout.visible_pills(BarModules {
            left: &[],
            center: &center,
            right: &held,
        });
        let in_middle = layout.visible_pills(BarModules {
            left: &[],
            center: &held,
            right: &[],
        });

        for (name, placed) in [
            ("left", &on_left),
            ("right", &on_right),
            ("center", &in_middle),
        ] {
            assert_eq!(placed.len(), list.len(), "{name}: every pill is drawn");
        }

        // On the left they start at the bar's own edge, past the plate's padding.
        assert_eq!(
            on_left[0].bounds.x,
            EDGE_PADDING + Spacing::STANDARD.padding_pills(),
            "the left lane still puts them exactly where they always were"
        );
        // On the right the last one ends against the far edge, the same distance in.
        let last = on_right.last().expect("a pill");
        assert_eq!(
            last.bounds.x + last.bounds.width,
            1920.0 - EDGE_PADDING - Spacing::STANDARD.padding_pills(),
            "the right lane anchors them to its own edge"
        );
        // And in the middle they are centered on the bar with everything else the center holds.
        assert!(
            in_middle[0].bounds.x > on_left[0].bounds.x && last.bounds.x > in_middle[0].bounds.x,
            "the center is between the two, not at either edge"
        );
    }

    #[test]
    fn a_narrow_bar_drops_pills_rather_than_drawing_under_the_clock() {
        let row = bell(IndicatorState::Empty);
        let center = a_clock();
        let many = workspaces(20, 0);
        let held = pills(&many);
        let modules = whole_bar(&held, &center, &row);
        let wide = BarLayout::new(1920.0);
        let narrow = BarLayout::new(200.0);

        assert!(wide.visible_pills(modules).len() > narrow.visible_pills(modules).len());
        // Fewer, and not all-or-nothing. A lane too narrow for every pill shows the ones that
        // fit — the module is not dropped whole the way a reading is, because half a workspace
        // row still tells somebody where they are and half a reading tells them nothing.
        //
        // Swept rather than asserted at one width, because whether a partial row is even
        // reachable depends on what else the bar holds. A sweep that never found one would mean
        // the pills had gone back to all-or-nothing without a single assertion noticing.
        let partial = (200..=1920).step_by(10).any(|width| {
            let count = BarLayout::new(width as f32).visible_pills(modules).len();
            count > 0 && count < many.len()
        });
        assert!(partial, "no width ever showed part of the row");
        let mut labels = Vec::new();
        let shown = narrow.scene(modules, None, 1.0, &mut labels, COLORS);
        // Whatever survived stays clear of the clock's own plate, not merely of its text: the
        // plate is what a person sees, and a pill tucked under its padding still overlaps it.
        for pill in on_islands(&shown) {
            assert!(pill.bounds.x + pill.bounds.width <= center_island(narrow, modules).x);
        }
        // Even an absurdly narrow bar still draws its clock and indicator.
        let sliver = BarLayout::new(64.0);
        assert_eq!(sliver.visible_pills(modules).len(), 0);
        let mut labels = Vec::new();
        let drawn = sliver.scene(modules, None, 1.0, &mut labels, COLORS);
        // The time itself…
        assert_eq!(drawn.text.len(), 1);
        // …and the two marks: the clock's own face and the indicator.
        assert_eq!(drawn.icon_glyphs.len(), 2);
    }

    #[test]
    fn the_modules_beside_the_clock_sit_bare_against_its_plate() {
        let layout = BarLayout::new(1920.0);
        let mut button = crate::features::bar::modules::control_center();
        let mut profile = crate::features::bar::modules::power_profile(
            crate::platform::system_services::PowerProfile::Balanced,
        );
        // Beside the time and on no plate of their own, which is where this shell puts them.
        button.plated = false;
        profile.plated = false;
        let center = vec![
            button,
            crate::features::bar::modules::clock("14:32"),
            profile,
        ];
        let modules = BarModules {
            center: &center,
            ..Default::default()
        };
        // The plate under the time alone: unplated neighbours break the run either side of it.
        let plates = module_islands(Spacing::STANDARD, &layout.center_row(modules));
        assert_eq!(plates.len(), 1, "only the time is on a plate");
        let island = plates[0];

        let (id, bounds) = layout
            .module_geometry_at(
                island.x - Spacing::STANDARD.plate - 1.0,
                standard_island_top() + 1.0,
                modules,
            )
            .expect("the button sits just left of the plate");
        assert_eq!(id, ModuleId::ControlCenter);
        assert!(bounds.x + bounds.width <= island.x);

        let (id, bounds) = layout
            .module_geometry_at(
                island.x + island.width + Spacing::STANDARD.plate + 1.0,
                standard_island_top() + 1.0,
                modules,
            )
            .expect("the profile sits just right of the plate");
        assert_eq!(id, ModuleId::PowerProfile);
        assert!(bounds.x >= island.x + island.width);
    }

    #[test]
    fn exactly_one_pill_is_focused_and_it_reads_differently() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 1);
        let held = pills(&list);
        let mut labels = Vec::new();

        let scene = layout.scene(bar(&held, &row), None, 1.0, &mut labels, COLORS);

        let drawn = on_islands(&scene);
        let pills: Vec<_> = drawn[0..3].iter().map(|pill| pill.fill).collect();
        assert_eq!(
            pills,
            vec![
                COLORS.pill_occupied,
                COLORS.pill_focused,
                COLORS.pill_occupied
            ]
        );
        // The fill is what carries state — the label itself reads the same dark color regardless.
        assert_eq!(scene.text[0].style.color, COLORS.text_on_focus);
        assert_eq!(scene.text[1].style.color, COLORS.text_on_focus);
        // The active pill grows rather than only recoloring — that is how it reads as "the one
        // you're on" even at a glance, without needing to notice a color at all.
        let focused_width = drawn[1].bounds.width;
        let idle_width = drawn[0].bounds.width;
        assert_eq!(focused_width, idle_width * PILL_ACTIVE_WIDTH_FACTOR);
    }

    #[test]
    fn catppuccin_occupied_pills_use_the_reference_secondary_colors() {
        assert_eq!(
            BarColors::resolve(&Palette::CATPPUCCIN_MOCHA, false).pill_occupied,
            Color::srgb8(0xfa, 0xb3, 0x87)
        );
        assert_eq!(
            BarColors::resolve(&Palette::CATPPUCCIN_LATTE, false).pill_occupied,
            Color::srgb8(0xfe, 0x64, 0x0b)
        );
    }

    #[test]
    fn active_is_its_own_hue_and_empty_dims_occupieds() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let list = vec![
            Workspace {
                id: 1,
                output: "DP-1".into(),
                focused: true,
                growth: 1.0,
                output_focused: true,
                windows: 0,
                urgent: false,
            },
            Workspace {
                id: 2,
                output: "DP-1".into(),
                focused: false,
                growth: 0.0,
                output_focused: true,
                windows: 2,
                urgent: false,
            },
            Workspace {
                id: 3,
                output: "DP-1".into(),
                focused: false,
                growth: 0.0,
                output_focused: true,
                windows: 0,
                urgent: false,
            },
        ];
        let held = pills(&list);
        let mut labels = Vec::new();

        let scene = layout.scene(bar(&held, &row), None, 1.0, &mut labels, COLORS);

        let pills = on_islands(&scene);
        assert_eq!(pills[0].fill, COLORS.pill_focused);
        assert_eq!(pills[1].fill, COLORS.pill_occupied);
        assert_eq!(pills[2].fill, COLORS.pill_empty);
        // Active reads as its own hue entirely; empty shares occupied's hue, dimmed.
        assert_ne!(pills[0].fill, pills[1].fill);
        assert_ne!(pills[1].fill.alpha, pills[2].fill.alpha);
        assert_eq!(pills[1].fill.red, pills[2].fill.red);
        assert_eq!(pills[1].fill.green, pills[2].fill.green);
        assert_eq!(pills[1].fill.blue, pills[2].fill.blue);
    }

    #[test]
    fn only_the_focused_outputs_active_workspace_is_accented() {
        let focused = active_workspace("DP-1", true, 1);
        let nonfocused = active_workspace("HDMI-A-1", false, 1);

        assert_eq!(first_pill_fill(&[focused]), COLORS.pill_focused);
        assert_eq!(first_pill_fill(&[nonfocused]), COLORS.pill_occupied);
    }

    #[test]
    fn a_nonfocused_outputs_active_workspace_keeps_occupied_or_empty_styling() {
        let occupied = active_workspace("HDMI-A-1", false, 2);
        let empty = active_workspace("HDMI-A-1", false, 0);

        assert_eq!(
            first_pill_fill(std::slice::from_ref(&occupied)),
            COLORS.pill_occupied
        );
        assert_eq!(first_pill_fill(&[empty]), COLORS.pill_empty);
        assert_eq!(
            pill_width(&occupied),
            PILL_HEIGHT * PILL_ACTIVE_WIDTH_FACTOR
        );
    }

    #[test]
    fn changing_output_focus_moves_the_accent_between_active_workspaces() {
        let mut first = active_workspace("DP-1", true, 1);
        let mut second = active_workspace("HDMI-A-1", false, 1);

        assert_eq!(first_pill_fill(&[first.clone()]), COLORS.pill_focused);
        assert_eq!(first_pill_fill(&[second.clone()]), COLORS.pill_occupied);

        first.output_focused = false;
        second.output_focused = true;
        assert_eq!(first_pill_fill(&[first]), COLORS.pill_occupied);
        assert_eq!(first_pill_fill(&[second]), COLORS.pill_focused);
    }

    #[test]
    fn an_urgent_pill_reads_in_the_danger_color_and_stays_legible() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let mut list = workspaces(1, 0);
        list[0].focused = false;
        list[0].urgent = true;
        let held = pills(&list);
        let mut labels = Vec::new();

        let scene = layout.scene(bar(&held, &row), None, 1.0, &mut labels, COLORS);

        assert_eq!(on_islands(&scene)[0].fill, COLORS.pill_urgent);
        assert_eq!(scene.text[0].style.color, COLORS.text_on_focus);
    }

    #[test]
    fn focus_still_outranks_urgency_in_the_rendered_fill() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        // Defense-in-depth: `Bars::mark_urgent` refuses this combination, but the renderer
        // should still resolve it sanely if it ever occurred.
        let mut list = workspaces(1, 0);
        list[0].urgent = true;
        let held = pills(&list);
        let mut labels = Vec::new();

        let scene = layout.scene(bar(&held, &row), None, 1.0, &mut labels, COLORS);

        assert_eq!(on_islands(&scene)[0].fill, COLORS.pill_focused);
    }

    #[test]
    fn the_indicator_reads_differently_in_each_state() {
        let layout = BarLayout::new(1920.0);
        let colour = |state| {
            let mut labels = Vec::new();
            let row = bell(state);
            let scene = layout.scene(right(&row), None, 1.0, &mut labels, COLORS);
            scene.icon_glyphs[scene.icon_glyphs.len() - 1].style.color
        };

        assert_ne!(
            colour(IndicatorState::Empty),
            colour(IndicatorState::Holding)
        );
        assert_ne!(
            colour(IndicatorState::Holding),
            colour(IndicatorState::Silenced { holding: false })
        );
    }

    #[test]
    fn held_history_draws_the_badge_silenced_or_not() {
        let layout = BarLayout::new(1920.0);
        let shape_count = |state| {
            let mut labels = Vec::new();
            layout
                .scene(right(&bell(state)), None, 1.0, &mut labels, COLORS)
                .shapes
                .len()
        };

        let empty = shape_count(IndicatorState::Empty);
        let holding = shape_count(IndicatorState::Holding);
        let silenced_empty = shape_count(IndicatorState::Silenced { holding: false });
        let silenced_holding = shape_count(IndicatorState::Silenced { holding: true });

        // Held history draws the badge, silenced or not: silencing arrivals does not erase
        // what already arrived. Empty draws nothing extra in either state.
        assert_eq!(empty, silenced_empty);
        assert_eq!(holding, empty + 1);
        assert_eq!(silenced_holding, holding);

        let unread_row = bell(IndicatorState::Holding);
        let mut labels = Vec::new();
        let scene = layout.scene(right(&unread_row), None, 1.0, &mut labels, COLORS);
        let badge = scene.shapes.last().unwrap();
        assert_eq!(badge.fill, COLORS.module_badge);
        // Anchored to the glyph's own top-right corner, wholly inside it. A dot that sat against
        // the plate's top edge instead would float clear of the bell it annotates.
        let indicator_bounds = nth_module(layout, &unread_row, 0);
        let glyph_top = indicator_bounds.y + (MODULE_HEIGHT - MODULE_GLYPH_WIDTH) * 0.5;
        assert_eq!(
            badge.bounds.x + badge.bounds.width,
            indicator_bounds.x + indicator_bounds.width
        );
        assert_eq!(badge.bounds.y, glyph_top);
        assert!(badge.bounds.y + badge.bounds.height <= glyph_top + MODULE_GLYPH_WIDTH);
    }

    #[test]
    fn each_control_resolves_its_own_intent_and_bare_bar_is_inert() {
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 0);
        let held = pills(&list);
        let row = bell(IndicatorState::Empty);
        let indicator = nth_module(layout, &row, 0);
        let second = nth_pill(layout, &list, 1);

        assert_eq!(
            layout.hit(indicator.x + 1.0, indicator.y + 1.0, bar(&held, &row)),
            Some(BarIntent::ActivateModule(ModuleId::Notifications))
        );
        assert_eq!(
            layout.hit(second.x + 1.0, second.y + 1.0, bar(&held, &row)),
            Some(BarIntent::ActivateWorkspace(2))
        );
        // The gap between pills, the empty middle, and a point with no pill behind it at all.
        assert_eq!(
            layout.hit(second.x - 2.0, second.y + 1.0, bar(&held, &row)),
            None
        );
        assert_eq!(layout.hit(900.0, 16.0, bar(&held, &row)), None);
        assert_eq!(layout.hit(2000.0, 16.0, bar(&held, &row)), None);
    }

    #[test]
    fn a_press_names_the_module_it_landed_on_not_its_position() {
        let layout = BarLayout::new(1920.0);
        let row = product_right_edge();
        let indicator = nth_module(layout, &row, 0);

        // The layout reports identity, so the runtime's behavior table never depends on where a
        // module happened to be drawn.
        assert_eq!(
            layout.hit(indicator.x + 1.0, indicator.y + 1.0, right(&row)),
            Some(BarIntent::ActivateModule(ModuleId::Notifications))
        );
    }

    #[test]
    fn hover_mirrors_hit_for_every_control() {
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 0);
        let held = pills(&list);
        let row = bell(IndicatorState::Empty);
        let indicator = nth_module(layout, &row, 0);
        let second = nth_pill(layout, &list, 1);

        assert_eq!(
            layout.hover(indicator.x + 1.0, indicator.y + 1.0, bar(&held, &row)),
            Some(BarZone::Module(ModuleId::Notifications))
        );
        assert_eq!(
            layout.hover(second.x + 1.0, second.y + 1.0, bar(&held, &row)),
            Some(BarZone::WorkspacePill(1))
        );
        assert_eq!(layout.hover(900.0, 16.0, bar(&held, &row)), None);
    }

    #[test]
    fn hovering_any_pill_or_the_indicator_tints_it_the_active_pill_included() {
        let row = bell(IndicatorState::Empty);
        let center = a_clock();
        let list = workspaces(3, 1);
        let held = pills(&list);
        let modules = whole_bar(&held, &center, &row);
        let layout = BarLayout::new(1920.0);

        let mut labels = Vec::new();
        let unhovered = layout.scene(modules, None, 1.0, &mut labels, COLORS);
        let mut labels = Vec::new();
        let idle_hovered = layout.scene(
            modules,
            Some(BarZone::WorkspacePill(0)),
            1.0,
            &mut labels,
            COLORS,
        );
        let mut labels = Vec::new();
        let focused_hovered = layout.scene(
            modules,
            Some(BarZone::WorkspacePill(1)),
            1.0,
            &mut labels,
            COLORS,
        );
        let mut labels = Vec::new();
        let indicator_hovered = layout.scene(
            modules,
            Some(BarZone::Module(ModuleId::Notifications)),
            1.0,
            &mut labels,
            COLORS,
        );

        // Every plate is laid down first, so the pills themselves start after them — counted
        // rather than stated, because how many plates a bar has is what its lanes hold.
        assert_eq!(on_islands(&unhovered)[0].fill, COLORS.pill_occupied);
        assert_eq!(on_islands(&idle_hovered)[0].fill, COLORS.hover);
        // The active pill tints too: it already reads as active from its size, so nothing is
        // lost by also acknowledging the pointer sitting over it.
        assert_eq!(on_islands(&unhovered)[1].fill, COLORS.pill_focused);
        assert_eq!(on_islands(&focused_hovered)[1].fill, COLORS.hover);
        // The label itself never changes color — fill carries state and hover alike, hover
        // included, so the number always reads the same dark tone regardless of either.
        assert_eq!(unhovered.text[0].style.color, COLORS.text_on_focus);
        assert_eq!(idle_hovered.text[0].style.color, COLORS.text_on_focus);
        assert_eq!(unhovered.text[1].style.color, COLORS.text_on_focus);
        assert_eq!(focused_hovered.text[1].style.color, COLORS.text_on_focus);
        // No hover leaves every other shape exactly as it was.
        assert_eq!(on_islands(&idle_hovered)[1..], on_islands(&unhovered)[1..]);

        assert_eq!(indicator_hovered.shapes, unhovered.shapes);
        assert_eq!(indicator_hovered.text, unhovered.text);
        assert_eq!(
            unhovered.icon_glyphs.last().unwrap().style.color,
            COLORS.module_muted
        );
        assert_eq!(
            indicator_hovered.icon_glyphs.last().unwrap().style.color,
            role::under_pointer(&Theme::DEFAULT.palette)
        );
    }

    #[test]
    fn module_hover_recolors_only_the_pointed_mark_and_reading() {
        use crate::features::bar::modules::{control_center, date, notifications};
        let row = [
            control_center(),
            date("08-12"),
            notifications(IndicatorState::Holding),
        ];
        let layout = BarLayout::new(1920.0);
        let mut labels = Vec::new();
        let mut expected = layout.scene(right(&row), None, 1.0, &mut labels, COLORS);
        let ink = role::under_pointer(&Theme::DEFAULT.palette);
        expected.icon_glyphs[1].style.color = ink;
        expected.text[0].style.color = ink;
        let mut labels = Vec::new();
        let hovered = layout.scene(
            right(&row),
            Some(BarZone::Module(ModuleId::Date)),
            1.0,
            &mut labels,
            COLORS,
        );
        assert_eq!(hovered, expected);
    }

    #[test]
    fn all_power_profiles_and_the_control_center_have_visible_ink_feedback() {
        use crate::features::bar::modules::{control_center, power_profile};
        use crate::platform::system_services::PowerProfile::*;
        for module in [
            control_center(),
            power_profile(Balanced),
            power_profile(PowerSaver),
            power_profile(Performance),
        ] {
            let hover = Some(BarZone::Module(module.id));
            let row = [module];
            let layout = BarLayout::new(1920.0);
            let mut labels = Vec::new();
            let idle = layout.scene(right(&row), None, 1.0, &mut labels, COLORS);
            let mut labels = Vec::new();
            let hovered = layout.scene(right(&row), hover, 1.0, &mut labels, COLORS);
            assert_eq!(idle.shapes, hovered.shapes);
            assert_ne!(
                idle.icon_glyphs[0].style.color,
                hovered.icon_glyphs[0].style.color
            );
        }
    }

    #[test]
    fn hover_leaves_the_tray_and_cover_art_as_they_are() {
        use crate::features::bar::modules::tray;
        let layout = BarLayout::new(1920.0);
        let mut iconless = tray_item();
        iconless.icon_name = None;
        iconless.icon_pixels = None;
        let cover = ModuleContent::glyph(ModuleId::Media, "", ModuleTint::Accent);
        for module in [
            tray(7, &tray_item()),
            tray(7, &iconless),
            cover.with_bitmap_slot(),
        ] {
            let hover = Some(BarZone::Module(module.id));
            let row = [module];
            let mut labels = Vec::new();
            let idle = layout.scene(right(&row), None, 1.0, &mut labels, COLORS);
            let mut labels = Vec::new();
            let hovered = layout.scene(right(&row), hover, 1.0, &mut labels, COLORS);
            assert_eq!(hovered, idle);
        }
    }

    #[test]
    fn titled_media_answers_hover_with_its_words_and_not_its_cover() {
        let layout = BarLayout::new(1920.0);
        let row = [
            ModuleContent::valued(ModuleId::Media, "", "Track", ModuleTint::Normal)
                .with_bitmap_slot(),
        ];
        let hover = Some(BarZone::Module(ModuleId::Media));
        let mut labels = Vec::new();
        let mut expected = layout.scene(right(&row), None, 1.0, &mut labels, COLORS);
        expected.text[0].style.color = COLORS.hover;
        let mut labels = Vec::new();
        let hovered = layout.scene(right(&row), hover, 1.0, &mut labels, COLORS);
        assert_eq!(hovered, expected);
    }

    #[test]
    fn an_urgent_pill_stays_urgent_under_the_pointer() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let mut list = workspaces(2, 0);
        list[1].focused = false;
        list[1].urgent = true;
        let held = pills(&list);
        let mut labels = Vec::new();

        let hovered = layout.scene(
            bar(&held, &row),
            Some(BarZone::WorkspacePill(1)),
            1.0,
            &mut labels,
            COLORS,
        );

        // Hovering an alert must not hide it.
        assert_eq!(on_islands(&hovered)[1].fill, COLORS.pill_urgent);
    }

    #[test]
    fn the_pill_after_the_active_one_starts_past_its_wider_width() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        // The focused workspace sits first, so its neighbour's position depends on the wider
        // width rather than a fixed grid slot.
        let list = workspaces(3, 0);

        let first = nth_pill(layout, &list, 0);
        let second = nth_pill(layout, &list, 1);

        assert_eq!(first.width, PILL_HEIGHT * PILL_ACTIVE_WIDTH_FACTOR);
        assert_eq!(second.x, first.x + first.width + Spacing::STANDARD.pills);
        // The gap the wider pill opens up stays click-through, same as any other gap.
        assert_eq!(
            layout.hit(
                first.x + first.width + Spacing::STANDARD.pills * 0.5,
                first.y + 1.0,
                right(&row),
            ),
            None
        );
    }

    #[test]
    fn a_wide_active_pill_near_the_boundary_fits_wholly_or_is_dropped_wholly() {
        // Just wide enough for the clock and indicator alone; every workspace pill must either
        // land fully before the clock or not be drawn at all.
        let narrow = BarLayout::new(200.0);
        let list = workspaces(6, 5);
        let held = pills(&list);
        let center = a_clock();
        let modules = BarModules {
            left: &held,
            center: &center,
            right: &[],
        };

        let pills = narrow.visible_pills(modules);
        let clock = narrow.center_row(modules)[0].bounds;

        assert!(
            pills
                .iter()
                .all(|pill| pill.bounds.x + pill.bounds.width <= clock.x)
        );
    }

    #[test]
    fn the_scene_follows_the_scale_factor() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let list = workspaces(2, 0);
        let held = pills(&list);

        let mut labels = Vec::new();
        let plain = layout.scene(bar(&held, &row), None, 1.0, &mut labels, COLORS);
        let mut labels = Vec::new();
        let scaled = layout.scene(bar(&held, &row), None, 2.0, &mut labels, COLORS);

        assert_eq!(
            scaled.shapes[0].bounds.height,
            plain.shapes[0].bounds.height * 2.0
        );
        assert_eq!(scaled.text[0].baseline.0, plain.text[0].baseline.0 * 2.0);
        assert_eq!(scaled.text[0].style.size, plain.text[0].style.size * 2.0);
    }
}
