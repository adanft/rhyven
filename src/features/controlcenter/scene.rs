//! Pure geometry and drawing for the control centre.

use super::model::{Control, ControlKind};
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::{
    Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint, TextOverflow,
    TextStyle, ToggleSwitch,
};
use crate::theme::{Palette, Theme};

const PANEL_WIDTH: f32 = 380.0;
const PANEL_PADDING: f32 = 20.0;
const PANEL_RADIUS: f32 = 16.0;
const ROW_HEIGHT: f32 = 62.0;
const ROW_GAP: f32 = 8.0;
const ROW_RADIUS: f32 = 10.0;
const HEADER_HEIGHT: f32 = 36.0;

const GLYPH_BOX: f32 = 34.0;
const LABEL_SIZE: f32 = 13.0;
const TITLE_SIZE: f32 = 16.0;
const VALUE_SIZE: f32 = 12.0;

const TRACK_HEIGHT: f32 = 6.0;
const TRACK_INSET: f32 = 12.0;
const SWITCH_WIDTH: f32 = 44.0;
const SWITCH_HEIGHT: f32 = 24.0;
const OPTION_HEIGHT: f32 = 24.0;
const OPTION_GAP: f32 = 6.0;
/// A fixed box at a row's right edge for a slider's percentage. Fixed rather than measured so the
/// track's length never changes as the number goes from `9%` to `100%` — a track that shortened
/// while you dragged it would move the value out from under the pointer.
const VALUE_WIDTH: f32 = 46.0;

/// Every colour the panel draws.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Colors {
    panel: Color,
    row: Color,
    row_hover: Color,
    text: Color,
    text_muted: Color,
    accent: Color,
    track: Color,
    on_accent: Color,
}

impl Colors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: palette.surface,
            row: palette.surface_raised,
            row_hover: palette.surface_hover,
            text: palette.text,
            text_muted: palette.text_muted,
            accent: palette.info,
            track: palette.background,
            on_accent: palette.on_accent,
        }
    }
}

/// Which part of a row the pointer is addressing.
///
/// The glyph and the track are separate targets on purpose: pressing the speaker mutes, and
/// pressing the bar sets a level. Collapsing them would make muting impossible without also
/// moving the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlTarget {
    Glyph(usize),
    Track(usize),
    Option { row: usize, option: usize },
}

/// The panel's geometry for one surface size and row count.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub panel: Rect,
    rows: usize,
}

impl Layout {
    pub(crate) fn centered(width: i32, height: i32, rows: usize) -> Self {
        let count = rows.max(1) as f32;
        let panel_height =
            HEADER_HEIGHT + ROW_HEIGHT * count + ROW_GAP * (count - 1.0) + PANEL_PADDING * 2.0;
        Self {
            panel: Rect::new(
                ((width as f32 - PANEL_WIDTH) * 0.5).max(0.0),
                ((height as f32 - panel_height) * 0.5).max(0.0),
                PANEL_WIDTH,
                panel_height,
            ),
            rows,
        }
    }

    pub(crate) fn row(self, index: usize) -> Rect {
        Rect::new(
            self.panel.x + PANEL_PADDING,
            self.panel.y + PANEL_PADDING + HEADER_HEIGHT + index as f32 * (ROW_HEIGHT + ROW_GAP),
            self.panel.width - PANEL_PADDING * 2.0,
            ROW_HEIGHT,
        )
    }

    /// The glyph box at a row's left edge.
    pub(crate) fn glyph(self, index: usize) -> Rect {
        let row = self.row(index);
        Rect::new(
            row.x + 6.0,
            row.y + (ROW_HEIGHT - GLYPH_BOX) * 0.5,
            GLYPH_BOX,
            GLYPH_BOX,
        )
    }

    /// A slider's draggable track.
    pub(crate) fn track(self, index: usize) -> Rect {
        let row = self.row(index);
        let left = self.glyph(index);
        let start = left.x + left.width + TRACK_INSET;
        Rect::new(
            start,
            row.y + ROW_HEIGHT * 0.62,
            (row.x + row.width - TRACK_INSET - VALUE_WIDTH - start).max(0.0),
            TRACK_HEIGHT,
        )
    }

    /// A switch, right-aligned in its row.
    pub(crate) fn switch(self, index: usize) -> Rect {
        let row = self.row(index);
        Rect::new(
            row.x + row.width - TRACK_INSET - SWITCH_WIDTH,
            row.y + (ROW_HEIGHT - SWITCH_HEIGHT) * 0.5,
            SWITCH_WIDTH,
            SWITCH_HEIGHT,
        )
    }

    /// One option chip in a choice row.
    pub(crate) fn option(self, index: usize, option: usize, count: usize) -> Rect {
        let row = self.row(index);
        let left = self.glyph(index);
        let available = row.x + row.width - (left.x + left.width) - TRACK_INSET * 2.0;
        let width = ((available - OPTION_GAP * (count.saturating_sub(1)) as f32)
            / count.max(1) as f32)
            .max(0.0);
        Rect::new(
            left.x + left.width + TRACK_INSET + option as f32 * (width + OPTION_GAP),
            row.y + (ROW_HEIGHT - OPTION_HEIGHT) * 0.5,
            width,
            OPTION_HEIGHT,
        )
    }

    /// What the pointer is over, if anything.
    pub(crate) fn target_at(self, x: f32, y: f32, controls: &[Control]) -> Option<ControlTarget> {
        for (index, control) in controls.iter().enumerate().take(self.rows) {
            if self.glyph(index).contains(x, y) {
                return Some(ControlTarget::Glyph(index));
            }
            match &control.kind {
                ControlKind::Slider { .. } => {
                    // A hair-thin track is hard to hit, so the whole row's right half accepts a
                    // press. The glyph is checked first, so muting still wins where they meet.
                    let track = self.track(index);
                    let row = self.row(index);
                    if x >= track.x && x <= track.x + track.width && row.contains(x, y) {
                        return Some(ControlTarget::Track(index));
                    }
                }
                ControlKind::Switch { .. } => {
                    if self.switch(index).contains(x, y) {
                        return Some(ControlTarget::Glyph(index));
                    }
                }
                ControlKind::Choice { options, .. } => {
                    for option in 0..options.len() {
                        if self.option(index, option, options.len()).contains(x, y) {
                            return Some(ControlTarget::Option { row: index, option });
                        }
                    }
                }
            }
        }
        None
    }

    /// The percentage a press at `x` on a row's track asks for.
    pub(crate) fn percent_at(self, index: usize, x: f32) -> u8 {
        let track = self.track(index);
        if track.width <= 0.0 {
            return 0;
        }
        let ratio = ((x - track.x) / track.width).clamp(0.0, 1.0);
        (ratio * 100.0).round() as u8
    }
}

/// Draws the panel.
pub(crate) fn compose(
    controls: &[Control],
    hovered: Option<ControlTarget>,
    theme: &Theme,
    width: i32,
    height: i32,
) -> OverlayScene {
    let layout = Layout::centered(width, height, controls.len());
    let colors = Colors::resolve(&theme.palette);
    let mut scene = OverlayScene::default();

    scene.shapes.push(RoundedRect::new(
        layout.panel,
        CornerRadii::all(PANEL_RADIUS),
        colors.panel,
    ));
    scene.text.push(text(
        "Controls",
        Rect::new(
            layout.panel.x + PANEL_PADDING,
            layout.panel.y,
            layout.panel.width,
            HEADER_HEIGHT,
        ),
        layout.panel.y + PANEL_PADDING + TITLE_SIZE,
        TITLE_SIZE,
        colors.text,
        TextAlignment::Start,
    ));

    if controls.is_empty() {
        scene.text.push(text(
            "Nothing to control here",
            layout.panel,
            layout.panel.y + layout.panel.height * 0.5,
            LABEL_SIZE,
            colors.text_muted,
            TextAlignment::Center,
        ));
        return scene;
    }

    for (index, control) in controls.iter().enumerate() {
        draw_row(&mut scene, layout, index, control, hovered, colors);
    }
    scene
}

fn draw_row(
    scene: &mut OverlayScene,
    layout: Layout,
    index: usize,
    control: &Control,
    hovered: Option<ControlTarget>,
    colors: Colors,
) {
    let bounds = layout.row(index);
    scene.shapes.push(RoundedRect::new(
        bounds,
        CornerRadii::all(ROW_RADIUS),
        colors.row,
    ));

    let glyph_bounds = layout.glyph(index);
    let glyph_hovered = hovered == Some(ControlTarget::Glyph(index));
    if glyph_hovered {
        scene.shapes.push(RoundedRect::new(
            glyph_bounds,
            CornerRadii::all(ROW_RADIUS),
            colors.row_hover,
        ));
    }
    // A muted slider dims its own glyph, which is the one place the state is unambiguous: the
    // level beside it keeps the value the user gets back on unmute.
    let muted = matches!(control.kind, ControlKind::Slider { muted: true, .. });
    scene.text.push(text(
        control.glyph,
        glyph_bounds,
        glyph_bounds.y + GLYPH_BOX * 0.62,
        LABEL_SIZE,
        if muted {
            colors.text_muted
        } else {
            colors.text
        },
        TextAlignment::Center,
    ));

    scene.text.push(text(
        control.label,
        Rect::new(
            glyph_bounds.x + glyph_bounds.width + TRACK_INSET,
            bounds.y,
            bounds.width,
            ROW_HEIGHT,
        ),
        bounds.y + ROW_HEIGHT * 0.4,
        LABEL_SIZE,
        colors.text,
        TextAlignment::Start,
    ));

    match &control.kind {
        ControlKind::Slider { value, .. } => {
            let track = layout.track(index);
            scene.shapes.push(RoundedRect::new(
                track,
                CornerRadii::all(TRACK_HEIGHT * 0.5),
                colors.track,
            ));
            let filled = track.width * f32::from(*value) / 100.0;
            if filled > 0.0 {
                scene.shapes.push(RoundedRect::new(
                    Rect::new(track.x, track.y, filled, track.height),
                    CornerRadii::all(TRACK_HEIGHT * 0.5),
                    if muted {
                        colors.text_muted
                    } else {
                        colors.accent
                    },
                ));
            }
            scene.text.push(text(
                &format!("{value}%"),
                Rect::new(
                    bounds.x + bounds.width - TRACK_INSET - VALUE_WIDTH,
                    bounds.y,
                    VALUE_WIDTH,
                    ROW_HEIGHT,
                ),
                bounds.y + ROW_HEIGHT * 0.4,
                VALUE_SIZE,
                colors.text_muted,
                TextAlignment::Center,
            ));
        }
        ControlKind::Switch { on } => {
            let switch = ToggleSwitch::new(
                layout.switch(index),
                *on,
                colors.accent,
                colors.track,
                colors.on_accent,
                colors.text_muted,
            );
            scene.shapes.push(switch.track);
            scene.shapes.push(switch.thumb);
        }
        ControlKind::Choice { options, selected } => {
            for (option, label) in options.iter().enumerate() {
                let chip = layout.option(index, option, options.len());
                let active = option == *selected;
                let chip_hovered = hovered == Some(ControlTarget::Option { row: index, option });
                scene.shapes.push(RoundedRect::new(
                    chip,
                    CornerRadii::all(OPTION_HEIGHT * 0.5),
                    if active {
                        colors.accent
                    } else if chip_hovered {
                        colors.row_hover
                    } else {
                        colors.track
                    },
                ));
                scene.text.push(text(
                    label,
                    chip,
                    chip.y + OPTION_HEIGHT * 0.5 + VALUE_SIZE * 0.35,
                    VALUE_SIZE,
                    if active {
                        colors.on_accent
                    } else {
                        colors.text
                    },
                    TextAlignment::Center,
                ));
            }
        }
    }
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
    use crate::platform::audio::{AudioState, Endpoint};
    use crate::platform::system_services::{BluetoothState, PowerProfile, SystemServices};

    fn every_control() -> Vec<Control> {
        super::super::model::controls(
            AudioState {
                sink: Endpoint {
                    volume: 40,
                    muted: false,
                    available: true,
                },
                source: Endpoint {
                    volume: 80,
                    muted: true,
                    available: true,
                },
            },
            None,
            &SystemServices {
                power_profile: Some(PowerProfile::Balanced),
                link: None,
                bluetooth: Some(BluetoothState::Powered),
                wireless_enabled: Some(true),
            },
        )
    }

    #[test]
    fn rows_stack_inside_the_panel_without_overlapping() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, controls.len());

        for index in 0..controls.len() {
            let row = layout.row(index);
            assert!(row.x >= layout.panel.x);
            assert!(row.x + row.width <= layout.panel.x + layout.panel.width);
            assert!(row.y + row.height <= layout.panel.y + layout.panel.height);
            if index > 0 {
                let previous = layout.row(index - 1);
                assert!(previous.y + previous.height <= row.y);
            }
        }
    }

    #[test]
    fn a_glyph_and_a_track_are_separate_targets() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, controls.len());
        let glyph = layout.glyph(0);
        let track = layout.track(0);

        // Pressing the speaker mutes and pressing the bar sets a level. Collapsing them would
        // make muting impossible without also moving the volume.
        assert_eq!(
            layout.target_at(glyph.x + 1.0, glyph.y + 1.0, &controls),
            Some(ControlTarget::Glyph(0))
        );
        assert_eq!(
            layout.target_at(track.x + 1.0, track.y + 1.0, &controls),
            Some(ControlTarget::Track(0))
        );
    }

    #[test]
    fn a_press_along_a_track_maps_to_the_percentage_under_it() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, controls.len());
        let track = layout.track(0);

        assert_eq!(layout.percent_at(0, track.x), 0);
        assert_eq!(layout.percent_at(0, track.x + track.width), 100);
        assert_eq!(layout.percent_at(0, track.x + track.width * 0.5), 50);
        // Off either end clamps rather than wrapping or overflowing.
        assert_eq!(layout.percent_at(0, track.x - 500.0), 0);
        assert_eq!(layout.percent_at(0, track.x + track.width + 500.0), 100);
    }

    #[test]
    fn a_switch_press_resolves_to_its_own_row() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, controls.len());
        let wireless = controls
            .iter()
            .position(|control| matches!(control.kind, ControlKind::Switch { .. }))
            .expect("a switch exists");
        let switch = layout.switch(wireless);

        assert_eq!(
            layout.target_at(switch.x + 1.0, switch.y + 1.0, &controls),
            Some(ControlTarget::Glyph(wireless))
        );
    }

    #[test]
    fn each_profile_chip_is_its_own_target() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, controls.len());
        let row = controls
            .iter()
            .position(|control| matches!(control.kind, ControlKind::Choice { .. }))
            .expect("a choice exists");
        let ControlKind::Choice { options, .. } = &controls[row].kind else {
            unreachable!()
        };

        for option in 0..options.len() {
            let chip = layout.option(row, option, options.len());
            assert_eq!(
                layout.target_at(chip.x + 1.0, chip.y + 1.0, &controls),
                Some(ControlTarget::Option { row, option })
            );
        }
    }

    #[test]
    fn empty_bar_space_is_inert() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, controls.len());

        assert_eq!(layout.target_at(0.0, 0.0, &controls), None);
    }

    #[test]
    fn a_panel_with_nothing_to_control_says_so() {
        let scene = compose(&[], None, &Theme::DEFAULT, 1920, 1080);

        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content == "Nothing to control here")
        );
    }

    #[test]
    fn a_muted_slider_dims_its_glyph_without_losing_its_level() {
        let controls = every_control();
        let scene = compose(&controls, None, &Theme::DEFAULT, 1920, 1080);
        let colors = Colors::resolve(&Theme::DEFAULT.palette);

        // The microphone is muted at eighty percent: the glyph says silenced, the number keeps
        // the level that comes back on unmute.
        let glyph = scene
            .text
            .iter()
            .find(|text| text.content == controls[1].glyph)
            .expect("the muted glyph is drawn");
        assert_eq!(glyph.style.color, colors.text_muted);
        assert!(scene.text.iter().any(|text| text.content == "80%"));
    }
}
