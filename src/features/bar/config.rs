//! Which modules the bar shows, in the order a person wrote down.
//!
//! Order and presence only. What a module *says* is not configurable here and a spacing is not
//! either — those are the next questions, and answering them early would fix a shape for them
//! before anyone has asked one.
//!
//! Absence of a file is not a state to handle: [`BarConfig::standard`] is the order this shell has
//! always drawn, so a machine with no configuration and a machine whose configuration names
//! exactly that order run the same code down the same path.
//!
//! A name this shell does not know is skipped and reported rather than refusing the file. The
//! cost of the two is not symmetric: a skipped name loses one module, which the person can see
//! and fix, while a refused file loses every choice they made and looks exactly like the shell
//! ignoring them.

use super::layout::{BarShape, Edges, Rounding, Spacing, standard_margin};
use super::model::{ModuleContent, ModuleId, floats_free, starts_island};

/// Far past any bar anyone arranges. Read before parsing, so a replaced file is refused whole
/// rather than half-read.
pub(crate) const MAX_BYTES: usize = 4096;
/// More entries than there are modules, several times over. A list longer than this is not a bar
/// somebody arranged.
const MAX_ENTRIES: usize = 64;

/// One entry of a lane.
///
/// Not a [`ModuleId`], because a tray item's id carries the handle the runtime assigned it and a
/// person writing a file has no handle to write. `tray` names every item at once, which is also
/// what somebody means by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    /// One module, named exactly.
    Fixed(ModuleId),
    /// Every tray item, keeping the order the applications were discovered in.
    Tray,
}

impl Slot {
    /// Every slot this bar recognizes, in display order for configuration UIs.
    pub(crate) const ALL: [Self; 19] = [
        Self::Fixed(ModuleId::Workspaces),
        Self::Fixed(ModuleId::WindowTitle),
        Self::Fixed(ModuleId::Media),
        Self::Fixed(ModuleId::Processor),
        Self::Fixed(ModuleId::Ram),
        Self::Fixed(ModuleId::Temperature),
        Self::Tray,
        Self::Fixed(ModuleId::ControlCenter),
        Self::Fixed(ModuleId::Clock),
        Self::Fixed(ModuleId::PowerProfile),
        Self::Fixed(ModuleId::NetworkThroughput),
        Self::Fixed(ModuleId::Wifi),
        Self::Fixed(ModuleId::Bluetooth),
        Self::Fixed(ModuleId::Sound),
        Self::Fixed(ModuleId::Microphone),
        Self::Fixed(ModuleId::Backlight),
        Self::Fixed(ModuleId::Battery),
        Self::Fixed(ModuleId::Notifications),
        Self::Fixed(ModuleId::Date),
    ];

    /// The name a person writes for this slot, and the only spelling this shell answers to.
    const NAMES: [(&'static str, Self); 19] = [
        ("processor", Self::Fixed(ModuleId::Processor)),
        ("ram", Self::Fixed(ModuleId::Ram)),
        ("temperature", Self::Fixed(ModuleId::Temperature)),
        ("tray", Self::Tray),
        // Named for the reading rather than for the subject: `network` beside a `wifi` entry reads
        // as a second wireless indicator, and this is the bytes moving in either direction.
        ("throughput", Self::Fixed(ModuleId::NetworkThroughput)),
        ("wifi", Self::Fixed(ModuleId::Wifi)),
        ("bluetooth", Self::Fixed(ModuleId::Bluetooth)),
        ("sound", Self::Fixed(ModuleId::Sound)),
        ("microphone", Self::Fixed(ModuleId::Microphone)),
        ("backlight", Self::Fixed(ModuleId::Backlight)),
        ("battery", Self::Fixed(ModuleId::Battery)),
        ("date", Self::Fixed(ModuleId::Date)),
        ("notifications", Self::Fixed(ModuleId::Notifications)),
        ("clock", Self::Fixed(ModuleId::Clock)),
        ("workspaces", Self::Fixed(ModuleId::Workspaces)),
        ("window-title", Self::Fixed(ModuleId::WindowTitle)),
        ("media", Self::Fixed(ModuleId::Media)),
        ("control-center", Self::Fixed(ModuleId::ControlCenter)),
        ("power-profile", Self::Fixed(ModuleId::PowerProfile)),
    ];

    /// The canonical TOML spelling for this slot.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Fixed(ModuleId::Processor) => "processor",
            Self::Fixed(ModuleId::Ram) => "ram",
            Self::Fixed(ModuleId::Temperature) => "temperature",
            Self::Tray | Self::Fixed(ModuleId::Tray(_)) => "tray",
            Self::Fixed(ModuleId::NetworkThroughput) => "throughput",
            Self::Fixed(ModuleId::Wifi) => "wifi",
            Self::Fixed(ModuleId::Bluetooth) => "bluetooth",
            Self::Fixed(ModuleId::Sound) => "sound",
            Self::Fixed(ModuleId::Microphone) => "microphone",
            Self::Fixed(ModuleId::Backlight) => "backlight",
            Self::Fixed(ModuleId::Battery) => "battery",
            Self::Fixed(ModuleId::Date) => "date",
            Self::Fixed(ModuleId::Notifications) => "notifications",
            Self::Fixed(ModuleId::Clock) => "clock",
            Self::Fixed(ModuleId::Workspaces) => "workspaces",
            Self::Fixed(ModuleId::WindowTitle) => "window-title",
            Self::Fixed(ModuleId::Media) => "media",
            Self::Fixed(ModuleId::ControlCenter) => "control-center",
            Self::Fixed(ModuleId::PowerProfile) => "power-profile",
        }
    }

    /// Whether this slot floats without a plate when `bare` is not explicitly configured.
    pub(crate) const fn floats_free_by_default(self) -> bool {
        match self {
            Self::Fixed(id) => floats_free(id),
            Self::Tray => floats_free(ModuleId::Tray(0)),
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, slot)| *slot)
    }

    /// Whether a module the runtime built belongs in this slot.
    const fn holds(self, id: ModuleId) -> bool {
        match self {
            Self::Fixed(wanted) => matches!(
                (wanted, id),
                (ModuleId::Processor, ModuleId::Processor)
                    | (ModuleId::Ram, ModuleId::Ram)
                    | (ModuleId::Temperature, ModuleId::Temperature)
                    | (ModuleId::NetworkThroughput, ModuleId::NetworkThroughput)
                    | (ModuleId::Wifi, ModuleId::Wifi)
                    | (ModuleId::Bluetooth, ModuleId::Bluetooth)
                    | (ModuleId::Sound, ModuleId::Sound)
                    | (ModuleId::Microphone, ModuleId::Microphone)
                    | (ModuleId::Backlight, ModuleId::Backlight)
                    | (ModuleId::Battery, ModuleId::Battery)
                    | (ModuleId::Date, ModuleId::Date)
                    | (ModuleId::Notifications, ModuleId::Notifications)
                    | (ModuleId::ControlCenter, ModuleId::ControlCenter)
                    | (ModuleId::PowerProfile, ModuleId::PowerProfile)
                    | (ModuleId::Clock, ModuleId::Clock)
                    | (ModuleId::Workspaces, ModuleId::Workspaces)
                    | (ModuleId::WindowTitle, ModuleId::WindowTitle)
                    | (ModuleId::Media, ModuleId::Media)
            ),
            Self::Tray => matches!(id, ModuleId::Tray(_)),
        }
    }
}

/// One plate's worth of a lane.
///
/// A list inside a lane is a group of modules sharing one plate; a bare name is a group of one.
/// A lane written flat — every entry a group of one — keeps this shell's own rule for where the
/// plates fall, because a person who wrote no brackets has not asked to decide it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Group {
    pub(crate) slots: Vec<Slot>,
    /// Whether the file said so, as against a bare name that says nothing about plates.
    pub(crate) declared: bool,
}

impl Group {
    pub(crate) fn alone(slot: Slot) -> Self {
        Self {
            slots: vec![slot],
            declared: false,
        }
    }
}

/// Everything the file says: the three lanes, what carries no plate, and what the bar sits on.
///
/// Named for the file rather than for the lanes it mostly holds, because the ground under them is
/// the file's answer too and is not a lane.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BarConfig {
    pub(crate) media_mode: MediaMode,
    /// How the bar is held in from the screen, how far its corners are turned, and whether it
    /// paints a plate of its own. One value, because the geometry reads them together.
    pub(crate) shape: BarShape,
    /// The modules the file said nothing is drawn under, and nothing when it did not say.
    ///
    /// A list of its own rather than a property of a group, because that is what it is: neither a
    /// tray icon nor either of the marks the row draws a size up wants a plate in any lane.
    /// Naming it replaces this shell's own answer rather than adding to it, the way naming a lane
    /// replaces that lane — so `bare = []` plates everything.
    ///
    /// An option rather than a list this shell fills in, because [`Self::arrange`]
    /// overwrites what a module was built with: a list here would be the only answer that ever
    /// reached a bar, while [`floats_free`] carried the same decision beside it and never decided
    /// anything. Written both ways they could disagree, and one of them would be the one nobody
    /// saw. Nothing here means that one owner.
    pub(crate) bare: Option<Vec<Slot>>,
    pub(crate) left: Vec<Group>,
    /// What sits in the middle, the clock among it. Split at the clock when it is placed, so the
    /// entries before it and after it end up either side of its plate.
    pub(crate) center: Vec<Group>,
    pub(crate) right: Vec<Group>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaMode {
    Compact,
    Normal,
    Full,
}

impl MediaMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Normal => "Normal",
            Self::Full => "Full",
        }
    }
}

impl BarConfig {
    /// What this shell draws when nobody has said otherwise.
    ///
    /// The split follows what a module is: the left cluster reports on this machine's own load,
    /// the right on everything it talks to — devices, links, and the notifications they produce.
    pub(crate) fn standard() -> Self {
        let fixed = |id| Group::alone(Slot::Fixed(id));
        Self {
            shape: BarShape::standard(),
            media_mode: MediaMode::Normal,
            bare: None,
            left: vec![
                fixed(ModuleId::Workspaces),
                fixed(ModuleId::Processor),
                fixed(ModuleId::Ram),
                fixed(ModuleId::Temperature),
                Group::alone(Slot::Tray),
            ],
            center: vec![
                fixed(ModuleId::ControlCenter),
                Group::alone(Slot::Fixed(ModuleId::Clock)),
                fixed(ModuleId::PowerProfile),
            ],
            right: vec![
                fixed(ModuleId::NetworkThroughput),
                fixed(ModuleId::Wifi),
                fixed(ModuleId::Bluetooth),
                fixed(ModuleId::Sound),
                fixed(ModuleId::Backlight),
                fixed(ModuleId::Battery),
                fixed(ModuleId::Microphone),
                fixed(ModuleId::Notifications),
                fixed(ModuleId::Date),
            ],
        }
    }

    /// Whether any lane names this module — which is what makes its reading worth gathering.
    ///
    /// The samplers ask this before spending their tick. A module the pool holds and no lane
    /// names is dropped by `arrange`, so everything gathered for it was a file read and a redraw
    /// for a number on no screen: the throughput moves nearly every second, and a bar whose file
    /// dropped it was repainting on every move of a reading nobody could see.
    ///
    /// Lanes only, deliberately: `bare` styles modules, it does not seat them, so a name that
    /// appears there alone is still a module nothing draws.
    pub(crate) fn shows(&self, id: ModuleId) -> bool {
        self.left
            .iter()
            .chain(&self.center)
            .chain(&self.right)
            .flat_map(|group| group.slots.iter())
            .any(|slot| slot.holds(id))
    }

    /// Sorts everything the runtime could build into the two clusters.
    ///
    /// The pool is what this machine *can* show and the lanes are what somebody *wants* shown, and
    /// a module needs both. Hardware that is not there contributes nothing to the pool, so naming
    /// a battery on a desktop is not an error — it is a preference the machine cannot satisfy, and
    /// the same file works on the laptop it was written for.
    ///
    /// A module the pool holds and neither lane names is dropped. That is how a module is removed.
    pub(crate) fn arrange(&self, pool: Vec<ModuleContent>) -> Arranged {
        let mut pool: Vec<Option<ModuleContent>> = pool.into_iter().map(Some).collect();
        let bare = self.bare.as_deref();
        let mut take = |groups: &[Group]| {
            let mut taken: Vec<ModuleContent> = Vec::new();
            for group in groups {
                let opened = taken.len();
                for slot in &group.slots {
                    for held in &mut pool {
                        if held.as_ref().is_some_and(|module| slot.holds(module.id))
                            && let Some(module) = held.take()
                        {
                            taken.push(module);
                            // A fixed slot names one module; only `tray` keeps looking.
                            if !matches!(slot, Slot::Tray) {
                                break;
                            }
                        }
                    }
                }
                // Where the plate falls, stamped as the row is built: the file's answer when it
                // grouped, and this shell's own when it did not. The layout is handed a row and
                // asked where the plates go; it has no file to consult.
                for (offset, module) in taken.iter_mut().skip(opened).enumerate() {
                    module.opens_plate = if group.declared {
                        offset == 0
                    } else {
                        starts_island(module.id)
                    };
                    module.plated = match bare {
                        Some(named) => !named.iter().any(|slot| slot.holds(module.id)),
                        None => !floats_free(module.id),
                    };
                }
            }
            taken
        };
        // The center first: it is what the other two stop against, so it takes what it names
        // before either cluster can claim it.
        let center = take(&self.center);
        let left = take(&self.left);
        let right = take(&self.right);
        Arranged {
            left,
            center,
            right,
        }
    }
}

/// Everything the bar draws, in the three places it draws them.
#[derive(Debug, Default)]
pub(crate) struct Arranged {
    pub(crate) left: Vec<ModuleContent>,
    /// Centered on the bar itself, not on the room its neighbours left over.
    pub(crate) center: Vec<ModuleContent>,
    pub(crate) right: Vec<ModuleContent>,
}

impl Arranged {
    /// The same modules as the layout wants them: three places, borrowed.
    pub(crate) fn modules(&self) -> super::layout::BarModules<'_> {
        super::layout::BarModules {
            left: &self.left,
            center: &self.center,
            right: &self.right,
        }
    }
}

/// Reads the lanes out of a file, with everything it could not use.
///
/// The complaints are returned rather than logged here: this module is pure, and what a shell does
/// about a line it did not understand — write it to a log, say nothing — belongs to whoever owns
/// the log.
pub(crate) fn parse(text: &str) -> (BarConfig, Vec<String>) {
    let mut complaints = Vec::new();
    if text.len() > MAX_BYTES {
        complaints.push(format!("bar.toml is larger than {MAX_BYTES} bytes"));
        return (BarConfig::standard(), complaints);
    }

    let mut lanes = BarConfig::standard();
    let mut media_seen = false;
    let mut seen = (false, false, false, false, false, false);
    // Collected rather than applied, and resolved once the whole file has been read. What a side
    // falls back to depends on whether the bar has a ground, and `background` may be written
    // after `[bar.margin]` — so a side answered as it was read would answer to half the file.
    let mut margins: [Option<f32>; 4] = [None; 4];
    // The padding falls back to nothing whatever the file said elsewhere, but it is collected the
    // same way so a side given twice is reported the same way too.
    let mut paddings: [Option<f32>; 4] = [None; 4];
    let mut spacings: [Option<f32>; 5] = [None; 5];
    let mut table: Option<String> = None;
    let mut pending: Option<(String, String)> = None;

    for (number, raw) in text.lines().enumerate() {
        let line = number + 1;
        let content = strip_comment(raw).trim();
        if content.is_empty() {
            continue;
        }

        // A value that spans lines keeps collecting until its bracket closes.
        if let Some((key, mut collected)) = pending.take() {
            collected.push(' ');
            collected.push_str(content);
            if balanced(&collected) {
                apply(
                    &key,
                    &collected,
                    line,
                    &mut lanes,
                    &mut seen,
                    &mut complaints,
                );
            } else {
                pending = Some((key, collected));
            }
            continue;
        }

        if let Some(name) = content
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            table = Some(name.trim().to_owned());
            continue;
        }

        let Some((key, value)) = content.split_once('=') else {
            complaints.push(format!("line {line}: not a table header or a key"));
            continue;
        };
        let (key, value) = (key.trim().to_owned(), value.trim().to_owned());
        match table.as_deref() {
            Some("bar") => {}
            Some("bar.media") => {
                match (key.as_str(), value.as_str(), media_seen) {
                    ("mode", _, true) => {
                        complaints.push(format!("line {line}: duplicate media mode"))
                    }
                    ("mode", mode, false) => {
                        lanes.media_mode = match mode {
                            "\"compact\"" => MediaMode::Compact,
                            "\"normal\"" => MediaMode::Normal,
                            "\"full\"" => MediaMode::Full,
                            _ => {
                                complaints
                                    .push(format!("line {line}: expected compact, normal or full"));
                                continue;
                            }
                        };
                        media_seen = true;
                    }
                    _ => complaints.push(format!("line {line}: unknown media key `{key}`")),
                }
                continue;
            }
            Some("bar.margin") => {
                apply_edges("margin", &key, &value, line, &mut margins, &mut complaints);
                continue;
            }
            Some("bar.padding") => {
                apply_edges(
                    "padding",
                    &key,
                    &value,
                    line,
                    &mut paddings,
                    &mut complaints,
                );
                continue;
            }
            Some("bar.spacing") => {
                apply_spacing(&key, &value, line, &mut spacings, &mut complaints);
                continue;
            }
            _ => {
                complaints.push(format!(
                    "line {line}: `{key}` is outside [bar] and was ignored"
                ));
                continue;
            }
        }
        if balanced(&value) {
            apply(&key, &value, line, &mut lanes, &mut seen, &mut complaints);
        } else {
            pending = Some((key, value));
        }
    }

    if let Some((key, _)) = pending {
        complaints.push(format!("`{key}` was never closed"));
    }

    // Now that the ground is known: every side the file did not name takes this shell's answer
    // for the bar it asked for, and a bar with a plate hangs evenly.
    lanes.shape.margin = standard_margin(lanes.shape.ground);
    lanes.shape.padding = Edges::ZERO;
    lanes.shape.spacing = Spacing::STANDARD;
    {
        let measures = [
            &mut lanes.shape.spacing.plate,
            &mut lanes.shape.spacing.module,
            &mut lanes.shape.spacing.reading,
            &mut lanes.shape.spacing.padding,
            &mut lanes.shape.spacing.pills,
        ];
        for (measure, given) in measures.into_iter().zip(spacings) {
            if let Some(given) = given {
                *measure = given;
            }
        }
    }
    for (edges, given) in [
        (&mut lanes.shape.margin, margins),
        (&mut lanes.shape.padding, paddings),
    ] {
        let sides = [
            &mut edges.top,
            &mut edges.bottom,
            &mut edges.left,
            &mut edges.right,
        ];
        for (side, given) in sides.into_iter().zip(given) {
            if let Some(given) = given {
                *side = given;
            }
        }
    }
    (lanes, complaints)
}

/// Everything before an unquoted `#`.
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (index, character) in line.char_indices() {
        match character {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Whether a value has as many closing brackets as opening ones.
fn balanced(value: &str) -> bool {
    value.matches('[').count() == value.matches(']').count()
}

/// One side of an inset, in logical pixels.
///
/// Bounded, because both of these reach the exclusive zone: the room the bar reserves is room no
/// window can enter, and neither the wallpaper a bar floats on nor the air inside it is a way to
/// hand the bar the screen. A number past the cap is refused with its own line rather than
/// clamped silently, so a mistyped digit is something a person is told about.
pub(crate) const MAX_EDGE: f32 = 64.0;

/// Serializes a [`BarConfig`] into the bounded TOML subset [`parse`] accepts.
///
/// Produces canonical, deterministic output that always round-trips through [`parse`] without
/// complaints and stays well within [`MAX_BYTES`].
pub(crate) fn format(config: &BarConfig) -> String {
    use std::fmt::Write;

    let mut out = String::with_capacity(512);
    out.push_str("[bar]\n");
    let _ = writeln!(out, "left = {}", format_lane(&config.left));
    let _ = writeln!(out, "center = {}", format_lane(&config.center));
    let _ = writeln!(out, "right = {}", format_lane(&config.right));
    if let Some(bare) = &config.bare {
        let _ = writeln!(out, "bare = {}", format_slots(bare));
    }
    let _ = writeln!(out, "background = {}", config.shape.ground);
    let rounded = sanitize_nonnegative(config.shape.rounding.radius());
    let _ = writeln!(out, "rounded = {}", format_number(rounded));

    let margin = config.shape.margin;
    out.push_str("\n[bar.margin]\n");
    let _ = writeln!(out, "top = {}", format_edge(margin.top));
    let _ = writeln!(out, "bottom = {}", format_edge(margin.bottom));
    let _ = writeln!(out, "left = {}", format_edge(margin.left));
    let _ = writeln!(out, "right = {}", format_edge(margin.right));

    let padding = config.shape.padding;
    out.push_str("\n[bar.padding]\n");
    let _ = writeln!(out, "top = {}", format_edge(padding.top));
    let _ = writeln!(out, "bottom = {}", format_edge(padding.bottom));
    let _ = writeln!(out, "left = {}", format_edge(padding.left));
    let _ = writeln!(out, "right = {}", format_edge(padding.right));

    let spacing = config.shape.spacing;
    out.push_str("\n[bar.spacing]\n");
    let _ = writeln!(out, "plate = {}", format_edge(spacing.plate));
    let _ = writeln!(out, "module = {}", format_edge(spacing.module));
    let _ = writeln!(out, "reading = {}", format_edge(spacing.reading));
    let _ = writeln!(out, "padding = {}", format_edge(spacing.padding));
    let _ = writeln!(out, "pills = {}", format_edge(spacing.pills));
    if config.shows(ModuleId::Media) || config.media_mode != MediaMode::Normal {
        let _ = writeln!(
            out,
            "\n[bar.media]\nmode = \"{}\"",
            config.media_mode.label().to_ascii_lowercase()
        );
    }

    out
}

fn format_lane(groups: &[Group]) -> String {
    let mut parts = Vec::with_capacity(groups.len());
    for group in groups {
        if group.slots.is_empty() {
            continue;
        }
        if group.declared || group.slots.len() > 1 {
            parts.push(format_slots(&group.slots));
        } else {
            parts.push(format!("\"{}\"", group.slots[0].name()));
        }
    }
    format!("[{}]", parts.join(", "))
}

fn format_slots(slots: &[Slot]) -> String {
    let items: Vec<String> = slots
        .iter()
        .map(|slot| format!("\"{}\"", slot.name()))
        .collect();
    format!("[{}]", items.join(", "))
}

fn sanitize_nonnegative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn format_edge(value: f32) -> String {
    let clamped = if value.is_finite() {
        value.clamp(0.0, MAX_EDGE)
    } else {
        0.0
    };
    format_number(clamped)
}

fn format_number(value: f32) -> String {
    let rounded = value.round();
    if (value - rounded).abs() < 0.001 {
        format!("{}", rounded as u32)
    } else {
        let raw = format!("{value:.2}");
        raw.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// One measure of `[bar.spacing]`, in logical pixels.
///
/// The same bound the edges keep, for the same reason: several of these reach the row's width and
/// none of them is a way to hand the bar the screen. Zero is allowed everywhere — a gap of
/// nothing between two things is a choice; a gap where there is only one thing never existed to
/// be set.
fn apply_spacing(
    key: &str,
    value: &str,
    line: usize,
    measures: &mut [Option<f32>; 5],
    complaints: &mut Vec<String>,
) {
    let index = match key {
        "plate" => 0,
        "module" => 1,
        "reading" => 2,
        "padding" => 3,
        "pills" => 4,
        other => {
            complaints.push(format!(
                "line {line}: `{other}` is not a measure; [bar.spacing] takes plate, module, \
                 reading, padding, pills"
            ));
            return;
        }
    };
    let Ok(given) = value.trim().parse::<f32>() else {
        complaints.push(format!("line {line}: `spacing.{key}` is not a number"));
        return;
    };
    if !(0.0..=MAX_EDGE).contains(&given) {
        complaints.push(format!(
            "line {line}: `spacing.{key}` is outside 0 to {MAX_EDGE}"
        ));
        return;
    }
    if measures[index].replace(given).is_some() {
        complaints.push(format!("line {line}: `spacing.{key}` was already given"));
    }
}

fn apply_edges(
    what: &str,
    key: &str,
    value: &str,
    line: usize,
    sides: &mut [Option<f32>; 4],
    complaints: &mut Vec<String>,
) {
    let index = match key {
        "top" => 0,
        "bottom" => 1,
        "left" => 2,
        "right" => 3,
        other => {
            complaints.push(format!(
                "line {line}: `{other}` is not a side; [bar.{what}] takes top, bottom, left, right"
            ));
            return;
        }
    };
    // Named by its table as well as its side. Two tables take the same four names, so `top`
    // alone leaves a person to work out which of them was refused.
    let Ok(given) = value.trim().parse::<f32>() else {
        complaints.push(format!("line {line}: `{what}.{key}` is not a number"));
        return;
    };
    if !(0.0..=MAX_EDGE).contains(&given) {
        complaints.push(format!(
            "line {line}: `{what}.{key}` is outside 0 to {MAX_EDGE}"
        ));
        return;
    }
    if sides[index].replace(given).is_some() {
        complaints.push(format!("line {line}: `{what}.{key}` was already given"));
    }
}

fn apply(
    key: &str,
    value: &str,
    line: usize,
    lanes: &mut BarConfig,
    seen: &mut (bool, bool, bool, bool, bool, bool),
    complaints: &mut Vec<String>,
) {
    // Answered before the value is read as a list, because neither is one.
    if key == "rounded" {
        if std::mem::replace(&mut seen.5, true) {
            complaints.push(format!("line {line}: `rounded` was already given"));
        }
        let trimmed = value.trim();
        // A number and nothing else. Any value past half the height it turns is a capsule, so
        // there is nothing a word for the ceiling would say that a large number does not.
        if let Ok(radius) = trimmed.parse::<f32>()
            && radius >= 0.0
        {
            lanes.shape.rounding = Rounding::new(radius);
        } else {
            complaints.push(format!(
                "line {line}: `rounded` is a number from zero up, not `{trimmed}`"
            ));
        }
        return;
    }
    if key == "background" {
        if std::mem::replace(&mut seen.4, true) {
            complaints.push(format!("line {line}: `background` was already given"));
        }
        match value.trim() {
            "true" => lanes.shape.ground = true,
            "false" => lanes.shape.ground = false,
            other => complaints.push(format!(
                "line {line}: `background` is `true` or `false`, not `{other}`"
            )),
        }
        return;
    }
    let slots = match names(value, line, complaints) {
        Some(slots) => slots,
        None => return,
    };
    match key {
        "center" => {
            if std::mem::replace(&mut seen.2, true) {
                complaints.push(format!("line {line}: `center` was already given"));
            }
            lanes.center = slots;
        }
        "bare" => {
            if std::mem::replace(&mut seen.3, true) {
                complaints.push(format!("line {line}: `bare` was already given"));
            }
            lanes.bare = Some(slots.into_iter().flat_map(|group| group.slots).collect());
        }
        "left" => {
            if std::mem::replace(&mut seen.0, true) {
                complaints.push(format!("line {line}: `left` was already given"));
            }
            lanes.left = slots;
        }
        "right" => {
            if std::mem::replace(&mut seen.1, true) {
                complaints.push(format!("line {line}: `right` was already given"));
            }
            lanes.right = slots;
        }
        other => complaints.push(format!("line {line}: `{other}` is not a lane of this bar")),
    }
}

/// The groups named by an array, or nothing when the value is not one.
///
/// A nested list is one plate; a bare name is a group of one that says nothing about plates. The
/// two are told apart so a lane written flat keeps this shell's own rule for where they fall.
fn names(value: &str, line: usize, complaints: &mut Vec<String>) -> Option<Vec<Group>> {
    let Some(inner) = value
        .trim()
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        complaints.push(format!(
            "line {line}: a lane is a list of names in brackets"
        ));
        return None;
    };
    let mut groups: Vec<Group> = Vec::new();
    for entry in split_entries(inner) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        // A list inside the list: one plate under everything it holds.
        if let Some(members) = entry.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            let mut slots = Vec::new();
            for member in members.split(',') {
                if let Some(slot) = quoted(member.trim(), line, complaints)
                    && !slots.contains(&slot)
                {
                    slots.push(slot);
                }
            }
            if !slots.is_empty() {
                groups.push(Group {
                    slots,
                    declared: true,
                });
            }
            continue;
        }
        if let Some(slot) = quoted(entry, line, complaints) {
            if groups.iter().any(|group| group.slots.contains(&slot)) {
                complaints.push(format!("line {line}: that module is named twice"));
            } else if groups.len() >= MAX_ENTRIES {
                complaints.push(format!("line {line}: more than {MAX_ENTRIES} entries"));
            } else {
                groups.push(Group::alone(slot));
            }
        }
    }
    Some(groups)
}

/// One entry of a lane, keeping a nested list whole.
///
/// Splitting on every comma would cut a group into pieces and leave each of them wearing half a
/// bracket — which is what it did, and it reported four unquoted names for one nested list rather
/// than reading the list.
fn split_entries(inner: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let (mut depth, mut start) = (0_usize, 0);
    for (index, character) in inner.char_indices() {
        match character {
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                entries.push(&inner[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    entries.push(&inner[start..]);
    entries
}

/// The slot a quoted name asks for, complaining about anything else.
fn quoted(entry: &str, line: usize, complaints: &mut Vec<String>) -> Option<Slot> {
    let Some(name) = entry
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .filter(|name| !name.contains(['"', '\\']))
    else {
        complaints.push(format!("line {line}: {entry} is not a quoted name"));
        return None;
    };
    let slot = Slot::named(name);
    if slot.is_none() {
        complaints.push(format!("line {line}: this shell has no `{name}` module"));
    }
    slot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::bar::model::ModuleTint;

    #[test]
    fn media_modes_round_trip_through_settings_without_changing_default_lanes() {
        assert!(!BarConfig::standard().shows(ModuleId::Media));
        for mode in [MediaMode::Compact, MediaMode::Normal, MediaMode::Full] {
            let (config, errors) = parse(&format!(
                "[bar]\ncenter = [\"media\"]\n[bar.media]\nmode = \"{}\"",
                mode.label().to_lowercase()
            ));
            assert!(errors.is_empty());
            assert!(config.shows(ModuleId::Media));
            assert_eq!(config.media_mode, mode);
            assert_eq!(parse(&format(&config)), (config, vec![]));
        }
        let (config, errors) = parse("[bar.media]\nmode = \"invalid\"");
        assert_eq!(config.media_mode, MediaMode::Normal);
        assert_eq!(errors.len(), 1);
    }

    fn module(id: ModuleId) -> ModuleContent {
        ModuleContent::glyph(id, "x", ModuleTint::Normal)
    }

    /// Everything this shell can build, in the order the runtime builds it.
    fn pool() -> Vec<ModuleContent> {
        let mut pool = vec![
            module(ModuleId::Processor),
            module(ModuleId::Ram),
            module(ModuleId::Tray(1)),
            module(ModuleId::Tray(2)),
        ];
        pool.extend(
            [
                ModuleId::NetworkThroughput,
                ModuleId::Wifi,
                ModuleId::Bluetooth,
                ModuleId::Sound,
                ModuleId::Backlight,
                ModuleId::Battery,
                ModuleId::Microphone,
                ModuleId::Date,
                ModuleId::Notifications,
                ModuleId::Clock,
            ]
            .map(module),
        );
        pool.push(ModuleContent::workspaces(Vec::new()));
        pool
    }

    fn ids(modules: &[ModuleContent]) -> Vec<ModuleId> {
        modules.iter().map(|module| module.id).collect()
    }

    /// A file nobody wrote draws the bar this shell has always drawn.
    ///
    /// The whole point of the default living here rather than in the parser: a machine with no
    /// configuration and a machine whose file names exactly this order take the same path, so the
    /// arrangement cannot quietly differ between them.
    #[test]
    fn no_file_at_all_arranges_the_bar_this_shell_has_always_drawn() {
        let arranged = BarConfig::standard().arrange(pool());
        let (left, right) = (arranged.left, arranged.right);
        assert_eq!(
            ids(&left),
            vec![
                ModuleId::Workspaces,
                ModuleId::Processor,
                ModuleId::Ram,
                ModuleId::Tray(1),
                ModuleId::Tray(2)
            ]
        );
        assert_eq!(
            ids(&right),
            vec![
                ModuleId::NetworkThroughput,
                ModuleId::Wifi,
                ModuleId::Bluetooth,
                ModuleId::Sound,
                ModuleId::Backlight,
                ModuleId::Battery,
                ModuleId::Microphone,
                ModuleId::Notifications,
                ModuleId::Date,
            ]
        );

        // And a file that writes that order down reaches the same place.
        let (written, complaints) = parse(
            r#"
            [bar]
            left  = ["workspaces", "processor", "ram", "temperature", "tray"]
            right = ["throughput", "wifi", "bluetooth", "sound", "backlight",
                     "battery", "microphone", "notifications", "date"]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(written, BarConfig::standard());
    }

    /// A reading is worth gathering exactly while some lane shows it.
    ///
    /// Both halves, and the two edges that make the rule precise: a name inside a nested group
    /// still counts — it is on a lane — and a name in `bare` alone does not, because `bare`
    /// styles modules without seating them.
    #[test]
    fn a_module_is_shown_exactly_while_some_lane_names_it() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            left   = ["processor", ["temperature", "ram"]]
            center = []
            right  = ["date"]
            bare   = ["throughput"]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");

        assert!(lanes.shows(ModuleId::Processor));
        assert!(lanes.shows(ModuleId::Ram), "a nested group is still a lane");
        assert!(lanes.shows(ModuleId::Temperature));
        assert!(lanes.shows(ModuleId::Date));
        assert!(
            !lanes.shows(ModuleId::NetworkThroughput),
            "bare styles a module; it does not seat one"
        );
        assert!(
            !lanes.shows(ModuleId::Battery),
            "named nowhere is shown nowhere"
        );
        assert!(!lanes.shows(ModuleId::WindowTitle));

        // And the shell's own order shows what it has always shown.
        assert!(BarConfig::standard().shows(ModuleId::Temperature));
        assert!(!BarConfig::standard().shows(ModuleId::WindowTitle));
    }

    /// The three things this file is for.
    #[test]
    fn a_lane_can_be_reordered_shortened_and_moved_across() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            # Nothing on the left but what this machine is doing.
            left  = ["tray", "processor"]
            right = ["date", "battery", "ram"]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        let arranged = lanes.arrange(pool());
        let (left, right) = (arranged.left, arranged.right);

        // Reordered, and the tray still expands to every item it holds.
        assert_eq!(
            ids(&left),
            vec![ModuleId::Tray(1), ModuleId::Tray(2), ModuleId::Processor]
        );
        // Reordered, and `ram` moved to the other cluster entirely.
        assert_eq!(
            ids(&right),
            vec![ModuleId::Date, ModuleId::Battery, ModuleId::Ram]
        );
        // Removed: everything the pool held and neither lane named is simply not drawn.
        for gone in [ModuleId::Wifi, ModuleId::Sound, ModuleId::Notifications] {
            assert!(!ids(&left).contains(&gone) && !ids(&right).contains(&gone));
        }
    }

    /// The center is a lane like the other two, and the clock is a name in it.
    #[test]
    fn the_center_keeps_the_order_it_was_written_in() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            center = ["clock", "control-center", "power-profile"]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");

        let mut pool = pool();
        pool.push(module(ModuleId::ControlCenter));
        pool.push(module(ModuleId::PowerProfile));
        let arranged = lanes.arrange(pool);

        assert_eq!(
            ids(&arranged.center),
            vec![
                ModuleId::Clock,
                ModuleId::ControlCenter,
                ModuleId::PowerProfile
            ]
        );
    }

    /// The clock goes wherever it is named, which is the whole rule: every module can sit in
    /// every lane, and the time is not the exception it used to be.
    ///
    /// It was the one thing a lane could not move. The layout carried it itself, on a plate the
    /// two clusters were measured against, so a file naming it anywhere but the middle was read,
    /// accepted, and then silently ignored.
    #[test]
    fn the_clock_sits_in_whichever_lane_names_it() {
        for lane in ["left", "center", "right"] {
            // Every lane written, because a lane a file leaves out keeps this shell's own — and
            // this shell's center names the clock, which would take it before either cluster.
            let mut file = String::from("[bar]\n");
            for each in ["left", "center", "right"] {
                let names = if each == lane { "\"clock\"" } else { "" };
                file.push_str(&format!("{each} = [{names}]\n"));
            }
            let (lanes, complaints) = parse(&file);
            assert!(complaints.is_empty(), "{lane}: {complaints:?}");

            let arranged = lanes.arrange(pool());
            let (named, others) = match lane {
                "left" => (&arranged.left, [&arranged.center, &arranged.right]),
                "center" => (&arranged.center, [&arranged.left, &arranged.right]),
                _ => (&arranged.right, [&arranged.left, &arranged.center]),
            };
            assert_eq!(ids(named), vec![ModuleId::Clock], "{lane} names the clock");
            for other in others {
                assert!(
                    !ids(other).contains(&ModuleId::Clock),
                    "{lane}: no other lane also draws it"
                );
            }
        }
    }

    /// A file that names no clock is a bar without one.
    ///
    /// Not a file to refuse. Somebody who wants their bar without a time is entitled to it, and
    /// nothing draws one they did not ask for.
    #[test]
    fn a_file_that_names_no_clock_leaves_the_bar_without_one() {
        let (lanes, complaints) = parse("[bar]\ncenter = [\"control-center\"]\n");
        assert!(complaints.is_empty(), "{complaints:?}");

        let mut pool = pool();
        pool.push(module(ModuleId::ControlCenter));
        let arranged = lanes.arrange(pool);

        assert_eq!(ids(&arranged.center), vec![ModuleId::ControlCenter]);
        for lane in [&arranged.left, &arranged.center, &arranged.right] {
            assert!(!ids(lane).contains(&ModuleId::Clock));
        }
    }

    /// The ground under the whole bar, which is off until a file asks for it.
    #[test]
    fn the_file_decides_whether_the_bar_paints_a_ground() {
        assert!(
            !BarConfig::standard().shape.ground,
            "islands on the wallpaper is what this shell has always drawn"
        );

        for (written, wanted) in [("true", true), ("false", false)] {
            let (config, complaints) = parse(&format!("[bar]\nbackground = {written}\n"));
            assert!(complaints.is_empty(), "{written}: {complaints:?}");
            assert_eq!(config.shape.ground, wanted);
        }
    }

    /// A word that is not `true` or `false` costs that one line and says so.
    ///
    /// Never the whole file: somebody who mistyped one key still gets the bar the rest of their
    /// file asked for, which is the rule every other name here follows.
    #[test]
    fn a_ground_that_is_not_yes_or_no_costs_only_its_own_line() {
        let (config, complaints) = parse(
            r#"
            [bar]
            background = "yes"
            right = ["date"]
            "#,
        );
        assert_eq!(complaints.len(), 1, "{complaints:?}");
        assert!(complaints[0].contains("background"), "{complaints:?}");
        assert!(!config.shape.ground, "left as this shell draws it");
        assert_eq!(
            config.right,
            vec![Group::alone(Slot::Fixed(ModuleId::Date))],
            "the rest of the file still stands"
        );
    }

    /// How far the corners are turned, in pixels or as the word for all the way.
    #[test]
    fn the_file_decides_how_far_the_corners_are_turned() {
        assert_eq!(
            BarConfig::standard().shape.rounding,
            Rounding::CAPSULE,
            "a capsule is what this shell has always drawn"
        );

        for (written, wanted) in [
            ("0", Rounding::new(0.0)),
            ("8", Rounding::new(8.0)),
            // A number past half the height it turns is a capsule, which is the whole reason
            // there is no word for one.
            ("999", Rounding::new(999.0)),
        ] {
            let (config, complaints) = parse(&format!("[bar]\nrounded = {written}\n"));
            assert!(complaints.is_empty(), "{written}: {complaints:?}");
            assert_eq!(config.shape.rounding, wanted, "{written}");
        }
    }

    /// A turn the shell cannot use costs its own line and no more.
    #[test]
    fn a_rounding_the_shell_cannot_use_costs_only_its_own_line() {
        for written in ["round", "full", "-4", "8px"] {
            let (config, complaints) =
                parse(&format!("[bar]\nrounded = {written}\nright = [\"date\"]\n"));
            assert_eq!(complaints.len(), 1, "{written}: {complaints:?}");
            assert!(
                complaints[0].contains("rounded"),
                "{written}: {complaints:?}"
            );
            assert_eq!(
                config.shape.rounding,
                Rounding::CAPSULE,
                "{written}: left as this shell draws it"
            );
            assert_eq!(
                config.right,
                vec![Group::alone(Slot::Fixed(ModuleId::Date))],
                "{written}: the rest of the file still stands"
            );
        }
    }

    /// Each side of the inset, named on its own.
    #[test]
    fn the_file_holds_the_bar_in_from_each_edge_by_itself() {
        let (config, complaints) = parse(
            r#"
            [bar]
            background = true

            [bar.margin]
            top    = 8
            bottom = 4
            left   = 12
            right  = 12
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(config.shape.margin.top, 8.0);
        assert_eq!(config.shape.margin.bottom, 4.0);
        assert_eq!(config.shape.margin.left, 12.0);
        assert_eq!(config.shape.margin.right, 12.0);
    }

    /// A side nobody named takes this shell's answer for the bar the file asked for.
    ///
    /// Resolved after the whole file is read, and it has to be. What a side falls back to depends
    /// on whether there is a ground — the islands hang from the screen edge and the plate hangs
    /// evenly — and `background` may be written after `[bar.margin]`. Answered as it was read, a
    /// side would answer to half the file.
    #[test]
    fn a_side_nobody_named_follows_the_ground_the_file_asked_for() {
        let (grounded, complaints) = parse(
            r#"
            [bar.margin]
            left = 20

            [bar]
            background = true
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(grounded.shape.margin.left, 20.0, "what the file named");
        assert_eq!(
            Edges {
                left: standard_margin(true).left,
                ..grounded.shape.margin
            },
            standard_margin(true),
            "and every other side is the answer for a bar with a ground"
        );

        let (bare, _) = parse("[bar.margin]\nleft = 20\n");
        assert_eq!(bare.shape.margin.top, standard_margin(false).top);
        assert_ne!(
            bare.shape.margin.top, grounded.shape.margin.top,
            "the two bars do not hang the same way"
        );
    }

    /// The five measures of the row, each its own line, everything unwritten left alone.
    #[test]
    fn the_file_decides_how_far_apart_everything_sits() {
        assert_eq!(
            BarConfig::standard().shape.spacing,
            Spacing::STANDARD,
            "the row this shell has always drawn, until somebody says otherwise"
        );

        let (config, complaints) = parse(
            r#"
            [bar.spacing]
            plate   = 10
            module  = 20
            reading = 3
            padding = 24
            pills   = 8
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(
            config.shape.spacing,
            Spacing {
                plate: 10.0,
                module: 20.0,
                reading: 3.0,
                padding: 24.0,
                pills: 8.0
            }
        );

        // One named measure moves alone.
        let (config, complaints) = parse("[bar.spacing]\nmodule = 4\n");
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(
            config.shape.spacing,
            Spacing {
                module: 4.0,
                ..Spacing::STANDARD
            }
        );
    }

    /// A measure the shell cannot use costs its own line and no more.
    #[test]
    fn a_spacing_the_shell_cannot_use_costs_only_its_own_line() {
        for written in [
            "module = wide",
            "sideways = 4",
            "module = -1",
            "module = 500",
        ] {
            let (config, complaints) = parse(&format!(
                "[bar]\nright = [\"date\"]\n[bar.spacing]\n{written}\n"
            ));
            assert_eq!(complaints.len(), 1, "{written}: {complaints:?}");
            assert!(
                complaints[0].contains("spacing") || complaints[0].contains("measure"),
                "{written}: {complaints:?}"
            );
            assert_eq!(config.shape.spacing, Spacing::STANDARD, "{written}");
            assert_eq!(
                config.right,
                vec![Group::alone(Slot::Fixed(ModuleId::Date))],
                "{written}: the rest of the file still stands"
            );
        }
    }

    /// The bar's own padding, which is nothing until a file asks.
    #[test]
    fn the_file_holds_the_row_in_from_the_bar_s_own_edge() {
        assert_eq!(
            BarConfig::standard().shape.padding,
            Edges::ZERO,
            "the row sits where it always has until somebody says otherwise"
        );

        let (config, complaints) = parse(
            r#"
            [bar]
            background = true

            [bar.margin]
            top = 8

            [bar.padding]
            top    = 2
            bottom = 2
            left   = 10
            right  = 10
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(config.shape.padding.top, 2.0);
        assert_eq!(config.shape.padding.bottom, 2.0);
        assert_eq!(config.shape.padding.left, 10.0);
        assert_eq!(config.shape.padding.right, 10.0);
        // The two are read separately and neither takes the other's numbers.
        assert_eq!(config.shape.margin.top, 8.0);
        assert_eq!(config.shape.margin.left, standard_margin(true).left);
    }

    /// A side of the padding nobody names is nothing, whatever the file said about the margin.
    ///
    /// Unlike a margin, which falls back to what this shell draws — there is no shell answer for
    /// air inside the bar, because the bar has never had any.
    #[test]
    fn a_padding_side_nobody_names_is_nothing() {
        let (config, complaints) = parse("[bar]\nbackground = true\n[bar.padding]\nleft = 12\n");
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(config.shape.padding.left, 12.0);
        assert_eq!(
            Edges {
                left: 0.0,
                ..config.shape.padding
            },
            Edges::ZERO,
            "and every other side is nothing"
        );
    }

    /// A padding the shell cannot use costs its own line and no more.
    #[test]
    fn a_padding_the_shell_cannot_use_costs_only_its_own_line() {
        for written in ["top = wide", "sideways = 4", "top = -4", "top = 500"] {
            let (config, complaints) = parse(&format!(
                "[bar]\nright = [\"date\"]\n[bar.padding]\n{written}\n"
            ));
            assert_eq!(complaints.len(), 1, "{written}: {complaints:?}");
            assert!(
                complaints[0].contains("padding"),
                "{written}: a complaint about one of two tables that take the same four \
                 names has to say which: {complaints:?}"
            );
            assert_eq!(config.shape.padding, Edges::ZERO, "{written}");
            assert_eq!(
                config.right,
                vec![Group::alone(Slot::Fixed(ModuleId::Date))],
                "{written}: the rest of the file still stands"
            );
        }
    }

    /// A side that is not a number, not a side, or out of range costs its own line and no more.
    #[test]
    fn a_margin_the_shell_cannot_use_costs_only_its_own_line() {
        for (written, wanted) in [
            ("top = wide", "not a number"),
            ("sideways = 4", "not a side"),
            ("top = -4", "outside"),
            ("top = 500", "outside"),
        ] {
            let (config, complaints) = parse(&format!(
                "[bar]\nright = [\"date\"]\n[bar.margin]\n{written}\n"
            ));
            assert_eq!(complaints.len(), 1, "{written}: {complaints:?}");
            assert!(complaints[0].contains(wanted), "{written}: {complaints:?}");
            assert_eq!(
                config.shape.margin,
                standard_margin(false),
                "{written}: the inset is left as this shell draws it"
            );
            assert_eq!(
                config.right,
                vec![Group::alone(Slot::Fixed(ModuleId::Date))],
                "{written}: the rest of the file still stands"
            );
        }
    }

    /// The middle answers to one name. A file that calls it anything else is told which
    /// line to look at, and that lane keeps this shell's own order rather than emptying
    /// without a word — which is what a file written against an older spelling now meets.
    #[test]
    fn the_middle_is_named_center_and_any_other_name_is_refused() {
        let (lanes, complaints) = parse("[bar]\ncenter = [\"clock\"]\n");
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(
            lanes.center,
            vec![Group::alone(Slot::Fixed(ModuleId::Clock))]
        );

        let (refused, complaints) = parse("[bar]\nmiddle = [\"clock\"]\n");
        assert_eq!(complaints, ["line 2: `middle` is not a lane of this bar"]);
        assert_eq!(refused.center, parse("[bar]\n").0.center);
    }

    /// The center takes what it names before either cluster can claim it.
    #[test]
    fn a_module_the_center_names_is_not_also_drawn_in_a_cluster() {
        let (lanes, _) = parse(
            r#"
            [bar]
            center = ["clock", "date"]
            right  = ["date", "sound"]
            "#,
        );
        let arranged = lanes.arrange(pool());
        assert_eq!(ids(&arranged.center), vec![ModuleId::Clock, ModuleId::Date]);
        assert_eq!(ids(&arranged.right), vec![ModuleId::Sound]);
    }

    /// A list inside a lane is one plate under everything it holds.
    #[test]
    fn brackets_inside_a_lane_put_one_plate_under_the_group() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            right = [["wifi", "bluetooth"], "date", ["sound", "battery"]]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(lanes.right.len(), 3, "three plates, not five modules");

        let arranged = lanes.arrange(pool());
        let opens: Vec<bool> = arranged.right.iter().map(|m| m.opens_plate).collect();
        assert_eq!(
            ids(&arranged.right),
            vec![
                ModuleId::Wifi,
                ModuleId::Bluetooth,
                ModuleId::Date,
                ModuleId::Sound,
                ModuleId::Battery
            ]
        );
        // A plate opens at each group and nowhere inside one.
        assert_eq!(opens, vec![true, false, true, true, false]);
    }

    /// A lane written flat keeps this shell's own rule for where the plates fall.
    ///
    /// Somebody who wrote no brackets has not asked to decide it, so the date and the time still
    /// open plates of their own the way they always have, and nothing else does.
    ///
    /// The time only arrived here when it stopped being the layout's own piece and became a
    /// module. Sharing a plate with whatever a lane happens to name before it is exactly what its
    /// old plate existed to prevent — it is not a reading about the machine, and a plate of its
    /// own is how the row says so without a separator glyph.
    #[test]
    fn a_flat_lane_leaves_the_plates_where_this_shell_puts_them() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            center = []
            right = ["wifi", "bluetooth", "date", "sound", "clock", "battery"]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        let arranged = lanes.arrange(pool());
        let opens: Vec<(ModuleId, bool)> = arranged
            .right
            .iter()
            .map(|module| (module.id, module.opens_plate))
            .collect();
        assert_eq!(
            opens,
            vec![
                (ModuleId::Wifi, false),
                (ModuleId::Bluetooth, false),
                (ModuleId::Date, true),
                (ModuleId::Sound, false),
                (ModuleId::Clock, true),
                (ModuleId::Battery, false),
            ],
            "the date and the time, and only those two"
        );
    }

    /// The complaint a nested list used to draw, and the reason this test exists.
    ///
    /// Splitting every comma cut a group into pieces wearing half a bracket each, and reported
    /// four unquoted names for one list. A person reading that had no way to know their brackets
    /// were the problem — and the modules either side of the comma silently vanished from the bar.
    #[test]
    fn a_nested_list_is_read_rather_than_cut_at_every_comma() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            right = [
              ["throughput", "wifi", "bluetooth"],
              ["sound", "backlight", "battery"],
              "date",
            ]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        let arranged = lanes.arrange(pool());
        assert_eq!(
            ids(&arranged.right),
            vec![
                ModuleId::NetworkThroughput,
                ModuleId::Wifi,
                ModuleId::Bluetooth,
                ModuleId::Sound,
                ModuleId::Backlight,
                ModuleId::Battery,
                ModuleId::Date,
            ],
            "the ends of each group went missing"
        );
    }

    /// A module named bare is drawn on nothing, wherever it sits.
    #[test]
    fn a_module_named_bare_carries_no_plate_and_its_neighbours_still_do() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            right = [["wifi", "bluetooth"], "sound", "date"]
            bare  = ["sound"]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");

        let arranged = lanes.arrange(pool());
        let plated: Vec<bool> = arranged.right.iter().map(|m| m.plated).collect();
        assert_eq!(
            ids(&arranged.right),
            vec![
                ModuleId::Wifi,
                ModuleId::Bluetooth,
                ModuleId::Sound,
                ModuleId::Date
            ]
        );
        assert_eq!(plated, vec![true, true, false, true]);
    }

    /// Naming it replaces the list rather than adding to it.
    ///
    /// The way naming a lane replaces that lane. It is the only reading under which `bare = []`
    /// means anything, and somebody who wants everything on a plate has no other way to ask.
    #[test]
    fn naming_bare_replaces_this_shells_own_list_rather_than_adding_to_it() {
        let (lanes, _) = parse(
            r#"
            [bar]
            left = ["processor", "tray"]
            bare = []
            "#,
        );
        let arranged = lanes.arrange(pool());
        assert!(
            arranged.left.iter().all(|module| module.plated),
            "an empty list is a bar with a plate under everything"
        );

        // And a list that names something else lets the tray have one.
        let (lanes, _) = parse("[bar]\nleft = [\"processor\", \"tray\"]\nbare = [\"processor\"]\n");
        let arranged = lanes.arrange(pool());
        let plated: Vec<bool> = arranged.left.iter().map(|m| m.plated).collect();
        assert_eq!(plated, vec![false, true, true]);
    }

    /// What this shell decides when the file says nothing about plates.
    ///
    /// A tray icon is an application's own mark and the power profile is one glyph entirely its
    /// own state. Both went bare before any file could ask, and a flat lane leaves them that way.
    #[test]
    fn a_flat_lane_keeps_the_three_this_shell_never_plates() {
        let (lanes, _) = parse(
            "[bar]\ncenter = []\nleft = [\"processor\", \"tray\", \"power-profile\", \"control-center\"]\n",
        );
        let mut pool = pool();
        pool.push(module(ModuleId::PowerProfile));
        pool.push(module(ModuleId::ControlCenter));
        let arranged = lanes.arrange(pool);
        let plated: Vec<(ModuleId, bool)> = arranged
            .left
            .iter()
            .map(|module| (module.id, module.plated))
            .collect();
        assert_eq!(
            plated,
            vec![
                (ModuleId::Processor, true),
                (ModuleId::Tray(1), false),
                (ModuleId::Tray(2), false),
                (ModuleId::PowerProfile, false),
                (ModuleId::ControlCenter, false),
            ],
            "only the reading is plated"
        );
    }

    /// The shell's own right lane ends with the indicator on the reading plate and the date alone.
    ///
    /// The indicator joins the plate before it — it is one more thing the machine is telling you,
    /// beside the readings — and the date opens an island of its own, which is how the row says
    /// "this one is not about the machine" without a separator glyph. Held here because it is the
    /// arrangement a person sees with no file at all, and nothing else pins where its plates fall.
    #[test]
    fn the_default_lane_seats_the_indicator_with_the_readings_and_the_date_alone() {
        let arranged = BarConfig::standard().arrange(pool());
        let seated: Vec<(ModuleId, bool)> = arranged
            .right
            .iter()
            .map(|module| (module.id, module.opens_plate))
            .collect();
        assert_eq!(
            seated.last(),
            Some(&(ModuleId::Date, true)),
            "the date is last, on a plate of its own"
        );
        assert_eq!(
            seated[seated.len() - 2],
            (ModuleId::Notifications, false),
            "and the indicator joins the readings' plate rather than the date's"
        );
    }

    /// A module named twice is drawn once.
    ///
    /// Not a refusal: two lanes both naming `date` is somebody editing, and the shell cannot draw
    /// one module in two places. The first lane to name it keeps it.
    #[test]
    fn a_module_named_in_both_lanes_is_drawn_in_the_first() {
        let (lanes, _) = parse(
            r#"
            [bar]
            left  = ["date"]
            right = ["date", "battery"]
            "#,
        );
        let arranged = lanes.arrange(pool());
        let (left, right) = (arranged.left, arranged.right);
        assert_eq!(ids(&left), vec![ModuleId::Date]);
        assert_eq!(ids(&right), vec![ModuleId::Battery]);
    }

    /// Hardware that is not there is not an error in a file.
    ///
    /// The same file has to work on the laptop it was written for and on the desktop beside it.
    #[test]
    fn naming_hardware_this_machine_does_not_have_is_not_an_error() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            left  = []
            right = ["battery", "backlight", "date"]
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        // A desktop: no battery, no backlight in the pool at all.
        let desktop = vec![module(ModuleId::Date), module(ModuleId::Sound)];
        let arranged = lanes.arrange(desktop);
        let (left, right) = (arranged.left, arranged.right);
        assert!(left.is_empty());
        assert_eq!(ids(&right), vec![ModuleId::Date]);
    }

    /// A name this shell does not know costs one module, not the file.
    #[test]
    fn an_unknown_name_is_skipped_and_named_while_the_rest_stands() {
        let (lanes, complaints) = parse(
            r#"
            [bar]
            right = ["wifi", "weather", "date"]
            "#,
        );
        assert_eq!(complaints.len(), 1);
        assert!(complaints[0].contains("weather"), "{complaints:?}");
        let right = lanes.arrange(pool()).right;
        assert_eq!(ids(&right), vec![ModuleId::Wifi, ModuleId::Date]);
    }

    /// Comments, blank lines, and a list that spans them.
    #[test]
    fn a_file_written_the_way_people_write_them_is_read() {
        let (lanes, complaints) = parse(
            r#"
            # my bar
            [bar]

            left = [
                "processor",   # the load
                "ram",
            ]

            right = ["date"]   # nothing else on the right
            "#,
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(
            lanes.left,
            vec![
                Group::alone(Slot::Fixed(ModuleId::Processor)),
                Group::alone(Slot::Fixed(ModuleId::Ram)),
            ]
        );
        assert_eq!(lanes.right, vec![Group::alone(Slot::Fixed(ModuleId::Date))]);
    }

    /// A `#` inside a name is part of the name, not the start of a comment.
    #[test]
    fn a_hash_inside_quotes_does_not_start_a_comment() {
        let (_, complaints) = parse(
            r#"
            [bar]
            left = ["ram#1"]
            "#,
        );
        // The name is wrong, but it arrived whole rather than truncated to `["ram`.
        assert_eq!(complaints.len(), 1);
        assert!(complaints[0].contains("ram#1"), "{complaints:?}");
    }

    /// A lane outside `[bar]` is not silently obeyed, and not silently dropped either.
    #[test]
    fn a_lane_written_outside_the_table_is_reported_rather_than_obeyed() {
        let (lanes, complaints) = parse("left = [\"date\"]\n");
        assert_eq!(lanes, BarConfig::standard(), "the default stands");
        assert_eq!(complaints.len(), 1);
        assert!(complaints[0].contains("[bar]"), "{complaints:?}");
    }

    /// Nothing a malformed file can say changes the bar into something undrawable.
    #[test]
    fn malformed_input_leaves_a_bar_that_still_draws() {
        for text in [
            "[bar]\nleft = date\n",
            "[bar]\nleft = [\"date\"\n",
            "[bar]\nleft\n",
            "[bar]\nleft = [date]\n",
            "\u{0}\u{0}\u{0}",
            &"x".repeat(MAX_BYTES + 1),
        ] {
            let (lanes, complaints) = parse(text);
            assert!(!complaints.is_empty(), "silently accepted: {text:?}");
            // Whatever it said, the shell still has two lanes it can draw.
            let arranged = lanes.arrange(pool());
            let (left, right) = (arranged.left, arranged.right);
            assert!(left.len() + right.len() <= pool().len());
        }
    }

    #[test]
    fn every_slot_name_round_trips_through_slot_lookup() {
        assert_eq!(Slot::ALL.len(), Slot::NAMES.len());
        for slot in Slot::ALL {
            assert_eq!(Slot::named(slot.name()), Some(slot));
        }
    }

    #[test]
    fn format_round_trips_standard_and_custom_bar_configurations() {
        let standard = BarConfig::standard();
        let text = format(&standard);
        assert!(text.len() <= MAX_BYTES, "formatted bar.toml too large");
        let (parsed, complaints) = parse(&text);
        assert!(complaints.is_empty(), "{complaints:?}\n{text}");
        assert_eq!(parsed, standard);

        let custom = BarConfig {
            media_mode: MediaMode::Full,
            shape: BarShape {
                ground: true,
                rounding: Rounding::new(8.0),
                margin: Edges {
                    top: 4.0,
                    bottom: 8.0,
                    left: 12.0,
                    right: 12.0,
                },
                padding: Edges {
                    top: 2.0,
                    bottom: 2.0,
                    left: 6.0,
                    right: 6.0,
                },
                spacing: Spacing {
                    plate: 10.0,
                    module: 14.0,
                    reading: 5.0,
                    padding: 20.0,
                    pills: 6.0,
                },
            },
            bare: Some(vec![Slot::Tray, Slot::Fixed(ModuleId::Clock)]),
            left: vec![
                Group::alone(Slot::Fixed(ModuleId::Workspaces)),
                Group {
                    slots: vec![
                        Slot::Fixed(ModuleId::Processor),
                        Slot::Fixed(ModuleId::Ram),
                        Slot::Fixed(ModuleId::Temperature),
                    ],
                    declared: true,
                },
            ],
            center: vec![Group {
                slots: vec![Slot::Fixed(ModuleId::WindowTitle)],
                declared: true,
            }],
            right: vec![
                Group {
                    slots: vec![
                        Slot::Fixed(ModuleId::Wifi),
                        Slot::Fixed(ModuleId::Bluetooth),
                    ],
                    declared: true,
                },
                Group::alone(Slot::Fixed(ModuleId::Date)),
            ],
        };
        let text = format(&custom);
        assert!(
            text.len() <= MAX_BYTES,
            "formatted custom bar.toml too large"
        );
        let (parsed, complaints) = parse(&text);
        assert!(complaints.is_empty(), "{complaints:?}\n{text}");
        assert_eq!(parsed, custom);

        // Explicit empty bare list and empty lanes must also round-trip accurately.
        let bare_empty = BarConfig {
            bare: Some(Vec::new()),
            center: Vec::new(),
            ..BarConfig::standard()
        };
        let (parsed, complaints) = parse(&format(&bare_empty));
        assert!(complaints.is_empty(), "{complaints:?}");
        assert_eq!(parsed, bare_empty);
    }
}
