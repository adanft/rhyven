//! Pure status-bar geometry: where each module sits and what a press on it means.
//!
//! The bar owns no state and reads no clock. It is handed the workspaces of its own output, the
//! already-formatted time, and the indicator state, and it returns primitives and hit targets.

use super::model::{ModuleContent, ModuleId, ModuleReading, ModuleTint, Workspace, WorkspaceState};
use crate::theme::{Palette, Theme};

/// Every color below names a role; the shades themselves live in [`crate::theme`].
use crate::shared::ui::{
    Color, CornerRadii, FontStack, Rect, RoundedRect, Text, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};

/// The bar claims this much of the screen edge. The islands are shorter than it: the difference
/// is the margin they float in, which is what lets the wallpaper read as continuous behind them.
pub(crate) const BAR_HEIGHT: u32 = 42;

/// The bar's own inset, on the left, the right, and the top. Nothing at the bottom — an island
/// sits closer to the screen edge than to the window's, which is what makes the row read as
/// hanging from the top rather than as a band drawn across it.
const EDGE_PADDING: f32 = 6.0;
const CONTENT_TOP: f32 = 6.0;
/// An island's height, and with it every radius on the bar: a capsule is half its own height, so
/// there is no separate rounding constant that could drift from the shape it rounds.
const ISLAND_HEIGHT: f32 = 30.0;
/// Islands are centred in what is left of the bar under [`CONTENT_TOP`], leaving three pixels
/// beneath them. Not a step on the spacing scale — a hairline between two surfaces.
const ISLAND_TOP: f32 = CONTENT_TOP + (BAR_HEIGHT as f32 - CONTENT_TOP - ISLAND_HEIGHT) * 0.5;
const ISLAND_RADIUS: f32 = ISLAND_HEIGHT * 0.5;
/// Between two islands. Deliberately narrower than the padding inside one, so a gap reads as a
/// seam between groups rather than as more of the same row.
const ISLAND_GAP: f32 = 6.0;
/// Breathing room inside an island that holds readings, on each side of the run.
const ISLAND_PADDING_X: f32 = Theme::DEFAULT.metrics.space.lg + Theme::DEFAULT.metrics.space.sm;
/// Inside an island that holds a single reading — the clock, the date — where a run's worth of
/// padding would leave one short string swimming.
const ISLAND_PADDING_X_SOLO: f32 = 12.0;
/// The workspace island's own padding. Wider than a reading's, because a pill is already a
/// filled shape and needs the extra room to stop reading as though it were touching the edge.
const ISLAND_PADDING_X_PILLS: f32 = 16.0;
const PILL_HEIGHT: f32 = 18.0;
const PILL_GAP: f32 = 4.0;
/// The active workspace's pill grows rather than merely recoloring, so it reads as the one
/// you're on even at a glance. Capsule radius is always half the pill's own height — there is
/// no separate radius to keep in sync with it.
const PILL_ACTIVE_WIDTH_FACTOR: f32 = 2.0;
/// Every module is as tall as the island it sits in, so a run reads as one plate rather than as
/// a set of separately-sized controls stacked on a backing.
const MODULE_HEIGHT: f32 = ISLAND_HEIGHT;
/// Between two modules sharing an island. There is no plate between them to separate — they sit
/// on one — so this is the whole separation and it is wider than a gap between plates would be.
const MODULE_GAP: f32 = 12.0;
/// The gap between the workspace island and the one holding the left readings.
const CLUSTER_GAP: f32 = ISLAND_GAP;
/// Breathing room inside a module, on each side of its contents. Zero: a module no longer draws
/// a plate of its own, so its bounds are exactly its contents and the island supplies the room.
const MODULE_PADDING_X: f32 = 0.0;
/// The space a glyph is given. Fixed rather than measured: the bar's icon font draws every glyph
/// in one advance width, so measuring would return this number back.
const MODULE_GLYPH_WIDTH: f32 = 18.0;
/// The two marks flanking the clock are drawn a size up, exactly as the reference sizes them:
/// they are the bar's only controls-without-readings, and the larger mark is what says so.
const FLANK_SLOT_WIDTH: f32 = 24.0;
const FLANK_GLYPH_SIZE: f32 = 24.0;
/// A tray icon's slot, matching the reference's own icon size…
const TRAY_ICON_SIZE: f32 = 24.0;
/// …and the tighter gap tray icons keep between themselves.
const TRAY_GAP: f32 = 6.0;
/// The gap between a glyph and the reading beside it.
const MODULE_VALUE_GAP: f32 = 6.0;
/// The width one value character is budgeted. Module readings are short and digit-dominated, so
/// a per-character budget places the row deterministically without a text measurement pass that
/// a pure layout has no rasterizer to run.
const MODULE_VALUE_CHAR_WIDTH: f32 = 7.5;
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
const CLOCK_SIZE: f32 = 16.0;
/// A clock face, drawn beside the time inside its plate.
const GLYPH_CLOCK: &str = "\u{f1442}";
/// Wide enough for `HH:MM` at the clock size with room to spare, so the centered module never
/// resizes as the digits change.
const CLOCK_TEXT_WIDTH: f32 = 70.0;
/// The plate's whole content: the clock glyph, the gap every module keeps, then the time.
const CLOCK_WIDTH: f32 = CLOCK_TEXT_WIDTH + MODULE_GLYPH_WIDTH + MODULE_VALUE_GAP;
/// Derived from the island rather than stated, so text stays centred in the plate it sits on
/// however tall that plate becomes.
const BASELINE: f32 = ISLAND_TOP + ISLAND_HEIGHT * 0.5 + CLOCK_SIZE * 0.35;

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
    island: Color,
    pill_focused: Color,
    pill_occupied: Color,
    /// An unoccupied workspace shares the occupied hue, dimmed — not a colour of its own, so it
    /// can never drift from what "occupied" already means everywhere else.
    pill_empty: Color,
    pill_urgent: Color,
    /// Hovering a pill always wins visually, its own state notwithstanding. Deliberately its own
    /// strong role, not the shared neutral hover tone: a pill's fill already carries strong
    /// state colours, so the neutral would read as duller than the states it is overriding. It
    /// borrows the info tone because the states claimed secondary for "occupied".
    pill_hover: Color,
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
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            island: palette.background,
            pill_focused: palette.primary,
            // The reference paints occupied pills in its `secondary` and hovers in its
            // `hover`; across the imported palettes those land in this theme's `warning` and
            // `secondary` slots respectively. Read the slots that hold the right colors, not
            // the ones that share a name.
            pill_occupied: palette.warning,
            pill_empty: palette.warning.multiplied_alpha(PILL_EMPTY_ALPHA),
            pill_urgent: palette.danger,
            pill_hover: palette.secondary,
            text_primary: palette.text,
            text_on_focus: palette.on_accent,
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

/// What one bar has to show this frame.
///
/// Grouped because the three are one subject — the bar's contents — while hover, scale, and
/// palette are all statements about how to paint them. Passed flat they read as six unrelated
/// arguments.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BarContent<'a> {
    pub workspaces: &'a [Workspace],
    pub clock: &'a str,
    pub modules: BarModules<'a>,
}

/// The two module clusters a bar draws, in each cluster's own reading order.
///
/// Bundled rather than passed as two slices so a caller cannot silently swap them, and so the
/// scene, hit-test, and hover paths all take exactly the same thing.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BarModules<'a> {
    /// Sits after the workspace pills and grows rightward.
    pub left: &'a [ModuleContent],
    /// Anchored to the bar's right edge and grows leftward.
    pub right: &'a [ModuleContent],
    /// Floats bare against the clock plate's left edge, on no plate of its own.
    pub before_clock: Option<&'a ModuleContent>,
    /// Floats bare against the clock plate's right edge, the same way.
    pub after_clock: Option<&'a ModuleContent>,
}

/// Bar geometry for one output width, in logical surface coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BarLayout {
    width: f32,
}

impl BarLayout {
    pub(crate) const fn new(width: f32) -> Self {
        Self { width }
    }

    /// The clock is centered on the bar itself, not on the space left over by its neighbours, so
    /// it stays put as workspaces appear and disappear.
    pub(crate) fn clock(self) -> Rect {
        Rect::new(
            (self.width - CLOCK_WIDTH) * 0.5,
            ISLAND_TOP,
            CLOCK_WIDTH,
            ISLAND_HEIGHT,
        )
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
        // The row stops against the module floating beside the clock when one does, and against
        // the clock's own plate when none is.
        let limit = self.after_clock_geometry(modules).map_or_else(
            || {
                let clock = self.clock_island();
                clock.x + clock.width + ISLAND_GAP
            },
            |flank| flank.bounds.x + flank.bounds.width + ISLAND_GAP,
        );
        let modules = modules.right;
        let mut right = self.width - EDGE_PADDING;
        let mut placed = Vec::new();
        for run in runs(modules).into_iter().rev() {
            let padding = run_padding(run);
            let mut x = right - padding;
            let mut placed_here = 0;
            let mut neighbour: Option<&ModuleContent> = None;
            for module in run.iter().rev() {
                if let Some(neighbour) = neighbour {
                    x -= gap_between(module, neighbour);
                }
                let width = module_width(module);
                if x - width < limit + padding && !placed.is_empty() {
                    break;
                }
                placed.push(ModuleGeometry {
                    bounds: Rect::new(x - width, ISLAND_TOP, width, MODULE_HEIGHT),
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
            right = x - padding - ISLAND_GAP;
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
    fn left_row<'a>(
        self,
        workspaces: &[Workspace],
        modules: BarModules<'a>,
    ) -> Vec<ModuleGeometry<'a>> {
        // Stops against the module floating beside the clock when one does, exactly as the
        // right row does on its own side.
        let limit = self
            .before_clock_geometry(modules)
            .map_or_else(|| self.clock_island().x, |flank| flank.bounds.x)
            - ISLAND_GAP;
        let modules = modules.left;
        // Past the workspace island's own right edge, not past the last pill: the island's
        // padding is part of it, and a reading starting inside that padding would sit on the
        // plate the pills are floating on.
        let mut left = self
            .pill_island_bounds(workspaces)
            .map_or(EDGE_PADDING, |island| island.x + island.width + CLUSTER_GAP);
        let mut placed = Vec::new();
        for run in runs(modules) {
            let padding = run_padding(run);
            let mut x = left + padding;
            let mut placed_here = 0;
            let mut neighbour: Option<&ModuleContent> = None;
            for module in run {
                if let Some(neighbour) = neighbour {
                    x += gap_between(neighbour, module);
                }
                let width = module_width(module);
                if x + width > limit - padding {
                    break;
                }
                placed.push(ModuleGeometry {
                    bounds: Rect::new(x, ISLAND_TOP, width, MODULE_HEIGHT),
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
            left = x + padding + ISLAND_GAP;
        }
        placed
    }

    /// The module floating bare against the clock plate's left edge, when one was given.
    ///
    /// On no plate of its own: a lone control beside the clock reads as part of the clock's
    /// furniture, and a plate would announce it as another island of readings.
    fn before_clock_geometry<'a>(self, modules: BarModules<'a>) -> Option<ModuleGeometry<'a>> {
        let module = modules.before_clock?;
        let island = self.clock_island();
        let width = module_width(module);
        Some(ModuleGeometry {
            bounds: Rect::new(
                island.x - ISLAND_GAP - width,
                ISLAND_TOP,
                width,
                MODULE_HEIGHT,
            ),
            module,
        })
    }

    /// The module floating bare against the clock plate's right edge, mirroring the left one.
    fn after_clock_geometry<'a>(self, modules: BarModules<'a>) -> Option<ModuleGeometry<'a>> {
        let module = modules.after_clock?;
        let island = self.clock_island();
        Some(ModuleGeometry {
            bounds: Rect::new(
                island.x + island.width + ISLAND_GAP,
                ISLAND_TOP,
                module_width(module),
                MODULE_HEIGHT,
            ),
            module,
        })
    }

    /// The clock's own plate. Its edges are what the two clusters stop against, so they stop
    /// against the thing they can actually see rather than against the text inside it.
    fn clock_island(self) -> Rect {
        let clock = self.clock();
        Rect::new(
            clock.x - ISLAND_PADDING_X_SOLO,
            ISLAND_TOP,
            clock.width + ISLAND_PADDING_X_SOLO * 2.0,
            ISLAND_HEIGHT,
        )
    }

    /// The workspace island's extent, or nothing when no pill fits and there is no island to
    /// draw. Derived from the pills so the plate can never disagree with what sits on it.
    fn pill_island_bounds(self, workspaces: &[Workspace]) -> Option<Rect> {
        let pills = self.visible_pills(workspaces);
        let first = pills.first()?;
        let last = pills.last()?;
        let left = first.bounds.x - ISLAND_PADDING_X_PILLS;
        let right = last.bounds.x + last.bounds.width + ISLAND_PADDING_X_PILLS;
        Some(Rect::new(left, ISLAND_TOP, right - left, ISLAND_HEIGHT))
    }

    /// Pills that fit before the clock, left to right, in the order they are given. A bar narrow
    /// enough to run out simply shows fewer, rather than drawing workspaces underneath the time.
    /// The active pill is wider than the rest, so — unlike a fixed grid — a pill's position can
    /// no longer be derived from its index alone; `scene`, `hit`, and `hover` all call this once
    /// and share the result, so the three can never disagree about where a pill actually sits.
    fn visible_pills<'a>(self, workspaces: &'a [Workspace]) -> Vec<PillGeometry<'a>> {
        let limit = self.clock_island().x - ISLAND_GAP - ISLAND_PADDING_X_PILLS;
        let mut x = EDGE_PADDING + ISLAND_PADDING_X_PILLS;
        let mut pills = Vec::new();
        for workspace in workspaces {
            let width = pill_width(workspace);
            if x + width > limit {
                break;
            }
            pills.push(PillGeometry {
                bounds: Rect::new(
                    x,
                    ISLAND_TOP + (ISLAND_HEIGHT - PILL_HEIGHT) * 0.5,
                    width,
                    PILL_HEIGHT,
                ),
                workspace,
            });
            x += width + PILL_GAP;
        }
        pills
    }

    /// `hover` names at most one control, [`Self::hover`]'s own result. Every pill tints on
    /// hover, the active one included — it already reads as active from its size and color, so
    /// nothing is lost by also acknowledging the pointer sitting over it.
    ///
    /// `labels` is caller-owned scratch storage for this frame's pill text: an owned `id`
    /// formats into a `String` with nothing long-lived enough to borrow from, so every visible
    /// label is written here first and the scene's own text borrows from this buffer instead.
    pub(crate) fn scene<'a>(
        self,
        content: BarContent<'a>,
        hover: Option<BarZone>,
        factor: f32,
        labels: &'a mut Vec<String>,
        colors: BarColors,
    ) -> BarScene<'a> {
        let BarContent {
            workspaces,
            clock,
            modules,
        } = content;
        let pills = self.visible_pills(workspaces);
        labels.clear();
        labels.extend(pills.iter().map(|pill| pill.workspace.id.to_string()));

        let left_row = self.left_row(workspaces, modules);
        let right_row = self.right_row(modules);

        let mut shapes = Vec::with_capacity(4 + pills.len());
        let mut text = Vec::with_capacity(1 + pills.len());
        let mut bitmap_slots = Vec::new();

        // Every plate first, so nothing that sits on one can be painted under it. The bar itself
        // contributes no shape at all: what is not an island is the wallpaper.
        let plate = |bounds: Rect| {
            RoundedRect::new(bounds, CornerRadii::all(ISLAND_RADIUS), colors.island).scaled(factor)
        };
        shapes.extend(self.pill_island_bounds(workspaces).map(plate));
        shapes.push(plate(self.clock_island()));
        shapes.extend(
            module_islands(&left_row)
                .into_iter()
                .chain(module_islands(&right_row))
                .map(plate),
        );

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
                colors.pill_hover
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
                    pill.bounds.y + PILL_HEIGHT * 0.5 + WORKSPACE_LABEL_SIZE * 0.35,
                ),
                WORKSPACE_LABEL_SIZE,
                colors.text_on_focus,
                pill.bounds.width,
                TextAlignment::Center,
                factor,
            ));
        }

        let clock_bounds = self.clock();
        text.push(label(
            GLYPH_CLOCK,
            (clock_bounds.x, BASELINE),
            CLOCK_SIZE,
            colors.text_primary,
            MODULE_GLYPH_WIDTH,
            TextAlignment::Center,
            factor,
        ));
        text.push(label(
            clock,
            (
                clock_bounds.x + MODULE_GLYPH_WIDTH + MODULE_VALUE_GAP,
                BASELINE,
            ),
            CLOCK_SIZE,
            colors.text_primary,
            CLOCK_TEXT_WIDTH,
            TextAlignment::Center,
            factor,
        ));

        // Both clusters and the two modules floating beside the clock draw through the same
        // code, so a module cannot look different for where it sits.
        let flanks: Vec<ModuleGeometry<'_>> = self
            .before_clock_geometry(modules)
            .into_iter()
            .chain(self.after_clock_geometry(modules))
            .collect();
        for placed in left_row.iter().chain(right_row.iter()).chain(flanks.iter()) {
            draw_module(
                placed,
                factor,
                colors,
                &mut shapes,
                &mut text,
                &mut bitmap_slots,
            );
        }

        BarScene {
            shapes,
            text,
            bitmap_slots,
        }
    }

    /// Resolves a press. Bar space that is not a control stays inert.
    pub(crate) fn hit(
        self,
        x: f32,
        y: f32,
        workspaces: &[Workspace],
        modules: BarModules<'_>,
    ) -> Option<BarIntent> {
        if let Some(id) = self.module_at(x, y, workspaces, modules) {
            return Some(BarIntent::ActivateModule(id));
        }
        self.visible_pills(workspaces)
            .iter()
            .find(|pill| pill.bounds.contains(x, y))
            .map(|pill| BarIntent::ActivateWorkspace(pill.workspace.id))
    }

    /// The control under a point, mirroring [`Self::hit`] exactly. Bar space that is not a
    /// control stays inert here too.
    pub(crate) fn hover(
        self,
        x: f32,
        y: f32,
        workspaces: &[Workspace],
        modules: BarModules<'_>,
    ) -> Option<BarZone> {
        if let Some(id) = self.module_at(x, y, workspaces, modules) {
            return Some(BarZone::Module(id));
        }
        self.visible_pills(workspaces)
            .iter()
            .enumerate()
            .find(|(_, pill)| pill.bounds.contains(x, y))
            .map(|(index, _)| BarZone::WorkspacePill(index))
    }

    /// The module under a point, across both clusters. Shared by press and hover so the two can
    /// never resolve a point to different modules.
    fn module_at(
        self,
        x: f32,
        y: f32,
        workspaces: &[Workspace],
        modules: BarModules<'_>,
    ) -> Option<ModuleId> {
        self.module_geometry_at(x, y, workspaces, modules)
            .map(|(id, _)| id)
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
        workspaces: &[Workspace],
        modules: BarModules<'_>,
    ) -> Option<(ModuleId, Rect)> {
        self.left_row(workspaces, modules)
            .iter()
            .chain(self.right_row(modules).iter())
            .chain(self.before_clock_geometry(modules).iter())
            .chain(self.after_clock_geometry(modules).iter())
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

/// Whether a module opens an island of its own rather than joining the run before it.
///
/// The date is the one that does. It is not a reading about the machine — every other module in
/// the row is — and sitting on its own plate is how the row says so without a separator glyph.
const fn starts_island(id: ModuleId) -> bool {
    matches!(id, ModuleId::Date)
}

/// A cluster's modules split into the runs that each share one plate.
fn runs(modules: &[ModuleContent]) -> Vec<&[ModuleContent]> {
    let mut runs = Vec::new();
    let mut start = 0;
    for (index, module) in modules.iter().enumerate() {
        if index > start && breaks_run(modules[index - 1].id, module.id) {
            runs.push(&modules[start..index]);
            start = index;
        }
    }
    if start < modules.len() {
        runs.push(&modules[start..]);
    }
    runs
}

/// Whether a module draws no plate of its own.
///
/// A tray icon is an application's own mark, already carrying that application's colours and
/// already a shape somebody else designed; a plate behind it frames their artwork in the shell's
/// furniture. The power profile is one glyph that is entirely its own state — a plate would be
/// saying "here is a control" around something already saying what it is.
///
/// They still take their place in the row and their gaps from it. The only thing they give up
/// is the ground under them.
const fn floats_free(id: ModuleId) -> bool {
    matches!(id, ModuleId::Tray(_) | ModuleId::PowerProfile)
}

/// Where one run of modules ends and the next begins.
///
/// A run breaks when a module opens an island of its own, and wherever plated and unplated
/// modules meet — a plate cannot stretch under something that is not meant to have one.
fn breaks_run(previous: ModuleId, next: ModuleId) -> bool {
    starts_island(next) || floats_free(previous) != floats_free(next)
}

/// A lone module gets the narrower padding. A run's worth of room around one short reading
/// leaves it swimming, and the clock and the date are exactly that case.
fn run_padding(run: &[ModuleContent]) -> f32 {
    // Nothing to pad when there is no plate: the run's own gaps are the whole separation.
    if run.first().is_some_and(|module| floats_free(module.id)) {
        return 0.0;
    }
    if run.len() == 1 {
        ISLAND_PADDING_X_SOLO
    } else {
        ISLAND_PADDING_X
    }
}

/// The plates under one cluster, derived from the modules already placed on them.
///
/// Read back out of the placed row rather than remembered from placing it, so a plate cannot
/// end up describing a run the row no longer holds — a module dropped for want of room takes
/// its share of the island with it.
fn module_islands(placed: &[ModuleGeometry<'_>]) -> Vec<Rect> {
    let mut islands = Vec::new();
    let mut start = 0;
    for index in 1..=placed.len() {
        if index < placed.len() && !breaks_run(placed[index - 1].module.id, placed[index].module.id)
        {
            continue;
        }
        let run = &placed[start..index];
        let (Some(first), Some(last)) = (run.first(), run.last()) else {
            continue;
        };
        // A run that floats free draws nothing. It is in the row and spaced by it; it simply has
        // no ground of its own.
        if floats_free(first.module.id) {
            start = index;
            continue;
        }
        let padding = if run.len() == 1 {
            ISLAND_PADDING_X_SOLO
        } else {
            ISLAND_PADDING_X
        };
        let left = first.bounds.x - padding;
        let right = last.bounds.x + last.bounds.width + padding;
        islands.push(Rect::new(left, ISLAND_TOP, right - left, ISLAND_HEIGHT));
        start = index;
    }
    islands
}

/// Draws one placed module: its glyph, its optional readings, and its optional badge.
///
/// No hover visual: the reference bar draws none, and the pointer cursor already says which
/// modules press. Hover state still exists — it is what the cursor shape reads.
fn draw_module<'a>(
    placed: &ModuleGeometry<'a>,
    factor: f32,
    colors: BarColors,
    shapes: &mut Vec<RoundedRect>,
    text: &mut Vec<Text<'a>>,
    bitmap_slots: &mut Vec<(ModuleId, Rect)>,
) {
    let bounds = placed.bounds;
    let slot = glyph_slot_width(placed.module);
    let advance = glyph_advance(placed.module);
    let ink = tint_color(placed.module.tint, colors);
    let baseline_y = bounds.y + MODULE_HEIGHT * 0.5 + LABEL_SIZE * 0.35;
    let glyph_slot = Rect::new(
        bounds.x + MODULE_PADDING_X,
        bounds.y + (MODULE_HEIGHT - advance) * 0.5,
        slot,
        advance,
    );
    if placed.module.bitmap_slot {
        // Reported unscaled: the host scales it alongside every other icon it draws, using the
        // same factor, so a tray icon cannot end up sized differently from the rest.
        bitmap_slots.push((placed.module.id, glyph_slot));
    } else {
        text.push(label(
            placed.module.glyph,
            (glyph_slot.x, baseline_y),
            glyph_size(placed.module),
            ink,
            slot,
            TextAlignment::Center,
            factor,
        ));
    }

    let mut x = bounds.x + MODULE_PADDING_X + slot;
    for reading in &placed.module.readings {
        x += MODULE_VALUE_GAP;
        let width = reading_width(reading);
        text.push(label(
            &reading.text,
            (x, baseline_y),
            LABEL_SIZE,
            tint_color(reading.tint, colors),
            width,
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

/// The width a module's mark occupies. The icon font draws every glyph in one advance, so a mark
/// spelled with two of them — throughput's pair of arrows, one per direction — occupies two.
fn glyph_slot_width(module: &ModuleContent) -> f32 {
    glyph_advance(module) * module.glyph.chars().count().max(1) as f32
}

/// One advance of a module's mark: tray icons and the clock's flanking controls are drawn a size
/// up, exactly as the reference sizes them; every reading's glyph shares one advance.
///
/// This is also the mark's height, whatever its width: a slot two glyphs wide is still one glyph
/// tall, and squaring it would push the row's icons off their shared centre line.
fn glyph_advance(module: &ModuleContent) -> f32 {
    if module.bitmap_slot {
        TRAY_ICON_SIZE
    } else if matches!(module.id, ModuleId::ControlCenter | ModuleId::PowerProfile) {
        FLANK_SLOT_WIDTH
    } else {
        MODULE_GLYPH_WIDTH
    }
}

/// The pixel size the mark is drawn at, following its slot.
fn glyph_size(module: &ModuleContent) -> f32 {
    if matches!(module.id, ModuleId::ControlCenter | ModuleId::PowerProfile) {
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

/// The distance between two neighbouring modules. Tray icons pack tighter between themselves,
/// exactly as the reference spaces them; every other pair keeps the plate's own gap.
fn gap_between(left: &ModuleContent, right: &ModuleContent) -> f32 {
    if matches!(left.id, ModuleId::Tray(_)) && matches!(right.id, ModuleId::Tray(_)) {
        TRAY_GAP
    } else {
        MODULE_GAP
    }
}

fn module_width(module: &ModuleContent) -> f32 {
    let readings: f32 = module
        .readings
        .iter()
        .map(|reading| MODULE_VALUE_GAP + reading_width(reading))
        .sum();
    MODULE_PADDING_X * 2.0 + glyph_slot_width(module) + readings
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

/// The style module values are drawn in, at logical scale, for the host to measure them with.
/// Color plays no part in shaping, so any serves; the measured width is what matters.
pub(crate) fn value_measure_style() -> TextStyle {
    TextStyle::new(FontStack::UI, LABEL_SIZE, Color::TRANSPARENT)
}

fn label(
    content: &str,
    baseline: (f32, f32),
    size: f32,
    color: Color,
    maximum_width: f32,
    alignment: TextAlignment,
    factor: f32,
) -> Text<'_> {
    Text {
        content,
        baseline: (baseline.0 * factor, baseline.1 * factor),
        // The reference's bar text is Semibold throughout; Medium reads a weight lighter.
        style: TextStyle::new(FontStack::UI, size * factor, color)
            .with_weight(crate::shared::ui::FontWeight::Semibold),
        constraint: Some(TextConstraint {
            maximum_width: (maximum_width * factor).max(0.0),
            maximum_lines: 1,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::model::IndicatorState;
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: BarColors = BarColors::resolve(&Theme::DEFAULT.palette);

    /// Every non-focused workspace defaults to one window, so it reads as occupied — matching
    /// what most tests here actually want to hold constant while they vary focus.
    fn workspaces(count: usize, focused: usize) -> Vec<Workspace> {
        (0..count)
            .map(|index| Workspace {
                id: index as i32 + 1,
                name: format!("{}", index + 1),
                output: "DP-1".into(),
                focused: index == focused,
                growth: f32::from(u8::from(index == focused)),
                output_focused: true,
                windows: 1,
                urgent: false,
            })
            .collect()
    }

    fn nth_pill(layout: BarLayout, workspaces: &[Workspace], index: usize) -> Rect {
        layout.visible_pills(workspaces)[index].bounds
    }

    fn active_workspace(output: &str, output_focused: bool, windows: u32) -> Workspace {
        Workspace {
            id: 1,
            name: "1".into(),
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
        let mut labels = Vec::new();
        let scene = BarLayout::new(1920.0).scene(
            BarContent {
                workspaces,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );
        on_islands(&scene)[0].fill
    }

    /// The one-module row every layout test that is not itself about the row uses: the
    /// notification indicator, which is the module the bar was built for.
    fn bell(state: IndicatorState) -> Vec<ModuleContent> {
        vec![crate::bar::modules::notifications(state)]
    }

    fn nth_module(layout: BarLayout, modules: &[ModuleContent], index: usize) -> Rect {
        layout.right_row(right(modules))[index].bounds
    }

    /// The shapes a scene draws *on* its islands, with the islands themselves dropped.
    ///
    /// Islands are all laid down first and all wear the one island fill, so skipping that run
    /// leaves the pills and whatever plate hover added — and leaves a test free to say which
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
            crate::bar::modules::processor(12),
            crate::bar::modules::tray(0, &tray_item()),
        ];
        let placed = layout.left_row(&[], left_only(&row));
        assert_eq!(placed.len(), 2);

        // One plate, under the reading. The icon is an application's own mark and already a
        // shape somebody else designed; framing it in the shell's furniture is not the shell's
        // to do.
        let islands = module_islands(&placed);
        assert_eq!(islands.len(), 1);
        let plate = islands[0];
        let icon = placed[1].bounds;
        assert!(plate.x + plate.width <= icon.x);

        // It still takes its place in the row and its gap from it — what it gives up is the
        // ground under it, not its position.
        assert!(icon.x > placed[0].bounds.x);
        assert_eq!(icon.y, ISLAND_TOP);
    }

    #[test]
    fn a_plate_never_stretches_under_something_meant_to_have_none() {
        let layout = BarLayout::new(1920.0);
        // A reading, then a free-floating mark, then a reading again: the plates either side must
        // stop at the mark rather than running behind it.
        let row = vec![
            crate::bar::modules::processor(12),
            crate::bar::modules::tray(0, &tray_item()),
            crate::bar::modules::ram(40),
        ];
        let placed = layout.left_row(&[], left_only(&row));
        let islands = module_islands(&placed);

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
        let clock = layout.clock();
        let row = bell(IndicatorState::Empty);
        let indicator = nth_module(layout, &row, 0);
        let list = workspaces(1, 0);
        let first = nth_pill(layout, &list, 0);

        // The bar itself paints nothing; it is the islands that claim the edges, and each one
        // holds its contents a padding's width in from its own.
        let pill_island = layout.pill_island_bounds(&list).expect("a pill fits");
        assert_eq!(pill_island.x, EDGE_PADDING);
        assert_eq!(first.x, EDGE_PADDING + ISLAND_PADDING_X_PILLS);
        assert_eq!(
            indicator.x + indicator.width,
            1920.0 - EDGE_PADDING - ISLAND_PADDING_X_SOLO
        );
        // The clock is centered on the bar, not on the leftover space.
        assert_eq!(clock.x + clock.width * 0.5, 960.0);
        assert!(first.x + first.width < clock.x);
        assert!(clock.x + clock.width < indicator.x);
        // Everything sits inside the bar's own height.
        for module in [first, indicator] {
            assert!(module.y >= 0.0);
            assert!(module.y + module.height <= BAR_HEIGHT as f32);
        }
    }

    #[test]
    fn the_row_grows_leftward_and_keeps_the_slices_reading_order() {
        let layout = BarLayout::new(1920.0);
        let row = vec![
            crate::bar::modules::date("08-12"),
            crate::bar::modules::notifications(IndicatorState::Empty),
        ];

        let placed = layout.right_row(right(&row));

        assert_eq!(placed.len(), 2);
        // Index order matches the slice: the date reads to the left of the indicator.
        assert_eq!(placed[0].module.id, ModuleId::Date);
        assert_eq!(placed[1].module.id, ModuleId::Notifications);
        assert!(placed[0].bounds.x < placed[1].bounds.x);
        // The last module in the slice is the one anchored to the edge — a padding's width in
        // from it, which is where its island's own edge lands on the bar's.
        assert_eq!(
            placed[1].bounds.x + placed[1].bounds.width,
            1920.0 - EDGE_PADDING - run_padding(&row)
        );
        assert_eq!(
            placed[1].bounds.x,
            placed[0].bounds.x + placed[0].bounds.width + MODULE_GAP
        );
    }

    #[test]
    fn the_left_cluster_follows_the_pills_rather_than_a_fixed_offset() {
        let layout = BarLayout::new(1920.0);
        let load = vec![
            crate::bar::modules::processor(12),
            crate::bar::modules::ram(40),
        ];

        let few = layout.left_row(&workspaces(2, 0), left_only(&load));
        let many = layout.left_row(&workspaces(6, 0), left_only(&load));

        assert_eq!(few.len(), 2);
        assert_eq!(few[0].module.id, ModuleId::Processor);
        assert_eq!(few[1].module.id, ModuleId::Ram);
        // More workspaces push the cluster right; it never overlaps them or claims a fixed slot.
        assert!(many[0].bounds.x > few[0].bounds.x);
        // It follows the workspace island's edge, not the last pill's: the padding between the
        // two belongs to the island, and a reading starting inside it would sit on their plate.
        let six = workspaces(6, 0);
        let island = layout.pill_island_bounds(&six).expect("pills fit");
        assert_eq!(
            many[0].bounds.x,
            island.x + island.width + CLUSTER_GAP + run_padding(&load)
        );
    }

    #[test]
    fn with_no_workspaces_the_left_cluster_starts_at_the_edge() {
        let layout = BarLayout::new(1920.0);
        let load = vec![crate::bar::modules::processor(12)];

        // An absent compositor empties the workspace module; the load readings must not be left
        // hanging in space where the pills would have been. Their island claims the bar's edge,
        // and the reading sits a padding's width inside it.
        assert_eq!(
            layout.left_row(&[], left_only(&load))[0].bounds.x,
            EDGE_PADDING + run_padding(&load)
        );
    }

    #[test]
    fn the_left_cluster_stops_at_the_clock_and_keeps_nothing_by_exception() {
        let layout = BarLayout::new(1920.0);
        let load = vec![
            crate::bar::modules::processor(12),
            crate::bar::modules::ram(40),
        ];

        // Enough workspaces to fill the space up to the clock: unlike the indicator, a reading
        // nobody can see is only a missing number, never an unreachable control.
        let placed = layout.left_row(&workspaces(40, 0), left_only(&load));

        assert!(placed.is_empty());
    }

    #[test]
    fn both_clusters_resolve_a_press_and_never_collide() {
        let layout = BarLayout::new(1920.0);
        let load = vec![crate::bar::modules::processor(12)];
        let row = bell(IndicatorState::Empty);
        let modules = BarModules {
            left: &load,
            right: &row,
            ..Default::default()
        };
        let list = workspaces(2, 0);

        let left = layout.left_row(&list, left_only(&load))[0].bounds;
        let right = layout.right_row(right(&row))[0].bounds;

        assert!(left.x + left.width < right.x);
        assert_eq!(
            layout.hit(left.x + 1.0, left.y + 1.0, &list, modules),
            Some(BarIntent::ActivateModule(ModuleId::Processor))
        );
        assert_eq!(
            layout.hit(right.x + 1.0, right.y + 1.0, &list, modules),
            Some(BarIntent::ActivateModule(ModuleId::Notifications))
        );
        // Hover names the same identity a press resolves, on either side.
        assert_eq!(
            layout.hover(left.x + 1.0, left.y + 1.0, &list, modules),
            Some(BarZone::Module(ModuleId::Processor))
        );
    }

    #[test]
    fn hovering_a_module_draws_nothing_extra() {
        let layout = BarLayout::new(1920.0);
        let load = vec![
            crate::bar::modules::processor(12),
            crate::bar::modules::ram(40),
        ];
        let row = bell(IndicatorState::Empty);
        let modules = BarModules {
            left: &load,
            right: &row,
            ..Default::default()
        };

        let mut labels = Vec::new();
        let hovered = layout.scene(
            BarContent {
                workspaces: &[],
                clock: "14:32",
                modules,
            },
            Some(BarZone::Module(ModuleId::Ram)),
            1.0,
            &mut labels,
            COLORS,
        );

        // Modules never draw a hover visual — the reference bar has none, and the pointer
        // cursor already says "pressable". Every shape here is an island.
        let fills: Vec<_> = hovered.shapes.iter().map(|shape| shape.fill).collect();
        assert_eq!(fills, vec![COLORS.island, COLORS.island, COLORS.island]);
    }

    #[test]
    fn a_module_with_a_reading_is_wider_than_a_glyph_alone() {
        let bare = crate::bar::modules::notifications(IndicatorState::Empty);
        let valued = crate::bar::modules::date("08-12");

        assert!(module_width(&valued) > module_width(&bare));
        // The extra width is exactly the gap plus the reading's own character budget.
        assert_eq!(
            module_width(&valued) - module_width(&bare),
            MODULE_VALUE_GAP + reading_width(&valued.readings[0])
        );
    }

    #[test]
    fn a_measured_reading_overrides_the_character_budget() {
        let mut module = crate::bar::modules::date("08-12");
        let budgeted = reading_width(&module.readings[0]);
        module.readings[0].width = Some(97.0);

        assert_eq!(reading_width(&module.readings[0]), 97.0);
        assert_ne!(budgeted, 97.0);
        // And the module's own width follows the measurement, so the row and the text agree.
        assert_eq!(
            module_width(&module),
            MODULE_PADDING_X * 2.0 + MODULE_GLYPH_WIDTH + MODULE_VALUE_GAP + 97.0
        );
    }

    #[test]
    fn the_throughput_pair_wears_a_color_per_direction() {
        let module =
            crate::bar::modules::network_throughput(crate::platform::network::Throughput {
                transmitted: 152,
                received: 208,
            });

        assert_eq!(module.readings.len(), 2);
        assert_eq!(module.readings[0].text, "152 B/s");
        assert_eq!(module.readings[1].text, "208 B/s");
        assert_eq!(module.tint, ModuleTint::Normal);
        assert_eq!(module.readings[0].tint, ModuleTint::Danger);
        assert_eq!(module.readings[1].tint, ModuleTint::Accent);
    }

    #[test]
    fn a_mark_spelled_with_two_glyphs_is_given_two_advances() {
        let pair = crate::bar::modules::network_throughput(crate::platform::network::Throughput {
            transmitted: 152,
            received: 208,
        });
        let single = crate::bar::modules::date("08-12");

        // Throughput is the one mark drawn with two glyphs, so it is the one that must not be
        // measured at a single advance — the second arrow would otherwise land on the reading.
        assert_eq!(pair.glyph.chars().count(), 2);
        assert_eq!(glyph_slot_width(&pair), MODULE_GLYPH_WIDTH * 2.0);
        assert_eq!(glyph_slot_width(&single), MODULE_GLYPH_WIDTH);
    }

    #[test]
    fn a_wider_mark_is_no_taller_than_a_narrow_one() {
        let pair = crate::bar::modules::network_throughput(crate::platform::network::Throughput {
            transmitted: 152,
            received: 208,
        });

        // Two advances of width, one of height: the row's marks share a centre line, and a slot
        // squared off at its own width would lift this one above it.
        assert_eq!(glyph_advance(&pair), MODULE_GLYPH_WIDTH);
        assert!(glyph_slot_width(&pair) > glyph_advance(&pair));
    }

    #[test]
    fn a_narrow_bar_drops_modules_leftward_but_never_the_indicator() {
        let row = vec![
            crate::bar::modules::date("08-12"),
            crate::bar::modules::notifications(IndicatorState::Empty),
        ];

        // Wide enough for both.
        assert_eq!(BarLayout::new(1920.0).right_row(right(&row)).len(), 2);

        // Too narrow for the pair: the leftmost goes first, so the survivor keeps its position
        // against the edge rather than sliding right as its neighbour disappears.
        let cramped = BarLayout::new(200.0);
        let placed = cramped.right_row(right(&row));
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].module.id, ModuleId::Notifications);
        assert_eq!(
            placed[0].bounds.x + placed[0].bounds.width,
            200.0 - EDGE_PADDING - run_padding(&row)
        );

        // Absurdly narrow still draws the indicator. Reaching the center is why the bar exists,
        // so an unreachable one is the worse failure.
        let sliver = BarLayout::new(64.0);
        let placed = sliver.right_row(right(&row));
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].module.id, ModuleId::Notifications);
    }

    #[test]
    fn the_clock_stays_put_as_workspaces_come_and_go() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let mut labels = Vec::new();

        let one = layout
            .scene(
                BarContent {
                    workspaces: &workspaces(1, 0),
                    clock: "14:32",
                    modules: right(&row),
                },
                None,
                1.0,
                &mut labels,
                COLORS,
            )
            .text[1]
            .baseline;
        let mut labels = Vec::new();
        let six = layout
            .scene(
                BarContent {
                    workspaces: &workspaces(6, 2),
                    clock: "14:32",
                    modules: right(&row),
                },
                None,
                1.0,
                &mut labels,
                COLORS,
            )
            .text[6]
            .baseline;

        // A centered clock that moved with its neighbours would twitch on every workspace change.
        assert_eq!(one, six);
    }

    #[test]
    fn a_narrow_bar_drops_pills_rather_than_drawing_under_the_clock() {
        let row = bell(IndicatorState::Empty);
        let wide = BarLayout::new(1920.0);
        let narrow = BarLayout::new(200.0);
        let many = workspaces(20, 0);

        assert!(wide.visible_pills(&many).len() > narrow.visible_pills(&many).len());
        let mut labels = Vec::new();
        let shown = narrow.scene(
            BarContent {
                workspaces: &many,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );
        // Whatever survived stays clear of the clock's own plate, not merely of its text: the
        // plate is what a person sees, and a pill tucked under its padding still overlaps it.
        for pill in on_islands(&shown) {
            assert!(pill.bounds.x + pill.bounds.width <= narrow.clock_island().x);
        }
        // Even an absurdly narrow bar still draws its clock and indicator.
        let sliver = BarLayout::new(64.0);
        let few = workspaces(4, 0);
        assert_eq!(sliver.visible_pills(&few).len(), 0);
        let mut labels = Vec::new();
        assert_eq!(
            sliver
                .scene(
                    BarContent {
                        workspaces: &few,
                        clock: "14:32",
                        modules: right(&row)
                    },
                    None,
                    1.0,
                    &mut labels,
                    COLORS
                )
                .text
                .len(),
            // The clock's glyph, the time itself, and the indicator's glyph.
            3
        );
    }

    #[test]
    fn the_modules_flanking_the_clock_sit_bare_beside_its_plate() {
        let layout = BarLayout::new(1920.0);
        let button = crate::bar::modules::control_center();
        let profile = crate::bar::modules::power_profile(
            crate::platform::system_services::PowerProfile::Balanced,
        );
        let modules = BarModules {
            before_clock: Some(&button),
            after_clock: Some(&profile),
            ..Default::default()
        };
        let island = layout.clock_island();

        let (id, bounds) = layout
            .module_geometry_at(island.x - ISLAND_GAP - 1.0, ISLAND_TOP + 1.0, &[], modules)
            .expect("the button sits just left of the plate");
        assert_eq!(id, ModuleId::ControlCenter);
        assert!(bounds.x + bounds.width <= island.x);

        let (id, bounds) = layout
            .module_geometry_at(
                island.x + island.width + ISLAND_GAP + 1.0,
                ISLAND_TOP + 1.0,
                &[],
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
        let mut labels = Vec::new();

        let scene = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );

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
            BarColors::resolve(&Palette::CATPPUCCIN_MOCHA).pill_occupied,
            Color::srgb8(0xfa, 0xb3, 0x87)
        );
        assert_eq!(
            BarColors::resolve(&Palette::CATPPUCCIN_LATTE).pill_occupied,
            Color::srgb8(0xfe, 0x64, 0x0b)
        );
    }

    #[test]
    fn a_workspace_shows_its_numeric_id_even_when_renamed() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let mut list = workspaces(1, 0);
        list[0].name = "web".into();
        let mut labels = Vec::new();

        let scene = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );

        assert_eq!(scene.text[0].content, "1");
    }

    #[test]
    fn active_is_its_own_hue_and_empty_dims_occupieds() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let list = vec![
            Workspace {
                id: 1,
                name: "1".into(),
                output: "DP-1".into(),
                focused: true,
                growth: 1.0,
                output_focused: true,
                windows: 0,
                urgent: false,
            },
            Workspace {
                id: 2,
                name: "2".into(),
                output: "DP-1".into(),
                focused: false,
                growth: 0.0,
                output_focused: true,
                windows: 2,
                urgent: false,
            },
            Workspace {
                id: 3,
                name: "3".into(),
                output: "DP-1".into(),
                focused: false,
                growth: 0.0,
                output_focused: true,
                windows: 0,
                urgent: false,
            },
        ];
        let mut labels = Vec::new();

        let scene = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );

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
        let mut labels = Vec::new();

        let scene = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );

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
        let mut labels = Vec::new();

        let scene = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );

        assert_eq!(on_islands(&scene)[0].fill, COLORS.pill_focused);
    }

    #[test]
    fn the_indicator_reads_differently_in_each_state() {
        let layout = BarLayout::new(1920.0);
        let colour = |state| {
            let mut labels = Vec::new();
            let row = bell(state);
            let scene = layout.scene(
                BarContent {
                    workspaces: &[],
                    clock: "14:32",
                    modules: right(&row),
                },
                None,
                1.0,
                &mut labels,
                COLORS,
            );
            scene.text[scene.text.len() - 1].style.color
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
                .scene(
                    BarContent {
                        workspaces: &[],
                        clock: "14:32",
                        modules: right(&bell(state)),
                    },
                    None,
                    1.0,
                    &mut labels,
                    COLORS,
                )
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
        let scene = layout.scene(
            BarContent {
                workspaces: &[],
                clock: "14:32",
                modules: right(&unread_row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );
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
        let row = bell(IndicatorState::Empty);
        let indicator = nth_module(layout, &row, 0);
        let second = nth_pill(layout, &list, 1);

        assert_eq!(
            layout.hit(indicator.x + 1.0, indicator.y + 1.0, &list, right(&row)),
            Some(BarIntent::ActivateModule(ModuleId::Notifications))
        );
        assert_eq!(
            layout.hit(second.x + 1.0, second.y + 1.0, &list, right(&row)),
            Some(BarIntent::ActivateWorkspace(2))
        );
        // The gap between pills, the empty middle, and a point with no pill behind it at all.
        assert_eq!(
            layout.hit(second.x - 2.0, second.y + 1.0, &list, right(&row)),
            None
        );
        assert_eq!(layout.hit(900.0, 16.0, &list, right(&row)), None);
        assert_eq!(layout.hit(2000.0, 16.0, &list, right(&row)), None);
    }

    #[test]
    fn a_press_names_the_module_it_landed_on_not_its_position() {
        let layout = BarLayout::new(1920.0);
        let row = vec![
            crate::bar::modules::date("08-12"),
            crate::bar::modules::notifications(IndicatorState::Empty),
        ];
        let date = nth_module(layout, &row, 0);

        // The layout reports identity, so the runtime's behavior table never depends on where a
        // module happened to be drawn.
        assert_eq!(
            layout.hit(date.x + 1.0, date.y + 1.0, &[], right(&row)),
            Some(BarIntent::ActivateModule(ModuleId::Date))
        );
    }

    #[test]
    fn hover_mirrors_hit_for_every_control() {
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 0);
        let row = bell(IndicatorState::Empty);
        let indicator = nth_module(layout, &row, 0);
        let second = nth_pill(layout, &list, 1);

        assert_eq!(
            layout.hover(indicator.x + 1.0, indicator.y + 1.0, &list, right(&row)),
            Some(BarZone::Module(ModuleId::Notifications))
        );
        assert_eq!(
            layout.hover(second.x + 1.0, second.y + 1.0, &list, right(&row)),
            Some(BarZone::WorkspacePill(1))
        );
        assert_eq!(layout.hover(900.0, 16.0, &list, right(&row)), None);
    }

    #[test]
    fn hovering_any_pill_or_the_indicator_tints_it_the_active_pill_included() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 1);

        let mut labels = Vec::new();
        let unhovered = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );
        let mut labels = Vec::new();
        let idle_hovered = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            Some(BarZone::WorkspacePill(0)),
            1.0,
            &mut labels,
            COLORS,
        );
        let mut labels = Vec::new();
        let focused_hovered = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            Some(BarZone::WorkspacePill(1)),
            1.0,
            &mut labels,
            COLORS,
        );
        let mut labels = Vec::new();
        let indicator_hovered = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            Some(BarZone::Module(ModuleId::Notifications)),
            1.0,
            &mut labels,
            COLORS,
        );

        // Islands are laid down first — the pills', the clock's, and the indicator's — so the
        // pills themselves start after them.
        const ISLANDS: usize = 3;
        assert_eq!(unhovered.shapes[ISLANDS].fill, COLORS.pill_occupied);
        assert_eq!(idle_hovered.shapes[ISLANDS].fill, COLORS.pill_hover);
        // The active pill tints too: it already reads as active from its size, so nothing is
        // lost by also acknowledging the pointer sitting over it.
        assert_eq!(unhovered.shapes[ISLANDS + 1].fill, COLORS.pill_focused);
        assert_eq!(focused_hovered.shapes[ISLANDS + 1].fill, COLORS.pill_hover);
        // The label itself never changes color — fill carries state and hover alike, hover
        // included, so the number always reads the same dark tone regardless of either.
        assert_eq!(unhovered.text[0].style.color, COLORS.text_on_focus);
        assert_eq!(idle_hovered.text[0].style.color, COLORS.text_on_focus);
        assert_eq!(unhovered.text[1].style.color, COLORS.text_on_focus);
        assert_eq!(focused_hovered.text[1].style.color, COLORS.text_on_focus);
        // No hover leaves every other shape exactly as it was.
        assert_eq!(
            idle_hovered.shapes[ISLANDS + 1..],
            unhovered.shapes[ISLANDS + 1..]
        );

        // Hovering a module changes nothing drawn: the cursor shape is its whole hover story.
        assert_eq!(indicator_hovered.shapes, unhovered.shapes);
    }

    #[test]
    fn an_urgent_pill_stays_urgent_under_the_pointer() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let mut list = workspaces(2, 0);
        list[1].focused = false;
        list[1].urgent = true;
        let mut labels = Vec::new();

        let hovered = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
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
        assert_eq!(second.x, first.x + first.width + PILL_GAP);
        // The gap the wider pill opens up stays click-through, same as any other gap.
        assert_eq!(
            layout.hit(
                first.x + first.width + PILL_GAP * 0.5,
                first.y + 1.0,
                &list,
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

        let pills = narrow.visible_pills(&list);

        assert!(
            pills
                .iter()
                .all(|pill| pill.bounds.x + pill.bounds.width <= narrow.clock().x)
        );
    }

    #[test]
    fn the_scene_follows_the_scale_factor() {
        let row = bell(IndicatorState::Empty);
        let layout = BarLayout::new(1920.0);
        let list = workspaces(2, 0);

        let mut labels = Vec::new();
        let plain = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            1.0,
            &mut labels,
            COLORS,
        );
        let mut labels = Vec::new();
        let scaled = layout.scene(
            BarContent {
                workspaces: &list,
                clock: "14:32",
                modules: right(&row),
            },
            None,
            2.0,
            &mut labels,
            COLORS,
        );

        assert_eq!(
            scaled.shapes[0].bounds.height,
            plain.shapes[0].bounds.height * 2.0
        );
        assert_eq!(scaled.text[0].baseline.0, plain.text[0].baseline.0 * 2.0);
        assert_eq!(scaled.text[0].style.size, plain.text[0].style.size * 2.0);
    }
}
