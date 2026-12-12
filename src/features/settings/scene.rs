//! Pure layout, hit-testing, and scene composition for the live settings overlay.
//!
//! Draws a centered floating panel over Rhyven's shared `Modal::backdrop` scrim so live
//! configuration updates remain visible behind the wash while the panel stands clearly apart from
//! underlying windows. Reuses Rhyven's shared `ToggleSwitch`, `Slider`, `Pill`, `control::circle`,
//! `RowGeometry`, and Nerd Font symbols.

use super::model::{
    BarMetric, LaneEntry, LaneView, MIN_IDLE_MINUTES, SettingsModel, Tab, format_idle_minutes,
    idle_minutes_to_ratio, ratio_to_idle_minutes, slot_meta,
};
use crate::features::bar::config::Slot;
use crate::features::bar::model::ModuleId;
use crate::features::lockscreen::config::MAX_IDLE_MINUTES;
use crate::runtime::overlay::{
    OverlayIconGlyph, OverlayRotatedIconGlyph, OverlayScene, OverlayText,
};
use crate::shared::ui::role;
use crate::shared::ui::slider::TRACK_HEIGHT;
use crate::shared::ui::{
    Border, Clip, Color, ControlColors, CornerRadii, FontStack, FontWeight, Modal, Pill, Rect,
    RoundedRect, RowGeometry, Slider, TextAlignment, TextConstraint, TextOverflow, TextStyle,
    ToggleSwitch, control, pill,
};
use crate::theme::{Palette, Theme};

const PANEL_WIDTH: f32 = 660.0;
const PANEL_MAX_HEIGHT: f32 = 640.0;
const PANEL_PADDING: f32 = 16.0;
const PANEL_RADIUS: f32 = 16.0;
const EDGE_MARGIN: f32 = 12.0;
/// Preferred clearance from the top of the output so the live status bar stays uncovered.
const TOP_CLEARANCE: f32 = 76.0;

const HEADER_HEIGHT: f32 = 30.0;
const TAB_BAR_HEIGHT: f32 = 38.0;
const SUBBAR_HEIGHT: f32 = 30.0;
const SECTION_GAP: f32 = 10.0;
const ROW_GAP: f32 = 6.0;
const ROW_RADIUS: f32 = 12.0;

const HEADING_HEIGHT: f32 = 24.0;
const TOGGLE_ROW_HEIGHT: f32 = 58.0;
const SLIDER_ROW_HEIGHT: f32 = 48.0;
const MODULE_ROW_HEIGHT: f32 = 54.0;
const HIDDEN_ROW_HEIGHT: f32 = 48.0;
const EMPTY_ROW_HEIGHT: f32 = 56.0;

const ROW_INSET: f32 = 12.0;
const PAIR_INSET: f32 = 10.0;
const SWITCH_WIDTH: f32 = 44.0;
const SWITCH_HEIGHT: f32 = 24.0;
const HEADER_CLOSE_SIZE: f32 = 26.0;
const CONTROL_SIZE: f32 = control::SIZE;
const STEP_SIZE: f32 = 22.0;
const CONTROL_GAP: f32 = 6.0;
const SLIDER_LABEL_WIDTH: f32 = 148.0;
const SLIDER_VALUE_WIDTH: f32 = 64.0;
const PAIR_LABEL_WIDTH: f32 = 54.0;
const PAIR_VALUE_WIDTH: f32 = 38.0;

const GLYPH_SETTINGS: &str = "\u{f0493}";
const GLYPH_UP: &str = "\u{f0143}";
const GLYPH_DOWN: &str = "\u{f0140}";
const GLYPH_MINUS: &str = "\u{f0374}";
const GLYPH_PLUS: &str = "\u{f0415}";
const GLYPH_BACKGROUND: &str = "\u{f0328}";
const GLYPH_SUSPEND: &str = "\u{f0904}";
const GLYPH_IDLE_TOGGLE: &str = "\u{f13ab}";
const GLYPH_IDLE_SLIDER: &str = "\u{f0150}";

const LANE_PILL: Pill = Pill::new(pill::DENSE_HEIGHT, 16.0);
const ACTION_PILL: Pill = Pill::new(26.0, 14.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToggleId {
    BarBackground,
    LockBeforeSuspend,
    IdleEnabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliderId {
    Bar(BarMetric),
    IdleMinutes,
}

/// Every interactive target on the settings panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Reset,
    Close,
    Tab(Tab),
    LaneView(LaneView),
    AutoPlates,
    DefaultBare,
    Toggle(ToggleId),
    Slider(SliderId),
    Step(SliderId, i32),
    ModuleMove(Slot, isize),
    ModuleGroup(Slot),
    ModulePlate(Slot),
    ModuleLane(Slot, LaneView),
}

#[derive(Debug, Clone)]
pub(crate) struct SliderItem {
    pub id: SliderId,
    pub glyph: &'static str,
    pub label: &'static str,
    pub value_text: String,
    pub ratio: f32,
    pub can_dec: bool,
    pub can_inc: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum Row {
    Heading(&'static str),
    Toggle {
        id: ToggleId,
        glyph: &'static str,
        title: &'static str,
        subtitle: String,
        on: bool,
    },
    Slider(SliderItem),
    SliderPair(SliderItem, SliderItem),
    ActiveModule(LaneEntry),
    HiddenModule(Slot),
    Empty(&'static str),
}

impl Row {
    const fn height(&self) -> f32 {
        match self {
            Self::Heading(_) => HEADING_HEIGHT,
            Self::Toggle { .. } => TOGGLE_ROW_HEIGHT,
            Self::Slider(_) | Self::SliderPair(_, _) => SLIDER_ROW_HEIGHT,
            Self::ActiveModule(_) => MODULE_ROW_HEIGHT,
            Self::HiddenModule(_) => HIDDEN_ROW_HEIGHT,
            Self::Empty(_) => EMPTY_ROW_HEIGHT,
        }
    }
}

/// Builds the ordered row list for the currently active tab.
pub(crate) fn rows_for(model: &SettingsModel) -> Vec<Row> {
    match model.tab {
        Tab::Bar => {
            let mut rows = Vec::with_capacity(16);
            rows.push(Row::Heading("Appearance"));
            rows.push(Row::Toggle {
                id: ToggleId::BarBackground,
                glyph: GLYPH_BACKGROUND,
                title: "Bar background",
                subtitle: if model.bar.shape.ground {
                    "Solid bar behind module groups".to_owned()
                } else {
                    "Floating islands over wallpaper".to_owned()
                },
                on: model.bar.shape.ground,
            });
            rows.push(Row::Slider(bar_slider(model, BarMetric::Rounded)));

            rows.push(Row::Heading("Outer margin"));
            for (left, right) in BarMetric::MARGIN_PAIRS {
                rows.push(Row::SliderPair(
                    bar_slider(model, left),
                    bar_slider(model, right),
                ));
            }

            rows.push(Row::Heading("Inner padding"));
            for (left, right) in BarMetric::PADDING_PAIRS {
                rows.push(Row::SliderPair(
                    bar_slider(model, left),
                    bar_slider(model, right),
                ));
            }

            rows.push(Row::Heading("Spacing"));
            for metric in BarMetric::SPACING {
                rows.push(Row::Slider(bar_slider(model, metric)));
            }
            rows
        }
        Tab::Modules => match model.lane_view.lane() {
            Some(lane) => {
                let entries = model.lane_entries(lane);
                if entries.is_empty() {
                    vec![Row::Empty(
                        "No modules here. Add one from Hidden or move from another lane.",
                    )]
                } else {
                    entries.into_iter().map(Row::ActiveModule).collect()
                }
            }
            None => {
                let hidden = model.hidden_slots();
                if hidden.is_empty() {
                    vec![Row::Empty("All bar modules are currently visible.")]
                } else {
                    hidden.into_iter().map(Row::HiddenModule).collect()
                }
            }
        },
        Tab::Session => {
            let idle = model.session.idle_lock_minutes();
            let mut rows = vec![
                Row::Heading("Lock screen"),
                Row::Toggle {
                    id: ToggleId::LockBeforeSuspend,
                    glyph: GLYPH_SUSPEND,
                    title: "Lock before suspend",
                    subtitle: "Locks the screen before the system sleeps".to_owned(),
                    on: model.session.lock_before_suspend(),
                },
                Row::Toggle {
                    id: ToggleId::IdleEnabled,
                    glyph: GLYPH_IDLE_TOGGLE,
                    title: "Auto-lock when idle",
                    subtitle: if idle > 0 {
                        format!("Locks after {} of inactivity", format_idle_minutes(idle))
                    } else {
                        "Disabled".to_owned()
                    },
                    on: idle > 0,
                },
            ];
            if idle > 0 {
                rows.push(Row::Slider(SliderItem {
                    id: SliderId::IdleMinutes,
                    glyph: GLYPH_IDLE_SLIDER,
                    label: "Idle timeout",
                    value_text: format_idle_minutes(idle),
                    ratio: idle_minutes_to_ratio(idle),
                    can_dec: idle > MIN_IDLE_MINUTES,
                    can_inc: idle < MAX_IDLE_MINUTES,
                }));
            }
            rows
        }
    }
}

fn bar_slider(model: &SettingsModel, metric: BarMetric) -> SliderItem {
    let value = model.metric_value(metric);
    let max = metric.max();
    let value_text = if metric == BarMetric::Rounded && value >= max {
        "Capsule".to_owned()
    } else {
        format!("{value} px")
    };
    SliderItem {
        id: SliderId::Bar(metric),
        glyph: metric.glyph(),
        label: metric.label(),
        value_text,
        ratio: if max == 0 {
            0.0
        } else {
            value as f32 / max as f32
        },
        can_dec: value > 0,
        can_inc: value < max,
    }
}

#[derive(Debug, Clone, Copy)]
struct Colors {
    panel: Color,
    card: Color,
    card_raised: Color,
    hover: Color,
    text: Color,
    text_muted: Color,
    accent: Color,
    on_accent: Color,
    danger: Color,
    slider_track: Color,
    scrollbar: Color,
    control: ControlColors,
}

impl Colors {
    const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: role::panel_plate(palette),
            card: palette.surface,
            card_raised: palette.surface_raised,
            hover: role::under_pointer(palette),
            text: palette.text,
            text_muted: palette.text_muted,
            accent: palette.primary,
            on_accent: role::on_accent_fill(palette),
            danger: palette.danger,
            slider_track: palette.border,
            scrollbar: palette.border_strong,
            control: ControlColors::resolve(palette),
        }
    }
}

/// Pure geometry for one frame of the settings panel.
#[derive(Debug, Clone)]
pub(crate) struct Layout {
    pub surface: Rect,
    pub panel: Rect,
    pub viewport: Rect,
    pub scroll: usize,
    pub max_scroll: usize,
    heights: Vec<f32>,
    rows: Vec<Row>,
    tab: Tab,
    lane_view: LaneView,
    lane_counts: [usize; 4],
    can_reset: bool,
    has_auto_plates_action: bool,
    has_default_bare_action: bool,
}

impl Layout {
    pub(crate) fn compute(
        surface_width: i32,
        surface_height: i32,
        model: &SettingsModel,
        requested_scroll: usize,
    ) -> Self {
        let rows = rows_for(model);
        let heights: Vec<f32> = rows.iter().map(Row::height).collect();
        let output_width = surface_width.max(0) as f32;
        let output_height = surface_height.max(0) as f32;

        let panel_width = PANEL_WIDTH.min((output_width - EDGE_MARGIN * 2.0).max(0.0));
        let fixed_top = Self::fixed_chrome_height(model.tab);
        let content_natural: f32 =
            heights.iter().sum::<f32>() + ROW_GAP * heights.len().saturating_sub(1) as f32;
        let max_panel_height = PANEL_MAX_HEIGHT
            .min((output_height - TOP_CLEARANCE - EDGE_MARGIN).max(260.0))
            .min((output_height - EDGE_MARGIN * 2.0).max(0.0));
        let panel_height = (PANEL_PADDING * 2.0 + fixed_top + content_natural)
            .clamp(240.0_f32.min(max_panel_height), max_panel_height);

        let x = ((output_width - panel_width) * 0.5).max(EDGE_MARGIN);
        // Anchor the top edge against `max_panel_height` rather than the current content height so
        // switching tabs, changing lanes, or toggling sections only grows or shrinks the bottom
        // edge and never moves the header or tabs out from under the pointer.
        let stable_top = ((output_height - max_panel_height) * 0.5)
            .max(TOP_CLEARANCE)
            .min((output_height - max_panel_height - EDGE_MARGIN).max(EDGE_MARGIN))
            .max(EDGE_MARGIN);
        let y = stable_top.min((output_height - panel_height - EDGE_MARGIN).max(EDGE_MARGIN));
        let panel = Rect::new(x, y, panel_width, panel_height);

        let viewport_top = panel.y + PANEL_PADDING + fixed_top;
        let viewport_height = (panel.y + panel.height - PANEL_PADDING - viewport_top).max(0.0);
        let viewport = Rect::new(
            panel.x + PANEL_PADDING,
            viewport_top,
            (panel.width - PANEL_PADDING * 2.0).max(0.0),
            viewport_height,
        );

        let geometry = RowGeometry::new(&heights, viewport.height, ROW_GAP);
        let max_scroll = geometry.last_page_first();
        let scroll = requested_scroll.min(max_scroll);

        let lane_counts = [
            model.lane_count(LaneView::Left),
            model.lane_count(LaneView::Center),
            model.lane_count(LaneView::Right),
            model.lane_count(LaneView::Hidden),
        ];
        let can_reset = model.active_tab_is_modified();
        let has_auto_plates_action = model.tab == Tab::Modules
            && model
                .lane_view
                .lane()
                .is_some_and(|lane| model.lane_has_custom_groups(lane));
        let has_default_bare_action = model.tab == Tab::Modules && model.bar.bare.is_some();

        Self {
            surface: Rect::new(0.0, 0.0, output_width, output_height),
            panel,
            viewport,
            scroll,
            max_scroll,
            heights,
            rows,
            tab: model.tab,
            lane_view: model.lane_view,
            lane_counts,
            can_reset,
            has_auto_plates_action,
            has_default_bare_action,
        }
    }

    const fn fixed_chrome_height(tab: Tab) -> f32 {
        let base = HEADER_HEIGHT + SECTION_GAP + TAB_BAR_HEIGHT + SECTION_GAP;
        match tab {
            Tab::Modules => base + SUBBAR_HEIGHT + SECTION_GAP,
            Tab::Bar | Tab::Session => base,
        }
    }

    pub(crate) fn scroll_by(&self, delta: i32) -> usize {
        RowGeometry::new(&self.heights, self.viewport.height, ROW_GAP).scroll_by(self.scroll, delta)
    }

    pub(crate) fn reveal_target(&self, target: Target) -> usize {
        let Some(row_index) = self.row_index_of(target) else {
            return self.scroll;
        };
        RowGeometry::new(&self.heights, self.viewport.height, ROW_GAP)
            .reveal(self.scroll, row_index)
    }

    fn header_rect(&self) -> Rect {
        Rect::new(
            self.panel.x + PANEL_PADDING,
            self.panel.y + PANEL_PADDING,
            (self.panel.width - PANEL_PADDING * 2.0).max(0.0),
            HEADER_HEIGHT,
        )
    }

    pub(crate) fn close_button(&self) -> Rect {
        let header = self.header_rect();
        Rect::new(
            header.x + header.width - HEADER_CLOSE_SIZE,
            header.y + (header.height - HEADER_CLOSE_SIZE) * 0.5,
            HEADER_CLOSE_SIZE,
            HEADER_CLOSE_SIZE,
        )
    }

    pub(crate) fn reset_button(&self) -> Option<Rect> {
        if !self.can_reset {
            return None;
        }
        let close = self.close_button();
        let width = ACTION_PILL.budgeted("Reset");
        Some(Rect::new(
            close.x - 8.0 - width,
            close.y + (close.height - ACTION_PILL.height) * 0.5,
            width,
            ACTION_PILL.height,
        ))
    }

    fn tab_bar_rect(&self) -> Rect {
        let header = self.header_rect();
        Rect::new(
            header.x,
            header.y + header.height + SECTION_GAP,
            header.width,
            TAB_BAR_HEIGHT,
        )
    }

    pub(crate) fn tab_rect(&self, tab: Tab) -> Rect {
        let bar = self.tab_bar_rect();
        let inset = 4.0;
        let gap = 4.0;
        let inner_w = (bar.width - inset * 2.0 - gap * 2.0).max(0.0);
        let item_w = inner_w / 3.0;
        let index = match tab {
            Tab::Bar => 0,
            Tab::Modules => 1,
            Tab::Session => 2,
        };
        Rect::new(
            bar.x + inset + index as f32 * (item_w + gap),
            bar.y + inset,
            item_w,
            (bar.height - inset * 2.0).max(0.0),
        )
    }

    fn subbar_rect(&self) -> Option<Rect> {
        if self.tab != Tab::Modules {
            return None;
        }
        let tab_bar = self.tab_bar_rect();
        Some(Rect::new(
            tab_bar.x,
            tab_bar.y + tab_bar.height + SECTION_GAP,
            tab_bar.width,
            SUBBAR_HEIGHT,
        ))
    }

    fn lane_pill_label(&self, view: LaneView) -> String {
        let count = match view {
            LaneView::Left => self.lane_counts[0],
            LaneView::Center => self.lane_counts[1],
            LaneView::Right => self.lane_counts[2],
            LaneView::Hidden => self.lane_counts[3],
        };
        format!("{} {count}", view.label())
    }

    pub(crate) fn lane_tab_rects(&self) -> Vec<(LaneView, Rect)> {
        let Some(subbar) = self.subbar_rect() else {
            return Vec::new();
        };
        let mut cursor = subbar.x;
        let y = subbar.y + (subbar.height - LANE_PILL.height) * 0.5;
        let mut out = Vec::with_capacity(4);
        for view in LaneView::ALL {
            let label = self.lane_pill_label(view);
            let width = LANE_PILL.budgeted(&label);
            out.push((view, Rect::new(cursor, y, width, LANE_PILL.height)));
            cursor += width + pill::GAP;
        }
        out
    }

    fn subbar_utility_rects(&self) -> (Option<Rect>, Option<Rect>) {
        let Some(subbar) = self.subbar_rect() else {
            return (None, None);
        };
        let lane_tabs = self.lane_tab_rects();
        let min_x = lane_tabs
            .last()
            .map_or(subbar.x, |(_, rect)| rect.x + rect.width + pill::GAP);
        let y = subbar.y + (subbar.height - LANE_PILL.height) * 0.5;
        let mut right = subbar.x + subbar.width;
        let default_bare = if self.has_default_bare_action {
            let w = LANE_PILL.budgeted("Default bg");
            if right - w >= min_x {
                right -= w;
                let rect = Rect::new(right, y, w, LANE_PILL.height);
                right -= pill::GAP;
                Some(rect)
            } else {
                None
            }
        } else {
            None
        };
        let auto_plates = if self.has_auto_plates_action {
            let w = LANE_PILL.budgeted("Auto groups");
            if right - w >= min_x {
                right -= w;
                Some(Rect::new(right, y, w, LANE_PILL.height))
            } else {
                None
            }
        } else {
            None
        };
        (auto_plates, default_bare)
    }

    fn scroll_offset(&self) -> f32 {
        RowGeometry::new(&self.heights, self.viewport.height, ROW_GAP).offset(self.scroll)
    }

    fn row_rect(&self, index: usize) -> Rect {
        let above: f32 = self.heights.iter().take(index).map(|h| h + ROW_GAP).sum();
        Rect::new(
            self.viewport.x,
            self.viewport.y + above - self.scroll_offset(),
            self.viewport.width,
            self.heights.get(index).copied().unwrap_or(0.0),
        )
    }

    fn pair_cells(&self, row: Rect) -> (Rect, Rect) {
        let cell_w = ((row.width - ROW_GAP) * 0.5).max(0.0);
        let left = Rect::new(row.x, row.y, cell_w, row.height);
        let right = Rect::new(row.x + cell_w + ROW_GAP, row.y, cell_w, row.height);
        (left, right)
    }

    fn row_visible(&self, rect: Rect) -> bool {
        rect.y < self.viewport.y + self.viewport.height && rect.y + rect.height > self.viewport.y
    }

    fn slider_parts(&self, card: Rect, compact: bool) -> SliderParts {
        let (inset, icon_w, label_w, value_w, step_size, track_gap) = if compact {
            (
                PAIR_INSET,
                16.0,
                PAIR_LABEL_WIDTH,
                PAIR_VALUE_WIDTH,
                STEP_SIZE,
                6.0,
            )
        } else {
            (
                ROW_INSET,
                18.0,
                SLIDER_LABEL_WIDTH,
                SLIDER_VALUE_WIDTH,
                CONTROL_SIZE,
                8.0,
            )
        };
        let icon = Rect::new(
            card.x + inset,
            card.y + (card.height - icon_w) * 0.5,
            icon_w,
            icon_w,
        );
        let label = Rect::new(icon.x + icon.width + 6.0, card.y, label_w, card.height);
        let value = Rect::new(
            card.x + card.width - inset - value_w,
            card.y,
            value_w,
            card.height,
        );
        let inc = Rect::new(
            value.x - CONTROL_GAP - step_size,
            card.y + (card.height - step_size) * 0.5,
            step_size,
            step_size,
        );
        let dec_x = label.x + label.width + 4.0;
        let dec = Rect::new(
            dec_x,
            card.y + (card.height - step_size) * 0.5,
            step_size,
            step_size,
        );
        let track_x = dec.x + dec.width + track_gap;
        let track_width = (inc.x - track_gap - track_x).max(0.0);
        let track = Rect::new(
            track_x,
            card.y + (card.height - TRACK_HEIGHT) * 0.5,
            track_width,
            TRACK_HEIGHT,
        );
        SliderParts {
            icon,
            label,
            dec,
            track,
            inc,
            value,
        }
    }

    fn toggle_switch_rect(&self, row: Rect) -> Rect {
        Rect::new(
            row.x + row.width - ROW_INSET - SWITCH_WIDTH,
            row.y + (row.height - SWITCH_HEIGHT) * 0.5,
            SWITCH_WIDTH,
            SWITCH_HEIGHT,
        )
    }

    fn active_module_controls(&self, row: Rect) -> ActiveModuleRects {
        let y_ctrl = row.y + (row.height - CONTROL_SIZE) * 0.5;
        let y_pill = row.y + (row.height - ACTION_PILL.height) * 0.5;
        let mut right = row.x + row.width - ROW_INSET;

        let hide = Rect::new(right - CONTROL_SIZE, y_ctrl, CONTROL_SIZE, CONTROL_SIZE);
        right = hide.x - 8.0;

        // Recessed segmented [L | C | R] switcher.
        let seg_cell_w = 24.0;
        let seg_gap = 2.0;
        let seg_pad = 3.0;
        let seg_w = seg_pad * 2.0 + seg_cell_w * 3.0 + seg_gap * 2.0;
        let lane_group = Rect::new(right - seg_w, y_pill, seg_w, ACTION_PILL.height);
        let seg_y = lane_group.y + seg_pad;
        let seg_h = (lane_group.height - seg_pad * 2.0).max(0.0);
        let lane_l = Rect::new(lane_group.x + seg_pad, seg_y, seg_cell_w, seg_h);
        let lane_c = Rect::new(lane_l.x + seg_cell_w + seg_gap, seg_y, seg_cell_w, seg_h);
        let lane_r = Rect::new(lane_c.x + seg_cell_w + seg_gap, seg_y, seg_cell_w, seg_h);
        right = lane_group.x - 8.0;

        // Fixed-column Up/Down reorder buttons so repeated clicks never drift under the cursor.
        let down = Rect::new(right - CONTROL_SIZE, y_ctrl, CONTROL_SIZE, CONTROL_SIZE);
        let up = Rect::new(
            down.x - 4.0 - CONTROL_SIZE,
            y_ctrl,
            CONTROL_SIZE,
            CONTROL_SIZE,
        );
        right = up.x - 8.0;

        // Fixed-column Bg / No bg toggle pill.
        let plate_w = 54.0;
        let plate = Rect::new(right - plate_w, y_pill, plate_w, ACTION_PILL.height);
        right = plate.x - 6.0;

        // Join / Joined pill (drawn only when adjacent plated modules can share a group).
        let join_w = 58.0;
        let join = Rect::new(right - join_w, y_pill, join_w, ACTION_PILL.height);

        ActiveModuleRects {
            join,
            plate,
            up,
            down,
            lane_group,
            lanes: [
                (LaneView::Left, lane_l),
                (LaneView::Center, lane_c),
                (LaneView::Right, lane_r),
            ],
            hide,
        }
    }

    fn hidden_module_buttons(&self, row: Rect) -> [(LaneView, Rect); 3] {
        let y = row.y + (row.height - ACTION_PILL.height) * 0.5;
        let w_right = ACTION_PILL.budgeted("+ Right");
        let w_center = ACTION_PILL.budgeted("+ Center");
        let w_left = ACTION_PILL.budgeted("+ Left");
        let r_right = Rect::new(
            row.x + row.width - ROW_INSET - w_right,
            y,
            w_right,
            ACTION_PILL.height,
        );
        let r_center = Rect::new(
            r_right.x - pill::GAP - w_center,
            y,
            w_center,
            ACTION_PILL.height,
        );
        let r_left = Rect::new(
            r_center.x - pill::GAP - w_left,
            y,
            w_left,
            ACTION_PILL.height,
        );
        [
            (LaneView::Left, r_left),
            (LaneView::Center, r_center),
            (LaneView::Right, r_right),
        ]
    }

    /// Maps pointer x to a slider value for `slider_id`, or `None` if that slider is not on the
    /// active tab.
    pub(crate) fn slider_value_at(&self, slider_id: SliderId, x: f32) -> Option<u32> {
        for (index, row) in self.rows.iter().enumerate() {
            let rect = self.row_rect(index);
            let track = match row {
                Row::Slider(item) if item.id == slider_id => {
                    Some(self.slider_parts(rect, false).track)
                }
                Row::SliderPair(left, right) => {
                    let (left_card, right_card) = self.pair_cells(rect);
                    if left.id == slider_id {
                        Some(self.slider_parts(left_card, true).track)
                    } else if right.id == slider_id {
                        Some(self.slider_parts(right_card, true).track)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(track) = track {
                return Some(match slider_id {
                    SliderId::Bar(metric) => Slider::value_at(track, x, 0, metric.max()),
                    SliderId::IdleMinutes => ratio_to_idle_minutes(Slider::ratio_at(track, x)),
                });
            }
        }
        None
    }

    fn row_index_of(&self, target: Target) -> Option<usize> {
        self.rows.iter().position(|row| match (row, target) {
            (Row::Toggle { id, .. }, Target::Toggle(t)) => *id == t,
            (Row::Slider(item), Target::Slider(s) | Target::Step(s, _)) => item.id == s,
            (Row::SliderPair(left, right), Target::Slider(s) | Target::Step(s, _)) => {
                left.id == s || right.id == s
            }
            (
                Row::ActiveModule(entry),
                Target::ModuleMove(s, _)
                | Target::ModuleGroup(s)
                | Target::ModulePlate(s)
                | Target::ModuleLane(s, _),
            ) => entry.slot == s,
            (Row::HiddenModule(slot), Target::ModuleLane(s, _)) => *slot == s,
            _ => false,
        })
    }

    /// Ordered keyboard navigation targets across chrome and body rows.
    pub(crate) fn targets(&self) -> Vec<Target> {
        let mut out = vec![
            Target::Tab(Tab::Bar),
            Target::Tab(Tab::Modules),
            Target::Tab(Tab::Session),
        ];
        if self.can_reset {
            out.push(Target::Reset);
        }
        out.push(Target::Close);
        if self.tab == Tab::Modules {
            for view in LaneView::ALL {
                out.push(Target::LaneView(view));
            }
            let (auto_plates, default_bare) = self.subbar_utility_rects();
            if auto_plates.is_some() {
                out.push(Target::AutoPlates);
            }
            if default_bare.is_some() {
                out.push(Target::DefaultBare);
            }
        }
        for row in &self.rows {
            match row {
                Row::Heading(_) | Row::Empty(_) => {}
                Row::Toggle { id, .. } => out.push(Target::Toggle(*id)),
                Row::Slider(item) => out.push(Target::Slider(item.id)),
                Row::SliderPair(left, right) => {
                    out.push(Target::Slider(left.id));
                    out.push(Target::Slider(right.id));
                }
                Row::ActiveModule(entry) => {
                    if entry.can_join_prev {
                        out.push(Target::ModuleGroup(entry.slot));
                    }
                    out.push(Target::ModulePlate(entry.slot));
                    if entry.index > 0 {
                        out.push(Target::ModuleMove(entry.slot, -1));
                    }
                    if entry.index + 1 < entry.total {
                        out.push(Target::ModuleMove(entry.slot, 1));
                    }
                    for lane in [LaneView::Left, LaneView::Center, LaneView::Right] {
                        if lane != self.lane_view {
                            out.push(Target::ModuleLane(entry.slot, lane));
                        }
                    }
                    out.push(Target::ModuleLane(entry.slot, LaneView::Hidden));
                }
                Row::HiddenModule(slot) => {
                    for lane in [LaneView::Left, LaneView::Center, LaneView::Right] {
                        out.push(Target::ModuleLane(*slot, lane));
                    }
                }
            }
        }
        out
    }

    fn slider_target_at(
        &self,
        item: &SliderItem,
        card: Rect,
        compact: bool,
        x: f32,
        y: f32,
    ) -> Option<Target> {
        if !card.contains(x, y) {
            return None;
        }
        let parts = self.slider_parts(card, compact);
        if item.can_dec && parts.dec.contains(x, y) {
            return Some(Target::Step(item.id, -1));
        }
        if item.can_inc && parts.inc.contains(x, y) {
            return Some(Target::Step(item.id, 1));
        }
        let grab = Slider::new(
            parts.track,
            0.0,
            Color::TRANSPARENT,
            Color::TRANSPARENT,
            Color::TRANSPARENT,
        )
        .grab;
        if grab.contains(x, y) {
            return Some(Target::Slider(item.id));
        }
        None
    }

    /// Resolves which interactive target lies under `(x, y)`, respecting viewport clipping.
    pub(crate) fn target_at(&self, x: f32, y: f32) -> Option<Target> {
        if self.close_button().contains(x, y) {
            return Some(Target::Close);
        }
        if self.reset_button().is_some_and(|rect| rect.contains(x, y)) {
            return Some(Target::Reset);
        }
        for tab in Tab::ALL {
            if self.tab_rect(tab).contains(x, y) {
                return Some(Target::Tab(tab));
            }
        }
        if self.tab == Tab::Modules {
            for (view, rect) in self.lane_tab_rects() {
                if rect.contains(x, y) {
                    return Some(Target::LaneView(view));
                }
            }
            let (auto_plates, default_bare) = self.subbar_utility_rects();
            if auto_plates.is_some_and(|rect| rect.contains(x, y)) {
                return Some(Target::AutoPlates);
            }
            if default_bare.is_some_and(|rect| rect.contains(x, y)) {
                return Some(Target::DefaultBare);
            }
        }
        if !self.viewport.contains(x, y) {
            return None;
        }
        for (index, row) in self.rows.iter().enumerate() {
            let rect = self.row_rect(index);
            if !self.row_visible(rect) || !rect.contains(x, y) {
                continue;
            }
            match row {
                Row::Heading(_) | Row::Empty(_) => return None,
                Row::Toggle { id, .. } => return Some(Target::Toggle(*id)),
                Row::Slider(item) => return self.slider_target_at(item, rect, false, x, y),
                Row::SliderPair(left, right) => {
                    let (left_card, right_card) = self.pair_cells(rect);
                    return self
                        .slider_target_at(left, left_card, true, x, y)
                        .or_else(|| self.slider_target_at(right, right_card, true, x, y));
                }
                Row::ActiveModule(entry) => {
                    let parts = self.active_module_controls(rect);
                    if entry.can_join_prev && parts.join.contains(x, y) {
                        return Some(Target::ModuleGroup(entry.slot));
                    }
                    if parts.plate.contains(x, y) {
                        return Some(Target::ModulePlate(entry.slot));
                    }
                    if entry.index > 0 && parts.up.contains(x, y) {
                        return Some(Target::ModuleMove(entry.slot, -1));
                    }
                    if entry.index + 1 < entry.total && parts.down.contains(x, y) {
                        return Some(Target::ModuleMove(entry.slot, 1));
                    }
                    for (lane, button) in parts.lanes {
                        if lane != self.lane_view && button.contains(x, y) {
                            return Some(Target::ModuleLane(entry.slot, lane));
                        }
                    }
                    if parts.hide.contains(x, y) {
                        return Some(Target::ModuleLane(entry.slot, LaneView::Hidden));
                    }
                    return None;
                }
                Row::HiddenModule(slot) => {
                    for (lane, button) in self.hidden_module_buttons(rect) {
                        if button.contains(x, y) {
                            return Some(Target::ModuleLane(*slot, lane));
                        }
                    }
                    return None;
                }
            }
        }
        None
    }
}

struct SliderParts {
    icon: Rect,
    label: Rect,
    dec: Rect,
    track: Rect,
    inc: Rect,
    value: Rect,
}

struct ActiveModuleRects {
    join: Rect,
    plate: Rect,
    up: Rect,
    down: Rect,
    lane_group: Rect,
    lanes: [(LaneView, Rect); 3],
    hide: Rect,
}

#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub layout: &'a Layout,
    pub theme: &'a Theme,
    pub hover: Option<Target>,
    pub focus: Option<Target>,
    pub error: Option<&'a str>,
}

const fn viewport_clip(viewport: Rect) -> Clip {
    Clip {
        bounds: viewport,
        radii: CornerRadii::all(0.0),
    }
}

const fn clipped(mut shape: RoundedRect, clip: Clip) -> RoundedRect {
    shape.clip = Some(clip);
    shape
}

/// Composes one frame of the settings overlay.
pub(crate) fn compose(view: View<'_>) -> OverlayScene {
    let layout = view.layout;
    let colors = Colors::resolve(&view.theme.palette);
    let mut scene = OverlayScene::default();

    // Under the panel and before anything else: the shared scrim parts the centered panel from the
    // desktop behind it while letting live bar changes show through, so the panel needs no border.
    scene
        .shapes
        .push(Modal::backdrop(layout.surface, &view.theme.palette));
    scene.shapes.push(RoundedRect::new(
        layout.panel,
        CornerRadii::all(PANEL_RADIUS),
        colors.panel,
    ));

    draw_header(&mut scene, view, colors);
    draw_tabs(&mut scene, view, colors);
    if layout.tab == Tab::Modules {
        draw_modules_subbar(&mut scene, view, colors);
    }
    draw_body(&mut scene, view, colors);

    scene
}

fn draw_header(scene: &mut OverlayScene, view: View<'_>, colors: Colors) {
    let layout = view.layout;
    let header = layout.header_rect();
    let icon_box = Rect::new(
        header.x,
        header.y + (header.height - 20.0) * 0.5,
        20.0,
        20.0,
    );
    scene.icon_glyphs.push(OverlayIconGlyph {
        content: GLYPH_SETTINGS.to_owned(),
        visual_bounds: icon_box,
        style: TextStyle::new(FontStack::SYMBOLS, 18.0, colors.accent),
    });

    let title_x = icon_box.x + icon_box.width + 8.0;
    let close = layout.close_button();
    let right_limit = layout.reset_button().map_or(close.x, |rect| rect.x);
    let title_w = (right_limit - 10.0 - title_x).max(0.0);
    let (title_text, title_color) = match view.error {
        Some(error) => (format!("Settings · {error}"), colors.danger),
        None => ("Settings".to_owned(), colors.text),
    };
    scene.text.push(OverlayText {
        content: title_text,
        baseline: (title_x, header.text_baseline(15.0)),
        style: TextStyle::new(FontStack::UI, 15.0, title_color).with_weight(FontWeight::Semibold),
        constraint: Some(TextConstraint {
            maximum_width: title_w,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    });

    if let Some(reset) = layout.reset_button() {
        draw_pill_button(
            scene,
            reset,
            ACTION_PILL,
            "Reset",
            false,
            view.hover == Some(Target::Reset),
            view.focus == Some(Target::Reset),
            colors.card,
            colors,
            None,
        );
    }

    draw_circle_button(
        scene,
        close,
        control::DISMISS_GLYPH,
        view.hover == Some(Target::Close),
        view.focus == Some(Target::Close),
        colors.control.background,
        colors.control.hover,
        colors,
        None,
    );
}

fn draw_tabs(scene: &mut OverlayScene, view: View<'_>, colors: Colors) {
    let layout = view.layout;
    scene.shapes.push(RoundedRect::new(
        layout.tab_bar_rect(),
        CornerRadii::all(ROW_RADIUS),
        colors.card,
    ));

    for tab in Tab::ALL {
        let rect = layout.tab_rect(tab);
        let active = layout.tab == tab;
        let hovered = view.hover == Some(Target::Tab(tab));
        let focused = view.focus == Some(Target::Tab(tab));
        let fill = if active {
            colors.accent
        } else if hovered {
            colors.card_raised
        } else {
            Color::TRANSPARENT
        };
        let ink = if active {
            colors.on_accent
        } else if hovered {
            colors.text
        } else {
            colors.text_muted
        };
        if fill.alpha > 0.0 || focused {
            let mut shape = RoundedRect::new(rect, CornerRadii::all(8.0), fill);
            if focused {
                shape.border = Some(Border {
                    width: 2.0,
                    color: colors.accent,
                });
            }
            scene.shapes.push(shape);
        }

        // Draw Nerd Font icon and UI label separately so Pango never mixes fallback metrics.
        let icon_w = 16.0;
        let gap = 7.0;
        let label = tab.label();
        let text_w = label.chars().count() as f32 * 7.6;
        let pair_w = icon_w + gap + text_w;
        let start_x = rect.x + ((rect.width - pair_w) * 0.5).max(8.0);
        let icon_bounds = Rect::new(
            start_x,
            rect.y + (rect.height - icon_w) * 0.5,
            icon_w,
            icon_w,
        );
        scene.icon_glyphs.push(OverlayIconGlyph {
            content: tab.glyph().to_owned(),
            visual_bounds: icon_bounds,
            style: TextStyle::new(FontStack::SYMBOLS, 15.0, ink),
        });
        let label_x = icon_bounds.x + icon_bounds.width + gap;
        let label_max_w = (rect.x + rect.width - 8.0 - label_x).max(0.0);
        scene.text.push(OverlayText {
            content: label.to_owned(),
            baseline: (label_x, rect.text_baseline(13.0)),
            style: TextStyle::new(FontStack::UI, 13.0, ink).with_weight(FontWeight::Semibold),
            constraint: Some(TextConstraint {
                maximum_width: label_max_w,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        });
    }
}

fn draw_modules_subbar(scene: &mut OverlayScene, view: View<'_>, colors: Colors) {
    let layout = view.layout;
    for (lane_view, rect) in layout.lane_tab_rects() {
        let active = layout.lane_view == lane_view;
        let hovered = view.hover == Some(Target::LaneView(lane_view));
        let focused = view.focus == Some(Target::LaneView(lane_view));
        let label = layout.lane_pill_label(lane_view);
        draw_pill_button(
            scene,
            rect,
            LANE_PILL,
            &label,
            active,
            hovered,
            focused,
            colors.card,
            colors,
            None,
        );
    }

    let (auto_plates, default_bare) = layout.subbar_utility_rects();
    if let Some(rect) = auto_plates {
        draw_pill_button(
            scene,
            rect,
            LANE_PILL,
            "Auto groups",
            false,
            view.hover == Some(Target::AutoPlates),
            view.focus == Some(Target::AutoPlates),
            colors.card,
            colors,
            None,
        );
    }
    if let Some(rect) = default_bare {
        draw_pill_button(
            scene,
            rect,
            LANE_PILL,
            "Default bg",
            false,
            view.hover == Some(Target::DefaultBare),
            view.focus == Some(Target::DefaultBare),
            colors.card,
            colors,
            None,
        );
    }
}

fn draw_body(scene: &mut OverlayScene, view: View<'_>, colors: Colors) {
    let layout = view.layout;
    let viewport = layout.viewport;
    let clip = viewport_clip(viewport);

    for (index, row) in layout.rows.iter().enumerate() {
        let rect = layout.row_rect(index);
        if !layout.row_visible(rect) {
            continue;
        }
        match row {
            Row::Heading(title) => {
                scene.confined_text.push((
                    viewport,
                    OverlayText {
                        content: (*title).to_owned(),
                        baseline: (rect.x + 4.0, rect.y + rect.height - 5.0),
                        style: TextStyle::new(FontStack::UI, 12.0, colors.text_muted)
                            .with_weight(FontWeight::Semibold),
                        constraint: Some(TextConstraint {
                            maximum_width: (rect.width - 8.0).max(0.0),
                            maximum_lines: 1,
                            alignment: TextAlignment::Start,
                            overflow: TextOverflow::EndEllipsis,
                        }),
                        tints: Vec::new(),
                    },
                ));
            }
            Row::Toggle {
                id,
                glyph,
                title,
                subtitle,
                on,
            } => {
                let target = Target::Toggle(*id);
                let hovered = view.hover == Some(target);
                let focused = view.focus == Some(target);
                let fill = if hovered {
                    colors.card_raised
                } else {
                    colors.card
                };
                let mut card = clipped(
                    RoundedRect::new(rect, CornerRadii::all(ROW_RADIUS), fill),
                    clip,
                );
                if focused {
                    card.border = Some(Border {
                        width: 2.0,
                        color: colors.accent,
                    });
                }
                scene.shapes.push(card);

                let badge = Rect::new(
                    rect.x + ROW_INSET,
                    rect.y + (rect.height - 34.0) * 0.5,
                    34.0,
                    34.0,
                );
                scene.shapes.push(clipped(
                    RoundedRect::new(
                        badge,
                        CornerRadii::all(10.0),
                        if *on { colors.accent } else { colors.panel },
                    ),
                    clip,
                ));
                scene.clipped_icon_glyphs.push((
                    viewport,
                    OverlayRotatedIconGlyph::new(
                        OverlayIconGlyph {
                            content: (*glyph).to_owned(),
                            visual_bounds: badge,
                            style: TextStyle::new(
                                FontStack::SYMBOLS,
                                17.0,
                                if *on {
                                    colors.on_accent
                                } else {
                                    colors.text_muted
                                },
                            ),
                        },
                        0.0,
                    ),
                ));

                let switch_bounds = layout.toggle_switch_rect(rect);
                let switch = ToggleSwitch::new(
                    switch_bounds,
                    *on,
                    colors.accent,
                    colors.slider_track,
                    colors.on_accent,
                    colors.text_muted,
                );
                scene.shapes.push(clipped(switch.track, clip));
                scene.shapes.push(clipped(switch.thumb, clip));

                let text_x = badge.x + badge.width + 12.0;
                let text_w = (switch_bounds.x - 12.0 - text_x).max(0.0);
                scene.confined_text.push((
                    viewport,
                    OverlayText {
                        content: (*title).to_owned(),
                        baseline: (text_x, rect.y + 23.0),
                        style: TextStyle::new(FontStack::UI, 14.0, colors.text)
                            .with_weight(FontWeight::Semibold),
                        constraint: Some(TextConstraint {
                            maximum_width: text_w,
                            maximum_lines: 1,
                            alignment: TextAlignment::Start,
                            overflow: TextOverflow::EndEllipsis,
                        }),
                        tints: Vec::new(),
                    },
                ));
                scene.confined_text.push((
                    viewport,
                    OverlayText {
                        content: subtitle.clone(),
                        baseline: (text_x, rect.y + 42.0),
                        style: TextStyle::new(FontStack::UI, 12.0, colors.text_muted),
                        constraint: Some(TextConstraint {
                            maximum_width: text_w,
                            maximum_lines: 1,
                            alignment: TextAlignment::Start,
                            overflow: TextOverflow::EndEllipsis,
                        }),
                        tints: Vec::new(),
                    },
                ));
            }
            Row::Slider(item) => {
                draw_slider_card(scene, item, rect, false, view, colors, viewport);
            }
            Row::SliderPair(left, right) => {
                let (left_card, right_card) = layout.pair_cells(rect);
                draw_slider_card(scene, left, left_card, true, view, colors, viewport);
                draw_slider_card(scene, right, right_card, true, view, colors, viewport);
            }
            Row::ActiveModule(entry) => {
                draw_active_module_row(scene, *entry, rect, view, colors, viewport);
            }
            Row::HiddenModule(slot) => {
                draw_hidden_module_row(scene, *slot, rect, view, colors, viewport);
            }
            Row::Empty(message) => {
                scene.shapes.push(clipped(
                    RoundedRect::new(rect, CornerRadii::all(ROW_RADIUS), colors.card),
                    clip,
                ));
                scene.confined_text.push((
                    viewport,
                    OverlayText {
                        content: (*message).to_owned(),
                        baseline: (rect.x + ROW_INSET, rect.text_baseline(13.0)),
                        style: TextStyle::new(FontStack::UI, 13.0, colors.text_muted),
                        constraint: Some(TextConstraint {
                            maximum_width: (rect.width - ROW_INSET * 2.0).max(0.0),
                            maximum_lines: 1,
                            alignment: TextAlignment::Center,
                            overflow: TextOverflow::EndEllipsis,
                        }),
                        tints: Vec::new(),
                    },
                ));
            }
        }
    }

    // Subtle scrollbar thumb when content overflows.
    if layout.max_scroll > 0 && !layout.rows.is_empty() {
        let total = layout.rows.len() as f32;
        let visible_share =
            ((layout.rows.len() - layout.max_scroll) as f32 / total).clamp(0.15, 1.0);
        let thumb_h = (viewport.height * visible_share).max(24.0);
        let travel = (viewport.height - thumb_h).max(0.0);
        let progress = layout.scroll as f32 / layout.max_scroll as f32;
        let thumb = Rect::new(
            layout.panel.x + layout.panel.width - 7.0,
            viewport.y + travel * progress,
            3.0,
            thumb_h,
        );
        scene.shapes.push(RoundedRect::new(
            thumb,
            CornerRadii::all(1.5),
            colors.scrollbar,
        ));
    }
}

fn draw_slider_card(
    scene: &mut OverlayScene,
    item: &SliderItem,
    card_rect: Rect,
    compact: bool,
    view: View<'_>,
    colors: Colors,
    viewport: Rect,
) {
    let clip = viewport_clip(viewport);
    let target = Target::Slider(item.id);
    let hovered = view.hover == Some(target);
    let focused = view.focus == Some(target);
    let mut card = clipped(
        RoundedRect::new(card_rect, CornerRadii::all(ROW_RADIUS), colors.card),
        clip,
    );
    if focused {
        card.border = Some(Border {
            width: 2.0,
            color: colors.accent,
        });
    }
    scene.shapes.push(card);

    let parts = view.layout.slider_parts(card_rect, compact);
    let icon_size = if compact { 14.0 } else { 15.0 };
    let label_size = if compact { 12.5 } else { 13.0 };
    let value_size = if compact { 11.5 } else { 12.0 };

    scene.clipped_icon_glyphs.push((
        viewport,
        OverlayRotatedIconGlyph::new(
            OverlayIconGlyph {
                content: item.glyph.to_owned(),
                visual_bounds: parts.icon,
                style: TextStyle::new(FontStack::SYMBOLS, icon_size, colors.text_muted),
            },
            0.0,
        ),
    ));

    scene.confined_text.push((
        viewport,
        OverlayText {
            content: item.label.to_owned(),
            baseline: (parts.label.x, parts.label.text_baseline(label_size)),
            style: TextStyle::new(FontStack::UI, label_size, colors.text)
                .with_weight(FontWeight::Semibold),
            constraint: Some(TextConstraint {
                maximum_width: parts.label.width,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        },
    ));

    draw_step_button(
        scene,
        parts.dec,
        GLYPH_MINUS,
        item.can_dec,
        view.hover == Some(Target::Step(item.id, -1)),
        colors,
        viewport,
    );

    // Match Control Center's slider look: accent fill, panel-ground knob with accent ring.
    let knob_fill = if hovered || focused {
        colors.hover
    } else {
        colors.panel
    };
    let slider = Slider::new(
        parts.track,
        item.ratio,
        colors.slider_track,
        colors.accent,
        knob_fill,
    );
    scene.shapes.push(clipped(slider.track, clip));
    if slider.fill.bounds.width > 0.0 {
        scene.shapes.push(clipped(slider.fill, clip));
    }
    let mut handle = clipped(slider.handle, clip);
    handle.border = Some(Border {
        width: if hovered || focused { 2.0 } else { 1.5 },
        color: colors.accent,
    });
    scene.shapes.push(handle);

    draw_step_button(
        scene,
        parts.inc,
        GLYPH_PLUS,
        item.can_inc,
        view.hover == Some(Target::Step(item.id, 1)),
        colors,
        viewport,
    );

    scene.confined_text.push((
        viewport,
        OverlayText {
            content: item.value_text.clone(),
            baseline: (parts.value.x, parts.value.text_baseline(value_size)),
            style: TextStyle::new(FontStack::UI, value_size, colors.text_muted)
                .with_weight(FontWeight::Semibold),
            constraint: Some(TextConstraint {
                maximum_width: parts.value.width,
                maximum_lines: 1,
                alignment: TextAlignment::End,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        },
    ));
}

fn draw_active_module_row(
    scene: &mut OverlayScene,
    entry: LaneEntry,
    rect: Rect,
    view: View<'_>,
    colors: Colors,
    viewport: Rect,
) {
    let clip = viewport_clip(viewport);
    scene.shapes.push(clipped(
        RoundedRect::new(rect, CornerRadii::all(ROW_RADIUS), colors.card),
        clip,
    ));

    // Accent strip visually connects consecutive modules sharing one bar plate.
    if entry.joined_with_prev || entry.joined_with_next {
        let bar_y = if entry.joined_with_prev {
            rect.y
        } else {
            rect.y + 8.0
        };
        let bar_end = if entry.joined_with_next {
            rect.y + rect.height
        } else {
            rect.y + rect.height - 8.0
        };
        scene.shapes.push(clipped(
            RoundedRect::new(
                Rect::new(rect.x + 3.0, bar_y, 3.0, (bar_end - bar_y).max(0.0)),
                CornerRadii::all(1.5),
                colors.accent,
            ),
            clip,
        ));
    }

    let meta = slot_meta(entry.slot);
    let icon_bounds = Rect::new(
        rect.x + ROW_INSET + 2.0,
        rect.y + (rect.height - 20.0) * 0.5,
        20.0,
        20.0,
    );
    scene.clipped_icon_glyphs.push((
        viewport,
        OverlayRotatedIconGlyph::new(
            OverlayIconGlyph {
                content: meta.glyph.to_owned(),
                visual_bounds: icon_bounds,
                style: TextStyle::new(
                    FontStack::SYMBOLS,
                    17.0,
                    if entry.plated {
                        colors.accent
                    } else {
                        colors.text_muted
                    },
                ),
            },
            0.0,
        ),
    ));

    let parts = view.layout.active_module_controls(rect);
    let text_x = icon_bounds.x + icon_bounds.width + 10.0;
    let controls_left = if entry.can_join_prev {
        parts.join.x
    } else {
        parts.plate.x
    };
    let text_w = (controls_left - 10.0 - text_x).max(0.0);
    let subtitle = if !entry.plated {
        "No background"
    } else if matches!(entry.slot, Slot::Fixed(ModuleId::Workspaces)) {
        "Own island"
    } else if entry.joined_with_prev || entry.joined_with_next {
        "Grouped"
    } else {
        "Separate"
    };

    scene.confined_text.push((
        viewport,
        OverlayText {
            content: meta.label.to_owned(),
            baseline: (text_x, rect.y + 22.0),
            style: TextStyle::new(FontStack::UI, 13.5, colors.text)
                .with_weight(FontWeight::Semibold),
            constraint: Some(TextConstraint {
                maximum_width: text_w,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        },
    ));
    scene.confined_text.push((
        viewport,
        OverlayText {
            content: subtitle.to_owned(),
            baseline: (text_x, rect.y + 39.0),
            style: TextStyle::new(FontStack::UI, 11.0, colors.text_muted),
            constraint: Some(TextConstraint {
                maximum_width: text_w,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        },
    ));

    // Join / Joined pill — shown only when joining onto the previous plated module is valid.
    if entry.can_join_prev {
        let label = if entry.joined_with_prev {
            "Joined"
        } else {
            "Join"
        };
        draw_pill_button(
            scene,
            parts.join,
            ACTION_PILL,
            label,
            entry.joined_with_prev,
            view.hover == Some(Target::ModuleGroup(entry.slot)),
            view.focus == Some(Target::ModuleGroup(entry.slot)),
            colors.panel,
            colors,
            Some(viewport),
        );
    }

    // Bg / No bg toggle pill.
    let plate_label = if entry.plated { "Bg" } else { "No bg" };
    draw_pill_button(
        scene,
        parts.plate,
        ACTION_PILL,
        plate_label,
        entry.plated,
        view.hover == Some(Target::ModulePlate(entry.slot)),
        view.focus == Some(Target::ModulePlate(entry.slot)),
        colors.panel,
        colors,
        Some(viewport),
    );

    // Reorder Up / Down in a fixed vertical column.
    draw_optional_circle_button(
        scene,
        parts.up,
        GLYPH_UP,
        entry.index > 0,
        view.hover == Some(Target::ModuleMove(entry.slot, -1)),
        view.focus == Some(Target::ModuleMove(entry.slot, -1)),
        colors,
        viewport,
    );
    draw_optional_circle_button(
        scene,
        parts.down,
        GLYPH_DOWN,
        entry.index + 1 < entry.total,
        view.hover == Some(Target::ModuleMove(entry.slot, 1)),
        view.focus == Some(Target::ModuleMove(entry.slot, 1)),
        colors,
        viewport,
    );

    // Recessed segmented [L | C | R] switcher.
    scene
        .shapes
        .push(clipped(pill::capsule(parts.lane_group, colors.panel), clip));
    for (lane, cell) in parts.lanes {
        let active = lane == view.layout.lane_view;
        let target = Target::ModuleLane(entry.slot, lane);
        let hovered = !active && view.hover == Some(target);
        let focused = !active && view.focus == Some(target);
        let fill = if active {
            colors.accent
        } else if hovered {
            colors.card_raised
        } else {
            Color::TRANSPARENT
        };
        let ink = if active {
            colors.on_accent
        } else if hovered {
            colors.text
        } else {
            colors.text_muted
        };
        if fill.alpha > 0.0 || focused {
            let mut seg = clipped(pill::capsule(cell, fill), clip);
            if focused {
                seg.border = Some(Border {
                    width: 1.5,
                    color: colors.accent,
                });
            }
            scene.shapes.push(seg);
        }
        scene.confined_text.push((
            viewport,
            OverlayText {
                content: lane.short_label().to_owned(),
                baseline: (cell.x, cell.text_baseline(11.0)),
                style: TextStyle::new(FontStack::UI, 11.0, ink).with_weight(FontWeight::Semibold),
                constraint: Some(TextConstraint {
                    maximum_width: cell.width,
                    maximum_lines: 1,
                    alignment: TextAlignment::Center,
                    overflow: TextOverflow::EndEllipsis,
                }),
                tints: Vec::new(),
            },
        ));
    }

    // Hide button on recessed ground, highlighting in danger tone on hover/focus.
    draw_circle_button(
        scene,
        parts.hide,
        control::DISMISS_GLYPH,
        view.hover == Some(Target::ModuleLane(entry.slot, LaneView::Hidden)),
        view.focus == Some(Target::ModuleLane(entry.slot, LaneView::Hidden)),
        colors.panel,
        colors.danger,
        colors,
        Some(viewport),
    );
}

fn draw_hidden_module_row(
    scene: &mut OverlayScene,
    slot: Slot,
    rect: Rect,
    view: View<'_>,
    colors: Colors,
    viewport: Rect,
) {
    let clip = viewport_clip(viewport);
    scene.shapes.push(clipped(
        RoundedRect::new(rect, CornerRadii::all(ROW_RADIUS), colors.card),
        clip,
    ));

    let meta = slot_meta(slot);
    let icon_bounds = Rect::new(
        rect.x + ROW_INSET,
        rect.y + (rect.height - 20.0) * 0.5,
        20.0,
        20.0,
    );
    scene.clipped_icon_glyphs.push((
        viewport,
        OverlayRotatedIconGlyph::new(
            OverlayIconGlyph {
                content: meta.glyph.to_owned(),
                visual_bounds: icon_bounds,
                style: TextStyle::new(FontStack::SYMBOLS, 16.0, colors.text_muted),
            },
            0.0,
        ),
    ));

    let buttons = view.layout.hidden_module_buttons(rect);
    let text_x = icon_bounds.x + icon_bounds.width + 10.0;
    let text_w = (buttons[0].1.x - 10.0 - text_x).max(0.0);
    scene.confined_text.push((
        viewport,
        OverlayText {
            content: meta.label.to_owned(),
            baseline: (text_x, rect.text_baseline(13.5)),
            style: TextStyle::new(FontStack::UI, 13.5, colors.text)
                .with_weight(FontWeight::Semibold),
            constraint: Some(TextConstraint {
                maximum_width: text_w,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        },
    ));

    for (lane, button) in buttons {
        let label = format!("+ {}", lane.label());
        let target = Target::ModuleLane(slot, lane);
        draw_pill_button(
            scene,
            button,
            ACTION_PILL,
            &label,
            false,
            view.hover == Some(target),
            view.focus == Some(target),
            colors.panel,
            colors,
            Some(viewport),
        );
    }
}

fn draw_step_button(
    scene: &mut OverlayScene,
    bounds: Rect,
    glyph: &str,
    enabled: bool,
    hovered: bool,
    colors: Colors,
    viewport: Rect,
) {
    draw_optional_circle_button(
        scene, bounds, glyph, enabled, hovered, false, colors, viewport,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_optional_circle_button(
    scene: &mut OverlayScene,
    bounds: Rect,
    glyph: &str,
    enabled: bool,
    hovered: bool,
    focused: bool,
    colors: Colors,
    viewport: Rect,
) {
    let clip = viewport_clip(viewport);
    let lit = enabled && (hovered || focused);
    let fill = if !enabled {
        colors.panel.multiplied_alpha(0.45)
    } else if lit {
        colors.control.hover
    } else {
        colors.panel
    };
    let ink = if !enabled {
        colors.text_muted.multiplied_alpha(0.35)
    } else {
        colors.control.mark(lit)
    };
    let mut shape = clipped(control::circle(bounds, fill), clip);
    if enabled && focused {
        shape.border = Some(Border {
            width: 2.0,
            color: colors.accent,
        });
    }
    scene.shapes.push(shape);
    scene.clipped_icon_glyphs.push((
        viewport,
        OverlayRotatedIconGlyph::new(
            OverlayIconGlyph {
                content: glyph.to_owned(),
                visual_bounds: bounds,
                style: TextStyle::new(FontStack::SYMBOLS, control::GLYPH_SIZE, ink),
            },
            0.0,
        ),
    ));
}

#[allow(clippy::too_many_arguments)]
fn draw_circle_button(
    scene: &mut OverlayScene,
    bounds: Rect,
    glyph: &str,
    hovered: bool,
    focused: bool,
    rest_fill: Color,
    hover_fill: Color,
    colors: Colors,
    viewport: Option<Rect>,
) {
    let lit = hovered || focused;
    let fill = if lit { hover_fill } else { rest_fill };
    let ink = if lit {
        colors.on_accent
    } else {
        colors.control.ink
    };
    let mut shape = control::circle(bounds, fill);
    if focused {
        shape.border = Some(Border {
            width: 2.0,
            color: colors.accent,
        });
    }
    let icon = OverlayIconGlyph {
        content: glyph.to_owned(),
        visual_bounds: bounds,
        style: TextStyle::new(FontStack::SYMBOLS, control::GLYPH_SIZE, ink),
    };
    if let Some(vp) = viewport {
        scene.shapes.push(clipped(shape, viewport_clip(vp)));
        scene
            .clipped_icon_glyphs
            .push((vp, OverlayRotatedIconGlyph::new(icon, 0.0)));
    } else {
        scene.shapes.push(shape);
        scene.icon_glyphs.push(icon);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_button(
    scene: &mut OverlayScene,
    bounds: Rect,
    metrics: Pill,
    label: &str,
    active: bool,
    hovered: bool,
    focused: bool,
    rest_fill: Color,
    colors: Colors,
    viewport: Option<Rect>,
) {
    let fill = if active {
        colors.accent
    } else if hovered {
        colors.card_raised
    } else {
        rest_fill
    };
    let ink = if active {
        colors.on_accent
    } else if hovered {
        colors.text
    } else {
        colors.text_muted
    };
    let mut shape = pill::capsule(bounds, fill);
    if focused {
        shape.border = Some(Border {
            width: 2.0,
            color: colors.accent,
        });
    }
    let label_box = metrics.label_box(bounds);
    let text = OverlayText {
        content: label.to_owned(),
        baseline: (label_box.x, bounds.text_baseline(11.5)),
        style: TextStyle::new(FontStack::UI, 11.5, ink).with_weight(FontWeight::Semibold),
        constraint: Some(TextConstraint {
            maximum_width: label_box.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    };
    if let Some(vp) = viewport {
        scene.shapes.push(clipped(shape, viewport_clip(vp)));
        scene.confined_text.push((vp, text));
    } else {
        scene.shapes.push(shape);
        scene.text.push(text);
    }
}

/// Helper used by tests and layout checks to verify slider handle bounds stay inside the card.
#[cfg(test)]
pub(crate) const fn slider_handle_size() -> f32 {
    crate::shared::ui::slider::HANDLE_SIZE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::bar::config::BarConfig;
    use crate::features::lockscreen::config::SessionConfig;

    #[test]
    fn settings_panel_stands_on_the_shared_backdrop_without_an_outline() {
        let model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let layout = Layout::compute(1920, 1080, &model, 0);
        assert!(
            layout.panel.y >= TOP_CLEARANCE,
            "panel top {} overlapped bar strip",
            layout.panel.y
        );
        let scene = compose(View {
            layout: &layout,
            theme: &Theme::DEFAULT,
            hover: None,
            focus: None,
            error: None,
        });
        assert_eq!(
            scene.shapes[0],
            Modal::backdrop(Rect::new(0.0, 0.0, 1920.0, 1080.0), &Theme::DEFAULT.palette)
        );
        assert_eq!(scene.shapes[1].bounds, layout.panel);
        assert_eq!(scene.shapes[1].border, None);
        assert!(slider_handle_size() > 0.0);
    }

    #[test]
    fn every_tab_and_lane_composes_without_panics_and_hit_tests_cleanly() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        for tab in Tab::ALL {
            model.tab = tab;
            let layout = Layout::compute(1920, 1080, &model, 0);
            let close = layout.close_button();
            assert_eq!(
                layout.target_at(close.x + close.width * 0.5, close.y + close.height * 0.5),
                Some(Target::Close)
            );
            // Reset stays hidden until the active tab is actually modified.
            assert!(layout.reset_button().is_none());
            for target_tab in Tab::ALL {
                let rect = layout.tab_rect(target_tab);
                assert_eq!(
                    layout.target_at(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5),
                    Some(Target::Tab(target_tab))
                );
            }
            let scene = compose(View {
                layout: &layout,
                theme: &Theme::DEFAULT,
                hover: None,
                focus: None,
                error: None,
            });
            assert!(!scene.shapes.is_empty());
            // Tab icons are emitted via dedicated symbol glyphs, never mixed inside UI text.
            for tab_item in Tab::ALL {
                assert!(
                    scene
                        .icon_glyphs
                        .iter()
                        .any(|glyph| glyph.content == tab_item.glyph()
                            && glyph.style.font_stack == FontStack::SYMBOLS)
                );
            }
        }

        // Modifying a tab surfaces the Reset pill cleanly.
        model.tab = Tab::Bar;
        model.set_metric(BarMetric::MarginTop, 20);
        let modified = Layout::compute(1920, 1080, &model, 0);
        let reset = modified
            .reset_button()
            .expect("reset appears when modified");
        assert_eq!(
            modified.target_at(reset.x + reset.width * 0.5, reset.y + reset.height * 0.5),
            Some(Target::Reset)
        );

        // Check Hidden lane view too.
        model.tab = Tab::Modules;
        model.lane_view = LaneView::Hidden;
        let layout = Layout::compute(1920, 1080, &model, 0);
        let scene = compose(View {
            layout: &layout,
            theme: &Theme::DEFAULT,
            hover: None,
            focus: None,
            error: None,
        });
        assert!(!scene.confined_text.is_empty());
    }

    #[test]
    fn session_tab_omits_quick_presets_and_hides_timeout_slider_when_disabled() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        model.tab = Tab::Session;
        let enabled_rows = rows_for(&model);
        assert!(
            enabled_rows
                .iter()
                .any(|row| matches!(row, Row::Slider(item) if item.id == SliderId::IdleMinutes))
        );
        assert_eq!(enabled_rows.len(), 4);

        model.toggle_idle_lock();
        let disabled_rows = rows_for(&model);
        assert!(
            !disabled_rows
                .iter()
                .any(|row| matches!(row, Row::Slider(item) if item.id == SliderId::IdleMinutes))
        );
        assert_eq!(disabled_rows.len(), 3);
    }

    #[test]
    fn paired_margin_sliders_hit_test_and_map_drag_positions_independently() {
        let model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let layout = Layout::compute(1920, 1080, &model, 0);
        let pair_index = layout
            .rows
            .iter()
            .position(|row| {
                matches!(
                    row,
                    Row::SliderPair(left, right)
                        if left.id == SliderId::Bar(BarMetric::MarginTop)
                            && right.id == SliderId::Bar(BarMetric::MarginBottom)
                )
            })
            .expect("margin top/bottom pair");
        let row_rect = layout.row_rect(pair_index);
        let (left_card, right_card) = layout.pair_cells(row_rect);
        let left_parts = layout.slider_parts(left_card, true);
        let right_parts = layout.slider_parts(right_card, true);

        assert!(left_parts.track.width >= 80.0);
        assert!(right_parts.track.width >= 80.0);
        assert_eq!(
            layout.target_at(
                left_parts.track.x + left_parts.track.width * 0.5,
                left_parts.track.y + left_parts.track.height * 0.5,
            ),
            Some(Target::Slider(SliderId::Bar(BarMetric::MarginTop)))
        );
        assert_eq!(
            layout.target_at(
                right_parts.inc.x + right_parts.inc.width * 0.5,
                right_parts.inc.y + right_parts.inc.height * 0.5,
            ),
            Some(Target::Step(SliderId::Bar(BarMetric::MarginBottom), 1))
        );
        assert_eq!(
            layout.slider_value_at(
                SliderId::Bar(BarMetric::MarginTop),
                left_parts.track.x + left_parts.track.width
            ),
            Some(BarMetric::MarginTop.max())
        );
    }

    #[test]
    fn modules_subbar_utility_pills_never_overlap_lane_pills() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        model.tab = Tab::Modules;
        model.lane_view = LaneView::Left;
        model.toggle_group_with_previous(
            super::super::model::Lane::Left,
            Slot::Fixed(ModuleId::Ram),
        );
        model.toggle_slot_plate(Slot::Fixed(ModuleId::Clock));

        for width in [1920, 700, 480] {
            let layout = Layout::compute(width, 1080, &model, 0);
            let lane_end = layout
                .lane_tab_rects()
                .last()
                .map_or(0.0, |(_, rect)| rect.x + rect.width);
            let (auto_groups, default_bg) = layout.subbar_utility_rects();
            if let Some(rect) = auto_groups {
                assert!(
                    rect.x >= lane_end,
                    "auto groups overlapped lane pills at {width}"
                );
            }
            if let Some(rect) = default_bg {
                assert!(
                    rect.x >= lane_end,
                    "default bg overlapped lane pills at {width}"
                );
            }
        }
    }

    #[test]
    fn settings_scene_composes_cleanly_on_every_built_in_palette() {
        let model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let layout = Layout::compute(1920, 1080, &model, 0);
        for entry in crate::theme::Catalogue::built_in().themes() {
            let theme = entry.theme();
            let scene = compose(View {
                layout: &layout,
                theme: &theme,
                hover: Some(Target::Tab(Tab::Modules)),
                focus: Some(Target::Toggle(ToggleId::BarBackground)),
                error: None,
            });
            assert!(!scene.shapes.is_empty(), "{}", entry.key());
            assert!(!scene.text.is_empty(), "{}", entry.key());
        }
    }

    #[test]
    fn panel_top_stays_anchored_while_only_bottom_grows_and_shrinks() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let baseline = Layout::compute(1920, 1080, &model, 0).panel;

        let mut seen_different_height = false;
        for tab in Tab::ALL {
            model.tab = tab;
            if tab == Tab::Modules {
                for view in LaneView::ALL {
                    model.lane_view = view;
                    let panel = Layout::compute(1920, 1080, &model, 0).panel;
                    assert_eq!(panel.y, baseline.y, "{tab:?}/{view:?} shifted top edge");
                    assert_eq!(panel.x, baseline.x, "{tab:?}/{view:?} shifted left edge");
                    if (panel.height - baseline.height).abs() > 1.0 {
                        seen_different_height = true;
                    }
                }
            } else {
                let panel = Layout::compute(1920, 1080, &model, 0).panel;
                assert_eq!(panel.y, baseline.y, "{tab:?} shifted top edge");
                assert_eq!(panel.x, baseline.x, "{tab:?} shifted left edge");
                if (panel.height - baseline.height).abs() > 1.0 {
                    seen_different_height = true;
                }
            }
        }
        assert!(
            seen_different_height,
            "expected tabs to vary height while sharing one fixed top anchor"
        );
    }
}
