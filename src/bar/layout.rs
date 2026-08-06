//! Pure status-bar geometry: where each module sits and what a press on it means.
//!
//! The bar owns no state and reads no clock. It is handed the workspaces of its own output, the
//! already-formatted time, and the indicator state, and it returns primitives and hit targets.

use super::model::{IndicatorState, Workspace};
use crate::theme::{Palette, Theme};

/// Every color below names a role; the shades themselves live in [`crate::theme`].
const PALETTE: Palette = Theme::DEFAULT.palette;

use crate::shared::ui::{
    Color, CornerRadii, FontStack, Rect, RoundedRect, Text, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};

pub(crate) const BAR_HEIGHT: u32 = 32;

const EDGE_PADDING: f32 = 8.0;
const PILL_SIZE: f32 = 22.0;
const PILL_GAP: f32 = 4.0;
const PILL_RADIUS: f32 = 6.0;
const INDICATOR_SIZE: f32 = 22.0;
const INDICATOR_RADIUS: f32 = 6.0;
const LABEL_SIZE: f32 = 13.0;
const CLOCK_SIZE: f32 = 13.0;
/// Wide enough for `HH:MM` at the clock size with room to spare, so the centered module never
/// resizes as the digits change.
const CLOCK_WIDTH: f32 = 56.0;
const BASELINE: f32 = 21.0;

const BACKGROUND: Color = PALETTE.background;
const PILL_IDLE: Color = PALETTE.surface;
const PILL_FOCUSED: Color = PALETTE.info;
const TEXT_PRIMARY: Color = PALETTE.text;
const TEXT_ON_FOCUS: Color = PALETTE.on_accent;
const TEXT_MUTED: Color = PALETTE.text_muted;
const INDICATOR_UNREAD: Color = PALETTE.info;
const INDICATOR_SILENCED: Color = PALETTE.danger;

const INDICATOR_GLYPH: &str = "\u{f0f3}";

/// Everything one bar draws for a frame, already scaled to physical pixels.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct BarScene<'a> {
    pub shapes: Vec<RoundedRect>,
    pub text: Vec<Text<'a>>,
}

/// What a press on a bar means. The reducer decides the effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarIntent {
    ActivateWorkspace(i32),
    ToggleNotificationCenter,
}

/// Which control the pointer sits over, for hover feedback. Carries a pill's position — the same
/// index [`BarLayout::scene`] enumerates workspaces by — rather than a workspace id, since hover
/// has no need to survive a workspace list change the way a press's resolved id does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarZone {
    Indicator,
    WorkspacePill(usize),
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

    pub(crate) fn background(self) -> RoundedRect {
        RoundedRect::new(
            Rect::new(0.0, 0.0, self.width, BAR_HEIGHT as f32),
            CornerRadii::all(0.0),
            BACKGROUND,
        )
    }

    /// Workspace pills run from the left edge in the order they are given.
    pub(crate) fn pill(self, index: usize) -> Rect {
        Rect::new(
            EDGE_PADDING + index as f32 * (PILL_SIZE + PILL_GAP),
            (BAR_HEIGHT as f32 - PILL_SIZE) * 0.5,
            PILL_SIZE,
            PILL_SIZE,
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

    pub(crate) fn indicator(self) -> Rect {
        Rect::new(
            self.width - EDGE_PADDING - INDICATOR_SIZE,
            (BAR_HEIGHT as f32 - INDICATOR_SIZE) * 0.5,
            INDICATOR_SIZE,
            INDICATOR_SIZE,
        )
    }

    /// How many pills fit before they would reach the clock. A bar narrow enough to run out
    /// simply shows fewer, rather than drawing workspaces underneath the time.
    pub(crate) fn visible_pills(self) -> usize {
        let available = self.clock().x - EDGE_PADDING - PILL_GAP;
        if available < PILL_SIZE {
            return 0;
        }
        (((available + PILL_GAP) / (PILL_SIZE + PILL_GAP)) as usize).max(1)
    }

    /// `hover` names at most one control, [`Self::hover`]'s own result. A focused pill keeps its
    /// accent color even when hovered: it already stands out, and losing that color while the
    /// pointer sits over it would read as losing focus rather than gaining hover.
    pub(crate) fn scene<'a>(
        self,
        workspaces: &'a [Workspace],
        clock: &'a str,
        indicator: IndicatorState,
        hover: Option<BarZone>,
        factor: f32,
    ) -> BarScene<'a> {
        let shown = workspaces.len().min(self.visible_pills());
        let mut shapes = Vec::with_capacity(2 + shown);
        let mut text = Vec::with_capacity(1 + shown);
        shapes.push(self.background().scaled(factor));

        for (index, workspace) in workspaces.iter().take(shown).enumerate() {
            let bounds = self.pill(index);
            shapes.push(
                RoundedRect::new(
                    bounds,
                    CornerRadii::all(PILL_RADIUS),
                    if workspace.focused {
                        PILL_FOCUSED
                    } else if hover == Some(BarZone::WorkspacePill(index)) {
                        PALETTE.surface_hover
                    } else {
                        PILL_IDLE
                    },
                )
                .scaled(factor),
            );
            text.push(label(
                workspace.name.as_str(),
                (bounds.x, bounds.y + PILL_SIZE * 0.5 + LABEL_SIZE * 0.35),
                LABEL_SIZE,
                if workspace.focused {
                    TEXT_ON_FOCUS
                } else {
                    TEXT_MUTED
                },
                bounds.width,
                TextAlignment::Center,
                factor,
            ));
        }

        let clock_bounds = self.clock();
        text.push(label(
            clock,
            (clock_bounds.x, BASELINE),
            CLOCK_SIZE,
            TEXT_PRIMARY,
            clock_bounds.width,
            TextAlignment::Center,
            factor,
        ));

        let indicator_bounds = self.indicator();
        shapes.push(
            RoundedRect::new(
                indicator_bounds,
                CornerRadii::all(INDICATOR_RADIUS),
                if hover == Some(BarZone::Indicator) {
                    PALETTE.surface_hover
                } else {
                    PILL_IDLE
                },
            )
            .scaled(factor),
        );
        text.push(label(
            INDICATOR_GLYPH,
            (
                indicator_bounds.x,
                indicator_bounds.y + INDICATOR_SIZE * 0.5 + LABEL_SIZE * 0.35,
            ),
            LABEL_SIZE,
            match indicator {
                IndicatorState::Idle => TEXT_MUTED,
                IndicatorState::Unread => INDICATOR_UNREAD,
                IndicatorState::DoNotDisturb => INDICATOR_SILENCED,
            },
            indicator_bounds.width,
            TextAlignment::Center,
            factor,
        ));

        BarScene { shapes, text }
    }

    /// Resolves a press. Bar space that is not a control stays inert.
    pub(crate) fn hit(self, x: f32, y: f32, workspaces: &[Workspace]) -> Option<BarIntent> {
        if self.indicator().contains(x, y) {
            return Some(BarIntent::ToggleNotificationCenter);
        }
        workspaces
            .iter()
            .take(workspaces.len().min(self.visible_pills()))
            .enumerate()
            .find(|(index, _)| self.pill(*index).contains(x, y))
            .map(|(_, workspace)| BarIntent::ActivateWorkspace(workspace.id))
    }

    /// The control under a point, mirroring [`Self::hit`] exactly. Bar space that is not a
    /// control stays inert here too.
    pub(crate) fn hover(self, x: f32, y: f32, workspaces: &[Workspace]) -> Option<BarZone> {
        if self.indicator().contains(x, y) {
            return Some(BarZone::Indicator);
        }
        workspaces
            .iter()
            .take(workspaces.len().min(self.visible_pills()))
            .enumerate()
            .find(|(index, _)| self.pill(*index).contains(x, y))
            .map(|(index, _)| BarZone::WorkspacePill(index))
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

    fn workspaces(count: usize, focused: usize) -> Vec<Workspace> {
        (0..count)
            .map(|index| Workspace {
                id: index as i32 + 1,
                name: format!("{}", index + 1),
                output: "DP-1".into(),
                focused: index == focused,
            })
            .collect()
    }

    #[test]
    fn modules_claim_their_own_edges_without_overlapping() {
        let layout = BarLayout::new(1920.0);
        let clock = layout.clock();
        let indicator = layout.indicator();
        let first = layout.pill(0);

        assert_eq!(layout.background().bounds.height, BAR_HEIGHT as f32);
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
    fn the_clock_stays_put_as_workspaces_come_and_go() {
        let layout = BarLayout::new(1920.0);

        // A centered clock that moved with its neighbours would twitch on every workspace change.
        assert_eq!(
            layout
                .scene(&workspaces(1, 0), "14:32", IndicatorState::Idle, None, 1.0)
                .text[1]
                .baseline,
            layout
                .scene(&workspaces(6, 2), "14:32", IndicatorState::Idle, None, 1.0)
                .text[6]
                .baseline
        );
    }

    #[test]
    fn a_narrow_bar_drops_pills_rather_than_drawing_under_the_clock() {
        let wide = BarLayout::new(1920.0);
        let narrow = BarLayout::new(200.0);

        assert!(wide.visible_pills() > narrow.visible_pills());
        let many = workspaces(20, 0);
        let shown = narrow.scene(&many, "14:32", IndicatorState::Idle, None, 1.0);
        let last = shown.shapes[shown.shapes.len() - 2].bounds;
        assert!(last.x + last.width <= narrow.clock().x);
        // Even an absurdly narrow bar still draws its clock and indicator.
        let sliver = BarLayout::new(64.0);
        assert_eq!(sliver.visible_pills(), 0);
        let few = workspaces(4, 0);
        assert_eq!(
            sliver
                .scene(&few, "14:32", IndicatorState::Idle, None, 1.0)
                .text
                .len(),
            2
        );
    }

    #[test]
    fn exactly_one_pill_is_focused_and_it_reads_differently() {
        let layout = BarLayout::new(1920.0);

        let list = workspaces(3, 1);
        let scene = layout.scene(&list, "14:32", IndicatorState::Idle, None, 1.0);

        let pills: Vec<_> = scene.shapes[1..4].iter().map(|pill| pill.fill).collect();
        assert_eq!(pills, vec![PILL_IDLE, PILL_FOCUSED, PILL_IDLE]);
        assert_eq!(scene.text[1].style.color, TEXT_ON_FOCUS);
        assert_eq!(scene.text[0].style.color, TEXT_MUTED);
    }

    #[test]
    fn the_indicator_reads_differently_in_each_state() {
        let layout = BarLayout::new(1920.0);
        let colour = |state| {
            let scene = layout.scene(&[], "14:32", state, None, 1.0);
            scene.text[scene.text.len() - 1].style.color
        };

        assert_ne!(colour(IndicatorState::Idle), colour(IndicatorState::Unread));
        assert_ne!(
            colour(IndicatorState::Unread),
            colour(IndicatorState::DoNotDisturb)
        );
    }

    #[test]
    fn each_control_resolves_its_own_intent_and_bare_bar_is_inert() {
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 0);
        let indicator = layout.indicator();
        let second = layout.pill(1);

        assert_eq!(
            layout.hit(indicator.x + 1.0, indicator.y + 1.0, &list),
            Some(BarIntent::ToggleNotificationCenter)
        );
        assert_eq!(
            layout.hit(second.x + 1.0, second.y + 1.0, &list),
            Some(BarIntent::ActivateWorkspace(2))
        );
        // The gap between pills, the empty middle, and a pill with no workspace behind it.
        assert_eq!(layout.hit(second.x - 2.0, second.y + 1.0, &list), None);
        assert_eq!(layout.hit(900.0, 16.0, &list), None);
        assert_eq!(layout.hit(layout.pill(5).x + 1.0, 16.0, &list), None);
    }

    #[test]
    fn hover_mirrors_hit_for_every_control() {
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 0);
        let indicator = layout.indicator();
        let second = layout.pill(1);

        assert_eq!(
            layout.hover(indicator.x + 1.0, indicator.y + 1.0, &list),
            Some(BarZone::Indicator)
        );
        assert_eq!(
            layout.hover(second.x + 1.0, second.y + 1.0, &list),
            Some(BarZone::WorkspacePill(1))
        );
        assert_eq!(layout.hover(900.0, 16.0, &list), None);
    }

    #[test]
    fn hovering_an_idle_pill_or_the_indicator_tints_it_but_a_focused_pill_keeps_its_accent() {
        let layout = BarLayout::new(1920.0);
        let list = workspaces(3, 1);

        let unhovered = layout.scene(&list, "14:32", IndicatorState::Idle, None, 1.0);
        let idle_hovered = layout.scene(
            &list,
            "14:32",
            IndicatorState::Idle,
            Some(BarZone::WorkspacePill(0)),
            1.0,
        );
        let focused_hovered = layout.scene(
            &list,
            "14:32",
            IndicatorState::Idle,
            Some(BarZone::WorkspacePill(1)),
            1.0,
        );
        let indicator_hovered = layout.scene(
            &list,
            "14:32",
            IndicatorState::Idle,
            Some(BarZone::Indicator),
            1.0,
        );

        assert_eq!(unhovered.shapes[1].fill, PILL_IDLE);
        assert_eq!(idle_hovered.shapes[1].fill, PALETTE.surface_hover);
        // Hovering the focused pill changes nothing: it already reads as distinct.
        assert_eq!(focused_hovered.shapes[2].fill, PILL_FOCUSED);
        assert_eq!(focused_hovered.shapes[2].fill, unhovered.shapes[2].fill);
        // No hover leaves every other shape exactly as it was.
        assert_eq!(idle_hovered.shapes[2..], unhovered.shapes[2..]);

        let indicator_shape = indicator_hovered.shapes.len() - 1;
        assert_eq!(
            indicator_hovered.shapes[indicator_shape].fill,
            PALETTE.surface_hover
        );
        assert_eq!(unhovered.shapes[indicator_shape].fill, PILL_IDLE);
    }

    #[test]
    fn the_scene_follows_the_scale_factor() {
        let layout = BarLayout::new(1920.0);

        let list = workspaces(2, 0);
        let plain = layout.scene(&list, "14:32", IndicatorState::Idle, None, 1.0);
        let scaled = layout.scene(&list, "14:32", IndicatorState::Idle, None, 2.0);

        assert_eq!(
            scaled.shapes[0].bounds.height,
            plain.shapes[0].bounds.height * 2.0
        );
        assert_eq!(scaled.text[0].baseline.0, plain.text[0].baseline.0 * 2.0);
        assert_eq!(scaled.text[0].style.size, plain.text[0].style.size * 2.0);
    }
}
