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
#[cfg(test)]
use crate::theme::ThemeId;
use crate::theme::{Palette, Theme};

/// One action tile. Square and bare: the glyph is the whole content, exactly as the reference
/// draws it — no label, because five marks this large need no captions.
///
/// Large for what it holds, deliberately. These are the four actions with no undo on them, and a
/// tile you have to aim at is a tile you do not hit by accident on the way somewhere else.
const TILE_SIZE: f32 = 136.0;
const TILE_GAP: f32 = 16.0;
/// Far softer than a panel's, and short of a capsule. At this size the panel step would barely
/// register, while a capsule would turn a square into a circle and lose the tile.
const TILE_RADIUS: f32 = Theme::DEFAULT.metrics.radius.xxxl;
/// The tile's border carries the whole state: it rests quiet and takes the action's own accent
/// when the tile is the one about to be pressed.
const TILE_BORDER: f32 = 6.0;
/// How far the confirmation prompt floats above its two tiles.
const PROMPT_GAP: f32 = 24.0;

/// Half the tile. Stated against the tile rather than as a size of its own, because that ratio is
/// the whole look: the glyph is the button, and a tile this large with a text-sized glyph in the
/// middle reads as an empty box somebody forgot to fill.
const GLYPH_SIZE: f32 = TILE_SIZE * 0.5;
const PROMPT_SIZE: f32 = 16.0;
const DETAIL_SIZE: f32 = 13.0;

/// How much of the screen the scrim keeps: enough to hush everything behind the tiles without
/// hiding where you are.
const SCRIM_ALPHA: f32 = 0.5;

/// Every colour this menu draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is now chosen at run time. Resolving
/// the whole set once per frame keeps each drawing function reading a named field, exactly as it
/// read a named constant before — the indirection moved, the vocabulary did not.
#[derive(Debug, Clone, Copy)]
struct Colors {
    /// The wash over everything behind the tiles.
    scrim: Color,
    /// A tile's body — the deepest tone, so the border and glyph carry all the color.
    tile: Color,
    /// The border and glyph at rest, before any tile is the chosen one.
    quiet: Color,
    text: Color,
    text_muted: Color,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            scrim: palette.background.multiplied_alpha(SCRIM_ALPHA),
            tile: palette.background,
            quiet: palette.surface,
            text: palette.text,
            text_muted: palette.text_muted,
        }
    }
}

/// The accent one action's tile takes when it is about to be pressed.
///
/// Each action keeps its own hue, exactly as the reference assigns them; the roles land in the
/// palette slots the imported themes put those hues in.
const fn action_accent(action: SessionAction, palette: &Palette) -> Color {
    match action {
        SessionAction::Lock => palette.warning,
        SessionAction::Suspend => palette.info,
        SessionAction::LogOut => palette.primary,
        SessionAction::Reboot => palette.secondary,
        SessionAction::PowerOff => palette.danger,
    }
}

const GLYPH_LOCK: &str = "\u{f456}";
const GLYPH_SUSPEND: &str = "\u{f4ee}";
const GLYPH_LOGOUT: &str = "\u{f426}";
const GLYPH_REBOOT: &str = "\u{ead2}";
const GLYPH_POWER_OFF: &str = "\u{f011}";
/// The confirmation pair: a check to proceed, a cross to stay.
const GLYPH_CONFIRM: &str = "\u{f05d}";
const GLYPH_CANCEL: &str = "\u{f52f}";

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
    /// Centres the bare tile row on the screen. There is no panel: the tiles sit directly on
    /// the scrim, and both steps keep the same centre so nothing jumps under the pointer.
    pub(crate) fn centered(width: i32, height: i32) -> Self {
        let tiles = SessionAction::ALL.len() as f32;
        let row_width = TILE_SIZE * tiles + TILE_GAP * (tiles - 1.0);
        Self {
            panel: Rect::new(
                ((width as f32 - row_width) * 0.5).max(0.0),
                ((height as f32 - TILE_SIZE) * 0.5).max(0.0),
                row_width,
                TILE_SIZE,
            ),
        }
    }

    /// One action tile's bounds.
    pub(crate) fn tile(self, index: usize) -> Rect {
        Rect::new(
            self.panel.x + index as f32 * (TILE_SIZE + TILE_GAP),
            self.panel.y,
            TILE_SIZE,
            TILE_SIZE,
        )
    }

    /// The tile the pointer sits over, if any.
    pub(crate) fn tile_at(self, x: f32, y: f32) -> Option<usize> {
        (0..SessionAction::ALL.len()).find(|index| self.tile(*index).contains(x, y))
    }

    /// A confirmation tile's bounds: the same full tiles, just two of them, centred where the
    /// row was.
    pub(crate) fn confirm_button(self, choice: ConfirmChoice) -> Rect {
        let pair_width = TILE_SIZE * 2.0 + TILE_GAP;
        let left = self.panel.x + (self.panel.width - pair_width) * 0.5;
        let x = match choice {
            ConfirmChoice::Cancel => left,
            ConfirmChoice::Proceed => left + TILE_SIZE + TILE_GAP,
        };
        Rect::new(x, self.panel.y, TILE_SIZE, TILE_SIZE)
    }

    pub(crate) fn confirm_button_at(self, x: f32, y: f32) -> Option<ConfirmChoice> {
        [ConfirmChoice::Cancel, ConfirmChoice::Proceed]
            .into_iter()
            .find(|choice| self.confirm_button(*choice).contains(x, y))
    }
}

/// Draws the menu for its current step.
pub(crate) fn compose(
    model: &PowerMenuModel,
    theme: &Theme,
    width: i32,
    height: i32,
) -> OverlayScene {
    let layout = Layout::centered(width, height);
    let colors = Colors::resolve(&theme.palette);
    let mut scene = OverlayScene::default();
    // The scrim IS the backdrop: it hushes the whole screen and takes the click that closes.
    scene.shapes.push(RoundedRect::new(
        Rect::new(0.0, 0.0, width as f32, height as f32),
        CornerRadii::all(0.0),
        colors.scrim,
    ));

    match model.step {
        Step::Choosing => draw_choices(&mut scene, layout, model, colors, &theme.palette),
        Step::Confirming(action) => {
            draw_confirmation(&mut scene, layout, model, action, colors, &theme.palette);
        }
    }
    scene
}

/// One bare tile: the deep body, the border that carries the state, the glyph in the same hue.
fn tile_shape(bounds: Rect, accent: Color, active: bool, colors: Colors) -> RoundedRect {
    let mut tile = RoundedRect::new(bounds, CornerRadii::all(TILE_RADIUS), colors.tile);
    tile.border = Some(crate::shared::ui::Border {
        width: TILE_BORDER,
        color: if active { accent } else { colors.quiet },
    });
    tile
}

fn draw_choices(
    scene: &mut OverlayScene,
    layout: Layout,
    model: &PowerMenuModel,
    colors: Colors,
    palette: &Palette,
) {
    for (index, action) in SessionAction::ALL.iter().enumerate() {
        let bounds = layout.tile(index);
        // Pointer hover and keyboard selection light the same tile the same way: there is one
        // "the tile you are about to press", however you arrived at it.
        let focused =
            model.hovered == Some(index) || (model.hovered.is_none() && model.selected == index);
        let accent = action_accent(*action, palette);
        scene
            .shapes
            .push(tile_shape(bounds, accent, focused, colors));
        scene.text.push(centered(
            glyph(*action),
            bounds,
            bounds.y + TILE_SIZE * 0.5 + GLYPH_SIZE * 0.35,
            GLYPH_SIZE,
            if focused { accent } else { colors.quiet },
        ));
    }
}

fn draw_confirmation(
    scene: &mut OverlayScene,
    layout: Layout,
    model: &PowerMenuModel,
    action: SessionAction,
    colors: Colors,
    palette: &Palette,
) {
    let prompt_y = layout.panel.y - PROMPT_GAP - PROMPT_SIZE;
    scene.text.push(centered(
        &format!("{}?", action.label()),
        layout.panel,
        prompt_y,
        PROMPT_SIZE,
        colors.text,
    ));
    // Only the actions that end processes say so. Telling a user that locking the screen will
    // close their applications would be false, and a warning that is sometimes false is noise.
    if action.discards_work() {
        scene.text.push(centered(
            "Unsaved work will be lost.",
            layout.panel,
            prompt_y + PROMPT_SIZE * 1.6,
            DETAIL_SIZE,
            colors.text_muted,
        ));
    }

    for choice in [ConfirmChoice::Cancel, ConfirmChoice::Proceed] {
        let bounds = layout.confirm_button(choice);
        let focused = model
            .hovered_confirm
            .map_or(model.confirm_choice == choice, |hovered| hovered == choice);
        // The same full tiles as the row they replaced: a cross to stay, a check to do it —
        // the check in danger colours for every action, because it is always "the one that
        // does it".
        let accent = match choice {
            ConfirmChoice::Cancel => palette.secondary,
            ConfirmChoice::Proceed => palette.danger,
        };
        scene
            .shapes
            .push(tile_shape(bounds, accent, focused, colors));
        scene.text.push(centered(
            match choice {
                ConfirmChoice::Cancel => GLYPH_CANCEL,
                ConfirmChoice::Proceed => GLYPH_CONFIRM,
            },
            bounds,
            bounds.y + TILE_SIZE * 0.5 + GLYPH_SIZE * 0.35,
            GLYPH_SIZE,
            if focused { accent } else { colors.quiet },
        ));
    }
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
        let choosing = compose(&PowerMenuModel::default(), &Theme::DEFAULT, 1920, 1080);
        let mut confirming_model = PowerMenuModel::default();
        confirming_model.ask(SessionAction::PowerOff);
        let confirming = compose(&confirming_model, &Theme::DEFAULT, 1920, 1080);

        // A dialog that resized on confirmation would move the buttons out from under the pointer
        // at exactly the moment precision matters most. Shape zero is the scrim, full-screen in
        // both steps; the tiles keep the row's own centre.
        assert_eq!(
            choosing.shapes[0].bounds,
            Rect::new(0.0, 0.0, 1920.0, 1080.0)
        );
        assert_eq!(choosing.shapes[0].bounds, confirming.shapes[0].bounds);
        assert_eq!(
            layout.confirm_button(ConfirmChoice::Cancel).y,
            layout.panel.y
        );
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
            compose(&model, &Theme::DEFAULT, 1920, 1080)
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
    fn catppuccin_lock_uses_the_reference_secondary_colors() {
        assert_eq!(
            action_accent(SessionAction::Lock, &Palette::CATPPUCCIN_MOCHA),
            Color::srgb8(0xfa, 0xb3, 0x87)
        );
        assert_eq!(
            action_accent(SessionAction::Lock, &Palette::CATPPUCCIN_LATTE),
            Color::srgb8(0xfe, 0x64, 0x0b)
        );
    }

    #[test]
    fn the_chosen_theme_reaches_the_drawn_colours() {
        let model = PowerMenuModel::default();
        let dark = compose(
            &model,
            &Theme {
                palette: ThemeId::CatppuccinMocha.palette(),
                ..Theme::DEFAULT
            },
            1920,
            1080,
        );
        let light = compose(
            &model,
            &Theme {
                palette: ThemeId::CatppuccinLatte.palette(),
                ..Theme::DEFAULT
            },
            1920,
            1080,
        );

        // The whole point of threading a theme: the same model draws differently under a
        // different palette, rather than every surface baking the default in at compile time.
        assert_ne!(dark.shapes[0].fill, light.shapes[0].fill);
        assert_ne!(dark.text[0].style.color, light.text[0].style.color);
        // Geometry is untouched — a theme changes appearance, never layout.
        assert_eq!(dark.shapes[0].bounds, light.shapes[0].bounds);
        assert_eq!(dark.shapes.len(), light.shapes.len());
        assert_eq!(dark.text.len(), light.text.len());
    }

    #[test]
    fn a_small_screen_still_places_the_panel_on_it() {
        let layout = Layout::centered(320, 200);

        assert!(layout.panel.x >= 0.0);
        assert!(layout.panel.y >= 0.0);
    }
}
