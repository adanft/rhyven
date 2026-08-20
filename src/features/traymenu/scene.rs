//! Pure geometry and drawing for a tray item's menu.

use crate::platform::dbusmenu::{EntryKind, MenuEntry, ToggleKind, ToggleState};
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayScene, OverlayText,
};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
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
/// The box that carries an entry's own state, and the air between it and the label.
const TOGGLE_SIZE: f32 = 14.0;
const TOGGLE_BORDER: f32 = 1.0;
/// Square for a check, a full circle for a radio. The shape is the difference between "this is
/// on" and "this is the one that is on", so it is the thing that has to be legible at a glance.
const TOGGLE_RADIUS: f32 = 3.0;
const TOGGLE_GAP: f32 = 8.0;
/// What is drawn inside the box, and only when there is something to say. An empty box is an
/// entry that is off, which is exactly as much as it should claim.
const TOGGLE_ON: &str = "\u{2713}";
const TOGGLE_MIXED: &str = "\u{2013}";
const TOGGLE_MARK_SIZE: f32 = 11.0;
/// The leading column, wide enough for either thing that can sit in it — an entry's own icon or
/// its state box. One width for both, so a menu carrying a mix of them still has one column.
const LEADING_SLOT: f32 = 16.0;
/// Drawn when an entry names an icon that could not be found. A tile rather than nothing: the
/// entry asked for a mark, and a blank where one was promised reads as a menu still loading.
const ICON_FALLBACK: &str = "\u{f0eb}";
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
    /// The edge of a state box. Its own tone rather than the separator's: a rule between groups
    /// and the outline of a control are different weights of the same idea, and at fourteen
    /// pixels the fainter of the two disappears.
    toggle_outline: Color,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: palette.surface,
            row_hover: palette.surface_hover,
            text: palette.text,
            text_muted: palette.text_muted,
            separator: palette.surface_raised,
            toggle_outline: palette.border,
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

    // Reserved for the whole menu rather than per row, so every label starts at the same place.
    // A gutter that appeared only on the rows that use it would step the text in and out down
    // the list, and a menu where half the entries are switches would read as two menus.
    let gutter = if entries
        .iter()
        .any(|entry| entry.toggle.is_some() || entry.icon.is_some())
    {
        LEADING_SLOT + TOGGLE_GAP
    } else {
        0.0
    };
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
        let slot = Rect::new(
            bounds.x + LABEL_INSET,
            bounds.y + (ROW_HEIGHT - LEADING_SLOT) * 0.5,
            LEADING_SLOT,
            LEADING_SLOT,
        );
        if let Some(toggle) = entry.toggle {
            let box_bounds = Rect::new(
                slot.x + (LEADING_SLOT - TOGGLE_SIZE) * 0.5,
                bounds.y + (ROW_HEIGHT - TOGGLE_SIZE) * 0.5,
                TOGGLE_SIZE,
                TOGGLE_SIZE,
            );
            let mut outline = RoundedRect::new(
                box_bounds,
                CornerRadii::all(match toggle.kind {
                    ToggleKind::Check => TOGGLE_RADIUS,
                    ToggleKind::Radio => TOGGLE_SIZE * 0.5,
                }),
                Color::TRANSPARENT,
            );
            outline.border = Some(Border {
                width: TOGGLE_BORDER,
                color: if entry.enabled {
                    colors.toggle_outline
                } else {
                    colors.separator
                },
            });
            scene.shapes.push(outline);
            let mark = match toggle.state {
                ToggleState::On => Some(TOGGLE_ON),
                ToggleState::Mixed => Some(TOGGLE_MIXED),
                // An empty box, which is the whole of what "off" has to say.
                ToggleState::Off => None,
            };
            if let Some(mark) = mark {
                scene.text.push(text(
                    mark,
                    box_bounds,
                    box_bounds.y + TOGGLE_SIZE * 0.5 + TOGGLE_MARK_SIZE * 0.35,
                    TOGGLE_MARK_SIZE,
                    if entry.enabled {
                        colors.text
                    } else {
                        colors.text_muted
                    },
                    TextAlignment::Center,
                ));
            }
        } else if let Some(icon) = entry.icon.as_deref() {
            // Only where no box sits. An entry that is both a switch and carries a mark of its
            // own gets the switch: what a press is about to do outranks what it is about, and
            // two columns of ornament in three hundred pixels crowd out the label that says
            // which entry this is.
            let ink = if entry.enabled {
                colors.text
            } else {
                colors.text_muted
            };
            scene.icons.push(OverlayIcon {
                bitmap: Some(BitmapIconSlot {
                    // A menu entry belongs to no application of its own — the name it gives is
                    // the whole of what there is to look up.
                    desktop_entry: String::new(),
                    icon_name: icon.to_owned(),
                }),
                bounds: slot,
                fallback: OverlayIconGlyph {
                    content: ICON_FALLBACK.into(),
                    visual_bounds: slot,
                    style: TextStyle::new(FontStack::SYMBOLS, LEADING_SLOT, ink),
                },
            });
            let request = BitmapIconRequest {
                bitmap: BitmapIconSlot {
                    desktop_entry: String::new(),
                    icon_name: icon.to_owned(),
                },
                width: LEADING_SLOT,
                height: LEADING_SLOT,
            };
            if !scene.icon_requests.contains(&request) {
                scene.icon_requests.push(request);
            }
        }
        let label_x = if entry.kind == EntryKind::Back {
            // A back row's own marker takes the space its label would start in.
            bounds.x + LABEL_INSET + MARKER_WIDTH
        } else {
            bounds.x + LABEL_INSET + gutter
        };
        scene.text.push(text(
            &entry.label,
            Rect::new(
                label_x,
                bounds.y,
                bounds.x + bounds.width - LABEL_INSET - MARKER_WIDTH - label_x,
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
    use crate::platform::dbusmenu::Toggle;

    fn entry(id: i32, label: &str, kind: EntryKind, enabled: bool) -> MenuEntry {
        MenuEntry {
            id,
            label: label.into(),
            kind,
            enabled,
            toggle: None,
            icon: None,
        }
    }

    /// One menu composed on a fixed surface, which is all these tests vary anything against.
    fn scene_of(entries: &[MenuEntry]) -> OverlayScene {
        compose("Example", entries, None, None, &Theme::DEFAULT, 1920, 1080)
    }

    fn toggle_entry(id: i32, label: &str, kind: ToggleKind, state: ToggleState) -> MenuEntry {
        MenuEntry {
            toggle: Some(Toggle { kind, state }),
            ..entry(id, label, EntryKind::Command, true)
        }
    }

    #[test]
    fn a_switch_that_is_on_does_not_look_like_one_that_is_off() {
        // The whole point of the feature: before this, a checked entry and an unchecked one were
        // the same row with the same ink, and a menu of toggles said nothing about its own state.
        let on = scene_of(&[toggle_entry(1, "Mute", ToggleKind::Check, ToggleState::On)]);
        let off = scene_of(&[toggle_entry(1, "Mute", ToggleKind::Check, ToggleState::Off)]);

        assert!(on.text.iter().any(|text| text.content == TOGGLE_ON));
        assert!(!off.text.iter().any(|text| text.content == TOGGLE_ON));
        // Both still draw the box: an empty one is what "off" looks like, and no box at all
        // would read as an ordinary command.
        assert_eq!(box_count(&on), 1);
        assert_eq!(box_count(&off), 1);
    }

    #[test]
    fn a_radio_is_round_and_a_checkbox_is_not() {
        // Not decoration: a check says "this is on", a radio says "this is the one that is on".
        // Drawn the same, the menu would be wrong about what a press is going to do.
        let check = scene_of(&[toggle_entry(1, "Bold", ToggleKind::Check, ToggleState::On)]);
        let radio = scene_of(&[toggle_entry(
            1,
            "Medium",
            ToggleKind::Radio,
            ToggleState::On,
        )]);

        assert_eq!(toggle_radius(&check), TOGGLE_RADIUS);
        assert_eq!(toggle_radius(&radio), TOGGLE_SIZE * 0.5);
    }

    #[test]
    fn a_toggle_declared_without_a_state_says_neither() {
        // The specification's default is indeterminate, not off. Guessing off would draw a
        // definite answer to a question the application declined to answer.
        let mixed = scene_of(&[toggle_entry(
            1,
            "Partly",
            ToggleKind::Check,
            ToggleState::Mixed,
        )]);

        assert!(mixed.text.iter().any(|text| text.content == TOGGLE_MIXED));
        assert!(!mixed.text.iter().any(|text| text.content == TOGGLE_ON));
    }

    #[test]
    fn every_label_starts_in_the_same_place_once_one_entry_is_a_switch() {
        // A gutter that appeared only on the rows that use it would step the text in and out
        // down the list, and a menu half of whose entries are switches would read as two menus.
        let mixed_menu = [
            toggle_entry(1, "Mute", ToggleKind::Check, ToggleState::On),
            entry(2, "Open", EntryKind::Command, true),
        ];
        let scene = scene_of(&mixed_menu);
        let labels: Vec<f32> = scene
            .text
            .iter()
            .filter(|text| text.content == "Mute" || text.content == "Open")
            .map(|text| text.baseline.0)
            .collect();

        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0], labels[1]);
        // And it is inset past the box rather than sitting on top of it.
        assert!(labels[0] >= LABEL_INSET + TOGGLE_SIZE);
    }

    #[test]
    fn a_menu_with_no_switches_reserves_nothing() {
        // Most menus have none, and paying a gutter for a control nobody published would push
        // every label of every ordinary menu to the right for no reason.
        let plain = scene_of(&[entry(1, "Open", EntryKind::Command, true)]);
        let switched = scene_of(&[toggle_entry(1, "Open", ToggleKind::Check, ToggleState::Off)]);

        assert!(label_x(&plain, "Open") < label_x(&switched, "Open"));
    }

    /// How many state boxes a scene drew, told apart from panel and hover fills by their size.
    fn box_count(scene: &OverlayScene) -> usize {
        scene
            .shapes
            .iter()
            .filter(|shape| shape.bounds.width == TOGGLE_SIZE && shape.border.is_some())
            .count()
    }

    fn toggle_radius(scene: &OverlayScene) -> f32 {
        scene
            .shapes
            .iter()
            .find(|shape| shape.bounds.width == TOGGLE_SIZE && shape.border.is_some())
            .expect("the state box is drawn")
            .radii
            .top_left
    }

    fn icon_entry(id: i32, label: &str, icon: &str) -> MenuEntry {
        MenuEntry {
            icon: Some(icon.into()),
            ..entry(id, label, EntryKind::Command, true)
        }
    }

    #[test]
    fn an_entry_that_names_an_icon_asks_for_it_and_reserves_room_for_it() {
        let scene = scene_of(&[icon_entry(1, "Open Discord", "discord")]);

        assert_eq!(scene.icons.len(), 1);
        assert_eq!(
            scene.icons[0].bitmap.as_ref().map(|slot| &slot.icon_name),
            Some(&"discord".to_owned())
        );
        // Asked for at the size it is drawn at, so the decode is not thrown away and redone.
        assert_eq!(scene.icon_requests.len(), 1);
        assert_eq!(scene.icon_requests[0].width, LEADING_SLOT);
        assert_eq!(scene.icons[0].bounds.width, LEADING_SLOT);
    }

    #[test]
    fn the_same_icon_named_twice_is_decoded_once() {
        let scene = scene_of(&[
            icon_entry(1, "Open", "discord"),
            icon_entry(2, "Open again", "discord"),
        ]);

        assert_eq!(scene.icons.len(), 2);
        assert_eq!(scene.icon_requests.len(), 1);
    }

    #[test]
    fn a_switch_keeps_the_column_when_the_entry_also_names_an_icon() {
        // What a press is about to do outranks what it is about, and two columns of ornament in
        // three hundred pixels crowd out the label that says which entry this is.
        let both = MenuEntry {
            icon: Some("discord".into()),
            ..toggle_entry(1, "Mute", ToggleKind::Check, ToggleState::On)
        };
        let scene = scene_of(&[both]);

        assert!(scene.icons.is_empty());
        assert_eq!(box_count(&scene), 1);
    }

    #[test]
    fn an_icon_alone_reserves_the_same_column_a_switch_would() {
        // Otherwise a menu of icons and a menu of switches would indent their labels
        // differently, and one carrying both would indent them twice.
        let with_icon = scene_of(&[icon_entry(1, "Open", "discord")]);
        let with_switch = scene_of(&[toggle_entry(1, "Open", ToggleKind::Check, ToggleState::Off)]);

        assert_eq!(label_x(&with_icon, "Open"), label_x(&with_switch, "Open"));
    }

    fn label_x(scene: &OverlayScene, content: &str) -> f32 {
        scene
            .text
            .iter()
            .find(|text| text.content == content)
            .expect("the label is drawn")
            .baseline
            .0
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
