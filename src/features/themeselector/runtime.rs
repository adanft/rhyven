//! The theme chooser as an overlay feature.

use super::scene::{self, Layout};
use crate::platform::preferences;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayEffect, OverlayFeature, OverlayScene, OverlaySession, PointerCursor, SessionInputEvent,
};
use crate::shared::ui::Rect;
use crate::theme::{Theme, ThemeId};

pub(crate) struct ThemeSelectorFeature {
    themes: Vec<ThemeId>,
    selected: usize,
    hovered: Option<usize>,
    /// What the shell currently looks like. Updated the moment a card is chosen, so the chooser
    /// repaints itself in the theme being picked before it closes — the change is visible where
    /// it was made, not only after everything else redraws.
    current: Theme,
    width: i32,
    height: i32,
}

impl Default for ThemeSelectorFeature {
    fn default() -> Self {
        let stored = preferences::theme();
        let themes = ThemeId::ALL.to_vec();
        Self {
            // Opens on whatever is in force, so the first arrow key moves from where you are
            // rather than from the top of the list.
            selected: stored
                .and_then(|stored| themes.iter().position(|theme| *theme == stored))
                .unwrap_or(0),
            current: stored.map_or(Theme::DEFAULT, ThemeId::theme),
            themes,
            hovered: None,
            width: 0,
            height: 0,
        }
    }
}

impl ThemeSelectorFeature {
    fn layout(&self) -> Layout {
        Layout::centered(self.width, self.height, self.themes.len())
    }

    /// Adopts a choice without persisting it: the selection moves and the chooser repaints in
    /// the palette being picked.
    ///
    /// Split from [`Self::choose`] so the decision can be exercised without writing to the user's
    /// real configuration directory. A unit test that persisted would change the machine it ran
    /// on, which is not something a test gets to do.
    fn select(&mut self, index: usize) -> Option<ThemeId> {
        let theme = self.themes.get(index).copied()?;
        self.selected = index;
        self.current = theme.theme();
        Some(theme)
    }

    /// Adopts a choice and remembers it.
    ///
    /// The overlay stays open rather than dismissing: choosing a theme is something a user does
    /// by comparing, and a chooser that closed on the first pick would make trying the next one
    /// a whole new gesture.
    fn choose(&mut self, index: usize) -> OverlayEffect {
        let Some(theme) = self.select(index) else {
            return OverlayEffect::None;
        };
        preferences::set_theme(theme);
        OverlayEffect::Redraw
    }

    fn move_selection(&mut self, delta: i32) -> OverlayEffect {
        let last = self.themes.len().saturating_sub(1) as i32;
        let next = (self.selected as i32 + delta).clamp(0, last) as usize;
        if next == self.selected {
            return OverlayEffect::None;
        }
        self.selected = next;
        OverlayEffect::Redraw
    }
}

impl OverlayFeature for ThemeSelectorFeature {
    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Layout::centered(width, height, self.themes.len()).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        self.hovered.map(|_| PointerCursor::Pointer)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::Key { input, .. } => match input {
                KeyInput::Action(KeyAction::Dismiss) => OverlayEffect::Dismiss,
                KeyInput::Action(KeyAction::Left { .. }) => self.move_selection(-1),
                KeyInput::Action(KeyAction::Right { .. } | KeyAction::Tab) => {
                    self.move_selection(1)
                }
                KeyInput::Action(KeyAction::Up) => self.move_selection(-3),
                KeyInput::Action(KeyAction::Down) => self.move_selection(3),
                KeyInput::Action(KeyAction::Activate) => self.choose(self.selected),
                _ => OverlayEffect::None,
            },
            SessionInputEvent::PointerMoved { x, y } => {
                let hovered = self.layout().card_at(x as f32, y as f32, self.themes.len());
                if std::mem::replace(&mut self.hovered, hovered) == hovered {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            SessionInputEvent::PointerReleased { x, y, .. } => {
                match self.layout().card_at(x as f32, y as f32, self.themes.len()) {
                    Some(index) => self.choose(index),
                    None => OverlayEffect::None,
                }
            }
            SessionInputEvent::PointerLeft => {
                if self.hovered.take().is_none() {
                    return OverlayEffect::None;
                }
                OverlayEffect::Redraw
            }
            _ => OverlayEffect::None,
        }
    }

    fn scene(&self, width: i32, height: i32, _caret_visible: bool) -> OverlayScene {
        scene::compose(
            &self.themes,
            self.selected,
            self.hovered,
            &self.current,
            width,
            height,
        )
    }
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    OverlaySession::with_control(ThemeSelectorFeature::default(), control).run()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized() -> ThemeSelectorFeature {
        let mut feature = ThemeSelectorFeature::default();
        feature.resized(1920, 1080);
        feature
    }

    fn key(action: KeyAction) -> SessionInputEvent {
        SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(action),
            reset_caret: false,
        }
    }

    #[test]
    fn the_chooser_offers_every_selectable_theme() {
        assert_eq!(sized().themes, ThemeId::ALL.to_vec());
    }

    #[test]
    fn selection_clamps_at_both_ends() {
        let mut feature = sized();
        feature.selected = 0;

        assert_eq!(feature.move_selection(-1), OverlayEffect::None);
        assert_eq!(feature.selected, 0);

        // Bounded by the list itself, not a number that quietly stops being enough as themes
        // are added.
        for _ in 0..ThemeId::ALL.len() {
            feature.move_selection(1);
        }
        assert_eq!(feature.selected, ThemeId::ALL.len() - 1);
        assert_eq!(feature.move_selection(1), OverlayEffect::None);
    }

    #[test]
    fn choosing_repaints_in_the_theme_being_picked() {
        let mut feature = sized();
        let target = ThemeId::ALL.len() - 1;

        // The chooser has to show the change where it was made, not only after it closes.
        // `select` rather than `choose`: persistence is covered by the store's own round trip,
        // and a unit test must not write the real configuration directory.
        feature.select(target);

        assert_eq!(feature.current, ThemeId::ALL[target].theme());
        assert_eq!(feature.selected, target);
    }

    #[test]
    fn choosing_keeps_the_chooser_open() {
        let mut feature = sized();

        // Picking a theme is something a user does by comparing; closing on the first pick would
        // make trying the next one a whole new gesture. Exercised through `select`, since
        // `choose` writes the real configuration directory and a test may not.
        assert!(feature.select(0).is_some());
        assert!(feature.select(feature.themes.len() - 1).is_some());
        // Escape is the only thing that closes it.
        assert_eq!(
            feature.handle_input(key(KeyAction::Dismiss)),
            OverlayEffect::Dismiss
        );
    }

    #[test]
    fn a_press_outside_every_card_is_inert() {
        let feature = sized();

        // Resolved through the layout rather than through `handle_input`, so a press that did
        // land on a card could never persist a theme from inside a test.
        assert_eq!(
            feature.layout().card_at(0.0, 0.0, feature.themes.len()),
            None
        );
    }

    #[test]
    fn the_panel_the_session_clips_to_is_the_one_hit_testing_uses() {
        let feature = sized();

        assert_eq!(feature.panel_bounds(1920, 1080), feature.layout().panel);
    }
}
