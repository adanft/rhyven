//! Integrated Notification Center tab inside the unified Control Center.
//!
//! Reuses `notifications::card::Card` directly so cards look and behave identically
//! to the resident's toast popups without duplicating card geometry or styling.

use super::*;
use crate::features::notifications::card::{
    CARD_GAP, Card, CardColors, CardIntent, CardRecord, CardZone, UNDERLINE_HEIGHT,
    UNDERLINE_OFFSET, body_tints, body_width_for,
};
use crate::features::notifications::center::{CenterColors, CenterIntent, CenterPalette};
use crate::features::notifications::markup::BodyLink;
use crate::features::notifications::model::NotificationId;
use crate::platform::icon::IconPixels;
use crate::shared::ui::{ConstrainedTextGeometry, FontWeight, Tint};
use std::sync::Arc;

pub(crate) const SCROLL_STEP: f32 = crate::features::notifications::center::SCROLL_STEP;

const HEADER_GAP: f32 = 8.0;
const CLEAR_WIDTH: f32 = 48.0;
const HEADER_CONTROL: f32 = 28.0;
const TITLE_SIZE: f32 = 16.0;
const EMPTY_SIZE: f32 = 14.0;
const CLEAR_LABEL: &str = "\u{f48e} \u{f036}";
const CLEAR_GLYPH_SIZE: f32 = 16.0;
pub(super) const DND_GLYPH: &str = "\u{f009b}";
const ICON_FALLBACK: &str = "\u{f009a}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotificationTarget {
    Dnd,
    Clear,
    Card(NotificationId, CardZone),
}

impl NotificationTarget {
    pub(crate) const fn uses_pointer_cursor(self) -> bool {
        match self {
            Self::Dnd | Self::Clear => true,
            Self::Card(_, zone) => zone.uses_pointer_cursor(),
        }
    }
}

pub(crate) struct NotificationsView<'a> {
    pub available: bool,
    pub dnd_enabled: bool,
    pub records: &'a [CardRecord<'a>],
    pub images: &'a [Option<Arc<IconPixels>>],
    pub geometries: &'a [Option<ConstrainedTextGeometry>],
    pub scroll_offset: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedNotification {
    pub index: usize,
    pub id: NotificationId,
    pub card: Card,
    pub clip: Option<Rect>,
}

/// Header bar aligned with every other non-Home tab's pinned header.
pub(crate) fn header_bounds(layout: Layout) -> Rect {
    layout.tab_header()
}

pub(crate) fn clear_bounds(layout: Layout) -> Rect {
    let header = header_bounds(layout);
    Rect::new(
        header.x + header.width - CLEAR_WIDTH,
        header.y + (header.height - HEADER_CONTROL) * 0.5,
        CLEAR_WIDTH,
        HEADER_CONTROL,
    )
}

pub(crate) fn dnd_bounds(layout: Layout, has_records: bool) -> Rect {
    let header = header_bounds(layout);
    let x = if has_records {
        clear_bounds(layout).x - HEADER_GAP - HEADER_CONTROL
    } else {
        header.x + header.width - HEADER_CONTROL
    };
    Rect::new(
        x,
        header.y + (header.height - HEADER_CONTROL) * 0.5,
        HEADER_CONTROL,
        HEADER_CONTROL,
    )
}

/// Card width inside the Control Center's Notifications tab: fills the full inner content column
/// while preserving `PANEL_PADDING` on both sides, aligned with the header and other tab cards.
pub(crate) const fn card_width() -> f32 {
    CONTENT_WIDTH - PANEL_PADDING * 2.0
}

pub(crate) const fn card_body_width() -> f32 {
    body_width_for(card_width())
}

pub(crate) fn viewport(layout: Layout) -> Rect {
    let header = layout.tab_header();
    let top = header.y + header.height + DETAIL_HEADER_DIVIDER_GAP;
    let bottom = layout.panel.y + layout.panel.height - PANEL_PADDING;
    Rect::new(header.x, top, header.width, (bottom - top).max(0.0))
}

pub(crate) fn clamp_scroll(layout: Layout, scroll_offset: f32, records: &[CardRecord<'_>]) -> f32 {
    let vp = viewport(layout);
    let extents: Vec<_> = records.iter().map(|r| r.height_for(vp.width)).collect();
    RowGeometry::new(&extents, vp.height, CARD_GAP).clamp_offset(scroll_offset)
}

pub(crate) fn scroll_by(
    layout: Layout,
    scroll_offset: f32,
    delta_rows: i32,
    records: &[CardRecord<'_>],
) -> f32 {
    let vp = viewport(layout);
    let extents: Vec<_> = records.iter().map(|r| r.height_for(vp.width)).collect();
    RowGeometry::new(&extents, vp.height, CARD_GAP).scroll_offset_by(
        scroll_offset,
        delta_rows,
        SCROLL_STEP,
    )
}

pub(crate) fn reveal(
    layout: Layout,
    scroll_offset: f32,
    target: usize,
    records: &[CardRecord<'_>],
) -> f32 {
    let vp = viewport(layout);
    let extents: Vec<_> = records.iter().map(|r| r.height_for(vp.width)).collect();
    RowGeometry::new(&extents, vp.height, CARD_GAP).reveal_at(scroll_offset, target)
}

pub(crate) fn offset_for_focus(
    layout: Layout,
    scroll_offset: f32,
    records: &[CardRecord<'_>],
    focus: Option<NotificationId>,
) -> f32 {
    focus
        .and_then(|focus| records.iter().position(|record| record.id == focus))
        .map_or_else(
            || clamp_scroll(layout, scroll_offset, records),
            |index| reveal(layout, scroll_offset, index, records),
        )
}

pub(crate) fn rows(
    layout: Layout,
    records: &[CardRecord<'_>],
    scroll_offset: f32,
) -> Vec<PlacedNotification> {
    let vp = viewport(layout);
    let extents: Vec<_> = records.iter().map(|r| r.height_for(vp.width)).collect();
    let geometry = RowGeometry::new(&extents, vp.height, CARD_GAP);
    let offset = geometry.clamp_offset(scroll_offset);
    geometry
        .window_at(offset)
        .visible
        .map(|index| {
            let record = &records[index];
            let top = vp.y + geometry.item_offset_at(offset, index);
            let card = Card::new_with_width(vp.x, top, vp.width, record);
            let bottom = card.layout.bounds.y + card.layout.bounds.height;
            PlacedNotification {
                index,
                id: record.id,
                clip: (card.layout.bounds.y < vp.y || bottom > vp.y + vp.height).then_some(vp),
                card,
            }
        })
        .collect()
}

pub(crate) fn target_at(
    layout: Layout,
    x: f32,
    y: f32,
    available: bool,
    records: &[CardRecord<'_>],
    scroll_offset: f32,
) -> Option<NotificationTarget> {
    if !available {
        return None;
    }
    let has_records = !records.is_empty();
    if has_records && clear_bounds(layout).contains(x, y) {
        return Some(NotificationTarget::Clear);
    }
    if dnd_bounds(layout, has_records).contains(x, y) {
        return Some(NotificationTarget::Dnd);
    }
    let vp = viewport(layout);
    if !vp.contains(x, y) {
        return None;
    }
    for row in rows(layout, records, scroll_offset) {
        if let Some(zone) = row.card.locate(x, y, &records[row.index]) {
            return Some(NotificationTarget::Card(row.id, zone));
        }
    }
    None
}

pub(crate) fn hit(
    layout: Layout,
    x: f32,
    y: f32,
    available: bool,
    records: &[CardRecord<'_>],
    scroll_offset: f32,
) -> Option<CenterIntent> {
    if !available {
        return None;
    }
    let has_records = !records.is_empty();
    if has_records && clear_bounds(layout).contains(x, y) {
        return Some(CenterIntent::ClearHistory);
    }
    if dnd_bounds(layout, has_records).contains(x, y) {
        return Some(CenterIntent::ToggleDoNotDisturb);
    }
    if !viewport(layout).contains(x, y) {
        return None;
    }
    for row in rows(layout, records, scroll_offset) {
        let Some(intent) = row.card.hit(x, y, &records[row.index]) else {
            continue;
        };
        return Some(match intent {
            CardIntent::Dismiss => CenterIntent::Dismiss(row.id),
            CardIntent::InvokeAction { key } => CenterIntent::InvokeAction { id: row.id, key },
            CardIntent::PressBody {
                x,
                y,
                maximum_lines,
            } => CenterIntent::PressBody {
                index: row.index,
                x,
                y,
                maximum_lines,
            },
            CardIntent::ToggleExpanded => CenterIntent::ToggleExpanded(row.id),
        });
    }
    None
}

fn intersection(a: Rect, b: Rect) -> Rect {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    Rect::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0))
}

fn underlines(
    geometry: &ConstrainedTextGeometry,
    links: &[BodyLink],
    body_row: Rect,
    clip: Option<Rect>,
    colors: CardColors,
) -> Vec<RoundedRect> {
    let Some(first_baseline) = geometry.first_baseline() else {
        return Vec::new();
    };
    let mut shapes = Vec::new();
    let active_clip = clip.map_or(body_row, |host| intersection(body_row, host));
    for link in links {
        for span in geometry.range_spans(link.range.clone()) {
            let bounds = Rect::new(
                body_row.x + span.x.start,
                body_row.y + UNDERLINE_OFFSET + span.baseline - first_baseline,
                (span.x.end - span.x.start).max(0.0),
                UNDERLINE_HEIGHT,
            );
            let mut rect = RoundedRect::new(bounds, CornerRadii::all(0.0), colors.link);
            rect.clip = Some(Clip {
                bounds: active_clip,
                radii: CornerRadii::all(0.0),
            });
            shapes.push(rect);
        }
    }
    shapes
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    scene: &mut OverlayScene,
    layout: Layout,
    view: NotificationsView<'_>,
    theme: &Theme,
    language: Language,
    pointer_hover: Option<ControlTarget>,
    keyboard_focus: Option<ControlTarget>,
) {
    let CenterPalette {
        chrome,
        cards: card_colors,
    } = CenterPalette::resolve(&theme.palette);
    let CenterColors {
        dnd_active,
        dnd_active_ink,
        ..
    } = chrome;
    let has_records = !view.records.is_empty();
    let header = header_bounds(layout);
    let clear = clear_bounds(layout);
    let dnd = dnd_bounds(layout, has_records);
    let vp = viewport(layout);

    let title_width = if view.available {
        (dnd.x - HEADER_GAP - header.x).max(0.0)
    } else {
        header.width
    };
    scene.text.push(OverlayText {
        content: tr(language, "Notifications").to_owned(),
        baseline: (header.x, header.y + 20.0),
        style: TextStyle::new(FontStack::UI, TITLE_SIZE, card_colors.text_primary)
            .with_weight(FontWeight::Semibold),
        constraint: Some(TextConstraint {
            maximum_width: title_width,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    });
    let subtitle = if !view.available {
        Some(tr(language, "Unavailable").to_owned())
    } else if view.dnd_enabled {
        if has_records {
            Some(format!(
                "{} · {}",
                tr(language, "Do Not Disturb"),
                view.records.len()
            ))
        } else {
            Some(tr(language, "Do Not Disturb").to_owned())
        }
    } else if view.records.len() == 1 {
        Some(tr(language, "1 notification").to_owned())
    } else if has_records {
        Some(format!(
            "{} {}",
            view.records.len(),
            tr(language, "notifications")
        ))
    } else {
        None
    };
    if let Some(subtitle) = subtitle {
        scene.text.push(OverlayText {
            content: subtitle,
            baseline: (header.x, header.y + 36.0),
            style: TextStyle::new(FontStack::UI, SUBTITLE_SIZE, card_colors.text_muted),
            constraint: Some(TextConstraint {
                maximum_width: title_width,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        });
    }
    scene.shapes.push(RoundedRect::new(
        Rect::new(header.x, header.y + header.height + 6.0, header.width, 1.0),
        CornerRadii::all(0.0),
        theme.palette.border,
    ));

    if !view.available {
        let (title, _) = Tab::Notifications.empty_copy();
        let mid_y = vp.y + vp.height * 0.48;
        scene.clipped_icon_glyphs.push((
            vp,
            OverlayRotatedIconGlyph::new(
                OverlayIconGlyph {
                    content: DND_GLYPH.to_owned(),
                    visual_bounds: Rect::new(
                        vp.x + (vp.width - EMPTY_STATE_ICON_BOX) * 0.5,
                        mid_y - 38.0,
                        EMPTY_STATE_ICON_BOX,
                        EMPTY_STATE_ICON_BOX,
                    ),
                    style: TextStyle::new(
                        FontStack::SYMBOLS,
                        EMPTY_STATE_ICON_SIZE,
                        card_colors.text_muted,
                    ),
                },
                0.0,
            ),
        ));
        scene.text.push(OverlayText {
            content: tr(language, title).to_owned(),
            baseline: (vp.x, mid_y + 18.0),
            style: TextStyle::new(FontStack::UI, EMPTY_SIZE, card_colors.text_muted),
            constraint: Some(TextConstraint {
                maximum_width: vp.width,
                maximum_lines: 1,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        });
        return;
    }

    let dnd_hovered = pointer_hover == Some(ControlTarget::Notification(NotificationTarget::Dnd));
    let dnd_focused = keyboard_focus == Some(ControlTarget::Notification(NotificationTarget::Dnd));
    let dnd_lit = dnd_hovered || dnd_focused;
    if view.dnd_enabled || dnd_lit {
        let mut shape = RoundedRect::new(
            dnd,
            CornerRadii::all(HEADER_CONTROL * 0.5),
            if view.dnd_enabled {
                dnd_active
            } else {
                card_colors.control.hover
            },
        );
        if dnd_focused {
            shape.border = Some(Border {
                width: 2.0,
                color: theme.palette.primary,
            });
        }
        scene.shapes.push(shape);
    }
    scene.icon_glyphs.push(OverlayIconGlyph {
        content: DND_GLYPH.to_owned(),
        visual_bounds: dnd,
        style: TextStyle::new(
            FontStack::SYMBOLS,
            CLEAR_GLYPH_SIZE,
            if view.dnd_enabled {
                dnd_active_ink
            } else {
                card_colors.control.mark(dnd_lit)
            },
        ),
    });

    let placed = rows(layout, view.records, view.scroll_offset);
    if !view.records.is_empty() {
        let clear_hovered =
            pointer_hover == Some(ControlTarget::Notification(NotificationTarget::Clear));
        let clear_focused =
            keyboard_focus == Some(ControlTarget::Notification(NotificationTarget::Clear));
        let clear_lit = clear_hovered || clear_focused;
        if clear_lit {
            let mut shape = RoundedRect::new(
                clear,
                CornerRadii::all(HEADER_CONTROL * 0.5),
                card_colors.control.hover,
            );
            if clear_focused {
                shape.border = Some(Border {
                    width: 2.0,
                    color: theme.palette.primary,
                });
            }
            scene.shapes.push(shape);
        }
        scene.text.push(OverlayText {
            content: CLEAR_LABEL.to_owned(),
            baseline: (
                clear.x,
                clear.y + HEADER_CONTROL * 0.5 + CLEAR_GLYPH_SIZE * 0.35,
            ),
            style: TextStyle::new(
                FontStack::UI,
                CLEAR_GLYPH_SIZE,
                card_colors.control.mark(clear_lit),
            ),
            constraint: Some(TextConstraint {
                maximum_width: clear.width,
                maximum_lines: 1,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::Clip,
            }),
            tints: Vec::new(),
        });
    }

    if placed.is_empty() {
        let mid_y = vp.y + vp.height * 0.48;
        scene.clipped_icon_glyphs.push((
            vp,
            OverlayRotatedIconGlyph::new(
                OverlayIconGlyph {
                    content: if view.dnd_enabled {
                        DND_GLYPH.to_owned()
                    } else {
                        ICON_FALLBACK.to_owned()
                    },
                    visual_bounds: Rect::new(
                        vp.x + (vp.width - EMPTY_STATE_ICON_BOX) * 0.5,
                        mid_y - 38.0,
                        EMPTY_STATE_ICON_BOX,
                        EMPTY_STATE_ICON_BOX,
                    ),
                    style: TextStyle::new(
                        FontStack::SYMBOLS,
                        EMPTY_STATE_ICON_SIZE,
                        card_colors.text_muted,
                    ),
                },
                0.0,
            ),
        ));
        scene.text.push(OverlayText {
            content: tr(language, "No Notifications").to_owned(),
            baseline: (vp.x, mid_y + 18.0),
            style: TextStyle::new(FontStack::UI, EMPTY_SIZE, card_colors.text_muted),
            constraint: Some(TextConstraint {
                maximum_width: vp.width,
                maximum_lines: 1,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        });
        return;
    }

    let tints_all: Vec<Vec<Tint>> = view
        .records
        .iter()
        .map(|record| body_tints(record.links, card_colors.link))
        .collect();

    for row in &placed {
        let record = &view.records[row.index];
        // Pass only pointer hover to `card.compose`; keyboard focus is rendered independently
        // through `record.focused` (`focus_ring`), so hovering never conflates with focus.
        let zone = match pointer_hover {
            Some(ControlTarget::Notification(NotificationTarget::Card(id, zone)))
                if id == row.id =>
            {
                Some(zone)
            }
            _ => None,
        };
        let mut card_shapes = Vec::new();
        let mut card_text = Vec::new();
        let mut card_glyphs = Vec::new();
        let mut card_clipped_text = Vec::new();
        row.card.compose(
            record,
            zone,
            1.0,
            card_colors,
            &tints_all[row.index],
            (
                &mut card_shapes,
                &mut card_text,
                &mut card_glyphs,
                &mut card_clipped_text,
            ),
        );
        if !record.links.is_empty()
            && let Some(geometry) = view.geometries.get(row.index).and_then(Option::as_ref)
        {
            card_shapes.extend(underlines(
                geometry,
                record.links,
                row.card.layout.body_row,
                row.clip,
                card_colors,
            ));
        }
        if let Some(clip) = row.clip {
            for shape in &mut card_shapes {
                let bounds = shape
                    .clip
                    .map_or(clip, |existing| intersection(existing.bounds, clip));
                shape.clip = Some(Clip {
                    bounds,
                    radii: CornerRadii::all(0.0),
                });
            }
        }
        scene.shapes.extend(card_shapes);

        for item in card_text {
            let owned = OverlayText {
                content: item.content.to_owned(),
                baseline: item.baseline,
                style: item.style,
                constraint: item.constraint,
                tints: item.tints.to_vec(),
            };
            if let Some(clip) = row.clip {
                scene.confined_text.push((clip, owned));
            } else {
                scene.text.push(owned);
            }
        }
        for (band, item) in card_clipped_text {
            let clip = row.clip.map_or(band, |clip| intersection(band, clip));
            scene.confined_text.push((
                clip,
                OverlayText {
                    content: item.content.to_owned(),
                    baseline: item.baseline,
                    style: item.style,
                    constraint: item.constraint,
                    tints: item.tints.to_vec(),
                },
            ));
        }
        for glyph in card_glyphs {
            let owned = OverlayIconGlyph {
                content: glyph.content.to_owned(),
                visual_bounds: glyph.visual_bounds,
                style: glyph.style,
            };
            if let Some(clip) = row.clip {
                scene
                    .clipped_icon_glyphs
                    .push((clip, OverlayRotatedIconGlyph::new(owned, glyph.rotation)));
            } else if glyph.rotation != 0.0 {
                scene
                    .rotated_icon_glyphs
                    .push(OverlayRotatedIconGlyph::new(owned, glyph.rotation));
            } else {
                scene.icon_glyphs.push(owned);
            }
        }

        let attached = view
            .images
            .get(row.index)
            .and_then(|image| image.as_ref())
            .cloned();
        let bitmap = if attached.is_none()
            && (!record.icon_name.is_empty() || !record.desktop_entry.is_empty())
        {
            let slot = BitmapIconSlot {
                desktop_entry: record.desktop_entry.to_owned(),
                icon_name: record.icon_name.to_owned(),
            };
            scene.icon_requests.push(BitmapIconRequest {
                bitmap: slot.clone(),
                width: row.card.icon.width,
                height: row.card.icon.height,
            });
            Some(slot)
        } else {
            None
        };
        scene.icons.push(OverlayIcon {
            bitmap,
            pixels: attached,
            bounds: row.card.icon,
            clip: row.clip,
            fallback: OverlayIconGlyph {
                content: ICON_FALLBACK.to_owned(),
                visual_bounds: row.card.icon,
                style: TextStyle::new(
                    FontStack::SYMBOLS,
                    row.card.icon.height * 0.65,
                    card_colors.text_muted,
                ),
            },
        });
    }
}
