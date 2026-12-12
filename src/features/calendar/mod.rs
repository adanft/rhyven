//! Calendar panel opened from the bar.

mod model;

use crate::platform::{
    local_time, preferences,
    xkb::{KeyAction, KeyInput},
};
use crate::runtime::overlay::{
    OverlayEffect, OverlayFeature, OverlayIconGlyph, OverlayScene, OverlaySession, OverlayText,
    PointerButton, PointerCursor, SessionInputEvent,
};
use crate::shared::i18n::Language;
use crate::shared::ui::{
    Border, CornerRadii, Rect, RoundedRect, TextAlignment, TextConstraint, TextOverflow, TextStyle,
    Tint, role,
};
use crate::theme::Theme;
use model::Month;
use std::time::{SystemTime, UNIX_EPOCH};

const WIDTH: f32 = 300.0;
const HEIGHT: f32 = 310.0;
const MARGIN: f32 = 8.0;
const PREVIOUS: &str = "\u{f053}";
const NEXT: &str = "\u{f054}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arrow {
    Previous,
    Next,
}

struct Calendar {
    month: Month,
    today: (Month, u8),
    theme: Theme,
    language: Language,
    anchor: Option<(i32, i32)>,
    size: (i32, i32),
    hovered: Option<Arrow>,
    labels: Option<(String, [String; 7])>,
}

impl Calendar {
    #[cfg(test)]
    fn new(month: Month, today: (Month, u8), theme: Theme, anchor: Option<(i32, i32)>) -> Self {
        Self::with_language(month, today, theme, Language::En, anchor)
    }

    fn with_language(
        month: Month,
        today: (Month, u8),
        theme: Theme,
        language: Language,
        anchor: Option<(i32, i32)>,
    ) -> Self {
        let labels = local_time::calendar_labels_in(language, month.year, month.month);
        Self {
            month,
            today,
            theme,
            language,
            anchor,
            size: (0, 0),
            hovered: None,
            labels,
        }
    }

    fn set_month(&mut self, month: Month) -> bool {
        if self.month == month {
            return false;
        }
        self.month = month;
        self.labels = local_time::calendar_labels_in(self.language, month.year, month.month);
        true
    }
    fn arrow_bounds(&self, arrow: Arrow) -> Rect {
        let panel = self.panel(self.size.0, self.size.1);
        let x = match arrow {
            Arrow::Previous => panel.x + 8.0,
            Arrow::Next => panel.x + panel.width - 40.0,
        };
        Rect::new(x, panel.y + 8.0, 32.0, 32.0)
    }

    fn arrow_at(&self, x: i32, y: i32) -> Option<Arrow> {
        [Arrow::Previous, Arrow::Next]
            .into_iter()
            .find(|arrow| self.arrow_bounds(*arrow).contains(x as f32, y as f32))
    }
    fn panel(&self, width: i32, height: i32) -> Rect {
        let w = WIDTH.min((width as f32 - 2.0 * MARGIN).max(0.0));
        let h = HEIGHT.min((height as f32 - 2.0 * MARGIN).max(0.0));
        let (x, y) = match self.anchor {
            Some((x, y)) => {
                let x = (x as f32 - w / 2.0).clamp(
                    MARGIN.min(width as f32 - w),
                    (width as f32 - w - MARGIN).max(MARGIN.min(width as f32 - w)),
                );
                let below = y as f32 + crate::shared::ui::seam::UNDER_THE_BAR;
                let y = if below + h + MARGIN <= height as f32 {
                    below
                } else {
                    (y as f32 - h - crate::shared::ui::seam::UNDER_THE_BAR).max(0.0)
                };
                (x, y)
            }
            None => ((width as f32 - w) / 2.0, (height as f32 - h) / 2.0),
        };
        Rect::new(x.max(0.0), y.max(0.0), w, h)
    }

    fn shift(&mut self, offset: i32) -> OverlayEffect {
        let next = self.month.shifted(offset);
        if self.set_month(next) {
            OverlayEffect::Redraw
        } else {
            OverlayEffect::None
        }
    }
}

impl OverlayFeature for Calendar {
    fn resized(&mut self, width: i32, height: i32) {
        self.size = (width, height);
        self.hovered = None;
    }
    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        self.panel(width, height)
    }
    fn is_modal(&self) -> bool {
        false
    }
    fn hovered_cursor(&self) -> Option<PointerCursor> {
        self.hovered.map(|_| PointerCursor::Pointer)
    }
    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::PointerMoved { x, y } => {
                let hovered = self.arrow_at(x, y);
                if self.hovered != hovered {
                    self.hovered = hovered;
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::PointerLeft => {
                if self.hovered.take().is_some() {
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Dismiss),
                ..
            } => OverlayEffect::Dismiss,
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Left { .. }),
                ..
            } => self.shift(-1),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Right { .. }),
                ..
            } => self.shift(1),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Up),
                ..
            } => self.shift(-12),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Down),
                ..
            } => self.shift(12),
            SessionInputEvent::Key {
                input: KeyInput::Action(KeyAction::Activate),
                ..
            } => {
                if self.set_month(self.today.0) {
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::PointerPressed { x, y, .. }
                if !self
                    .panel(self.size.0, self.size.1)
                    .contains(x as f32, y as f32) =>
            {
                OverlayEffect::Dismiss
            }
            SessionInputEvent::PointerReleased {
                x,
                y,
                button: PointerButton::Left,
                ..
            } => match self.arrow_at(x, y) {
                Some(Arrow::Previous) => self.shift(-1),
                Some(Arrow::Next) => self.shift(1),
                None => OverlayEffect::None,
            },
            _ => OverlayEffect::None,
        }
    }
    fn scene(&self, width: i32, height: i32, _: bool) -> OverlayScene {
        let mut scene = OverlayScene::default();
        let panel = self.panel(width, height);
        let palette = &self.theme.palette;
        let metrics = self.theme.metrics;
        let mut background = RoundedRect::new(
            panel,
            CornerRadii::all(metrics.radius.xl),
            role::panel_plate(palette),
        );
        background.border = Some(Border {
            width: metrics.border.thin,
            color: palette.border,
        });
        scene.shapes.push(background);
        let Some((title, weekdays)) = &self.labels else {
            return scene;
        };
        let text = |content: String, x: f32, y: f32, width: f32, color, size| OverlayText {
            content,
            baseline: (x, y),
            style: TextStyle::new(metrics.typography.ui, size, color),
            constraint: Some(TextConstraint {
                maximum_width: width,
                maximum_lines: 1,
                alignment: TextAlignment::Center,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        };
        for (arrow, glyph) in [(Arrow::Previous, PREVIOUS), (Arrow::Next, NEXT)] {
            let bounds = self.arrow_bounds(arrow);
            let hovered = self.hovered == Some(arrow);
            if hovered {
                scene.shapes.push(RoundedRect::new(
                    bounds,
                    CornerRadii::all(metrics.radius.md),
                    role::under_pointer(palette),
                ));
            }
            scene.icon_glyphs.push(OverlayIconGlyph {
                content: glyph.into(),
                visual_bounds: bounds,
                style: TextStyle::new(
                    metrics.typography.symbols,
                    metrics.typography.glyph.sm,
                    if hovered {
                        role::on_accent_fill(palette)
                    } else {
                        palette.text
                    },
                ),
            });
        }
        let year = self.month.year.to_string();
        let year_start = title.rfind(&year);
        let mut heading = text(
            title.clone(),
            panel.x + 48.0,
            panel.y + 29.0,
            (panel.width - 96.0).max(0.0),
            palette.text,
            metrics.typography.title,
        );
        if let Some(start) = year_start {
            heading.tints.push(Tint {
                start,
                end: start + year.len(),
                color: palette.primary,
            });
        }
        scene.text.push(heading);
        let cell = (panel.width - 24.0).max(0.0) / 7.0;
        for (column, weekday) in weekdays.iter().enumerate() {
            scene.text.push(text(
                weekday.clone(),
                panel.x + 12.0 + column as f32 * cell,
                panel.y + 65.0,
                cell,
                if column == 6 {
                    palette.primary
                } else {
                    palette.text_muted
                },
                metrics.typography.caption,
            ));
        }
        for day in 1..=self.month.days() {
            let index = usize::from(self.month.first_weekday()) + usize::from(day - 1);
            let x = panel.x + 12.0 + (index % 7) as f32 * cell;
            let y = panel.y + 78.0 + (index / 7) as f32 * 35.0;
            let day_bounds = Rect::new(x + (cell - 30.0) / 2.0, y, 30.0, 30.0);
            let today = self.month == self.today.0 && day == self.today.1;
            let sunday = index % 7 == 6;
            if today {
                let highlight =
                    RoundedRect::new(day_bounds, CornerRadii::all(15.0), palette.primary);
                scene.shapes.push(highlight);
            }
            scene.icon_glyphs.push(OverlayIconGlyph {
                content: day.to_string(),
                visual_bounds: day_bounds,
                style: TextStyle::new(
                    metrics.typography.ui,
                    metrics.typography.body,
                    if today {
                        role::on_accent_fill(palette)
                    } else if sunday {
                        palette.primary
                    } else {
                        palette.text
                    },
                ),
            });
        }
        scene
    }
}

pub(crate) fn run(
    anchor: Option<(i32, i32)>,
    control: crate::platform::control::Server,
) -> Result<(), String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("clock before epoch: {e}"))?;
    let local = local_time::local_time(now.as_secs()).ok_or("cannot read local date")?;
    if !(1..=9999).contains(&local.year) {
        return Err("local date outside supported range".into());
    }
    let month = Month {
        year: local.year,
        month: local.month,
    };
    OverlaySession::with_control(
        Calendar::with_language(
            month,
            (month, local.day),
            preferences::current_theme(),
            preferences::session_config().language(),
            anchor,
        ),
        control,
    )
    .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calendar() -> Calendar {
        let month = Month {
            year: 2024,
            month: 2,
        };
        let mut calendar = Calendar::new(month, (month, 29), Theme::DEFAULT, Some((1900, 54)));
        calendar.size = (1920, 1080);
        calendar
    }

    fn press(x: i32, y: i32) -> SessionInputEvent {
        SessionInputEvent::PointerReleased {
            serial: 1,
            time_millis: 0,
            x,
            y,
            button: PointerButton::Left,
        }
    }

    #[test]
    fn panel_hangs_under_bar_and_stays_inside_output() {
        let panel = calendar().panel(1920, 1080);
        assert_eq!(panel.y, 54.0 + crate::shared::ui::seam::UNDER_THE_BAR);
        assert!(panel.x >= 0.0 && panel.x + panel.width <= 1920.0);
    }

    #[test]
    fn arrows_change_month_and_escape_dismisses() {
        let mut calendar = calendar();
        let panel = calendar.panel(1920, 1080);
        let _ = calendar.handle_input(press((panel.x + 10.0) as i32, (panel.y + 20.0) as i32));
        assert_eq!(
            calendar.month,
            Month {
                year: 2024,
                month: 1
            }
        );
        let _ = calendar.handle_input(press(
            (panel.x + panel.width - 10.0) as i32,
            (panel.y + 20.0) as i32,
        ));
        assert_eq!(
            calendar.month,
            Month {
                year: 2024,
                month: 2
            }
        );
        assert!(matches!(
            calendar.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Action(KeyAction::Dismiss),
                reset_caret: false,
            }),
            OverlayEffect::Dismiss
        ));
    }

    #[test]
    fn scene_contains_every_day_and_today_highlight() {
        let calendar = calendar();
        let scene = calendar.scene(1920, 1080, false);
        assert!(scene.icon_glyphs.iter().any(|text| text.content == "29"));
        assert_eq!(scene.shapes.len(), 2);
        let mut other = calendar;
        other.set_month(other.month.shifted(1));
        assert_eq!(other.scene(1920, 1080, false).shapes.len(), 1);
    }

    #[test]
    fn cached_labels_refresh_when_navigating_months_and_returning_today() {
        let mut calendar = calendar();
        let feb = calendar.labels.clone();
        assert!(matches!(calendar.shift(1), OverlayEffect::Redraw));
        let mar = calendar.labels.clone();
        assert_ne!(feb, mar);
        assert_eq!(mar, local_time::calendar_labels(2024, 3));
        assert!(matches!(
            calendar.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Action(KeyAction::Activate),
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        ));
        assert_eq!(calendar.labels, feb);
        assert!(matches!(
            calendar.handle_input(SessionInputEvent::Key {
                serial: 2,
                input: KeyInput::Action(KeyAction::Activate),
                reset_caret: false,
            }),
            OverlayEffect::None
        ));
    }

    #[test]
    fn every_possible_today_uses_the_same_box_for_ink_and_highlight() {
        let mut calendar = calendar();
        for year in [2023, 2024] {
            for month in 1..=12 {
                calendar.set_month(Month { year, month });
                for day in 1..=calendar.month.days() {
                    calendar.today = (calendar.month, day);
                    let scene = calendar.scene(1920, 1080, false);
                    let ink = scene
                        .icon_glyphs
                        .iter()
                        .find(|glyph| glyph.content == day.to_string())
                        .unwrap();
                    assert_eq!(
                        ink.visual_bounds, scene.shapes[1].bounds,
                        "{year}-{month}-{day}"
                    );
                }
            }
        }
    }

    #[test]
    fn today_uses_active_colors_including_sundays() {
        let mut calendar = calendar();
        calendar.set_month(Month {
            year: 2024,
            month: 9,
        });
        for day in [1, 2] {
            calendar.today = (calendar.month, day);
            let scene = calendar.scene(1920, 1080, false);
            let glyph = scene
                .icon_glyphs
                .iter()
                .find(|glyph| glyph.content == day.to_string())
                .unwrap();
            let highlight = scene
                .shapes
                .iter()
                .find(|shape| shape.bounds == glyph.visual_bounds)
                .unwrap();
            assert_eq!(highlight.fill, calendar.theme.palette.primary);
            assert_eq!(
                glyph.style.color,
                role::on_accent_fill(&calendar.theme.palette)
            );
        }
    }

    #[test]
    fn hover_uses_shared_fill_and_leaves_when_pointer_moves_away() {
        let mut calendar = calendar();
        let bounds = calendar.arrow_bounds(Arrow::Previous);
        assert!(matches!(
            calendar.handle_input(SessionInputEvent::PointerMoved {
                x: (bounds.x + 10.0) as i32,
                y: (bounds.y + 10.0) as i32,
            }),
            OverlayEffect::Redraw
        ));
        let scene = calendar.scene(1920, 1080, false);
        assert!(scene.shapes.iter().any(|shape| shape.bounds == bounds
            && shape.fill == role::under_pointer(&calendar.theme.palette)
            && shape.radii == CornerRadii::all(calendar.theme.metrics.radius.md)));
        let arrow = scene
            .icon_glyphs
            .iter()
            .find(|text| text.content == PREVIOUS)
            .unwrap();
        assert_eq!(
            arrow.style.font_stack,
            calendar.theme.metrics.typography.symbols
        );
        assert_eq!(
            arrow.style.color,
            role::on_accent_fill(&calendar.theme.palette)
        );
        assert_eq!(arrow.visual_bounds, bounds);
        let _ = calendar.handle_input(SessionInputEvent::PointerLeft);
        assert_eq!(calendar.hovered, None);
    }

    #[test]
    fn sundays_and_year_use_accent_even_when_sunday_is_today() {
        let mut calendar = calendar();
        calendar.set_month(Month {
            year: 2024,
            month: 9,
        });
        calendar.today = (calendar.month, 1);
        let scene = calendar.scene(1920, 1080, false);
        let accent = calendar.theme.palette.primary;
        let (_, weekdays) = local_time::calendar_labels(2024, 9).unwrap();
        assert_eq!(
            scene
                .text
                .iter()
                .find(|text| text.content == weekdays[6])
                .unwrap()
                .style
                .color,
            accent
        );
        for day in ["8", "15", "22", "29"] {
            assert_eq!(
                scene
                    .icon_glyphs
                    .iter()
                    .find(|text| text.content == day)
                    .unwrap()
                    .style
                    .color,
                accent
            );
        }
        assert_eq!(
            scene
                .icon_glyphs
                .iter()
                .find(|text| text.content == "2")
                .unwrap()
                .style
                .color,
            calendar.theme.palette.text
        );
        let title = scene
            .text
            .iter()
            .find(|text| text.content.contains("2024"))
            .unwrap();
        assert!(
            title
                .tints
                .iter()
                .any(|tint| &title.content[tint.start..tint.end] == "2024" && tint.color == accent)
        );
        let today = scene
            .icon_glyphs
            .iter()
            .find(|text| text.content == "1")
            .unwrap();
        assert_eq!(
            today.style.color,
            role::on_accent_fill(&calendar.theme.palette)
        );
        assert!(
            scene
                .shapes
                .iter()
                .any(|shape| shape.bounds == today.visual_bounds && shape.fill == accent)
        );
    }
}
