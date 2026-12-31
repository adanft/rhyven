//! The list of applications that could fill a role, opened over the panel from the role's own row.

use super::scene::{GLYPH_CHECK, Target, app_column};
use crate::platform::default_apps::{Choices, Role};
use crate::platform::gio::App;
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayScene, OverlayText,
};
use crate::shared::i18n::{Language, tr};
use crate::shared::ui::role::ChoiceColors;
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, FontWeight, Modal, Rect, RoundedRect, TextAlignment,
    TextConstraint, TextOverflow, TextStyle,
};
use crate::theme::{Palette, Theme};

pub(super) const ICON: f32 = 22.0;
const ITEM: f32 = 38.0;
const PADDING: f32 = 6.0;
/// Between the edge of an item and its icon.
const INSET: f32 = 10.0;
const GAP: f32 = 4.0;
const MOST: usize = 8;
const RADIUS: f32 = Theme::DEFAULT.metrics.radius.lg;
const ITEM_RADIUS: f32 = Theme::DEFAULT.metrics.radius.md;
const GLYPH_APP: &str = "\u{f08c6}";

#[derive(Debug, Clone)]
pub(super) struct AppList {
    pub(super) role: Role,
    pub(super) apps: Vec<App>,
    current: Option<String>,
    bounds: Rect,
    /// How many are in sight at once, and the first of them.
    shown: usize,
    first: usize,
}

impl AppList {
    /// Opens under a row, with its icons under the row's own, or over it where there is more room.
    /// It stays inside the panel, which is all the pointer reaches.
    pub(super) fn open(choices: &Choices, row: Rect, panel: Rect, first: usize) -> Self {
        let below = panel.y + panel.height - (row.y + row.height) - GAP * 2.0;
        let above = row.y - panel.y - GAP * 2.0;
        let height = |items: usize| items as f32 * ITEM + PADDING * 2.0;
        // One line that says so when there is nothing to choose.
        let wanted = choices.apps.len().clamp(1, MOST);
        let under = height(wanted) <= below || below >= above;
        let room = if under { below } else { above };
        let shown = wanted.min(((room - PADDING * 2.0) / ITEM).max(1.0) as usize);
        let x = app_column(row) - INSET - PADDING;
        let y = if under {
            row.y + row.height + GAP
        } else {
            row.y - GAP - height(shown)
        };
        Self {
            role: choices.role,
            apps: choices.apps.clone(),
            current: choices.current.as_ref().map(|app| app.id.clone()),
            bounds: Rect::new(x, y, row.x + row.width - x, height(shown)),
            shown,
            first: first.min(choices.apps.len().saturating_sub(shown)),
        }
    }

    pub(super) fn current(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        self.apps.iter().position(|app| app.id == *current)
    }

    fn in_sight(&self) -> std::ops::Range<usize> {
        self.first..self.apps.len().min(self.first + self.shown)
    }

    fn item(&self, line: usize) -> Rect {
        Rect::new(
            self.bounds.x + PADDING,
            self.bounds.y + PADDING + line as f32 * ITEM,
            self.bounds.width - PADDING * 2.0,
            ITEM,
        )
    }

    pub(super) fn at(&self, x: f32, y: f32) -> Option<usize> {
        self.in_sight()
            .find(|place| self.item(place - self.first).contains(x, y))
    }

    /// The first in sight after moving by some, or as far as there are more.
    pub(super) fn scrolled(&self, rows: i32) -> usize {
        self.first
            .saturating_add_signed(rows as isize)
            .min(self.apps.len().saturating_sub(self.shown))
    }

    /// The first in sight that leaves `place` in sight too, moving as little as that takes.
    pub(super) fn revealing(&self, place: usize) -> usize {
        self.first
            .clamp((place + 1).saturating_sub(self.shown), place)
    }

    pub(super) fn compose(
        &self,
        scene: &mut OverlayScene,
        highlighted: Option<Target>,
        palette: &Palette,
        lang: Language,
    ) {
        let mut sheet = RoundedRect::new(
            self.bounds,
            CornerRadii::all(RADIUS),
            Modal::dialog_color(palette),
        );
        sheet.border = Some(Border {
            width: 1.0,
            color: palette.border,
        });
        scene.overlays.push(sheet);
        if self.apps.is_empty() {
            let item = self.item(0);
            let label = Rect::new(item.x + INSET, item.y, item.width - INSET * 2.0, ITEM);
            let none = tr(lang, "No installed application opens this.");
            words(scene, none, label, palette.text_muted, FontWeight::Medium);
        }

        let choice = ChoiceColors::resolve(palette);
        for place in self.in_sight() {
            let app = &self.apps[place];
            let item = self.item(place - self.first);
            let active = self.current.as_ref() == Some(&app.id);
            let pointed = highlighted == Some(Target::App(place));
            if pointed {
                let radii = CornerRadii::all(ITEM_RADIUS);
                scene
                    .overlays
                    .push(RoundedRect::new(item, radii, choice.hover));
            }
            let (ink, mark, weight) = match (pointed, active) {
                (true, true) => (choice.ink, choice.ink, FontWeight::Semibold),
                (true, false) => (choice.ink, choice.ink, FontWeight::Medium),
                (false, true) => (palette.primary, palette.primary, FontWeight::Semibold),
                (false, false) => (palette.text, palette.text_muted, FontWeight::Medium),
            };
            let icon = Rect::new(item.x + INSET, item.y + (ITEM - ICON) * 0.5, ICON, ICON);
            let icon = draw_app_icon(scene, app, icon, mark, None);
            scene.overlay_icons.push(icon);

            let left = item.x + INSET + ICON + 10.0;
            let check = item.x + item.width - INSET - 18.0;
            let label = Rect::new(left, item.y, check - 8.0 - left, ITEM);
            words(scene, &app.name, label, ink, weight);
            if active {
                let bounds = Rect::new(check, item.y, 18.0, ITEM);
                let mut text = line(GLYPH_CHECK, bounds, mark, FontWeight::Regular);
                text.style = TextStyle::new(FontStack::SYMBOLS, 16.0, mark);
                scene.scissored_text.push((bounds, text));
            }
        }

        if self.apps.len() > self.shown {
            let track = self.bounds.height - PADDING * 2.0;
            let share = track / self.apps.len() as f32;
            let thumb = Rect::new(
                self.bounds.x + self.bounds.width - 5.0,
                self.bounds.y + PADDING + share * self.first as f32,
                3.0,
                share * self.shown as f32,
            );
            let radii = CornerRadii::all(1.5);
            scene
                .overlays
                .push(RoundedRect::new(thumb, radii, palette.border_strong));
        }
    }
}

fn words(scene: &mut OverlayScene, content: &str, bounds: Rect, ink: Color, weight: FontWeight) {
    scene
        .scissored_text
        .push((bounds, line(content, bounds, ink, weight)));
}

fn line(content: &str, bounds: Rect, ink: Color, weight: FontWeight) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (bounds.x, bounds.text_baseline(13.0)),
        style: TextStyle::new(FontStack::UI, 13.0, ink).with_weight(weight),
        constraint: Some(TextConstraint {
            maximum_width: bounds.width.max(0.0),
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

/// Asks for the icon the user's theme has for an application and hands it back to be put in its
/// layer, with a mark standing in until it arrives, and for good where there is none.
pub(super) fn draw_app_icon(
    scene: &mut OverlayScene,
    app: &App,
    bounds: Rect,
    ink: Color,
    clip: Option<Rect>,
) -> OverlayIcon {
    let bitmap = BitmapIconSlot {
        desktop_entry: app.id.clone(),
        icon_name: String::new(),
        generic_icon_name: String::new(),
        fallback_app_name: String::new(),
    };
    let request = BitmapIconRequest {
        bitmap: bitmap.clone(),
        width: bounds.width,
        height: bounds.height,
    };
    // One application often fills several roles.
    if !scene.icon_requests.contains(&request) {
        scene.icon_requests.push(request);
    }
    OverlayIcon {
        bitmap: Some(bitmap),
        pixels: None,
        bounds,
        clip,
        fallback: OverlayIconGlyph {
            content: GLYPH_APP.to_owned(),
            visual_bounds: bounds,
            style: TextStyle::new(FontStack::SYMBOLS, 15.0, ink),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: Rect = Rect::new(100.0, 100.0, 660.0, 580.0);

    fn list(count: usize, row_y: f32, first: usize) -> AppList {
        let app = |index: usize| App {
            id: format!("{index}.desktop"),
            name: index.to_string(),
        };
        let choices = Choices {
            role: Role::Images,
            current: Some(app(1)),
            apps: (0..count).map(app).collect(),
        };
        AppList::open(&choices, Rect::new(116.0, row_y, 628.0, 46.0), PANEL, first)
    }

    #[test]
    fn it_opens_where_there_is_room_and_never_leaves_the_panel() {
        let under = list(4, 220.0, 0);
        assert_eq!(under.bounds.y, 220.0 + 46.0 + GAP);
        let over = list(4, 620.0, 0);
        assert_eq!(over.bounds.y + over.bounds.height, 620.0 - GAP);
        for row in [208.0, 300.0, 400.0, 500.0, 624.0] {
            for count in [0, 1, 5, 40] {
                let bounds = list(count, row, 0).bounds;
                assert!(bounds.y >= PANEL.y, "{count} from {row}");
                assert!(bounds.y + bounds.height <= PANEL.y + PANEL.height);
            }
        }
    }

    #[test]
    fn a_long_one_shows_a_part_and_moves_no_further_than_it_goes() {
        let long = list(20, 208.0, 0);
        assert_eq!(long.in_sight(), 0..MOST);
        assert_eq!(long.scrolled(-3), 0);
        assert_eq!(long.scrolled(100), 20 - MOST);
        assert_eq!(long.revealing(MOST), 1);
        let end = list(20, 208.0, 99);
        assert_eq!(end.in_sight(), 12..20);
        assert_eq!(end.revealing(3), 3);
        let item = end.item(0);
        assert_eq!(end.at(item.x + 5.0, item.y + 5.0), Some(12));
        assert_eq!(end.current(), Some(1));
    }
}
