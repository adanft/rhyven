//! Pure geometry and drawing for a tray item's menu.

use crate::platform::dbusmenu::{EntryKind, MenuEntry};
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::{
    Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint, TextOverflow,
    TextStyle,
};
use crate::theme::{Palette, Theme};

const PANEL_WIDTH: f32 = 300.0;
const PANEL_PADDING: f32 = 12.0;
const PANEL_RADIUS: f32 = 14.0;
const HEADER_HEIGHT: f32 = 32.0;
const ROW_HEIGHT: f32 = 32.0;
const ROW_RADIUS: f32 = 8.0;
/// A separator is a rule with air around it rather than a row: it is the gap that groups entries,
/// and one the height of an entry would read as a blank entry somebody could try to press.
const SEPARATOR_HEIGHT: f32 = 9.0;
const SEPARATOR_THICKNESS: f32 = 1.0;
const LABEL_SIZE: f32 = 13.0;
const TITLE_SIZE: f32 = 14.0;
const LABEL_INSET: f32 = 10.0;
/// The marker on an entry that has its own menu under it, and on the row that leaves one.
const SUBMENU_MARKER: &str = "\u{203a}";
const BACK_MARKER: &str = "\u{2039}";
const MARKER_WIDTH: f32 = 20.0;
/// How far the menu sits from the icon that opened it, and from the edges of the display.
const ANCHOR_GAP: f32 = 6.0;
const SCREEN_MARGIN: f32 = 8.0;

#[derive(Debug, Clone, Copy)]
struct Colors {
    panel: Color,
    row_hover: Color,
    text: Color,
    text_muted: Color,
    separator: Color,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: palette.surface,
            row_hover: palette.surface_hover,
            text: palette.text,
            text_muted: palette.text_muted,
            separator: palette.surface_raised,
        }
    }
}

/// The panel's geometry for one surface size and one menu.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub panel: Rect,
}

impl Layout {
    /// Places the menu under the icon that opened it, or in the middle when there is none.
    ///
    /// The anchor is a hint, not a position: a tray icon near the right edge would put a menu
    /// half off the display, so the panel slides back on rather than being drawn where it was
    /// asked for. Nothing about the surface changes — it already covers the output — so this is
    /// only ever arithmetic.
    pub(crate) fn placed(
        width: i32,
        height: i32,
        entries: &[MenuEntry],
        anchor: Option<(i32, i32)>,
    ) -> Self {
        let content: f32 = entries.iter().map(row_height).sum();
        let panel_height = HEADER_HEIGHT + content + PANEL_PADDING * 2.0;
        let Some((anchor_x, anchor_y)) = anchor else {
            return Self {
                panel: Rect::new(
                    ((width as f32 - PANEL_WIDTH) * 0.5).max(0.0),
                    ((height as f32 - panel_height) * 0.5).max(0.0),
                    PANEL_WIDTH,
                    panel_height,
                ),
            };
        };
        // Centred under the icon, then pushed back inside the display. The margin is what keeps
        // it from sitting flush against an edge, which reads as clipped rather than as placed.
        let left = (anchor_x as f32 - PANEL_WIDTH * 0.5)
            .min(width as f32 - PANEL_WIDTH - SCREEN_MARGIN)
            .max(SCREEN_MARGIN);
        // Below the bar, and above it instead when there is no room underneath — a bar along the
        // bottom of a display is a configuration this shell supports.
        let below = anchor_y as f32 + ANCHOR_GAP;
        let top = if below + panel_height + SCREEN_MARGIN <= height as f32 {
            below
        } else {
            (anchor_y as f32 - ANCHOR_GAP - panel_height).max(SCREEN_MARGIN)
        };
        Self {
            panel: Rect::new(left.max(0.0), top.max(0.0), PANEL_WIDTH, panel_height),
        }
    }

    /// One entry's bounds, accounting for every separator above it being shorter than a row.
    pub(crate) fn row(self, entries: &[MenuEntry], index: usize) -> Rect {
        let mut y = self.panel.y + PANEL_PADDING + HEADER_HEIGHT;
        for above in entries.iter().take(index) {
            y += row_height(above);
        }
        Rect::new(
            self.panel.x + PANEL_PADDING,
            y,
            self.panel.width - PANEL_PADDING * 2.0,
            entries.get(index).map_or(ROW_HEIGHT, row_height),
        )
    }

    /// Which entry is under a point, or none where the menu is inert.
    ///
    /// A separator and a disabled entry both resolve to nothing. A separator has nothing to
    /// invoke, and an entry the application greyed out is one it has said it will refuse.
    pub(crate) fn entry_at(self, entries: &[MenuEntry], x: f32, y: f32) -> Option<usize> {
        entries.iter().enumerate().position(|(index, entry)| {
            entry.kind != EntryKind::Separator
                && entry.enabled
                && self.row(entries, index).contains(x, y)
        })
    }
}

fn row_height(entry: &MenuEntry) -> f32 {
    match entry.kind {
        EntryKind::Separator => SEPARATOR_HEIGHT,
        _ => ROW_HEIGHT,
    }
}

/// Draws the menu.
pub(crate) fn compose(
    title: &str,
    entries: &[MenuEntry],
    anchor: Option<(i32, i32)>,
    hovered: Option<usize>,
    theme: &Theme,
    width: i32,
    height: i32,
) -> OverlayScene {
    let layout = Layout::placed(width, height, entries, anchor);
    let colors = Colors::resolve(&theme.palette);
    let mut scene = OverlayScene::default();

    scene.shapes.push(RoundedRect::new(
        layout.panel,
        CornerRadii::all(PANEL_RADIUS),
        colors.panel,
    ));
    // The application's own name, so a menu of entries like "Settings" and "Quit" says whose.
    scene.text.push(text(
        title,
        Rect::new(
            layout.panel.x + PANEL_PADDING + LABEL_INSET,
            layout.panel.y + PANEL_PADDING,
            layout.panel.width - PANEL_PADDING * 2.0,
            HEADER_HEIGHT,
        ),
        layout.panel.y + PANEL_PADDING + TITLE_SIZE,
        TITLE_SIZE,
        colors.text,
        TextAlignment::Start,
    ));

    if entries.is_empty() {
        scene.text.push(text(
            "This item has no menu",
            layout.panel,
            layout.panel.y + layout.panel.height * 0.5,
            LABEL_SIZE,
            colors.text_muted,
            TextAlignment::Center,
        ));
        return scene;
    }

    for (index, entry) in entries.iter().enumerate() {
        let bounds = layout.row(entries, index);
        if entry.kind == EntryKind::Separator {
            scene.shapes.push(RoundedRect::new(
                Rect::new(
                    bounds.x + LABEL_INSET,
                    bounds.y + (SEPARATOR_HEIGHT - SEPARATOR_THICKNESS) * 0.5,
                    bounds.width - LABEL_INSET * 2.0,
                    SEPARATOR_THICKNESS,
                ),
                CornerRadii::all(0.0),
                colors.separator,
            ));
            continue;
        }
        if hovered == Some(index) {
            scene.shapes.push(RoundedRect::new(
                bounds,
                CornerRadii::all(ROW_RADIUS),
                colors.row_hover,
            ));
        }
        scene.text.push(text(
            &entry.label,
            Rect::new(
                // A back row's own marker takes the space its label would start in.
                if entry.kind == EntryKind::Back {
                    bounds.x + LABEL_INSET + MARKER_WIDTH
                } else {
                    bounds.x + LABEL_INSET
                },
                bounds.y,
                bounds.width - LABEL_INSET * 2.0 - MARKER_WIDTH,
                ROW_HEIGHT,
            ),
            bounds.y + ROW_HEIGHT * 0.5 + LABEL_SIZE * 0.35,
            LABEL_SIZE,
            // A disabled entry is drawn in muted ink rather than left out: it tells the user the
            // thing exists and is unavailable, which is more than an absence does.
            if entry.enabled {
                colors.text
            } else {
                colors.text_muted
            },
            TextAlignment::Start,
        ));
        if matches!(entry.kind, EntryKind::Submenu | EntryKind::Back) {
            scene.text.push(text(
                if entry.kind == EntryKind::Back {
                    BACK_MARKER
                } else {
                    SUBMENU_MARKER
                },
                Rect::new(
                    // The way out sits on the left, where the way in points from.
                    if entry.kind == EntryKind::Back {
                        bounds.x + LABEL_INSET
                    } else {
                        bounds.x + bounds.width - LABEL_INSET - MARKER_WIDTH
                    },
                    bounds.y,
                    MARKER_WIDTH,
                    ROW_HEIGHT,
                ),
                bounds.y + ROW_HEIGHT * 0.5 + LABEL_SIZE * 0.35,
                LABEL_SIZE,
                colors.text_muted,
                TextAlignment::Center,
            ));
        }
    }
    scene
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
            maximum_width: within.width.max(0.0),
            maximum_lines: 1,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i32, label: &str, kind: EntryKind, enabled: bool) -> MenuEntry {
        MenuEntry {
            id,
            label: label.into(),
            kind,
            enabled,
        }
    }

    fn menu() -> Vec<MenuEntry> {
        vec![
            entry(1, "Open", EntryKind::Command, true),
            entry(2, "", EntryKind::Separator, true),
            entry(3, "Settings", EntryKind::Submenu, true),
            entry(4, "Unavailable", EntryKind::Command, false),
        ]
    }

    #[test]
    fn entries_stack_without_overlapping() {
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None);

        for index in 1..entries.len() {
            let above = layout.row(&entries, index - 1);
            let row = layout.row(&entries, index);
            assert!(row.y >= above.y + above.height, "row {index} overlaps");
        }
        let last = layout.row(&entries, entries.len() - 1);
        assert!(last.y + last.height <= layout.panel.y + layout.panel.height);
    }

    #[test]
    fn a_separator_is_thinner_than_an_entry() {
        // One the height of an entry would read as a blank entry somebody could try to press.
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None);

        assert!(layout.row(&entries, 1).height < layout.row(&entries, 0).height);
    }

    #[test]
    fn a_separator_cannot_be_pressed() {
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None);
        let rule = layout.row(&entries, 1);

        assert_eq!(
            layout.entry_at(&entries, rule.x + 4.0, rule.y + rule.height * 0.5),
            None
        );
    }

    #[test]
    fn a_disabled_entry_cannot_be_pressed_but_is_still_placed() {
        // The application has said it will refuse it. Sending the press anyway would be asking
        // for a refusal, and leaving the entry out would hide that the thing exists.
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None);
        let row = layout.row(&entries, 3);

        assert!(row.height > 0.0);
        assert_eq!(
            layout.entry_at(&entries, row.x + 4.0, row.y + row.height * 0.5),
            None
        );
    }

    #[test]
    fn an_ordinary_entry_resolves_to_itself() {
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None);
        let row = layout.row(&entries, 0);

        assert_eq!(
            layout.entry_at(&entries, row.x + 4.0, row.y + row.height * 0.5),
            Some(0)
        );
    }

    #[test]
    fn a_press_outside_the_panel_resolves_to_nothing() {
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None);

        assert_eq!(layout.entry_at(&entries, 0.0, 0.0), None);
    }

    #[test]
    fn an_item_with_no_menu_says_so_rather_than_drawing_an_empty_box() {
        let scene = compose("Steam", &[], None, None, &Theme::DEFAULT, 1920, 1080);

        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content.contains("no menu"))
        );
    }

    #[test]
    fn the_menu_is_titled_with_the_application_it_belongs_to() {
        // A list of "Settings" and "Quit" says nothing about whose they are.
        let entries = menu();
        let scene = compose("Steam", &entries, None, None, &Theme::DEFAULT, 1920, 1080);

        assert!(scene.text.iter().any(|text| text.content == "Steam"));
    }

    #[test]
    fn a_disabled_entry_is_drawn_in_muted_ink() {
        let entries = menu();
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let scene = compose("Steam", &entries, None, None, &Theme::DEFAULT, 1920, 1080);

        let disabled = scene
            .text
            .iter()
            .find(|text| text.content == "Unavailable")
            .expect("a disabled entry is still drawn");
        assert_eq!(disabled.style.color, colors.text_muted);
    }

    #[test]
    fn an_entry_with_its_own_menu_says_so() {
        let entries = menu();
        let scene = compose("Steam", &entries, None, None, &Theme::DEFAULT, 1920, 1080);

        assert!(scene.text.iter().any(|text| text.content == SUBMENU_MARKER));
    }

    #[test]
    fn a_menu_opens_under_the_icon_that_opened_it() {
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((600, 40)));

        // Centred on the icon horizontally, and clear of the bar vertically.
        let centre = layout.panel.x + layout.panel.width * 0.5;
        assert!((centre - 600.0).abs() < 1.0, "centred at {centre}");
        assert!(layout.panel.y > 40.0);
    }

    #[test]
    fn a_menu_near_an_edge_slides_back_onto_the_display() {
        // A tray icon sits at the right end of the bar, which is exactly where a menu drawn
        // where it was asked for would fall off.
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((1910, 40)));

        assert!(layout.panel.x + layout.panel.width <= 1920.0);
        assert!(layout.panel.x >= 0.0);
    }

    #[test]
    fn a_menu_anchored_at_the_left_edge_stays_on_too() {
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((2, 40)));

        assert!(layout.panel.x >= 0.0);
    }

    #[test]
    fn a_bar_along_the_bottom_opens_its_menu_upward() {
        // Below the anchor there is no room. Drawing there would put the menu off the display,
        // and a bar at the bottom is a configuration this shell supports.
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((600, 1070)));

        assert!(layout.panel.y + layout.panel.height <= 1080.0);
        assert!(layout.panel.y < 1070.0);
    }

    #[test]
    fn a_menu_with_no_anchor_still_centres() {
        // Typed rather than pressed: there is no icon to sit under.
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, None);

        let centre = layout.panel.x + layout.panel.width * 0.5;
        assert!((centre - 960.0).abs() < 1.0, "centred at {centre}");
    }

    #[test]
    fn an_anchored_menu_still_resolves_its_own_entries() {
        // The rows are placed from the panel, so moving the panel must move them with it.
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, Some((600, 40)));
        let row = layout.row(&entries, 0);

        assert_eq!(
            layout.entry_at(&entries, row.x + 4.0, row.y + row.height * 0.5),
            Some(0)
        );
    }

    #[test]
    fn the_way_out_points_the_other_way_from_the_way_in() {
        // Both are rows that change the level. Drawing them the same way would leave the user
        // guessing which direction a press takes them.
        let entries = vec![
            entry(-1, "Back", EntryKind::Back, true),
            entry(3, "Settings", EntryKind::Submenu, true),
        ];

        let scene = compose("Steam", &entries, None, None, &Theme::DEFAULT, 1920, 1080);

        assert!(scene.text.iter().any(|text| text.content == BACK_MARKER));
        assert!(scene.text.iter().any(|text| text.content == SUBMENU_MARKER));
    }

    #[test]
    fn a_back_rows_label_starts_clear_of_its_own_marker() {
        // The marker sits where a label would otherwise begin, and the two overlapping would
        // draw an arrow through the word.
        let back = vec![entry(-1, "Back", EntryKind::Back, true)];
        let plain = vec![entry(1, "Back", EntryKind::Command, true)];

        let start = |entries: &[MenuEntry]| {
            compose("Steam", entries, None, None, &Theme::DEFAULT, 1920, 1080)
                .text
                .iter()
                .find(|text| text.content == "Back")
                .expect("the label is drawn")
                .baseline
                .0
        };

        assert!(start(&back) > start(&plain));
    }

    #[test]
    fn a_back_row_can_be_pressed_like_any_other() {
        // It is a row the shell adds, but nothing about hit-testing should know that.
        let entries = vec![entry(-1, "Back", EntryKind::Back, true)];
        let layout = Layout::placed(1920, 1080, &entries, None);
        let row = layout.row(&entries, 0);

        assert_eq!(
            layout.entry_at(&entries, row.x + 4.0, row.y + row.height * 0.5),
            Some(0)
        );
    }
}
