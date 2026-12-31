//! Pure state and transitions for the live settings panel.
//!
//! Owns all mutations for `bar.toml` ([`BarConfig`]) and `rhyven.toml` ([`SessionConfig`])
//! independently of Wayland, rendering, and the filesystem.

use crate::features::bar::config::{BarConfig, Group, MAX_EDGE, Slot};
use crate::features::bar::layout::{Rounding, standard_margin};
use crate::features::bar::model::{ModuleId, starts_island};
use crate::features::lockscreen::config::{MAX_IDLE_MINUTES, SessionConfig, sanitize_font_family};
use crate::platform::default_apps::{Choices, Role};
use crate::shared::i18n::{Language, format_idle_minutes as i18n_format_idle_minutes};
use crate::shared::ui::glyph::{BALANCED, BLUETOOTH, MICROPHONE, WIFI_CONNECTED};
use crate::shared::ui::{TextInput, volume};

/// Maximum logical corner radius shown on the bar rounding slider (a full capsule on 30px plates).
pub(crate) const MAX_ROUNDED: u32 = 15;
/// Minimum non-zero timeout selectable on the idle slider when auto-lock is enabled.
pub(crate) const MIN_IDLE_MINUTES: u32 = 1;
/// Default non-zero timeout restored when turning idle locking back on from zero.
const DEFAULT_RESTORED_IDLE_MINUTES: u32 = 10;

/// Primary navigation sections of the settings panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    General,
    Bar,
    Modules,
    Session,
    Apps,
}

impl Tab {
    pub(crate) const ALL: [Self; 5] = [
        Self::General,
        Self::Bar,
        Self::Modules,
        Self::Session,
        Self::Apps,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Bar => "Bar",
            Self::Modules => "Modules",
            Self::Session => "Session",
            Self::Apps => "Apps",
        }
    }

    pub(crate) const fn glyph(self) -> &'static str {
        match self {
            Self::General => "\u{f062e}",
            Self::Bar => "\u{f1513}",
            Self::Modules => "\u{f0570}",
            Self::Session => "\u{f033e}",
            Self::Apps => "\u{f003b}",
        }
    }
}

/// Which bar lane a module sits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    Left,
    Center,
    Right,
}

/// Active filter inside the Modules tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaneView {
    Left,
    Center,
    Right,
    Hidden,
}

impl LaneView {
    pub(crate) const ALL: [Self; 4] = [Self::Left, Self::Center, Self::Right, Self::Hidden];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Center => "Center",
            Self::Right => "Right",
            Self::Hidden => "Hidden",
        }
    }

    pub(crate) const fn short_label(self, lang: Language) -> &'static str {
        match (lang, self) {
            (Language::En, Self::Left) => "L",
            (Language::Es, Self::Left) => "I",
            (_, Self::Center) => "C",
            (Language::En, Self::Right) => "R",
            (Language::Es, Self::Right) => "D",
            (_, Self::Hidden) => "Hide",
        }
    }

    pub(crate) const fn lane(self) -> Option<Lane> {
        match self {
            Self::Left => Some(Lane::Left),
            Self::Center => Some(Lane::Center),
            Self::Right => Some(Lane::Right),
            Self::Hidden => None,
        }
    }
}

/// Every bounded numeric measurement in `bar.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarMetric {
    Rounded,
    MarginTop,
    MarginBottom,
    MarginLeft,
    MarginRight,
    PaddingTop,
    PaddingBottom,
    PaddingLeft,
    PaddingRight,
    SpacingPlate,
    SpacingModule,
    SpacingReading,
    SpacingPadding,
    SpacingPills,
}

impl BarMetric {
    pub(crate) const MARGIN_PAIRS: [(Self, Self); 2] = [
        (Self::MarginTop, Self::MarginBottom),
        (Self::MarginLeft, Self::MarginRight),
    ];
    pub(crate) const PADDING_PAIRS: [(Self, Self); 2] = [
        (Self::PaddingTop, Self::PaddingBottom),
        (Self::PaddingLeft, Self::PaddingRight),
    ];
    pub(crate) const SPACING: [Self; 5] = [
        Self::SpacingPlate,
        Self::SpacingModule,
        Self::SpacingReading,
        Self::SpacingPadding,
        Self::SpacingPills,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Rounded => "Corner radius",
            Self::MarginTop | Self::PaddingTop => "Top",
            Self::MarginBottom | Self::PaddingBottom => "Bottom",
            Self::MarginLeft | Self::PaddingLeft => "Left",
            Self::MarginRight | Self::PaddingRight => "Right",
            Self::SpacingPlate => "Between groups",
            Self::SpacingModule => "Between modules",
            Self::SpacingReading => "Icon & text",
            Self::SpacingPadding => "Group padding",
            Self::SpacingPills => "Workspace pills",
        }
    }

    pub(crate) const fn glyph(self) -> &'static str {
        match self {
            Self::Rounded => "\u{f0607}",
            Self::MarginTop | Self::PaddingTop => "\u{f08a6}",
            Self::MarginBottom | Self::PaddingBottom => "\u{f08a2}",
            Self::MarginLeft | Self::PaddingLeft => "\u{f08a3}",
            Self::MarginRight | Self::PaddingRight => "\u{f08a5}",
            Self::SpacingPlate => "\u{f11c9}",
            Self::SpacingModule => "\u{f0e73}",
            Self::SpacingReading => "\u{f1956}",
            Self::SpacingPadding => "\u{f084e}",
            Self::SpacingPills => "\u{f01d8}",
        }
    }

    pub(crate) const fn max(self) -> u32 {
        match self {
            Self::Rounded => MAX_ROUNDED,
            _ => MAX_EDGE as u32,
        }
    }
}

/// Visual metadata (Nerd Font glyph + human name) for one bar module slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SlotMeta {
    pub glyph: &'static str,
    pub label: &'static str,
}

/// Returns the Nerd Font glyph and display label for a bar slot.
pub(crate) const fn slot_meta(slot: Slot) -> SlotMeta {
    match slot {
        Slot::Fixed(ModuleId::Workspaces) => SlotMeta {
            glyph: "\u{f037a}",
            label: "Workspaces",
        },
        Slot::Fixed(ModuleId::WindowTitle) => SlotMeta {
            glyph: "\u{f08c6}",
            label: "Window title",
        },
        Slot::Fixed(ModuleId::Media) => SlotMeta {
            glyph: "\u{f075a}",
            label: "Media",
        },
        Slot::Fixed(ModuleId::Processor) => SlotMeta {
            glyph: "\u{f04c5}",
            label: "Processor",
        },
        Slot::Fixed(ModuleId::Ram) => SlotMeta {
            glyph: "\u{f035b}",
            label: "Memory",
        },
        Slot::Fixed(ModuleId::Temperature) => SlotMeta {
            glyph: "\u{f2c9}",
            label: "Temperature",
        },
        Slot::Tray | Slot::Fixed(ModuleId::Tray(_)) => SlotMeta {
            glyph: "\u{f1294}",
            label: "System tray",
        },
        Slot::Fixed(ModuleId::ControlCenter) => SlotMeta {
            glyph: "\u{f062e}",
            label: "Control center",
        },
        Slot::Fixed(ModuleId::Clock) => SlotMeta {
            glyph: "\u{f1442}",
            label: "Clock",
        },
        Slot::Fixed(ModuleId::PowerProfile) => SlotMeta {
            glyph: BALANCED,
            label: "Power profile",
        },
        Slot::Fixed(ModuleId::NetworkThroughput) => SlotMeta {
            glyph: "\u{f04e1}",
            label: "Network speed",
        },
        Slot::Fixed(ModuleId::Wifi) => SlotMeta {
            glyph: WIFI_CONNECTED,
            label: "Wi-Fi",
        },
        Slot::Fixed(ModuleId::Bluetooth) => SlotMeta {
            glyph: BLUETOOTH,
            label: "Bluetooth",
        },
        Slot::Fixed(ModuleId::Sound) => SlotMeta {
            glyph: volume::ramp(70),
            label: "Output audio",
        },
        Slot::Fixed(ModuleId::Microphone) => SlotMeta {
            glyph: MICROPHONE,
            label: "Microphone",
        },
        Slot::Fixed(ModuleId::Backlight) => SlotMeta {
            glyph: "\u{f00df}",
            label: "Brightness",
        },
        Slot::Fixed(ModuleId::Battery) => SlotMeta {
            glyph: "\u{f0081}",
            label: "Battery",
        },
        Slot::Fixed(ModuleId::Notifications) => SlotMeta {
            glyph: "\u{f009a}",
            label: "Notifications",
        },
        Slot::Fixed(ModuleId::Date) => SlotMeta {
            glyph: "\u{f0a33}",
            label: "Date",
        },
    }
}

/// Returns the Nerd Font glyph and display label for what an application is wanted for.
pub(crate) const fn role_meta(role: Role) -> SlotMeta {
    let (glyph, label) = match role {
        Role::Browser => ("\u{f059f}", "Web browser"),
        Role::Mail => ("\u{f01ee}", "Mail"),
        Role::Images => ("\u{f02e9}", "Images"),
        Role::Video => ("\u{f0567}", "Videos"),
        Role::Music => ("\u{f0387}", "Music"),
        Role::Pdf => ("\u{f0226}", "PDF documents"),
        Role::Text => ("\u{f0219}", "Text files"),
        Role::Files => ("\u{f024b}", "Folders"),
        Role::Terminal => ("\u{f018d}", "Terminal"),
    };
    SlotMeta { glyph, label }
}

/// Flattened view of one active module inside a bar lane, carrying its effective visual plate
/// grouping (matching the bar layout's exact `breaks_run` rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LaneEntry {
    pub slot: Slot,
    pub index: usize,
    pub total: usize,
    pub can_join_prev: bool,
    pub joined_with_prev: bool,
    pub joined_with_next: bool,
    pub plated: bool,
}

/// Which configuration file(s) a state transition modified.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Change {
    pub bar: bool,
    pub session: bool,
}

impl Change {
    pub(crate) const NONE: Self = Self {
        bar: false,
        session: false,
    };
    pub(crate) const BAR: Self = Self {
        bar: true,
        session: false,
    };
    pub(crate) const SESSION: Self = Self {
        bar: false,
        session: true,
    };

    pub(crate) const fn any(self) -> bool {
        self.bar || self.session
    }
}

#[derive(Debug, Clone)]
struct FontCatalogEntry {
    name: String,
    lower: String,
}

/// Authoritative in-memory state of the settings overlay.
#[derive(Debug)]
pub(crate) struct SettingsModel {
    pub bar: BarConfig,
    pub session: SessionConfig,
    last_nonzero_idle: u32,
    pub tab: Tab,
    pub lane_view: LaneView,
    /// What opens each kind of thing, as it was when the tab was entered or last changed.
    pub apps: Vec<Choices>,
    /// The role whose applications are being shown to choose from.
    pub open_role: Option<Role>,
    /// The first of them in sight, when they are more than fit.
    pub first_app: usize,
    available_fonts: Vec<FontCatalogEntry>,
    font_query: TextInput,
    filtered_include_default: bool,
    filtered_fonts: Vec<String>,
}

impl SettingsModel {
    #[cfg(test)]
    pub(crate) fn new(bar: BarConfig, session: SessionConfig) -> Self {
        Self::with_fonts(bar, session, Vec::new())
    }

    pub(crate) fn with_fonts(
        bar: BarConfig,
        session: SessionConfig,
        available_fonts: Vec<String>,
    ) -> Self {
        let idle = session.idle_lock_minutes();
        let entries = available_fonts
            .into_iter()
            .map(|name| {
                let lower = name.to_ascii_lowercase();
                FontCatalogEntry { name, lower }
            })
            .collect();
        let mut model = Self {
            bar,
            session,
            last_nonzero_idle: if idle > 0 {
                idle
            } else {
                DEFAULT_RESTORED_IDLE_MINUTES
            },
            tab: Tab::General,
            lane_view: LaneView::Left,
            apps: Vec::new(),
            open_role: None,
            first_app: 0,
            available_fonts: entries,
            font_query: TextInput::new(64, false),
            filtered_include_default: true,
            filtered_fonts: Vec::new(),
        };
        model.rebuild_font_filter();
        model
    }

    pub(super) fn font_query(&self) -> &TextInput {
        &self.font_query
    }

    pub(super) fn edit_font_query<T>(&mut self, edit: impl FnOnce(&mut TextInput) -> T) -> T {
        let before = self.font_query.revision();
        let result = edit(&mut self.font_query);
        if self.font_query.revision() != before {
            self.rebuild_font_filter();
        }
        result
    }

    pub(crate) const fn language(&self) -> Language {
        self.session.language()
    }

    pub(crate) fn set_language(&mut self, language: Language) -> Change {
        if self.session.language() == language {
            return Change::NONE;
        }
        let font = self.session.font_family().map(str::to_owned);
        self.session = self.session.clone().with_appearance(language, font);
        Change::SESSION
    }

    pub(crate) fn set_font_family(&mut self, family: Option<String>) -> Change {
        let normalized = match family {
            Some(raw) => match sanitize_font_family(&raw) {
                Ok(clean) => clean,
                Err(_) => return Change::NONE,
            },
            None => None,
        };
        if self.session.font_family() == normalized.as_deref() {
            return Change::NONE;
        }
        let lang = self.session.language();
        self.session = self.session.clone().with_appearance(lang, normalized);
        self.rebuild_font_filter();
        Change::SESSION
    }

    /// Returns cached `(include_system_default, matching_font_families)` ordered with prefix
    /// matches first, then substring matches. Recomputed only when the query or active font
    /// changes so pointer motion and hover redraws perform zero font-list allocations.
    pub(crate) fn filtered_fonts(&self) -> (bool, &[String]) {
        (self.filtered_include_default, &self.filtered_fonts)
    }

    fn rebuild_font_filter(&mut self) {
        let needle = self.font_query.text().trim().to_ascii_lowercase();
        self.filtered_include_default = needle.is_empty()
            || "system default".contains(&needle)
            || "sans-serif".contains(&needle)
            || "predeterminada del sistema".contains(&needle);

        self.filtered_fonts.clear();
        let mut contains = Vec::new();
        let mut active_seen = false;
        let active_lower = self.session.font_family().map(str::to_ascii_lowercase);

        for entry in &self.available_fonts {
            if active_lower.as_deref() == Some(entry.lower.as_str()) {
                active_seen = true;
            }
            if needle.is_empty() || entry.lower.starts_with(&needle) {
                self.filtered_fonts.push(entry.name.clone());
            } else if entry.lower.contains(&needle) {
                contains.push(entry.name.clone());
            }
        }
        if !active_seen
            && let Some(active) = self.session.font_family()
            && (needle.is_empty() || active.to_ascii_lowercase().contains(&needle))
        {
            self.filtered_fonts.insert(0, active.to_owned());
        }
        self.filtered_fonts.extend(contains);
    }

    pub(crate) fn metric_value(&self, metric: BarMetric) -> u32 {
        let shape = self.bar.shape;
        let raw = match metric {
            BarMetric::Rounded => shape.rounding.radius().clamp(0.0, MAX_ROUNDED as f32),
            BarMetric::MarginTop => shape.margin.top,
            BarMetric::MarginBottom => shape.margin.bottom,
            BarMetric::MarginLeft => shape.margin.left,
            BarMetric::MarginRight => shape.margin.right,
            BarMetric::PaddingTop => shape.padding.top,
            BarMetric::PaddingBottom => shape.padding.bottom,
            BarMetric::PaddingLeft => shape.padding.left,
            BarMetric::PaddingRight => shape.padding.right,
            BarMetric::SpacingPlate => shape.spacing.plate,
            BarMetric::SpacingModule => shape.spacing.module,
            BarMetric::SpacingReading => shape.spacing.reading,
            BarMetric::SpacingPadding => shape.spacing.padding,
            BarMetric::SpacingPills => shape.spacing.pills,
        };
        raw.clamp(0.0, metric.max() as f32).round() as u32
    }

    pub(crate) fn set_metric(&mut self, metric: BarMetric, value: u32) -> Change {
        let clamped = value.min(metric.max());
        if self.metric_value(metric) == clamped {
            return Change::NONE;
        }
        let next = clamped as f32;
        let shape = &mut self.bar.shape;
        match metric {
            BarMetric::Rounded => shape.rounding = Rounding::new(next),
            BarMetric::MarginTop => shape.margin.top = next,
            BarMetric::MarginBottom => shape.margin.bottom = next,
            BarMetric::MarginLeft => shape.margin.left = next,
            BarMetric::MarginRight => shape.margin.right = next,
            BarMetric::PaddingTop => shape.padding.top = next,
            BarMetric::PaddingBottom => shape.padding.bottom = next,
            BarMetric::PaddingLeft => shape.padding.left = next,
            BarMetric::PaddingRight => shape.padding.right = next,
            BarMetric::SpacingPlate => shape.spacing.plate = next,
            BarMetric::SpacingModule => shape.spacing.module = next,
            BarMetric::SpacingReading => shape.spacing.reading = next,
            BarMetric::SpacingPadding => shape.spacing.padding = next,
            BarMetric::SpacingPills => shape.spacing.pills = next,
        }
        Change::BAR
    }

    pub(crate) fn step_metric(&mut self, metric: BarMetric, delta: i32) -> Change {
        let current = i32::try_from(self.metric_value(metric)).unwrap_or(0);
        let max = i32::try_from(metric.max()).unwrap_or(0);
        let next = current.saturating_add(delta).clamp(0, max) as u32;
        self.set_metric(metric, next)
    }

    /// Toggles the bar's continuous ground plate.
    ///
    /// When margins are still at Rhyven's standard for the previous ground mode (9/3 floating vs
    /// 6/6 grounded), transitions them automatically to the matching standard so the bar keeps its
    /// balanced 42px geometry while preserving any custom margins the user explicitly chose.
    pub(crate) fn toggle_bar_background(&mut self) -> Change {
        let previous_ground = self.bar.shape.ground;
        let next_ground = !previous_ground;
        if self.bar.shape.margin == standard_margin(previous_ground) {
            self.bar.shape.margin = standard_margin(next_ground);
        }
        self.bar.shape.ground = next_ground;
        Change::BAR
    }

    pub(crate) fn active_tab_is_modified(&self) -> bool {
        match self.tab {
            Tab::General => {
                self.session.language() != Language::En || self.session.font_family().is_some()
            }
            Tab::Bar => self.bar.shape != BarConfig::standard().shape,
            Tab::Modules => {
                let standard = BarConfig::standard();
                self.bar.left != standard.left
                    || self.bar.center != standard.center
                    || self.bar.right != standard.right
                    || self.bar.bare != standard.bare
                    || self.bar.media_mode != standard.media_mode
            }
            Tab::Session => {
                let standard = SessionConfig::standard();
                self.session.idle_lock_minutes() != standard.idle_lock_minutes()
                    || self.session.lock_before_suspend() != standard.lock_before_suspend()
            }
            // The desktop's, not this shell's: there is no answer of ours to go back to.
            Tab::Apps => false,
        }
    }

    pub(crate) fn reset_general(&mut self) -> Change {
        if self.session.language() == Language::En && self.session.font_family().is_none() {
            return Change::NONE;
        }
        self.session = self.session.clone().with_appearance(Language::En, None);
        self.rebuild_font_filter();
        Change::SESSION
    }

    pub(crate) fn reset_bar_shape(&mut self) -> Change {
        let standard = BarConfig::standard().shape;
        if self.bar.shape == standard {
            return Change::NONE;
        }
        self.bar.shape = standard;
        Change::BAR
    }

    pub(crate) fn reset_bar_modules(&mut self) -> Change {
        let standard = BarConfig::standard();
        if self.bar.left == standard.left
            && self.bar.center == standard.center
            && self.bar.right == standard.right
            && self.bar.bare == standard.bare
            && self.bar.media_mode == standard.media_mode
        {
            return Change::NONE;
        }
        self.bar.left = standard.left;
        self.bar.center = standard.center;
        self.bar.right = standard.right;
        self.bar.bare = standard.bare;
        self.bar.media_mode = standard.media_mode;
        Change::BAR
    }

    pub(crate) fn is_bare(&self, slot: Slot) -> bool {
        match &self.bar.bare {
            Some(named) => named.contains(&slot),
            None => slot.floats_free_by_default(),
        }
    }

    pub(crate) fn toggle_slot_plate(&mut self, slot: Slot) -> Change {
        let bare = self.bar.bare.get_or_insert_with(|| {
            Slot::ALL
                .into_iter()
                .filter(|candidate| candidate.floats_free_by_default())
                .collect()
        });
        if let Some(pos) = bare.iter().position(|existing| *existing == slot) {
            bare.remove(pos);
        } else {
            bare.push(slot);
        }
        Change::BAR
    }

    pub(crate) fn reset_bare_default(&mut self) -> Change {
        if self.bar.bare.is_none() {
            return Change::NONE;
        }
        self.bar.bare = None;
        Change::BAR
    }

    pub(crate) fn lane_groups(&self, lane: Lane) -> &[Group] {
        match lane {
            Lane::Left => &self.bar.left,
            Lane::Center => &self.bar.center,
            Lane::Right => &self.bar.right,
        }
    }

    fn lane_groups_mut(&mut self, lane: Lane) -> &mut Vec<Group> {
        match lane {
            Lane::Left => &mut self.bar.left,
            Lane::Center => &mut self.bar.center,
            Lane::Right => &mut self.bar.right,
        }
    }

    pub(crate) fn lane_has_custom_groups(&self, lane: Lane) -> bool {
        self.lane_groups(lane).iter().any(|group| group.declared)
    }

    pub(crate) fn lane_entries(&self, lane: Lane) -> Vec<LaneEntry> {
        let groups = self.lane_groups(lane);
        let total: usize = groups.iter().map(|group| group.slots.len()).sum();
        let mut entries: Vec<LaneEntry> = Vec::with_capacity(total);
        let mut prev_slot: Option<(Slot, bool)> = None;
        for group in groups {
            for (pos, &slot) in group.slots.iter().enumerate() {
                let index = entries.len();
                let plated = !self.is_bare(slot);
                let opens_plate = if group.declared {
                    pos == 0
                } else {
                    slot_starts_island(slot)
                };
                let can_join_prev = prev_slot.is_some_and(|(prev, prev_plated)| {
                    prev_plated && plated && can_share_plate(prev, slot)
                });
                let joined_with_prev = can_join_prev && !opens_plate;
                if joined_with_prev && let Some(prev_entry) = entries.last_mut() {
                    prev_entry.joined_with_next = true;
                }
                entries.push(LaneEntry {
                    slot,
                    index,
                    total,
                    can_join_prev,
                    joined_with_prev,
                    joined_with_next: false,
                    plated,
                });
                prev_slot = Some((slot, plated));
            }
        }
        entries
    }

    pub(crate) fn hidden_slots(&self) -> Vec<Slot> {
        Slot::ALL
            .into_iter()
            .filter(|slot| self.slot_lane(*slot).is_none())
            .collect()
    }

    pub(crate) fn lane_count(&self, view: LaneView) -> usize {
        match view.lane() {
            Some(lane) => self
                .lane_groups(lane)
                .iter()
                .map(|group| group.slots.len())
                .sum(),
            None => self.hidden_slots().len(),
        }
    }

    pub(crate) fn slot_lane(&self, slot: Slot) -> Option<Lane> {
        [Lane::Left, Lane::Center, Lane::Right]
            .into_iter()
            .find(|&lane| {
                self.lane_groups(lane)
                    .iter()
                    .any(|group| group.slots.contains(&slot))
            })
    }

    /// Moves `slot` to another lane or hides it from the bar.
    pub(crate) fn move_slot_to(&mut self, slot: Slot, destination: LaneView) -> Change {
        let current = self.slot_lane(slot);
        if current == destination.lane() {
            return Change::NONE;
        }
        if let Some(old_lane) = current {
            remove_slot_from_groups(self.lane_groups_mut(old_lane), slot);
        }
        if let Some(new_lane) = destination.lane() {
            let custom = self.lane_has_custom_groups(new_lane);
            let groups = self.lane_groups_mut(new_lane);
            if custom {
                groups.push(Group {
                    slots: vec![slot],
                    declared: true,
                });
            } else {
                groups.push(Group::alone(slot));
            }
        }
        Change::BAR
    }

    /// Moves `slot` one position earlier (`delta < 0`) or later (`delta > 0`) inside its lane.
    pub(crate) fn move_slot_in_lane(&mut self, lane: Lane, slot: Slot, delta: isize) -> Change {
        if delta == 0 {
            return Change::NONE;
        }
        let groups = self.lane_groups_mut(lane);
        let Some((group_index, slot_index)) = find_slot_in_groups(groups, slot) else {
            return Change::NONE;
        };
        if delta < 0 {
            if slot_index > 0 {
                groups[group_index].slots.swap(slot_index, slot_index - 1);
                return Change::BAR;
            }
            if group_index == 0 {
                return Change::NONE;
            }
            // Swap across group boundary while keeping every group non-empty and never placing
            // workspaces inside a shared plate group.
            if groups[group_index].slots.len() == 1 && groups[group_index - 1].slots.len() == 1 {
                groups.swap(group_index, group_index - 1);
            } else {
                let moved = groups[group_index].slots.remove(0);
                let declared = groups[group_index].declared;
                if groups[group_index].slots.is_empty() {
                    groups.remove(group_index);
                }
                if groups[group_index - 1].slots.len() > 1 {
                    let prev_tail = groups[group_index - 1].slots.pop().expect("len > 1");
                    groups.insert(
                        group_index,
                        Group {
                            slots: vec![prev_tail],
                            declared: true,
                        },
                    );
                    groups.insert(
                        group_index,
                        Group {
                            slots: vec![moved],
                            declared: true,
                        },
                    );
                } else {
                    groups.insert(
                        group_index - 1,
                        Group {
                            slots: vec![moved],
                            declared,
                        },
                    );
                }
            }
            Change::BAR
        } else {
            let group_len = groups[group_index].slots.len();
            if slot_index + 1 < group_len {
                groups[group_index].slots.swap(slot_index, slot_index + 1);
                return Change::BAR;
            }
            if group_index + 1 >= groups.len() {
                return Change::NONE;
            }
            if group_len == 1 && groups[group_index + 1].slots.len() == 1 {
                groups.swap(group_index, group_index + 1);
            } else {
                let moved = groups[group_index].slots.pop().expect("valid index");
                let declared = groups[group_index].declared;
                let removed_group = groups[group_index].slots.is_empty();
                if removed_group {
                    groups.remove(group_index);
                }
                let next_index = if removed_group {
                    group_index
                } else {
                    group_index + 1
                };
                if groups[next_index].slots.len() > 1 {
                    let next_head = groups[next_index].slots.remove(0);
                    groups.insert(
                        next_index,
                        Group {
                            slots: vec![moved],
                            declared: true,
                        },
                    );
                    groups.insert(
                        next_index,
                        Group {
                            slots: vec![next_head],
                            declared: true,
                        },
                    );
                } else {
                    groups.insert(
                        next_index + 1,
                        Group {
                            slots: vec![moved],
                            declared,
                        },
                    );
                }
            }
            Change::BAR
        }
    }

    /// Joins `slot` onto the preceding plated module's group, or splits it into its own plate.
    pub(crate) fn toggle_group_with_previous(&mut self, lane: Lane, slot: Slot) -> Change {
        let bare = self.bar.bare.clone();
        let is_plated = |candidate: Slot| match bare.as_deref() {
            Some(named) => !named.contains(&candidate),
            None => !candidate.floats_free_by_default(),
        };
        if !is_plated(slot) {
            return Change::NONE;
        }
        let groups = self.lane_groups_mut(lane);
        if !groups.iter().any(|group| group.declared) {
            materialize_auto_groups(groups, is_plated);
        }
        let Some((group_index, slot_index)) = find_slot_in_groups(groups, slot) else {
            return Change::NONE;
        };
        if slot_index > 0 {
            // Split this group right before `slot_index` so `slot` opens a new explicit plate.
            let tail = groups[group_index].slots.split_off(slot_index);
            groups[group_index].declared = true;
            groups.insert(
                group_index + 1,
                Group {
                    slots: tail,
                    declared: true,
                },
            );
            return Change::BAR;
        }
        if group_index == 0 {
            return Change::NONE;
        }
        let prev_last = *groups[group_index - 1]
            .slots
            .last()
            .expect("non-empty group");
        if !is_plated(prev_last) || !can_share_plate(prev_last, slot) {
            return Change::NONE;
        }
        let merged = groups.remove(group_index);
        groups[group_index - 1].slots.extend(merged.slots);
        groups[group_index - 1].declared = true;
        Change::BAR
    }

    /// Restores automatic island grouping (`declared = false`) for every module in `lane`.
    pub(crate) fn reset_lane_auto_plates(&mut self, lane: Lane) -> Change {
        if !self.lane_has_custom_groups(lane) {
            return Change::NONE;
        }
        let groups = self.lane_groups_mut(lane);
        let flattened: Vec<Group> = groups
            .iter()
            .flat_map(|group| group.slots.iter().copied())
            .map(Group::alone)
            .collect();
        *groups = flattened;
        Change::BAR
    }

    pub(crate) fn toggle_lock_before_suspend(&mut self) -> Change {
        let idle = self.session.idle_lock_minutes();
        let lock = !self.session.lock_before_suspend();
        self.session = self.session.clone().with_session_policy(idle, lock);
        Change::SESSION
    }

    pub(crate) fn toggle_idle_lock(&mut self) -> Change {
        let next_minutes = if self.session.idle_lock_minutes() > 0 {
            self.last_nonzero_idle = self.session.idle_lock_minutes();
            0
        } else {
            self.last_nonzero_idle.clamp(1, MAX_IDLE_MINUTES)
        };
        let lock = self.session.lock_before_suspend();
        self.session = self.session.clone().with_session_policy(next_minutes, lock);
        Change::SESSION
    }

    pub(crate) fn set_idle_lock_minutes(&mut self, minutes: u32) -> Change {
        let clamped = minutes.min(MAX_IDLE_MINUTES);
        if clamped == self.session.idle_lock_minutes() {
            return Change::NONE;
        }
        if clamped > 0 {
            self.last_nonzero_idle = clamped;
        }
        let lock = self.session.lock_before_suspend();
        self.session = self.session.clone().with_session_policy(clamped, lock);
        Change::SESSION
    }

    pub(crate) fn step_idle_lock_minutes(&mut self, delta: i32) -> Change {
        let current = i32::try_from(self.session.idle_lock_minutes()).unwrap_or(0);
        if current == 0 {
            return Change::NONE;
        }
        let min = i32::try_from(MIN_IDLE_MINUTES).unwrap_or(1);
        let max = i32::try_from(MAX_IDLE_MINUTES).unwrap_or(1440);
        let next = current.saturating_add(delta).clamp(min, max) as u32;
        self.set_idle_lock_minutes(next)
    }

    pub(crate) fn reset_session(&mut self) -> Change {
        let standard = SessionConfig::standard();
        if self.session.idle_lock_minutes() == standard.idle_lock_minutes()
            && self.session.lock_before_suspend() == standard.lock_before_suspend()
        {
            return Change::NONE;
        }
        self.session = self
            .session
            .clone()
            .with_session_policy(standard.idle_lock_minutes(), standard.lock_before_suspend());
        self.last_nonzero_idle = standard.idle_lock_minutes();
        Change::SESSION
    }
}

/// Maps an active `idle_lock_minutes` (`1..=1440`) onto a slider ratio (`0.0..=1.0`).
///
/// Allocates the first 60% of rail travel to `1..=60` minutes for single-minute precision where
/// most users adjust timeouts, and the remaining 40% to `60..=1440` minutes.
pub(crate) fn idle_minutes_to_ratio(minutes: u32) -> f32 {
    let minutes = minutes.clamp(MIN_IDLE_MINUTES, MAX_IDLE_MINUTES);
    if minutes <= 60 {
        ((minutes - MIN_IDLE_MINUTES) as f32 / (60 - MIN_IDLE_MINUTES) as f32) * 0.6
    } else {
        0.6 + ((minutes - 60) as f32 / (MAX_IDLE_MINUTES - 60) as f32) * 0.4
    }
}

/// Inverse of [`idle_minutes_to_ratio`], snapping values past one hour to 15-minute steps.
pub(crate) fn ratio_to_idle_minutes(ratio: f32) -> u32 {
    let ratio = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if ratio <= 0.6 {
        let raw = MIN_IDLE_MINUTES as f32 + (ratio / 0.6) * (60 - MIN_IDLE_MINUTES) as f32;
        (raw.round() as u32).clamp(MIN_IDLE_MINUTES, 60)
    } else {
        let raw = 60.0 + ((ratio - 0.6) / 0.4) * (MAX_IDLE_MINUTES - 60) as f32;
        let stepped = (raw / 15.0).round() as u32 * 15;
        stepped.clamp(60, MAX_IDLE_MINUTES)
    }
}

/// Formats an idle lock duration concisely for display in `lang`.
pub(crate) fn format_idle_minutes(lang: Language, minutes: u32) -> String {
    i18n_format_idle_minutes(lang, minutes)
}

const fn slot_starts_island(slot: Slot) -> bool {
    match slot {
        Slot::Fixed(id) => starts_island(id),
        Slot::Tray => false,
    }
}

const fn can_share_plate(left: Slot, right: Slot) -> bool {
    !matches!(left, Slot::Fixed(ModuleId::Workspaces))
        && !matches!(right, Slot::Fixed(ModuleId::Workspaces))
}

fn find_slot_in_groups(groups: &[Group], target: Slot) -> Option<(usize, usize)> {
    for (group_index, group) in groups.iter().enumerate() {
        if let Some(slot_index) = group.slots.iter().position(|slot| *slot == target) {
            return Some((group_index, slot_index));
        }
    }
    None
}

fn remove_slot_from_groups(groups: &mut Vec<Group>, target: Slot) {
    if let Some((group_index, slot_index)) = find_slot_in_groups(groups, target) {
        groups[group_index].slots.remove(slot_index);
        if groups[group_index].slots.is_empty() {
            groups.remove(group_index);
        }
    }
}

/// Converts a flat auto-grouped lane into explicit [`Group`] runs matching Rhyven's default
/// island rules (`starts_island`, bare breaks, and standalone workspaces), so the user's first
/// manual split or join operates on the exact plates currently visible on screen.
fn materialize_auto_groups(groups: &mut Vec<Group>, is_plated: impl Fn(Slot) -> bool) {
    let slots: Vec<Slot> = groups
        .iter()
        .flat_map(|group| group.slots.iter().copied())
        .collect();
    let mut explicit: Vec<Group> = Vec::new();
    for slot in slots {
        let opens = slot_starts_island(slot) || matches!(slot, Slot::Fixed(ModuleId::Workspaces));
        let plated = is_plated(slot);
        let can_attach = !opens
            && plated
            && explicit
                .last()
                .and_then(|group| group.slots.last())
                .is_some_and(|prev| is_plated(*prev) && can_share_plate(*prev, slot));
        if can_attach {
            explicit.last_mut().expect("checked above").slots.push(slot);
        } else {
            explicit.push(Group {
                slots: vec![slot],
                declared: true,
            });
        }
    }
    *groups = explicit;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::bar::config;

    #[test]
    fn toggling_background_transitions_standard_margins_but_keeps_custom_margins() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        assert!(!model.bar.shape.ground);
        assert_eq!(model.bar.shape.margin, standard_margin(false));

        assert_eq!(model.toggle_bar_background(), Change::BAR);
        assert!(model.bar.shape.ground);
        assert_eq!(model.bar.shape.margin, standard_margin(true));

        // Customize top margin, then toggle background off: custom margin must survive.
        assert_eq!(model.set_metric(BarMetric::MarginTop, 20), Change::BAR);
        assert_eq!(model.toggle_bar_background(), Change::BAR);
        assert!(!model.bar.shape.ground);
        assert_eq!(model.metric_value(BarMetric::MarginTop), 20);
    }

    #[test]
    fn module_lane_move_reorder_grouping_and_bare_round_trip_through_toml() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());

        // Move window-title from hidden into center.
        let wt = Slot::Fixed(ModuleId::WindowTitle);
        assert!(model.hidden_slots().contains(&wt));
        assert_eq!(model.move_slot_to(wt, LaneView::Center), Change::BAR);
        assert_eq!(model.slot_lane(wt), Some(Lane::Center));
        assert!(!model.hidden_slots().contains(&wt));

        // Reorder within center: move window-title earlier.
        assert_eq!(model.move_slot_in_lane(Lane::Center, wt, -1), Change::BAR);

        // Split processor and ram in left lane, then rejoin them.
        let ram = Slot::Fixed(ModuleId::Ram);
        assert_eq!(
            model.toggle_group_with_previous(Lane::Left, ram),
            Change::BAR
        );
        assert!(model.lane_has_custom_groups(Lane::Left));
        let split_entry = model
            .lane_entries(Lane::Left)
            .into_iter()
            .find(|entry| entry.slot == ram)
            .unwrap();
        assert!(!split_entry.joined_with_prev);

        assert_eq!(
            model.toggle_group_with_previous(Lane::Left, ram),
            Change::BAR
        );
        let joined_entry = model
            .lane_entries(Lane::Left)
            .into_iter()
            .find(|entry| entry.slot == ram)
            .unwrap();
        assert!(joined_entry.joined_with_prev);

        // Toggle bare on clock and confirm TOML round-trip is complaint-free.
        let clock = Slot::Fixed(ModuleId::Clock);
        assert!(!model.is_bare(clock));
        assert_eq!(model.toggle_slot_plate(clock), Change::BAR);
        assert!(model.is_bare(clock));

        let serialized = config::format(&model.bar);
        let (parsed, complaints) = config::parse(&serialized);
        assert!(complaints.is_empty(), "{complaints:?}\n{serialized}");
        assert_eq!(parsed, model.bar);

        // Auto plates and default bare cleanly restore defaults.
        assert_eq!(model.reset_lane_auto_plates(Lane::Left), Change::BAR);
        assert!(!model.lane_has_custom_groups(Lane::Left));
        assert_eq!(model.reset_bare_default(), Change::BAR);
        assert!(model.bar.bare.is_none());
    }

    #[test]
    fn workspaces_never_joins_with_adjacent_module() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let proc_slot = Slot::Fixed(ModuleId::Processor);
        let entry = model
            .lane_entries(Lane::Left)
            .into_iter()
            .find(|entry| entry.slot == proc_slot)
            .unwrap();
        assert!(!entry.can_join_prev);
        assert_eq!(
            model.toggle_group_with_previous(Lane::Left, proc_slot),
            Change::NONE
        );
    }

    #[test]
    fn session_idle_toggle_remembers_last_nonzero_timeout_and_slider_maps_full_range() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        assert_eq!(model.set_idle_lock_minutes(25), Change::SESSION);
        assert_eq!(model.toggle_idle_lock(), Change::SESSION);
        assert_eq!(model.session.idle_lock_minutes(), 0);
        assert_eq!(model.toggle_idle_lock(), Change::SESSION);
        assert_eq!(model.session.idle_lock_minutes(), 25);

        assert_eq!(ratio_to_idle_minutes(0.0), MIN_IDLE_MINUTES);
        assert_eq!(ratio_to_idle_minutes(idle_minutes_to_ratio(15)), 15);
        assert_eq!(ratio_to_idle_minutes(idle_minutes_to_ratio(60)), 60);
        assert_eq!(ratio_to_idle_minutes(1.0), MAX_IDLE_MINUTES);
        assert_eq!(format_idle_minutes(Language::En, 0), "Off");
        assert_eq!(format_idle_minutes(Language::Es, 0), "Apagado");
        assert_eq!(format_idle_minutes(Language::En, 10), "10 min");
        assert_eq!(format_idle_minutes(Language::En, 60), "1h");
        assert_eq!(format_idle_minutes(Language::En, 95), "1h 35m");

        // Stepping down stops at 1 min while enabled (disable via the toggle switch instead).
        assert_eq!(model.set_idle_lock_minutes(1), Change::SESSION);
        assert_eq!(model.step_idle_lock_minutes(-1), Change::NONE);
        assert_eq!(model.session.idle_lock_minutes(), 1);
    }

    #[test]
    fn default_auto_plate_entries_reflect_live_bar_grouping_and_never_join_bare_modules() {
        let model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        let left = model.lane_entries(Lane::Left);
        // Left default: Workspaces | Processor + Ram + Temperature | Tray (bare).
        let proc_e = left
            .iter()
            .find(|e| e.slot == Slot::Fixed(ModuleId::Processor))
            .unwrap();
        let ram_e = left
            .iter()
            .find(|e| e.slot == Slot::Fixed(ModuleId::Ram))
            .unwrap();
        let temp_e = left
            .iter()
            .find(|e| e.slot == Slot::Fixed(ModuleId::Temperature))
            .unwrap();
        let tray_e = left.iter().find(|e| e.slot == Slot::Tray).unwrap();

        assert!(!proc_e.joined_with_prev);
        assert!(proc_e.joined_with_next);
        assert!(ram_e.can_join_prev && ram_e.joined_with_prev && ram_e.joined_with_next);
        assert!(temp_e.can_join_prev && temp_e.joined_with_prev && !temp_e.joined_with_next);
        assert!(!tray_e.plated && !tray_e.can_join_prev && !tray_e.joined_with_prev);
    }

    #[test]
    fn scoped_resets_only_touch_their_own_tab() {
        let mut model = SettingsModel::new(BarConfig::standard(), SessionConfig::standard());
        assert!(!model.active_tab_is_modified());

        // Customize both bar shape and modules.
        assert_eq!(model.set_metric(BarMetric::MarginTop, 20), Change::BAR);
        let wt = Slot::Fixed(ModuleId::WindowTitle);
        assert_eq!(model.move_slot_to(wt, LaneView::Center), Change::BAR);

        model.tab = Tab::Bar;
        assert!(model.active_tab_is_modified());
        assert_eq!(model.reset_bar_shape(), Change::BAR);
        assert!(!model.active_tab_is_modified());
        // Module customization must survive resetting the Bar shape tab.
        assert_eq!(model.slot_lane(wt), Some(Lane::Center));

        model.tab = Tab::Modules;
        assert!(model.active_tab_is_modified());
        assert_eq!(model.reset_bar_modules(), Change::BAR);
        assert!(!model.active_tab_is_modified());
        assert_eq!(model.slot_lane(wt), None);

        // General and Session resets stay independent from each other.
        assert_eq!(model.set_language(Language::Es), Change::SESSION);
        assert_eq!(model.set_font_family(Some("Inter".into())), Change::SESSION);
        assert_eq!(model.set_idle_lock_minutes(30), Change::SESSION);

        model.tab = Tab::General;
        assert!(model.active_tab_is_modified());
        assert_eq!(model.reset_general(), Change::SESSION);
        assert_eq!(model.language(), Language::En);
        assert_eq!(model.session.font_family(), None);
        assert_eq!(model.session.idle_lock_minutes(), 30);

        model.tab = Tab::Session;
        assert!(model.active_tab_is_modified());
        assert_eq!(model.reset_session(), Change::SESSION);
        assert_eq!(model.session.idle_lock_minutes(), 10);
    }

    #[test]
    fn font_search_prioritizes_prefix_matches_and_preserves_system_default() {
        let mut model = SettingsModel::with_fonts(
            BarConfig::standard(),
            SessionConfig::standard(),
            vec![
                "Adwaita Sans".into(),
                "DejaVu Sans".into(),
                "Inter".into(),
                "JetBrains Mono".into(),
                "Ubuntu Inter".into(),
            ],
        );
        let (has_default, all) = model.filtered_fonts();
        assert!(has_default);
        assert_eq!(all.len(), 5);

        assert!(model.edit_font_query(|query| query.insert("inter")));
        let (has_default, hits) = model.filtered_fonts();
        assert!(!has_default);
        assert_eq!(hits, ["Inter", "Ubuntu Inter"]);
    }

    #[test]
    fn moving_workspaces_across_a_multi_slot_group_never_places_it_inside_a_shared_group() {
        let ws = Slot::Fixed(ModuleId::Workspaces);
        let a = Slot::Fixed(ModuleId::Processor);
        let b = Slot::Fixed(ModuleId::Ram);
        let mut bar = BarConfig::standard();
        bar.left = vec![
            Group {
                slots: vec![a, b],
                declared: true,
            },
            Group {
                slots: vec![ws],
                declared: true,
            },
        ];
        let mut model = SettingsModel::new(bar, SessionConfig::standard());
        assert_eq!(model.move_slot_in_lane(Lane::Left, ws, -1), Change::BAR);
        for group in model.lane_groups(Lane::Left) {
            if group.slots.contains(&ws) {
                assert_eq!(
                    group.slots.len(),
                    1,
                    "workspaces must stay on its own plate"
                );
            }
        }
    }

    #[test]
    fn every_slot_meta_uses_nonempty_glyph_and_label() {
        for slot in Slot::ALL {
            let meta = slot_meta(slot);
            assert!(!meta.glyph.is_empty());
            assert!(!meta.label.is_empty());
        }
    }

    #[test]
    fn reordering_across_multi_slot_group_boundaries_moves_by_one_without_dropping_slots() {
        let a = Slot::Fixed(ModuleId::Processor);
        let b = Slot::Fixed(ModuleId::Ram);
        let c = Slot::Fixed(ModuleId::Temperature);
        let d = Slot::Fixed(ModuleId::Battery);
        let mut bar = BarConfig::standard();
        bar.left = vec![
            Group {
                slots: vec![a, b],
                declared: true,
            },
            Group {
                slots: vec![c, d],
                declared: true,
            },
        ];
        let mut model = SettingsModel::new(bar, SessionConfig::standard());
        let order = |m: &SettingsModel| -> Vec<Slot> {
            m.lane_entries(Lane::Left)
                .into_iter()
                .map(|entry| entry.slot)
                .collect()
        };

        // Move B down past C across the group boundary -> [A, C, B, D].
        assert_eq!(model.move_slot_in_lane(Lane::Left, b, 1), Change::BAR);
        assert_eq!(order(&model), vec![a, c, b, d]);
        assert!(
            model
                .lane_groups(Lane::Left)
                .iter()
                .all(|g| !g.slots.is_empty())
        );

        // Move B back up past C -> [A, B, C, D].
        assert_eq!(model.move_slot_in_lane(Lane::Left, b, -1), Change::BAR);
        assert_eq!(order(&model), vec![a, b, c, d]);
        assert!(
            model
                .lane_groups(Lane::Left)
                .iter()
                .all(|g| !g.slots.is_empty())
        );
    }
}
