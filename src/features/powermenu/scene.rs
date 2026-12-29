//! Pure geometry and drawing for the power menu.
//!
//! Both steps share one panel size. A confirmation that resized the dialog would move the buttons
//! out from under the pointer at exactly the moment precision matters most.

use super::model::{ConfirmChoice, PowerMenuModel, SessionAction, Step};
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::role;
use crate::shared::ui::{
    Color, CornerRadii, FontStack, Modal, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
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
/// The border identifies the keyboard target, even when the pointer is elsewhere.
const TILE_BORDER: f32 = 6.0;
/// Half the tile. Stated against the tile rather than as a size of its own, because that ratio is
/// the whole look: the glyph is the button, and a tile this large with a text-sized glyph in the
/// middle reads as an empty box somebody forgot to fill.
const GLYPH_RATIO: f32 = 0.5;
const OUTPUT_MARGIN: f32 = 8.0;

/// Every colour this menu draws, resolved from one palette.
///
/// A struct rather than module constants because the palette is now chosen at run time. Resolving
/// the whole set once per frame keeps each drawing function reading a named field, exactly as it
/// read a named constant before — the indirection moved, the vocabulary did not.
#[derive(Debug, Clone, Copy)]
struct Colors {
    /// A tile's body — the deepest tone, so the border and glyph carry all the color.
    tile: Color,
    /// The border and glyph at rest, before any tile is the chosen one.
    quiet: Color,
    hover: Color,
    hover_ink: Color,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            tile: role::panel_plate(palette),
            quiet: palette.surface,
            hover: role::under_pointer(palette),
            hover_ink: role::on_accent_fill(palette),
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
    columns: usize,
    tile_size: f32,
    gap: f32,
}

impl Layout {
    /// Centers the bare tile row on the screen. There is no panel: the tiles sit directly on
    /// the scrim, and both steps keep the same center so nothing jumps under the pointer.
    pub(crate) fn centered(width: i32, height: i32) -> Self {
        let output_width = width.max(0) as f32;
        let output_height = height.max(0) as f32;
        let available_width = (output_width - OUTPUT_MARGIN * 2.0).max(0.0);
        let available_height = (output_height - OUTPUT_MARGIN * 2.0).max(0.0);
        let gap = TILE_GAP.min((available_width.min(available_height) * 0.05).max(2.0));
        let mut columns = 1;
        let mut tile_size = 0.0_f32;
        for candidate in (1..=SessionAction::ALL.len()).rev() {
            let rows = SessionAction::ALL.len().div_ceil(candidate);
            let horizontal =
                (available_width - gap * candidate.saturating_sub(1) as f32) / candidate as f32;
            let vertical = (available_height - gap * rows.saturating_sub(1) as f32) / rows as f32;
            let confirmation = (available_width - gap) * 0.5;
            let size = TILE_SIZE
                .min(horizontal.max(0.0))
                .min(vertical.max(0.0))
                .min(confirmation.max(0.0));
            if size > tile_size {
                columns = candidate;
                tile_size = size;
            }
        }
        let rows = SessionAction::ALL.len().div_ceil(columns);
        let panel_width = tile_size * columns as f32 + gap * columns.saturating_sub(1) as f32;
        let panel_height = tile_size * rows as f32 + gap * rows.saturating_sub(1) as f32;
        Self {
            panel: Rect::centered(output_width, output_height, panel_width, panel_height),
            columns,
            tile_size,
            gap,
        }
    }

    /// One action tile's bounds.
    pub(crate) fn tile(self, index: usize) -> Rect {
        let column = index % self.columns;
        let row = index / self.columns;
        Rect::new(
            self.panel.x + column as f32 * (self.tile_size + self.gap),
            self.panel.y + row as f32 * (self.tile_size + self.gap),
            self.tile_size,
            self.tile_size,
        )
    }

    /// The distance between vertically adjacent actions, or one when all actions share a row.
    pub(crate) fn vertical_step(self) -> usize {
        if self.columns == SessionAction::ALL.len() {
            1
        } else {
            self.columns
        }
    }

    /// The tile the pointer sits over, if any.
    pub(crate) fn tile_at(self, x: f32, y: f32) -> Option<usize> {
        (0..SessionAction::ALL.len()).find(|index| self.tile(*index).contains(x, y))
    }

    /// A confirmation tile's bounds: the same full tiles, just two of them, centered where the
    /// row was.
    pub(crate) fn confirm_button(self, choice: ConfirmChoice) -> Rect {
        let pair_width = self.tile_size * 2.0 + self.gap;
        let left = self.panel.x + (self.panel.width - pair_width) * 0.5;
        let x = match choice {
            ConfirmChoice::Cancel => left,
            ConfirmChoice::Proceed => left + self.tile_size + self.gap,
        };
        Rect::new(
            x,
            self.panel.y + (self.panel.height - self.tile_size) * 0.5,
            self.tile_size,
            self.tile_size,
        )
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
    // The scrim IS the backdrop: it hushes the whole screen and takes the click that closes. Drawn
    // in the shell's one scrim role, so this menu dims to the same depth as every other surface
    // that covers the screen.
    scene.shapes.push(Modal::backdrop(
        Rect::new(0.0, 0.0, width as f32, height as f32),
        &theme.palette,
    ));

    match model.step {
        Step::Choosing => draw_choices(&mut scene, layout, model, colors, &theme.palette),
        Step::Confirming(_) => {
            draw_confirmation(&mut scene, layout, model, colors, &theme.palette);
        }
    }
    scene
}

/// Enter acts on the keyboard selection, not the hover. Keep its border
/// visible while filling the pointer target, including the dangerous choice.
fn draw_tile(
    scene: &mut OverlayScene,
    bounds: Rect,
    glyph: &str,
    accent: Color,
    selected: bool,
    hover_fill: Option<Color>,
    colors: Colors,
) {
    let scale = (bounds.width / TILE_SIZE).clamp(0.0, 1.0);
    let (fill, ink) = if let Some(fill) = hover_fill {
        (fill, colors.hover_ink)
    } else {
        (colors.tile, if selected { accent } else { colors.quiet })
    };
    let mut tile = RoundedRect::new(bounds, CornerRadii::all(TILE_RADIUS * scale), fill);
    tile.border = Some(crate::shared::ui::Border {
        width: TILE_BORDER * scale,
        color: if selected { ink } else { colors.quiet },
    });
    scene.shapes.push(tile);
    let size = bounds.width * GLYPH_RATIO;
    scene.text.push(centered(
        glyph,
        bounds,
        bounds.y + bounds.height * 0.5 + size * 0.35,
        size,
        ink,
    ));
}

fn draw_choices(
    scene: &mut OverlayScene,
    layout: Layout,
    model: &PowerMenuModel,
    colors: Colors,
    palette: &Palette,
) {
    for (index, action) in SessionAction::ALL.iter().enumerate() {
        draw_tile(
            scene,
            layout.tile(index),
            glyph(*action),
            action_accent(*action, palette),
            model.selected == index,
            (model.hovered == Some(index)).then_some(match action {
                SessionAction::PowerOff => palette.danger,
                _ => colors.hover,
            }),
            colors,
        );
    }
}

fn draw_confirmation(
    scene: &mut OverlayScene,
    layout: Layout,
    model: &PowerMenuModel,
    colors: Colors,
    palette: &Palette,
) {
    for choice in [ConfirmChoice::Cancel, ConfirmChoice::Proceed] {
        let bounds = layout.confirm_button(choice);
        // The same full tiles as the row they replaced: a cross to stay, a check to do it —
        // the check in danger colours for every action, because it is always "the one that
        // does it".
        let accent = match choice {
            ConfirmChoice::Cancel => colors.hover,
            ConfirmChoice::Proceed => palette.danger,
        };
        draw_tile(
            scene,
            bounds,
            match choice {
                ConfirmChoice::Cancel => GLYPH_CANCEL,
                ConfirmChoice::Proceed => GLYPH_CONFIRM,
            },
            accent,
            model.confirm_choice == choice,
            (model.hovered_confirm == Some(choice)).then_some(accent),
            colors,
        );
    }
}

/// One glyph centered in its tile. The symbols stack, because everything this menu says, it says
/// in icons — a mark drawn through the UI face falls back to whatever font claims the codepoint.
fn centered(content: &str, within: Rect, baseline: f32, size: f32, color: Color) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (within.x, baseline),
        style: TextStyle::new(FontStack::SYMBOLS, size, color),
        constraint: Some(TextConstraint {
            maximum_width: within.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hovering_proceed_keeps_the_keyboard_on_cancel_and_shows_danger() {
        let mut model = PowerMenuModel::default();
        model.ask(SessionAction::PowerOff);
        let rest = compose(&model, &Theme::DEFAULT, 1920, 1080);
        model.hovered_confirm = Some(ConfirmChoice::Proceed);
        for entry in crate::theme::Catalogue::built_in().themes() {
            let theme = Theme {
                palette: entry.palette(),
                ..Theme::DEFAULT
            };
            let scene = compose(&model, &theme, 1920, 1080);
            assert_eq!(
                scene.shapes[1].border.unwrap().color,
                theme.palette.secondary
            );
            assert_eq!(scene.shapes[2].fill, theme.palette.danger);
            assert!(crate::theme::contrast(scene.shapes[2].fill, scene.text[1].style.color) >= 3.0);
        }
        let lit = compose(&model, &Theme::DEFAULT, 1920, 1080);
        assert_eq!(lit.shapes[1], rest.shapes[1]);
        assert_eq!(lit.shapes[2].border, rest.shapes[2].border);
    }

    #[test]
    fn the_panel_does_not_resize_between_steps() {
        let layout = Layout::centered(1920, 1080);
        let choosing = compose(&PowerMenuModel::default(), &Theme::DEFAULT, 1920, 1080);
        let mut confirming_model = PowerMenuModel::default();
        confirming_model.ask(SessionAction::PowerOff);
        let confirming = compose(&confirming_model, &Theme::DEFAULT, 1920, 1080);

        // A dialog that resized on confirmation would move the buttons out from under the pointer
        // at exactly the moment precision matters most. Shape zero is the scrim, full-screen in
        // both steps; the tiles keep the row's own center.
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
    fn the_menu_speaks_only_in_icons() {
        // No captions, no prompt, no warning line: every mark in both steps is one symbol
        // glyph on a tile, and a word appearing anywhere is a regression.
        let mut model = PowerMenuModel::default();
        for step in 0..2 {
            let scene = compose(&model, &Theme::DEFAULT, 1920, 1080);
            for text in &scene.text {
                assert_eq!(
                    text.content.chars().count(),
                    1,
                    "step {step}: {}",
                    text.content
                );
                assert_eq!(text.style.font_stack, FontStack::SYMBOLS);
            }
            model.ask(SessionAction::PowerOff);
        }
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
    fn the_menu_dims_the_screen_in_the_shells_one_scrim_role() {
        // The menu had a wash of its own — the floor at an alpha only it knew — which made the
        // shell dim to two different depths for the same job depending on which surface was up.
        const SURFACE: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);

        for theme in crate::theme::Catalogue::built_in().themes() {
            let palette = theme.palette();
            let scene = compose(
                &PowerMenuModel::default(),
                &Theme {
                    palette,
                    ..Theme::DEFAULT
                },
                1920,
                1080,
            );

            assert_eq!(scene.shapes[0], Modal::backdrop(SURFACE, &palette));
            assert_eq!(scene.shapes[0].fill, palette.scrim, "{}", theme.key());
        }
    }

    #[test]
    fn a_small_screen_still_places_the_panel_on_it() {
        let layout = Layout::centered(320, 200);

        assert!(layout.panel.x >= 0.0);
        assert!(layout.panel.y >= 0.0);
        for index in 0..SessionAction::ALL.len() {
            let tile = layout.tile(index);
            assert!(tile.x + tile.width <= 320.0);
            assert!(tile.y + tile.height <= 200.0);
        }
        for choice in [ConfirmChoice::Cancel, ConfirmChoice::Proceed] {
            let button = layout.confirm_button(choice);
            assert!(button.x >= 0.0 && button.x + button.width <= 320.0);
            assert!(button.y >= 0.0 && button.y + button.height <= 200.0);
        }
    }

    #[test]
    fn powermenu_glyphs_require_nerd_font_private_use_area() {
        let glyphs = [
            GLYPH_LOCK,
            GLYPH_SUSPEND,
            GLYPH_LOGOUT,
            GLYPH_REBOOT,
            GLYPH_POWER_OFF,
            GLYPH_CONFIRM,
            GLYPH_CANCEL,
        ];
        assert_eq!(
            glyphs,
            [
                "\u{f456}", "\u{f4ee}", "\u{f426}", "\u{ead2}", "\u{f011}", "\u{f05d}", "\u{f52f}",
            ]
        );
        for glyph in glyphs {
            let value = glyph.chars().next().expect("one glyph") as u32;
            assert!((0xe000..=0xf8ff).contains(&value));
        }
        assert_eq!(
            FontStack::SYMBOLS.families().first(),
            Some(&"Symbols Nerd Font")
        );
    }
}
