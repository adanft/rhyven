//! Pure geometry for the screenshot tool.
//!
//! The panel is exactly what its contents cost and nothing more: a row of capture targets, a row
//! for the delay, a row for the cursor. It carries no preview — a picture of the screen shown on
//! the screen it is about is a thing to look at rather than a thing to decide with, and deciding
//! is all this panel does.

use crate::features::screenshot::model::{DELAY_OPTIONS, Target};
use crate::shared::ui::Rect;
use crate::theme::Theme;

/// One capture target. The same tile the launcher draws an application on, deliberately: both
/// are "one of a short row of things you press once", and two sizes for that would be two.
const TARGET_CARD_SIZE: f32 = 104.0;
const TARGET_GAP: f32 = 6.0;
const OUTPUT_MARGIN: f32 = 8.0;
/// The room the glyph is given inside a tile, and the glyph drawn in it. The slot is the taller
/// of the two so the label under it starts at one fixed height whatever the glyph turns out to be.
const TARGET_ICON_SLOT: f32 = 56.0;
const TARGET_ICON_SIZE: f32 = Theme::DEFAULT.metrics.typography.glyph.xl;
const TARGET_LABEL_SIZE: f32 = 16.0;
const CARD_PADDING: f32 = 8.0;
const CARD_CONTENT_GAP: f32 = 6.0;

/// The mark and the word that head a settings row.
const ROW_ICON_SIZE: f32 = Theme::DEFAULT.metrics.typography.glyph.md;
const ROW_LABEL_SIZE: f32 = 14.0;
const ROW_ITEM_GAP: f32 = 6.0;

const DELAY_OPTION_SIZE: f32 = 40.0;
const DELAY_OPTION_GAP: f32 = 6.0;

const SWITCH_WIDTH: f32 = 40.0;
const SWITCH_HEIGHT: f32 = 22.0;
const SWITCH_KNOB: f32 = 16.0;
/// How far the knob sits in from the track's edge. Derived, so the knob is centered in the track
/// however the two are sized rather than by a number that has to be kept in step with them.
const SWITCH_INSET: f32 = (SWITCH_HEIGHT - SWITCH_KNOB) * 0.5;

const PANEL_PADDING: f32 = Theme::DEFAULT.metrics.space.lg + Theme::DEFAULT.metrics.space.sm;
const SECTION_GAP: f32 = PANEL_PADDING;

const CONTENT_WIDTH: f32 = TARGET_CARD_SIZE * 4.0 + TARGET_GAP * 3.0;
const CURSOR_ROW_HEIGHT: f32 = SWITCH_HEIGHT;

pub(crate) const PANEL_WIDTH: f32 = CONTENT_WIDTH + PANEL_PADDING * 2.0;
#[cfg(test)]
pub(crate) const PANEL_HEIGHT: f32 = PANEL_PADDING
    + TARGET_CARD_SIZE
    + SECTION_GAP
    + DELAY_OPTION_SIZE
    + SECTION_GAP
    + CURSOR_ROW_HEIGHT
    + PANEL_PADDING;

pub(crate) const PANEL_RADIUS: f32 = Theme::DEFAULT.metrics.radius.xl;
pub(crate) const CARD_RADIUS: f32 = Theme::DEFAULT.metrics.radius.lg;
/// A capsule, because a delay is one of a set of alternatives rather than a surface.
pub(crate) const SWITCH_RADIUS: f32 = SWITCH_HEIGHT * 0.5;

pub(crate) const ROW_ICON_GLYPH_SIZE: f32 = ROW_ICON_SIZE;
pub(crate) const ROW_LABEL_TEXT_SIZE: f32 = ROW_LABEL_SIZE;
pub(crate) const DELAY_LABEL_TEXT_SIZE: f32 = ROW_LABEL_SIZE;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TargetCard {
    pub(crate) target: Target,
    pub(crate) bounds: Rect,
    pub(crate) icon_bounds: Rect,
    pub(crate) label_bounds: Rect,
}

/// One settings row: a mark, a word, and whatever it controls off to the right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SettingRow {
    pub(crate) icon: Rect,
    pub(crate) label: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Layout {
    pub(crate) modal: Rect,
    pub(crate) targets: [TargetCard; 4],
    pub(crate) delay_row: SettingRow,
    pub(crate) delays: [Rect; DELAY_OPTIONS.len()],
    pub(crate) cursor_row: SettingRow,
    pub(crate) cursor_switch: Rect,
    pub(crate) target_icon_size: f32,
    pub(crate) target_label_size: f32,
    pub(crate) delay_label_size: f32,
}

impl Layout {
    pub(crate) fn centered(width: i32, height: i32) -> Self {
        let output_width = width.max(0) as f32;
        let output_height = height.max(0) as f32;
        let available_width = (output_width - OUTPUT_MARGIN * 2.0).max(0.0);
        let available_height = (output_height - OUTPUT_MARGIN * 2.0).max(0.0);
        let panel_width = PANEL_WIDTH.min(available_width);
        let padding = PANEL_PADDING.min(panel_width * 0.05);
        let content_width = (panel_width - padding * 2.0).max(0.0);
        let target_gap = TARGET_GAP.min(content_width * 0.02);
        let section_gap = SECTION_GAP.min(available_height * 0.06);
        let delay_size = DELAY_OPTION_SIZE.min(
            (content_width - 60.0 - DELAY_OPTION_GAP * (DELAY_OPTIONS.len() - 1) as f32).max(0.0)
                / DELAY_OPTIONS.len() as f32,
        );
        let fixed_height =
            padding * 2.0 + section_gap * 2.0 + delay_size.max(ROW_LABEL_SIZE) + CURSOR_ROW_HEIGHT;
        let target_size = TARGET_CARD_SIZE
            .min(
                (content_width - target_gap * 3.0).max(0.0)
                    / [Target::All, Target::Monitor, Target::Window, Target::Area].len() as f32,
            )
            .min((available_height - fixed_height).max(0.0));
        let panel_height = (fixed_height + target_size).min(available_height);
        let modal = Rect::centered(output_width, output_height, panel_width, panel_height);
        let content_x = modal.x + padding;
        let content_right = modal.x + modal.width - padding;

        let targets_y = modal.y + padding;
        let targets = [Target::All, Target::Monitor, Target::Window, Target::Area].map(|target| {
            let bounds = Rect::new(
                content_x + target_index(target) as f32 * (target_size + target_gap),
                targets_y,
                target_size,
                target_size,
            );
            let card_padding = CARD_PADDING.min(target_size * 0.08);
            let label_size = TARGET_LABEL_SIZE.min(target_size * 0.24);
            let content_gap = CARD_CONTENT_GAP.min(target_size * 0.06);
            let icon_height = TARGET_ICON_SLOT
                .min((target_size - card_padding * 2.0 - label_size - content_gap).max(0.0));
            TargetCard {
                target,
                bounds,
                icon_bounds: Rect::new(
                    bounds.x + card_padding,
                    bounds.y + card_padding,
                    (bounds.width - card_padding * 2.0).max(0.0),
                    icon_height,
                ),
                label_bounds: Rect::new(
                    bounds.x + card_padding,
                    bounds.y + card_padding + icon_height + content_gap,
                    (bounds.width - card_padding * 2.0).max(0.0),
                    label_size,
                ),
            }
        });

        let delay_y = targets_y + target_size + section_gap;
        // Right to left from the content's own edge, so the row of options stays put whatever the
        // word to its left turns out to measure.
        let delays_width = DELAY_OPTIONS.len() as f32 * delay_size
            + (DELAY_OPTIONS.len() - 1) as f32 * DELAY_OPTION_GAP;
        let delays_x = content_right - delays_width;
        let delays = std::array::from_fn(|index| {
            Rect::new(
                delays_x + index as f32 * (delay_size + DELAY_OPTION_GAP),
                delay_y,
                delay_size,
                delay_size,
            )
        });

        let delay_row_height = delay_size.max(ROW_LABEL_SIZE);
        let cursor_y = delay_y + delay_row_height + section_gap;
        let cursor_switch = Rect::new(
            content_right - SWITCH_WIDTH,
            cursor_y + (CURSOR_ROW_HEIGHT - SWITCH_HEIGHT) * 0.5,
            SWITCH_WIDTH,
            SWITCH_HEIGHT,
        );

        Self {
            modal,
            targets,
            delay_row: setting_row(content_x, delay_y, delay_row_height, delays_x),
            delays,
            cursor_row: setting_row(content_x, cursor_y, CURSOR_ROW_HEIGHT, cursor_switch.x),
            cursor_switch,
            target_icon_size: TARGET_ICON_SIZE.min(target_size * 0.5),
            target_label_size: TARGET_LABEL_SIZE.min(target_size * 0.24),
            delay_label_size: DELAY_LABEL_TEXT_SIZE.min(delay_size * 0.45),
        }
    }

    /// Where the switch's knob sits, from fully off at zero to fully on at one.
    ///
    /// Derived from the track rather than stored, because the knob has no position of its own —
    /// it is somewhere between exactly two, and where it is is the whole content of the control.
    /// A fraction rather than a flag because the knob slides: a control whose only moving part
    /// teleports says the state changed without ever showing it change.
    pub(crate) fn cursor_knob(self, thrown: f32) -> Rect {
        let track = self.cursor_switch;
        let off = track.x + SWITCH_INSET;
        let on = track.x + track.width - SWITCH_INSET - SWITCH_KNOB;
        let x = off + (on - off) * thrown.clamp(0.0, 1.0);
        Rect::new(
            x,
            track.y + (track.height - SWITCH_KNOB) * 0.5,
            SWITCH_KNOB,
            SWITCH_KNOB,
        )
    }

    /// Which delay option a point lands on, if any.
    pub(crate) fn delay_at(self, x: f32, y: f32) -> Option<usize> {
        self.delays.iter().position(|option| option.contains(x, y))
    }

    /// Which capture target a point lands on, if any.
    pub(crate) fn target_at(self, x: f32, y: f32) -> Option<Target> {
        self.targets
            .iter()
            .find(|card| card.bounds.contains(x, y))
            .map(|card| card.target)
    }
}

/// The mark and word that head one settings row, with the word given whatever is left before the
/// control on the right.
fn setting_row(x: f32, y: f32, height: f32, control_x: f32) -> SettingRow {
    let icon = Rect::new(
        x,
        y + (height - ROW_ICON_SIZE) * 0.5,
        ROW_ICON_SIZE,
        ROW_ICON_SIZE,
    );
    let label_x = icon.x + icon.width + ROW_ITEM_GAP;
    SettingRow {
        icon,
        label: Rect::new(
            label_x,
            y + (height - ROW_LABEL_SIZE) * 0.5,
            (control_x - ROW_ITEM_GAP - label_x).max(0.0),
            ROW_LABEL_SIZE,
        ),
    }
}

const fn target_index(target: Target) -> usize {
    match target {
        Target::All => 0,
        Target::Monitor => 1,
        Target::Window => 2,
        Target::Area => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_is_exactly_its_three_rows_plus_its_padding() {
        let layout = Layout::centered(1920, 1080);

        assert_eq!(layout.modal.width, PANEL_WIDTH);
        assert_eq!(layout.modal.height, PANEL_HEIGHT);
        // Four tiles and their gaps are the panel's width; nothing is left over.
        assert_eq!(CONTENT_WIDTH, layout.modal.width - PANEL_PADDING * 2.0);
        let last = layout.targets[3].bounds;
        assert_eq!(
            last.x + last.width,
            layout.modal.x + layout.modal.width - PANEL_PADDING
        );
    }

    #[test]
    fn every_row_is_inside_the_panel_and_none_overlaps_the_next() {
        let layout = Layout::centered(1920, 1080);
        let bottom = |rect: Rect| rect.y + rect.height;

        assert!(layout.targets[0].bounds.y >= layout.modal.y);
        assert!(bottom(layout.targets[0].bounds) <= layout.delays[0].y);
        assert!(bottom(layout.delays[0]) <= layout.cursor_switch.y);
        assert!(bottom(layout.cursor_switch) <= layout.modal.y + layout.modal.height);
    }

    #[test]
    fn the_delay_options_hold_the_far_side_of_the_row() {
        let layout = Layout::centered(1920, 1080);
        let last = layout.delays[DELAY_OPTIONS.len() - 1];

        // Anchored right, so the word "Timer" beside them can measure whatever it measures.
        assert_eq!(
            last.x + last.width,
            layout.modal.x + layout.modal.width - PANEL_PADDING
        );
        // And the label never reaches them.
        assert!(layout.delay_row.label.x + layout.delay_row.label.width <= layout.delays[0].x);
    }

    #[test]
    fn the_knob_never_leaves_its_track_anywhere_along_it() {
        // Checked all the way across rather than at the two ends, because the knob is now
        // somewhere between them for a tenth of a second every time it is thrown.
        let layout = Layout::centered(1920, 1080);
        let track = layout.cursor_switch;

        for step in 0..=10 {
            let knob = layout.cursor_knob(step as f32 / 10.0);
            assert!(knob.x >= track.x);
            assert!(knob.x + knob.width <= track.x + track.width);
            // Centered vertically whatever the two heights are.
            assert_eq!(knob.y + knob.height * 0.5, track.y + track.height * 0.5);
        }
        assert!(layout.cursor_knob(1.0).x > layout.cursor_knob(0.0).x);
        // Monotonic: a knob that went backwards partway would read as a bounce nobody asked for.
        let mut previous = f32::NEG_INFINITY;
        for step in 0..=10 {
            let x = layout.cursor_knob(step as f32 / 10.0).x;
            assert!(x >= previous);
            previous = x;
        }
    }

    #[test]
    fn hit_testing_matches_what_is_drawn() {
        let layout = Layout::centered(1920, 1080);

        for card in layout.targets {
            assert_eq!(
                layout.target_at(card.bounds.x + 1.0, card.bounds.y + 1.0),
                Some(card.target)
            );
        }
        for (index, option) in layout.delays.iter().enumerate() {
            assert_eq!(layout.delay_at(option.x + 1.0, option.y + 1.0), Some(index));
        }
        assert_eq!(layout.target_at(0.0, 0.0), None);
        assert_eq!(layout.delay_at(0.0, 0.0), None);
    }

    #[test]
    fn a_tile_stacks_its_glyph_over_its_word_without_them_meeting() {
        let layout = Layout::centered(1920, 1080);
        let card = layout.targets[0];

        assert_eq!(card.icon_bounds.x, card.label_bounds.x);
        assert_eq!(card.icon_bounds.width, card.label_bounds.width);
        assert_eq!(
            card.label_bounds.y,
            card.icon_bounds.y + card.icon_bounds.height + CARD_CONTENT_GAP
        );
        assert!(
            card.label_bounds.y + card.label_bounds.height <= card.bounds.y + card.bounds.height
        );
    }

    #[test]
    fn a_small_output_keeps_every_control_inside_the_panel_and_surface() {
        let layout = Layout::centered(320, 200);
        assert!(layout.modal.x >= 0.0 && layout.modal.y >= 0.0);
        assert!(layout.modal.x + layout.modal.width <= 320.0);
        assert!(layout.modal.y + layout.modal.height <= 200.0);
        for card in layout.targets {
            assert!(
                layout
                    .modal
                    .contains(card.bounds.x + 0.1, card.bounds.y + 0.1)
            );
            assert!(card.bounds.x + card.bounds.width <= layout.modal.x + layout.modal.width);
            assert!(card.bounds.y + card.bounds.height <= layout.modal.y + layout.modal.height);
        }
        for delay in layout.delays {
            assert!(delay.x >= layout.modal.x);
            assert!(delay.x + delay.width <= layout.modal.x + layout.modal.width);
            assert!(delay.y + delay.height <= layout.modal.y + layout.modal.height);
        }
        assert!(
            layout.cursor_switch.x + layout.cursor_switch.width
                <= layout.modal.x + layout.modal.width
        );
        assert!(
            layout.cursor_switch.y + layout.cursor_switch.height
                <= layout.modal.y + layout.modal.height
        );
    }
}
