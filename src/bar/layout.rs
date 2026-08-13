//! Pure status-bar geometry: where each module sits and what a press on it means.
//!
//! The bar owns no state and reads no clock. It is handed the workspaces of its own output, the
//! already-formatted time, and the indicator state, and it returns primitives and hit targets.

use super::model::{ModuleContent, ModuleId, ModuleTint, Workspace, WorkspaceState};
use crate::theme::Palette;

/// Every color below names a role; the shades themselves live in [`crate::theme`].
use crate::shared::ui::{
    Color, CornerRadii, FontStack, Rect, RoundedRect, Text, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};

pub(crate) const BAR_HEIGHT: u32 = 32;

const EDGE_PADDING: f32 = 8.0;
const PILL_HEIGHT: f32 = 22.0;
const PILL_GAP: f32 = 4.0;
/// The active workspace's pill grows rather than merely recoloring, so it reads as the one
/// you're on even at a glance. Capsule radius is always half the pill's own height — there is
/// no separate radius to keep in sync with it.
const PILL_ACTIVE_WIDTH_FACTOR: f32 = 2.2;
/// Every right-side module is this tall, so the row reads as one band rather than a set of
/// separately-sized controls.
const MODULE_HEIGHT: f32 = 22.0;
const MODULE_RADIUS: f32 = 6.0;
const MODULE_GAP: f32 = 4.0;
/// The wider space that separates the workspace pills from the left module cluster, so the two
/// read as different things rather than one long row of controls.
const CLUSTER_GAP: f32 = 12.0;
/// Breathing room inside a module, on each side of its contents.
const MODULE_PADDING_X: f32 = 6.0;
/// The space a glyph is given. Fixed rather than measured: the bar's icon font draws every glyph
/// in one advance width, so measuring would return this number back.
const MODULE_GLYPH_WIDTH: f32 = 14.0;
/// The gap between a glyph and the reading beside it.
const MODULE_VALUE_GAP: f32 = 4.0;
/// The width one value character is budgeted. Module readings are short and digit-dominated, so
/// a per-character budget places the row deterministically without a text measurement pass that
/// a pure layout has no rasterizer to run.
const MODULE_VALUE_CHAR_WIDTH: f32 = 7.5;
/// A small badge dot, not sized to match anything else — it only ever needs to read as "there is
/// something," never to be legible on its own.
const MODULE_BADGE_SIZE: f32 = 8.0;
const LABEL_SIZE: f32 = 13.0;
const CLOCK_SIZE: f32 = 13.0;
/// Wide enough for `HH:MM` at the clock size with room to spare, so the centered module never
/// resizes as the digits change.
const CLOCK_WIDTH: f32 = 56.0;
const BASELINE: f32 = 21.0;

/// How much an empty workspace's fill dims relative to an occupied one — the two share a hue and
/// are told apart only by this.
const PILL_EMPTY_ALPHA: f32 = 0.55;

/// Every colour a bar draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is chosen at run time now. Each
/// drawing site still reads a named field, exactly as it read a named constant before.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BarColors {
    background: Color,
    pill_focused: Color,
    pill_occupied: Color,
    /// An unoccupied workspace shares the occupied hue, dimmed — not a colour of its own, so it
    /// can never drift from what "occupied" already means everywhere else.
    pill_empty: Color,
    pill_urgent: Color,
    /// Hovering a pill always wins visually, its own state notwithstanding. Deliberately its own
    /// role, not the shared neutral hover tone: a pill's fill already carries strong state
    /// colours, so the neutral would read as duller than the states it is overriding.
    pill_hover: Color,
    /// A module's resting fill. Kept apart from the occupied pill even though the two once shared
    /// a value by coincidence — a module's look is not a workspace state.
    module_idle: Color,
    module_hover: Color,
    text_primary: Color,
    text_on_focus: Color,
    text_muted: Color,
    module_accent: Color,
    module_warning: Color,
    module_danger: Color,
    module_badge: Color,
}

impl BarColors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            background: palette.background,
            pill_focused: palette.primary,
            pill_occupied: palette.info,
            pill_empty: palette.info.multiplied_alpha(PILL_EMPTY_ALPHA),
            pill_urgent: palette.danger,
            pill_hover: palette.secondary,
            module_idle: palette.surface,
            module_hover: palette.surface_hover,
            text_primary: palette.text,
            text_on_focus: palette.on_accent,
            text_muted: palette.text_muted,
            module_accent: palette.info,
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

    pub(crate) fn background(self, colors: BarColors) -> RoundedRect {
        RoundedRect::new(
            Rect::new(0.0, 0.0, self.width, BAR_HEIGHT as f32),
            CornerRadii::all(0.0),
            colors.background,
        )
    }

    /// The clock is centered on the bar itself, not on the space left over by its neighbours, so
    /// it stays put as workspaces appear and disappear.
    pub(crate) fn clock(self) -> Rect {
        Rect::new(
            (self.width - CLOCK_WIDTH) * 0.5,
            0.0,
            CLOCK_WIDTH,
            BAR_HEIGHT as f32,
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
    fn right_row<'a>(self, modules: &'a [ModuleContent]) -> Vec<ModuleGeometry<'a>> {
        let limit = self.clock().x + self.clock().width + EDGE_PADDING;
        let mut right = self.width - EDGE_PADDING;
        let mut placed = Vec::new();
        for module in modules.iter().rev() {
            let width = module_width(module);
            if right - width < limit && !placed.is_empty() {
                break;
            }
            placed.push(ModuleGeometry {
                bounds: Rect::new(
                    right - width,
                    (BAR_HEIGHT as f32 - MODULE_HEIGHT) * 0.5,
                    width,
                    MODULE_HEIGHT,
                ),
                module,
            });
            right -= width + MODULE_GAP;
        }
        // Rebuilt left to right so the row is drawn in the slice's own reading order.
        placed.reverse();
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
        modules: &'a [ModuleContent],
    ) -> Vec<ModuleGeometry<'a>> {
        let limit = self.clock().x - EDGE_PADDING;
        let mut x = self
            .visible_pills(workspaces)
            .last()
            .map_or(EDGE_PADDING, |pill| {
                pill.bounds.x + pill.bounds.width + CLUSTER_GAP
            });
        let mut placed = Vec::new();
        for module in modules {
            let width = module_width(module);
            if x + width > limit {
                break;
            }
            placed.push(ModuleGeometry {
                bounds: Rect::new(
                    x,
                    (BAR_HEIGHT as f32 - MODULE_HEIGHT) * 0.5,
                    width,
                    MODULE_HEIGHT,
                ),
                module,
            });
            x += width + MODULE_GAP;
        }
        placed
    }

    /// Pills that fit before the clock, left to right, in the order they are given. A bar narrow
    /// enough to run out simply shows fewer, rather than drawing workspaces underneath the time.
    /// The active pill is wider than the rest, so — unlike a fixed grid — a pill's position can
    /// no longer be derived from its index alone; `scene`, `hit`, and `hover` all call this once
    /// and share the result, so the three can never disagree about where a pill actually sits.
    fn visible_pills<'a>(self, workspaces: &'a [Workspace]) -> Vec<PillGeometry<'a>> {
        let limit = self.clock().x - EDGE_PADDING;
        let mut x = EDGE_PADDING;
        let mut pills = Vec::new();
        for workspace in workspaces {
            let width = pill_width(workspace);
            if x + width > limit {
                break;
            }
            pills.push(PillGeometry {
                bounds: Rect::new(
                    x,
                    (BAR_HEIGHT as f32 - PILL_HEIGHT) * 0.5,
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

        let mut shapes = Vec::with_capacity(2 + pills.len());
        let mut text = Vec::with_capacity(1 + pills.len());
        let mut bitmap_slots = Vec::new();
        shapes.push(self.background(colors).scaled(factor));

        for (index, pill) in pills.iter().enumerate() {
            let state = WorkspaceState::resolve(
                pill.workspace.focused,
                pill.workspace.urgent,
                pill.workspace.windows,
            );
            let hovered = hover == Some(BarZone::WorkspacePill(index));
            let fill = if hovered {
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
                    pill.bounds.y + PILL_HEIGHT * 0.5 + LABEL_SIZE * 0.35,
                ),
                LABEL_SIZE,
                colors.text_on_focus,
                pill.bounds.width,
                TextAlignment::Center,
                factor,
            ));
        }

        let clock_bounds = self.clock();
        text.push(label(
            clock,
            (clock_bounds.x, BASELINE),
            CLOCK_SIZE,
            colors.text_primary,
            clock_bounds.width,
            TextAlignment::Center,
            factor,
        ));

        // Both clusters draw through the same code, so a module cannot look different for
        // sitting on one side of the clock rather than the other.
        for placed in self
            .left_row(workspaces, modules.left)
            .iter()
            .chain(self.right_row(modules.right).iter())
        {
            draw_module(
                placed,
                hover,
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
        self.left_row(workspaces, modules.left)
            .iter()
            .chain(self.right_row(modules.right).iter())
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

/// Draws one placed module: its plate, its glyph, its optional reading, and its optional badge.
fn draw_module<'a>(
    placed: &ModuleGeometry<'a>,
    hover: Option<BarZone>,
    factor: f32,
    colors: BarColors,
    shapes: &mut Vec<RoundedRect>,
    text: &mut Vec<Text<'a>>,
    bitmap_slots: &mut Vec<(ModuleId, Rect)>,
) {
    let bounds = placed.bounds;
    let hovered = hover == Some(BarZone::Module(placed.module.id));
    shapes.push(
        RoundedRect::new(
            bounds,
            CornerRadii::all(MODULE_RADIUS),
            if hovered {
                colors.module_hover
            } else {
                colors.module_idle
            },
        )
        .scaled(factor),
    );

    let ink = tint_color(placed.module.tint, colors);
    let baseline_y = bounds.y + MODULE_HEIGHT * 0.5 + LABEL_SIZE * 0.35;
    let glyph_slot = Rect::new(
        bounds.x + MODULE_PADDING_X,
        bounds.y + (MODULE_HEIGHT - MODULE_GLYPH_WIDTH) * 0.5,
        MODULE_GLYPH_WIDTH,
        MODULE_GLYPH_WIDTH,
    );
    if placed.module.bitmap_slot {
        // Reported unscaled: the host scales it alongside every other icon it draws, using the
        // same factor, so a tray icon cannot end up sized differently from the rest.
        bitmap_slots.push((placed.module.id, glyph_slot));
    } else {
        text.push(label(
            placed.module.glyph,
            (glyph_slot.x, baseline_y),
            LABEL_SIZE,
            ink,
            MODULE_GLYPH_WIDTH,
            TextAlignment::Center,
            factor,
        ));
    }

    if let Some(value) = placed.module.value.as_deref() {
        text.push(label(
            value,
            (
                bounds.x + MODULE_PADDING_X + MODULE_GLYPH_WIDTH + MODULE_VALUE_GAP,
                baseline_y,
            ),
            LABEL_SIZE,
            ink,
            value_width(value),
            TextAlignment::Start,
            factor,
        ));
    }

    // A badge is for something genuinely unread. Every other state a module can be in is already
    // carried by its glyph and tint, which is why nothing else sets one.
    if placed.module.badge {
        shapes.push(
            RoundedRect::new(
                Rect::new(
                    bounds.x + bounds.width - MODULE_BADGE_SIZE * 0.5,
                    bounds.y - MODULE_BADGE_SIZE * 0.5,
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

/// The horizontal space a value string is budgeted, from its character count.
fn value_width(value: &str) -> f32 {
    value.chars().count() as f32 * MODULE_VALUE_CHAR_WIDTH
}

fn module_width(module: &ModuleContent) -> f32 {
    let value = module
        .value
        .as_deref()
        .map_or(0.0, |value| MODULE_VALUE_GAP + value_width(value));
    MODULE_PADDING_X * 2.0 + MODULE_GLYPH_WIDTH + value
}

const fn tint_color(tint: ModuleTint, colors: BarColors) -> Color {
    match tint {
        ModuleTint::Normal => colors.text_primary,
        ModuleTint::Muted => colors.text_muted,
        ModuleTint::Warning => colors.module_warning,
        ModuleTint::Danger => colors.module_danger,
        ModuleTint::Accent => colors.module_accent,
    }
}

/// One pill's own drawn bounds and the workspace behind it, computed together so the scene,
/// hit-test, and hover paths can never disagree about where a pill actually sits.
struct PillGeometry<'a> {
    bounds: Rect,
    workspace: &'a Workspace,
}

fn pill_width(workspace: &Workspace) -> f32 {
    PILL_HEIGHT
        * if workspace.focused {
            PILL_ACTIVE_WIDTH_FACTOR
        } else {
            1.0
        }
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
        style: TextStyle::new(FontStack::UI, size * factor, color),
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
                windows: 1,
                urgent: false,
            })
            .collect()
    }

    fn nth_pill(layout: BarLayout, workspaces: &[Workspace], index: usize) -> Rect {
        layout.visible_pills(workspaces)[index].bounds
    }

    /// The one-module row every layout test that is not itself about the row uses: the
    /// notification indicator, which is the module the bar was built for.
    fn bell(state: IndicatorState) -> Vec<ModuleContent> {
        vec![crate::bar::modules::notifications(state)]
    }

    fn nth_module(layout: BarLayout, modules: &[ModuleContent], index: usize) -> Rect {
        layout.right_row(modules)[index].bounds
    }

    /// A right-cluster-only arrangement, which is what every test that is not itself about the
    /// left cluster wants.
    fn right(modules: &[ModuleContent]) -> BarModules<'_> {
        BarModules {
            left: &[],
            right: modules,
        }
    }

    #[test]
    fn modules_claim_their_own_edges_without_overlapping() {
        let layout = BarLayout::new(1920.0);
        let clock = layout.clock();
        let row = bell(IndicatorState::Idle);
        let indicator = nth_module(layout, &row, 0);
        let list = workspaces(1, 0);
        let first = nth_pill(layout, &list, 0);

        assert_eq!(layout.background(COLORS).bounds.height, BAR_HEIGHT as f32);
        assert_eq!(first.x, EDGE_PADDING);
        assert_eq!(indicator.x + indicator.width, 1920.0 - EDGE_PADDING);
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
            crate::bar::modules::notifications(IndicatorState::Idle),
        ];

        let placed = layout.right_row(&row);

        assert_eq!(placed.len(), 2);
        // Index order matches the slice: the date reads to the left of the indicator.
        assert_eq!(placed[0].module.id, ModuleId::Date);
        assert_eq!(placed[1].module.id, ModuleId::Notifications);
        assert!(placed[0].bounds.x < placed[1].bounds.x);
        // The last module in the slice is the one anchored to the edge.
        assert_eq!(
            placed[1].bounds.x + placed[1].bounds.width,
            1920.0 - EDGE_PADDING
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

        let few = layout.left_row(&workspaces(2, 0), &load);
        let many = layout.left_row(&workspaces(6, 0), &load);

        assert_eq!(few.len(), 2);
        assert_eq!(few[0].module.id, ModuleId::Processor);
        assert_eq!(few[1].module.id, ModuleId::Ram);
        // More workspaces push the cluster right; it never overlaps them or claims a fixed slot.
        assert!(many[0].bounds.x > few[0].bounds.x);
        let six = workspaces(6, 0);
        let last_pill = layout.visible_pills(&six).pop().unwrap().bounds;
        assert_eq!(
            many[0].bounds.x,
            last_pill.x + last_pill.width + CLUSTER_GAP
        );
    }

    #[test]
    fn with_no_workspaces_the_left_cluster_starts_at_the_edge() {
        let layout = BarLayout::new(1920.0);
        let load = vec![crate::bar::modules::processor(12)];

        // An absent compositor empties the workspace module; the load readings must not be left
        // hanging in space where the pills would have been.
        assert_eq!(layout.left_row(&[], &load)[0].bounds.x, EDGE_PADDING);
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
        let placed = layout.left_row(&workspaces(40, 0), &load);

        assert!(placed.is_empty());
    }

    #[test]
    fn both_clusters_resolve_a_press_and_never_collide() {
        let layout = BarLayout::new(1920.0);
        let load = vec![crate::bar::modules::processor(12)];
        let row = bell(IndicatorState::Idle);
        let modules = BarModules {
            left: &load,
            right: &row,
        };
        let list = workspaces(2, 0);

        let left = layout.left_row(&list, &load)[0].bounds;
        let right = layout.right_row(&row)[0].bounds;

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
    fn hovering_a_module_tints_only_that_one_across_both_clusters() {
        let layout = BarLayout::new(1920.0);
        let load = vec![
            crate::bar::modules::processor(12),
            crate::bar::modules::ram(40),
        ];
        let row = bell(IndicatorState::Idle);
        let modules = BarModules {
            left: &load,
            right: &row,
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

        // Shapes are background, then the left cluster in order, then the right.
        let fills: Vec<_> = hovered.shapes.iter().map(|shape| shape.fill).collect();
        assert_eq!(
            fills,
            vec![
                COLORS.background,
                COLORS.module_idle,
                COLORS.module_hover,
                COLORS.module_idle
            ]
        );
    }

    #[test]
    fn a_module_with_a_reading_is_wider_than_a_glyph_alone() {
        let bare = crate::bar::modules::notifications(IndicatorState::Idle);
        let valued = crate::bar::modules::date("08-12");

        assert!(module_width(&valued) > module_width(&bare));
        // The extra width is exactly the gap plus the reading's own character budget.
        assert_eq!(
            module_width(&valued) - module_width(&bare),
            MODULE_VALUE_GAP + value_width("08-12")
        );
    }

    #[test]
    fn a_narrow_bar_drops_modules_leftward_but_never_the_indicator() {
        let row = vec![
            crate::bar::modules::date("08-12"),
            crate::bar::modules::notifications(IndicatorState::Idle),
        ];

        // Wide enough for both.
        assert_eq!(BarLayout::new(1920.0).right_row(&row).len(), 2);

        // Too narrow for the pair: the leftmost goes first, so the survivor keeps its position
        // against the edge rather than sliding right as its neighbour disappears.
        let cramped = BarLayout::new(200.0);
        let placed = cramped.right_row(&row);
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].module.id, ModuleId::Notifications);
        assert_eq!(
            placed[0].bounds.x + placed[0].bounds.width,
            200.0 - EDGE_PADDING
        );

        // Absurdly narrow still draws the indicator. Reaching the center is why the bar exists,
        // so an unreachable one is the worse failure.
        let sliver = BarLayout::new(64.0);
        let placed = sliver.right_row(&row);
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].module.id, ModuleId::Notifications);
    }

    #[test]
    fn the_clock_stays_put_as_workspaces_come_and_go() {
        let row = bell(IndicatorState::Idle);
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
        let row = bell(IndicatorState::Idle);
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
        let last = shown.shapes[shown.shapes.len() - 2].bounds;
        assert!(last.x + last.width <= narrow.clock().x);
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
            2
        );
    }

    #[test]
    fn exactly_one_pill_is_focused_and_it_reads_differently() {
        let row = bell(IndicatorState::Idle);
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

        let pills: Vec<_> = scene.shapes[1..4].iter().map(|pill| pill.fill).collect();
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
        let focused_width = scene.shapes[2].bounds.width;
        let idle_width = scene.shapes[1].bounds.width;
        assert_eq!(focused_width, idle_width * PILL_ACTIVE_WIDTH_FACTOR);
    }

    #[test]
    fn a_workspace_shows_its_numeric_id_even_when_renamed() {
        let row = bell(IndicatorState::Idle);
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
        let row = bell(IndicatorState::Idle);
        let layout = BarLayout::new(1920.0);
        let list = vec![
            Workspace {
                id: 1,
                name: "1".into(),
                output: "DP-1".into(),
                focused: true,
                windows: 0,
                urgent: false,
            },
            Workspace {
                id: 2,
                name: "2".into(),
                output: "DP-1".into(),
                focused: false,
                windows: 2,
                urgent: false,
            },
            Workspace {
                id: 3,
                name: "3".into(),
                output: "DP-1".into(),
                focused: false,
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

        assert_eq!(scene.shapes[1].fill, COLORS.pill_focused);
        assert_eq!(scene.shapes[2].fill, COLORS.pill_occupied);
        assert_eq!(scene.shapes[3].fill, COLORS.pill_empty);
        // Active reads as its own hue entirely; empty shares occupied's hue, dimmed.
        assert_ne!(scene.shapes[1].fill, scene.shapes[2].fill);
        assert_ne!(scene.shapes[2].fill.alpha, scene.shapes[3].fill.alpha);
        assert_eq!(scene.shapes[2].fill.red, scene.shapes[3].fill.red);
        assert_eq!(scene.shapes[2].fill.green, scene.shapes[3].fill.green);
        assert_eq!(scene.shapes[2].fill.blue, scene.shapes[3].fill.blue);
    }

    #[test]
    fn an_urgent_pill_reads_in_the_danger_color_and_stays_legible() {
        let row = bell(IndicatorState::Idle);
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

        assert_eq!(scene.shapes[1].fill, COLORS.pill_urgent);
        assert_eq!(scene.text[0].style.color, COLORS.text_on_focus);
    }

    #[test]
    fn focus_still_outranks_urgency_in_the_rendered_fill() {
        let row = bell(IndicatorState::Idle);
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

        assert_eq!(scene.shapes[1].fill, COLORS.pill_focused);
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

        assert_ne!(colour(IndicatorState::Idle), colour(IndicatorState::Unread));
        assert_ne!(
            colour(IndicatorState::Unread),
            colour(IndicatorState::DoNotDisturb)
        );
    }

    #[test]
    fn only_unread_draws_a_badge_on_the_indicator() {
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

        let idle = shape_count(IndicatorState::Idle);
        let unread = shape_count(IndicatorState::Unread);
        let silenced = shape_count(IndicatorState::DoNotDisturb);

        // Idle and do-not-disturb draw the same two shapes (background, indicator); unread draws
        // one more — the badge.
        assert_eq!(idle, silenced);
        assert_eq!(unread, idle + 1);

        let unread_row = bell(IndicatorState::Unread);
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
        // Anchored to the indicator's own top-right corner, not floating free of it.
        let indicator_bounds = nth_module(layout, &unread_row, 0);
        assert_eq!(
            badge.bounds.x + badge.bounds.width * 0.5,
            indicator_bounds.x + indicator_bounds.width
        );
        assert_eq!(
            badge.bounds.y + badge.bounds.height * 0.5,
            indicator_bounds.y
        );
    }

    #[test]
    fn each_control_resolves_its_own_intent_and_bare_bar_is_inert() {
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 0);
        let row = bell(IndicatorState::Idle);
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
            crate::bar::modules::notifications(IndicatorState::Idle),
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
        let row = bell(IndicatorState::Idle);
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
        let row = bell(IndicatorState::Idle);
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

        assert_eq!(unhovered.shapes[1].fill, COLORS.pill_occupied);
        assert_eq!(idle_hovered.shapes[1].fill, COLORS.pill_hover);
        // The active pill tints too: it already reads as active from its size, so nothing is
        // lost by also acknowledging the pointer sitting over it.
        assert_eq!(unhovered.shapes[2].fill, COLORS.pill_focused);
        assert_eq!(focused_hovered.shapes[2].fill, COLORS.pill_hover);
        // The label itself never changes color — fill carries state and hover alike, hover
        // included, so the number always reads the same dark tone regardless of either.
        assert_eq!(unhovered.text[0].style.color, COLORS.text_on_focus);
        assert_eq!(idle_hovered.text[0].style.color, COLORS.text_on_focus);
        assert_eq!(unhovered.text[1].style.color, COLORS.text_on_focus);
        assert_eq!(focused_hovered.text[1].style.color, COLORS.text_on_focus);
        // No hover leaves every other shape exactly as it was.
        assert_eq!(idle_hovered.shapes[2..], unhovered.shapes[2..]);

        // The indicator is a different control with its own idle look and its own established
        // hover tone — a pill's colors changing must not drag it along.
        let indicator_shape = indicator_hovered.shapes.len() - 1;
        assert_eq!(
            indicator_hovered.shapes[indicator_shape].fill,
            COLORS.module_hover
        );
        assert_eq!(unhovered.shapes[indicator_shape].fill, COLORS.module_idle);
    }

    #[test]
    fn hover_still_wins_over_an_urgent_pill() {
        let row = bell(IndicatorState::Idle);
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

        assert_eq!(hovered.shapes[2].fill, COLORS.pill_hover);
    }

    #[test]
    fn the_pill_after_the_active_one_starts_past_its_wider_width() {
        let row = bell(IndicatorState::Idle);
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
        let row = bell(IndicatorState::Idle);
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
