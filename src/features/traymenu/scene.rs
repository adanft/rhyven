//! Pure geometry and drawing for a tray item's menu.

use crate::platform::dbusmenu::{EntryKind, MenuEntry, ToggleKind, ToggleState};
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayScene, OverlayText,
};
use crate::shared::ui::role;
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, FontWeight, Rect, RoundedRect, TextAlignment,
    TextConstraint, TextOverflow, TextStyle,
};
use crate::theme::{Palette, Theme};

const PANEL_WIDTH: f32 = 260.0;
const PANEL_PADDING: f32 = 8.0;
const PANEL_RADIUS: f32 = 12.0;
const PANEL_BORDER: f32 = 1.0;
/// No menu is drawn shorter than this, so an empty one still reads as a panel rather than a sliver.
const PANEL_MIN_HEIGHT: f32 = 32.0;
const ROW_HEIGHT: f32 = 28.0;
const ROW_RADIUS: f32 = 8.0;
/// The air between rows: enough to keep hover fills from touching, not enough to read as a gap.
const ROW_GAP: f32 = 2.0;
/// A separator is a rule with air around it rather than a row: it is the gap that groups entries,
/// and one the height of an entry would read as a blank entry somebody could try to press.
const SEPARATOR_HEIGHT: f32 = 5.0;
const SEPARATOR_THICKNESS: f32 = 1.0;
const LABEL_SIZE: f32 = 16.0;
const LABEL_INSET: f32 = 8.0;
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
const TOGGLE_MARK_SIZE: f32 = 12.0;
/// The leading column, wide enough for either thing that can sit in it — an entry's own icon or
/// its state box. One width for both, so a menu carrying a mix of them still has one column.
const LEADING_SLOT: f32 = 16.0;
/// Drawn when an entry names an icon that could not be found. A tile rather than nothing: the
/// entry asked for a mark, and a blank where one was promised reads as a menu still loading.
const ICON_FALLBACK: &str = "\u{f0eb}";
/// How far the menu sits from the bar that opened it.
///
/// The same hairline the control center and the notification center keep, from the same owner.
/// It was six here and its own — the distance to the pressed icon's own edge, which is what this
/// was anchored to before the bar started saying where it ends. Anchored to the bar and still
/// keeping six, the menu opened three pixels below the two panels that open from the same bar.
use crate::shared::ui::seam::UNDER_THE_BAR as ANCHOR_GAP;
const SCREEN_MARGIN: f32 = 8.0;

#[derive(Debug, Clone, Copy)]
struct Colors {
    panel: Color,
    /// The panel's own edge. On the deepest surface the shell has, a fill alone melts into
    /// whatever sits behind the menu; the hairline is what says where the menu ends.
    panel_border: Color,
    row_hover: Color,
    text: Color,
    /// Everything in a hovered row wears this, the fill's own foreground: the hover fill is an
    /// accent, and ordinary ink drowns in it.
    text_hover: Color,
    text_muted: Color,
    /// A row that exists but cannot be pressed. The same outline tone the bar's disabled
    /// modules wear, so "off" is one color everywhere in the shell — deliberately dimmer than
    /// the muted ink the chevrons and the empty-menu message use.
    text_disabled: Color,
    separator: Color,
    toggle_outline: Color,
    /// The mark inside a state box. An accent rather than ink: the mark is the answer the whole
    /// box exists to give, and it should not read like one more label.
    toggle_mark: Color,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: role::panel_plate(palette),
            panel_border: palette.border,
            row_hover: role::under_pointer(palette),
            text: palette.text,
            text_hover: role::on_accent_fill(palette),
            text_muted: palette.text_muted,
            text_disabled: palette.border,
            separator: palette.border,
            toggle_outline: palette.border,
            toggle_mark: palette.info,
        }
    }
}

/// The panel's geometry for one surface size, one menu, and one scroll position.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub panel: Rect,
    /// The first entry drawn. Everything above it has been scrolled off.
    scroll: usize,
    /// How tall the entry area is, after clamping to the display.
    content: f32,
}

impl Layout {
    /// Places the menu under the icon that opened it, or in the middle when there is none.
    ///
    /// The anchor is a hint, not a position: a tray icon near the right edge would put a menu
    /// half off the display, so the panel slides back on rather than being drawn where it was
    /// asked for. Nothing about the surface changes — it already covers the output — so this is
    /// only ever arithmetic.
    ///
    /// The height is a hint the same way: a menu taller than the display is clamped to it and
    /// scrolled rather than drawn past the edge, because rows past the edge are rows nobody can
    /// press.
    pub(crate) fn placed(
        width: i32,
        height: i32,
        entries: &[MenuEntry],
        anchor: Option<(i32, i32)>,
        scroll: usize,
    ) -> Self {
        let full: f32 = entries.iter().map(row_height).sum::<f32>()
            + ROW_GAP * entries.len().saturating_sub(1) as f32;
        let most = (height as f32 - SCREEN_MARGIN * 2.0 - PANEL_PADDING * 2.0).max(ROW_HEIGHT);
        let content = full.min(most);
        let panel_height = (content + PANEL_PADDING * 2.0).max(PANEL_MIN_HEIGHT);
        // Clamped here rather than trusted: the caller's scroll survives level changes and
        // resizes, and a stale one past the end would draw an empty window over a full menu.
        let scroll = scroll.min(Self::last_scroll(entries, content));
        let Some((anchor_x, anchor_y)) = anchor else {
            return Self {
                panel: Rect::new(
                    ((width as f32 - PANEL_WIDTH) * 0.5).max(0.0),
                    ((height as f32 - panel_height) * 0.5).max(0.0),
                    PANEL_WIDTH,
                    panel_height,
                ),
                scroll,
                content,
            };
        };
        // Centered under the icon, then pushed back inside the display. The margin is what keeps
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
            scroll,
            content,
        }
    }

    /// The largest useful scroll: past it the last entry has already reached the window.
    fn last_scroll(entries: &[MenuEntry], content: f32) -> usize {
        let mut suffix = 0.0;
        for (index, entry) in entries.iter().enumerate().rev() {
            if suffix > 0.0 {
                suffix += ROW_GAP;
            }
            suffix += row_height(entry);
            if suffix > content {
                return index + 1;
            }
        }
        0
    }

    /// The largest scroll this menu can use on this surface.
    pub(crate) fn max_scroll(self, entries: &[MenuEntry]) -> usize {
        Self::last_scroll(entries, self.content)
    }

    /// One entry's bounds, accounting for the scroll and for every separator above it being
    /// shorter than a row. An entry scrolled off either end lands outside the panel, where
    /// nothing hits it and nothing draws it.
    pub(crate) fn row(self, entries: &[MenuEntry], index: usize) -> Rect {
        let top = self.panel.y + PANEL_PADDING;
        if index < self.scroll {
            // Above the window. A zero-height rect off the panel's top contains no point.
            return Rect::new(self.panel.x + PANEL_PADDING, self.panel.y, 0.0, 0.0);
        }
        let mut y = top;
        for above in entries.iter().take(index).skip(self.scroll) {
            y += row_height(above) + ROW_GAP;
        }
        Rect::new(
            self.panel.x + PANEL_PADDING,
            y,
            self.panel.width - PANEL_PADDING * 2.0,
            entries.get(index).map_or(ROW_HEIGHT, row_height),
        )
    }

    /// Whether an entry's row sits wholly inside the scrolled window.
    pub(crate) fn row_visible(self, entries: &[MenuEntry], index: usize) -> bool {
        if index < self.scroll {
            return false;
        }
        let row = self.row(entries, index);
        let bottom = self.panel.y + PANEL_PADDING + self.content;
        row.height > 0.0 && row.y + row.height <= bottom + 0.5
    }

    /// Which entry is under a point, or none where the menu is inert.
    ///
    /// A separator and a disabled entry both resolve to nothing. A separator has nothing to
    /// invoke, and an entry the application greyed out is one it has said it will refuse. An
    /// entry scrolled off the window resolves to nothing because it is not on screen to press.
    pub(crate) fn entry_at(self, entries: &[MenuEntry], x: f32, y: f32) -> Option<usize> {
        entries.iter().enumerate().position(|(index, entry)| {
            entry.kind != EntryKind::Separator
                && entry.enabled
                && self.row_visible(entries, index)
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
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn compose(
    entries: &[MenuEntry],
    anchor: Option<(i32, i32)>,
    hovered: Option<usize>,
    theme: &Theme,
    width: i32,
    height: i32,
    scroll: usize,
) -> OverlayScene {
    compose_in(
        entries,
        anchor,
        hovered,
        theme,
        width,
        height,
        scroll,
        crate::shared::i18n::Language::En,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compose_in(
    entries: &[MenuEntry],
    anchor: Option<(i32, i32)>,
    hovered: Option<usize>,
    theme: &Theme,
    width: i32,
    height: i32,
    scroll: usize,
    language: crate::shared::i18n::Language,
) -> OverlayScene {
    let layout = Layout::placed(width, height, entries, anchor, scroll);
    let colors = Colors::resolve(&theme.palette);
    let mut scene = OverlayScene::default();

    // Rows and nothing else: the icon the menu opened from already says whose it is, and a
    // heading repeating that would be one more thing to read before the first entry.
    let mut panel = RoundedRect::new(layout.panel, CornerRadii::all(PANEL_RADIUS), colors.panel);
    panel.border = Some(Border {
        width: PANEL_BORDER,
        color: colors.panel_border,
    });
    scene.shapes.push(panel);

    if entries.is_empty() {
        scene.text.push(text(
            crate::shared::i18n::tr(language, "This item has no menu"),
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
    // the list, and a menu where half the entries are switches would read as two menus. The
    // switch and the icon get columns of their own: what a press is about to do and what it is
    // about are different facts, and an entry carrying both shows both.
    let toggle_gutter = if entries.iter().any(|entry| entry.toggle.is_some()) {
        LEADING_SLOT + TOGGLE_GAP
    } else {
        0.0
    };
    let icon_gutter = if entries.iter().any(|entry| entry.icon.is_some()) {
        LEADING_SLOT + TOGGLE_GAP
    } else {
        0.0
    };
    let gutter = toggle_gutter + icon_gutter;
    for (index, entry) in entries.iter().enumerate() {
        if !layout.row_visible(entries, index) {
            // Scrolled off the window. Skipped rather than clipped, because nothing here clips:
            // a row drawn past the panel would paint over whatever sits under it.
            continue;
        }
        let bounds = layout.row(entries, index);
        if entry.kind == EntryKind::Separator {
            // Edge to edge of the content, the way the reference rules its groups: an inset
            // rule reads as an underline for the row above rather than as a break between two.
            scene.shapes.push(RoundedRect::new(
                Rect::new(
                    bounds.x,
                    bounds.y + (SEPARATOR_HEIGHT - SEPARATOR_THICKNESS) * 0.5,
                    bounds.width,
                    SEPARATOR_THICKNESS,
                ),
                CornerRadii::all(0.0),
                colors.separator,
            ));
            continue;
        }
        let is_hovered = hovered == Some(index);
        if is_hovered {
            scene.shapes.push(RoundedRect::new(
                bounds,
                CornerRadii::all(ROW_RADIUS),
                colors.row_hover,
            ));
        }
        if let Some(toggle) = entry.toggle {
            let box_bounds = Rect::new(
                bounds.x + LABEL_INSET + (LEADING_SLOT - TOGGLE_SIZE) * 0.5,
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
                color: if is_hovered {
                    colors.text_hover
                } else {
                    colors.toggle_outline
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
                    if is_hovered {
                        colors.text_hover
                    } else if entry.enabled {
                        colors.toggle_mark
                    } else {
                        // The whole row dims together, the way a disabled bar module dims its
                        // glyph and value as one thing.
                        colors.text_disabled
                    },
                    TextAlignment::Center,
                ));
            }
        }
        if let Some(icon) = entry.icon.as_deref() {
            // In its own column, past the switches': an entry that is both a switch and carries
            // a mark of its own shows both, because what a press is about to do and what it is
            // about are different facts.
            let slot = Rect::new(
                bounds.x + LABEL_INSET + toggle_gutter,
                bounds.y + (ROW_HEIGHT - LEADING_SLOT) * 0.5,
                LEADING_SLOT,
                LEADING_SLOT,
            );
            let ink = if is_hovered {
                colors.text_hover
            } else if entry.enabled {
                colors.text
            } else {
                colors.text_disabled
            };
            scene.icons.push(OverlayIcon {
                bitmap: Some(BitmapIconSlot {
                    // A menu entry belongs to no application of its own — the name it gives is
                    // the whole of what there is to look up.
                    desktop_entry: String::new(),
                    icon_name: icon.to_owned(),
                    generic_icon_name: String::new(),
                    fallback_app_name: String::new(),
                }),
                pixels: None,
                bounds: slot,
                clip: None,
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
                    generic_icon_name: String::new(),
                    fallback_app_name: String::new(),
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
        let display_label = if entry.kind == EntryKind::Back {
            crate::shared::i18n::tr_str(language, &entry.label).unwrap_or(&entry.label)
        } else {
            &entry.label
        };
        scene.text.push(text(
            display_label,
            Rect::new(
                label_x,
                bounds.y,
                bounds.x + bounds.width - LABEL_INSET - MARKER_WIDTH - label_x,
                ROW_HEIGHT,
            ),
            bounds.y + ROW_HEIGHT * 0.5 + LABEL_SIZE * 0.35,
            LABEL_SIZE,
            // A disabled entry is drawn in muted ink rather than left out: it tells the user the
            // thing exists and is unavailable, which is more than an absence does. A hovered row
            // flips whole to the fill's own foreground — ordinary ink drowns in an accent.
            if is_hovered {
                colors.text_hover
            } else if entry.enabled {
                colors.text
            } else {
                colors.text_disabled
            },
            TextAlignment::Start,
        ));
        if matches!(entry.kind, EntryKind::Submenu | EntryKind::Back) {
            // A mark, not a word. It was pushed as text on the row's own baseline, and that
            // baseline centers a capital's height — which is what a label is measured by and what
            // an angle quotation mark is not: its ink lives in the lowercase band, so centering the
            // box a capital would fill left it sitting low in every row that has one.
            //
            // A mark states the box it belongs in and nothing else. The renderer crops it to its
            // own ink and centers that, so there is no figure here to get wrong — which is how
            // every other mark in this shell is placed.
            scene.icon_glyphs.push(OverlayIconGlyph {
                content: if entry.kind == EntryKind::Back {
                    BACK_MARKER
                } else {
                    SUBMENU_MARKER
                }
                .to_owned(),
                visual_bounds: Rect::new(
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
                // The label's own face: these are the UI font's angle quotation marks rather than
                // anything the symbol font carries.
                style: TextStyle::new(
                    FontStack::UI,
                    LABEL_SIZE,
                    if is_hovered {
                        colors.text_hover
                    } else {
                        colors.text_muted
                    },
                ),
            });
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
        // Regular, not the shell's default medium: a menu's rows are prose the reference draws
        // in the text face's own weight, and the heavier default reads as a row of buttons.
        style: TextStyle::new(FontStack::UI, size, color).with_weight(FontWeight::Regular),
        constraint: Some(TextConstraint {
            maximum_width: within.width.max(0.0),
            maximum_lines: 1,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::dbusmenu::Toggle;

    /// Both markers are marks, and a mark states a box rather than a baseline.
    ///
    /// They were pushed as text on the row's own baseline, and that baseline centers a capital's
    /// height: it is what a label is measured by, and what an angle quotation mark is not — its
    /// ink lives in the lowercase band, so the box a capital would fill left the mark sitting low
    /// in every row that has one.
    ///
    /// A mark carries no baseline at all. It states the box it belongs in, the renderer crops it
    /// to its own ink and centers that, and there is no figure here to get wrong. What this holds
    /// is the box: as tall as the row, so its center is the row's.
    #[test]
    fn both_markers_are_marks_in_the_row_s_own_box() {
        let entries = [
            entry(-1, "Back", EntryKind::Back, true),
            entry(3, "Settings", EntryKind::Submenu, true),
        ];
        let scene = compose(
            &entries,
            Some((450, 42)),
            None,
            &Theme::DEFAULT,
            900,
            700,
            0,
        );

        assert!(
            !scene
                .text
                .iter()
                .any(|text| text.content == BACK_MARKER || text.content == SUBMENU_MARKER),
            "a mark placed as a word is placed by a figure that is not its own"
        );

        for (marker, label) in [(BACK_MARKER, "Back"), (SUBMENU_MARKER, "Settings")] {
            let mark = scene
                .icon_glyphs
                .iter()
                .find(|glyph| glyph.content == marker)
                .unwrap_or_else(|| panic!("{marker} is drawn"));
            assert_eq!(
                mark.visual_bounds.height, ROW_HEIGHT,
                "{marker} is composed into the whole row"
            );
            assert_eq!(
                mark.visual_bounds.width, MARKER_WIDTH,
                "{marker} keeps the width its column reserves"
            );

            // And its box is the row's own, which is the whole of what a mark has to get right.
            // Read back from the label's baseline, because that is the only figure the row leaves
            // behind — and it is the very figure this mark used to be placed by.
            let row = scene
                .text
                .iter()
                .find(|text| text.content == label)
                .expect("the row it marks is drawn");
            let row_top = row.baseline.1 - ROW_HEIGHT * 0.5 - LABEL_SIZE * 0.35;
            assert!(
                (mark.visual_bounds.y - row_top).abs() < 0.001,
                "{marker} starts at {}, its row at {row_top}",
                mark.visual_bounds.y
            );
        }
    }

    /// The menu hangs the shared seam under the bar that opened it.
    ///
    /// Its own number was six — the distance to the pressed icon's edge, which is what this used
    /// to be anchored to. The bar says where it ends now, and six under that put the menu three
    /// pixels below the two panels that open from the same bar. Each of the three is reasonable
    /// in its own file; they are only wrong together, so each is pinned to the one seam.
    #[test]
    fn the_menu_hangs_the_shared_seam_under_the_bar() {
        let entries = [entry(1, "Open", EntryKind::Command, true)];
        for bar_bottom in [42, 54, 96] {
            let layout = Layout::placed(1920, 1080, &entries, Some((960, bar_bottom)), 0);
            assert_eq!(
                layout.panel.y,
                bar_bottom as f32 + crate::shared::ui::seam::UNDER_THE_BAR,
                "a bar ending at {bar_bottom} puts the menu just under it"
            );
        }
    }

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
        compose(entries, None, None, &Theme::DEFAULT, 1920, 1080, 0)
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
    fn a_switch_and_an_icon_draw_side_by_side() {
        // What a press is about to do and what it is about are different facts, and an entry
        // carrying both shows both — the switch in its column, the icon in its own after it.
        let both = MenuEntry {
            icon: Some("discord".into()),
            ..toggle_entry(1, "Mute", ToggleKind::Check, ToggleState::On)
        };
        let scene = scene_of(&[both]);

        assert_eq!(scene.icons.len(), 1);
        assert_eq!(box_count(&scene), 1);
        // The icon sits past the switch's column rather than on top of it.
        let box_x = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds.width == TOGGLE_SIZE && shape.border.is_some())
            .expect("the state box is drawn")
            .bounds
            .x;
        assert!(scene.icons[0].bounds.x > box_x + TOGGLE_SIZE);
    }

    #[test]
    fn a_menu_carrying_switches_and_icons_indents_labels_past_both() {
        // One column each, reserved for the whole menu: labels line up whether a row carries a
        // switch, an icon, both, or neither.
        let mixed = [
            MenuEntry {
                icon: Some("discord".into()),
                ..toggle_entry(1, "Mute", ToggleKind::Check, ToggleState::On)
            },
            entry(2, "Open", EntryKind::Command, true),
        ];
        let scene = scene_of(&mixed);

        assert_eq!(label_x(&scene, "Mute"), label_x(&scene, "Open"));
        assert!(
            label_x(&scene, "Open")
                > label_x(
                    &scene_of(&[entry(2, "Open", EntryKind::Command, true)]),
                    "Open"
                )
        );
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
        let layout = Layout::placed(1920, 1080, &entries, None, 0);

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
        let layout = Layout::placed(1920, 1080, &entries, None, 0);

        assert!(layout.row(&entries, 1).height < layout.row(&entries, 0).height);
    }

    #[test]
    fn a_separator_cannot_be_pressed() {
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None, 0);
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
        let layout = Layout::placed(1920, 1080, &entries, None, 0);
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
        let layout = Layout::placed(1920, 1080, &entries, None, 0);
        let row = layout.row(&entries, 0);

        assert_eq!(
            layout.entry_at(&entries, row.x + 4.0, row.y + row.height * 0.5),
            Some(0)
        );
    }

    #[test]
    fn a_press_outside_the_panel_resolves_to_nothing() {
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None, 0);

        assert_eq!(layout.entry_at(&entries, 0.0, 0.0), None);
    }

    #[test]
    fn an_item_with_no_menu_says_so_rather_than_drawing_an_empty_box() {
        let scene = compose(&[], None, None, &Theme::DEFAULT, 1920, 1080, 0);

        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content.contains("no menu"))
        );
    }

    #[test]
    fn the_menu_is_rows_and_nothing_else() {
        // No heading: the icon the menu opened from already says whose it is, and the first
        // entry starts where the panel's padding ends.
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None, 0);

        assert_eq!(
            layout.row(&entries, 0).y,
            layout.panel.y + PANEL_PADDING,
            "the first row starts at the panel padding, with nothing above it"
        );
        let scene = scene_of(&entries);
        let labels: Vec<&str> = scene
            .text
            .iter()
            .map(|text| text.content.as_str())
            .collect();
        assert!(
            !labels.contains(&"Steam"),
            "no application name is drawn: {labels:?}"
        );
    }

    #[test]
    fn a_disabled_entry_is_drawn_in_muted_ink() {
        let entries = menu();
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let scene = scene_of(&entries);

        let disabled = scene
            .text
            .iter()
            .find(|text| text.content == "Unavailable")
            .expect("a disabled entry is still drawn");
        // The same outline tone the bar's disabled modules wear: "off" is one color shell-wide.
        assert_eq!(disabled.style.color, colors.text_disabled);
        assert_eq!(colors.text_disabled, Theme::DEFAULT.palette.border);
    }

    #[test]
    fn a_hovered_row_flips_whole_to_the_fills_own_ink() {
        // The hover fill is an accent, and ordinary ink drowns in it: the label and the marker
        // both change, or the row reads as half-highlighted.
        let entries = menu();
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let scene = compose(&entries, None, Some(2), &Theme::DEFAULT, 1920, 1080, 0);

        let label = scene
            .text
            .iter()
            .find(|text| text.content == "Settings")
            .expect("the hovered label is drawn");
        assert_eq!(label.style.color, colors.text_hover);
        let marker = scene
            .icon_glyphs
            .iter()
            .find(|glyph| glyph.content == SUBMENU_MARKER)
            .expect("the hovered marker is drawn");
        assert_eq!(marker.style.color, colors.text_hover);
        // An unhovered row keeps its ordinary ink.
        let plain = scene
            .text
            .iter()
            .find(|text| text.content == "Open")
            .expect("the plain label is drawn");
        assert_eq!(plain.style.color, colors.text);
    }

    #[test]
    fn an_entry_with_its_own_menu_says_so() {
        let entries = menu();
        let scene = scene_of(&entries);

        assert!(
            scene
                .icon_glyphs
                .iter()
                .any(|glyph| glyph.content == SUBMENU_MARKER)
        );
    }

    #[test]
    fn a_menu_opens_under_the_icon_that_opened_it() {
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((600, 40)), 0);

        // Centered on the icon horizontally, and clear of the bar vertically.
        let center = layout.panel.x + layout.panel.width * 0.5;
        assert!((center - 600.0).abs() < 1.0, "centered at {center}");
        assert!(layout.panel.y > 40.0);
    }

    #[test]
    fn a_menu_near_an_edge_slides_back_onto_the_display() {
        // A tray icon sits at the right end of the bar, which is exactly where a menu drawn
        // where it was asked for would fall off.
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((1910, 40)), 0);

        assert!(layout.panel.x + layout.panel.width <= 1920.0);
        assert!(layout.panel.x >= 0.0);
    }

    #[test]
    fn a_menu_anchored_at_the_left_edge_stays_on_too() {
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((2, 40)), 0);

        assert!(layout.panel.x >= 0.0);
    }

    #[test]
    fn a_bar_along_the_bottom_opens_its_menu_upward() {
        // Below the anchor there is no room. Drawing there would put the menu off the display,
        // and a bar at the bottom is a configuration this shell supports.
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((600, 1070)), 0);

        assert!(layout.panel.y + layout.panel.height <= 1080.0);
        assert!(layout.panel.y < 1070.0);
    }

    #[test]
    fn a_menu_with_no_anchor_still_centers() {
        // Typed rather than pressed: there is no icon to sit under.
        let entries = menu();

        let layout = Layout::placed(1920, 1080, &entries, None, 0);

        let center = layout.panel.x + layout.panel.width * 0.5;
        assert!((center - 960.0).abs() < 1.0, "centered at {center}");
    }

    #[test]
    fn an_anchored_menu_still_resolves_its_own_entries() {
        // The rows are placed from the panel, so moving the panel must move them with it.
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, Some((600, 40)), 0);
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

        let scene = scene_of(&entries);

        assert!(
            scene
                .icon_glyphs
                .iter()
                .any(|glyph| glyph.content == BACK_MARKER)
        );
        assert!(
            scene
                .icon_glyphs
                .iter()
                .any(|glyph| glyph.content == SUBMENU_MARKER)
        );
    }

    #[test]
    fn a_back_rows_label_starts_clear_of_its_own_marker() {
        // The marker sits where a label would otherwise begin, and the two overlapping would
        // draw an arrow through the word.
        let back = vec![entry(-1, "Back", EntryKind::Back, true)];
        let plain = vec![entry(1, "Back", EntryKind::Command, true)];

        let start = |entries: &[MenuEntry]| {
            compose(entries, None, None, &Theme::DEFAULT, 1920, 1080, 0)
                .text
                .iter()
                .find(|text| text.content == "Back")
                .expect("the label is drawn")
                .baseline
                .0
        };

        assert!(start(&back) > start(&plain));
    }

    /// A menu long enough that no display holds it.
    fn long_menu() -> Vec<MenuEntry> {
        (1..=60)
            .map(|id| entry(id, &format!("Entry {id}"), EntryKind::Command, true))
            .collect()
    }

    #[test]
    fn a_menu_taller_than_the_display_is_clamped_to_it() {
        // Rows past the edge are rows nobody can press.
        let entries = long_menu();

        let layout = Layout::placed(1920, 1080, &entries, Some((600, 40)), 0);

        assert!(layout.panel.y + layout.panel.height <= 1080.0 - SCREEN_MARGIN + 0.5);
        assert!(layout.max_scroll(&entries) > 0);
    }

    #[test]
    fn scrolling_brings_the_far_end_into_reach() {
        let entries = long_menu();
        let unscrolled = Layout::placed(1920, 1080, &entries, None, 0);
        let last = entries.len() - 1;
        assert!(!unscrolled.row_visible(&entries, last));

        let scrolled = Layout::placed(1920, 1080, &entries, None, unscrolled.max_scroll(&entries));

        // The last entry is on screen and resolves under the pointer; the first has left.
        assert!(scrolled.row_visible(&entries, last));
        let row = scrolled.row(&entries, last);
        assert_eq!(
            scrolled.entry_at(&entries, row.x + 4.0, row.y + row.height * 0.5),
            Some(last)
        );
        assert!(!scrolled.row_visible(&entries, 0));
    }

    #[test]
    fn a_scrolled_off_entry_cannot_be_pressed() {
        let entries = long_menu();
        let layout = Layout::placed(1920, 1080, &entries, None, 3);

        // Wherever the first entry claims to be, no point resolves to it.
        let row = layout.row(&entries, 0);
        assert_eq!(layout.entry_at(&entries, row.x, row.y), None);
    }

    #[test]
    fn a_menu_that_fits_ignores_its_scroll() {
        // A stale scroll surviving a level change must not draw an empty window over a menu
        // that fits whole.
        let entries = menu();
        let layout = Layout::placed(1920, 1080, &entries, None, 40);

        assert_eq!(layout.max_scroll(&entries), 0);
        assert!(layout.row_visible(&entries, 0));
    }

    #[test]
    fn a_clamped_menu_draws_only_the_window() {
        // Nothing here clips: a row drawn past the panel would paint over whatever sits under
        // it, so what is off the window is not drawn at all.
        let entries = long_menu();
        let scene = scene_of(&entries);

        let drawn = scene
            .text
            .iter()
            .filter(|text| text.content.starts_with("Entry"))
            .count();
        assert!(drawn < entries.len());
        assert!(drawn > 0);
    }

    #[test]
    fn a_back_row_can_be_pressed_like_any_other() {
        // It is a row the shell adds, but nothing about hit-testing should know that.
        let entries = vec![entry(-1, "Back", EntryKind::Back, true)];
        let layout = Layout::placed(1920, 1080, &entries, None, 0);
        let row = layout.row(&entries, 0);

        assert_eq!(
            layout.entry_at(&entries, row.x + 4.0, row.y + row.height * 0.5),
            Some(0)
        );
    }
}
