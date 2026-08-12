//! Pure geometry and drawing for the power menu.
//!
//! Both steps share one panel size. A confirmation that resized the dialog would move the buttons
//! out from under the pointer at exactly the moment precision matters most.

use super::model::{ConfirmChoice, PowerMenuModel, SessionAction, Step};
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::{
    Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint, TextOverflow,
    TextStyle,
};
use crate::theme::{Palette, Theme};

const PALETTE: Palette = Theme::DEFAULT.palette;

/// One action tile. Square, because the glyph is the content and the label sits under it.
const TILE_SIZE: f32 = 96.0;
const TILE_GAP: f32 = 12.0;
const TILE_RADIUS: f32 = 14.0;
const PANEL_PADDING: f32 = 24.0;
/// Room under the tiles for the prompt a confirmation replaces them with.
const PROMPT_HEIGHT: f32 = 96.0;
const BUTTON_WIDTH: f32 = 132.0;
const BUTTON_HEIGHT: f32 = 40.0;
const BUTTON_GAP: f32 = 12.0;
const BUTTON_RADIUS: f32 = 10.0;

const GLYPH_SIZE: f32 = 30.0;
const LABEL_SIZE: f32 = 13.0;
const PROMPT_SIZE: f32 = 16.0;
const DETAIL_SIZE: f32 = 13.0;

const PANEL_FILL: Color = PALETTE.surface;
const TILE_FILL: Color = PALETTE.surface_raised;
const TILE_HOVER: Color = PALETTE.surface_hover;
const TEXT: Color = PALETTE.text;
const TEXT_MUTED: Color = PALETTE.text_muted;
const ON_ACCENT: Color = PALETTE.on_accent;
/// The confirming button is drawn in danger colours for every action, including the recoverable
/// ones. The prompt is what distinguishes them; the button is always "the one that does it".
const PROCEED_FILL: Color = PALETTE.danger;
const CANCEL_FILL: Color = PALETTE.surface_raised;
const FOCUS_RING: Color = PALETTE.primary;
const FOCUS_RING_INSET: f32 = 3.0;

const GLYPH_LOCK: &str = "\u{f023}";
const GLYPH_SUSPEND: &str = "\u{f186}";
const GLYPH_LOGOUT: &str = "\u{f2f5}";
const GLYPH_REBOOT: &str = "\u{f021}";
const GLYPH_POWER_OFF: &str = "\u{f011}";

const fn glyph(action: SessionAction) -> &'static str {
    match action {
        SessionAction::Lock => GLYPH_LOCK,
        SessionAction::Suspend => GLYPH_SUSPEND,
        SessionAction::LogOut => GLYPH_LOGOUT,
        SessionAction::Reboot => GLYPH_REBOOT,
        SessionAction::PowerOff => GLYPH_POWER_OFF,
    }
}

/// The panel and everything inside it, for one surface size.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub panel: Rect,
}

impl Layout {
    /// Centres a fixed-size panel. The size does not depend on the step, so the tiles and the
    /// confirmation buttons always occupy the same region of the screen.
    pub(crate) fn centered(width: i32, height: i32) -> Self {
        let tiles = SessionAction::ALL.len() as f32;
        let panel_width = TILE_SIZE * tiles + TILE_GAP * (tiles - 1.0) + PANEL_PADDING * 2.0;
        let panel_height = TILE_SIZE + PROMPT_HEIGHT + PANEL_PADDING * 2.0;
        Self {
            panel: Rect::new(
                ((width as f32 - panel_width) * 0.5).max(0.0),
                ((height as f32 - panel_height) * 0.5).max(0.0),
                panel_width,
                panel_height,
            ),
        }
    }

    /// One action tile's bounds.
    pub(crate) fn tile(self, index: usize) -> Rect {
        Rect::new(
            self.panel.x + PANEL_PADDING + index as f32 * (TILE_SIZE + TILE_GAP),
            self.panel.y + PANEL_PADDING,
            TILE_SIZE,
            TILE_SIZE,
        )
    }

    /// The tile the pointer sits over, if any.
    pub(crate) fn tile_at(self, x: f32, y: f32) -> Option<usize> {
        (0..SessionAction::ALL.len()).find(|index| self.tile(*index).contains(x, y))
    }

    /// A confirmation button's bounds. The two sit side by side under the prompt, centred.
    pub(crate) fn confirm_button(self, choice: ConfirmChoice) -> Rect {
        let pair_width = BUTTON_WIDTH * 2.0 + BUTTON_GAP;
        let left = self.panel.x + (self.panel.width - pair_width) * 0.5;
        let x = match choice {
            ConfirmChoice::Cancel => left,
            ConfirmChoice::Proceed => left + BUTTON_WIDTH + BUTTON_GAP,
        };
        Rect::new(
            x,
            self.panel.y + self.panel.height - PANEL_PADDING - BUTTON_HEIGHT,
            BUTTON_WIDTH,
            BUTTON_HEIGHT,
        )
    }

    pub(crate) fn confirm_button_at(self, x: f32, y: f32) -> Option<ConfirmChoice> {
        [ConfirmChoice::Cancel, ConfirmChoice::Proceed]
            .into_iter()
            .find(|choice| self.confirm_button(*choice).contains(x, y))
    }
}

/// Draws the menu for its current step.
pub(crate) fn compose(model: &PowerMenuModel, width: i32, height: i32) -> OverlayScene {
    let layout = Layout::centered(width, height);
    let mut scene = OverlayScene::default();
    scene.shapes.push(RoundedRect::new(
        layout.panel,
        CornerRadii::all(TILE_RADIUS),
        PANEL_FILL,
    ));

    match model.step {
        Step::Choosing => draw_choices(&mut scene, layout, model),
        Step::Confirming(action) => draw_confirmation(&mut scene, layout, model, action),
    }
    scene
}

fn draw_choices(scene: &mut OverlayScene, layout: Layout, model: &PowerMenuModel) {
    for (index, action) in SessionAction::ALL.iter().enumerate() {
        let bounds = layout.tile(index);
        // Pointer hover and keyboard selection light the same tile the same way: there is one
        // "the tile you are about to press", however you arrived at it.
        let focused =
            model.hovered == Some(index) || (model.hovered.is_none() && model.selected == index);
        scene.shapes.push(RoundedRect::new(
            bounds,
            CornerRadii::all(TILE_RADIUS),
            if focused { TILE_HOVER } else { TILE_FILL },
        ));
        if focused {
            scene.shapes.push(ring(bounds, TILE_RADIUS));
        }
        scene.text.push(centered(
            glyph(*action),
            bounds,
            bounds.y + TILE_SIZE * 0.46,
            GLYPH_SIZE,
            TEXT,
        ));
        scene.text.push(centered(
            action.label(),
            bounds,
            bounds.y + TILE_SIZE * 0.78,
            LABEL_SIZE,
            TEXT_MUTED,
        ));
    }

    scene.text.push(centered(
        "Select an action",
        layout.panel,
        layout.panel.y + layout.panel.height - PANEL_PADDING - BUTTON_HEIGHT * 0.5,
        DETAIL_SIZE,
        TEXT_MUTED,
    ));
}

fn draw_confirmation(
    scene: &mut OverlayScene,
    layout: Layout,
    model: &PowerMenuModel,
    action: SessionAction,
) {
    let prompt_y = layout.panel.y + PANEL_PADDING + TILE_SIZE * 0.5;
    scene.text.push(centered(
        &format!("{}?", action.label()),
        layout.panel,
        prompt_y,
        PROMPT_SIZE,
        TEXT,
    ));
    // Only the actions that end processes say so. Telling a user that locking the screen will
    // close their applications would be false, and a warning that is sometimes false is noise.
    if action.discards_work() {
        scene.text.push(centered(
            "Unsaved work will be lost.",
            layout.panel,
            prompt_y + PROMPT_SIZE * 1.6,
            DETAIL_SIZE,
            TEXT_MUTED,
        ));
    }

    for choice in [ConfirmChoice::Cancel, ConfirmChoice::Proceed] {
        let bounds = layout.confirm_button(choice);
        let focused = model
            .hovered_confirm
            .map_or(model.confirm_choice == choice, |hovered| hovered == choice);
        let (fill, ink) = match choice {
            ConfirmChoice::Cancel => (CANCEL_FILL, TEXT),
            ConfirmChoice::Proceed => (PROCEED_FILL, ON_ACCENT),
        };
        scene.shapes.push(RoundedRect::new(
            bounds,
            CornerRadii::all(BUTTON_RADIUS),
            fill,
        ));
        if focused {
            scene.shapes.push(ring(bounds, BUTTON_RADIUS));
        }
        scene.text.push(centered(
            match choice {
                ConfirmChoice::Cancel => "Cancel",
                ConfirmChoice::Proceed => action.label(),
            },
            bounds,
            bounds.y + BUTTON_HEIGHT * 0.5 + DETAIL_SIZE * 0.35,
            DETAIL_SIZE,
            ink,
        ));
    }
}

/// A focus ring drawn just inside a control's own bounds.
fn ring(bounds: Rect, radius: f32) -> RoundedRect {
    RoundedRect::new(
        Rect::new(
            bounds.x + FOCUS_RING_INSET,
            bounds.y + FOCUS_RING_INSET,
            (bounds.width - FOCUS_RING_INSET * 2.0).max(0.0),
            (bounds.height - FOCUS_RING_INSET * 2.0).max(0.0),
        ),
        CornerRadii::all((radius - FOCUS_RING_INSET).max(0.0)),
        FOCUS_RING.multiplied_alpha(0.35),
    )
}

fn centered(content: &str, within: Rect, baseline: f32, size: f32, color: Color) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (within.x, baseline),
        style: TextStyle::new(FontStack::UI, size, color),
        constraint: Some(TextConstraint {
            maximum_width: within.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::EndEllipsis,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_does_not_resize_between_steps() {
        let layout = Layout::centered(1920, 1080);
        let choosing = compose(&PowerMenuModel::default(), 1920, 1080);
        let mut confirming_model = PowerMenuModel::default();
        confirming_model.ask(SessionAction::PowerOff);
        let confirming = compose(&confirming_model, 1920, 1080);

        // A dialog that resized on confirmation would move the buttons out from under the pointer
        // at exactly the moment precision matters most.
        assert_eq!(choosing.shapes[0].bounds, layout.panel);
        assert_eq!(confirming.shapes[0].bounds, layout.panel);
    }

    #[test]
    fn every_tile_sits_inside_the_panel_and_none_overlap() {
        let layout = Layout::centered(1920, 1080);

        for index in 0..SessionAction::ALL.len() {
            let tile = layout.tile(index);
            assert!(tile.x >= layout.panel.x);
            assert!(tile.x + tile.width <= layout.panel.x + layout.panel.width);
            assert!(tile.y >= layout.panel.y);
            if index > 0 {
                let previous = layout.tile(index - 1);
                assert!(previous.x + previous.width < tile.x);
            }
        }
    }

    #[test]
    fn hit_testing_matches_the_drawn_tiles() {
        let layout = Layout::centered(1920, 1080);

        for index in 0..SessionAction::ALL.len() {
            let tile = layout.tile(index);
            assert_eq!(layout.tile_at(tile.x + 1.0, tile.y + 1.0), Some(index));
        }
        // The gap between tiles and the space outside the panel are both inert.
        let first = layout.tile(0);
        assert_eq!(
            layout.tile_at(first.x + first.width + TILE_GAP * 0.5, first.y + 1.0),
            None
        );
        assert_eq!(layout.tile_at(0.0, 0.0), None);
    }

    #[test]
    fn the_two_confirmation_buttons_never_overlap() {
        let layout = Layout::centered(1920, 1080);
        let cancel = layout.confirm_button(ConfirmChoice::Cancel);
        let proceed = layout.confirm_button(ConfirmChoice::Proceed);

        assert!(cancel.x + cancel.width < proceed.x);
        assert_eq!(
            layout.confirm_button_at(cancel.x + 1.0, cancel.y + 1.0),
            Some(ConfirmChoice::Cancel)
        );
        assert_eq!(
            layout.confirm_button_at(proceed.x + 1.0, proceed.y + 1.0),
            Some(ConfirmChoice::Proceed)
        );
        assert_eq!(layout.confirm_button_at(0.0, 0.0), None);
    }

    #[test]
    fn only_destructive_actions_warn_about_losing_work() {
        let text_of = |action| {
            let mut model = PowerMenuModel::default();
            model.ask(action);
            compose(&model, 1920, 1080)
                .text
                .iter()
                .map(|text| text.content.clone())
                .collect::<Vec<_>>()
        };

        let warning = "Unsaved work will be lost.";
        assert!(
            text_of(SessionAction::PowerOff)
                .iter()
                .any(|t| t == warning)
        );
        assert!(text_of(SessionAction::Reboot).iter().any(|t| t == warning));
        assert!(text_of(SessionAction::LogOut).iter().any(|t| t == warning));
        // Locking closes nothing. A warning that is sometimes false is noise.
        assert!(!text_of(SessionAction::Lock).iter().any(|t| t == warning));
        assert!(!text_of(SessionAction::Suspend).iter().any(|t| t == warning));
    }

    #[test]
    fn a_small_screen_still_places_the_panel_on_it() {
        let layout = Layout::centered(320, 200);

        assert!(layout.panel.x >= 0.0);
        assert!(layout.panel.y >= 0.0);
    }
}
