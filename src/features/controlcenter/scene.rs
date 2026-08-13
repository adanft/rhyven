//! Pure geometry and drawing for the control centre.

use super::model::{Control, ControlKind};
use crate::runtime::overlay::{OverlayImage, OverlayScene, OverlayText};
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
/// The user's picture, drawn round in the header.
const AVATAR_SIZE: f32 = 28.0;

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
/// Wide enough for the longest thing an info row says on its right — "Not connected".
const STATE_WIDTH: f32 = 92.0;
/// One device entry in a list row. Shorter than a control row: it carries a name and nothing to
/// adjust, so the height a slider needs would only be empty space.
const DEVICE_HEIGHT: f32 = 26.0;
const DEVICE_GAP: f32 = 4.0;
/// The band under a prompt's question, holding the code or the field being typed into.
const DETAIL_HEIGHT: f32 = 30.0;
/// A code has to be read off one screen and compared against another, so it is set larger than
/// anything else in the panel — a six-digit number in label type is a number people get wrong.
const DETAIL_SIZE: f32 = 20.0;
/// Answer buttons are wider than a choice chip: they carry words rather than one option each.
const ACTION_HEIGHT: f32 = 30.0;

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
    /// Centres the panel, sized to its actual rows — a device list is taller than a slider, so a
    /// fixed row height would either clip the list or leave a gap under everything else.
    pub(crate) fn centered(width: i32, height: i32, controls: &[Control]) -> Self {
        let rows = controls.len();
        let count = rows.max(1) as f32;
        let measured: f32 = if controls.is_empty() {
            ROW_HEIGHT * count
        } else {
            let probe = Self {
                panel: Rect::new(0.0, 0.0, PANEL_WIDTH, 0.0),
                rows,
            };
            (0..rows)
                .map(|index| probe.row_height(controls, index))
                .sum()
        };
        let panel_height = HEADER_HEIGHT + measured + ROW_GAP * (count - 1.0) + PANEL_PADDING * 2.0;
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

    /// How tall a row is, which a device list grows with its entries.
    fn row_height(self, controls: &[Control], index: usize) -> f32 {
        match controls.get(index).map(|control| &control.kind) {
            Some(ControlKind::Devices { options }) => {
                let count = options.len().max(1) as f32;
                DEVICE_HEIGHT * count + DEVICE_GAP * (count - 1.0) + DEVICE_GAP * 2.0
            }
            Some(ControlKind::Prompt { detail, .. }) => {
                let detail = if detail.is_some() {
                    DETAIL_HEIGHT + DEVICE_GAP
                } else {
                    0.0
                };
                ROW_HEIGHT * 0.7 + detail + ACTION_HEIGHT + DEVICE_GAP * 3.0
            }
            _ => ROW_HEIGHT,
        }
    }

    /// The band holding a prompt's code, or the field it is typed into.
    pub(crate) fn detail(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        Rect::new(
            row.x + TRACK_INSET,
            row.y + ROW_HEIGHT * 0.7,
            row.width - TRACK_INSET * 2.0,
            DETAIL_HEIGHT,
        )
    }

    /// One of a prompt's two answer buttons, laid out along the bottom of its row.
    ///
    /// Accepting sits on the right, where every other confirm in this shell puts it, so a user
    /// pressing by muscle memory does not reject a pairing they meant to accept.
    pub(crate) fn action(self, controls: &[Control], index: usize, option: usize) -> Rect {
        let row = self.row_for(controls, index);
        let width = (row.width - TRACK_INSET * 2.0 - OPTION_GAP) * 0.5;
        Rect::new(
            row.x + TRACK_INSET + (1 - option.min(1)) as f32 * (width + OPTION_GAP),
            row.y + row.height - ACTION_HEIGHT - DEVICE_GAP * 2.0,
            width.max(0.0),
            ACTION_HEIGHT,
        )
    }

    /// One device entry inside a list row.
    pub(crate) fn device(self, controls: &[Control], index: usize, option: usize) -> Rect {
        let row = self.row_for(controls, index);
        Rect::new(
            row.x + DEVICE_GAP,
            row.y + DEVICE_GAP + option as f32 * (DEVICE_HEIGHT + DEVICE_GAP),
            row.width - DEVICE_GAP * 2.0,
            DEVICE_HEIGHT,
        )
    }

    /// A row's bounds, accounting for every row above it that may be taller than the default.
    pub(crate) fn row_for(self, controls: &[Control], index: usize) -> Rect {
        let mut y = self.panel.y + PANEL_PADDING + HEADER_HEIGHT;
        for above in 0..index {
            y += self.row_height(controls, above) + ROW_GAP;
        }
        Rect::new(
            self.panel.x + PANEL_PADDING,
            y,
            self.panel.width - PANEL_PADDING * 2.0,
            self.row_height(controls, index),
        )
    }

    /// The glyph box at a row's left edge.
    /// A glyph box that accounts for taller rows above it.
    pub(crate) fn glyph_for(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        Rect::new(
            row.x + 6.0,
            row.y + (ROW_HEIGHT.min(row.height) - GLYPH_BOX) * 0.5,
            GLYPH_BOX,
            GLYPH_BOX,
        )
    }

    /// A slider's draggable track.
    pub(crate) fn track(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        let left = self.glyph_for(controls, index);
        let start = left.x + left.width + TRACK_INSET;
        Rect::new(
            start,
            row.y + ROW_HEIGHT * 0.62,
            (row.x + row.width - TRACK_INSET - VALUE_WIDTH - start).max(0.0),
            TRACK_HEIGHT,
        )
    }

    /// A switch, right-aligned in its row.
    pub(crate) fn switch(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        Rect::new(
            row.x + row.width - TRACK_INSET - SWITCH_WIDTH,
            row.y + (ROW_HEIGHT - SWITCH_HEIGHT) * 0.5,
            SWITCH_WIDTH,
            SWITCH_HEIGHT,
        )
    }

    /// One option chip in a choice row.
    pub(crate) fn option(
        self,
        controls: &[Control],
        index: usize,
        option: usize,
        count: usize,
    ) -> Rect {
        let row = self.row_for(controls, index);
        let left = self.glyph_for(controls, index);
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
            // An info row's glyph is decoration. Letting it resolve would light it up on hover
            // for a press that goes on to do nothing.
            let pressable = !matches!(control.kind, ControlKind::Info { .. });
            if pressable && self.glyph_for(controls, index).contains(x, y) {
                return Some(ControlTarget::Glyph(index));
            }
            match &control.kind {
                ControlKind::Slider { .. } => {
                    // A hair-thin track is hard to hit, so the whole row's right half accepts a
                    // press. The glyph is checked first, so muting still wins where they meet.
                    let track = self.track(controls, index);
                    let row = self.row_for(controls, index);
                    if x >= track.x && x <= track.x + track.width && row.contains(x, y) {
                        return Some(ControlTarget::Track(index));
                    }
                }
                ControlKind::Switch { .. } => {
                    if self.switch(controls, index).contains(x, y) {
                        return Some(ControlTarget::Glyph(index));
                    }
                }
                ControlKind::Choice { options, .. } => {
                    for option in 0..options.len() {
                        if self
                            .option(controls, index, option, options.len())
                            .contains(x, y)
                        {
                            return Some(ControlTarget::Option { row: index, option });
                        }
                    }
                }
                ControlKind::Devices { options } => {
                    for option in 0..options.len() {
                        if self.device(controls, index, option).contains(x, y) {
                            return Some(ControlTarget::Option { row: index, option });
                        }
                    }
                }
                // Nothing on an info row answers a press. It reports; it does not control.
                ControlKind::Info { .. } => {}
                ControlKind::Prompt { .. } => {
                    // Only the two buttons answer. The rest of the row — the question, the code —
                    // is deliberately inert: a stray press anywhere near a pairing dialog must not
                    // be able to confirm one.
                    for option in 0..2 {
                        if self.action(controls, index, option).contains(x, y) {
                            return Some(ControlTarget::Option { row: index, option });
                        }
                    }
                }
            }
        }
        None
    }

    /// The percentage a press at `x` on a row's track asks for.
    pub(crate) fn percent_at(self, controls: &[Control], index: usize, x: f32) -> u8 {
        let track = self.track(controls, index);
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
    avatar: Option<&std::path::Path>,
    theme: &Theme,
    width: i32,
    height: i32,
) -> OverlayScene {
    let layout = Layout::centered(width, height, controls);
    let colors = Colors::resolve(&theme.palette);
    let mut scene = OverlayScene::default();

    scene.shapes.push(RoundedRect::new(
        layout.panel,
        CornerRadii::all(PANEL_RADIUS),
        colors.panel,
    ));
    // The picture goes first, and the title starts after it — a header that reflowed depending on
    // whether the user has set one would put the title in two different places on two machines.
    let avatar_bounds = Rect::new(
        layout.panel.x + PANEL_PADDING,
        layout.panel.y + PANEL_PADDING * 0.5,
        AVATAR_SIZE,
        AVATAR_SIZE,
    );
    if let Some(avatar) = avatar {
        scene.images.push(OverlayImage {
            source: avatar.to_path_buf(),
            pixels: None,
            bounds: avatar_bounds,
            // A full corner radius on a square is a circle, which is how every other shell draws
            // a person rather than a picture.
            corner_radius: AVATAR_SIZE * 0.5,
        });
    }
    scene.text.push(text(
        "Controls",
        Rect::new(
            avatar_bounds.x + AVATAR_SIZE + PANEL_PADDING * 0.5,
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

    for index in 0..controls.len() {
        draw_row(&mut scene, layout, index, controls, hovered, colors);
    }
    scene
}

fn draw_row(
    scene: &mut OverlayScene,
    layout: Layout,
    index: usize,
    all: &[Control],
    hovered: Option<ControlTarget>,
    colors: Colors,
) {
    let control = &all[index];
    let bounds = layout.row_for(all, index);
    scene.shapes.push(RoundedRect::new(
        bounds,
        CornerRadii::all(ROW_RADIUS),
        colors.row,
    ));

    let glyph_bounds = layout.glyph_for(all, index);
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
        &control.label,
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
            let track = layout.track(all, index);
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
                layout.switch(all, index),
                *on,
                colors.accent,
                colors.track,
                colors.on_accent,
                colors.text_muted,
            );
            scene.shapes.push(switch.track);
            scene.shapes.push(switch.thumb);
        }
        ControlKind::Devices { options } => {
            for (option, device) in options.iter().enumerate() {
                let entry = layout.device(all, index, option);
                let entry_hovered = hovered == Some(ControlTarget::Option { row: index, option });
                scene.shapes.push(RoundedRect::new(
                    entry,
                    CornerRadii::all(ROW_RADIUS),
                    if device.is_default {
                        colors.accent
                    } else if entry_hovered {
                        colors.row_hover
                    } else {
                        colors.track
                    },
                ));
                scene.text.push(text(
                    &device.description,
                    Rect::new(
                        entry.x + TRACK_INSET,
                        entry.y,
                        entry.width - TRACK_INSET * 2.0,
                        DEVICE_HEIGHT,
                    ),
                    entry.y + DEVICE_HEIGHT * 0.5 + VALUE_SIZE * 0.35,
                    VALUE_SIZE,
                    if device.is_default {
                        colors.on_accent
                    } else {
                        colors.text
                    },
                    TextAlignment::Start,
                ));
            }
        }
        ControlKind::Info {
            detail,
            state,
            healthy,
        } => {
            if let Some(detail) = detail {
                scene.text.push(text(
                    detail,
                    Rect::new(
                        glyph_bounds.x + glyph_bounds.width + TRACK_INSET,
                        bounds.y,
                        bounds.width,
                        ROW_HEIGHT,
                    ),
                    bounds.y + ROW_HEIGHT * 0.68,
                    VALUE_SIZE,
                    colors.text_muted,
                    TextAlignment::Start,
                ));
            }
            // In the column a switch would occupy, so a panel of mixed rows still reads as one
            // list rather than as two things stacked. Fixed width and centred, the same way the
            // slider's percentage is placed — there is no end-aligned text in this shell.
            scene.text.push(text(
                state,
                Rect::new(
                    bounds.x + bounds.width - TRACK_INSET - STATE_WIDTH,
                    bounds.y,
                    STATE_WIDTH,
                    ROW_HEIGHT,
                ),
                bounds.y + ROW_HEIGHT * 0.5 + VALUE_SIZE * 0.35,
                VALUE_SIZE,
                if *healthy {
                    colors.accent
                } else {
                    colors.text_muted
                },
                TextAlignment::Center,
            ));
        }
        ControlKind::Prompt { detail, accept } => {
            if let Some(detail) = detail {
                let band = layout.detail(all, index);
                scene.shapes.push(RoundedRect::new(
                    band,
                    CornerRadii::all(ROW_RADIUS),
                    colors.track,
                ));
                scene.text.push(text(
                    detail,
                    band,
                    band.y + DETAIL_HEIGHT * 0.5 + DETAIL_SIZE * 0.35,
                    DETAIL_SIZE,
                    colors.text,
                    TextAlignment::Center,
                ));
            }
            for (option, label) in [*accept, "Reject"].into_iter().enumerate() {
                let button = layout.action(all, index, option);
                let accepting = option == 0;
                let button_hovered = hovered == Some(ControlTarget::Option { row: index, option });
                scene.shapes.push(RoundedRect::new(
                    button,
                    CornerRadii::all(ACTION_HEIGHT * 0.5),
                    // Accepting is the only filled button. A pair of equally weighted buttons on a
                    // security question invites the press that finishes fastest.
                    if accepting {
                        colors.accent
                    } else if button_hovered {
                        colors.row_hover
                    } else {
                        colors.track
                    },
                ));
                scene.text.push(text(
                    label,
                    button,
                    button.y + ACTION_HEIGHT * 0.5 + VALUE_SIZE * 0.35,
                    VALUE_SIZE,
                    if accepting {
                        colors.on_accent
                    } else {
                        colors.text
                    },
                    TextAlignment::Center,
                ));
            }
        }
        ControlKind::Choice { options, selected } => {
            for (option, label) in options.iter().enumerate() {
                let chip = layout.option(all, index, option, options.len());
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
    use crate::features::controlcenter::model::ControlId;
    use crate::platform::audio::{AudioState, Endpoint};
    use crate::platform::system_services::{BluetoothState, PowerProfile, SystemServices};

    fn every_control() -> Vec<Control> {
        super::super::model::controls(
            super::super::model::AudioInputs {
                state: AudioState {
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
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices {
                power_profile: Some(PowerProfile::Balanced),
                link: None,
                bluetooth: Some(BluetoothState::Powered),
                wireless_enabled: Some(true),
                avatar: None,
            },
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn rows_stack_inside_the_panel_without_overlapping() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, &controls);

        for index in 0..controls.len() {
            let row = layout.row_for(&controls, index);
            assert!(row.x >= layout.panel.x);
            assert!(row.x + row.width <= layout.panel.x + layout.panel.width);
            assert!(row.y + row.height <= layout.panel.y + layout.panel.height);
            if index > 0 {
                let previous = layout.row_for(&controls, index - 1);
                assert!(previous.y + previous.height <= row.y);
            }
        }
    }

    #[test]
    fn a_glyph_and_a_track_are_separate_targets() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, &controls);
        let glyph = layout.glyph_for(&controls, 0);
        let track = layout.track(&controls, 0);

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
        let layout = Layout::centered(1920, 1080, &controls);
        let track = layout.track(&controls, 0);

        assert_eq!(layout.percent_at(&controls, 0, track.x), 0);
        assert_eq!(layout.percent_at(&controls, 0, track.x + track.width), 100);
        assert_eq!(
            layout.percent_at(&controls, 0, track.x + track.width * 0.5),
            50
        );
        // Off either end clamps rather than wrapping or overflowing.
        assert_eq!(layout.percent_at(&controls, 0, track.x - 500.0), 0);
        assert_eq!(
            layout.percent_at(&controls, 0, track.x + track.width + 500.0),
            100
        );
    }

    #[test]
    fn a_switch_press_resolves_to_its_own_row() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, &controls);
        let wireless = controls
            .iter()
            .position(|control| matches!(control.kind, ControlKind::Switch { .. }))
            .expect("a switch exists");
        let switch = layout.switch(&controls, wireless);

        assert_eq!(
            layout.target_at(switch.x + 1.0, switch.y + 1.0, &controls),
            Some(ControlTarget::Glyph(wireless))
        );
    }

    #[test]
    fn each_profile_chip_is_its_own_target() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, &controls);
        let row = controls
            .iter()
            .position(|control| matches!(control.kind, ControlKind::Choice { .. }))
            .expect("a choice exists");
        let ControlKind::Choice { options, .. } = &controls[row].kind else {
            unreachable!()
        };

        for option in 0..options.len() {
            let chip = layout.option(&controls, row, option, options.len());
            assert_eq!(
                layout.target_at(chip.x + 1.0, chip.y + 1.0, &controls),
                Some(ControlTarget::Option { row, option })
            );
        }
    }

    #[test]
    fn empty_bar_space_is_inert() {
        let controls = every_control();
        let layout = Layout::centered(1920, 1080, &controls);

        assert_eq!(layout.target_at(0.0, 0.0, &controls), None);
    }

    #[test]
    fn a_panel_with_nothing_to_control_says_so() {
        let scene = compose(&[], None, None, &Theme::DEFAULT, 1920, 1080);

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
        let scene = compose(&controls, None, None, &Theme::DEFAULT, 1920, 1080);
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

    #[test]
    fn a_user_with_no_picture_still_gets_the_same_header() {
        let without = compose(&[], None, None, &Theme::DEFAULT, 1920, 1080);
        let with = compose(
            &[],
            None,
            Some(std::path::Path::new("/home/example/.face")),
            &Theme::DEFAULT,
            1920,
            1080,
        );

        // The title sits in the same place either way. A header that reflowed depending on
        // whether a picture was set would look different on two machines for no reason the user
        // could name.
        let title = |scene: &OverlayScene| {
            scene
                .text
                .iter()
                .find(|text| text.content == "Controls")
                .expect("the header is titled")
                .baseline
        };
        assert_eq!(title(&without), title(&with));
        assert!(without.images.is_empty());
        assert_eq!(with.images.len(), 1);
    }

    #[test]
    fn the_picture_is_drawn_as_a_circle() {
        let scene = compose(
            &[],
            None,
            Some(std::path::Path::new("/home/example/.face")),
            &Theme::DEFAULT,
            1920,
            1080,
        );

        // A full corner radius on a square is a circle, which is how a person is drawn rather
        // than a picture.
        let image = &scene.images[0];
        assert_eq!(image.bounds.width, image.bounds.height);
        assert_eq!(image.corner_radius, image.bounds.width * 0.5);
    }

    #[test]
    fn a_prompts_two_answers_are_the_only_part_of_it_that_answers() {
        // A press on the question or the code must not confirm a pairing. Everything outside the
        // two buttons is inert on purpose.
        let controls = [prompt()];
        let layout = Layout::centered(600, 600, &controls);
        let row = layout.row_for(&controls, 0);
        let accept = layout.action(&controls, 0, 0);

        assert_eq!(
            layout.target_at(accept.x + 4.0, accept.y + 4.0, &controls),
            Some(ControlTarget::Option { row: 0, option: 0 })
        );
        // The question's own line, above the buttons.
        assert_eq!(layout.target_at(row.x + 4.0, row.y + 4.0, &controls), None);
    }

    #[test]
    fn accepting_sits_where_every_other_confirm_in_this_shell_sits() {
        // On the right. A user pressing by muscle memory must not reject a pairing they meant to
        // accept, and the two buttons must not overlap at all.
        let controls = [prompt()];
        let layout = Layout::centered(600, 600, &controls);

        let accept = layout.action(&controls, 0, 0);
        let reject = layout.action(&controls, 0, 1);

        assert!(accept.x > reject.x);
        assert!(reject.x + reject.width <= accept.x);
        let row = layout.row_for(&controls, 0);
        assert!(accept.y + accept.height <= row.y + row.height);
    }

    fn prompt() -> Control {
        Control {
            id: ControlId::Pairing,
            glyph: "",
            label: "Does this code match the other device?".into(),
            kind: ControlKind::Prompt {
                detail: Some("000042".into()),
                accept: "Confirm",
            },
        }
    }

    #[test]
    fn an_info_rows_reading_stays_clear_of_its_own_label() {
        // The state sits in the column a switch would occupy. Overlapping the label would put an
        // address and a state on top of each other on exactly the row somebody is squinting at.
        let controls = [info()];
        let layout = Layout::centered(600, 600, &controls);
        let row = layout.row_for(&controls, 0);
        let glyph = layout.glyph_for(&controls, 0);

        let state_left = row.x + row.width - TRACK_INSET - STATE_WIDTH;
        assert!(state_left > glyph.x + glyph.width);
        assert!(state_left + STATE_WIDTH <= row.x + row.width);
    }

    #[test]
    fn nothing_on_an_info_row_answers_a_press() {
        // It reports; it does not control. A hover that lit up would be promising otherwise.
        let controls = [info()];
        let layout = Layout::centered(600, 600, &controls);
        let row = layout.row_for(&controls, 0);

        assert_eq!(
            layout.target_at(
                row.x + row.width - 20.0,
                row.y + row.height * 0.5,
                &controls
            ),
            None
        );
    }

    fn info() -> Control {
        Control {
            id: ControlId::Adapter,
            glyph: "",
            label: "enp6s0".into(),
            kind: ControlKind::Info {
                detail: Some("192.168.1.12".into()),
                state: "Connected",
                healthy: true,
            },
        }
    }
}
