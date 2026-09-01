//! Value types for what a status bar displays.

/// One workspace as the bar knows it. Identity is the compositor's id, which is also the only
/// thing ever drawn — the name is kept only because it is otherwise-authoritative compositor
/// truth that costs nothing to retain, not because anything reads it today.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Workspace {
    pub id: i32,
    pub name: String,
    /// The output this workspace belongs to. A workspace is only ever drawn on its own bar.
    pub output: String,
    /// Whether this is the active workspace on its output. This controls the wider pill geometry.
    pub focused: bool,
    /// How much of the active pill's extra width this workspace currently has, from zero to one.
    ///
    /// Joined in afterwards by `Bars::workspaces_for`, the same way `urgent` is, because it is
    /// the only place that knows when focus last moved. Neither IPC reply the parsers read
    /// carries anything about motion, so a freshly built workspace is wherever `focused` says it
    /// belongs — which is what makes a bar that has never seen a focus change draw the same
    /// picture it always did.
    pub growth: f32,
    /// Whether this workspace's output owns the compositor's global focus.
    pub output_focused: bool,
    /// How many windows this workspace holds. The only thing that separates "occupied" from
    /// "empty" — see [`WorkspaceState::resolve`].
    pub windows: u32,
    /// Whether this workspace is currently urgent. Never set by the parsers that build a fresh
    /// `Workspace` — neither IPC reply they read carries urgency — the real value is joined in
    /// afterward by `Bars::workspaces_for` from state Hyprland's raw event stream resolves. See
    /// [`WorkspaceState::resolve`].
    pub urgent: bool,
}

/// A workspace pill's visual state, derived fresh every render rather than stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceState {
    Active,
    Urgent,
    Occupied,
    Empty,
}

impl WorkspaceState {
    /// Global focus outranks urgency, and urgency outranks occupancy. An active workspace on
    /// another output keeps its wider geometry but resolves through occupied/empty styling.
    pub(crate) const fn resolve(
        active: bool,
        output_focused: bool,
        urgent: bool,
        windows: u32,
    ) -> Self {
        if active && output_focused {
            Self::Active
        } else if urgent {
            Self::Urgent
        } else if windows > 0 {
            Self::Occupied
        } else {
            Self::Empty
        }
    }
}

/// Which right-side bar module a piece of content belongs to.
///
/// This is identity only. The layout never reads it to decide how to draw — every module is
/// drawn from the same [`ModuleContent`] fields — it only hands the pressed id back so the
/// runtime can decide what the press means. That is what keeps the layout free of any knowledge
/// about batteries, volume, or networks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ModuleId {
    /// A tray item, carrying the stable handle the runtime assigned it.
    ///
    /// The exception to this enum's rule. Every other module is a fixed thing the bar knows
    /// about; tray items come and go with the applications that publish them, so there is no
    /// finite set of variants to name them with.
    ///
    /// A handle rather than a position, because position cannot survive a refresh: an application
    /// that quits shifts every item after it, and a press resolved by position would activate the
    /// wrong one. A press on an item that has since vanished resolves to nothing.
    Tray(usize),
    Processor,
    Ram,
    PowerProfile,
    NetworkThroughput,
    Wifi,
    Bluetooth,
    Sound,
    Microphone,
    Backlight,
    Battery,
    Date,
    Notifications,
    /// The workspaces of this bar's own output, drawn as a row of pills.
    ///
    /// The one module whose content is a list rather than a reading, and the one whose width
    /// answers to the room it is given: a lane too narrow shows fewer pills rather than none.
    Workspaces,
    /// The time.
    ///
    /// A module like the rest. It used to be the one thing the layout carried itself, on a plate
    /// the two clusters were measured against — which is why it could only ever be in the middle.
    /// Modules go where a lane names them, and the time is not the exception it looked like.
    Clock,
    /// The button beside the clock that opens the control centre.
    ControlCenter,
}

impl ModuleId {
    /// Whether pressing this module does anything at all.
    ///
    /// Only a control earns hover and a pointer cursor: a reading that lit up under the pointer
    /// would promise a press it cannot honour. The readings are the loads, the throughput, the
    /// charge, and the date — facts, not settings.
    pub(crate) const fn is_control(self) -> bool {
        !matches!(
            self,
            Self::Processor
                | Self::Ram
                | Self::NetworkThroughput
                | Self::Battery
                | Self::Date
                | Self::Clock
                // The pills are pressable; the strip of plate around them is not, and each pill
                // reports a zone of its own rather than this module's.
                | Self::Workspaces
        )
    }
}

/// How a module's glyph and value are colored.
///
/// Named by meaning rather than by shade, so the model can say "this reading is alarming"
/// without importing the palette and the layout stays the only place a role becomes a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModuleTint {
    /// Ordinary reading, drawn in the bar's normal text color.
    Normal,
    /// Present but inactive — muted, so it reads as "off" rather than "broken".
    Muted,
    /// Worth noticing, not yet a problem.
    Warning,
    /// A problem: a critical battery, a failed service.
    Danger,
    /// Deliberately highlighted, such as unread notifications.
    Accent,
    /// Actively engaged: a connected radio, a charging battery. The shell's strongest hue,
    /// because "working for you right now" outranks every other announcement a module makes.
    Engaged,
    /// A deliberately gentler stance, such as the power profile that slows the machine on
    /// purpose — chosen, quiet, and not a warning.
    Calm,
}

/// One formatted reading drawn beside a module's glyph, wearing its own tint.
///
/// Its own tint rather than the module's, so a pair like the network throughput can color each
/// direction separately while the glyph stays in ordinary ink.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModuleReading {
    pub text: String,
    pub tint: ModuleTint,
    /// The text's measured width in logical pixels, stamped by the host from the renderer's
    /// own shaping. Absent until a renderer has measured this string, in which case the layout
    /// falls back to its per-character budget.
    pub width: Option<f32>,
}

impl ModuleReading {
    pub(crate) fn new(text: impl Into<String>, tint: ModuleTint) -> Self {
        Self {
            text: text.into(),
            tint,
            width: None,
        }
    }
}

/// What one right-side bar module draws for a frame.
///
/// Whether a module opens a plate of its own rather than joining the one before it.
///
/// This shell's own answer, used where a file did not give one.
///
/// The date and the time are the two that do. Neither is a reading about the machine — every
/// other module in the row is — and sitting on a plate of its own is how the row says so without
/// a separator glyph.
///
/// The workspaces are not named here even though they too keep a plate alone. Theirs is not a
/// choice about where a lane's plates fall — nothing may share it from either side, whoever wrote
/// the file — so the layout states it once where runs are broken, rather than as a default that
/// a group in a file could override.
pub(crate) const fn starts_island(id: ModuleId) -> bool {
    matches!(id, ModuleId::Date | ModuleId::Clock)
}

/// Whether a module draws no plate of its own.
///
/// This shell's own answer, used where a file did not give one.
///
/// A tray icon is an application's own mark, already carrying that application's colours and
/// already a shape somebody else designed; a plate behind it frames their artwork in the shell's
/// furniture.
///
/// The power profile and the door into the control centre are the row's two marks drawn a size
/// up, and they are a pair in both of the decisions that makes — the slot they are given and the
/// size they are set at. A plate under one of them and not the other was the only place they
/// parted, and nothing said why. Neither is a reading: the profile is one glyph that is entirely
/// its own state, the door is a way through, and a plate around either says "here is a control"
/// about something already saying so.
///
/// They still take their place in the row and their gaps from it. The only thing they give up
/// is the ground under them.
pub(crate) const fn floats_free(id: ModuleId) -> bool {
    matches!(
        id,
        ModuleId::Tray(_) | ModuleId::PowerProfile | ModuleId::ControlCenter
    )
}

/// A module is always a glyph, optionally followed by formatted readings. It carries no unit, no
/// threshold, and no policy: whoever builds it has already decided what the reading means, which
/// is why the layout can place a battery and a CPU load with the same code.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModuleContent {
    pub id: ModuleId,
    pub glyph: &'static str,
    /// What the glyph measures on this machine's font, once a paint has shaped it.
    ///
    /// Stamped from the same cache the readings use — a mark is a string in the row's own style,
    /// measured through the same shaping. `None` keeps the layout's budget, exactly as a
    /// reading's does. Measured because the budget was declared "wide enough for the widest ink"
    /// and was not: on this font the wireless mark inks twenty-one wide in a box of twenty, so
    /// it was drawn shrunk while a narrow rune beside it swam in four pixels of air a side.
    pub glyph_width: Option<f32>,
    /// The readings beside the glyph, in drawing order. Empty for a glyph-only module.
    pub readings: Vec<ModuleReading>,
    /// The glyph's tint. Each reading carries its own.
    pub tint: ModuleTint,
    /// Draws a small corner dot. Only a module with something genuinely unread ever sets it.
    pub badge: bool,
    /// Asks the host to draw a bitmap in this module's glyph slot instead of the glyph.
    ///
    /// The pixels are not carried here. A module's content is rebuilt every frame and compared
    /// against the previous one to decide whether to redraw, and cloning an image to do that
    /// would cost more than the redraw it is trying to avoid. The layout emits the slot's bounds
    /// instead, and the host — which already owns the pixels — fills it.
    pub bitmap_slot: bool,
    /// The pills this module draws, for the one module that draws pills.
    ///
    /// Empty for every other module, which costs them nothing but the empty vector's own three
    /// words. A payload rather than a second kind of lane entry: the pills are placed by the row
    /// placer, plated by the plate rule and hit-tested by the zone walk that every module goes
    /// through, and a lane holding two kinds of thing would need a second one of each.
    pub pills: Vec<Workspace>,
    /// Whether this module begins a plate rather than joining the one before it.
    ///
    /// Stamped as the lanes are arranged, from the file when it groups its modules and from this
    /// shell's own rule when it does not. Here rather than derived in the layout because a person
    /// writing brackets is naming a group, and the layout has no file to read — it is handed a
    /// row and asked where the plates go, and this is that answer.
    pub opens_plate: bool,
    /// Whether anything is drawn under it.
    ///
    /// A tray icon is an application's own mark and the power profile is one glyph entirely its
    /// own state; a plate behind either frames somebody else's artwork in this shell's furniture.
    /// A file may say so about anything else, which is what `bare` in a lane means.
    pub plated: bool,
}

impl ModuleContent {
    /// A glyph-only module, which is the common case for anything whose state is carried by its
    /// icon and tint alone.
    pub(crate) const fn glyph(id: ModuleId, glyph: &'static str, tint: ModuleTint) -> Self {
        Self {
            id,
            glyph,
            glyph_width: None,
            readings: Vec::new(),
            tint,
            badge: false,
            bitmap_slot: false,
            pills: Vec::new(),
            opens_plate: false,
            plated: !floats_free(id),
        }
    }

    /// A module showing one formatted reading beside its glyph, both in the same tint — which is
    /// what every module wants except the throughput pair.
    pub(crate) fn valued(
        id: ModuleId,
        glyph: &'static str,
        value: impl Into<String>,
        tint: ModuleTint,
    ) -> Self {
        Self {
            id,
            glyph,
            glyph_width: None,
            readings: vec![ModuleReading::new(value, tint)],
            tint,
            badge: false,
            bitmap_slot: false,
            pills: Vec::new(),
            opens_plate: false,
            plated: !floats_free(id),
        }
    }

    /// The workspaces of one output, as the row of pills the bar draws for them.
    ///
    /// No glyph and no readings: what it draws is the list, and the list is what it measures.
    pub(crate) fn workspaces(pills: Vec<Workspace>) -> Self {
        Self {
            id: ModuleId::Workspaces,
            glyph: "",
            glyph_width: None,
            readings: Vec::new(),
            tint: ModuleTint::Normal,
            badge: false,
            bitmap_slot: false,
            pills,
            opens_plate: false,
            plated: true,
        }
    }

    pub(crate) const fn with_badge(mut self, badge: bool) -> Self {
        self.badge = badge;
        self
    }

    /// Marks this module's glyph slot as a bitmap the host will fill.
    pub(crate) const fn with_bitmap_slot(mut self) -> Self {
        self.bitmap_slot = true;
        self
    }

    /// The first reading's text, for asserting on the modules that carry exactly one.
    #[cfg(test)]
    pub(crate) fn value(&self) -> Option<&str> {
        self.readings.first().map(|reading| reading.text.as_str())
    }
}

/// What the notification indicator is telling the user.
///
/// Keyed on what history *holds*, not on what is unread: the bell's badge answers "is there
/// anything in the center", which is the question the bell exists for. There is no count — a
/// number invites reading it precisely, and precision here has no use the center does not
/// serve better.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndicatorState {
    /// Nothing held: the bell rests dim, with nothing to announce.
    Empty,
    /// History holds notifications: ordinary ink and the badge.
    Holding,
    /// Do-not-disturb. Dim — a state the user chose reads as quiet, not as an alarm — and
    /// still badged when history holds something, because silencing arrivals does not erase
    /// what already arrived.
    Silenced { holding: bool },
}

impl IndicatorState {
    /// Do-not-disturb wins visually: a user who silenced notifications needs to see that
    /// first, and what history holds is still one click away.
    pub(crate) const fn resolve(dnd_enabled: bool, holding: bool) -> Self {
        if dnd_enabled {
            Self::Silenced { holding }
        } else if holding {
            Self::Holding
        } else {
            Self::Empty
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_are_not_controls_and_everything_else_is() {
        // Facts nobody can press: no hover, no pointer cursor.
        for reading in [
            ModuleId::Processor,
            ModuleId::Ram,
            ModuleId::NetworkThroughput,
            ModuleId::Battery,
            ModuleId::Date,
        ] {
            assert!(!reading.is_control());
        }
        for control in [
            ModuleId::Tray(0),
            ModuleId::PowerProfile,
            ModuleId::Wifi,
            ModuleId::Bluetooth,
            ModuleId::Sound,
            ModuleId::Microphone,
            ModuleId::Backlight,
            ModuleId::Notifications,
            ModuleId::ControlCenter,
        ] {
            assert!(control.is_control());
        }
    }

    #[test]
    fn do_not_disturb_outranks_unread() {
        assert_eq!(IndicatorState::resolve(false, false), IndicatorState::Empty);
        assert_eq!(
            IndicatorState::resolve(false, true),
            IndicatorState::Holding
        );
        assert_eq!(
            IndicatorState::resolve(true, false),
            IndicatorState::Silenced { holding: false }
        );
        // Silenced with held history reports both facts: quiet, but not empty.
        assert_eq!(
            IndicatorState::resolve(true, true),
            IndicatorState::Silenced { holding: true }
        );
    }

    #[test]
    fn only_an_active_workspace_on_the_focused_output_outranks_occupancy() {
        assert_eq!(
            WorkspaceState::resolve(false, true, false, 0),
            WorkspaceState::Empty
        );
        assert_eq!(
            WorkspaceState::resolve(false, true, false, 3),
            WorkspaceState::Occupied
        );
        assert_eq!(
            WorkspaceState::resolve(true, true, false, 0),
            WorkspaceState::Active
        );
        // Per-output activity alone keeps ordinary occupied styling.
        assert_eq!(
            WorkspaceState::resolve(true, false, false, 3),
            WorkspaceState::Occupied
        );
        assert_eq!(
            WorkspaceState::resolve(true, false, false, 0),
            WorkspaceState::Empty
        );
    }

    #[test]
    fn urgency_outranks_occupancy_but_not_focus() {
        assert_eq!(
            WorkspaceState::resolve(false, false, true, 0),
            WorkspaceState::Urgent
        );
        // Urgent beats occupied even when the workspace also has windows.
        assert_eq!(
            WorkspaceState::resolve(false, false, true, 3),
            WorkspaceState::Urgent
        );
        // Global focus wins even over a — supposedly impossible — simultaneous urgent flag.
        assert_eq!(
            WorkspaceState::resolve(true, true, true, 0),
            WorkspaceState::Active
        );
    }
}
