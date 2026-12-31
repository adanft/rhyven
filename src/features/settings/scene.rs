//! Pure layout, hit-testing, and scene composition for the live settings overlay.
//!
//! Draws a centered floating panel over Rhyven's shared `Modal::backdrop` scrim so live
//! configuration updates remain visible behind the wash while the panel stands clearly apart from
//! underlying windows. Reuses Rhyven's shared `ToggleSwitch`, `Slider`, `Pill`, `control::circle`,
//! `RowGeometry`, and Nerd Font symbols.

use super::model::{
    BarMetric, LaneEntry, LaneView, MIN_IDLE_MINUTES, SettingsModel, Tab, format_idle_minutes,
    idle_minutes_to_ratio, ratio_to_idle_minutes, role_meta, slot_meta,
};
use crate::features::bar::config::Slot;
use crate::features::bar::model::ModuleId;
use crate::features::lockscreen::config::MAX_IDLE_MINUTES;
use crate::platform::default_apps::Role;
use crate::platform::gio::App;
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayRotatedIconGlyph,
    OverlayScene, OverlayText, editor,
};
use crate::shared::i18n::{Language, format_locks_after, tr};
use crate::shared::ui::role;
use crate::shared::ui::slider::TRACK_HEIGHT;
use crate::shared::ui::{
    Border, Clip, Color, ControlColors, CornerRadii, Field, FieldLead, FontStack, FontWeight,
    Modal, Pill, Rect, RoundedRect, RowGeometry, Slider, TextAlignment, TextConstraint,
    TextOverflow, TextStyle, ToggleSwitch, control, field, pill,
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
const FONT_SEARCH_HEIGHT: f32 = field::HEIGHT;
const SECTION_GAP: f32 = 10.0;
const ROW_GAP: f32 = 6.0;
const ROW_RADIUS: f32 = 12.0;

const HEADING_HEIGHT: f32 = 24.0;
const TOGGLE_ROW_HEIGHT: f32 = 58.0;
const SLIDER_ROW_HEIGHT: f32 = 48.0;
const FONT_ROW_HEIGHT: f32 = 42.0;
const MODULE_ROW_HEIGHT: f32 = 54.0;
const HIDDEN_ROW_HEIGHT: f32 = 48.0;
const ROLE_ROW_HEIGHT: f32 = 46.0;
const APP_ICON: f32 = 22.0;
const EMPTY_ROW_HEIGHT: f32 = 56.0;

const ROW_INSET: f32 = 12.0;
const PAIR_INSET: f32 = 10.0;
const SWITCH_WIDTH: f32 = 44.0;
const SWITCH_HEIGHT: f32 = 24.0;
const HEADER_CLOSE_SIZE: f32 = 26.0;
const CONTROL_SIZE: f32 = control::SIZE;
const STEP_SIZE: f32 = 22.0;
const CONTROL_GAP: f32 = 6.0;
const SLIDER_LABEL_WIDTH: f32 = 158.0;
const SLIDER_VALUE_WIDTH: f32 = 64.0;
const PAIR_LABEL_WIDTH: f32 = 64.0;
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
const GLYPH_LANGUAGE: &str = "\u{f05ca}";
const GLYPH_FONT: &str = "\u{f06d6}";
const GLYPH_APP: &str = "\u{f08c6}";
const GLYPH_CHECK: &str = "\u{f012c}";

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
    Language(Language),
    FontDefault,
    FontSearch,
    FontSearchClear,
    FontOption(usize),
    LaneView(LaneView),
    AutoPlates,
    DefaultBare,
    Toggle(ToggleId),
    Slider(SliderId),
    Step(SliderId, i32),
    ModuleMove(Slot, isize),
    ModuleGroup(Slot),
    ModulePlate(Slot),
    MediaMode,
    ModuleLane(Slot, LaneView),
    Role(Role),
    /// One of the applications of the open role, by its place among them.
    App(usize),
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
    FontOption {
        family: Option<String>,
        active: bool,
    },
    ActiveModule(LaneEntry),
    HiddenModule(Slot),
    Role {
        role: Role,
        app: Option<App>,
        open: bool,
    },
    App {
        place: usize,
        app: App,
        active: bool,
    },
    Empty(&'static str),
}

impl Row {
    const fn height(&self) -> f32 {
        match self {
            Self::Heading(_) => HEADING_HEIGHT,
            Self::Toggle { .. } => TOGGLE_ROW_HEIGHT,
            Self::Slider(_) | Self::SliderPair(_, _) => SLIDER_ROW_HEIGHT,
            Self::FontOption { .. } | Self::App { .. } => FONT_ROW_HEIGHT,
            Self::Role { .. } => ROLE_ROW_HEIGHT,
            Self::ActiveModule(_) => MODULE_ROW_HEIGHT,
            Self::HiddenModule(_) => HIDDEN_ROW_HEIGHT,
            Self::Empty(_) => EMPTY_ROW_HEIGHT,
        }
    }
}

/// Builds the ordered scrollable row list for the currently active tab.
pub(crate) fn rows_for(model: &SettingsModel) -> Vec<Row> {
    let lang = model.language();
    match model.tab {
        Tab::General => {
            let (include_default, families) = model.filtered_fonts();
            let active = model.session.font_family();
            let mut rows = Vec::with_capacity(families.len() + usize::from(include_default));
            if include_default {
                rows.push(Row::FontOption {
                    family: None,
                    active: active.is_none(),
                });
            }
            for family in families {
                let is_active = active.is_some_and(|current| current.eq_ignore_ascii_case(family));
                rows.push(Row::FontOption {
                    family: Some(family.clone()),
                    active: is_active,
                });
            }
            if rows.is_empty() {
                rows.push(Row::Empty(tr(lang, "No matching fonts")));
            }
            rows
        }
        Tab::Bar => {
            let mut rows = Vec::with_capacity(16);
            rows.push(Row::Heading(tr(lang, "Appearance")));
            rows.push(Row::Toggle {
                id: ToggleId::BarBackground,
                glyph: GLYPH_BACKGROUND,
                title: tr(lang, "Bar background"),
                subtitle: tr(
                    lang,
                    if model.bar.shape.ground {
                        "Solid bar behind module groups"
                    } else {
                        "Floating islands over wallpaper"
                    },
                )
                .to_owned(),
                on: model.bar.shape.ground,
            });
            rows.push(Row::Slider(bar_slider(model, BarMetric::Rounded)));

            rows.push(Row::Heading(tr(lang, "Outer margin")));
            for (left, right) in BarMetric::MARGIN_PAIRS {
                rows.push(Row::SliderPair(
                    bar_slider(model, left),
                    bar_slider(model, right),
                ));
            }

            rows.push(Row::Heading(tr(lang, "Inner padding")));
            for (left, right) in BarMetric::PADDING_PAIRS {
                rows.push(Row::SliderPair(
                    bar_slider(model, left),
                    bar_slider(model, right),
                ));
            }

            rows.push(Row::Heading(tr(lang, "Spacing")));
            for metric in BarMetric::SPACING {
                rows.push(Row::Slider(bar_slider(model, metric)));
            }
            rows
        }
        Tab::Modules => match model.lane_view.lane() {
            Some(lane) => {
                let entries = model.lane_entries(lane);
                if entries.is_empty() {
                    vec![Row::Empty(tr(
                        lang,
                        "No modules here. Add one from Hidden or move from another lane.",
                    ))]
                } else {
                    entries.into_iter().map(Row::ActiveModule).collect()
                }
            }
            None => {
                let hidden = model.hidden_slots();
                if hidden.is_empty() {
                    vec![Row::Empty(tr(
                        lang,
                        "All bar modules are currently visible.",
                    ))]
                } else {
                    hidden.into_iter().map(Row::HiddenModule).collect()
                }
            }
        },
        Tab::Session => {
            let idle = model.session.idle_lock_minutes();
            let mut rows = vec![
                Row::Heading(tr(lang, "Lock screen")),
                Row::Toggle {
                    id: ToggleId::LockBeforeSuspend,
                    glyph: GLYPH_SUSPEND,
                    title: tr(lang, "Lock before suspend"),
                    subtitle: tr(lang, "Locks the screen before the system sleeps").to_owned(),
                    on: model.session.lock_before_suspend(),
                },
                Row::Toggle {
                    id: ToggleId::IdleEnabled,
                    glyph: GLYPH_IDLE_TOGGLE,
                    title: tr(lang, "Auto-lock when idle"),
                    subtitle: if idle > 0 {
                        format_locks_after(lang, idle)
                    } else {
                        tr(lang, "Disabled").to_owned()
                    },
                    on: idle > 0,
                },
            ];
            if idle > 0 {
                rows.push(Row::Slider(SliderItem {
                    id: SliderId::IdleMinutes,
                    glyph: GLYPH_IDLE_SLIDER,
                    label: tr(lang, "Idle timeout"),
                    value_text: format_idle_minutes(lang, idle),
                    ratio: idle_minutes_to_ratio(idle),
                    can_dec: idle > MIN_IDLE_MINUTES,
                    can_inc: idle < MAX_IDLE_MINUTES,
                }));
            }
            rows
        }
        Tab::Apps => {
            let mut rows = Vec::with_capacity(model.apps.len());
            for choices in &model.apps {
                let open = model.open_role == Some(choices.role);
                let current = choices.current.as_ref();
                rows.push(Row::Role {
                    role: choices.role,
                    app: current.cloned(),
                    open,
                });
                if !open {
                    continue;
                }
                for (place, app) in choices.apps.iter().enumerate() {
                    rows.push(Row::App {
                        place,
                        app: app.clone(),
                        active: current.is_some_and(|current| current.id == app.id),
                    });
                }
                if choices.apps.is_empty() {
                    rows.push(Row::Empty(tr(lang, "No installed application opens this.")));
                }
            }
            rows
        }
    }
}

fn bar_slider(model: &SettingsModel, metric: BarMetric) -> SliderItem {
    let lang = model.language();
    let value = model.metric_value(metric);
    let max = metric.max();
    let value_text = if metric == BarMetric::Rounded && value >= max {
        tr(lang, "Capsule").to_owned()
    } else {
        format!("{value} px")
    };
    SliderItem {
        id: SliderId::Bar(metric),
        glyph: metric.glyph(),
        label: tr(lang, metric.label()),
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
    card_hover: Color,
    choice: role::ChoiceColors,
    text: Color,
    text_muted: Color,
    accent: Color,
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
            card_hover: role::neutral_hover(palette),
            choice: role::ChoiceColors::resolve(palette),
            text: palette.text,
            text_muted: palette.text_muted,
            accent: palette.primary,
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
    lang: Language,
    active_font: Option<String>,
    has_query: bool,
    lane_view: LaneView,
    lane_counts: [usize; 4],
    media_mode: crate::features::bar::config::MediaMode,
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
        // switching tabs, filtering fonts, or toggling sections only grows or shrinks the bottom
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
            lang: model.language(),
            active_font: model.session.font_family().map(str::to_owned),
            has_query: !model.font_query().text().is_empty(),
            lane_view: model.lane_view,
            lane_counts,
            media_mode: model.bar.media_mode,
            can_reset,
            has_auto_plates_action,
            has_default_bare_action,
        }
    }

    const fn fixed_chrome_height(tab: Tab) -> f32 {
        let base = HEADER_HEIGHT + SECTION_GAP + TAB_BAR_HEIGHT + SECTION_GAP;
        match tab {
            Tab::General => {
                base + TOGGLE_ROW_HEIGHT
                    + SECTION_GAP
                    + HEADING_HEIGHT
                    + ROW_GAP
                    + FONT_SEARCH_HEIGHT
                    + 8.0
            }
            Tab::Modules => base + SUBBAR_HEIGHT + SECTION_GAP,
            Tab::Bar | Tab::Session | Tab::Apps => base,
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

    /// Resolves the font family represented by a `Target::FontOption(row_index)` target.
    pub(crate) fn font_option(&self, index: usize) -> Option<Option<String>> {
        match self.rows.get(index) {
            Some(Row::FontOption { family, .. }) => Some(family.clone()),
            _ => None,
        }
    }

    /// The application a `Target::App` stands for, and the role it would fill.
    pub(crate) fn app_choice(&self, wanted: usize) -> Option<(Role, &App)> {
        let role = self.rows.iter().find_map(|row| match row {
            Row::Role {
                role, open: true, ..
            } => Some(*role),
            _ => None,
        })?;
        self.rows.iter().find_map(|row| match row {
            Row::App { place, app, .. } if *place == wanted => Some((role, app)),
            _ => None,
        })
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
        let width = ACTION_PILL.budgeted(tr(self.lang, "Reset"));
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
        let count = Tab::ALL.len() as f32;
        let inner_w = (bar.width - inset * 2.0 - gap * (count - 1.0)).max(0.0);
        let item_w = inner_w / count;
        let index = match tab {
            Tab::General => 0,
            Tab::Bar => 1,
            Tab::Modules => 2,
            Tab::Session => 3,
            Tab::Apps => 4,
        };
        Rect::new(
            bar.x + inset + index as f32 * (item_w + gap),
            bar.y + inset,
            item_w,
            (bar.height - inset * 2.0).max(0.0),
        )
    }

    fn general_language_card(&self) -> Option<Rect> {
        if self.tab != Tab::General {
            return None;
        }
        let tab_bar = self.tab_bar_rect();
        Some(Rect::new(
            tab_bar.x,
            tab_bar.y + tab_bar.height + SECTION_GAP,
            tab_bar.width,
            TOGGLE_ROW_HEIGHT,
        ))
    }

    pub(crate) fn language_buttons(&self) -> Option<(Rect, [(Language, Rect); 2])> {
        let card = self.general_language_card()?;
        let seg_pad = 3.0;
        let seg_gap = 4.0;
        let cell_w = 78.0;
        let group_w = seg_pad * 2.0 + cell_w * 2.0 + seg_gap;
        let group_h = 30.0;
        let group = Rect::new(
            card.x + card.width - ROW_INSET - group_w,
            card.y + (card.height - group_h) * 0.5,
            group_w,
            group_h,
        );
        let cell_y = group.y + seg_pad;
        let cell_h = (group.height - seg_pad * 2.0).max(0.0);
        let en = Rect::new(group.x + seg_pad, cell_y, cell_w, cell_h);
        let es = Rect::new(en.x + cell_w + seg_gap, cell_y, cell_w, cell_h);
        Some((group, [(Language::En, en), (Language::Es, es)]))
    }

    fn general_font_heading(&self) -> Option<Rect> {
        let card = self.general_language_card()?;
        Some(Rect::new(
            card.x,
            card.y + card.height + SECTION_GAP,
            card.width,
            HEADING_HEIGHT,
        ))
    }

    pub(crate) fn font_default_button(&self) -> Option<Rect> {
        self.active_font.as_ref()?;
        let heading = self.general_font_heading()?;
        let w = LANE_PILL.budgeted(tr(self.lang, "Default"));
        Some(Rect::new(
            heading.x + heading.width - w,
            heading.y + (heading.height - LANE_PILL.height) * 0.5,
            w,
            LANE_PILL.height,
        ))
    }

    pub(crate) fn font_search_rect(&self) -> Option<Rect> {
        let heading = self.general_font_heading()?;
        Some(Rect::new(
            heading.x,
            heading.y + heading.height + ROW_GAP,
            heading.width,
            FONT_SEARCH_HEIGHT,
        ))
    }

    pub(crate) fn font_search_clear_rect(&self) -> Option<Rect> {
        let field = self.font_field()?;
        self.has_query.then(|| field.action_bounds())
    }

    pub(super) fn font_field(&self) -> Option<Field> {
        Some(Field::new(self.font_search_rect()?, FieldLead::Icon))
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
        format!("{} {count}", tr(self.lang, view.label()))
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
            let w = LANE_PILL.budgeted(tr(self.lang, "Default bg"));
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
            let w = LANE_PILL.budgeted(tr(self.lang, "Auto groups"));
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

        // Fixed-column Bg / No bg toggle pill (sized cleanly for Spanish "Sin fondo" too).
        let plate_w = 70.0;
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

    fn media_mode_button(&self, row: Rect) -> Rect {
        let join = self.active_module_controls(row).join;
        Rect::new(join.x - 88.0, join.y, 82.0, join.height)
    }

    fn hidden_module_buttons(&self, row: Rect) -> [(LaneView, Rect); 3] {
        let y = row.y + (row.height - ACTION_PILL.height) * 0.5;
        let lbl_right = format!("+ {}", tr(self.lang, LaneView::Right.label()));
        let lbl_center = format!("+ {}", tr(self.lang, LaneView::Center.label()));
        let lbl_left = format!("+ {}", tr(self.lang, LaneView::Left.label()));
        let w_right = ACTION_PILL.budgeted(&lbl_right);
        let w_center = ACTION_PILL.budgeted(&lbl_center);
        let w_left = ACTION_PILL.budgeted(&lbl_left);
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
        if let Target::FontOption(index) = target {
            return (index < self.rows.len()).then_some(index);
        }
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
            (Row::ActiveModule(entry), Target::MediaMode) => {
                entry.slot == Slot::Fixed(ModuleId::Media)
            }
            (Row::HiddenModule(slot), Target::ModuleLane(s, _)) => *slot == s,
            (Row::Role { role, .. }, Target::Role(wanted)) => *role == wanted,
            (Row::App { place, .. }, Target::App(wanted)) => *place == wanted,
            _ => false,
        })
    }

    /// Ordered keyboard navigation targets across chrome and body rows.
    pub(crate) fn targets(&self) -> Vec<Target> {
        let mut out: Vec<_> = Tab::ALL.into_iter().map(Target::Tab).collect();
        if self.can_reset {
            out.push(Target::Reset);
        }
        out.push(Target::Close);
        if self.tab == Tab::General {
            out.push(Target::Language(Language::En));
            out.push(Target::Language(Language::Es));
            if self.font_default_button().is_some() {
                out.push(Target::FontDefault);
            }
            out.push(Target::FontSearch);
        }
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
        for (index, row) in self.rows.iter().enumerate() {
            match row {
                Row::Heading(_) | Row::Empty(_) => {}
                Row::Toggle { id, .. } => out.push(Target::Toggle(*id)),
                Row::Slider(item) => out.push(Target::Slider(item.id)),
                Row::SliderPair(left, right) => {
                    out.push(Target::Slider(left.id));
                    out.push(Target::Slider(right.id));
                }
                Row::FontOption { .. } => out.push(Target::FontOption(index)),
                Row::Role { role, .. } => out.push(Target::Role(*role)),
                Row::App { place, .. } => out.push(Target::App(*place)),
                Row::ActiveModule(entry) => {
                    if entry.slot == Slot::Fixed(ModuleId::Media) {
                        out.push(Target::MediaMode);
                    }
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
        if self.tab == Tab::General {
            if let Some((_, buttons)) = self.language_buttons() {
                for (lang, rect) in buttons {
                    if rect.contains(x, y) {
                        return Some(Target::Language(lang));
                    }
                }
            }
            if self
                .font_default_button()
                .is_some_and(|rect| rect.contains(x, y))
            {
                return Some(Target::FontDefault);
            }
            if self
                .font_search_clear_rect()
                .is_some_and(|rect| rect.contains(x, y))
            {
                return Some(Target::FontSearchClear);
            }
            if self
                .font_search_rect()
                .is_some_and(|rect| rect.contains(x, y))
            {
                return Some(Target::FontSearch);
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
                Row::FontOption { .. } => return Some(Target::FontOption(index)),
                Row::Role { role, .. } => return Some(Target::Role(*role)),
                Row::App { place, .. } => return Some(Target::App(*place)),
                Row::ActiveModule(entry) => {
                    let parts = self.active_module_controls(rect);
                    if entry.slot == Slot::Fixed(ModuleId::Media)
                        && self.media_mode_button(rect).contains(x, y)
                    {
                        return Some(Target::MediaMode);
                    }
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
                        // Like the current language, the current lane accepts
                        // hover. Re-selecting it is a no-op in move_slot_to.
                        if button.contains(x, y) {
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
    pub font_line: editor::Line<'a>,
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
    if layout.tab == Tab::General {
        draw_general_chrome(&mut scene, view, colors);
    } else if layout.tab == Tab::Modules {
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
    let base_title = tr(layout.lang, "Settings");
    let (title_text, title_color) = match view.error {
        Some(error) => (format!("{base_title} · {error}"), colors.danger),
        None => (base_title.to_owned(), colors.text),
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
            tr(layout.lang, "Reset"),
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
        let (fill, ink) = colors.choice.tab(active, hovered, colors.text_muted);
        if fill.alpha > 0.0 || focused {
            scene.shapes.push(control::focused(
                RoundedRect::new(rect, CornerRadii::all(8.0), fill),
                focused,
                colors.choice.focus_color(active, hovered),
            ));
        }

        // Draw Nerd Font icon and UI label separately so Pango never mixes fallback metrics.
        let icon_w = 16.0;
        let gap = 6.0;
        let label = tr(layout.lang, tab.label());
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

fn draw_general_chrome(scene: &mut OverlayScene, view: View<'_>, colors: Colors) {
    let layout = view.layout;
    let lang = layout.lang;

    // 1. Language selector card.
    if let (Some(card), Some((group, buttons))) =
        (layout.general_language_card(), layout.language_buttons())
    {
        scene.shapes.push(RoundedRect::new(
            card,
            CornerRadii::all(ROW_RADIUS),
            colors.card,
        ));
        let badge = Rect::new(
            card.x + ROW_INSET,
            card.y + (card.height - 34.0) * 0.5,
            34.0,
            34.0,
        );
        scene.shapes.push(RoundedRect::new(
            badge,
            CornerRadii::all(10.0),
            colors.accent,
        ));
        scene.icon_glyphs.push(OverlayIconGlyph {
            content: GLYPH_LANGUAGE.to_owned(),
            visual_bounds: badge,
            style: TextStyle::new(FontStack::SYMBOLS, 17.0, colors.choice.ink),
        });

        let text_x = badge.x + badge.width + 12.0;
        let text_w = (group.x - 12.0 - text_x).max(0.0);
        scene.text.push(OverlayText {
            content: tr(lang, "Language").to_owned(),
            baseline: (text_x, card.y + 23.0),
            style: TextStyle::new(FontStack::UI, 14.0, colors.text)
                .with_weight(FontWeight::Semibold),
            constraint: Some(TextConstraint {
                maximum_width: text_w,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        });
        scene.text.push(OverlayText {
            content: tr(lang, "Applies live across Rhyven").to_owned(),
            baseline: (text_x, card.y + 42.0),
            style: TextStyle::new(FontStack::UI, 12.0, colors.text_muted),
            constraint: Some(TextConstraint {
                maximum_width: text_w,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        });

        scene.shapes.push(pill::capsule(group, colors.panel));
        for (option, cell) in buttons {
            let active = lang == option;
            let target = Target::Language(option);
            let hovered = view.hover == Some(target);
            let focused = view.focus == Some(target);
            let (fill, ink) = colors.choice.tab(active, hovered, colors.text_muted);
            if fill.alpha > 0.0 || focused {
                let mut seg = pill::capsule(cell, fill);
                if focused {
                    seg.border = Some(Border {
                        width: 1.5,
                        color: colors.choice.focus_color(active, hovered),
                    });
                }
                scene.shapes.push(seg);
            }
            scene.text.push(OverlayText {
                content: option.display_name().to_owned(),
                baseline: (cell.x, cell.text_baseline(12.0)),
                style: TextStyle::new(FontStack::UI, 12.0, ink).with_weight(FontWeight::Semibold),
                constraint: Some(TextConstraint {
                    maximum_width: cell.width,
                    maximum_lines: 1,
                    alignment: TextAlignment::Center,
                    overflow: TextOverflow::EndEllipsis,
                }),
                tints: Vec::new(),
            });
        }
    }

    // 2. Font family heading + active summary + optional Default pill.
    if let Some(heading) = layout.general_font_heading() {
        let default_btn = layout.font_default_button();
        let active_name = layout
            .active_font
            .as_deref()
            .unwrap_or_else(|| tr(lang, "System default"));
        let heading_text = format!("{} · {active_name}", tr(lang, "Font family"));
        let max_w = match default_btn {
            Some(rect) => (rect.x - 10.0 - (heading.x + 4.0)).max(0.0),
            None => (heading.width - 8.0).max(0.0),
        };
        scene.text.push(OverlayText {
            content: heading_text,
            baseline: (heading.x + 4.0, heading.y + heading.height - 5.0),
            style: TextStyle::new(FontStack::UI, 12.0, colors.text_muted)
                .with_weight(FontWeight::Semibold),
            constraint: Some(TextConstraint {
                maximum_width: max_w,
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        });
        if let Some(rect) = default_btn {
            draw_pill_button(
                scene,
                rect,
                LANE_PILL,
                tr(lang, "Default"),
                false,
                view.hover == Some(Target::FontDefault),
                view.focus == Some(Target::FontDefault),
                colors.card,
                colors,
                None,
            );
        }
    }

    // 3. Search box for filtering installed fonts.
    if let Some(search) = layout.font_field() {
        view.font_line.search(
            scene,
            search.focused(view.focus == Some(Target::FontSearch)),
            &view.theme.palette,
            tr(lang, "Search fonts..."),
            true,
        );
        if let Some(clear_rect) = layout.font_search_clear_rect() {
            draw_circle_button(
                scene,
                clear_rect,
                control::DISMISS_GLYPH,
                view.hover == Some(Target::FontSearchClear),
                view.focus == Some(Target::FontSearchClear),
                colors.panel,
                colors,
                None,
            );
        }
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
            tr(layout.lang, "Auto groups"),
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
            tr(layout.lang, "Default bg"),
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
                let mut card = clipped(
                    RoundedRect::new(rect, CornerRadii::all(ROW_RADIUS), colors.card),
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
                let (fill, ink) =
                    colors
                        .choice
                        .paint(*on, hovered, colors.panel, colors.text_muted);
                scene.shapes.push(clipped(
                    RoundedRect::new(badge, CornerRadii::all(10.0), fill),
                    clip,
                ));
                scene.clipped_icon_glyphs.push((
                    viewport,
                    OverlayRotatedIconGlyph::new(
                        OverlayIconGlyph {
                            content: (*glyph).to_owned(),
                            visual_bounds: badge,
                            style: TextStyle::new(FontStack::SYMBOLS, 17.0, ink),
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
                    colors.choice.ink,
                    colors.text_muted,
                )
                .hovered(hovered, colors.control);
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
            Row::FontOption { family, active } => {
                let family = family.as_deref();
                draw_choice_row(
                    scene,
                    Target::FontOption(index),
                    Mark::Glyph(GLYPH_FONT),
                    family.unwrap_or_else(|| tr(layout.lang, "System default")),
                    *active,
                    rect,
                    view,
                    colors,
                    viewport,
                );
            }
            Row::Role { role, app, open } => {
                draw_role_row(scene, *role, app.as_ref(), *open, rect, view, colors);
            }
            Row::App { place, app, active } => {
                // Held in from its role, whose they are.
                let inset = ROW_INSET * 2.0;
                let rect = Rect::new(rect.x + inset, rect.y, rect.width - inset, rect.height);
                draw_choice_row(
                    scene,
                    Target::App(*place),
                    Mark::App(app),
                    &app.name,
                    *active,
                    rect,
                    view,
                    colors,
                    viewport,
                );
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

/// What stands before the words of a choice.
#[derive(Clone, Copy)]
enum Mark<'a> {
    Glyph(&'a str),
    App(&'a App),
}

/// The icon the user's theme has for an application, with a mark standing in until it arrives, and
/// for good where there is none.
fn draw_app_icon(
    scene: &mut OverlayScene,
    app: &App,
    bounds: Rect,
    colors: Colors,
    viewport: Rect,
) {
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
    scene.icons.push(OverlayIcon {
        bitmap: Some(bitmap),
        pixels: None,
        bounds,
        clip: Some(viewport),
        fallback: OverlayIconGlyph {
            content: GLYPH_APP.to_owned(),
            visual_bounds: bounds,
            style: TextStyle::new(FontStack::SYMBOLS, 15.0, colors.text_muted),
        },
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_choice_row(
    scene: &mut OverlayScene,
    target: Target,
    mark: Mark<'_>,
    label: &str,
    active: bool,
    rect: Rect,
    view: View<'_>,
    colors: Colors,
    viewport: Rect,
) {
    let clip = viewport_clip(viewport);
    let hovered = view.hover == Some(target);
    let focused = view.focus == Some(target);
    let fill = if hovered {
        colors.card_hover
    } else {
        colors.card
    };
    let mut card = clipped(RoundedRect::new(rect, CornerRadii::all(10.0), fill), clip);
    if focused {
        card.border = Some(Border {
            width: 2.0,
            color: colors.accent,
        });
    } else if active {
        card.border = Some(Border {
            width: 1.5,
            color: colors.accent,
        });
    }
    scene.shapes.push(card);

    let size = match mark {
        Mark::Glyph(_) => 18.0,
        Mark::App(_) => APP_ICON,
    };
    let icon_bounds = Rect::new(
        rect.x + ROW_INSET,
        rect.y + (rect.height - size) * 0.5,
        size,
        size,
    );
    match mark {
        Mark::Glyph(glyph) => {
            let ink = if active {
                colors.accent
            } else {
                colors.text_muted
            };
            let icon = OverlayIconGlyph {
                content: glyph.to_owned(),
                visual_bounds: icon_bounds,
                style: TextStyle::new(FontStack::SYMBOLS, 15.0, ink),
            };
            scene
                .clipped_icon_glyphs
                .push((viewport, OverlayRotatedIconGlyph::new(icon, 0.0)));
        }
        Mark::App(app) => draw_app_icon(scene, app, icon_bounds, colors, viewport),
    }

    let check_bounds = Rect::new(
        rect.x + rect.width - ROW_INSET - 18.0,
        rect.y + (rect.height - 18.0) * 0.5,
        18.0,
        18.0,
    );
    if active {
        scene.clipped_icon_glyphs.push((
            viewport,
            OverlayRotatedIconGlyph::new(
                OverlayIconGlyph {
                    content: GLYPH_CHECK.to_owned(),
                    visual_bounds: check_bounds,
                    style: TextStyle::new(FontStack::SYMBOLS, 16.0, colors.accent),
                },
                0.0,
            ),
        ));
    }

    let text_x = icon_bounds.x + icon_bounds.width + 10.0;
    let right_limit = if active {
        check_bounds.x - 10.0
    } else {
        rect.x + rect.width - ROW_INSET
    };
    let text_w = (right_limit - text_x).max(0.0);
    scene.confined_text.push((
        viewport,
        OverlayText {
            content: label.to_owned(),
            baseline: (text_x, rect.text_baseline(13.0)),
            style: TextStyle::new(
                FontStack::UI,
                13.0,
                if active { colors.accent } else { colors.text },
            )
            .with_weight(if active {
                FontWeight::Semibold
            } else {
                FontWeight::Medium
            }),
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

/// A role with the application that fills it, which opens to show the others that could.
fn draw_role_row(
    scene: &mut OverlayScene,
    role: Role,
    app: Option<&App>,
    open: bool,
    rect: Rect,
    view: View<'_>,
    colors: Colors,
) {
    let viewport = view.layout.viewport;
    let clip = viewport_clip(viewport);
    let target = Target::Role(role);
    let fill = if view.hover == Some(target) {
        colors.card_hover
    } else {
        colors.card
    };
    let mut card = clipped(RoundedRect::new(rect, CornerRadii::all(10.0), fill), clip);
    if view.focus == Some(target) {
        card.border = Some(Border {
            width: 2.0,
            color: colors.accent,
        });
    }
    scene.shapes.push(card);

    let lang = view.layout.lang;
    let meta = role_meta(role);
    let right = rect.x + rect.width - ROW_INSET - 18.0;
    let arrow = if open { GLYPH_UP } else { GLYPH_DOWN };
    for (x, glyph, color) in [
        (rect.x + ROW_INSET, meta.glyph, colors.accent),
        (right, arrow, colors.text_muted),
    ] {
        let bounds = Rect::new(x, rect.y + (rect.height - 18.0) * 0.5, 18.0, 18.0);
        let icon = OverlayIconGlyph {
            content: glyph.to_owned(),
            visual_bounds: bounds,
            style: TextStyle::new(FontStack::SYMBOLS, 16.0, color),
        };
        scene
            .clipped_icon_glyphs
            .push((viewport, OverlayRotatedIconGlyph::new(icon, 0.0)));
    }

    let left = rect.x + ROW_INSET + 18.0 + 10.0;
    let middle = left + (right - left) * 0.45;
    // The applications line up under each other, whatever their names measure.
    let icon = Rect::new(
        middle,
        rect.y + (rect.height - APP_ICON) * 0.5,
        APP_ICON,
        APP_ICON,
    );
    if let Some(app) = app {
        draw_app_icon(scene, app, icon, colors, viewport);
    }
    let name = app.map_or_else(|| tr(lang, "Not chosen"), |app| &app.name);
    for (x, end, content, color, weight) in [
        (
            left,
            middle - 10.0,
            tr(lang, meta.label),
            colors.text,
            FontWeight::Semibold,
        ),
        (
            icon.x + icon.width + 10.0,
            right - 10.0,
            name,
            colors.text_muted,
            FontWeight::Medium,
        ),
    ] {
        scene.confined_text.push((
            viewport,
            OverlayText {
                content: content.to_owned(),
                baseline: (x, rect.text_baseline(13.0)),
                style: TextStyle::new(FontStack::UI, 13.0, color).with_weight(weight),
                constraint: Some(TextConstraint {
                    maximum_width: (end - x).max(0.0),
                    maximum_lines: 1,
                    alignment: TextAlignment::Start,
                    overflow: TextOverflow::EndEllipsis,
                }),
                tints: Vec::new(),
            },
        ));
    }
}

#[allow(clippy::too_many_arguments)]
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
    let knob_fill = if hovered {
        colors.control.hover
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
        width: if focused { 2.0 } else { 1.5 },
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
    let lang = view.layout.lang;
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
    let controls_left = if entry.slot == Slot::Fixed(ModuleId::Media) {
        let button = view.layout.media_mode_button(rect);
        draw_pill_button(
            scene,
            button,
            ACTION_PILL,
            tr(lang, view.layout.media_mode.label()),
            true,
            view.hover == Some(Target::MediaMode),
            view.focus == Some(Target::MediaMode),
            colors.panel,
            colors,
            Some(viewport),
        );
        button.x
    } else if entry.can_join_prev {
        parts.join.x
    } else {
        parts.plate.x
    };
    let text_w = (controls_left - 10.0 - text_x).max(0.0);
    let subtitle = tr(
        lang,
        if !entry.plated {
            "No background"
        } else if matches!(entry.slot, Slot::Fixed(ModuleId::Workspaces)) {
            "Own island"
        } else if entry.joined_with_prev || entry.joined_with_next {
            "Grouped"
        } else {
            "Separate"
        },
    );

    scene.confined_text.push((
        viewport,
        OverlayText {
            content: tr(lang, meta.label).to_owned(),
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
        let label = tr(
            lang,
            if entry.joined_with_prev {
                "Joined"
            } else {
                "Join"
            },
        );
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
    let plate_label = tr(lang, if entry.plated { "Bg" } else { "No bg" });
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
        let hovered = view.hover == Some(target);
        let focused = !active && view.focus == Some(target);
        let (fill, ink) = colors.choice.tab(active, hovered, colors.text_muted);
        if fill.alpha > 0.0 || focused {
            let mut seg = clipped(pill::capsule(cell, fill), clip);
            if focused {
                seg.border = Some(Border {
                    width: 1.5,
                    color: colors.choice.focus_color(active, hovered),
                });
            }
            scene.shapes.push(seg);
        }
        scene.confined_text.push((
            viewport,
            OverlayText {
                content: lane.short_label(lang).to_owned(),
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

    // Hiding a module is reversible, just like moving it to another lane.
    draw_circle_button(
        scene,
        parts.hide,
        control::DISMISS_GLYPH,
        view.hover == Some(Target::ModuleLane(entry.slot, LaneView::Hidden)),
        view.focus == Some(Target::ModuleLane(entry.slot, LaneView::Hidden)),
        colors.panel,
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
    let lang = view.layout.lang;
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
            content: tr(lang, meta.label).to_owned(),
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
        let label = format!("+ {}", tr(lang, lane.label()));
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
    let (fill, ink) = if enabled {
        colors
            .control
            .paint(hovered, colors.panel, colors.control.ink)
    } else {
        (
            colors.panel.multiplied_alpha(0.45),
            colors.text_muted.multiplied_alpha(0.35),
        )
    };
    let shape = control::focused(control::circle(bounds, fill), enabled && focused, ink);
    scene.shapes.push(clipped(shape, clip));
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
    colors: Colors,
    viewport: Option<Rect>,
) {
    let (fill, ink) = colors.control.paint(hovered, rest_fill, colors.control.ink);
    let shape = control::focused(control::circle(bounds, fill), focused, ink);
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
    let (fill, ink) = colors
        .choice
        .paint(active, hovered, rest_fill, colors.text_muted);
    let shape = control::focused(
        pill::capsule(bounds, fill),
        focused,
        colors.choice.focus_color(active, hovered),
    );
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

    fn plain_view<'a>(layout: &'a Layout, theme: &'a Theme, model: &'a SettingsModel) -> View<'a> {
        View {
            layout,
            theme,
            hover: None,
            focus: None,
            font_line: editor::Line {
                query: model.font_query(),
                metrics: None,
                cursor_map: None,
                caret_visible: false,
            },
            error: None,
        }
    }

    #[test]
    fn active_settings_choices_answer_the_pointer_and_restore_selection_on_leave() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let palette = Theme::DEFAULT.palette;
        let check = |model: &SettingsModel, layout: &Layout, rect: Rect, target| {
            let hit = layout.target_at(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
            assert_eq!(hit, Some(target));
            let draw = |hover| {
                let mut view = plain_view(layout, &Theme::DEFAULT, model);
                view.hover = hover;
                compose(view)
                    .shapes
                    .into_iter()
                    .find(|s| s.bounds == rect)
                    .unwrap()
            };
            let hovered = draw(hit);
            assert_eq!(hovered.fill, role::under_pointer(&palette), "{target:?}");
            assert_eq!(hovered.border, None);
            assert_eq!(draw(None).fill, palette.primary, "{target:?}");
        };
        let layout = Layout::compute(1920, 1080, &model, 0);
        check(
            &model,
            &layout,
            layout.tab_rect(layout.tab),
            Target::Tab(layout.tab),
        );
        let (_, buttons) = layout.language_buttons().unwrap();
        let (_, cell) = buttons
            .into_iter()
            .find(|(lang, _)| *lang == layout.lang)
            .unwrap();
        check(&model, &layout, cell, Target::Language(layout.lang));

        model.tab = Tab::Modules;
        let media = Slot::Fixed(ModuleId::Media);
        model.move_slot_to(media, LaneView::Left);
        let layout = Layout::compute(1920, 1080, &model, 0);
        let (lane, rect) = layout.lane_tab_rects()[0];
        check(&model, &layout, rect, Target::LaneView(lane));
        let module_row =
            |slot| layout.row_rect(layout.row_index_of(Target::ModulePlate(slot)).unwrap());
        let ram = Slot::Fixed(ModuleId::Ram);
        check(
            &model,
            &layout,
            layout.active_module_controls(module_row(ram)).join,
            Target::ModuleGroup(ram),
        );
        let rect = module_row(media);
        check(
            &model,
            &layout,
            layout.media_mode_button(rect),
            Target::MediaMode,
        );
        let parts = layout.active_module_controls(rect);
        check(&model, &layout, parts.plate, Target::ModulePlate(media));
        check(
            &model,
            &layout,
            parts.lanes[0].1,
            Target::ModuleLane(media, lane),
        );
        assert!(!model.move_slot_to(media, lane).any());
    }

    #[test]
    fn toggle_badge_and_switch_answer_as_one_target() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        model.tab = Tab::Bar;
        let target = Target::Toggle(ToggleId::BarBackground);
        for _ in 0..2 {
            let layout = Layout::compute(1920, 1080, &model, 0);
            let row = layout.row_rect(layout.row_index_of(target).unwrap());
            let switch = layout.toggle_switch_rect(row);
            let mut view = plain_view(&layout, &Theme::DEFAULT, &model);
            view.hover = layout.target_at(row.x + ROW_INSET + 10.0, row.y + row.height * 0.5);
            assert_eq!(view.hover, Some(target));
            let scene = compose(view);
            let highlighted: Vec<_> = scene
                .shapes
                .iter()
                .filter(|s| s.fill == role::under_pointer(&Theme::DEFAULT.palette))
                .collect();
            assert_eq!(highlighted.len(), 2);
            assert!(highlighted.iter().any(|s| s.bounds == switch));
            assert!(highlighted.iter().any(|s| s.bounds.x == row.x + ROW_INSET));
            model.toggle_bar_background();
        }
    }

    #[test]
    fn hovering_a_tab_changes_fill_and_ink_without_moving_the_active_tab() {
        let model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let layout = Layout::compute(1920, 1080, &model, 0);
        let other = Tab::ALL.into_iter().find(|tab| *tab != layout.tab).unwrap();
        let mut view = plain_view(&layout, &Theme::DEFAULT, &model);
        view.hover = Some(Target::Tab(other));
        let scene = compose(view);
        let colors = ControlColors::resolve(&Theme::DEFAULT.palette);
        let shape = |tab| {
            scene
                .shapes
                .iter()
                .find(|s| s.bounds == layout.tab_rect(tab))
                .unwrap()
        };
        assert_eq!(shape(layout.tab).fill, Theme::DEFAULT.palette.primary);
        assert_eq!(shape(other).fill, colors.hover);
        assert_eq!(shape(other).border, None);
        assert!(
            scene.icon_glyphs.iter().any(|icon| {
                icon.content == other.glyph() && icon.style.color == colors.hover_ink
            })
        );
    }

    #[test]
    fn settings_panel_stands_on_the_shared_backdrop_without_an_outline() {
        let model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let layout = Layout::compute(1920, 1080, &model, 0);
        assert!(
            layout.panel.y >= TOP_CLEARANCE,
            "panel top {} overlapped bar strip",
            layout.panel.y
        );
        let scene = compose(plain_view(&layout, &Theme::DEFAULT, &model));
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
        let mut model = SettingsModel::with_fonts(
            BarConfig::standard(),
            SessionConfig::standard(),
            vec!["Inter".into(), "Noto Sans".into()],
        );
        for tab in Tab::ALL {
            model.tab = tab;
            let layout = Layout::compute(1920, 1080, &model, 0);
            let close = layout.close_button();
            assert_eq!(
                layout.target_at(close.x + close.width * 0.5, close.y + close.height * 0.5),
                Some(Target::Close)
            );
            assert!(layout.reset_button().is_none());
            for target_tab in Tab::ALL {
                let rect = layout.tab_rect(target_tab);
                assert_eq!(
                    layout.target_at(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5),
                    Some(Target::Tab(target_tab))
                );
            }
            let scene = compose(plain_view(&layout, &Theme::DEFAULT, &model));
            assert!(!scene.shapes.is_empty());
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

        // General tab exposes Language buttons, font search box, and font options.
        model.tab = Tab::General;
        let general = Layout::compute(1920, 1080, &model, 0);
        let (_, [(_, en_rect), (_, es_rect)]) = general.language_buttons().unwrap();
        assert_eq!(
            general.target_at(
                en_rect.x + en_rect.width * 0.5,
                en_rect.y + en_rect.height * 0.5
            ),
            Some(Target::Language(Language::En))
        );
        assert_eq!(
            general.target_at(
                es_rect.x + es_rect.width * 0.5,
                es_rect.y + es_rect.height * 0.5
            ),
            Some(Target::Language(Language::Es))
        );
        let search = general.font_search_rect().unwrap();
        assert_eq!(
            general.target_at(search.x + 20.0, search.y + search.height * 0.5),
            Some(Target::FontSearch)
        );
        assert_eq!(general.font_option(0), Some(None));
        assert_eq!(general.font_option(1), Some(Some("Inter".into())));

        // Switching to Spanish translates visible header and tabs live.
        model.set_language(Language::Es);
        let spanish_layout = Layout::compute(1920, 1080, &model, 0);
        let spanish_scene = compose(plain_view(&spanish_layout, &Theme::DEFAULT, &model));
        assert!(
            spanish_scene
                .text
                .iter()
                .any(|t| t.content == "Configuración")
        );
        assert!(spanish_scene.text.iter().any(|t| t.content == "Barra"));
        assert!(spanish_scene.text.iter().any(|t| t.content == "Módulos"));
        assert!(spanish_scene.text.iter().any(|t| t.content == "Sesión"));

        // Modifying Bar tab surfaces the localized Reset pill.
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
        let scene = compose(plain_view(&layout, &Theme::DEFAULT, &model));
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
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        model.tab = Tab::Bar;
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

        for lang in Language::ALL {
            model.set_language(lang);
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
                        "auto groups overlapped lane pills at {width} ({lang:?})"
                    );
                }
                if let Some(rect) = default_bg {
                    assert!(
                        rect.x >= lane_end,
                        "default bg overlapped lane pills at {width} ({lang:?})"
                    );
                }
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
                focus: Some(Target::Language(Language::Es)),
                font_line: editor::Line {
                    query: model.font_query(),
                    metrics: None,
                    cursor_map: None,
                    caret_visible: true,
                },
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
