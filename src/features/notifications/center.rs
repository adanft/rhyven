//! Shared notification-center palette roles, intents, and scroll step.
//!
//! Card composition lives in [`super::card`]. The notification history view itself is hosted
//! inside the unified Control Center (`features::controlcenter::scene::notifications`).

use super::card::CardColors;
use super::model::NotificationId;
use crate::shared::ui::Color;
use crate::theme::Palette;

/// Colours used by the notification center header controls (do-not-disturb switch).
#[derive(Debug, Clone, Copy)]
pub(crate) struct CenterColors {
    /// The header's do-not-disturb circle while it is in force, and the ink on it.
    pub dnd_active: Color,
    pub dnd_active_ink: Color,
}

/// Both colour sets the notification center needs: its own chrome, and the cards it hosts.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CenterPalette {
    pub chrome: CenterColors,
    pub cards: CardColors,
}

impl CenterPalette {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            chrome: CenterColors::resolve(palette),
            // History entries sit on the center's own surface, a rung above the popups' floor.
            cards: CardColors::resolve_for(palette, true),
        }
    }
}

impl CenterColors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            dnd_active: palette.primary,
            dnd_active_ink: palette.on_accent,
        }
    }
}

/// One wheel notch or accumulated trackpad row moves like a compact Control Center detail row.
pub(crate) const SCROLL_STEP: f32 = 52.0;

/// What a pointer press on the notifications tab means. The runtime decides the effect.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CenterIntent {
    ToggleDoNotDisturb,
    ClearHistory,
    Dismiss(NotificationId),
    /// The key identifies the action, so the reducer can refuse one the sender replaced away.
    InvokeAction {
        id: NotificationId,
        key: String,
    },
    /// A press inside a body band that carries hyperlinks. Resolving a visible link or falling
    /// through to the default action needs shaped geometry, so the runtime finishes it.
    PressBody {
        index: usize,
        x: f32,
        y: f32,
        maximum_lines: u16,
    },
    /// Show the rest of this notification's body, or stop showing it.
    ToggleExpanded(NotificationId),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    #[test]
    fn center_palette_uses_surface_for_history_cards_and_primary_for_dnd() {
        let palette = &Theme::DEFAULT.palette;
        let resolved = CenterPalette::resolve(palette);
        assert_eq!(resolved.cards.card_background, palette.surface);
        assert_eq!(resolved.chrome.dnd_active, palette.primary);
        assert_eq!(resolved.chrome.dnd_active_ink, palette.on_accent);
    }
}
