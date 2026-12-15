//! The shell's resident runtime: notifications, the bars, and the tray, all on one bounded
//! GLib/Wayland/timerfd poll loop. The bar's hosting lives in [`bar`]; what remains here is
//! the loop itself and the notification surfaces it owns.

use crate::features::lockscreen::config::SessionConfig;
use crate::features::notifications::card::{
    BODY_LINES, BODY_SIZE, BodyActivation, CARD_WIDTH, CardColors, CardIntent, CardRecord,
    CardZone, DEFAULT_ACTION, EXPANDED_BODY_LINES, HEADER_SIZE, UNDERLINE_HEIGHT, UNDERLINE_OFFSET,
    body_width, resolve_body_activation,
};
use crate::features::notifications::center::{
    CenterIntent, CenterLayout, CenterPalette, CenterZone, PANEL_HEIGHT as CENTER_HEIGHT,
    PANEL_WIDTH as CENTER_WIDTH,
};
use crate::features::notifications::dbus::{DbusRequest, NotificationDbus};
use crate::features::notifications::markup::BodyLink;
use crate::features::notifications::model::{
    CloseReason, FileAction, LifecycleToken, NotificationAction, NotificationId,
    NotificationRecord, openable_path,
};
use crate::features::notifications::state::{NotificationEffect, NotificationState};
use crate::features::notifications::toast_stack::{
    ColumnFrame, DEFAULT_VISIBLE_CARDS, DepartingToast, Departures, SURFACE_WIDTH as TOAST_WIDTH,
    ToastStack, expanded_body_budget, expanded_surface_height, visible_cards,
};
use crate::features::pairing::link::{
    LinkStep, PairingAnswer, PairingEnd, PairingLink, PairingPrompt, PairingState, link_step,
    parse_passkey,
};
use crate::features::pairing::prompt::{self, PromptLayout, PromptStrings, PromptZone};
#[cfg(test)]
use crate::platform::audio;
use crate::platform::audio::{AudioEvents, AudioState};
#[cfg(test)]
use crate::platform::audio_worker::{AudioRequest, AudioSnapshotResult};
use crate::platform::audio_worker::{AudioSnapshotDemand, AudioSnapshotWorker};
use crate::platform::backlight::Brightness;
#[cfg(test)]
use crate::platform::backlight_worker::{BacklightRequest, BacklightSnapshotResult};
use crate::platform::backlight_worker::{BacklightSnapshotDemand, BacklightSnapshotWorker};
use crate::platform::battery::Battery;
use crate::platform::bluetooth_agent::{AgentEvent, BluetoothAgent, PendingCall};
use crate::platform::directory_watch::{DirectoryWatcher, RefreshDebounce};
use crate::platform::glib_context::GlibContext;
#[cfg(test)]
use crate::platform::hyprland_ipc::HyprEvent;
use crate::platform::hyprland_ipc::{self, EventStream, SocketPaths, focused_connector_name};
#[cfg(test)]
use crate::platform::hyprland_snapshot_worker::HyprlandSnapshot;
use crate::platform::hyprland_snapshot_worker::{
    DispatchDemand, HyprlandSnapshotWorker, SnapshotDemand, SnapshotKind,
};
use crate::platform::icon_worker::{Admission, IconBitmapKey, IconRequest, IconWorker};
use crate::platform::log::{self, Level, Log};
use crate::platform::logind::Logind;
use crate::platform::network::NetworkTraffic;
use crate::platform::notification_ipc::{
    Action as NotificationIpcAction, Server as NotificationIpc,
};
use crate::platform::notification_store::{NotificationStoreWorker, Snapshot, StoreRoot};
use crate::platform::preferences;
use crate::platform::retry::ServiceRetry;
use crate::platform::system_bus::SystemBus;
use crate::platform::system_services::{self, SystemServices};
use crate::platform::system_services_worker::{Demand as ServicesDemand, SystemServicesWorker};
use crate::platform::system_stats::SystemStats;
use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, PollFd, TimerFd, poll};
use crate::platform::tray::TrayItem;
use crate::platform::tray_watcher::TrayWatcher;
use crate::platform::tray_worker::TrayWorker;
use crate::platform::wallpaper_worker::WallpaperWorker;
use crate::platform::wayland::*;
use crate::platform::xkb::{KeyAction, KeyInput, Keyboard as XkbKeyboard};
use crate::render::RenderIcon;
use crate::render::RenderScene;
use crate::render::Renderer;
use crate::runtime::bar::Bars;
#[cfg(test)]
use crate::runtime::bar::{Bar, FocusAdoption};
use crate::runtime::icon_cache::IconCache;
use crate::runtime::layer_surface::{FramePrep, LayerSurface, prepare_frame};
use crate::runtime::paced_timer::PacedTimer;
use crate::runtime::scroll::{AxisSource, AxisStepAccumulator};
use crate::runtime::surface_scale::SurfaceScale;
use crate::shared::ui::Motion;
use crate::shared::ui::motion::{self, MotionSet};
use crate::shared::ui::seam;
use crate::shared::ui::{
    Clip, Color, ConstrainedTextGeometry, CornerRadii, EditAction, FontStack, FontWeight,
    IconGlyph, Rect, RoundedRect, Text, TextAlignment, TextConstraint, TextInput, TextOverflow,
    TextRangeSpan, TextStyle,
};
use crate::theme::{CatalogueTheme, Theme};
#[cfg(test)]
use bar::TRAY_RECONCILE_TICKS;
use lock::{AfterLock, LockChild, LockDecision, LockReason, WaitEnd};
use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_char, c_void};
use std::ptr;
use std::time::{Duration, Instant};

/// The status bar's hosting half: everything that exists only to put modules on a bar.
mod bar;

/// Starting `rhyven lock` for whoever asked, and holding sleep off until it is up.
mod lock;

/// The background every other surface is drawn in front of.
mod wallpaper;

/// The bar's own layer. `bottom`, matching the reference: a fullscreen window is asking to be
/// the whole screen, and a bar that stayed painted over it would be refusing.
/// How many stretches one turn of the loop is divided into: the Wayland dispatch that carries
/// this client's callbacks, the bus, the timers, the workers' descriptors, and the upkeep that
/// closes the turn.
const TURN_PHASES: usize = 5;
/// Long enough for one ordinary compositor turn, but short enough that a compositor which stopped
/// answering cannot hold resident shutdown open indefinitely.
const SHUTDOWN_UNMAP_ACK_TIMEOUT: Duration = Duration::from_millis(250);
/// The four surfaces one pass of the renderer visits, named for the breakdown.
///
/// Rendering is not a stretch of the turn the way the others are: it happens inside whichever
/// stretch triggered it, which is usually the Wayland dispatch answering a frame callback but
/// need not be. So it is measured where it happens and discounted from the stretch that
/// contains it, and every clause in a breakdown still adds up to the turn.
const RENDER_TARGETS: [&str; 5] = [
    "render.wallpaper",
    "render.toasts",
    "render.prompt",
    "render.center",
    "render.bars",
];
/// How much of a slow turn a stretch must hold to be worth naming. A turn is only reported at
/// all once it is long, and naming every stretch of it would bury the one that mattered under
/// four that did not.
const TURN_PHASE_SHARE: u32 = 10;

/// Where a slow turn's time went, longest first, as a sentence to hang off the duration.
///
/// Only the stretches holding a tenth of it or more, because the point is to name the one that
/// blocked rather than to account for every microsecond: a turn spent entirely in one place says
/// so in one clause, and one spread evenly across five says that by naming none of them.
fn turn_breakdown(phases: &[(&'static str, Duration)]) -> String {
    let total: Duration = phases.iter().map(|(_, spent)| *spent).sum();
    if total.is_zero() {
        return String::new();
    }
    let mut named: Vec<_> = phases
        .iter()
        .filter(|(_, spent)| spent.as_micros() * u128::from(TURN_PHASE_SHARE) >= total.as_micros())
        .collect();
    named.sort_by_key(|(_, spent)| std::cmp::Reverse(*spent));
    if named.is_empty() {
        return String::new();
    }
    let parts: Vec<_> = named
        .iter()
        .map(|(name, spent)| format!("{name} {}ms", spent.as_millis()))
        .collect();
    format!(", in {}", parts.join(" then "))
}

/// Which level each surface asks for, named so the relationships between them can be stated.
///
/// A question waiting on a device outranks the panel somebody opened, and the panel outranks
/// nothing at all — these used to be the same level, and which landed on top was then a matter
/// of what the compositor happened to do with two surfaces that asked for the same thing.
const CENTER_LAYER: u32 = LAYER_TOP;
const PROMPT_LAYER: u32 = LAYER_OVERLAY;
/// A pairing question takes the seat outright while it is up. It is the one surface here a device
/// is waiting on, it accepts a typed PIN, and it opens over a panel that asks for the same thing —
/// asking for less leaves the panel holding the pointer.
const PROMPT_KEYBOARD_MODE: u32 = KEYBOARD_EXCLUSIVE;
const TOAST_LAYER: u32 = LAYER_OVERLAY;
/// The center is anchored to two edges, so it sits in the corner instead of being centered
/// along one edge like the toast column.
const CENTER_ANCHOR: u32 = ANCHOR_TOP | ANCHOR_RIGHT;
/// The toast column is anchored to the same corner as the center, and for the same reason: it is
/// the corner the panel it belongs to lives in, and a column down the middle of the screen sits
/// over whatever the user is actually looking at.
const TOAST_ANCHOR: u32 = ANCHOR_TOP | ANCHOR_RIGHT;
/// What the center keeps from the bar it was opened from, and from the screen when no bar
/// placed it.
///
/// The compositor has already moved this surface past the bar's reserved strip — it claims no
/// zone of its own and respects the ones that exist — so the margin left to set is the seam, and
/// nothing more. It was twenty-four, which put the center twenty-one pixels below the control
/// center opened from the same bar: that one covers the whole output and adds the seam to the end
/// the bar told it, while this one had already been moved to that end and added a gap on top.
const CENTER_MARGIN: i32 = 24;

/// Where the center's right edge sits, as a margin from the output's own.
///
/// The panel hangs under the module that opened it, the way the control center's does — centered
/// on it and clamped so the whole panel stays on the screen. Both are panels a bar module opens,
/// and one of them snapping to a corner while the other follows its module was a difference
/// nothing justified. It became visible when a lane could name `notifications` anywhere: the
/// module could sit on the left and the panel still opened on the right.
///
/// The anchor is a bar coordinate, so the width it is measured against is the bar's own. Nothing
/// opened by a press has one — the command asks for the center with no module behind it — and
/// that keeps the corner.
fn center_right_margin(anchor_x: Option<i32>, bar: BarFrame) -> i32 {
    // Lined up with the bar's own far edge, not the screen's. A panel flush with the screen when
    // the bar is held in from it lines up with nothing a person can see.
    let corner = bar.margin_beyond_far_edge();
    let Some(anchor_x) = anchor_x else {
        return corner;
    };
    // A bar too narrow to hold the panel between its own edges has no room to clamp into; its far
    // corner is the one answer still on the screen.
    let near = bar.margin_beyond_near_edge() + bar.width() - CENTER_WIDTH as i32;
    if near < corner {
        return corner;
    }
    let centered = bar.output_width() - anchor_x - CENTER_WIDTH as i32 / 2;
    centered.clamp(corner, near)
}

/// Where a bar sits on its output, for the surfaces that open against it.
///
/// Every panel and column this shell opens belongs to a bar rather than to a screen: it is opened
/// from one, it hangs under one, and with more than one screen it has to be the one that was
/// pressed. Placing them against the output's own edges was right only while the bar reached
/// those edges, which stopped being true the moment a file could hold it in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BarFrame {
    output_width: f32,
    box_of_the_bar: Rect,
}

impl BarFrame {
    pub(crate) fn new(output_width: f32, box_of_the_bar: Rect) -> Self {
        Self {
            output_width,
            box_of_the_bar,
        }
    }

    fn output_width(self) -> i32 {
        self.output_width.round() as i32
    }

    fn width(self) -> i32 {
        self.box_of_the_bar.width.round() as i32
    }

    /// What a surface anchored to the output's far edge must keep to line up with the bar's.
    pub(crate) fn margin_beyond_far_edge(self) -> i32 {
        (self.output_width - (self.box_of_the_bar.x + self.box_of_the_bar.width)).round() as i32
    }

    fn margin_beyond_near_edge(self) -> i32 {
        self.box_of_the_bar.x.round() as i32
    }
}
/// How long a pairing question waits before it gives up on its own.
///
/// BlueZ has a timeout of its own, and this is not it. This is the shell refusing to leave a
/// dialog over somebody's desktop, and a device holding a connection open, because nobody was at
/// the machine when the question arrived.
const PAIRING_TIMEOUT: Duration = Duration::from_secs(90);
/// A pairing question takes the whole output and the keyboard, because it is the one thing here
/// that is genuinely modal: something outside is waiting on an answer, and nothing behind it
/// should be reachable until it has one.
///
/// All four edges, which is how layer-shell spells "fill this output" — the dialog is then
/// centered inside that surface rather than being the surface, so the scrim it sits on can take
/// every press the dialog does not. Anchored to nothing, it was a small window over an undimmed
/// desktop: modal in what it was owed and in nothing that could be seen.
const PROMPT_ANCHOR: u32 = ANCHOR_TOP | ANCHOR_RIGHT | ANCHOR_BOTTOM | ANCHOR_LEFT;
/// The longest legacy Bluetooth PIN. A passkey is six digits and fits well inside it.
const MAX_PAIRING_TYPED: usize = 16;

/// The edit one key means to a single-line code field, or nothing.
///
/// Deliberately short. This field holds a PIN or a passkey, so there is no selection to extend
/// and no word to jump: everything a code field needs is a caret that moves and characters that
/// go in and come out.
const fn pairing_edit(action: KeyAction) -> Option<EditAction> {
    match action {
        KeyAction::Backspace { by_word } => Some(EditAction::Backspace { by_word }),
        KeyAction::Delete { by_word } => Some(EditAction::Delete { by_word }),
        KeyAction::Left { extend, by_word } => Some(EditAction::MoveLeft { extend, by_word }),
        KeyAction::Right { extend, by_word } => Some(EditAction::MoveRight { extend, by_word }),
        KeyAction::Home { extend } => Some(EditAction::Home { extend }),
        KeyAction::End { extend } => Some(EditAction::End { extend }),
        _ => None,
    }
}
/// How long to wait before retrying a dropped compositor stream.
/// How long the preference directory must go quiet before the theme is re-read.
///
/// A preference is written under a sibling name and renamed over the real one, so the shortest
/// deliberate change is already two events. Long enough to swallow that, short enough that
/// picking a theme still feels like pressing a button.
const THEME_SETTLE: Duration = Duration::from_millis(60);

/// Logical pixels added over a measured reading, absorbing per-output scale rounding.
const VALUE_MEASURE_SLACK: f32 = 2.0;

fn watch_then_read<W, T>(
    open_watch: impl FnOnce() -> Option<W>,
    read: impl FnOnce() -> T,
) -> (Option<W>, T) {
    let watch = open_watch();
    let snapshot = read();
    (watch, snapshot)
}

type ThemeReload = (preferences::CatalogueRead, Option<String>);

#[cfg(test)]
type ThemeLoader = Box<dyn FnMut() -> ThemeReload>;

#[cfg(test)]
#[derive(Clone, Copy)]
enum SyntheticWaylandStartupFailure {
    Display,
    Registry,
    Listener,
    Roundtrip,
}

/// Drawn while a bitmap is decoding and kept when none resolves, so the slot is never blank.
const ICON_FALLBACK: &str = "\u{f009c}";

#[derive(Debug, Clone, PartialEq, Eq)]
struct NamedOutput {
    global: u32,
    proxy: *mut wl_output,
    name: String,
    scale: i32,
    /// The current mode's height in physical pixels, or zero until the compositor has said.
    /// Physical rather than logical because the scale can arrive after it and change under it.
    height: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetResolution {
    /// The output whose bar was pressed. Outranks everything below it.
    Pressed(String),
    Focused(String),
    Fallback(String),
    Unavailable,
}

fn flush_queued_unmaps_with(
    display: *mut wl_display,
    unmapped: usize,
    synthetic: bool,
    flush: impl FnOnce(*mut wl_display) -> i32,
) -> Option<i32> {
    (unmapped > 0 && !synthetic && !display.is_null()).then(|| flush(display))
}

fn wayland_poll_events_after_flush(flushed: i32, error: Option<i32>) -> Option<i16> {
    if flushed >= 0 {
        Some(POLLIN)
    } else if error == Some(11) {
        Some(POLLIN | POLLOUT)
    } else {
        None
    }
}

fn wayland_connection_failed(revents: i16) -> bool {
    revents & (POLLERR | POLLHUP | POLLNVAL) != 0
}

#[derive(Debug, PartialEq, Eq)]
struct QueuedUnmaps {
    count: usize,
    can_acknowledge: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ShutdownDrain {
    Acknowledged,
    TimedOut,
    Failed(String),
}

struct ShutdownSync {
    callback: Cell<*mut wl_callback>,
    acknowledged: Cell<bool>,
}

impl ShutdownSync {
    fn new(callback: *mut wl_callback) -> Self {
        Self {
            callback: Cell::new(callback),
            acknowledged: Cell::new(false),
        }
    }

    fn acknowledge(&self, callback: *mut wl_callback) -> bool {
        if callback.is_null() || self.callback.get() != callback {
            return false;
        }
        self.callback.set(ptr::null_mut());
        self.acknowledged.set(true);
        true
    }

    fn take_pending(&self) -> *mut wl_callback {
        self.callback.replace(ptr::null_mut())
    }
}

static SHUTDOWN_SYNC_LISTENER: CallbackListener = CallbackListener {
    done: shutdown_sync_done,
};

fn poll_timeout_until(deadline: Instant, now: Instant) -> i32 {
    let millis = deadline
        .saturating_duration_since(now)
        .as_millis()
        .clamp(1, i32::MAX as u128);
    i32::try_from(millis).unwrap_or(i32::MAX)
}

fn wait_for_shutdown_ack_with(
    deadline: Instant,
    mut now: impl FnMut() -> Instant,
    mut turn: impl FnMut(i32) -> Result<bool, String>,
) -> ShutdownDrain {
    loop {
        let current = now();
        if current >= deadline {
            return ShutdownDrain::TimedOut;
        }
        match turn(poll_timeout_until(deadline, current)) {
            Ok(true) => return ShutdownDrain::Acknowledged,
            Ok(false) => {}
            Err(error) => return ShutdownDrain::Failed(error),
        }
    }
}

fn resolve_target(
    outputs: &[NamedOutput],
    hypr_json: Option<&str>,
    origin: Option<u32>,
) -> TargetResolution {
    // Where the press came from, when a press is what opened this. Nothing outranks it: the
    // panel belongs to the control somebody actually touched, and asking the compositor which
    // monitor it considers focused can only disagree with what they just did. An origin naming
    // an output that has since gone falls through, which is also what happens when the panel was
    // opened by the command rather than by a bar.
    if let Some(name) = origin.and_then(|global| {
        outputs
            .iter()
            .find(|output| output.global == global)
            .map(|output| output.name.clone())
    }) {
        return TargetResolution::Pressed(name);
    }
    if let Some(name) = hypr_json.and_then(focused_connector_name)
        && outputs.iter().any(|output| output.name == name)
    {
        return TargetResolution::Focused(name);
    }
    outputs
        .iter()
        .map(|output| output.name.as_str())
        .min()
        .map(|name| TargetResolution::Fallback(name.to_owned()))
        .unwrap_or(TargetResolution::Unavailable)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointerFocus {
    None,
    /// The toast's own surface, not its index. An index captured on enter goes stale the moment
    /// a toast column is added or removed, and a stale one silently sends the press to the wrong
    /// place.
    Toast(*mut wl_surface),
    Center,
    /// The pairing question, which is its own surface and can be up alongside the center.
    Prompt,
    /// The bar's own surface, not its index. An index captured on enter goes stale the moment a
    /// bar is added or removed, and a stale one silently sends the press to the wrong place.
    Bar(*mut wl_surface),
}

/// One toast column, bound to the output it belongs to.
struct Toast {
    output_global: u32,
    surface: LayerSurface,
}

/// Every duplicate toast column, one per live output — every instance draws the same content,
/// since `NotificationState` is the only source of truth. Mirrors `Bars`, minus the hover field:
/// toast hover indexes `state.visible_toasts()`, a list every instance shares, not a per-output
/// local zone, so it stays a plain field on the runtime instead of living here.
#[derive(Default)]
struct Toasts {
    toasts: Vec<Toast>,
}

impl Toasts {
    fn toasts(&self) -> &[Toast] {
        &self.toasts
    }

    fn toasts_mut(&mut self) -> &mut [Toast] {
        &mut self.toasts
    }

    fn push(&mut self, toast: Toast) {
        self.toasts.push(toast);
    }

    fn has_output(&self, output_global: u32) -> bool {
        self.toasts
            .iter()
            .any(|toast| toast.output_global == output_global)
    }

    /// Returns the toast owning a layer proxy, so one listener can serve every surface.
    fn find_layer(&mut self, layer: *mut zwlr_layer_surface_v1) -> Option<&mut Toast> {
        self.toasts
            .iter_mut()
            .find(|toast| toast.surface.owns_layer(layer))
    }

    fn retire_frame(&mut self, callback: *mut wl_callback) -> bool {
        self.toasts
            .iter_mut()
            .any(|toast| toast.surface.retire_frame(callback))
    }

    fn find_surface(&self, surface: *mut wl_surface) -> Option<usize> {
        self.toasts
            .iter()
            .position(|toast| !surface.is_null() && toast.surface.surface == surface)
    }

    /// Removes the toast for an output, handing its surface back so the caller can destroy it.
    fn take_output(&mut self, output_global: u32) -> Option<LayerSurface> {
        let index = self
            .toasts
            .iter()
            .position(|toast| toast.output_global == output_global)?;
        Some(self.toasts.remove(index).surface)
    }

    fn take_all(&mut self) -> Vec<LayerSurface> {
        std::mem::take(&mut self.toasts)
            .into_iter()
            .map(|toast| toast.surface)
            .collect()
    }

    fn mark_all_dirty(&mut self) {
        for toast in &mut self.toasts {
            toast.surface.pacing.mark_dirty();
        }
    }

    /// The renderer every instance shares for text measurement. The same string at the same
    /// width shapes identically no matter which renderer does the measuring, so letting every
    /// instance measure with its own would just build redundant Pango/font-shaping caches for
    /// text that is only ever drawn once per instance from the measurement's own perspective.
    fn measuring_renderer(&mut self) -> Option<&mut Renderer> {
        self.toasts
            .iter_mut()
            .find_map(|toast| toast.surface.renderer.as_mut())
    }
}

/// The resident `rhyven` service. Notifications are its reason to exist: D-Bus, storage, and
/// the toast/center surfaces that present a record are all one feature. The status bar is a
/// passenger, not a peer — it has no logic in common with notifications and lives here only
/// because it shares this runtime's Wayland connection, listener tables, and poll cycle.
struct ResidentRuntime {
    state: NotificationState,
    dbus: Option<NotificationDbus>,
    /// The resident loop owns GLib dispatch independently of any one D-Bus feature. The tray and
    /// other session integrations keep receiving events after notification admission is disabled.
    glib: GlibContext,
    notification_ipc: Option<NotificationIpc>,
    /// The output whose bar opened the center, so the panel appears on the screen that was
    /// pressed rather than on whichever one the compositor considers focused.
    ///
    /// None when nothing pressed it — the `rhyven notifications` command has no origin to
    /// offer, and neither does a bar that has since gone.
    center_origin: Option<u32>,
    /// Where on the bar the module that opened the center sits, and nothing when no module did.
    center_anchor_x: Option<i32>,
    /// What each distinct body wraps onto, and how wide each distinct sender name draws.
    ///
    /// Keyed by the text rather than by the record it came from. A notification that replaces
    /// another keeps its identity and changes its words, so an id would hand the new message the
    /// old message's shape. Every other input to the shaping — size, width, line cap, font — is a
    /// constant, which is what makes the same string always measure the same and lets an entry be
    /// kept for as long as anything still shows that text.
    ///
    /// Measuring is not cheap: five hundred bodies cost about seventeen milliseconds to shape,
    /// and the frame they are shaped for has under seventeen to spend. Only a handful are ever
    /// visible, but the scroll geometry needs every card's height to place any of them, so the
    /// answer is to measure each one once rather than to measure fewer.
    ///
    /// What it costs to keep is a second copy of text history already holds, bounded by
    /// [`MEASURED_TEXT_CEILING`] and swept back down to what is on screen — kilobytes for the
    /// bodies a session actually sees, against a frame budget it was otherwise spending twice.
    measured: MeasuredText,
    /// Bounded recovery for the open-center socket. It carries one command and nothing else, so
    /// a socket that cannot be bound costs `rhyven notifications` and leaves the rest running.
    notification_ipc_retry: ServiceRetry,
    /// Bounded recovery for the exported D-Bus service itself, which is the whole feature.
    notification_service_retry: ServiceRetry,
    /// When a save that failed is worth offering again. A full disk is the usual reason and it
    /// empties; the history stays owed until it does.
    store_retry: ServiceRetry,
    /// Outputs whose bar was taken down by a render failure, and when each is worth another
    /// try. Keyed by registry global, removed on the first frame that draws and when the output
    /// leaves. Without it a renderer that could not be created was created again on the next
    /// turn, one full round trip later, forever — 100% of one core here and one in the
    /// compositor for as long as the GPU stayed unhappy.
    bar_retries: HashMap<u32, ServiceRetry>,
    /// When the system bus is worth connecting to again. Both buses used to be tried exactly
    /// once, at startup: a shell that won the race against D-Bus at login had no tray, no
    /// logind, and no pairing agent for the rest of the session, and only one of the three
    /// said so.
    system_bus_retry: ServiceRetry,
    /// The same, for the session bus the tray lives on.
    tray_bus_retry: ServiceRetry,
    /// Absent when the state path is unusable, in which case history lives only in memory.
    store: Option<StoreRoot>,
    store_worker: Option<NotificationStoreWorker>,
    retired_store_worker: Option<NotificationStoreWorker>,
    history_generation: u64,
    bars: Bars,
    hypr_sockets: Option<SocketPaths>,
    /// How a retry re-resolves the sockets. A function pointer rather than a direct call, so a
    /// test can retry against paths of its own without a live compositor stealing them.
    hypr_resolve: fn() -> Option<SocketPaths>,
    hypr_events: Option<EventStream>,
    hypr_worker: Option<HyprlandSnapshotWorker>,
    /// Bounded recovery for a snapshot worker that failed to start.
    hypr_worker_retry: ServiceRetry,
    /// Bounded recovery for a reading the compositor did not answer.
    hypr_snapshot_retry: ServiceRetry,
    /// The reading a failed snapshot still owes, kept so recovery re-asks for exactly what
    /// went missing rather than for everything.
    pending_hypr_recovery: Option<SnapshotKind>,
    #[cfg(test)]
    hypr_worker_start: Option<Box<dyn FnMut() -> Result<HyprlandSnapshotWorker, String>>>,
    hypr_connection_epoch: u64,
    hypr_focus_epoch: u64,
    pending_hypr_demand: Option<SnapshotDemand>,
    pending_hypr_dispatch: Option<DispatchDemand>,
    latest_focus: HashMap<String, (i32, u64)>,
    latest_focused_output: Option<(String, u64)>,
    /// When a dropped stream may be retried. Without a deadline the poll would block forever and
    /// the workspaces would never come back.
    hypr_retry_at: Instant,
    /// The clock wakes once a minute, on the boundary.
    clock: PacedTimer,
    /// The second timed source: CPU and memory counters, which the kernel exposes only as values
    /// to be read rather than as events to be woken by. It wakes once a second but redraws only
    /// when a displayed percentage actually changes, so an idle machine still repaints rarely.
    /// Drives every reading the kernel publishes as a value rather than an event: CPU, memory,
    /// brightness, and charge. One timer for all four, since a second one would wake the process
    /// more often to answer the same kind of question.
    stats_timer: PacedTimer,
    stats: SystemStats,
    backlight_worker: Option<BacklightSnapshotWorker>,
    backlight_generation: u64,
    backlight_worker_epoch: u64,
    backlight_intent: u64,
    desired_backlight: Option<u8>,
    pending_backlight_refresh: Option<BacklightSnapshotDemand>,
    backlight_worker_retry: ServiceRetry,
    /// When the next periodic backlight sample may run after `/sys/class/backlight` read absent.
    backlight_next_sample_at: Option<Duration>,
    #[cfg(test)]
    backlight_worker_start: Box<dyn FnMut() -> Result<BacklightSnapshotWorker, String>>,
    /// Absent on a machine with no backlight, which is an ordinary desktop rather than a fault.
    backlight: Option<Brightness>,
    /// Absent on a machine with no battery, for the same reason.
    battery: Option<Battery>,
    /// Which modules the bar shows, and in what order.
    ///
    /// Read once at start. Unlike the theme, which a person changes from inside this shell, the
    /// arrangement is a file they edit — and this shell does not yet reread it, so a change takes
    /// a restart. Cached here rather than read per tick for the reason the theme is: a bar tick
    /// touching the filesystem is a bar tick that can stall.
    bar_config: crate::features::bar::config::BarConfig,
    /// The palette every bar draws with.
    ///
    /// Unlike an overlay, this process does not exit, so watcher invalidations update this cached
    /// value and bar ticks consume it without touching the filesystem.
    theme: Theme,
    /// A previously valid custom catalogue remains authoritative if its replacement is missing or
    /// malformed. A process that started on built-ins can still follow ordinary theme-key writes.
    theme_from_catalogue_file: bool,
    #[cfg(test)]
    theme_loader: Option<ThemeLoader>,
    /// The default route's interface and how much it is moving. Sampled on the same tick, since
    /// byte counters are cumulative and only their movement is a rate.
    traffic: NetworkTraffic,
    thermometer: crate::platform::cpu_temperature::CpuThermometer,
    /// The system bus, for the three readings only a daemon can answer. Absent when there is no
    /// system bus to reach, which leaves those three modules out and nothing else affected.
    system_bus: Option<SystemBus>,
    /// The seat manager, when there is one. Absent leaves the lock screen reachable only by
    /// running `rhyven lock`, and everything else in this runtime unaffected — which is the
    /// same feature-local bargain every other daemon here is held to.
    logind: Option<Logind>,
    /// The lock screen this runtime started, while it is up.
    lock: Option<LockChild>,
    /// When the screen locks itself, and whether sleep waits for it.
    session_config: SessionConfig,
    /// The idle notifier, when the compositor has one. Absent costs idle locking alone.
    idle_notifier: *mut ext_idle_notifier_v1,
    idle_notifier_global: Option<u32>,
    /// The one notification this runtime asks for, once a notifier and a seat both exist.
    idle_notification: *mut ext_idle_notification_v1,
    idle_notification_listener: IdleNotificationListener,
    services: SystemServices,
    services_worker: Option<SystemServicesWorker>,
    services_worker_retry: ServiceRetry,
    /// Failed current-generation reads, independent of whether the worker started successfully.
    services_snapshot_retry: ServiceRetry,
    #[cfg(test)]
    services_worker_start: Option<Box<dyn FnMut() -> Result<SystemServicesWorker, String>>>,
    services_generation: u64,
    pending_radio: std::collections::VecDeque<(
        ServicesDemand,
        crate::platform::system_services_worker::RadioAction,
    )>,
    pending_services: Option<ServicesDemand>,
    /// The session bus, used only for the tray. Separate from the system bus because the tray's
    /// protocol lives beside the user's own applications rather than beside the machine's
    /// daemons.
    session_bus: Option<SystemBus>,
    tray_worker: Option<TrayWorker>,
    /// Decodes backgrounds, which are photographs the size of a monitor and take seconds.
    wallpaper_worker: Option<WallpaperWorker>,
    tray_generation: u64,
    tray_refresh_pending: bool,
    tray: Vec<TrayItem>,
    /// This shell's claim on the watcher name. With another watcher alive the claim stays
    /// queued and the remote one is read like any host would; alone, this process becomes the
    /// watcher and the tray exists because of it.
    tray_watcher: Option<TrayWatcher>,
    /// A stable handle per tray item, assigned the first time it is seen.
    ///
    /// Position cannot identify a tray item across a refresh: an application that quits shifts
    /// every item after it, so a press resolved by position would activate the wrong one. A
    /// handle is only ever reused by the same item, so a press on one that has since vanished
    /// resolves to nothing — which is the honest outcome.
    tray_handles: std::collections::HashMap<String, usize>,
    next_tray_handle: usize,
    /// Each bar reading's measured width, keyed by the exact string shown.
    ///
    /// Measured once per distinct string by whichever renderer is available and then shared by
    /// the render, press, and hover paths, so all three lay modules out identically. A string no
    /// renderer has measured yet falls back to the layout's per-character budget — which only
    /// lasts until the first paint, since painting is what fills this map.
    bar_value_widths: std::collections::HashMap<(String, crate::shared::ui::FontWeight), f32>,
    /// Where the bar's font sets its baseline below a line's center, per unit of size — measured
    /// once through a live renderer, `None` until one exists. The layout's budget stands until
    /// then, exactly as a reading's per-character budget does.
    bar_text_anchor: Option<f32>,
    /// What the focused window's title bar says, and nothing while focus rests on no window.
    window_title: Option<String>,
    /// The focused client's address, for matching a title that changes in place to the one
    /// window worth repainting a bar for.
    focused_client: Option<String>,
    /// Set by a `PropertiesChanged` callback and cleared once the re-read has happened.
    ///
    /// Boxed so its address stays put: the subscription holds a raw pointer to it for the whole
    /// life of the connection, and a flag that moved with the runtime would leave that pointer
    /// aimed at freed memory.
    services_dirty: Box<bool>,
    /// Set by any signal a tray item or the watcher emits, and cleared by the refresh it asks
    /// for. Boxed so the address handed to GDBus survives this runtime moving.
    tray_dirty: Box<bool>,
    /// The watcher's own item list as of the last read.
    ///
    /// When this process is the watcher, a registration is something it learns directly rather
    /// than over the bus — and whether the daemon reflects a connection's own broadcast back to
    /// it is not a thing to build a visible path on. The list is local and two entries long, so
    /// comparing it costs nothing and depends on nothing.
    tray_local_items: Option<Vec<String>>,
    /// Turns of the sampler since the tray was last reconciled against the bus.
    ///
    /// The signals above are what make the tray current; this is what makes it *correct*. An
    /// application that changes its icon without announcing it, or a signal missed in the window
    /// before a subscription lands, would otherwise leave a wrong icon on the bar for as long as
    /// the session runs. Reading everything back occasionally costs a fraction of what reading it
    /// every second did and removes that outcome entirely.
    tray_reconcile_ticks: u32,
    /// PulseAudio's change stream. Events trigger, a query resolves — so an idle session spawns
    /// nothing, and nothing here samples on a timer.
    audio_events: Option<AudioEvents>,
    audio_helpers: crate::platform::process::Helpers,
    // Declared after the subscription so automatic teardown stops event admission before joining.
    audio_worker: Option<AudioSnapshotWorker>,
    audio_generation: u64,
    /// How many acts on the sound server the user has asked for. Carried out with every reading
    /// so one taken before the latest act can be told from one taken after it — the first would
    /// put a level back where it was a moment ago, which is a bar arguing with the wheel.
    audio_intent: u64,
    /// Whether an act of this shell'''s own is still travelling to the sound server.
    ///
    /// While it is, the server'''s own announcements describe a machine part-way through what was
    /// asked of it, and a reading taken on one of them is older than the screen it would replace.
    audio_write_outstanding: bool,
    /// Service invalidations arriving during a write owe one read after it settles.
    audio_refresh_deferred: bool,
    audio_connection_epoch: u64,
    pending_audio_refresh: Option<AudioSnapshotDemand>,
    audio_worker_retry: ServiceRetry,
    #[cfg(test)]
    audio_worker_start: Option<Box<dyn FnMut() -> Result<AudioSnapshotWorker, String>>>,
    audio: AudioState,
    /// Earliest moment a dropped audio subscription may be restarted.
    audio_retry_at: Instant,
    /// The last thing said out loud about how well this shell can hear the sound server.
    ///
    /// Held so each change is reported once rather than every five seconds for as long as it
    /// lasts. A retry that speaks each time it fails turns a missing dependency into a stream,
    /// and a stream is what people filter out. Starts at `Full` so a shell that connects
    /// properly says nothing at all.
    audio_reported_health: bar::AudioHealth,
    wallpapers: wallpaper::Wallpapers,
    /// The one decoded background, with the path and the outputs it was decoded to cover.
    ///
    /// One image for every monitor rather than one each: the framing differs per output and is
    /// done while drawing, so three decodes produced three copies of the same photograph that
    /// differed only in how much of each was shown.
    wallpaper_image: Option<wallpaper::DecodedWallpaper>,
    /// The picture being replaced, while it is still on screen underneath the new one.
    wallpaper_fade: Option<wallpaper::Fade>,
    /// The shape the last change took, so the next one is never the same.
    wallpaper_reveal_last: crate::render::ImageReveal,
    /// What has been asked of the worker and not yet come back.
    wallpaper_awaiting: Option<(std::path::PathBuf, Vec<(i32, i32)>)>,
    /// The last request that came back undecodable, kept from being asked for again until its
    /// backoff runs out.
    wallpaper_retry: wallpaper::DecodeRetry,
    /// When the choice was seen to have moved, so the wait from picking to seeing has a number.
    wallpaper_changed_at: Option<Instant>,
    /// What each surface cost this turn, and what they cost together.
    ///
    /// Cleared at the top of every turn. The total is kept beside the parts so a stretch can be
    /// asked how much of its own wall time was rendering, without summing four numbers each
    /// time a boundary is crossed.
    render_cost: [Duration; RENDER_TARGETS.len()],
    render_elapsed: Duration,
    log: Log,
    /// Icon decoding runs off the event loop; its descriptor joins the poll set.
    icons: Option<IconWorker>,
    icon_cache: IconCache,
    /// Persistence is coalescible: many changes in one loop turn produce one write.
    history_dirty: bool,
    /// What wakes the loop when a record is due. Absent while the descriptor is being recovered,
    /// which costs precision rather than expiry: [`Self::bounded_timeout`] falls back to the
    /// earliest deadline, so the loop still comes back and [`Self::expire_due`] still runs.
    timer: Option<TimerFd>,
    /// Bounded recovery for that descriptor.
    expiry_timer_retry: ServiceRetry,
    started: Instant,
    display: *mut wl_display,
    egl: crate::render::EglSession,
    registry: *mut wl_registry,
    compositor: *mut wl_compositor,
    compositor_version: u32,
    compositor_global: Option<u32>,
    layer_shell: *mut zwlr_layer_shell_v1,
    layer_shell_version: u32,
    layer_shell_global: Option<u32>,
    /// Present only on compositors that implement it. Without it the indicator keeps toggling,
    /// which is usable but not the intended gesture.
    focus_grab_manager: *mut hyprland_focus_grab_manager_v1,
    /// The registry name the manager was bound under, so its removal can be recognised.
    ///
    /// Every other global here keeps one. Without it the removal fell through to the output
    /// lookup, which does not know this name and quietly did nothing, leaving a destroyed proxy
    /// to be used again the next time a panel asked for a grab.
    focus_grab_manager_global: Option<u32>,
    focus_grab: *mut hyprland_focus_grab_v1,
    /// Which surface the live grab names, so a change of owner is noticed rather than a grab
    /// being retaken every time anything is redrawn.
    focus_grabbed: *mut wl_surface,
    focus_grab_listener: FocusGrabListener,
    /// Present only on compositors that implement it. Without it every clickable keeps the
    /// default arrow cursor, which is usable but not the intended affordance.
    cursor_shape_manager: *mut wp_cursor_shape_manager_v1,
    cursor_shape_manager_global: Option<u32>,
    cursor_shape_device: *mut wp_cursor_shape_device_v1,
    outputs: Vec<NamedOutput>,
    toasts: Toasts,
    center: LayerSurface,
    /// The surface a pairing question is drawn on.
    ///
    /// Its own, rather than a row inside the center. A pairing question arrives without anyone
    /// asking for it and a device is holding a connection open waiting on it: putting it inside
    /// a panel means it can only be answered while that panel happens to be open, which is
    /// exactly the case an unasked-for question does not satisfy.
    prompt: LayerSurface,
    /// Which answer the pointer is over, if either.
    prompt_hover: Option<PromptZone>,
    /// The cursor shape the question last asked for, so it asks again only when it changes.
    prompt_cursor: u32,
    /// When an unanswered question gives up on its own.
    ///
    /// A device cannot be left holding a connection forever because nobody was at the machine,
    /// and a dialog nobody dismissed must not sit over the desktop until the session ends.
    prompt_deadline: Option<Duration>,
    /// A pairing the user accepted, waiting for BlueZ to finish bonding so the link can go up.
    ///
    /// Here rather than in the panel that started it, because the panel does not survive the
    /// question. A pairing dialog takes the compositor's focus grab; taking one clears whatever
    /// held it; and a panel whose grab is cleared is a panel that has been dismissed. So the
    /// panel dies the moment the question appears, taking with it any memory that a press was
    /// half done — which is why pairing still ended in the known list waiting for a second press.
    ///
    /// Whatever finishes the act has to outlive the question, and this side already knows the
    /// answer was yes.
    pairing_link: Option<PairingLink>,
    /// Whether the open question has already said it cannot be drawn.
    ///
    /// Once per question and not once per cycle: the check runs on every turn of the loop, and a
    /// reason repeated sixty times a second is a reason nobody reads.
    prompt_blocked: bool,
    /// The pairing question being asked, with no D-Bus in it.
    pairing: PairingState,
    /// The reply channel BlueZ is still waiting on for that question.
    ///
    /// Held apart from the question so the pure state stays pure: one is what the surface draws,
    /// the other is a pointer that must be answered exactly once.
    pending_call: Option<PendingCall>,
    /// What has been typed into a question that wants a code.
    pairing_typed: TextInput,
    /// The pairing agent this shell exports.
    ///
    /// Registered once, here, for as long as the shell runs. It used to live inside the control
    /// center, which meant BlueZ could only ask a question while that panel happened to be open
    /// — and a pairing somebody started from their phone had nowhere to ask at all.
    bluetooth_agent: Option<BluetoothAgent>,
    /// Authoritative logical distance from the notification history's leading edge.
    center_scroll_offset: f32,
    /// The body line count each visible card measured on its last paint. Hover resolution tests
    /// pointer motion against these rather than re-shaping text on every motion event, which
    /// would Pango-shape up to [`crate::features::notifications::state`]'s whole history hundreds of times
    /// a second. Empty until the first render; hover resolution no-ops against an empty cache
    /// rather than hit-testing stale geometry.
    toast_body_lines: Vec<u16>,
    center_body_lines: Vec<u16>,
    /// Visible multiline byte geometry from the last paint, index-parallel to each host's cards.
    /// Pointer motion reads these caches instead of reshaping text on every event.
    toast_body_geometry: Vec<Option<ConstrainedTextGeometry>>,
    center_body_geometry: Vec<Option<ConstrainedTextGeometry>>,
    /// Each visible card's measured action-label widths, from that host's last paint.
    ///
    /// Cached for the same reason the body-line counts beside it are: a button is now as wide as
    /// its own label, so a press resolved against unmeasured widths would be testing against
    /// buttons the user never saw.
    /// Each visible toast's measured sender width, from the last paint. Kept for the same
    /// reason the body-line counts beside it are: a toast that leaves has to take the
    /// measurements it was drawn with, and by then it is out of the list they came from.
    toast_name_widths: Vec<f32>,
    toast_action_widths: Vec<Vec<f32>>,
    center_action_widths: Vec<Vec<f32>>,
    /// Each visible card's own action list, from that host's last paint.
    ///
    /// Cached for the same reason the widths beside it are. A card's buttons are not always the
    /// ones its sender sent — a closed record keeps the ones that open the file it named and
    /// loses the rest — so a press resolved against the sender's list would be testing against
    /// buttons that are not on screen.
    toast_actions: Vec<Vec<NotificationAction>>,
    center_actions: Vec<Vec<NotificationAction>>,
    /// When each visible toast first appeared, so a new one slides in and the rest do not.
    ///
    /// Keyed by lifecycle rather than by id: a replacement reuses the id, and a replaced toast
    /// that inherited the original's arrival would be a new message that never announced itself.
    toast_arrivals: MotionSet<LifecycleToken>,
    /// What each visible toast is, kept so it can still be drawn after it stops being one.
    ///
    /// Cloned once when a toast appears rather than once per frame: a record carries an image,
    /// and copying five of those sixty times a second to be ready for a departure that may never
    /// come is paying continuously for something that happens once.
    departures: Departures,
    /// When each card in the center was last opened or closed, while it is still moving.
    ///
    /// Only the ones in flight. A card that has finished has nothing left to remember, and
    /// keeping every card anyone ever opened would be a set bounded by a session rather than by
    /// what is on screen.
    center_openings: HashMap<NotificationId, Duration>,
    /// When the toast that is opening or closing started, while it is still moving.
    ///
    /// Kept apart from `center_openings` rather than shared with it: the two hosts name their
    /// cards by different identities, and a toast replaced by its sender must not inherit the
    /// movement of the message it replaced. Only the ones in flight, for the same reason the
    /// center keeps only those.
    toast_openings: MotionSet<LifecycleToken>,
    /// The one toast the user opened to read in full.
    ///
    /// At most one at a time, and expanding another closes it: the surface has to find room for
    /// whatever is open, and one card bounds that room to one card's worth. A column where every
    /// card could be open at once would have the whole screen for a worst case.
    ///
    /// By lifecycle rather than by id, for the same reason the pause below is: a replacement
    /// reuses the id, and a replaced toast that inherited the expansion would open a message
    /// nobody asked to see.
    toast_expanded: Option<LifecycleToken>,
    /// How tall every toast surface is currently sized. Remembered so a resize is asked for only
    /// when the number actually changes — a surface re-sized every frame is a repaint every
    /// frame, on a column that is otherwise standing still.
    toast_surface: u32,
    /// Watches the preference directory so a theme chosen anywhere else reaches this process.
    ///
    /// A signal, never the value: what arrives says only that something under the directory
    /// moved. The preference is re-read and re-validated before anything is recoloured, so a
    /// file being rewritten, truncated, or replaced with nonsense cannot recolour a panel from
    /// a state that was never stored.
    theme_watch: Option<DirectoryWatcher>,
    /// Coalesces a write's several events into one re-read. A preference is written under a
    /// sibling name and renamed over the real one, so even one deliberate change arrives as
    /// more than one hint.
    theme_settle: RefreshDebounce,
    /// The same directory holds the chosen wallpaper, so the same watch already reports it.
    /// A debounce of its own, because a theme changing is not a reason to repaint three
    /// full-screen backgrounds and a wallpaper changing is not a reason to re-read a palette.
    wallpaper_settle: RefreshDebounce,
    /// The same directory also holds `bar.toml` and `rhyven.toml`. Reusing the single existing
    /// watch keeps idle resource cost at zero (no extra inotify descriptor or polling timer).
    config_settle: RefreshDebounce,
    /// What the backgrounds were last drawn for, so an unrelated write to the directory does
    /// not repaint them.
    wallpaper_chosen: Option<std::path::PathBuf>,
    /// Which notifications the user opened to read in full.
    ///
    /// Kept by identity rather than by position: history shifts as notifications arrive and are
    /// dismissed, and an index would silently start pointing at somebody else's message. Cleared
    /// entries are pruned when history is, so the set cannot grow without bound.
    expanded: HashSet<NotificationId>,
    /// Which record the keyboard is on, by identity for the same reason `expanded` is: history
    /// shifts as notifications arrive, and an index would silently move to somebody else's.
    center_focus: Option<NotificationId>,
    toast_hover: Option<(usize, CardZone)>,
    /// The toast card under the pointer, independent of `toast_hover`'s zone: a countdown pauses
    /// on any part of the card without depending on visual or cursor policy. Generation-bearing
    /// identity keeps a moving or replaced stack from redirecting ownership.
    toast_hovered: Option<LifecycleToken>,
    /// The one toast whose countdown is currently held, and the only record this runtime has
    /// paused.
    ///
    /// One owner for both reasons there are to hold a countdown, never one per reason:
    /// `pause_expiry` refuses a record that is already paused and `resume_expiry` takes the
    /// remainder, so two independent pausers would either resume a record the other still holds
    /// or latch one forever. Whatever this names was paused by this runtime and is resumed by it.
    toast_expiry_pause: Option<LifecycleToken>,
    center_hover: Option<CenterZone>,
    seat: *mut wl_seat,
    seat_global: Option<u32>,
    pointer: *mut wl_pointer,
    /// Which surface currently owns the pointer. Both are interactive, and only the surface
    /// under the pointer may resolve a press.
    pointer_focus: PointerFocus,
    pointer_position: (f32, f32),
    /// The most recent `pointer_enter` serial. Never refreshed from a button or axis event: the
    /// cursor-shape protocol requires the latest *enter* serial specifically, and reusing it for
    /// every `set_shape` call triggered by later motion is exactly what it authorizes. Discarded
    /// on pointer capability loss, alongside the device it would otherwise be used with.
    pointer_serial: u32,
    pointer_axis: AxisStepAccumulator,
    keyboard: *mut wl_keyboard,
    keyboard_on_center: bool,
    /// Whether the keyboard is on the pairing question rather than the center. Tracked apart:
    /// both can be up, and only one of them is being typed into.
    keyboard_on_prompt: bool,
    /// Absent when xkb is unavailable: keys are then ignored rather than guessed.
    xkb: Option<XkbKeyboard>,
    target: Option<String>,
    hypr_json: Option<String>,
    presentation_disabled: bool,
    /// Prevents a second shutdown drain. The private queue only dispatches its sync callback;
    /// ordinary presentation callbacks remain pending until the display is disconnected.
    presentation_draining: bool,
    registry_listener: RegistryListener,
    output_listener: OutputListener,
    layer_listener: LayerListener,
    frame_listener: CallbackListener,
    seat_listener: SeatListener,
    pointer_listener: PointerListener,
    keyboard_listener: KeyboardListener,
    #[cfg(test)]
    synthetic_proxies: bool,
    #[cfg(test)]
    bar_render_probe: bar::BarRenderProbe,
    #[cfg(test)]
    bar_buffer_scale_requests: Vec<(*mut wl_surface, i32)>,
    /// How many decodes were handed to the wallpaper worker, so a test can tell one from two.
    #[cfg(test)]
    wallpaper_requests: usize,
    // Last: containment stays armed through every worker/native field destructor.
    exit_deadline: Option<crate::platform::shutdown::ExitDeadline>,
}

pub(crate) fn run() -> Result<(), String> {
    // Said at the start rather than at the first scroll, so "it printed nothing" can be told
    // apart from "it printed nothing because no scroll ever reached it". Without this line the
    // two are the same silence, and the second is the more interesting of them.
    if crate::runtime::scroll::narrating() {
        log::line(
            Level::Debug,
            "scroll",
            "narrating every axis event; this shell is the one listening",
        );
    }
    // One dormant thread for this process, created before workers. It is armed only on final
    // shutdown; normal operation and all live readings keep their existing scheduling.
    let exit_deadline = crate::platform::shutdown::ExitDeadline::new()?;
    // Declared after containment, so even its native source destructors remain covered.
    let shutdown = crate::platform::shutdown::Shutdown::new()?;
    log::line(
        Level::State,
        "resident.lifecycle",
        &format!("pid={} start", std::process::id()),
    );
    let result = (|| {
        let mut runtime = ResidentRuntime::new()?;
        runtime.exit_deadline = Some(exit_deadline.clone());
        let result = runtime.run(&shutdown);
        if let Some(deadline) = &runtime.exit_deadline {
            deadline.arm_teardown();
        }
        log::line(
            Level::State,
            "resident.lifecycle",
            "shutdown budget=3s; pending history persistence is best-effort",
        );
        if result.is_ok() {
            runtime.drain_presentation_before_shutdown();
        }
        result
    })();
    // The runtime and all worker fields have dropped before this end marker.
    log::line(
        Level::State,
        "resident.lifecycle",
        &format!("pid={} end success={}", std::process::id(), result.is_ok()),
    );
    result
}

/// Storage is feature-local: an unusable state path degrades to in-memory history and never
/// stops notification delivery.
fn open_store() -> Option<StoreRoot> {
    match StoreRoot::open() {
        Ok(root) => Some(root),
        Err(error) => {
            log::line(
                Level::State,
                "notifications.storage",
                &format!("history is not persisted: {error}"),
            );
            None
        }
    }
}

impl Drop for ResidentRuntime {
    fn drop(&mut self) {
        if let Some(deadline) = &self.exit_deadline {
            deadline.arm_teardown();
        }
        self.log.state(
            "resident.lifecycle",
            &format!("pid={} shutdown begin graphics", std::process::id()),
        );
        self.cleanup_wayland_startup();
        self.log.state(
            "resident.lifecycle",
            &format!(
                "pid={} graphics teardown returned; joining workers",
                std::process::id()
            ),
        );
        self.shutdown_backlight_worker();
        let latest = self.history_dirty.then(|| {
            (
                self.history_generation.wrapping_add(1),
                Snapshot {
                    dnd_enabled: self.state.dnd_enabled(),
                    records: self.state.history().to_vec(),
                },
            )
        });
        if let Some(worker) = self.store_worker.as_mut()
            && let Some(result) = worker.shutdown_with_latest(latest)
            && let Some(error) = result.error
        {
            self.log.error(
                "notifications.storage",
                &format!("history is no longer persisted: {error}"),
            );
        }
    }
}

impl ResidentRuntime {
    fn new() -> Result<Self, String> {
        Self::new_with_notification_dbus(NotificationDbus::new)
    }

    fn new_with_notification_dbus(
        create_dbus: impl FnOnce(&GlibContext) -> Result<NotificationDbus, String>,
    ) -> Result<Self, String> {
        let glib = GlibContext::new()
            .ok_or_else(|| "unable to create the resident GLib main context".to_string())?;
        let dbus = match create_dbus(&glib) {
            Ok(dbus) => Some(dbus),
            Err(error) => {
                log::line(
                    Level::State,
                    "notifications.dbus",
                    &format!("notifications are disabled: {error}"),
                );
                None
            }
        };
        let store = dbus.as_ref().and_then(|_| open_store());
        let (mut theme_watch, (theme_catalogue, theme_key)) = watch_then_read(
            || preferences::directory_path().and_then(|path| DirectoryWatcher::open(&path).ok()),
            preferences::read_theme,
        );
        let (theme_catalogue, theme_from_catalogue_file) = match theme_catalogue {
            preferences::CatalogueRead::Loaded(catalogue) => (catalogue, true),
            preferences::CatalogueRead::Missing | preferences::CatalogueRead::Invalid => {
                (crate::theme::Catalogue::built_in(), false)
            }
        };
        let theme = theme_catalogue.resolve(theme_key.as_deref()).theme();
        let mut theme_settle = RefreshDebounce::default();
        let mut config_settle = RefreshDebounce::default();
        if let Some(watch) = theme_watch.as_mut()
            && watch.drain().rescan
        {
            // A replacement during the snapshot read is already queued on the watch installed
            // above. Recover now and make the first loop turn reopen it through the same boundary.
            watch.recover();
            theme_settle.hint(Duration::ZERO, Duration::ZERO);
            config_settle.hint(Duration::ZERO, Duration::ZERO);
        }
        let session_config = preferences::session_config();
        let mut egl = crate::render::EglSession::default();
        egl.set_ui_font_family(session_config.font_family().map(str::to_owned));
        Ok(Self {
            state: NotificationState::default(),
            dbus,
            glib,
            notification_ipc: None,
            center_origin: None,
            center_anchor_x: None,
            measured: MeasuredText::default(),
            notification_ipc_retry: ServiceRetry::default(),
            notification_service_retry: ServiceRetry::default(),
            store_retry: ServiceRetry::default(),
            bar_retries: HashMap::new(),
            system_bus_retry: ServiceRetry::default(),
            tray_bus_retry: ServiceRetry::default(),
            store,
            store_worker: None,
            retired_store_worker: None,
            history_generation: 0,
            bars: Bars::default(),
            hypr_sockets: hyprland_ipc::socket_paths(),
            hypr_resolve: hyprland_ipc::socket_paths,
            hypr_events: None,
            hypr_worker: None,
            hypr_worker_retry: ServiceRetry::default(),
            hypr_snapshot_retry: ServiceRetry::default(),
            pending_hypr_recovery: None,
            #[cfg(test)]
            hypr_worker_start: None,
            hypr_connection_epoch: 0,
            hypr_focus_epoch: 0,
            pending_hypr_demand: None,
            pending_hypr_dispatch: None,
            latest_focus: HashMap::new(),
            latest_focused_output: None,
            hypr_retry_at: Instant::now(),
            // Both opened by the first loop turn through the same recovery that replaces them
            // later. A descriptor this shell cannot open yet is not a reason to refuse to start.
            // The one cadence here derived from the wall clock: it waits until the minute
            // turns, so it must count a suspend the way the wall did.
            clock: PacedTimer::across_suspend(),
            stats_timer: PacedTimer::default(),
            stats: SystemStats::default(),
            backlight_worker: None,
            backlight_generation: 0,
            backlight_worker_epoch: 0,
            backlight_intent: 0,
            desired_backlight: None,
            pending_backlight_refresh: None,
            backlight_worker_retry: ServiceRetry::default(),
            backlight_next_sample_at: None,
            #[cfg(test)]
            backlight_worker_start: Box::new(BacklightSnapshotWorker::new),
            backlight: None,
            battery: None,
            theme,
            bar_config: preferences::bar_config(),
            theme_from_catalogue_file,
            #[cfg(test)]
            theme_loader: None,
            traffic: NetworkTraffic::default(),
            thermometer: crate::platform::cpu_temperature::CpuThermometer::default(),
            system_bus: None,
            logind: None,
            lock: None,
            session_config,
            idle_notifier: ptr::null_mut(),
            idle_notifier_global: None,
            idle_notification: ptr::null_mut(),
            idle_notification_listener: IdleNotificationListener {
                idled: idle_notification_idled,
                resumed: idle_notification_resumed,
            },
            session_bus: None,
            tray_worker: TrayWorker::new().ok(),
            wallpaper_worker: WallpaperWorker::new().ok(),
            tray_generation: 0,
            tray_refresh_pending: false,
            tray: Vec::new(),
            tray_watcher: None,
            tray_handles: std::collections::HashMap::new(),
            bar_value_widths: std::collections::HashMap::new(),
            bar_text_anchor: None,
            window_title: None,
            focused_client: None,
            next_tray_handle: 0,
            services: SystemServices::default(),
            services_worker: None,
            services_worker_retry: ServiceRetry::default(),
            services_snapshot_retry: ServiceRetry::default(),
            #[cfg(test)]
            services_worker_start: None,
            services_generation: 0,
            pending_radio: std::collections::VecDeque::new(),
            pending_services: None,
            services_dirty: Box::new(false),
            tray_dirty: Box::new(false),
            tray_local_items: None,
            tray_reconcile_ticks: 0,
            audio_events: None,
            audio_helpers: crate::platform::process::Helpers::default(),
            audio_worker: None,
            audio_generation: 0,
            audio_intent: 0,
            audio_write_outstanding: false,
            audio_refresh_deferred: false,
            audio_connection_epoch: 0,
            pending_audio_refresh: None,
            audio_worker_retry: ServiceRetry::default(),
            #[cfg(test)]
            audio_worker_start: None,
            audio: AudioState::default(),
            audio_retry_at: Instant::now(),
            audio_reported_health: bar::AudioHealth::Full,
            wallpapers: wallpaper::Wallpapers::default(),
            wallpaper_image: None,
            wallpaper_fade: None,
            wallpaper_reveal_last: crate::render::ImageReveal::Whole,
            wallpaper_awaiting: None,
            wallpaper_retry: wallpaper::DecodeRetry::default(),
            wallpaper_changed_at: None,
            render_cost: [Duration::ZERO; RENDER_TARGETS.len()],
            render_elapsed: Duration::ZERO,
            log: Log::default(),
            icons: IconWorker::new().ok(),
            icon_cache: IconCache::new(),
            history_dirty: false,
            // Created by the first loop turn through the same recovery that replaces it later. A
            // descriptor this service cannot open yet is not a reason to refuse to start.
            timer: None,
            expiry_timer_retry: ServiceRetry::default(),
            started: Instant::now(),
            display: ptr::null_mut(),
            egl,
            registry: ptr::null_mut(),
            compositor: ptr::null_mut(),
            compositor_version: 0,
            compositor_global: None,
            layer_shell: ptr::null_mut(),
            layer_shell_version: 0,
            layer_shell_global: None,
            focus_grab_manager: ptr::null_mut(),
            focus_grab_manager_global: None,
            focus_grab: ptr::null_mut(),
            focus_grabbed: ptr::null_mut(),
            focus_grab_listener: FocusGrabListener {
                cleared: focus_grab_cleared,
            },
            cursor_shape_manager: ptr::null_mut(),
            cursor_shape_manager_global: None,
            cursor_shape_device: ptr::null_mut(),
            outputs: Vec::new(),
            toasts: Toasts::default(),
            center: LayerSurface::default(),
            prompt: LayerSurface::default(),
            prompt_hover: None,
            prompt_cursor: WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT,
            prompt_deadline: None,
            pairing_link: None,
            prompt_blocked: false,
            pairing: PairingState::default(),
            pending_call: None,
            pairing_typed: TextInput::default(),
            bluetooth_agent: None,
            center_scroll_offset: 0.0,
            toast_body_lines: Vec::new(),
            center_body_lines: Vec::new(),
            toast_body_geometry: Vec::new(),
            center_body_geometry: Vec::new(),
            toast_name_widths: Vec::new(),
            toast_action_widths: Vec::new(),
            center_action_widths: Vec::new(),
            toast_actions: Vec::new(),
            center_actions: Vec::new(),
            toast_arrivals: MotionSet::lasting(motion::NORMAL),
            departures: Departures::default(),
            center_openings: HashMap::new(),
            toast_openings: MotionSet::lasting(motion::SHORT),
            toast_expanded: None,
            // What `create_toast` allocates before any output has said how tall it is.
            toast_surface: expanded_surface_height(DEFAULT_VISIBLE_CARDS, EXPANDED_BODY_LINES),
            theme_watch,
            theme_settle,
            wallpaper_settle: RefreshDebounce::default(),
            config_settle,
            wallpaper_chosen: preferences::wallpaper(),
            expanded: HashSet::new(),
            center_focus: None,
            toast_hover: None,
            toast_hovered: None,
            toast_expiry_pause: None,
            center_hover: None,
            seat: ptr::null_mut(),
            seat_global: None,
            pointer: ptr::null_mut(),
            pointer_focus: PointerFocus::None,
            pointer_position: (0.0, 0.0),
            pointer_serial: 0,
            pointer_axis: AxisStepAccumulator::default(),
            keyboard: ptr::null_mut(),
            keyboard_on_center: false,
            keyboard_on_prompt: false,
            xkb: None,
            target: None,
            hypr_json: None,
            presentation_disabled: false,
            presentation_draining: false,
            registry_listener: RegistryListener {
                global: registry_global,
                global_remove: registry_remove,
            },
            output_listener: OutputListener {
                geometry: output_geometry,
                mode: output_mode,
                done: output_done,
                scale: output_scale,
                name: output_name,
                description: output_description,
            },
            layer_listener: LayerListener {
                configure: layer_configure,
                closed: layer_closed,
            },
            frame_listener: CallbackListener { done: frame_done },
            seat_listener: SeatListener {
                capabilities: seat_capabilities,
                name: seat_name,
            },
            pointer_listener: PointerListener {
                enter: pointer_enter,
                leave: pointer_leave,
                motion: pointer_motion,
                button: pointer_button,
                axis: pointer_axis,
                frame: pointer_frame,
                axis_source: pointer_axis_source,
                axis_stop: pointer_axis_stop,
                axis_discrete: pointer_axis_discrete,
            },
            keyboard_listener: KeyboardListener {
                keymap: keyboard_keymap,
                enter: keyboard_enter,
                leave: keyboard_leave,
                key: keyboard_key,
                modifiers: keyboard_modifiers,
                repeat_info: keyboard_repeat_info,
            },
            #[cfg(test)]
            synthetic_proxies: false,
            #[cfg(test)]
            bar_render_probe: bar::BarRenderProbe::default(),
            #[cfg(test)]
            bar_buffer_scale_requests: Vec::new(),
            #[cfg(test)]
            wallpaper_requests: 0,
            exit_deadline: None,
        })
    }

    /// A runtime that reaches nothing outside the test process.
    ///
    /// Built the way a failed export leaves one — no notification name requested on the session
    /// bus, no history store opened — and then handed an inert owner, so the notification paths
    /// run as they do under a working service. The tray reader is let go before it is asked for
    /// anything, because its thread connects to the session bus on the first snapshot; a test
    /// that needs a real one runs in a private session and starts its own. Hyprland needs nothing
    /// here: a test build never resolves its sockets.
    #[cfg(test)]
    fn isolated() -> Self {
        let mut runtime = Self::new_with_notification_dbus(|_| {
            Err("an isolated test runtime exports nothing".into())
        })
        .expect("an isolated runtime needs only its own GLib context");
        runtime.dbus = Some(NotificationDbus::inert());
        runtime.tray_worker = None;
        runtime
    }

    fn run(&mut self, shutdown: &crate::platform::shutdown::Shutdown) -> Result<(), String> {
        self.restore_history();
        self.start_store_worker();
        self.advance_clock();
        self.advance_stats();
        self.connect_audio();
        // Through the ensuring paths rather than the connecting ones, so a bus that is not there
        // yet arms its backoff on this first miss instead of being forgotten for the session.
        let now = self.now();
        self.ensure_system_bus(now);
        self.ensure_tray(now);
        self.connect_compositor();
        let wayland = self.connect_wayland();
        self.continue_after_wayland_startup(wayland);
        // Where a turn's work went, refilled every turn and never regrown. Kept because a turn
        // that took a second is a fault, and one that only says how long it took leaves the
        // reader exactly where `/proc` counters left this shell's author: certain that something
        // blocked, with no idea what.
        let mut phases: Vec<(&'static str, Duration)> = Vec::with_capacity(TURN_PHASES);
        loop {
            // Whatever the last turn's overlays left behind. Here rather than where they are
            // launched: a press is not when the thing it opened has finished, and the loop is the
            // one place that comes back around after it has.
            crate::platform::process::reap();
            self.ensure_notification_service(self.now());
            let opened = self.clock.ensure(self.now());
            self.note_timer("bar.clock", opened);
            let opened = self.stats_timer.ensure(self.now());
            self.note_timer("bar.stats", opened);
            self.ensure_expiry_timer(self.now());
            self.rearm_expiry();
            let plan = self.glib.prepare_poll()?;
            let signal_plan = shutdown.context().prepare_poll()?;
            let mut fds = Vec::with_capacity(28);
            fds.extend(signal_plan.fds().map(|(fd, events)| PollFd {
                fd,
                events,
                revents: 0,
            }));
            let signal_count = fds.len();
            let wayland_index = if self.display.is_null() {
                None
            } else {
                let events = self.prepare_wayland()?;
                let index = fds.len();
                fds.push(PollFd {
                    fd: unsafe { wl_display_get_fd(self.display) },
                    events,
                    revents: 0,
                });
                Some(index)
            };
            let timer_index = self.timer.as_ref().map(|timer| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: timer.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let clock_index = self.clock.fd().map(|fd| {
                let index = fds.len();
                fds.push(PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let stats_index = self.stats_timer.fd().map(|fd| {
                let index = fds.len();
                fds.push(PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let backlight_worker_index = self.backlight_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            // Only the fallback child has a descriptor of its own, and it is added without an
            // index: the drain below runs every cycle either way, so nothing needs to ask
            // afterwards which slot it landed in.
            if let Some(fd) = self.audio_events.as_ref().and_then(AudioEvents::fd) {
                fds.push(PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                });
            }
            let audio_worker_index = self.audio_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let glib_start = fds.len();
            fds.extend(plan.fds().map(|(fd, events)| PollFd {
                fd,
                events,
                revents: 0,
            }));
            let ipc_start = self.notification_ipc.as_ref().map(|server| {
                let start = server.append_poll_fds(&mut fds);
                (start, server.poll_fd_count())
            });
            let hypr_index = self.hypr_events.as_ref().map(|events| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: events.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let hypr_worker_index = self.hypr_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let wallpaper_worker_index = self.wallpaper_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let tray_index = self.tray_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let store_index = self.store_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let services_worker_index = self.services_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let icon_index = self.icons.as_ref().map(|icons| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: icons.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            // Added without an index: `follow_lock` below drains it every turn either way, and
            // a lock that is not being waited on has no descriptor to add.
            if let Some(fd) = self.lock.as_ref().and_then(LockChild::ready_fd) {
                fds.push(PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                });
            }
            let theme_index = self.theme_watch.as_ref().map(|watch| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: watch.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let timeout = if signal_plan.timeout() == 0 {
                0
            } else {
                self.bounded_timeout(plan.timeout())
            };
            // SAFETY: all descriptors are live for this one poll transaction.
            let result = unsafe { poll(fds.as_mut_ptr(), fds.len(), timeout) };
            if result < 0 {
                let interrupted =
                    std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted;
                // `plan` is dropped on both exits below, which is what releases the context.
                drop(plan);
                // The read intent taken by `prepare_wayland` is still outstanding, and it has to
                // be given back on this exit as on every other: a second `prepare_read` on the
                // next turn would raise the reader count to two, and `read_events` would then
                // block forever waiting for a second reader that is this same thread.
                // SAFETY: `display` is the live connection `prepare_wayland` just prepared.
                if wayland_index.is_some() {
                    unsafe { wl_display_cancel_read(self.display) };
                }
                if interrupted {
                    continue;
                }
                return Err("unable to poll notification runtime file descriptors".into());
            }
            let signal_revents: Vec<_> = fds[..signal_count].iter().map(|fd| fd.revents).collect();
            let signal_result = shutdown
                .context()
                .complete_poll(signal_plan, &signal_revents);
            let wayland_failed =
                wayland_index.is_some_and(|index| wayland_connection_failed(fds[index].revents));
            if signal_result.is_err() || shutdown.requested() {
                if wayland_index.is_some() {
                    // SAFETY: cancel the prepared read without dispatching or rendering another frame.
                    unsafe { wl_display_cancel_read(self.display) };
                }
                drop(plan);
                signal_result?;
                if wayland_failed {
                    return Err("lost the connection to the Wayland compositor".into());
                }
                self.log.state(
                    "resident.lifecycle",
                    &format!("pid={} termination requested", std::process::id()),
                );
                return Ok(());
            }
            // Everything this loop does outside the poll is supposed to be brief; the poll
            // itself is supposed to be long, so timing the whole turn would report sleeping as
            // if it were work.
            let turn_started = Instant::now();
            phases.clear();
            self.render_cost = [Duration::ZERO; RENDER_TARGETS.len()];
            self.render_elapsed = Duration::ZERO;
            // Wayland dispatch is where this client's callbacks run, so it carries the input
            // this turn received and the frame it drew — a swap included.
            self.finish_wayland(wayland_index.map(|index| fds[index].revents))?;
            let mut mark = turn_started;
            let mut rendered = Duration::ZERO;
            self.note_phase(
                "wayland",
                &mut phases,
                &mut mark,
                &mut rendered,
                Instant::now(),
            );
            let glib_revents: Vec<_> = fds[glib_start..glib_start + plan.count()]
                .iter()
                .map(|fd| fd.revents)
                .collect();
            self.glib.complete_poll(plan, &glib_revents)?;
            self.ensure_notification_ipc(self.now());
            self.ensure_system_bus(self.now());
            self.ensure_tray(self.now());
            let ipc_revents: Option<Vec<_>> = ipc_start.map(|(start, count)| {
                fds[start..start + count]
                    .iter()
                    .map(|fd| fd.revents)
                    .collect()
            });
            if let (Some(revents), Some(server)) = (ipc_revents, self.notification_ipc.as_mut())
                && let Some(NotificationIpcAction::OpenCenter) =
                    server.process_poll(&revents, Instant::now())
            {
                self.toggle_center(None, None);
            }
            self.drain_logind();
            self.follow_lock();
            self.note_phase(
                "dbus",
                &mut phases,
                &mut mark,
                &mut rendered,
                Instant::now(),
            );
            let now = self.now();
            if let Some(timer_index) = timer_index {
                let revents = fds[timer_index].revents;
                if revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                    self.lose_expiry_timer("the descriptor stopped being pollable");
                } else if revents & POLLIN != 0 {
                    // The read is what clears a level-triggered descriptor. One that cannot be
                    // cleared stays readable and would spin this loop, so it is given up here
                    // rather than polled again next turn.
                    let consumed = self.timer.as_ref().map(TimerFd::consume);
                    if let Some(Err(error)) = consumed {
                        self.lose_expiry_timer(&error);
                    }
                }
            }
            // Driven by whichever brought the loop back: the timer above, or the poll deadline
            // standing in for it while it is being recovered. Unconditional because it costs a
            // comparison per record on the turns nothing is due, and because a deadline that
            // passed while this turn was busy elsewhere should not wait for the next tick.
            self.expire_due();
            let mut clock_fired = false;
            if let Some(index) = clock_index {
                let revents = fds[index].revents;
                if revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                    let lost = self
                        .clock
                        .lose(now, "the descriptor stopped being pollable".into());
                    self.note_timer("bar.clock", Some(lost));
                } else if revents & POLLIN != 0 {
                    let outcome = self.clock.consume(now);
                    self.note_timer("bar.clock", outcome);
                    clock_fired = true;
                }
            }
            let mut stats_fired = false;
            if let Some(index) = stats_index {
                let revents = fds[index].revents;
                if revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                    let lost = self
                        .stats_timer
                        .lose(now, "the descriptor stopped being pollable".into());
                    self.note_timer("bar.stats", Some(lost));
                } else if revents & POLLIN != 0 {
                    let outcome = self.stats_timer.consume(now);
                    self.note_timer("bar.stats", outcome);
                    stats_fired = true;
                }
            }
            // Driven by whichever brought the loop back: the descriptor that fired, or the poll
            // deadline standing in for one while it is being recovered.
            //
            // Both, and not only the deadline. A descriptor that fired is the signal itself, and
            // these are one-shot: the work is what rearms them, so skipping it once because two
            // monotonic readings disagreed by a microsecond would not delay the next wakeup — it
            // would end them, with nothing left to ask the poll for either.
            if clock_fired || self.clock.is_due(now) {
                self.advance_clock();
            }
            if stats_fired || self.stats_timer.is_due(now) {
                self.advance_stats();
            }
            self.note_phase(
                "timers",
                &mut phases,
                &mut mark,
                &mut rendered,
                Instant::now(),
            );
            if backlight_worker_index.is_some_and(|index| fds[index].revents & POLLIN != 0) {
                self.drain_backlight_snapshots();
            }
            // Asked every cycle rather than only when a descriptor says so. A watched session
            // listens on this loop's own GLib context, which the completed poll above has just
            // turned, so by here whatever arrived has already been delivered and the only
            // question left is whether any of it mattered. The fallback child has a descriptor,
            // and reading it when it has nothing costs one syscall that returns immediately.
            self.drain_audio_events();
            if audio_worker_index.is_some_and(|index| fds[index].revents & POLLIN != 0) {
                self.drain_audio_snapshots();
            }
            if hypr_index.is_some_and(|index| fds[index].revents != 0) {
                self.drain_compositor_events();
            }
            if hypr_worker_index.is_some_and(|index| fds[index].revents & POLLIN != 0) {
                self.drain_hypr_snapshots();
            }
            if wallpaper_worker_index.is_some_and(|index| fds[index].revents & POLLIN != 0) {
                self.drain_wallpaper_worker(self.now());
            }
            if tray_index.is_some_and(|index| fds[index].revents & POLLIN != 0) {
                self.drain_tray();
            }
            if store_index.is_some_and(|index| fds[index].revents & POLLIN != 0) {
                let result = self.store_worker.as_mut().and_then(|worker| worker.drain());
                if let Some(result) = result {
                    self.apply_save_result(result);
                }
            }
            if services_worker_index.is_some_and(|index| fds[index].revents & POLLIN != 0) {
                self.drain_system_services();
            }
            if icon_index.is_some_and(|index| fds[index].revents & POLLIN != 0) {
                self.drain_icons();
            }

            if theme_index.is_some_and(|index| fds[index].revents != 0) {
                self.hint_theme_reload();
            }
            self.note_phase(
                "workers",
                &mut phases,
                &mut mark,
                &mut rendered,
                Instant::now(),
            );
            self.settle_theme();
            self.settle_wallpaper();
            self.settle_config();
            self.drain_pairing();
            // Before anything reads the column: a toast that stopped being visible this turn has
            // to already be a leaving one by the time it is drawn, or it blinks out for the frame
            // between the two.
            self.settle_toast_departures();
            self.advance_bar_motion();
            self.retry_compositor();
            self.retry_audio();
            self.retry_backlight_worker(self.now());
            self.retry_hypr_worker(self.now());
            self.retry_hypr_snapshot(self.now());
            self.refresh_system_services();
            self.retry_services_snapshot(self.now());
            self.refresh_tray();
            self.reduce_mailbox();
            self.resolve_presentation();
            self.sweep_measurements();
            self.persist_history();
            self.note_phase(
                "upkeep",
                &mut phases,
                &mut mark,
                &mut rendered,
                Instant::now(),
            );
            // A turn that took a second did not take a second doing this shell's work. It was
            // blocked in something that had no business blocking, which is a class of fault
            // rather than one fault: the swap that caused it once is timed where it lives, and
            // this catches whichever call does it next — and now says which one.
            self.push_render_phases(&mut phases);
            log::slow(
                "loop.turn",
                turn_started.elapsed(),
                &turn_breakdown(&phases),
            );
        }
    }

    /// Hands the opened store to the thread that writes it.
    ///
    /// Shared by startup and recovery so the two cannot disagree about what a running service
    /// owns. A worker that will not start leaves history in memory only, which is a smaller loss
    /// than refusing to deliver notifications at all.
    fn start_store_worker(&mut self) {
        if !self.reap_retired_store_worker() {
            self.store = None;
            self.log.state(
                "notifications.storage",
                "previous writer is still stopping; recovered service keeps history in memory",
            );
            return;
        }
        if let Some(store) = self.store.take() {
            match NotificationStoreWorker::new(store) {
                Ok(worker) => self.store_worker = Some(worker),
                Err(error) => self.log.error(
                    "notifications.storage",
                    &format!("history persistence is unavailable and disabled: {error}"),
                ),
            }
        }
    }

    fn reap_retired_store_worker(&mut self) -> bool {
        if self
            .retired_store_worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return false;
        }
        // Joining an already finished thread cannot wait for a filesystem/native call.
        self.retired_store_worker = None;
        true
    }

    /// Loads stored history at startup and again after the service is rebuilt. A corrupt or
    /// unreadable store degrades to an empty center rather than stopping the service.
    fn restore_history(&mut self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.load() {
            Ok(snapshot) => {
                self.state.restore(snapshot.records, snapshot.dnd_enabled);
                // A capture the user deleted between sessions is not a button worth restoring.
                self.state.prune_missing_files();
            }
            Err(error) => self.log.state(
                "notifications.storage",
                &format!("stored history was discarded: {error}"),
            ),
        }
    }

    /// Takes what a finished save has to say.
    ///
    /// A save that worked needs nothing done: the history stopped being owed when the worker
    /// accepted it, not when it finished. Only a failure is news — it marks the history again so
    /// the next turn offers it once more, and the store has already refused to take anything
    /// further, so that one offer is the last.
    fn apply_save_result(&mut self, result: crate::platform::notification_store::SaveResult) {
        if let Some(error) = result.error.as_ref() {
            // Owed again, after a wait. A full disk or a transient write error used to be the
            // end of persistence for the session; now the history is offered once the backoff
            // has run, and the log says what it will do rather than what it has given up on.
            self.log.error(
                "notifications.storage",
                &format!("history could not be saved and will be offered again: {error}"),
            );
            self.history_dirty = true;
            self.store_retry.failed(self.now());
            return;
        }
        // Saved. A store that recovered begins any later backoff from the start again.
        self.store_retry.healthy();
        if result.retained < result.requested {
            self.log.state(
                "notifications.retention",
                &format!(
                    "notification history kept {} of {} records within its retention budget",
                    result.retained, result.requested
                ),
            );
        }
    }

    /// Hands the current history to the store, at most once per change.
    ///
    /// What is submitted is a copy of the state as it stands right now, so the moment the worker
    /// accepts it there is nothing left owing: anything that happens afterwards marks the history
    /// again. Waiting for the completion to say so instead is what made this loop feed itself —
    /// that completion is a wakeup of this very loop, and it arrives after a turn that has already
    /// submitted again, so the acknowledgement never matched and the flag never cleared. The store
    /// then ran flat out on a history nobody had changed.
    /// Drops measurements for text nothing is showing any more.
    ///
    /// Here rather than inside the measuring passes, because the two passes see different halves
    /// of the truth: the center asks about history and the column asks about active records, and
    /// a transient notification is only ever in the second. A sweep run from either one alone
    /// would throw away everything the other had just measured, which is a cache that empties
    /// itself every frame.
    ///
    /// Gated on a ceiling rather than on what is live, so an ordinary turn does not build the
    /// sets below at all.
    fn sweep_measurements(&mut self) {
        if !self.measured.is_over_budget() {
            return;
        }
        let bodies: HashSet<&str> = card_bodies(&self.state)
            .into_iter()
            .chain(toast_bodies(&self.state))
            .collect();
        let names: HashSet<&str> = card_names(&self.state)
            .into_iter()
            .chain(toast_names(&self.state))
            .collect();
        self.measured.keep_only(&bodies, &names);
    }

    fn persist_history(&mut self) {
        if !self.history_dirty {
            return;
        }
        // After a failed save the history is still owed, but not this instant: the backoff
        // decides when the store is worth asking again, and the poll is bounded by it so the
        // turn arrives.
        if !self.store_retry.ready(self.now()) {
            return;
        }
        // Before the copy, which carries every retained record's pixels. A history with nowhere to
        // go must not be cloned once a turn for the rest of the session.
        let Some(worker) = self.store_worker.as_mut() else {
            self.history_dirty = false;
            return;
        };
        let snapshot = Snapshot {
            dnd_enabled: self.state.dnd_enabled(),
            records: self.state.history().to_vec(),
        };
        let generation = self.history_generation.wrapping_add(1);
        match worker.submit(generation, snapshot) {
            crate::platform::notification_store::SaveAdmission::Accepted => {
                self.history_generation = generation;
                self.history_dirty = false;
            }
            // The slot was held for the instant it took to swap a request in. Nothing was handed
            // over, so the history is still owed and the next turn offers it again.
            crate::platform::notification_store::SaveAdmission::Busy => {}
            // A store that has given up takes nothing further. Staying marked would rebuild the
            // snapshot on every turn to be refused every time.
            crate::platform::notification_store::SaveAdmission::Disabled => {
                self.history_dirty = false;
            }
        }
    }

    /// Caps the poll so a pending reconnection actually gets a turn. With no deadline the loop
    /// would sleep until unrelated traffic woke it.
    /// How long the cycle may sleep before a lock screen that has not reported itself up is owed
    /// a look.
    ///
    /// Nothing else wakes the loop for this: the child speaks through a descriptor that is
    /// polled, but the *deadline* behind it is this runtime's own, and a lock that never says
    /// anything would otherwise hold the machine awake until some unrelated event came along.
    fn lock_wakeup(&self, timeout: i32) -> i32 {
        let Some(left) = self
            .lock
            .as_ref()
            .and_then(|child| child.wait_remaining(self.now()))
        else {
            return timeout;
        };
        let due = i32::try_from(left.as_millis()).unwrap_or(i32::MAX);
        if timeout < 0 { due } else { timeout.min(due) }
    }

    fn bounded_timeout(&self, timeout: i32) -> i32 {
        // Anything part-way through moving is a frame owed. Without this the movement finishes
        // on whatever unrelated event happens next, which is a jump with a delay in front of it
        // rather than an animation.
        let timeout = self
            .bars
            .motion_remaining(self.now())
            .into_iter()
            .chain(self.bars.frame_recovery_remaining(self.now()))
            .chain(crate::runtime::layer_surface::frame_recovery_deadline(
                self.center.pacing.is_dirty(),
                self.center.frame_submitted_at,
                self.now(),
            ))
            .chain(self.toast_arrival_remaining())
            .chain(self.toast_departure_remaining())
            // A running countdown is a movement too: its bar owes a frame for the same reason
            // a sliding card does, and stops owing them the moment it pauses or runs out.
            .chain(self.toast_countdown_remaining())
            .chain(self.toast_opening_remaining())
            .chain(self.center_opening_remaining())
            .min()
            .map_or(timeout, |left| {
                // One frame, not the rest of the movement. What is left says when the movement
                // ENDS, and sleeping that long owes the whole thing exactly two frames — the one
                // that started it and the one that finishes it. Everything between them would
                // depend on unrelated traffic happening to wake the loop, which is smooth right
                // up until it is not: an occluded surface gets no frame callbacks at all, and a
                // pill would then sit still for a tenth of a second and jump.
                let left = left.min(motion::FRAME);
                let deadline = i32::try_from(left.as_millis().max(1)).unwrap_or(i32::MAX);
                if timeout < 0 {
                    deadline
                } else {
                    timeout.min(deadline)
                }
            });
        // A question that nobody is going to answer has to give up on its own, so the cycle
        // cannot sleep past the moment it does.
        let timeout = self
            .prompt_deadline
            .map(|deadline| deadline.saturating_sub(self.now()))
            .map_or(timeout, |left| {
                let deadline = i32::try_from(left.as_millis()).unwrap_or(i32::MAX);
                if timeout < 0 {
                    deadline
                } else {
                    timeout.min(deadline)
                }
            });
        let timeout = self.link_wakeup(timeout);
        let timeout = self.lock_wakeup(timeout);
        let timeout = self
            .theme_settle
            .timeout(self.now())
            .into_iter()
            // Its own deadline rather than the theme's. Both are hinted by the same watch today,
            // so leaving this out slept exactly as long by accident — and would have stopped
            // doing so the moment either interval changed.
            .chain(self.wallpaper_settle.timeout(self.now()))
            .chain(self.config_settle.timeout(self.now()))
            // A crossfade is a movement: without this it finishes on whatever unrelated event
            // happens next, which is a jump with a wait in front of it rather than a fade.
            .chain(
                self.wallpaper_fade
                    .as_ref()
                    .and_then(|fade| fade.remaining(Instant::now())),
            )
            // A picture that failed to decode is asked for again when its backoff runs out, and
            // nothing else is going to wake the loop to do it.
            .chain(self.wallpaper_retry.remaining(self.now()))
            .chain(self.audio_worker_retry.remaining(self.now()))
            .chain(self.backlight_worker_retry.remaining(self.now()))
            .chain(self.hypr_worker_retry.remaining(self.now()))
            .chain(self.hypr_snapshot_retry.remaining(self.now()))
            .chain(self.notification_ipc_retry.remaining(self.now()))
            .chain(self.notification_service_retry.remaining(self.now()))
            .chain(self.store_retry.remaining(self.now()))
            .chain(self.system_bus_retry.remaining(self.now()))
            .chain(self.services_worker_retry.remaining(self.now()))
            .chain(self.services_snapshot_retry.remaining(self.now()))
            .chain(self.tray_bus_retry.remaining(self.now()))
            .chain(
                self.bar_retries
                    .values()
                    .filter_map(|retry| retry.remaining(self.now()))
                    .min(),
            )
            .chain(self.expiry_timer_retry.remaining(self.now()))
            .chain(self.timerless_expiry_remaining())
            .chain(self.clock.remaining(self.now()))
            .chain(self.stats_timer.remaining(self.now()))
            .min()
            .map_or(timeout, |left| {
                let deadline = i32::try_from(left.as_millis()).unwrap_or(i32::MAX);
                if timeout < 0 {
                    deadline
                } else {
                    timeout.min(deadline)
                }
            });
        // Bounded whenever there is no stream, whether or not a socket has ever resolved: the
        // retry that resolves one for the first time needs its turn to arrive as much as the
        // retry that reconnects does.
        if self.hypr_events.is_some() {
            return timeout;
        }
        let remaining = self
            .hypr_retry_at
            .saturating_duration_since(Instant::now())
            .as_millis();
        let deadline = i32::try_from(remaining).unwrap_or(i32::MAX);
        if timeout < 0 {
            deadline
        } else {
            timeout.min(deadline)
        }
    }

    /// How far each visible toast has arrived, index-parallel to the records.
    ///
    /// Recorded on the first frame a toast is seen rather than when it was accepted: a toast
    /// held behind a full column is not arriving while it waits, and one that slid in during
    /// the seconds it spent queued would have finished before anyone could see it.
    fn toast_arrival_progress(&mut self) -> Vec<f32> {
        let now = self.now();
        let visible = self.state.visible_toasts().to_vec();
        // Anything that has left takes its arrival with it, so a token reused later starts over.
        self.toast_arrivals.admit(&visible, now);
        self.toast_arrivals.progress(&visible, now)
    }

    /// Current arrival geometry for input resolution, without starting an unseen movement.
    ///
    /// Rendering owns the first-seen instant. Before any frame has established one, no toast
    /// buffer exists to hit, and retaining settled geometry preserves the prior synthetic and
    /// pre-render behavior without moving that clock to a pointer event.
    fn resolved_toast_arrivals(&self, now: Duration) -> Vec<f32> {
        self.toast_arrivals
            .progress(self.state.visible_toasts(), now)
    }

    /// Notices which toasts have left, and keeps them on screen long enough to leave.
    ///
    /// Run before anything reads the column, so a toast that stopped being visible this turn is
    /// already a departing one by the time it is drawn — otherwise it vanishes for the frame
    /// between leaving and being noticed, which is the flicker this exists to prevent.
    fn settle_toast_departures(&mut self) {
        let now = self.now();
        let visible = self.state.visible_toasts().to_vec();
        let ages = toast_ages(&self.state, wall_clock_seconds());
        let records: Vec<_> = self.state.records().to_vec();
        self.departures.settle(
            &ColumnFrame {
                visible: &visible,
                records: &records,
                ages: &ages,
                app_name_widths: &self.toast_name_widths,
                body_lines: &self.toast_body_lines,
            },
            now,
        );
    }

    /// How long until every leaving toast is gone, or nothing when they all are.
    fn toast_departure_remaining(&self) -> Option<Duration> {
        self.departures.remaining(self.now())
    }

    /// How far each card in the center has opened, index-parallel to the history.
    fn center_openings(&mut self) -> Vec<f32> {
        let now = self.now();
        // A card that has finished is dropped, and so is one history has evicted: what is left
        // is only what is still moving.
        self.center_openings.retain(|_, started| {
            Motion::starting(*started, motion::SHORT)
                .remaining(now)
                .is_some()
        });
        self.state
            .history()
            .iter()
            .map(|entry| {
                self.center_openings.get(&entry.id).map_or(1.0, |started| {
                    Motion::starting(*started, motion::SHORT).at(now)
                })
            })
            .collect()
    }

    /// How long until every card has finished opening, or nothing when they all have.
    fn center_opening_remaining(&self) -> Option<Duration> {
        self.center_openings
            .values()
            .filter_map(|started| Motion::starting(*started, motion::SHORT).remaining(self.now()))
            .max()
    }

    /// How far each visible toast has opened, index-parallel to the records.
    ///
    /// The toast half of what [`Self::center_openings`] does for the panel: a card that has
    /// finished moving is dropped, and so is one that has left the column, so what is left is
    /// only what is still moving on screen.
    fn toast_opening_progress(&mut self) -> Vec<f32> {
        let now = self.now();
        let visible = self.state.visible_toasts().to_vec();
        self.toast_openings.settle(&visible, now);
        self.toast_openings.progress(&visible, now)
    }

    /// Current opening geometry for input resolution, without pruning a movement a paint owns.
    fn resolved_toast_openings(&self, now: Duration) -> Vec<f32> {
        self.toast_openings
            .progress(self.state.visible_toasts(), now)
    }

    /// How long until the opening or closing toast has finished, or nothing when none is moving.
    fn toast_opening_remaining(&self) -> Option<Duration> {
        self.toast_openings.remaining(self.now())
    }

    /// How long until every toast has finished arriving, or nothing when they all have.
    fn toast_arrival_remaining(&self) -> Option<Duration> {
        self.toast_arrivals.remaining(self.now())
    }

    /// Whether the toast column still owes frames.
    ///
    /// Every movement a toast can be part-way through, listed once. A movement takes both halves
    /// or neither: [`Self::bounded_timeout`] wakes the loop on time, and this is what marks the
    /// column so the wake draws something. Chaining one into the timeout without listing it here
    /// leaves it advancing only when unrelated traffic happens to mark the column instead.
    fn toast_column_owes_a_frame(&self) -> bool {
        self.toast_arrival_remaining().is_some()
            || self.toast_departure_remaining().is_some()
            // A running countdown bar is a movement too: it stops asking for frames the moment
            // every visible toast is paused or persistent.
            || self.toast_countdown_remaining().is_some()
            || self.toast_opening_remaining().is_some()
    }

    /// How long until the soonest visible toast expires, or nothing when no countdown runs.
    ///
    /// This is what keeps the countdown bar moving on a settled column, which otherwise only
    /// repaints when something changes. Nothing while every visible toast is paused or
    /// persistent: a frozen bar draws once, so a hovered column owes no idle repaints at all.
    /// A deadline already reached owes its close to the expiry timer, not to a repaint loop
    /// spinning until the timer fires.
    fn toast_countdown_remaining(&self) -> Option<Duration> {
        let now = self.now();
        self.state
            .visible_toasts()
            .iter()
            .filter_map(|token| {
                self.state
                    .records()
                    .iter()
                    .find(|record| record.lifecycle == *token)
            })
            .filter_map(|record| record.deadline)
            .map(|deadline| deadline.saturating_sub(now))
            .filter(|remaining| !remaining.is_zero())
            .min()
    }

    /// How many lines each visible toast's body wraps onto, capped at what an opened card has
    /// room to grow into on these screens.
    ///
    /// Capped here rather than in the card, because how far a card may open is a property of the
    /// screen the column is on rather than of the message: a line past the budget is a line the
    /// surface has no room for, and a control that opened onto it would draw the column past the
    /// bottom of the output. A body capped back to two lines earns no control at all, which is
    /// the right answer for a screen with nothing to spare.
    ///
    /// Every path that resolves toast geometry measures through this one, so what a press is
    /// tested against is what the last paint drew.
    fn measured_toast_lines(&mut self) -> Vec<u16> {
        let budget = self.toast_expanded_budget();
        let bodies = toast_bodies(&self.state);
        self.measured
            .body_lines(self.toasts.measuring_renderer(), &bodies)
            .into_iter()
            .map(|lines| lines.min(budget))
            .collect()
    }

    /// Notes that something under the preference directory moved.
    ///
    /// Nothing is read here. A write arrives as a create and a rename, and a directory that was
    /// replaced wholesale arrives as more still — collapsing them into one deadline is what
    /// keeps a theme change from costing one full repaint per inotify event.
    fn hint_theme_reload(&mut self) {
        let now = self.now();
        let Some(watch) = self.theme_watch.as_mut() else {
            return;
        };
        if watch.drain().rescan {
            self.theme_settle.hint(now, THEME_SETTLE);
            self.wallpaper_settle.hint(now, THEME_SETTLE);
            self.config_settle.hint(now, THEME_SETTLE);
        }
    }

    /// Re-reads `bar.toml` and `rhyven.toml` once preference-directory hints have settled.
    fn settle_config(&mut self) {
        let now = self.now();
        self.settle_config_with(
            now,
            preferences::read_bar_config,
            preferences::read_session_config,
        );
    }

    fn settle_config_with(
        &mut self,
        now: Duration,
        read_bar: impl FnOnce() -> preferences::BarConfigRead,
        read_session: impl FnOnce() -> preferences::SessionConfigRead,
    ) -> bool {
        if !self.config_settle.take_due(now) {
            return false;
        }
        let bar_changed = match read_bar() {
            preferences::BarConfigRead::Loaded(next) => self.adopt_bar_config(next),
            preferences::BarConfigRead::Missing => {
                self.adopt_bar_config(crate::features::bar::config::BarConfig::standard())
            }
            preferences::BarConfigRead::Invalid => false,
        };
        let session_changed = match read_session() {
            preferences::SessionConfigRead::Loaded(next) => self.adopt_session_config(next),
            preferences::SessionConfigRead::Missing => {
                self.adopt_session_config(SessionConfig::standard())
            }
            preferences::SessionConfigRead::Invalid => false,
        };
        bar_changed || session_changed
    }

    /// Applies updated lock policy and appearance preferences without restarting the resident.
    fn adopt_session_config(&mut self, next: SessionConfig) -> bool {
        if next == self.session_config {
            return false;
        }
        let previous = std::mem::replace(&mut self.session_config, next);
        if previous.idle_timeout_ms() != self.session_config.idle_timeout_ms() {
            self.release_idle_notification();
            self.sync_idle_notification();
        }
        if previous.lock_before_suspend() != self.session_config.lock_before_suspend() {
            if self.session_config.lock_before_suspend() {
                self.hold_sleep();
            } else {
                self.release_sleep();
            }
        }
        let font_changed = previous.font_family() != self.session_config.font_family();
        let language_changed = previous.language() != self.session_config.language();
        if font_changed {
            self.egl
                .set_ui_font_family(self.session_config.font_family().map(str::to_owned));
            self.bar_value_widths.clear();
            self.bar_text_anchor = None;
            self.measured.clear();
            self.bars.mark_all_dirty();
        }
        if font_changed || language_changed {
            self.toasts.mark_all_dirty();
            self.center.pacing.mark_dirty();
            self.prompt.pacing.mark_dirty();
            self.try_render();
        }
        self.log
            .state("rhyven.toml", "session adopted updated configuration");
        true
    }

    /// Re-reads the chosen wallpaper once the hints have stopped, and repaints only if it
    /// moved.
    ///
    /// Read here rather than every turn: this is a file, and a file read on the loop is the
    /// thing this shell spent a day proving it must not do.
    fn settle_wallpaper(&mut self) {
        let now = self.now();
        if !self.wallpaper_settle.take_due(now) {
            return;
        }
        self.adopt_wallpaper(preferences::wallpaper());
    }

    /// Takes the choice a re-read produced, and repaints only if it moved.
    ///
    /// A different picture is a different request, so whatever the last one's failures built up
    /// goes with it: the first attempt at a new choice never waits out another one's backoff.
    fn adopt_wallpaper(&mut self, chosen: Option<std::path::PathBuf>) {
        if chosen == self.wallpaper_chosen {
            return;
        }
        self.wallpaper_chosen = chosen;
        self.wallpaper_changed_at = Some(Instant::now());
        self.wallpaper_retry.forget();
        self.wallpapers.mark_all_dirty();
    }

    /// Re-reads the stored theme once the hints have stopped.
    fn settle_theme(&mut self) {
        let now = self.now();
        #[cfg(test)]
        if let Some(mut loader) = self.theme_loader.take() {
            self.settle_theme_with(now, loader.as_mut());
            self.theme_loader = Some(loader);
            return;
        }
        self.settle_theme_with(now, preferences::read_theme);
    }

    fn settle_theme_with(&mut self, now: Duration, reload: impl FnOnce() -> ThemeReload) -> bool {
        if !self.theme_settle.take_due(now) {
            return false;
        }
        // The directory may have been replaced rather than written into, in which case the
        // watch is on an inode nothing will ever touch again.
        if let Some(watch) = self.theme_watch.as_mut() {
            watch.recover();
        }
        let (catalogue, key) = reload();
        let catalogue = match catalogue {
            preferences::CatalogueRead::Loaded(catalogue) => {
                self.theme_from_catalogue_file = true;
                catalogue
            }
            preferences::CatalogueRead::Missing if !self.theme_from_catalogue_file => {
                crate::theme::Catalogue::built_in()
            }
            preferences::CatalogueRead::Missing | preferences::CatalogueRead::Invalid => {
                return false;
            }
        };
        // Looked up rather than resolved: a name that is no longer in the catalogue is not a
        // change to make. Falling back here would recolour a running shell because someone
        // edited a file that never mentioned the theme it is wearing.
        let candidate = key.and_then(|key| catalogue.find(&key).cloned());
        self.adopt_theme(candidate.as_ref())
    }

    /// Adopts what a re-read produced, and reports whether anything had to be redrawn.
    ///
    /// The file is a signal, not the truth. `None` is what an unreadable, half-written, or
    /// unrecognised preference comes back as, and it is not a change: the panels keep the last
    /// theme that did parse rather than snapping to a default nobody chose. A theme that comes
    /// back the same as the one already showing costs no repaint either, which is what makes a
    /// wallpaper written into the same directory free.
    fn adopt_theme(&mut self, stored: Option<&CatalogueTheme>) -> bool {
        let Some(entry) = stored else {
            return false;
        };
        let theme = entry.theme();
        if theme == self.theme {
            return false;
        }
        self.theme = theme;
        // Every surface draws its colours from the palette on the frame it draws them, and no
        // cache is keyed by one, so a repaint is the whole of adopting a theme.
        self.bars.mark_all_dirty();
        self.toasts.mark_all_dirty();
        self.center.pacing.mark_dirty();
        self.try_render();
        self.log
            .state("theme", &format!("panels adopted {}", entry.label()));
        true
    }

    /// Connects to the system bus, subscribes to each daemon's change signals, and takes a first
    /// reading so the modules are correct before anything changes.
    ///
    /// The connection is created under the resident runtime's own main context, which is what
    /// puts every signal it later delivers onto the poll cycle already running here. Without a
    /// system bus the three readings stay absent and nothing else is affected.
    /// Keeps a system bus connected, no more often than backoff allows.
    ///
    /// Everything on the system bus — logind, the pairing agent, the service watchers — is
    /// attached in [`Self::connect_system_bus`], and used to be attached exactly once. A shell
    /// that won the race against D-Bus at login had none of it for the rest of the session, and
    /// a bus that closed later ended the process outright. Now a missing bus is tried again on
    /// a backoff, and a closed one is torn down with everything on it and connected afresh.
    fn ensure_system_bus(&mut self, now: Duration) {
        if self.system_bus.as_ref().is_some_and(SystemBus::is_closed) {
            self.log.error(
                "system.bus",
                "the system bus closed; reconnecting to it and to everything on it",
            );
            self.drop_system_bus();
            self.system_bus_retry.failed(now);
        }
        if self.system_bus.is_some() || !self.system_bus_retry.ready(now) {
            self.ensure_services_worker(now, self.system_bus.is_some());
            return;
        }
        // Before the attempt, so a failure arms a fresh deadline rather than finding the expired
        // one already set and leaving this to be retried every turn.
        self.system_bus_retry.cancel();
        self.connect_system_bus();
        if self.system_bus.is_some() {
            self.system_bus_retry.healthy();
        } else {
            self.system_bus_retry.failed(now);
            self.log.error(
                "system.bus",
                "the system bus is unavailable; logind, pairing and the service readings wait \
                 on it and will be tried again",
            );
        }
    }

    /// Lets go of the system bus and everything attached to it, in the order that is safe.
    ///
    /// The agent and logind first, while the connection they registered on still exists to be
    /// told; the bus last, which takes the remaining subscriptions with it. Nothing GDBus
    /// dispatches can run between these statements — dispatch only happens inside the poll —
    /// so no callback can fire against a flag that has already gone.
    fn drop_system_bus(&mut self) {
        // Keep the worker: replacing it would join a pending read on the live loop.
        // Its next demand reconnects off-thread; replies from this connection are obsolete.
        self.services_generation = self.services_generation.wrapping_add(1);
        self.pending_services = None;
        *self.services_dirty = false;
        self.pending_radio.clear();
        if let Some(worker) = self.services_worker.as_ref() {
            worker.invalidate();
        }
        self.services_worker_retry.healthy();
        self.services_snapshot_retry.healthy();
        self.bluetooth_agent = None;
        self.logind = None;
        self.system_bus = None;
    }

    fn connect_system_bus(&mut self) {
        let flag: *mut c_void = std::ptr::from_mut::<bool>(&mut self.services_dirty).cast();
        let mut bus = match self.glib.with_thread_default(SystemBus::connect) {
            Some(bus) => bus,
            None => return,
        };
        // Subscribed under this loop's own context, exactly as the agent below is: a GDBus
        // subscription delivers to the thread-default context of the subscribing call, and
        // outside the push that is the global default context nothing here ever iterates —
        // the signals would arrive and the flag would never be set.
        self.glib.with_thread_default(|| {
            for service in system_services::WATCHED_SERVICES {
                bus.watch_properties(service, flag);
            }
        });
        // Exported under this loop's own context, so everything BlueZ later calls on the agent
        // lands in the poll cycle that can draw the question rather than in a default context
        // nothing here iterates.
        let registered = self
            .glib
            .with_thread_default(|| BluetoothAgent::register(&bus));
        match registered {
            None => self.log.state(
                "bluetooth.agent",
                "no pairing agent was registered; no pairing can be answered here",
            ),
            // Registered but not the default: BlueZ has somebody else to ask when a device starts
            // a pairing on its own. Worth saying out loud, because the shape of that failure is a
            // question appearing on the other device and nothing appearing on this one.
            Some((_, false)) => self.log.state(
                "bluetooth.agent",
                "registered, but another agent holds the default; pairing started from the other \
                 device will be answered there and not here",
            ),
            Some((_, true)) => {}
        }
        self.bluetooth_agent = registered.map(|(agent, _)| agent);
        // Subscribed under this loop's own context for the same reason as everything above it:
        // a subscription made outside the push delivers into a context nothing here iterates.
        self.logind = self.glib.with_thread_default(|| Logind::attach(&mut bus));
        match self.logind.as_ref() {
            Some(logind) => {
                self.log
                    .state("session.logind", &format!("watching {}", logind.session()));
            }
            // Said out loud because of what it costs: the power menu's lock button runs
            // `loginctl lock-session`, which asks logind, which tells nobody if this failed.
            // Without this line the button looks broken for a reason nothing reports.
            None => self.log.state(
                "session.logind",
                "no seat manager; the screen can be locked only by running `rhyven lock`",
            ),
        }
        self.system_bus = Some(bus);
        self.services_connected(self.now());
        self.hold_sleep();
    }

    /// Asks logind to delay sleep until this shell has a lock screen up.
    ///
    /// Taken at startup and again after every resume, because an inhibitor is consumed by the
    /// suspend it delayed. A refusal is logged once and left alone: the machine still sleeps, and
    /// what is lost is the guarantee about *when* relative to the screen being covered.
    fn hold_sleep(&mut self) {
        // Turned off means the hold is never taken, which is what the setting says: the machine
        // sleeps when it is told to, and whether the screen is covered by then is nobody's
        // guarantee. Asked-for locks and idle locks are unaffected.
        if !self.session_config.lock_before_suspend() {
            return;
        }
        // Three fields, borrowed side by side rather than through a method call each: the bus is
        // read, the seat manager is written, and the log is written, and no two of them are the
        // same field.
        let (Some(bus), Some(logind)) = (self.system_bus.as_ref(), self.logind.as_mut()) else {
            return;
        };
        if !logind.take_sleep_inhibitor(bus) {
            self.log.state(
                "session.logind",
                "sleep will not wait for the lock screen; the inhibitor was refused",
            );
        }
    }

    /// Takes whatever the seat manager said, and acts on it.
    ///
    /// Four things can have happened and they are not symmetric. A lock request starts a lock. A
    /// suspend starts one *and* begins waiting for it. A resume takes the hold back. An unlock
    /// request is deliberately ignored — see below.
    fn drain_logind(&mut self) {
        let (Some(logind), Some(bus)) = (self.logind.as_mut(), self.system_bus.as_ref()) else {
            return;
        };
        let events = logind.drain(bus);
        // Not honoured, and not an oversight. `Unlock` is a request from elsewhere in the session
        // to open the screen, and a lock screen that opens because something asked it to is not
        // one. The only thing that opens this shell's lock screen is the password.
        let _ = events.unlock_asked;
        if events.preparing_for_sleep {
            self.start_lock(LockReason::BeforeSleep);
        } else if events.lock_asked {
            self.start_lock(LockReason::Asked);
        }
        if events.resumed {
            // The inhibitor that delayed the suspend is spent — logind releases every delay lock
            // once it has waited on them — so another is taken for the next one.
            self.release_sleep();
            self.hold_sleep();
        }
    }

    /// Starts a lock screen, unless one is already up.
    fn start_lock(&mut self, reason: LockReason) {
        // Settle the previous lock before deciding about this one. A child that has exited is
        // reaped only by `follow_lock`, and nothing wakes the loop for its exit once it has
        // reported covered — so a request arriving on the same wakeup that would have reaped it
        // was answered `AlreadyRunning` against a process that no longer existed. That dropped
        // the request outright, and for a suspend it was worse: the dead child still answered
        // "covered", the inhibitor was released, and the machine slept with the desktop on show.
        // Reaping here rather than reordering the loop covers every caller, including the idle
        // notification, which arrives from inside Wayland dispatch before either.
        self.follow_lock();
        if lock::decide(self.lock.is_some()) == LockDecision::AlreadyRunning {
            // A suspend arriving while a lock is already up waits on *that* one rather than
            // letting the machine go at once: a screen asked for a second ago is still on its
            // way, and sleeping through its startup is the race the inhibitor exists to close.
            // A lock that already reported covered answers immediately.
            if reason == LockReason::BeforeSleep {
                let now = self.now();
                if let Some(end) = self.lock.as_mut().and_then(|child| child.begin_wait(now)) {
                    self.finish_wait(end);
                }
            }
            return;
        }
        match LockChild::spawn(reason, self.now()) {
            Ok(child) => {
                self.lock = Some(child);
                // The hint is not set here. A process that has started is not a screen that is
                // covered — it may be refused by the compositor, or die on its way up — and the
                // rest of the session acts on that hint. It is set when the child says the
                // compositor confirmed the lock, in `follow_lock`.
                self.log
                    .state("session.lock", "the screen is being covered");
            }
            Err(error) => {
                self.log.error("session.lock", &error);
                // Nothing is coming, so nothing should be waited for.
                if reason == LockReason::BeforeSleep {
                    self.release_sleep();
                }
            }
        }
    }

    /// Ends a wait on the lock screen, whichever way it ended, and lets the machine sleep.
    ///
    /// Every ending releases the hold; only one of them means a screen is covered. Saying which
    /// is the difference between a log that explains a suspend the lock screen lost and one that
    /// reassures about it.
    fn finish_wait(&mut self, end: WaitEnd) {
        let said = match end {
            WaitEnd::Covered => "the screen is covered; sleep may proceed",
            WaitEnd::Gone => "the lock screen ended before it covered anything; sleep proceeds",
            WaitEnd::Expired => "the lock screen did not report in time; sleep proceeds",
        };
        match end {
            WaitEnd::Covered => self.log.state("session.lock", said),
            WaitEnd::Gone | WaitEnd::Expired => self.log.error("session.lock", said),
        }
        self.release_sleep();
    }

    /// Lets the machine sleep.
    fn release_sleep(&mut self) {
        if let Some(logind) = self.logind.as_mut() {
            logind.release_sleep_inhibitor();
        }
    }

    /// Tells the session whether its screen is covered.
    fn set_locked_hint(&mut self, locked: bool) {
        if let (Some(logind), Some(bus)) = (self.logind.as_ref(), self.system_bus.as_ref()) {
            logind.set_locked_hint(bus, locked);
        }
    }

    /// Looks after the lock screen this runtime started: whether it is up yet, and whether it is
    /// still there.
    ///
    /// Both halves have to happen every turn, and in this order. A lock that reports itself up
    /// releases the hold on sleep; a lock that has ended clears the hint and the handle, and
    /// releases the hold too — because a lock that failed after being started for a suspend would
    /// otherwise hold the machine awake until its deadline for a screen that is not there.
    fn follow_lock(&mut self) {
        let now = self.now();
        let Some(child) = self.lock.as_mut() else {
            return;
        };
        let end = child.settle_wait(now);
        // Before the wait is settled, because both read the same answer and only this one is
        // about the session rather than about the machine's sleep: the hint follows the
        // compositor's `locked`, which is the only thing that means a screen is covered.
        let covered = child.newly_covered();
        if covered {
            self.set_locked_hint(true);
        }
        if let Some(end) = end {
            self.finish_wait(end);
        }
        let Some(child) = self.lock.as_mut() else {
            return;
        };
        let Some(succeeded) = child.finished() else {
            return;
        };
        let waiting = child.waiting();
        let after = lock::after_lock(succeeded, child.covered());
        self.lock = None;
        if waiting {
            // It ended before it ever said it was up. Nothing is going to cover the screen now,
            // and holding sleep off for it would be waiting on a process that has exited.
            self.release_sleep();
        }
        match after {
            AfterLock::Opened => {
                self.set_locked_hint(false);
                if succeeded {
                    self.log.state("session.lock", "the screen was opened");
                } else {
                    self.log.error(
                        "session.lock",
                        "the lock screen ended before it covered anything",
                    );
                }
            }
            // The hint is left alone: it says locked, and the screen is. Saying otherwise would
            // have the rest of the session act on a desktop nobody can reach.
            AfterLock::Stranded => self.log.error(
                "session.lock",
                "the lock screen ended while the screen was covered; \
                 the compositor keeps this session locked and there is no prompt on it",
            ),
        }
    }

    /// Retires a finished frame callback from whichever surface was waiting on it.
    ///
    /// Every surface, in one place. The callback is destroyed by the handler above whether or not
    /// anybody claims it, so a surface left out of this keeps a pointer to freed memory and hands
    /// it to `wl_proxy_destroy` a second time when it is torn down. The pairing question was left
    /// out, and did exactly that the first time a question was cancelled after it had drawn — a
    /// double free that only became reachable once the question could be drawn at all.
    fn retire_frame(&mut self, callback: *mut wl_callback) -> bool {
        self.toasts.retire_frame(callback)
            || self.center.retire_frame(callback)
            || self.prompt.retire_frame(callback)
            || self.bars.retire_frame(callback)
            || self.wallpapers.retire_frame(callback)
    }

    /// Takes whatever BlueZ asked while this cycle was waiting.
    ///
    /// The question is held rather than answered: nothing here knows what the user will say, and
    /// the whole point of an agent is that the reply arrives minutes later or never.
    fn drain_pairing(&mut self) {
        if let Some(agent) = self.bluetooth_agent.as_ref() {
            for event in agent.drain() {
                match event {
                    AgentEvent::Ask(call) => {
                        // Said out loud, because the two ways this fails look identical from a
                        // chair: a question nobody asked us, and a question we were asked and
                        // could not draw. Only one of them prints this.
                        self.log.state(
                            "bluetooth.prompt",
                            &format!("asked about {}", call.request.device),
                        );
                        self.open_pairing(call);
                    }
                    // BlueZ withdrew it. The question goes with it — leaving a dialog up for a
                    // device that stopped asking would be inviting an answer nobody is waiting
                    // for.
                    AgentEvent::Cancel | AgentEvent::Released => {
                        self.end_pairing(PairingEnd::Cancelled);
                    }
                }
            }
        }
        // Checked whether or not there is still an agent: an agent lost while a question was open
        // is the case that most needs the question to end, not the one that excuses it.
        //
        // Its own deadline, not only BlueZ's. A device cannot be left holding a connection
        // because nobody was at the machine, and a dialog nobody dismissed must not sit over the
        // desktop until the session ends.
        if self
            .prompt_deadline
            .is_some_and(|deadline| self.now() >= deadline)
        {
            self.log
                .state("bluetooth.agent", "a pairing question went unanswered");
            self.end_pairing(PairingEnd::Cancelled);
        }
        self.follow_up_pairing();
    }

    /// How long the cycle may sleep before a pairing being followed through is owed a look.
    ///
    /// Nothing else will wake it for this: BlueZ announces the bonding to nobody on this side,
    /// so the only thing that notices is the loop coming back to ask.
    fn link_wakeup(&self, timeout: i32) -> i32 {
        let Some(link) = self.pairing_link.as_ref() else {
            return timeout;
        };
        let left = link.until_due(self.now());
        let due = i32::try_from(left.as_millis()).unwrap_or(i32::MAX);
        if timeout < 0 { due } else { timeout.min(due) }
    }

    /// Brings up the link on a pairing the user accepted, once BlueZ has finished bonding.
    ///
    /// Asked rather than assumed: an answer travels to BlueZ and the bonding completes after it,
    /// so connecting on the answer itself would be connecting to a device that is not bonded yet.
    fn follow_up_pairing(&mut self) {
        let Some(link) = self.pairing_link.clone() else {
            return;
        };
        let now = self.now();
        let due = link.is_due(now);
        let Some(bus) = self.system_bus.as_ref() else {
            return;
        };
        // Only when the moment has come, because this is a bus read on the loop's own thread.
        let paired = due && crate::platform::bluetooth::is_paired(bus, link.device());
        match link_step(paired, due, link.has_expired(now)) {
            LinkStep::Connect => {
                crate::platform::bluetooth::connect(bus, link.device());
                self.pairing_link = None;
                self.log.state(
                    "bluetooth.agent",
                    "connected a device that finished pairing",
                );
            }
            LinkStep::GiveUp => {
                self.pairing_link = None;
                self.log
                    .state("bluetooth.link", "gave up: it never reported itself bonded");
            }
            LinkStep::Wait => {
                if due && let Some(link) = self.pairing_link.as_mut() {
                    link.looked(now);
                }
            }
        }
    }

    /// Opens a question, or refuses it because one is already open.
    ///
    /// Refused rather than replaced. A second request means another device is asking while the
    /// user is still deciding about the first, and BlueZ reads a refusal as "this agent is busy"
    /// and can fall back. Replacing would drop the open question silently and leave the first
    /// device waiting on an answer nobody is going to give.
    fn open_pairing(&mut self, call: PendingCall) {
        let mut request = call.request.clone();
        // Asked once, here, and carried for as long as the question is open. The agent runs on a
        // bus callback with no connection to ask with, and asking again later could answer about
        // a device renamed since — a question that changed who it was about halfway through.
        request.name = self
            .system_bus
            .as_ref()
            .and_then(|bus| crate::platform::bluetooth::device_name(bus, &request.device));
        if !self.pairing.ask(request) {
            call.abandon();
            return;
        }
        self.pending_call = Some(call);
        self.pairing_typed.clear();
        self.prompt_deadline = Some(self.now().saturating_add(PAIRING_TIMEOUT));
        self.prompt.pacing.mark_dirty();
        self.resolve_presentation();
        self.try_render();
    }

    /// Closes the open question, telling BlueZ what was decided.
    ///
    /// The reply channel is consumed here and nowhere else: an invocation may be answered exactly
    /// once, and a second reply on the same one aborts the process from inside GLib.
    fn end_pairing(&mut self, end: PairingEnd) {
        let Some((_, end)) = self.pairing.resolve(end) else {
            return;
        };
        if let Some(call) = self.pending_call.take()
            && end == PairingEnd::Cancelled
        {
            call.abandon();
        }
        self.pairing_typed.clear();
        self.prompt_deadline = None;
        self.destroy_prompt();
    }

    /// Sends the user's decision, and closes the question whether or not it was one this
    /// question could take.
    ///
    /// An answer of the wrong shape is refused rather than reshaped: a passkey typed into a
    /// yes-or-no prompt means the answer was routed to the wrong question, and honouring it
    /// would confirm a pairing the user never saw the code for.
    fn answer_pairing(&mut self, answer: PairingAnswer) {
        if self.pairing.pending().is_none() {
            return;
        }
        let accepted = self.pairing.accepts(&answer);
        let Some(call) = self.pending_call.take() else {
            self.end_pairing(PairingEnd::Cancelled);
            return;
        };
        if accepted {
            call.answer(&answer);
        } else {
            call.answer(&PairingAnswer::Reject);
        }
        let answered = self.pairing.resolve(PairingEnd::Answered);
        // Accepting is also a decision about next time: a device the user just agreed to should
        // not ask the same question the next time it comes into range.
        if let (true, Some(bus), Some((request, _))) =
            (accepted, self.system_bus.as_ref(), answered)
            && !matches!(answer, PairingAnswer::Reject)
        {
            crate::platform::bluetooth::trust(bus, &request.device);
            // Trusted, and now followed through. `Pair` bonds and stops, so a pairing the user
            // just said yes to is half an act: the link still has to go up, and the panel that
            // asked for it is already gone.
            let now = self.now();
            self.log.state(
                "bluetooth.link",
                &format!("following {} through to a link", request.device),
            );
            self.pairing_link = Some(PairingLink::following(request.device.clone(), now));
        }
        self.pairing_typed.clear();
        self.prompt_deadline = None;
        self.destroy_prompt();
    }

    /// What the accepting button means for the question in front of it.
    ///
    /// A typed prompt with nothing in it is not an answer: sending an empty PIN would tell the
    /// device the user chose one, which is not what an empty field means.
    fn pairing_acceptance(&self) -> Option<PairingAnswer> {
        let request = self.pairing.pending()?;
        let typed = self.pairing_typed.text().trim();
        match &request.prompt {
            PairingPrompt::RequestPasskey => parse_passkey(typed).map(PairingAnswer::Passkey),
            PairingPrompt::RequestPin => {
                (!typed.is_empty()).then(|| PairingAnswer::Pin(typed.to_owned()))
            }
            _ => Some(PairingAnswer::Accept),
        }
    }

    /// Binds the open-center socket once the bus name is held, no more often than backoff allows.
    ///
    /// Never fatal. This socket carries one command — the `rhyven notifications` toggle — and
    /// the reasons binding fails are a runtime directory that is not there yet, a stale object
    /// under the name, a descriptor ceiling. Ending the session over any of them would trade
    /// every feature this process runs for the one it could not export.
    fn ensure_notification_ipc(&mut self, now: Duration) {
        if self.notification_ipc.is_some()
            || !self.dbus.as_ref().is_some_and(NotificationDbus::owns_name)
            || !self.notification_ipc_retry.ready(now)
        {
            return;
        }
        // Before the attempt, so a failure arms a fresh deadline rather than finding the expired
        // one already set and leaving this to be retried every turn.
        self.notification_ipc_retry.cancel();
        match NotificationIpc::start() {
            Ok(server) => {
                self.notification_ipc_retry.healthy();
                self.notification_ipc = Some(server);
            }
            Err(error) => {
                self.notification_ipc_retry.failed(now);
                self.log.error(
                    "notifications.ipc",
                    &format!("the open-center socket is unavailable; retrying: {error}"),
                );
            }
        }
    }

    fn connect_wayland(&mut self) -> Result<(), String> {
        // SAFETY: the display is exclusively owned by this runtime thread.
        self.display = unsafe { wl_display_connect(ptr::null()) };
        if self.display.is_null() {
            return self.fail_wayland_startup("unable to connect to the Wayland compositor");
        }
        // SAFETY: the display is live while this runtime runs.
        self.registry = unsafe { display_get_registry(self.display) };
        if self.registry.is_null() {
            return self.fail_wayland_startup("unable to create the Wayland registry");
        }
        let data = (self as *mut Self).cast();
        let listener = &self.registry_listener;
        // SAFETY: the registry is live and owned by this runtime.
        if let Err(error) = unsafe { add_listener(self.registry.cast(), listener, data) } {
            return self.fail_wayland_startup(format!(
                "unable to add the Wayland registry listener: {error}"
            ));
        }
        // SAFETY: the display is live while this runtime runs.
        if unsafe { wl_display_roundtrip(self.display) } < 0 {
            return self.fail_wayland_startup("initial Wayland roundtrip failed");
        }
        self.resolve_presentation();
        Ok(())
    }

    fn fail_wayland_startup(&mut self, error: impl Into<String>) -> Result<(), String> {
        self.cleanup_wayland_startup();
        Err(error.into())
    }

    fn continue_after_wayland_startup(&mut self, result: Result<(), String>) {
        if let Err(error) = result {
            self.log.error(
                "wayland.startup",
                &format!("presentation unavailable; continuing without it: {error}"),
            );
        }
    }

    #[cfg(test)]
    fn connect_wayland_synthetic(
        &mut self,
        failure: SyntheticWaylandStartupFailure,
    ) -> Result<(), String> {
        let pointer = std::ptr::NonNull::<u8>::dangling().as_ptr();
        if matches!(failure, SyntheticWaylandStartupFailure::Display) {
            return self.fail_wayland_startup("unable to connect to the Wayland compositor");
        }
        self.display = pointer.cast();
        if matches!(failure, SyntheticWaylandStartupFailure::Registry) {
            return self.fail_wayland_startup("unable to create the Wayland registry");
        }
        self.registry = pointer.cast();
        if matches!(failure, SyntheticWaylandStartupFailure::Listener) {
            return self.fail_wayland_startup(
                "unable to add the Wayland registry listener: synthetic listener failure",
            );
        }
        if matches!(failure, SyntheticWaylandStartupFailure::Roundtrip) {
            self.compositor = pointer.cast();
            self.compositor_global = Some(1);
            self.layer_shell = pointer.cast();
            self.layer_shell_global = Some(2);
            self.seat = pointer.cast();
            self.seat_global = Some(3);
            self.outputs.push(NamedOutput {
                global: 4,
                proxy: pointer.cast(),
                name: "synthetic".into(),
                scale: 1,
                height: 0,
            });
            return self.fail_wayland_startup("initial Wayland roundtrip failed");
        }
        self.resolve_presentation();
        Ok(())
    }

    /// Releases every proxy acquired during startup before the display goes away.
    ///
    /// The initial registry roundtrip invokes callbacks synchronously, so a failed roundtrip may
    /// have bound optional globals, seats, outputs, or child objects before reporting the loss.
    /// Each release helper takes ownership of its pointer before destroying it, making this safe
    /// to call again while unwinding or from a future shutdown path.
    fn cleanup_wayland_startup(&mut self) {
        // Keep this proxy reachable across `disable_presentation`, which clears the field as part
        // of the feature-local removal path.
        let layer_shell = std::mem::replace(&mut self.layer_shell, ptr::null_mut());
        self.presentation_disabled = true;
        self.unmap_presentation_before_destroy();
        self.disable_presentation();
        self.release_seat();
        self.release_focus_grab_manager();

        let idle_notifier = std::mem::replace(&mut self.idle_notifier, ptr::null_mut());
        self.idle_notifier_global = None;
        if !idle_notifier.is_null() && !self.uses_synthetic_proxies() {
            // SAFETY: this global proxy is owned by the runtime and its children are gone.
            unsafe { proxy_destroy(idle_notifier.cast()) };
        }
        let cursor_shape_manager =
            std::mem::replace(&mut self.cursor_shape_manager, ptr::null_mut());
        self.cursor_shape_manager_global = None;
        if !cursor_shape_manager.is_null() && !self.uses_synthetic_proxies() {
            // SAFETY: this global proxy is owned by the runtime and its child is gone.
            unsafe { proxy_destroy(cursor_shape_manager.cast()) };
        }

        let synthetic = self.uses_synthetic_proxies();
        for output in self.outputs.drain(..) {
            if !output.proxy.is_null() && !synthetic {
                // SAFETY: this output proxy is owned by the runtime.
                unsafe { proxy_destroy(output.proxy.cast()) };
            }
        }
        let compositor = std::mem::replace(&mut self.compositor, ptr::null_mut());
        self.compositor_version = 0;
        self.compositor_global = None;
        if !compositor.is_null() && !self.uses_synthetic_proxies() {
            // SAFETY: this global proxy is owned by the runtime.
            unsafe { proxy_destroy(compositor.cast()) };
        }
        self.layer_shell_version = 0;
        self.layer_shell_global = None;
        if !layer_shell.is_null() && !self.uses_synthetic_proxies() {
            // SAFETY: this global proxy is owned by the runtime.
            unsafe { proxy_destroy(layer_shell.cast()) };
        }
        let registry = std::mem::replace(&mut self.registry, ptr::null_mut());
        if !registry.is_null() && !self.uses_synthetic_proxies() {
            // SAFETY: this registry proxy is owned by the runtime.
            unsafe { proxy_destroy(registry.cast()) };
        }
        let display = std::mem::replace(&mut self.display, ptr::null_mut());
        self.egl.shutdown();
        if !display.is_null() && !self.uses_synthetic_proxies() {
            // SAFETY: this display is owned by the runtime and all child proxies are gone.
            unsafe { wl_display_disconnect(display) };
        }
    }

    /// Queues every live surface's ordinary unmap transition before any renderer is destroyed.
    ///
    /// One nonblocking flush starts the transition without making fallback cleanup wait. An
    /// orderly shutdown follows it with the bounded sync barrier below; the destruction phase
    /// retains its existing ownership order: renderer, layer role, then `wl_surface`.
    fn unmap_presentation_before_destroy(&mut self) -> QueuedUnmaps {
        let synthetic = self.uses_synthetic_proxies();
        let mut unmapped = 0;
        for toast in self.toasts.toasts_mut() {
            // SAFETY: each toast owns its live surface; synthetic tests use inert placeholders.
            unmapped += usize::from(unsafe { toast.surface.unmap_before_destroy(synthetic) });
        }
        // SAFETY: the runtime exclusively owns the prompt surface and its test placeholder.
        unmapped += usize::from(unsafe { self.prompt.unmap_before_destroy(synthetic) });
        // SAFETY: the runtime exclusively owns the center surface and its test placeholder.
        unmapped += usize::from(unsafe { self.center.unmap_before_destroy(synthetic) });
        for bar in self.bars.bars_mut() {
            // SAFETY: each bar owns its live surface; synthetic tests use inert placeholders.
            unmapped += usize::from(unsafe { bar.surface.unmap_before_destroy(synthetic) });
        }
        for wallpaper in self.wallpapers.wallpapers_mut() {
            // SAFETY: each wallpaper owns its live surface; synthetic tests use inert placeholders.
            unmapped += usize::from(unsafe { wallpaper.surface.unmap_before_destroy(synthetic) });
        }
        let flushed = flush_queued_unmaps_with(self.display, unmapped, synthetic, |display| {
            // SAFETY: the display is live and exclusively owned by this thread. Flush is
            // nonblocking; failure only means disconnect remains the final cleanup boundary.
            unsafe { wl_display_flush(display) }
        });
        let mut can_acknowledge = true;
        if let Some(flushed) = flushed {
            let error = (flushed < 0)
                .then(std::io::Error::last_os_error)
                .and_then(|error| error.raw_os_error());
            can_acknowledge = wayland_poll_events_after_flush(flushed, error).is_some();
            log::line(
                Level::Debug,
                "resident.lifecycle",
                &format!(
                    "pid={} queued {unmapped} surface unmaps; flush={flushed}",
                    std::process::id()
                ),
            );
        }
        QueuedUnmaps {
            count: unmapped,
            can_acknowledge,
        }
    }

    /// Gives the compositor a bounded opportunity to retire every mapped surface before EGL and
    /// the protocol objects that carried those buffers are destroyed.
    ///
    /// `wl_display.sync` is an asynchronous ordering barrier, not a blocking roundtrip. This keeps
    /// dispatching only the Wayland connection until its callback arrives or the deadline expires;
    /// either outcome leaves Drop free to complete local ownership cleanup.
    fn drain_presentation_before_shutdown(&mut self) {
        if self.presentation_draining {
            return;
        }
        self.presentation_draining = true;
        let unmaps = self.unmap_presentation_before_destroy();
        if unmaps.count == 0 || self.display.is_null() || self.uses_synthetic_proxies() {
            return;
        }
        if !unmaps.can_acknowledge {
            log::line(
                Level::Error,
                "resident.lifecycle",
                "surface unmap flush lost the compositor connection; skipping acknowledgement",
            );
            return;
        }
        let unmapped = unmaps.count;

        // SAFETY: the display remains live until this runtime drops after the bounded drain.
        let Some(queue) = (unsafe { EventQueue::new(self.display) }) else {
            log::line(
                Level::Error,
                "resident.lifecycle",
                "surface unmaps could not create an isolated acknowledgement queue; continuing teardown",
            );
            return;
        };

        // SAFETY: the display remains live and exclusively owned until Drop runs after this method.
        let callback = unsafe { display_sync(self.display) };
        if callback.is_null() {
            log::line(
                Level::Error,
                "resident.lifecycle",
                "surface unmaps could not request a compositor acknowledgement; continuing teardown",
            );
            return;
        }
        // SAFETY: this callback is newly created, exclusively owned here, and destroyed before
        // the local queue. Normal runtime events remain pending instead of executing during drain.
        unsafe { queue.assign(callback.cast()) };
        let sync = ShutdownSync::new(callback);
        let data = (&raw const sync).cast_mut().cast();
        // SAFETY: the listener and stack-owned sync state outlive this bounded dispatch. A pending
        // callback is locally destroyed before the state leaves scope.
        if let Err(error) = unsafe { add_listener(callback.cast(), &SHUTDOWN_SYNC_LISTENER, data) }
        {
            // SAFETY: listener installation failed, so this live callback is still solely ours.
            unsafe { proxy_destroy(sync.take_pending().cast()) };
            log::line(
                Level::Error,
                "resident.lifecycle",
                &format!("surface unmaps could not listen for compositor acknowledgement: {error}"),
            );
            return;
        }

        let started = Instant::now();
        let outcome = wait_for_shutdown_ack_with(
            started + SHUTDOWN_UNMAP_ACK_TIMEOUT,
            Instant::now,
            |timeout| {
                self.shutdown_sync_turn(&sync, &queue, timeout)?;
                Ok(sync.acknowledged.get())
            },
        );
        // SAFETY: a callback which fired cleared this pointer before destroying its proxy. Any
        // callback still here is live local state that must not retain the stack listener data.
        unsafe { proxy_destroy(sync.take_pending().cast()) };
        let elapsed = started.elapsed().as_millis();
        match outcome {
            ShutdownDrain::Acknowledged => log::line(
                Level::State,
                "resident.lifecycle",
                &format!(
                    "pid={} compositor acknowledged {unmapped} surface unmaps in {elapsed}ms",
                    std::process::id()
                ),
            ),
            ShutdownDrain::TimedOut => log::line(
                Level::Error,
                "resident.lifecycle",
                &format!(
                    "compositor did not acknowledge {unmapped} surface unmaps within {elapsed}ms; continuing teardown"
                ),
            ),
            ShutdownDrain::Failed(error) => log::line(
                Level::Error,
                "resident.lifecycle",
                &format!(
                    "compositor acknowledgement failed after {elapsed}ms: {error}; continuing teardown"
                ),
            ),
        }
    }

    fn shutdown_sync_turn(
        &mut self,
        sync: &ShutdownSync,
        queue: &EventQueue,
        timeout: i32,
    ) -> Result<(), String> {
        let events = self.prepare_shutdown_wayland(queue)?;
        if sync.acknowledged.get() {
            // SAFETY: prepare_shutdown_wayland established one read transaction; no poll is needed
            // now that isolated queue dispatch delivered the acknowledgement.
            unsafe { wl_display_cancel_read(self.display) };
            return Ok(());
        }
        let mut fd = PollFd {
            // SAFETY: the display remains live for this bounded transaction.
            fd: unsafe { wl_display_get_fd(self.display) },
            events,
            revents: 0,
        };
        // SAFETY: this one-element poll array and the display descriptor remain live for the call.
        let result = unsafe { poll(&mut fd, 1, timeout) };
        if result < 0 {
            // SAFETY: every prepare_read path must finish by reading or cancelling.
            unsafe { wl_display_cancel_read(self.display) };
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err("unable to poll the Wayland shutdown acknowledgement".into());
        }
        self.finish_shutdown_wayland(queue, fd.revents)
    }

    fn prepare_shutdown_wayland(&mut self, queue: &EventQueue) -> Result<i16, String> {
        loop {
            // SAFETY: only this thread dispatches the private queue, whose sole proxy is the
            // shutdown sync callback. Ordinary runtime callbacks remain pending elsewhere.
            if unsafe { queue.dispatch_pending() } < 0 {
                return Err(
                    "lost the connection while dispatching the Wayland shutdown acknowledgement"
                        .into(),
                );
            }
            // SAFETY: every successful preparation is completed in shutdown_sync_turn.
            if unsafe { queue.prepare_read() } == 0 {
                break;
            }
        }
        // SAFETY: prepare_read succeeded and this transaction finishes it.
        let flushed = unsafe { wl_display_flush(self.display) };
        if let Some(events) = wayland_poll_events_after_flush(
            flushed,
            (flushed < 0)
                .then(std::io::Error::last_os_error)
                .and_then(|error| error.raw_os_error()),
        ) {
            return Ok(events);
        }
        // SAFETY: a fatal flush cannot leave the prepared read outstanding.
        unsafe { wl_display_cancel_read(self.display) };
        Err("lost the connection while flushing the Wayland shutdown acknowledgement".into())
    }

    fn finish_shutdown_wayland(&mut self, queue: &EventQueue, revents: i16) -> Result<(), String> {
        if wayland_connection_failed(revents) {
            // SAFETY: prepare_shutdown_wayland established this read transaction.
            unsafe { wl_display_cancel_read(self.display) };
            return Err("lost the connection to the Wayland compositor".into());
        }
        if revents & POLLIN != 0 {
            // SAFETY: poll reported readable data after prepare_read. Reading distributes events
            // to every queue, but only the private acknowledgement queue is dispatched here.
            if unsafe { wl_display_read_events(self.display) } < 0
                || unsafe { queue.dispatch_pending() } < 0
            {
                return Err(
                    "lost the connection while reading the Wayland shutdown acknowledgement".into(),
                );
            }
        } else {
            // SAFETY: no readable data was reported for this prepared transaction.
            unsafe { wl_display_cancel_read(self.display) };
        }
        Ok(())
    }

    fn prepare_wayland(&mut self) -> Result<i16, String> {
        loop {
            // SAFETY: display is live and exclusively owned by this runtime.
            if unsafe { wl_display_dispatch_pending(self.display) } < 0 {
                return Err(
                    "lost the connection to the Wayland compositor while dispatching events".into(),
                );
            }
            if unsafe { wl_display_prepare_read(self.display) } == 0 {
                break;
            }
        }
        // SAFETY: prepare_read succeeded and this transaction finishes it.
        let flushed = unsafe { wl_display_flush(self.display) };
        if let Some(events) = wayland_poll_events_after_flush(
            flushed,
            (flushed < 0)
                .then(std::io::Error::last_os_error)
                .and_then(|error| error.raw_os_error()),
        ) {
            return Ok(events);
        }
        unsafe { wl_display_cancel_read(self.display) };
        Err("lost the connection to the Wayland compositor while flushing requests".into())
    }

    fn finish_wayland(&mut self, revents: Option<i16>) -> Result<(), String> {
        let Some(revents) = revents else {
            return Ok(());
        };
        if wayland_connection_failed(revents) {
            unsafe { wl_display_cancel_read(self.display) };
            return Err("lost the connection to the Wayland compositor".into());
        }
        if revents & POLLIN != 0 {
            // SAFETY: poll reported readable data after prepare_read.
            if unsafe { wl_display_read_events(self.display) } < 0
                || unsafe { wl_display_dispatch_pending(self.display) } < 0
            {
                return Err(
                    "lost the connection to the Wayland compositor while reading events".into(),
                );
            }
            self.try_render();
        } else {
            unsafe { wl_display_cancel_read(self.display) };
        }
        Ok(())
    }

    fn reduce_mailbox(&mut self) {
        let requests = self
            .dbus
            .as_ref()
            .map(NotificationDbus::take_requests)
            .unwrap_or_default();
        self.reduce_dbus_requests(requests)
    }

    fn reduce_dbus_requests(&mut self, requests: Vec<DbusRequest>) {
        self.reduce_dbus_requests_with(requests, |invocation| {
            NotificationDbus::return_error(invocation, c"org.freedesktop.DBus.Error.Failed", c"");
        })
    }

    fn reduce_dbus_requests_with(
        &mut self,
        requests: Vec<DbusRequest>,
        mut reject: impl FnMut(*mut c_void),
    ) {
        let transport_lost = requests
            .iter()
            .any(|request| matches!(request, DbusRequest::TransportLost));
        if transport_lost
            || requests
                .iter()
                .any(|request| matches!(request, DbusRequest::FeatureLost))
        {
            for invocation in requests.iter().filter_map(DbusRequest::invocation) {
                reject(invocation);
            }
            self.disable_notifications(if transport_lost {
                "notification session bus was lost; rebuilding the service"
            } else {
                "notification D-Bus object registration was lost; rebuilding the service"
            });
            self.reconcile_toast_hover();
            return;
        }

        for request in requests {
            match request {
                DbusRequest::Notify {
                    invocation,
                    request,
                } => {
                    let outcome = self
                        .state
                        .receive(*request, self.now(), wall_clock_seconds());
                    let Some(lifecycle) = outcome.accepted else {
                        if self.dbus.is_some() {
                            // The only way a well-formed arrival is not accepted: the active
                            // list is full of records this one cannot displace. That is the
                            // server out of room, the same fact the mailbox reports when it
                            // fills, and it earns the same answer — a sender told `Failed`
                            // reads it as its own call being wrong and does not try again.
                            NotificationDbus::return_error(
                                invocation,
                                c"org.freedesktop.DBus.Error.LimitsExceeded",
                                c"",
                            );
                        }
                        continue;
                    };
                    if let Some(dbus) = self.dbus.as_ref() {
                        dbus.return_notification_id(invocation, lifecycle.id.get());
                    }
                    self.deliver_effects(outcome.effects);
                    self.toasts.mark_all_dirty();
                    self.center.pacing.mark_dirty();
                    self.history_dirty = true;
                }
                DbusRequest::Close { invocation, id } => {
                    let Some(lifecycle) = self.lifecycle_for(id) else {
                        if self.dbus.is_some() {
                            NotificationDbus::return_error(
                                invocation,
                                c"org.freedesktop.DBus.Error.Failed",
                                c"",
                            );
                        }
                        continue;
                    };
                    let outcome = self
                        .state
                        .close(lifecycle, CloseReason::Requested, self.now());
                    if let Some(dbus) = self.dbus.as_ref() {
                        dbus.return_empty(invocation);
                    }
                    self.deliver_effects(outcome.effects);
                    self.toasts.mark_all_dirty();
                }
                DbusRequest::Capabilities { invocation } => {
                    if let Some(dbus) = self.dbus.as_ref() {
                        dbus.return_capabilities(invocation);
                    }
                }
                DbusRequest::ServerInformation { invocation } => {
                    if let Some(dbus) = self.dbus.as_ref() {
                        dbus.return_server_information(invocation);
                    }
                }
                // Another notification server holds the name. The request stays queued, so the
                // shell keeps running and takes the name over if that server unregisters.
                DbusRequest::NameReleased => {
                    self.notification_ipc = None;
                    log::line(
                        Level::State,
                        "notifications.dbus",
                        "another server owns org.freedesktop.Notifications; \
                         the name will be taken over if it unregisters",
                    );
                }
                // Handled by the pre-admission gate above.
                DbusRequest::FeatureLost | DbusRequest::TransportLost => {}
            }
        }
        // A new arrival can evict an active record at the cap, and a D-Bus close can remove one
        // directly — either can shift the toast the pointer is still sitting on.
        self.reconcile_toast_hover();
    }

    fn disable_notifications(&mut self, message: &str) {
        let was_enabled = self.dbus.take().is_some();
        self.notification_ipc = None;
        self.destroy_toasts();
        self.destroy_center();
        self.timer = None;
        // Both of these recover things the service owns. With it gone they own nothing, and a
        // deadline left armed would keep shortening the poll to wake this loop for an attempt
        // whose own precondition now refuses it. They arm again behind the service itself.
        self.notification_ipc_retry.healthy();
        self.expiry_timer_retry.healthy();
        // The service's own recovery, armed rather than cleared. Not only because an export that
        // just failed is a poor thing to ask for again immediately: dropping the service above
        // releases the bus name and unregisters the object on the GLib context, which this loop
        // iterates once per turn. Rebuilding before that has run would try to export an object
        // path the old instance still holds, and fail for a reason that has nothing to do with
        // why the first one did. The wait is what makes the release finished rather than
        // pending — do not shorten it to zero.
        self.notification_service_retry.failed(self.now());
        self.store = None;
        if let Some(mut worker) = self.store_worker.take() {
            worker.cancel_without_join();
            self.retired_store_worker = Some(worker);
        }
        self.history_dirty = false;
        self.state = NotificationState::default();
        self.expanded.clear();
        self.center_focus = None;
        self.toast_arrivals.clear();
        self.departures.clear();
        self.center_openings.clear();
        self.toast_openings.clear();
        self.toast_body_lines.clear();
        self.center_body_lines.clear();
        self.toast_body_geometry.clear();
        self.center_body_geometry.clear();
        self.toast_name_widths.clear();
        self.toast_action_widths.clear();
        self.center_action_widths.clear();
        self.toast_actions.clear();
        self.center_actions.clear();
        if was_enabled {
            self.log.state("notifications.dbus", message);
        }
    }

    fn resolve_presentation(&mut self) {
        // Before the shared guard rather than after it. Everything below draws nothing when the
        // compositor is not there to draw on, which is the right silence for a bar and the wrong
        // one for a question: this one carries the same checks itself so it can say which of them
        // stopped it, and saying so is the whole point.
        self.resolve_prompt();
        if self.presentation_disabled
            || self.display.is_null()
            || self.compositor.is_null()
            || self.compositor_version < 3
            || self.layer_shell.is_null()
        {
            return;
        }
        self.resolve_toasts();
        self.resolve_center();
        self.resolve_wallpapers();
        self.resolve_bars();
        self.try_render();
    }

    /// How long the column may be, given the screens it is actually drawn on.
    ///
    /// The shortest live output decides, because every output draws the same column: sizing to
    /// the tallest would let a card fall off the bottom of the smallest screen, and the column
    /// is one presentation rather than one per monitor.
    ///
    /// An output that has not reported a mode yet is skipped rather than counted as zero — its
    /// height arrives moments later and this runs again when it does.
    fn toast_capacity(&self) -> usize {
        self.outputs
            .iter()
            .filter(|output| output.height > 0)
            .map(|output| visible_cards(output.height as u32 / output.scale.max(1) as u32))
            .min()
            .unwrap_or(DEFAULT_VISIBLE_CARDS)
    }

    /// How many body lines an opened toast may show on the screens the column is drawn on.
    ///
    /// The shortest live output decides, exactly as it does for the count and for the same
    /// reason: every output draws the same column, so a budget one screen has no room for is a
    /// card drawn off the bottom of that screen. An output that has not reported a mode yet is
    /// skipped rather than counted as zero.
    fn toast_expanded_budget(&self) -> u16 {
        self.outputs
            .iter()
            .filter(|output| output.height > 0)
            .map(|output| expanded_body_budget(output.height as u32 / output.scale.max(1) as u32))
            .min()
            .unwrap_or(EXPANDED_BODY_LINES)
    }

    /// How tall every toast surface is: the whole column at its worst case, with the room for one
    /// opened card always included.
    ///
    /// Independent of what is open. Only the capacity moves this number, and the capacity only
    /// moves when an output arrives, leaves, or changes mode.
    /// What the toast column on one output keeps from that output's far edge.
    ///
    /// The bar's own margin there, so the column and the bar line up. A screen with no bar on it
    /// keeps the corner: there is nothing to line up with.
    pub(super) fn toast_margin_from_the_far_edge(&self, output_global: u32) -> i32 {
        self.bar_frame(Some(output_global))
            .map_or(0, BarFrame::margin_beyond_far_edge)
    }

    fn toast_surface_height(&self) -> u32 {
        expanded_surface_height(self.state.visible_capacity(), self.toast_expanded_budget())
    }

    /// Sizes every toast surface to the column its screens can hold.
    ///
    /// Sized for the worst case once rather than grown when a card opens and shrunk when it
    /// closes. A layer surface resize is a movement the compositor animates on its own, so a
    /// shrink landing after the card had already finished closing was drawn as a second
    /// contraction on top of ours — the bounce. The room to open one card is reserved inside the
    /// card count itself, so a surface allocated for it always fits the output.
    ///
    /// The only thing left that genuinely changes this height is the capacity, which is why this
    /// still exists and why it is only called from the output paths.
    fn resolve_toast_surface(&mut self) {
        let height = self.toast_surface_height();
        if height == self.toast_surface {
            return;
        }
        self.toast_surface = height;
        // A synthetic column has no compositor to tell, exactly as its teardown has none to send
        // a destroy to. The height it is sized to is still recorded, which is what the geometry
        // is asserted against.
        let synthetic = self.uses_synthetic_proxies();
        for index in 0..self.toasts.toasts().len() {
            let toast = &mut self.toasts.toasts_mut()[index];
            if !synthetic {
                // SAFETY: an already-live toast surface owned by this runtime.
                unsafe { layer_set_size(toast.surface.layer, TOAST_WIDTH, height) };
            }
            toast.surface.pacing.mark_dirty();
        }
    }

    /// Drops an expansion whose toast is no longer in the column, and any movement left with it.
    ///
    /// Mirrors how the center prunes its open set against live history. A toast that expired, was
    /// replaced, dismissed, or pushed out by the capacity is not one anybody is still reading, and
    /// an expansion that outlived its card would hold that card's countdown for good.
    fn prune_toast_expansion(&mut self) {
        let visible = self.state.visible_toasts();
        let gone = self
            .toast_expanded
            .is_some_and(|token| !visible.contains(&token));
        self.toast_openings.settle(visible, self.now());
        if !gone {
            return;
        }
        self.toast_expanded = None;
        let now = self.now();
        self.apply_toast_expiry_pause(now);
    }

    /// Closes whatever toast is open and hands its countdown back.
    ///
    /// Every place the column stops being presented has to go through this, for the same reason
    /// [`Self::abandon_toast_hover`] exists: once nothing can resolve a press to that card again,
    /// an expansion still holding its countdown is a record that never expires.
    fn abandon_toast_expansion(&mut self) {
        self.toast_expanded = None;
        self.toast_openings.clear();
        let now = self.now();
        self.apply_toast_expiry_pause(now);
    }

    /// Opens one toast and closes whichever one was open.
    ///
    /// At most one at a time: the surface is allocated for exactly one opened card, which is what
    /// keeps that permanent height bounded and the same on every screen the column is drawn on.
    /// Nothing here touches the surface — it is already as tall as this can make the column.
    fn toggle_toast_expansion(&mut self, lifecycle: LifecycleToken) {
        let now = self.now();
        let previous = self.toast_expanded.take();
        if previous != Some(lifecycle) {
            self.toast_expanded = Some(lifecycle);
        }
        // Both ends move: the card that was open closes while the pressed one opens.
        if let Some(previous) = previous {
            self.toast_openings.start(previous, now);
        }
        // Restarted from now rather than reversed from where it was: pressing the control twice
        // quickly is two decisions, and the second one is the answer.
        self.toast_openings.start(lifecycle, now);
        self.apply_toast_expiry_pause(now);
    }

    /// Drives the one pause the column owns to whatever should hold it now.
    ///
    /// Both reasons resolve to one owner here rather than each pausing for itself. An opened card
    /// outranks a hovered one: opening is somebody deciding to read a message, hover is where the
    /// pointer happens to be resting.
    ///
    /// Reports whether the owner moved, which is what tells a caller a record was actually
    /// resumed rather than left held by the other reason.
    fn apply_toast_expiry_pause(&mut self, now: Duration) -> bool {
        let desired = self.toast_expanded.or(self.toast_hovered);
        if self.toast_expiry_pause == desired {
            return false;
        }
        if let Some(lifecycle) = self.toast_expiry_pause {
            self.state.resume_expiry(lifecycle, now);
        }
        if let Some(lifecycle) = desired {
            self.state.pause_expiry(lifecycle, now);
        }
        self.toast_expiry_pause = desired;
        true
    }

    /// Applies that length to the admission policy and to every surface already on screen.
    fn resolve_toast_capacity(&mut self) {
        let capacity = self.toast_capacity();
        let changed = capacity != self.state.visible_capacity();
        if changed {
            let now = self.now();
            self.state.set_visible_capacity(capacity, now);
        }
        // Unconditional: the budget an output reports moves the height on its own, and only this
        // call knows whether the screens have changed under it since the last one. A shorter
        // capacity can also push the opened card out of the column, so the prune runs first.
        self.prune_toast_expansion();
        self.resolve_toast_surface();
        if changed {
            self.reconcile_toast_hover();
        }
    }

    /// Gives every live output a toast column and takes it from every output that left. Every
    /// instance draws the same content — `NotificationState` is the only source of truth — so
    /// this only ever differs by which outputs currently exist, exactly like `resolve_bars`.
    /// Whether the column has anything to present, now or on its way out.
    ///
    /// Three questions rather than one, because a card takes three steps to leave and tearing the
    /// column down between any two of them would make it vanish instead. It is visible; then it
    /// stops being visible but is still held as content, which is what
    /// [`Self::settle_toast_departures`] reads to notice it left; then it is a departing card
    /// with a movement still to finish.
    ///
    /// The middle one is not hypothetical. A close arriving over D-Bus is reduced after the
    /// departures are settled and before the presentation is resolved, so on that turn the card
    /// is in exactly that state — gone from the state, not yet leaving — and asking only the
    /// other two would take its column away underneath it.
    fn toast_column_has_content(&self) -> bool {
        !self.state.visible_toasts().is_empty() || !self.departures.is_empty()
    }

    fn resolve_toasts(&mut self) {
        if self.presentation_disabled || self.display.is_null() || self.layer_shell.is_null() {
            return;
        }
        // Capacity is a property of the screens, not of the columns, so it is settled before any
        // of them exist or stop existing: it decides what the state admits, and the state has to
        // keep admitting whether or not anything is on screen to show it.
        self.resolve_toast_capacity();
        // A column is allocated for every card its screen could hold with one of them opened —
        // between six and thirteen, which is a buffer of megabytes per output. Holding that for a
        // column with nothing in it is holding a screen-sized transparent rectangle: the surface
        // stays mapped, the compositor keeps its buffer, and the renderer keeps its EGL surface
        // and glyph atlas, for as long as the session runs.
        //
        // So the column exists exactly while it has something to present. Coming back is the same
        // path an output being plugged in already takes, which is why this is a condition here
        // rather than a second lifecycle of its own.
        let wanted = self.toast_column_has_content();
        let live: Vec<_> = self
            .outputs
            .iter()
            .map(|output| (output.global, output.scale.max(1)))
            .collect();
        let synthetic = self.uses_synthetic_proxies();
        for global in self
            .toasts
            .toasts()
            .iter()
            .map(|toast| toast.output_global)
            .filter(|global| !live.iter().any(|(live, _)| live == global))
            .collect::<Vec<_>>()
        {
            self.destroy_toast(global);
        }
        for (global, scale) in live {
            if !wanted {
                self.destroy_toast(global);
                continue;
            }
            if !self.toasts.has_output(global) {
                self.create_toast(global, scale);
                continue;
            }
            let Some(toast) = self
                .toasts
                .toasts_mut()
                .iter_mut()
                .find(|toast| toast.output_global == global)
            else {
                continue;
            };
            let scale = SurfaceScale::Integer(scale);
            if scale != toast.surface.scale {
                toast.surface.scale = scale;
                if !synthetic {
                    // SAFETY: an already-live toast surface uses compositor v3.
                    unsafe {
                        surface_set_buffer_scale(
                            toast.surface.surface,
                            toast.surface.scale.buffer_scale(),
                        )
                    };
                }
                toast.surface.pacing.mark_dirty();
            }
        }
    }

    fn create_toast(&mut self, output_global: u32, scale: i32) {
        let output = self.output_proxy(output_global);
        // The height the columns already on screen are sized to, so a new output joins the same
        // presentation rather than one card taller or shorter than the rest. It is the only size
        // this surface will ever be asked for until the capacity itself moves.
        let height = self.toast_surface;
        let mut surface = LayerSurface {
            scale: SurfaceScale::Integer(scale),
            ..LayerSurface::default()
        };
        #[cfg(test)]
        if self.uses_synthetic_proxies() {
            surface.surface = output.cast();
            surface.layer = output.cast();
            self.toasts.push(Toast {
                output_global,
                surface,
            });
            return;
        }
        // SAFETY: compositor, layer shell and output are live proxies owned by this runtime.
        unsafe {
            surface.surface = compositor_create_surface(self.compositor);
            if surface.surface.is_null() {
                return;
            }
            surface.layer = layer_shell_get_surface(
                self.layer_shell,
                surface.surface,
                output,
                TOAST_LAYER,
                self.layer_shell_version,
            );
            let data = (self as *mut Self).cast();
            let listener = &self.layer_listener;
            if surface.layer.is_null()
                || add_listener(surface.layer.cast(), listener, data).is_err()
            {
                let synthetic = self.uses_synthetic_proxies();
                surface.destroy(synthetic);
                return;
            }
            layer_set_size(surface.layer, TOAST_WIDTH, height);
            layer_set_anchor(surface.layer, TOAST_ANCHOR);
            // Lined up with the bar's own far edge rather than the screen's, which is the same
            // edge the center opened from that bar lines up with. Vertically it needs nothing:
            // the corner the compositor offers is already below the bar's reserved strip, and
            // that strip follows whatever height the file gives the bar. Every gap the design
            // asks for beyond this is padding inside the surface.
            layer_set_margin(
                surface.layer,
                0,
                self.toast_margin_from_the_far_edge(output_global),
                0,
                0,
            );
            layer_set_exclusive_zone(surface.layer, 0);
            layer_set_keyboard_interactivity(surface.layer, 0);
            surface_set_buffer_scale(surface.surface, surface.scale.buffer_scale());
        }
        self.toasts.push(Toast {
            output_global,
            surface,
        });
        let index = self.toasts.toasts().len() - 1;
        self.apply_toast_input_region_for(index, Measured::default());
        // SAFETY: the surface is live and owned by this runtime.
        unsafe { surface_commit(self.toasts.toasts()[index].surface.surface) };
    }

    fn destroy_toast(&mut self, output_global: u32) {
        let synthetic = self.uses_synthetic_proxies();
        let Some(mut surface) = self.toasts.take_output(output_global) else {
            return;
        };
        let was_focused = if let PointerFocus::Toast(focused) = self.pointer_focus
            && focused == surface.surface
        {
            self.pointer_focus = PointerFocus::None;
            true
        } else {
            false
        };
        // SAFETY: the toast owns every proxy it destroys here.
        unsafe { surface.destroy(synthetic) };
        if self.toasts.toasts().is_empty() {
            // No column is left to press the control on again, so an open card would stay open
            // and keep holding its countdown.
            self.abandon_toast_expansion();
        }
        if was_focused || self.toasts.toasts().is_empty() {
            // Nothing will ever call resolve_toast_hover/clear_hover for any toast again once
            // the last one is gone. Losing the physically focused duplicate also ends hover even
            // when another output still presents the same global notification column.
            self.abandon_toast_hover();
        }
    }

    fn destroy_toasts(&mut self) {
        self.abandon_toast_expansion();
        self.abandon_toast_hover();
        if matches!(self.pointer_focus, PointerFocus::Toast(_)) {
            self.pointer_focus = PointerFocus::None;
        }
        let synthetic = self.uses_synthetic_proxies();
        for mut surface in self.toasts.take_all() {
            // SAFETY: the toast owns every proxy it destroys here.
            unsafe { surface.destroy(synthetic) };
        }
    }

    /// A repeated center command closes the panel. Without seat input this is its only exit.
    /// The margin the center's own edge keeps from the output's, for the bar it belongs to.
    ///
    /// An owner rather than the arithmetic at the one Wayland call, so what a test can reach and
    /// what a surface is configured with are one answer. The bar's width is read here rather than
    /// carried from the press: the anchor outlives the frame it was taken on, and an output that
    /// changed mode in between should place the panel by what is on the screen now.
    /// What the center keeps between itself and the bar it was opened from.
    ///
    /// The seam and nothing else. The compositor has already moved this surface past the bar's
    /// reserved strip, so anything added here is added twice — which is how it came to sit
    /// twenty-one pixels below the control center opened from the same bar.
    ///
    /// An owner beside [`Self::center_margin_from_the_far_edge`], for the same reason: the two
    /// are the whole placement and the Wayland call that takes them cannot be reached by a test.
    pub(super) fn center_margin_from_the_bar(&self) -> i32 {
        seam::UNDER_THE_BAR as i32
    }

    pub(super) fn center_margin_from_the_far_edge(&self) -> i32 {
        match self.bar_frame(self.center_origin) {
            Some(bar) => center_right_margin(self.center_anchor_x, bar),
            None => CENTER_MARGIN,
        }
    }

    /// Where the bar on one output sits, for whatever is opening against it.
    ///
    /// Read when it is needed rather than carried from a press: the bar can be reconfigured or an
    /// output can change mode while a panel is open, and a panel should be placed by what is on
    /// the screen now.
    pub(super) fn bar_frame(&self, output: Option<u32>) -> Option<BarFrame> {
        let bar = self
            .bars
            .bars()
            .iter()
            .find(|bar| Some(bar.output_global) == output)?;
        let width = bar.surface.width as f32;
        Some(BarFrame::new(width, self.bar_layout(width).bar_box()))
    }

    fn toggle_center(&mut self, origin: Option<u32>, anchor_x: Option<i32>) {
        if self.dbus.is_none() {
            return;
        }
        if self.state.center_open() {
            self.state.close_center();
            self.center_origin = None;
            self.center_anchor_x = None;
        } else {
            // Recorded before the surface is resolved, which is the one moment either is read.
            self.center_origin = origin;
            self.center_anchor_x = anchor_x;
            // A reopened center always starts at the newest record.
            self.center_scroll_offset = 0.0;
            // Checked as it opens, which is the one moment somebody is about to read the list.
            // Doing it per paint would be a stat per record per frame.
            self.state.prune_missing_files();
            self.state.open_center(self.now());
            // The column the open card belonged to is going away, and the panel behind it shows
            // the same record in full anyway.
            self.abandon_toast_expansion();
            if self.abandon_toast_hover() {
                self.apply_cursor_shape(WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT);
            }
            // The toast column just emptied: its surfaces have to repaint before the panel
            // covers a card that is no longer part of the presentation.
            self.toasts.mark_all_dirty();
            // Opening consumes the unread markers, which are part of the stored snapshot.
            self.history_dirty = true;
        }
        self.resolve_center();
        self.try_render();
    }

    /// Below layer-shell version 4 the panel takes no keyboard focus at all: losing the escape
    /// key is a smaller cost than a non-modal panel holding exclusive focus.
    fn center_keyboard_mode(&self) -> u32 {
        if self.layer_shell_version >= 4 {
            KEYBOARD_ON_DEMAND
        } else {
            KEYBOARD_NONE
        }
    }

    /// Applies one translated key. Only the center consumes keys; toasts take no focus.
    fn press_center_key(&mut self, evdev_key: u32) {
        let Some(action) = self
            .xkb
            .as_mut()
            .and_then(|keyboard| keyboard.input_for_key(evdev_key))
            .and_then(|input| match input {
                KeyInput::Action(action) => Some(action),
                KeyInput::Text(_) | KeyInput::ComposedText(_) => None,
            })
        else {
            return;
        };
        match action {
            KeyAction::Dismiss => self.close_center_presentation(),
            // Moving the focus rather than only the view. Scrolling past a card the keyboard is
            // not on leaves nothing to act on when the user stops, which is the whole reason a
            // list has a selection.
            KeyAction::Up => self.move_center_focus(-1),
            KeyAction::Down | KeyAction::Tab => self.move_center_focus(1),
            KeyAction::Home { .. } => self.focus_center_edge(true),
            KeyAction::End { .. } => self.focus_center_edge(false),
            KeyAction::Activate => self.activate_center_focus(),
            KeyAction::Delete { .. } | KeyAction::Backspace { .. } => self.dismiss_center_focus(),
            _ => {}
        }
    }

    /// Moves the keyboard one card up or down the list, and brings it into view.
    ///
    /// With nothing focused the first press lands on whatever is already showing rather than on
    /// the top of the list: a user who scrolled to the bottom and then reached for the keyboard
    /// means the card in front of them.
    fn move_center_focus(&mut self, delta: i32) {
        let ids = self.center_ids();
        if ids.is_empty() {
            return;
        }
        let next = match self.focused_index(&ids) {
            Some(index) => index
                .saturating_add_signed(delta as isize)
                .min(ids.len() - 1),
            None => self.first_visible_center_index().min(ids.len() - 1),
        };
        self.set_center_focus(Some(ids[next]));
    }

    /// Focuses the newest card or the oldest one.
    fn focus_center_edge(&mut self, newest: bool) {
        let ids = self.center_ids();
        let focus = if newest { ids.first() } else { ids.last() };
        if let Some(id) = focus.copied() {
            self.set_center_focus(Some(id));
        }
    }

    /// Invokes the focused card's default action, which is what pressing the card itself does.
    fn activate_center_focus(&mut self) {
        let Some(id) = self.center_focus else {
            return;
        };
        self.apply_center_intent(CenterIntent::InvokeAction {
            id,
            key: DEFAULT_ACTION.to_owned(),
        });
    }

    /// Deletes the focused card, and moves the keyboard to whatever takes its place.
    ///
    /// To the card that slides up into the same position rather than to the one after it: the
    /// user is looking at a spot on screen, and holding delete should clear the list from there
    /// rather than skip every second entry.
    fn dismiss_center_focus(&mut self) {
        let Some(id) = self.center_focus else {
            return;
        };
        let ids = self.center_ids();
        let successor = self.focused_index(&ids).and_then(|index| {
            ids.get(index + 1)
                .or_else(|| index.checked_sub(1).and_then(|previous| ids.get(previous)))
                .copied()
        });
        self.apply_center_intent(CenterIntent::Dismiss(id));
        self.set_center_focus(successor);
    }

    /// Every card in the center, in the order they are drawn.
    ///
    /// Identities rather than records: navigation only needs to know what comes after what, and
    /// building records means measuring every body against the font.
    fn center_ids(&self) -> Vec<NotificationId> {
        self.state.history().iter().map(|entry| entry.id).collect()
    }

    /// Where the focused record sits in the list, if it is still in it.
    fn focused_index(&self, ids: &[NotificationId]) -> Option<usize> {
        let focus = self.center_focus?;
        ids.iter().position(|id| *id == focus)
    }

    /// The first card intersecting the current offset, used when keyboard focus starts.
    fn first_visible_center_index(&mut self) -> usize {
        let ages = card_ages(&self.state, wall_clock_seconds());
        let bodies = card_bodies(&self.state);
        let lines = self
            .measured
            .body_lines(self.center.renderer.as_mut(), &bodies);
        let records = card_records(
            &self.state,
            Measured {
                ages: &ages,
                lines: &lines,
                action_widths: &self.center_action_widths,
                actions: &self.center_actions,
                ..Measured::default()
            },
            &self.expanded,
            self.center_focus,
        );
        CenterLayout::new()
            .rows(&records, self.center_scroll_offset)
            .first()
            .map_or(0, |row| row.index)
    }

    /// Sets the focus and scrolls the list the least it can to show it.
    fn set_center_focus(&mut self, id: Option<NotificationId>) {
        self.center_focus = id;
        let ages = card_ages(&self.state, wall_clock_seconds());
        let bodies = card_bodies(&self.state);
        let lines = self
            .measured
            .body_lines(self.center.renderer.as_mut(), &bodies);
        let records = card_records(
            &self.state,
            Measured {
                ages: &ages,
                lines: &lines,
                action_widths: &self.center_action_widths,
                actions: &self.center_actions,
                ..Measured::default()
            },
            &self.expanded,
            self.center_focus,
        );
        let layout = CenterLayout::new();
        self.center_scroll_offset = center_offset_for_focus(
            layout,
            self.center_scroll_offset,
            &records,
            self.center_focus,
        );
        drop(records);
        self.center.pacing.mark_dirty();
        self.try_render();
    }

    fn drain_icons(&mut self) {
        let Some(icons) = self.icons.as_ref() else {
            return;
        };
        for decoded in icons.drain() {
            let key = decoded.request.key.clone();
            self.icon_cache
                .complete_request(&key, decoded.request.generation);
            match decoded.pixels {
                Ok(pixels) => {
                    self.icon_cache.insert_pixels(key, pixels);
                }
                Err(_) => self.icon_cache.insert_failure(key),
            }
        }
        self.toasts.mark_all_dirty();
        self.center.pacing.mark_dirty();
    }

    /// Restricts one toast column's input to the cards it draws. Empty space stays click-through,
    /// and the default infinite region would swallow input across the whole column.
    fn apply_toast_input_region_for(&mut self, index: usize, measured: Measured<'_>) {
        let Some(toast) = self.toasts.toasts().get(index) else {
            return;
        };
        if toast.surface.surface.is_null() || self.compositor.is_null() {
            return;
        }
        let region = ToastStack::new(self.state.visible_capacity()).input_region(&toast_records(
            &self.state,
            self.departures.leaving(),
            measured,
        ));
        let Some(surface) = self
            .toasts
            .toasts()
            .get(index)
            .map(|toast| toast.surface.surface)
        else {
            return;
        };
        // SAFETY: the compositor and surface are live, and the region is destroyed after the
        // compositor has copied it.
        unsafe {
            let handle = compositor_create_region(self.compositor);
            if handle.is_null() {
                return;
            }
            for rect in region {
                region_add(
                    handle,
                    rect.x as i32,
                    rect.y as i32,
                    rect.width as i32,
                    rect.height as i32,
                );
            }
            surface_set_input_region(surface, handle);
            region_destroy(handle);
        }
    }

    /// Resolves hover for whichever surface the pointer is over. Called from `pointer_frame`,
    /// the same coalescing point this file already uses for scroll — never from raw motion.
    fn resolve_hover(&mut self) {
        let (x, y) = self.pointer_position;
        match self.pointer_focus {
            PointerFocus::Toast(surface) => self.resolve_toast_hover(surface, x, y),
            PointerFocus::Center => self.resolve_center_hover(x, y),
            PointerFocus::Bar(surface) => self.resolve_bar_hover(surface, x, y),
            PointerFocus::Prompt => self.resolve_prompt_hover(x, y),
            PointerFocus::None => {}
        }
    }

    /// Tests hover against `toast_body_lines`, the metrics of the last thing actually painted,
    /// rather than re-shaping every visible body's text on a motion event. Resolved against the
    /// surface fresh, rather than trusting a cached index, so a toast that appeared or
    /// disappeared in between cannot redirect this to the wrong column.
    fn resolve_toast_hover(&mut self, surface: *mut wl_surface, x: f32, y: f32) {
        if self.toasts.find_surface(surface).is_none() || self.toasts.measuring_renderer().is_none()
        {
            return;
        }
        let now = self.now();
        let arrivals = self.resolved_toast_arrivals(now);
        let openings = self.resolved_toast_openings(now);
        let ages = toast_ages(&self.state, wall_clock_seconds());
        let measured = Measured {
            ages: &ages,
            lines: &self.toast_body_lines,
            action_widths: &self.toast_action_widths,
            actions: &self.toast_actions,
            arrivals: &arrivals,
            openings: &openings,
            expanded: self.toast_expanded,
            now,
            ..Measured::default()
        };
        let records = toast_records(&self.state, self.departures.leaving(), measured);
        let stack = ToastStack::new(self.state.visible_capacity());
        let hover = refined_toast_hover(
            stack,
            stack.hover(x, y, &records),
            &records,
            &self.toast_body_geometry,
            x,
            y,
        );
        let hovered = stack
            .card_at(x, y, &records)
            .and_then(|index| self.lifecycle_for_toast(index));
        drop(records);
        let visual_changed = self.adopt_toast_hover(hover, hovered, now);
        if !visual_changed {
            return;
        }
        self.toasts.mark_all_dirty();
        self.try_render();
    }

    /// Re-resolves hover for the column about to be painted, from the last pointer position the
    /// seat delivered. Only the column that actually holds pointer focus: the pointer is over one
    /// surface at a time, and a repaint of any other instance must never move hover or the pause
    /// it owns. The stored position is only current while that focus stands, so this must stay
    /// the single place a paint is allowed to resolve hover.
    fn resolve_toast_hover_for_frame(&mut self, target: *mut wl_surface, measured: Measured<'_>) {
        if self.pointer_focus != PointerFocus::Toast(target) {
            return;
        }
        let (x, y) = self.pointer_position;
        // This frame already owes a render. Updating hover here changes the scene below and
        // deliberately does not request another frame or recurse through `try_render`.
        self.update_toast_hover(target, x, y, measured);
    }

    /// Resolves one frame's geometry to visual hover and a generation-bearing pause owner.
    fn update_toast_hover(
        &mut self,
        surface: *mut wl_surface,
        x: f32,
        y: f32,
        measured: Measured<'_>,
    ) -> bool {
        if self.toasts.find_surface(surface).is_none() {
            return false;
        }
        let records = toast_records(&self.state, self.departures.leaving(), measured);
        let stack = ToastStack::new(self.state.visible_capacity());
        let hover = refined_toast_hover(
            stack,
            stack.hover(x, y, &records),
            &records,
            &self.toast_body_geometry,
            x,
            y,
        );
        // The index exists only while resolving this exact geometry. What survives the frame is
        // the lifecycle token, so replacement and reflow cannot redirect pause ownership.
        let hovered = stack
            .card_at(x, y, &records)
            .and_then(|index| self.lifecycle_for_toast(index));
        drop(records);
        self.adopt_toast_hover(hover, hovered, measured.now)
    }

    /// Applies one resolved hover transition. Resume and pause use the same monotonic instant.
    ///
    /// Hover is one of the two reasons a countdown is held, so it records who is under the
    /// pointer and lets [`Self::apply_toast_expiry_pause`] decide what that means: hovering away
    /// from an opened card must not resume a record the expansion still holds.
    fn adopt_toast_hover(
        &mut self,
        hover: Option<(usize, CardZone)>,
        hovered: Option<LifecycleToken>,
        now: Duration,
    ) -> bool {
        self.toast_hovered = hovered;
        self.apply_toast_expiry_pause(now);
        if self.toast_hover == hover {
            return false;
        }
        self.toast_hover = hover;
        self.apply_cursor_shape(cursor_shape_for_card_hover(hover.map(|(_, zone)| zone)));
        true
    }

    /// The notification at one place in the drawn column.
    ///
    /// Resolved through the column's own order rather than through the visible list, because a
    /// toast on its way out still occupies a place. Counting only the visible ones would hand a
    /// press meant for the card under the pointer to the one above it, for as long as anything
    /// was leaving.
    fn lifecycle_for_toast(&self, index: usize) -> Option<LifecycleToken> {
        toast_tokens(&self.state, self.departures.leaving())
            .get(index)
            .copied()
            .flatten()
    }

    /// Tests hover against `center_body_lines`, for the same reason [`Self::resolve_toast_hover`]
    /// tests against `toast_body_lines`.
    fn resolve_center_hover(&mut self, x: f32, y: f32) {
        if self.center.renderer.is_none() {
            return;
        }
        let ages = card_ages(&self.state, wall_clock_seconds());
        let records = card_records(
            &self.state,
            Measured {
                ages: &ages,
                lines: &self.center_body_lines,
                action_widths: &self.center_action_widths,
                actions: &self.center_actions,
                ..Measured::default()
            },
            &self.expanded,
            self.center_focus,
        );
        let layout = CenterLayout::new();
        let hover = refined_center_hover(
            layout,
            layout.hover(x, y, &records, self.center_scroll_offset),
            &records,
            &self.center_body_geometry,
            self.center_scroll_offset,
            x,
            y,
        );
        drop(records);
        if self.center_hover == hover {
            return;
        }
        self.center_hover = hover;
        self.apply_cursor_shape(cursor_shape_for_center_hover(hover));
        self.center.pacing.mark_dirty();
        self.try_render();
    }

    /// Clears every surface's hover state and resets the cursor. Nothing is under the pointer
    /// anywhere once it has left every surface this runtime owns.
    ///
    /// Focus goes first, before anything below can repaint. The stored pointer position is only
    /// current while focus stands, and this call repaints the toast column — a paint that still
    /// saw toast focus would re-resolve hover from the position the pointer has just left and
    /// re-arm both the highlight and the expiry pause this is ending. Nothing would then undo it:
    /// a paused record owes no frames, so the column would keep the last hovered paint on screen
    /// and never expire. [`Self::release_pointer`] orders the same two steps the same way.
    fn clear_hover(&mut self) {
        self.pointer_focus = PointerFocus::None;
        let toast_changed = self.abandon_toast_hover();
        let center_changed = self.center_hover.take().is_some();
        let previous_bar = self.bars.hovered_output();
        let bar_changed = self.bars.set_hover(None);
        if !toast_changed && !center_changed && !bar_changed {
            return;
        }
        if toast_changed {
            self.toasts.mark_all_dirty();
        }
        if center_changed {
            self.center.pacing.mark_dirty();
        }
        if bar_changed {
            if let Some(output) = previous_bar {
                self.bars.mark_output_dirty(output);
            } else {
                self.bars.mark_all_dirty();
            }
        }
        self.apply_cursor_shape(WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT);
        self.try_render();
    }

    /// Takes the current toast hover and resumes whatever it was pausing. Every place that can
    /// make the toast surface stop tracking hover — losing pointer focus, losing the pointer
    /// capability, or tearing down presentation — must go through this, or a paused record can
    /// become permanently un-expirable once nothing is left to resolve it back to a lifecycle.
    fn abandon_toast_hover(&mut self) -> bool {
        let had_visual = self.toast_hover.take().is_some();
        self.toast_hovered = None;
        let now = self.now();
        // Only what hover was holding: a card the user opened stays open and keeps its countdown
        // held, because the pointer leaving is not an answer to the control they pressed.
        let released = self.apply_toast_expiry_pause(now);
        had_visual || released
    }

    /// Re-resolves toast hover against current records at the same pointer position. Needed
    /// after any mutation that can shift `visible_toasts()` — a dismiss, an expiry, an invoked
    /// action — since content moving under a stationary pointer produces no new motion event to
    /// trigger the ordinary [`Self::resolve_toast_hover`] path on its own.
    fn reconcile_toast_hover(&mut self) {
        if let PointerFocus::Toast(surface) = self.pointer_focus {
            let (x, y) = self.pointer_position;
            self.resolve_toast_hover(surface, x, y);
        }
    }

    /// Resolves a press on a toast card. Its dismiss control ends a presentation rather than
    /// deleting a record, which is the one place the two hosts differ in effect. Resolved against
    /// the surface fresh, rather than trusting a cached index, so a toast that appeared or
    /// disappeared in between cannot redirect this to the wrong column.
    fn press_toast(&mut self, surface: *mut wl_surface, x: f32, y: f32) {
        if self.toasts.find_surface(surface).is_none() {
            return;
        }
        let now = self.now();
        let arrivals = self.resolved_toast_arrivals(now);
        let openings = self.resolved_toast_openings(now);
        let ages = toast_ages(&self.state, wall_clock_seconds());
        let lines = self.measured_toast_lines();
        let records = toast_records(
            &self.state,
            self.departures.leaving(),
            Measured {
                ages: &ages,
                lines: &lines,
                action_widths: &self.toast_action_widths,
                actions: &self.toast_actions,
                arrivals: &arrivals,
                openings: &openings,
                expanded: self.toast_expanded,
                now,
                ..Measured::default()
            },
        );
        let hit = ToastStack::new(self.state.visible_capacity()).hit(x, y, &records);
        drop(records);
        let Some((index, intent)) = hit else {
            return;
        };
        let Some(lifecycle) = self.lifecycle_for_toast(index) else {
            return;
        };
        let effects = match intent {
            CardIntent::ToggleExpanded => {
                self.toggle_toast_expansion(lifecycle);
                // Nothing leaves the shell for an opened card: it changes what this column draws
                // and which record holds the countdown, and no sender is told about either. The
                // surface is untouched — it is already allocated for one opened card.
                Vec::new()
            }
            CardIntent::Dismiss => {
                self.state
                    .close(lifecycle, CloseReason::Dismissed, self.now())
                    .effects
            }
            CardIntent::InvokeAction { key } => {
                if let Some(action) = FileAction::parse(&key) {
                    self.open_record_file(lifecycle.id, action);
                    return;
                }
                self.state
                    .invoke_action(lifecycle, &key, self.now())
                    .effects
            }
            CardIntent::PressBody {
                x,
                y,
                maximum_lines,
            } => match self.resolve_toast_body(lifecycle, x, y, maximum_lines) {
                ResolvedBodyActivation::Link(target) => {
                    open_target(&target);
                    return;
                }
                ResolvedBodyActivation::DefaultAction => {
                    self.state
                        .invoke_action(lifecycle, DEFAULT_ACTION, self.now())
                        .effects
                }
                ResolvedBodyActivation::Inert => return,
            },
        };
        self.deliver_effects(effects);
        self.toasts.mark_all_dirty();
        self.center.pacing.mark_dirty();
        self.reconcile_toast_hover();
        self.try_render();
    }

    fn resolve_toast_body(
        &mut self,
        lifecycle: LifecycleToken,
        x: f32,
        y: f32,
        maximum_lines: u16,
    ) -> ResolvedBodyActivation {
        let Some(record) = self
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
        else {
            return ResolvedBodyActivation::Inert;
        };
        let has_default_action = record
            .actions
            .iter()
            .any(|action| action.key == DEFAULT_ACTION);
        let Some(renderer) = self.toasts.measuring_renderer() else {
            return if has_default_action {
                ResolvedBodyActivation::DefaultAction
            } else {
                ResolvedBodyActivation::Inert
            };
        };
        let Ok(geometry) =
            renderer.constrained_text_geometry(body_text(&record.body, maximum_lines))
        else {
            return if has_default_action {
                ResolvedBodyActivation::DefaultAction
            } else {
                ResolvedBodyActivation::Inert
            };
        };
        resolved_body_activation(&record.body_links, &geometry, x, y, has_default_action)
    }

    /// Resolves a press inside the center. A press that hits nothing is inert.
    fn press_center(&mut self, x: f32, y: f32) {
        let ages = card_ages(&self.state, wall_clock_seconds());
        let bodies = card_bodies(&self.state);
        let lines = self
            .measured
            .body_lines(self.center.renderer.as_mut(), &bodies);
        let records = card_records(
            &self.state,
            Measured {
                ages: &ages,
                lines: &lines,
                action_widths: &self.center_action_widths,
                actions: &self.center_actions,
                ..Measured::default()
            },
            &self.expanded,
            self.center_focus,
        );
        let intent = CenterLayout::new().hit(x, y, &records, self.center_scroll_offset);
        drop(records);
        if let Some(intent) = intent {
            self.apply_center_intent(intent);
        }
    }

    fn apply_center_intent(&mut self, intent: CenterIntent) {
        let layout = CenterLayout::new();
        match intent {
            CenterIntent::ToggleDoNotDisturb => {
                let enabled = !self.state.dnd_enabled();
                self.state.set_dnd_enabled(enabled, self.now());
                // DND changes toast admission, so every toast column is stale too.
                self.toasts.mark_all_dirty();
            }
            CenterIntent::ClearHistory => {
                self.state.clear_history();
                self.center_scroll_offset = 0.0;
                self.expanded.clear();
                self.center_focus = None;
            }
            CenterIntent::Dismiss(id) => {
                let ids = self.center_ids();
                let successor = self.focused_index(&ids).and_then(|index| {
                    ids.get(index + 1)
                        .or_else(|| index.checked_sub(1).and_then(|previous| ids.get(previous)))
                        .copied()
                });
                self.state.dismiss_history(id);
                // A notification that is gone cannot be open. Without this the set would keep one
                // entry per card ever expanded, for as long as the shell runs.
                self.expanded.remove(&id);
                // And it cannot hold the keyboard. Left pointing at a deleted record, the next
                // Enter would invoke an action on a notification the user threw away.
                if self.center_focus == Some(id) {
                    self.center_focus = successor;
                }
                // Deleting the record must also end its presentation: a card the user deleted
                // cannot keep sitting on screen as a toast.
                if let Some(lifecycle) = self.lifecycle_for(id.get()) {
                    let outcome = self
                        .state
                        .close(lifecycle, CloseReason::Dismissed, self.now());
                    self.deliver_effects(outcome.effects);
                    self.toasts.mark_all_dirty();
                }
                // Clearing shortens the list, so a scroll offset that pointed past its new end
                // has to come back before the next frame reads it.
                let ages = card_ages(&self.state, wall_clock_seconds());
                let bodies = card_bodies(&self.state);
                let lines = self
                    .measured
                    .body_lines(self.center.renderer.as_mut(), &bodies);
                let remaining = card_records(
                    &self.state,
                    Measured {
                        ages: &ages,
                        lines: &lines,
                        action_widths: &self.center_action_widths,
                        actions: &self.center_actions,
                        ..Measured::default()
                    },
                    &self.expanded,
                    self.center_focus,
                );
                self.center_scroll_offset = center_offset_for_focus(
                    layout,
                    self.center_scroll_offset,
                    &remaining,
                    self.center_focus,
                );
            }
            CenterIntent::ToggleExpanded(id) => {
                if !self.expanded.remove(&id) {
                    self.expanded.insert(id);
                }
                // Restarted from now rather than reversed from where it was: pressing the
                // control twice quickly is two decisions, and the second one is the answer.
                self.center_openings.insert(id, self.now());
                // History also evicts its oldest silently, which reaches no handler. Pruning
                // against what history actually holds is what bounds this set by history's own
                // cap rather than by how many cards were ever opened.
                let live: HashSet<NotificationId> =
                    self.state.history().iter().map(|entry| entry.id).collect();
                self.expanded.retain(|id| live.contains(id));
                // The card changed height, so every row below it moved and the offset that was
                // valid a moment ago may now point past the end.
                let ages = card_ages(&self.state, wall_clock_seconds());
                let bodies = card_bodies(&self.state);
                let lines = self
                    .measured
                    .body_lines(self.center.renderer.as_mut(), &bodies);
                let records = card_records(
                    &self.state,
                    Measured {
                        ages: &ages,
                        lines: &lines,
                        action_widths: &self.center_action_widths,
                        actions: &self.center_actions,
                        ..Measured::default()
                    },
                    &self.expanded,
                    self.center_focus,
                );
                self.center_scroll_offset = center_offset_for_focus(
                    layout,
                    self.center_scroll_offset,
                    &records,
                    self.center_focus,
                );
            }
            CenterIntent::PressBody {
                index,
                x,
                y,
                maximum_lines,
            } => {
                let Some(record) = self.state.history().get(index) else {
                    return;
                };
                let id = record.id;
                match self.resolve_center_body(index, x, y, maximum_lines) {
                    ResolvedBodyActivation::Link(target) => {
                        open_target(&target);
                        return;
                    }
                    ResolvedBodyActivation::DefaultAction => {
                        return self.apply_center_intent(CenterIntent::InvokeAction {
                            id,
                            key: DEFAULT_ACTION.to_owned(),
                        });
                    }
                    ResolvedBodyActivation::Inert => return,
                }
            }
            // A history entry whose record already closed or expired has nothing to invoke.
            CenterIntent::InvokeAction { id, key } => {
                // Before the live-record check, because this is the whole point: the sender is
                // long gone and the file it wrote is still there.
                if let Some(action) = FileAction::parse(&key) {
                    self.open_record_file(id, action);
                    return;
                }
                let Some(lifecycle) = self.lifecycle_for(id.get()) else {
                    return;
                };
                let outcome = self.state.invoke_action(lifecycle, &key, self.now());
                self.deliver_effects(outcome.effects);
                self.toasts.mark_all_dirty();
            }
        }
        self.center.pacing.mark_dirty();
        self.history_dirty = true;
        // A dismiss or invoked action from the center can remove a record that also happens to
        // be the currently-hovered toast, even though the press itself landed elsewhere.
        self.reconcile_toast_hover();
        if self.pointer_focus == PointerFocus::Center {
            let (x, y) = self.pointer_position;
            self.resolve_center_hover(x, y);
        }
        self.try_render();
    }

    /// Resolves a center body press to a visible link, then to the card's default action.
    ///
    /// The line is shaped under the same constraint it is drawn with, so the byte the pointer
    /// lands on is the byte the user sees. A miss falls through to `default` only while the record
    /// remains actionable.
    fn resolve_center_body(
        &mut self,
        index: usize,
        x: f32,
        y: f32,
        maximum_lines: u16,
    ) -> ResolvedBodyActivation {
        let Some(record) = self.state.history().get(index) else {
            return ResolvedBodyActivation::Inert;
        };
        let has_default_action = self.lifecycle_for(record.id.get()).is_some()
            && record
                .actions
                .iter()
                .any(|action| action.key == DEFAULT_ACTION);
        let Some(renderer) = self.center.renderer.as_mut() else {
            return if has_default_action {
                ResolvedBodyActivation::DefaultAction
            } else {
                ResolvedBodyActivation::Inert
            };
        };
        let Ok(geometry) =
            renderer.constrained_text_geometry(body_text(&record.body, maximum_lines))
        else {
            return if has_default_action {
                ResolvedBodyActivation::DefaultAction
            } else {
                ResolvedBodyActivation::Inert
            };
        };
        resolved_body_activation(&record.body_links, &geometry, x, y, has_default_action)
    }

    fn scroll_center(&mut self, delta_rows: i32) {
        let ages = card_ages(&self.state, wall_clock_seconds());
        let bodies = card_bodies(&self.state);
        let lines = self
            .measured
            .body_lines(self.center.renderer.as_mut(), &bodies);
        let records = card_records(
            &self.state,
            Measured {
                ages: &ages,
                lines: &lines,
                action_widths: &self.center_action_widths,
                actions: &self.center_actions,
                ..Measured::default()
            },
            &self.expanded,
            self.center_focus,
        );
        let next = CenterLayout::new().scroll_by(self.center_scroll_offset, delta_rows, &records);
        if next == self.center_scroll_offset {
            return;
        }
        self.center_scroll_offset = next;
        self.center.pacing.mark_dirty();
        if self.pointer_focus == PointerFocus::Center {
            let (x, y) = self.pointer_position;
            self.resolve_center_hover(x, y);
        }
        self.try_render();
    }

    fn apply_axis_steps(&mut self, steps: i32) {
        if steps == 0 {
            return;
        }
        match self.pointer_focus {
            PointerFocus::Center => self.scroll_center(steps),
            // Up raises. Wayland reports downward motion as positive, opposite to a level.
            PointerFocus::Bar(surface) => self.scroll_bar_module(surface, steps.saturating_neg()),
            _ => {}
        }
    }

    /// Creates or tears down the center surface to match the authoritative open state.
    fn resolve_center(&mut self) {
        if !self.state.center_open() {
            self.destroy_center();
            return;
        }
        if !self.center.surface.is_null()
            || self.presentation_disabled
            || self.display.is_null()
            || self.compositor.is_null()
            || self.compositor_version < 3
            || self.layer_shell.is_null()
        {
            return;
        }
        // Resolved once per open session: this whole function returns early above the moment
        // `self.center.surface` exists, so a target chosen here holds until the center closes
        // and reopens, without needing a separate sticky flag the way the toast once did.
        self.target =
            match resolve_target(&self.outputs, self.hypr_json.as_deref(), self.center_origin) {
                TargetResolution::Pressed(name) | TargetResolution::Focused(name) => Some(name),
                TargetResolution::Fallback(name) => {
                    self.log.state(
                        "notifications.output",
                        "no focused monitor reported; falling back to the first named output",
                    );
                    Some(name)
                }
                TargetResolution::Unavailable => None,
            };
        let Some((global, scale)) = self.target.as_deref().and_then(|target| {
            self.outputs
                .iter()
                .find(|output| output.name == target)
                .map(|output| (output.global, output.scale))
        }) else {
            return;
        };
        self.center.scale = SurfaceScale::Integer(scale.max(1));
        let output = self.output_proxy(global);
        // SAFETY: compositor, layer shell and target output are live proxies.
        unsafe {
            self.center.surface = compositor_create_surface(self.compositor);
            if self.center.surface.is_null() {
                return;
            }
            self.center.layer = layer_shell_get_surface(
                self.layer_shell,
                self.center.surface,
                output,
                CENTER_LAYER,
                self.layer_shell_version,
            );
            let data = (self as *mut Self).cast();
            let listener = &self.layer_listener;
            if self.center.layer.is_null()
                || add_listener(self.center.layer.cast(), listener, data).is_err()
            {
                self.destroy_center();
                return;
            }
            layer_set_size(self.center.layer, CENTER_WIDTH, CENTER_HEIGHT);
            layer_set_anchor(self.center.layer, CENTER_ANCHOR);
            layer_set_margin(
                self.center.layer,
                self.center_margin_from_the_bar(),
                self.center_margin_from_the_far_edge(),
                0,
                0,
            );
            layer_set_exclusive_zone(self.center.layer, 0);
            layer_set_keyboard_interactivity(self.center.layer, self.center_keyboard_mode());
            surface_set_buffer_scale(self.center.surface, self.center.scale.buffer_scale());
            surface_commit(self.center.surface);
        }
        self.sync_focus_grab();
    }

    /// Which surface owns input right now, or none.
    ///
    /// A pairing question outranks the panel it opens over. That is not a preference: the control
    /// center is a separate process on the same layer and it is a modal, so it holds a focus grab
    /// of its own — and a grab routes every press to what it names and nothing to anyone else. A
    /// question drawn over that reads as being underneath, because its input is.
    ///
    /// The notification center keeps it otherwise, which is the rule this started as: a press
    /// anywhere else dismisses the center instead of reaching whatever is beneath it.
    fn focus_grab_surface(&self) -> *mut wl_surface {
        if !self.prompt.surface.is_null() && self.pairing.pending().is_some() {
            return self.prompt.surface;
        }
        self.center.surface
    }

    /// Points the grab at whichever surface owns input, taking or dropping one as that changes.
    fn sync_focus_grab(&mut self) {
        let wanted = self.focus_grab_surface();
        if wanted == self.focus_grabbed {
            return;
        }
        // Dropped and retaken rather than amended: the protocol has no way to narrow a grab to
        // fewer surfaces, and a grab still naming the panel would keep the panel's presses.
        self.release_focus_grab();
        if wanted.is_null() || self.focus_grab_manager.is_null() {
            return;
        }
        if self.uses_synthetic_proxies() {
            self.focus_grabbed = wanted;
            return;
        }
        // SAFETY: the manager and the chosen surface are live proxies owned by this runtime.
        unsafe {
            self.focus_grab = focus_grab_create(self.focus_grab_manager);
            if self.focus_grab.is_null() {
                return;
            }
            let data = (self as *mut Self).cast();
            let listener = &self.focus_grab_listener;
            if add_listener(self.focus_grab.cast(), listener, data).is_err() {
                focus_grab_destroy(self.focus_grab);
                self.focus_grab = ptr::null_mut();
                return;
            }
            focus_grab_add_surface(self.focus_grab, wanted);
            focus_grab_commit(self.focus_grab);
        }
        self.focus_grabbed = wanted;
    }

    /// Lets go of the focus-grab protocol when the compositor withdraws it.
    ///
    /// Feature-local: a panel loses the click outside it that closes it, and nothing this runtime
    /// draws. The grab goes first — a grab outlives the manager that made it, and one left behind
    /// would keep swallowing clicks with nothing able to release it.
    ///
    /// The registry name is forgotten with the proxy. It is what the removal branch matches on,
    /// so a stale one would answer for whatever global the compositor hands that number to next.
    fn release_focus_grab_manager(&mut self) {
        self.release_focus_grab();
        let manager = std::mem::replace(&mut self.focus_grab_manager, ptr::null_mut());
        self.focus_grab_manager_global = None;
        if self.uses_synthetic_proxies() {
            return;
        }
        // SAFETY: this global's proxy is being destroyed because the compositor removed it.
        unsafe { proxy_destroy(manager.cast()) };
    }

    fn release_focus_grab(&mut self) {
        self.focus_grabbed = ptr::null_mut();
        let grab = std::mem::replace(&mut self.focus_grab, ptr::null_mut());
        if self.uses_synthetic_proxies() {
            return;
        }
        // SAFETY: the runtime owns this grab.
        unsafe { focus_grab_destroy(grab) };
    }

    fn output_proxy(&self, global: u32) -> *mut wl_output {
        self.outputs
            .iter()
            .find(|output| output.global == global)
            .map(|output| output.proxy)
            .unwrap_or(ptr::null_mut())
    }

    /// Adopts a bound output before its listener begins filling in coherent metadata.
    fn register_output(&mut self, global: u32, proxy: *mut wl_output) {
        self.outputs.push(NamedOutput {
            global,
            proxy,
            name: String::new(),
            scale: 1,
            height: 0,
        });
    }

    /// Removes one registry output and every presentation object tied to its global.
    fn remove_output(&mut self, global: u32) {
        // An output that left owes no retry; the entry would otherwise outlive it, and a global
        // is never reused within a connection so it could never be met again.
        self.bar_retries.remove(&global);
        if let Some(index) = self
            .outputs
            .iter()
            .position(|output| output.global == global)
        {
            let output = self.outputs.remove(index);
            if !self.uses_synthetic_proxies() {
                // SAFETY: this output proxy was removed from the registry and is locally owned.
                unsafe { proxy_destroy(output.proxy.cast()) };
            }
        }
        if self
            .target
            .as_ref()
            .is_some_and(|target| !self.outputs.iter().any(|output| &output.name == target))
        {
            self.destroy_center();
            self.target = None;
        }
        self.destroy_toast(global);
        self.destroy_bar(global);
        self.resolve_presentation();
    }

    fn try_render(&mut self) {
        // Timed per surface and accumulated across the turn, because this is called from
        // wherever something decided a frame was owed — usually a frame callback inside the
        // Wayland dispatch, but not only there. Charging it to the stretch it happened in is
        // what keeps a breakdown's clauses adding up to the turn.
        let mut mark = Instant::now();
        // First, because it is behind everything: a background that drew after the surfaces in
        // front of it would still be correct, and putting it last would read as if it were.
        self.render_wallpapers();
        mark = self.note_render(0, mark);
        self.render_toasts();
        mark = self.note_render(1, mark);
        self.render_prompt();
        mark = self.note_render(2, mark);
        self.render_center();
        mark = self.note_render(3, mark);
        self.render_bars();
        self.note_render(4, mark);
    }

    /// Closes one stretch of the turn, charging it the wall time it took minus whatever of that
    /// was spent rendering.
    ///
    /// The discount is what makes the clauses add up. Rendering happens inside whichever stretch
    /// asked for it — nearly always the Wayland dispatch answering a frame callback — so leaving
    /// it in would have that stretch swallow the very thing a reader is trying to find, and
    /// naming it separately as well would count it twice.
    /// The moment is passed in rather than read here, so a test can hold a stretch open for a
    /// known length and check what it was charged. Read from the clock at every call site, which
    /// is the only place that has one.
    fn note_phase(
        &self,
        name: &'static str,
        phases: &mut Vec<(&'static str, Duration)>,
        mark: &mut Instant,
        rendered: &mut Duration,
        now: Instant,
    ) {
        let drawing = self.render_elapsed.saturating_sub(*rendered);
        phases.push((
            name,
            now.saturating_duration_since(*mark).saturating_sub(drawing),
        ));
        *mark = now;
        *rendered = self.render_elapsed;
    }

    /// Adds what each surface cost, for the stretches to have been discounted against.
    ///
    /// Surfaces that drew nothing are left out rather than named at zero: a breakdown is read to
    /// find where the time went, and four clauses saying nowhere is four clauses of nothing.
    fn push_render_phases(&self, phases: &mut Vec<(&'static str, Duration)>) {
        for (target, spent) in RENDER_TARGETS.iter().zip(self.render_cost) {
            if !spent.is_zero() {
                phases.push((target, spent));
            }
        }
    }

    /// Charges one surface's pass to this turn and hands back the moment it ended.
    fn note_render(&mut self, target: usize, mark: Instant) -> Instant {
        let now = Instant::now();
        let spent = now.saturating_duration_since(mark);
        self.render_cost[target] = self.render_cost[target].saturating_add(spent);
        self.render_elapsed = self.render_elapsed.saturating_add(spent);
        now
    }

    /// Draws the open pairing question.
    ///
    /// A surface that cannot be drawn takes the question down with it and refuses the pairing:
    /// leaving a device waiting on an answer nobody can be shown is worse than telling it no.
    fn render_prompt(&mut self) {
        let now = self.now();
        if self.pairing.pending().is_none() {
            return;
        }
        let data = (self as *mut Self).cast();
        // SAFETY: the display owns this surface and the runtime outlives its frame listener.
        let (width, height) = match unsafe {
            prepare_frame(
                &mut self.prompt,
                &mut self.egl,
                self.display,
                &self.frame_listener,
                data,
                now,
            )
        } {
            FramePrep::Skip => return,
            FramePrep::RendererLost => {
                self.fail_pairing("the pairing question could not be drawn");
                return;
            }
            FramePrep::Ready { width, height } => (width, height),
        };
        let Some(request) = self.pairing.pending() else {
            return;
        };
        let scratch = PromptStrings::in_language(
            request,
            self.pairing_typed.text(),
            self.pairing_typed.cursor(),
            self.session_config.language(),
        );
        // The layout a press is tested against, not one measured from this frame's buffer: the
        // pair the renderer is handed is in device pixels and the scene is scaled on the way out,
        // so laying out from it would place the answers where nobody is pressing.
        let Some(layout) = self.prompt_layout() else {
            return;
        };
        let composed = prompt::compose(
            layout,
            self.prompt_hover,
            self.prompt.scale.factor(),
            &self.theme.palette,
            &scratch,
        );
        let scene = RenderScene {
            shapes: &composed.shapes,
            text: &composed.text,
            icon_glyphs: &[],
            icons: &[],
            images: &[],
            editor_clip: None,
            confined_text: &[],
            underlays: &[],
            clipped_text: &[],
            scissored_text: &[],
            editor_overlays: &[],
            overlays: &[],
        };
        // SAFETY: the prompt renderer and surface were prepared for exactly this frame.
        let result = unsafe {
            self.prompt
                .renderer
                .as_mut()
                .expect("renderer exists")
                .render(self.prompt.surface, width, height, scene)
        };
        if result.is_ok() {
            self.prompt.pacing.mark_render_succeeded();
        } else {
            self.fail_pairing("the pairing question could not be drawn");
        }
    }

    /// Refuses the open question because it cannot be shown.
    ///
    /// Refused rather than dropped. A device left waiting on an answer nobody can be shown holds
    /// its connection open until BlueZ gives up; told no, it stops.
    fn fail_pairing(&mut self, reason: &str) {
        self.log.error("bluetooth.agent", reason);
        self.answer_pairing(PairingAnswer::Reject);
    }

    /// The hover a given toast instance should visually show. Only the instance the pointer is
    /// physically over highlights its card; pause/resume of its expiry stays driven by the
    /// global `toast_expiry_pause` regardless — this only scopes the *visual* highlight so it does
    /// not bleed onto every duplicate column across every monitor.
    fn hover_for(&self, index: usize) -> Option<(usize, CardZone)> {
        let PointerFocus::Toast(surface) = self.pointer_focus else {
            return None;
        };
        let toast = self.toasts.toasts().get(index)?;
        if toast.surface.surface != surface {
            return None;
        }
        self.toast_hover
    }

    fn render_toasts(&mut self) {
        let language = self.session_config.language();
        let ages = toast_ages_in(&self.state, wall_clock_seconds(), language);
        let names = toast_names(&self.state);
        // A toast is a live record by definition, so its sender's actions stand — and a record
        // that named a file offers to open it beside them.
        let actions: Vec<_> = toast_files(&self.state)
            .into_iter()
            .map(|(sender, file)| card_actions_in(sender, file, true, language))
            .collect();
        let labels = action_labels_of(&actions);
        let widths = self
            .measured
            .name_widths(self.toasts.measuring_renderer(), &names);
        let lines = self.measured_toast_lines();
        let action_widths = action_label_widths(self.toasts.measuring_renderer(), &labels);
        // Hover resolution tests against exactly what this paint measured, so it never needs to
        // re-shape text on a motion event. Measurement is identical across every instance, so it
        // is computed once and shared rather than re-measured per output.
        self.toast_body_lines = lines.clone();
        self.toast_name_widths = widths.clone();
        self.toast_action_widths = action_widths.clone();
        self.toast_actions = actions.clone();
        let arrivals = self.toast_arrival_progress();
        // Drops every movement that has already finished as it measures, so a card that has
        // settled stops asking for a frame of its own instead of being repainted at rest for good.
        let openings = self.toast_opening_progress();
        // The surface is already tall enough for whatever this frame draws, so nothing is resized
        // here. What still has to happen every frame is the prune: a card that left the column
        // takes its expansion, and its held countdown, with it.
        self.prune_toast_expansion();
        let expanded = self.toast_expanded;
        let now = self.now();
        let measured = Measured {
            ages: &ages,
            widths: &widths,
            lines: &lines,
            action_widths: &action_widths,
            actions: &actions,
            arrivals: &arrivals,
            openings: &openings,
            expanded,
            now,
        };
        let records = toast_records(&self.state, self.departures.leaving(), measured);
        self.toast_body_geometry = body_geometries(self.toasts.measuring_renderer(), &records);
        drop(records);
        // Measuring above needed a renderer, and the render below is what creates one. On the
        // first frame after a column comes back there is none yet, so that frame draws its
        // fallbacks — a body at the collapsed cap and a sender name with no measured width.
        let unmeasured = self.toasts.measuring_renderer().is_none();
        for index in 0..self.toasts.toasts().len() {
            self.render_toast(index, measured);
        }
        // One more frame corrects it, rather than leaving that to the arrival movement to happen
        // to provide — it only does so while one is running. Conditioned on a renderer now
        // existing, not on having been without one: a column whose renderer cannot be created at
        // all would otherwise ask for a frame it can never satisfy, every turn, forever.
        if unmeasured && self.toasts.measuring_renderer().is_some() {
            self.toasts.mark_all_dirty();
        }
    }

    fn render_toast(&mut self, index: usize, measured: Measured<'_>) {
        let now = self.now();
        let data = (self as *mut Self).cast();
        let listener = &self.frame_listener;
        let display = self.display;
        let Some(toast) = self.toasts.toasts_mut().get_mut(index) else {
            return;
        };
        let target = toast.surface.surface;
        // SAFETY: the display owns this surface and the runtime outlives its frame listener.
        let (width, height) = match unsafe {
            prepare_frame(
                &mut toast.surface,
                &mut self.egl,
                display,
                listener,
                data,
                now,
            )
        } {
            FramePrep::Skip => return,
            FramePrep::RendererLost => {
                let global = toast.output_global;
                self.log.error(
                    "notifications.toast-render",
                    "a toast column lost its renderer and was removed",
                );
                self.destroy_toast(global);
                return;
            }
            FramePrep::Ready { width, height } => (width, height),
        };
        let factor = toast.surface.scale.factor();
        // Must land before `render()`: its EGL swap performs the surface's actual commit, and
        // `wl_surface.set_input_region` only takes effect on the commit that follows it. Setting
        // the region afterward would leave it pending forever — every real region one commit
        // late, permanently masked by whatever was pending before. Inherently per-surface: a
        // region set on one instance's surface has zero effect on another's.
        self.resolve_toast_hover_for_frame(target, measured);
        self.apply_toast_input_region_for(index, measured);
        let hover = self.hover_for(index);
        let records = toast_records(&self.state, self.departures.leaving(), measured);
        let records = records.as_slice();
        let stack = ToastStack::new(self.state.visible_capacity());
        // Scratch for the bodies' link ranges; the scene borrows it for this frame, like the
        // center's counted title.
        let mut tint_scratch = Vec::new();
        let composed = stack.scene(
            records,
            hover,
            factor,
            CardColors::resolve(&self.theme.palette),
            &mut tint_scratch,
        );
        let mut shapes = composed.shapes;
        // Underlines are the only part of a card that needs measurement, so both hosts add
        // them after composing rather than inside the pure layout.
        for (card_index, card) in stack.cards(records).into_iter().enumerate() {
            if records[card_index].links.is_empty() {
                continue;
            }
            let Some(geometry) = self
                .toast_body_geometry
                .get(card_index)
                .and_then(Option::as_ref)
            else {
                continue;
            };
            shapes.extend(underlines(
                geometry,
                records[card_index].links,
                card.layout.body_row,
                None,
                factor,
                CardColors::resolve(&self.theme.palette),
            ));
        }
        let slots: Vec<_> = stack
            .cards(records)
            .into_iter()
            .zip(records.iter().copied())
            .map(|(card, record)| (card.icon, record))
            .collect();
        let keys = card_icons(&mut self.icon_cache, self.icons.as_ref(), &slots, factor);
        let icons = render_icons(
            &slots,
            &keys,
            &self.icon_cache,
            factor,
            CardColors::resolve(&self.theme.palette),
        );
        let scene = RenderScene {
            shapes: &shapes,
            text: &composed.text,
            icon_glyphs: &composed.icon_glyphs,
            icons: &icons,
            images: &[],
            editor_clip: None,
            confined_text: &[],
            underlays: &[],
            clipped_text: &[],
            // A body opening or closing is shaped taller than the room it has so far, and this is
            // the only thing keeping the rest of it off the card below.
            scissored_text: &composed.scissored_text,
            editor_overlays: &[],
            overlays: &[],
        };
        let Some(toast) = self.toasts.toasts_mut().get_mut(index) else {
            return;
        };
        let target = toast.surface.surface;
        // SAFETY: the toast renderer and surface were prepared for exactly this frame.
        let result = unsafe {
            toast
                .surface
                .renderer
                .as_mut()
                .expect("renderer exists")
                .render(target, width, height, scene)
        };
        if result.is_ok() {
            toast.surface.pacing.mark_render_succeeded();
        } else {
            let global = toast.output_global;
            self.log.error(
                "notifications.toast-render",
                "a toast column could not be drawn and was removed",
            );
            self.destroy_toast(global);
        }
    }

    fn render_center(&mut self) {
        let now = self.now();
        // One bounded recovery commit, sharing the same retained callback as the bar.
        self.center.recover_stale_frame(now);
        let data = (self as *mut Self).cast();
        // SAFETY: the display owns this surface and the runtime outlives its frame listener.
        let (width, height) = match unsafe {
            prepare_frame(
                &mut self.center,
                &mut self.egl,
                self.display,
                &self.frame_listener,
                data,
                now,
            )
        } {
            FramePrep::Skip => return,
            FramePrep::RendererLost => {
                self.close_center_presentation();
                return;
            }
            FramePrep::Ready { width, height } => (width, height),
        };
        let language = self.session_config.language();
        let ages = card_ages_in(&self.state, wall_clock_seconds(), language);
        let names = card_names(&self.state);
        let bodies = card_bodies(&self.state);
        let actions = card_action_lists_in(&self.state, language);
        let labels = action_labels_of(&actions);
        let widths = self
            .measured
            .name_widths(self.center.renderer.as_mut(), &names);
        let lines = self
            .measured
            .body_lines(self.center.renderer.as_mut(), &bodies);
        let action_widths = action_label_widths(self.center.renderer.as_mut(), &labels);
        // Hover resolution tests against exactly what this paint measured, so it never needs to
        // re-shape text on a motion event.
        self.center_body_lines = lines.clone();
        self.center_action_widths = action_widths.clone();
        self.center_actions = actions.clone();
        // A resize frame must keep keyboard focus visible. Ordinary frames only clamp so a wheel
        // step is not silently undone merely because the keyboard focus remains on another card.
        let reveal_focus = !self.center_openings.is_empty();
        let openings = self.center_openings();
        let focus_replaced = self
            .center_focus
            .is_some_and(|focus| !self.state.history().iter().any(|entry| entry.id == focus))
            .then(|| self.state.history().last().map(|entry| entry.id));
        if let Some(replacement) = focus_replaced {
            self.center_focus = replacement;
        }
        let records = card_records(
            &self.state,
            Measured {
                ages: &ages,
                widths: &widths,
                lines: &lines,
                action_widths: &action_widths,
                actions: &actions,
                arrivals: &[],
                openings: &openings,
                ..Measured::default()
            },
            &self.expanded,
            self.center_focus,
        );
        self.center_body_geometry = body_geometries(self.center.renderer.as_mut(), &records);
        let layout = CenterLayout::new();
        self.center_scroll_offset = if reveal_focus || focus_replaced.is_some() {
            center_offset_for_focus(
                layout,
                self.center_scroll_offset,
                &records,
                self.center_focus,
            )
        } else {
            layout.clamp_scroll_offset(self.center_scroll_offset, &records)
        };
        let resolved_hover = (self.pointer_focus == PointerFocus::Center)
            .then(|| {
                let (x, y) = self.pointer_position;
                refined_center_hover(
                    layout,
                    layout.hover(x, y, &records, self.center_scroll_offset),
                    &records,
                    &self.center_body_geometry,
                    self.center_scroll_offset,
                    x,
                    y,
                )
            })
            .flatten();
        let hover_changed = self.center_hover != resolved_hover;
        self.center_hover = resolved_hover;
        // Scratch for the counted title; the scene borrows it for this frame, like the bar's
        // pill labels.
        let mut title_scratch = String::new();
        let mut tint_scratch = Vec::new();
        let composed = CenterLayout::new().scene_in(
            &records,
            self.state.dnd_enabled(),
            self.center_scroll_offset,
            self.center_hover,
            self.center.scale.factor(),
            CenterPalette::resolve(&self.theme.palette),
            language,
            &mut title_scratch,
            &mut tint_scratch,
        );
        let mut shapes = composed.shapes;
        // Underlines are the only part of the center that needs measurement, so they are added
        // here rather than in the pure layout.
        let factor = self.center.scale.factor();
        let rows = layout.rows(&records, self.center_scroll_offset);
        for row in &rows {
            let record = &records[row.index];
            if record.links.is_empty() {
                continue;
            }
            let Some(geometry) = self
                .center_body_geometry
                .get(row.index)
                .and_then(Option::as_ref)
            else {
                continue;
            };
            shapes.extend(underlines(
                geometry,
                record.links,
                row.card.layout.body_row,
                row.clip,
                factor,
                CardColors::resolve(&self.theme.palette),
            ));
        }
        let slots: Vec<_> = rows
            .iter()
            .map(|row| (row.card.icon, records[row.index]))
            .collect();
        let keys = card_icons(&mut self.icon_cache, self.icons.as_ref(), &slots, factor);
        let mut icons = render_icons(
            &slots,
            &keys,
            &self.icon_cache,
            factor,
            CardColors::resolve(&self.theme.palette),
        );
        for (icon, row) in icons.iter_mut().zip(&rows) {
            icon.clip = row.clip.map(|clip| scaled_rect(clip, factor));
        }
        icons.extend(
            composed
                .clipped_icon_glyphs
                .iter()
                .map(|(clip, glyph)| RenderIcon {
                    bitmap: None,
                    pixels: None,
                    bounds: glyph.visual_bounds,
                    clip: Some(*clip),
                    fallback: *glyph,
                }),
        );
        let scene = RenderScene {
            shapes: &shapes,
            text: &composed.text,
            icon_glyphs: &composed.icon_glyphs,
            icons: &icons,
            images: &[],
            editor_clip: None,
            confined_text: &[],
            underlays: &[],
            clipped_text: &[],
            scissored_text: &composed.clipped_text,
            editor_overlays: &[],
            overlays: &[],
        };
        // SAFETY: the center renderer and surface were prepared for exactly this frame.
        let result = unsafe {
            self.center
                .renderer
                .as_mut()
                .expect("renderer exists")
                .render(self.center.surface, width, height, scene)
        };
        if result.is_ok() {
            self.center.pacing.mark_render_succeeded();
            if hover_changed {
                self.apply_cursor_shape(cursor_shape_for_center_hover(self.center_hover));
            }
        } else {
            self.log.error(
                "notifications.center",
                "the notification center could not be drawn",
            );
            self.close_center_presentation();
        }
    }

    /// A center that cannot present is closed rather than retried, so a failing surface is
    /// never recreated on the next loop turn. Toasts and the D-Bus service are unaffected.
    fn close_center_presentation(&mut self) {
        self.destroy_center();
        self.state.close_center();
    }

    /// Closes every record whose deadline has passed.
    ///
    /// Safe to call on a turn where nothing is due, which is what lets the loop drive it from the
    /// poll deadline while the timer is being recovered: with nothing to expire it returns having
    /// touched nothing, rather than marking every surface dirty and repainting the column.
    fn expire_due(&mut self) {
        let now = self.now();
        let due: Vec<_> = self
            .state
            .records()
            .iter()
            .filter(|record| record.deadline.is_some_and(|deadline| deadline <= now))
            .map(|record| record.lifecycle)
            .collect();
        if due.is_empty() {
            return;
        }
        for lifecycle in due {
            let effects = self.state.expire(lifecycle, now).effects;
            self.deliver_effects(effects);
        }
        self.toasts.mark_all_dirty();
        // An unrelated toast timing out shifts every later index; the one the pointer is still
        // sitting on may no longer be the one this runtime thinks it paused.
        self.reconcile_toast_hover();
    }
    /// Opens the file one record named, or says why it could not.
    ///
    /// Re-checked here rather than trusted from when it was stored. What is on disk between one
    /// press and the next is not something this process wrote, and a path that no longer names a
    /// file is one the button should stop offering — so it is dropped from the record as well as
    /// refused, and the button goes with it.
    fn open_record_file(&mut self, id: NotificationId, action: FileAction) {
        let Some(path) = self
            .state
            .history()
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.file.clone())
        else {
            return;
        };
        if !openable_path(&path) || !std::path::Path::new(&path).is_file() {
            self.log.state(
                "notifications.file",
                &format!("{path} is no longer there, so the notification stopped offering it"),
            );
            self.state.forget_file(id);
            self.history_dirty = true;
            self.center.pacing.mark_dirty();
            self.toasts.mark_all_dirty();
            self.try_render();
            return;
        }
        let target = match action {
            FileAction::Open => path.clone(),
            // The folder holding it, which is what "show in files" means. An absolute path
            // always has one, and it is handed over as a literal argument like everything else
            // this shell opens — never a shell line with a file name interpolated into it.
            FileAction::ShowInFolder => match std::path::Path::new(&path)
                .parent()
                .and_then(std::path::Path::to_str)
            {
                Some(parent) => parent.to_owned(),
                None => return,
            },
        };
        open_target(&target);
    }

    /// Delivers what a reduction produced, and reports rather than propagates a failure.
    ///
    /// The one way effects leave this runtime, because the alternative is what this replaced: a
    /// signal that could not be delivered used to end the session on some paths and be logged on
    /// others, so whether a notification outlived its bus depended on which button caused it.
    /// A sender that cannot be told its notification closed has lost a notice; the shell it is
    /// running in — bar, tray, clock, every other feature — has to outlive that.
    fn deliver_effects(&mut self, effects: Vec<NotificationEffect>) {
        if let Err(error) = self.emit_effects(effects) {
            self.log.error(
                "notifications.signal",
                &format!("unable to deliver a notification signal: {error}"),
            );
        }
    }

    fn emit_effects(&self, effects: Vec<NotificationEffect>) -> Result<(), String> {
        let Some(dbus) = self.dbus.as_ref() else {
            return Ok(());
        };
        for effect in effects {
            match effect {
                NotificationEffect::ActionInvoked { lifecycle, key } => {
                    dbus.emit_action_invoked(lifecycle.id.get(), &key)?;
                }
                NotificationEffect::Close { lifecycle, reason } => {
                    dbus.emit_closed(lifecycle.id.get(), close_reason_code(reason))?;
                }
            }
        }
        Ok(())
    }
    /// Points the expiry timer at the earliest deadline there is, or gives it up trying.
    ///
    /// Never fatal. Arming is a write to a descriptor this process owns, and the ways it fails
    /// are the ways a descriptor goes bad — which costs this service its precision, not its life.
    fn rearm_expiry(&mut self) {
        let Some(timer) = self.timer.as_ref() else {
            return;
        };
        let armed = self.state.next_deadline().map_or_else(
            || timer.disarm(),
            |deadline| {
                timer.arm_after(
                    deadline
                        .saturating_sub(self.now())
                        .max(Duration::from_nanos(1)),
                )
            },
        );
        match armed {
            // Arming is the proof the descriptor works, and the only one there is. Opening it
            // says the kernel handed one out; a timer that opens and will not arm would otherwise
            // clear its own backoff on every attempt and retry at a flat second forever.
            Ok(()) => self.expiry_timer_retry.healthy(),
            Err(error) => self.lose_expiry_timer(&error),
        }
    }

    /// How long the poll may sleep while the expiry timer is being recovered.
    ///
    /// Nothing while the timer is there, because it sits in the poll set and wakes the loop
    /// itself. Without it this is the only thing that brings the loop back when a record comes
    /// due, so it is what turns a lost descriptor into lost precision instead of lost expiry.
    fn timerless_expiry_remaining(&self) -> Option<Duration> {
        if self.timer.is_some() {
            return None;
        }
        self.state
            .next_deadline()
            .map(|deadline| deadline.saturating_sub(self.now()))
    }

    /// Reports a paced timer that went bad, once per interval like every other recurring
    /// diagnostic.
    ///
    /// Never fatal. What is lost is the wakeup and not the work: the loop keeps the cadence
    /// itself, and the descriptor is asked for again under backoff.
    fn note_timer(&mut self, key: &'static str, outcome: Option<String>) {
        if let Some(error) = outcome {
            self.log
                .error(key, &format!("timer unavailable; retrying: {error}"));
        }
    }

    /// Gives up a descriptor that stopped working and schedules another attempt at one.
    ///
    /// Expiry itself does not stop while it is gone: the poll deadline falls back to the earliest
    /// record's, so the loop still wakes when one is due. What is lost is the descriptor, not the
    /// policy — and holding on to a broken one would be worse than losing it, because a timer
    /// that reports readable and cannot be read spins this loop.
    fn lose_expiry_timer(&mut self, error: &str) {
        self.timer = None;
        self.expiry_timer_retry.failed(self.now());
        self.log.error(
            "notifications.expiry",
            &format!("the expiry timer is unavailable; retrying: {error}"),
        );
    }

    /// Rebuilds the notification service after it was lost, no more often than backoff allows.
    ///
    /// This is the only path back. Losing the exported object used to be permanent: every other
    /// subsystem in this loop — compositor, audio, backlight, the snapshot worker — recovers, and
    /// the one carrying the feature this process is named for did not, so a session bus that
    /// restarted cost the user their notifications until they restarted the shell.
    ///
    /// History survives the round trip because it was never deleted, only dropped from memory:
    /// the rebuilt service reloads it from the store. What is lost is anything a save still owed
    /// when the service went down.
    fn ensure_notification_service(&mut self, now: Duration) {
        if self.attempt_notification_service(now, NotificationDbus::new) {
            self.store = open_store();
            self.restore_history();
            self.start_store_worker();
        }
    }

    /// The asynchronous admission gate, separate from history/storage effects so deterministic
    /// tests can inject an inert owner without reading or writing notification history.
    fn attempt_notification_service(
        &mut self,
        now: Duration,
        create: impl FnOnce(&GlibContext) -> Result<NotificationDbus, String>,
    ) -> bool {
        // Holding the name with the object exported is the proof this service works. Creating it
        // proves only that GLib took the request, and name acquisition happens later and
        // asynchronously — so this, and not a successful constructor, is what clears the backoff.
        if self.dbus.as_ref().is_some_and(NotificationDbus::owns_name) {
            self.notification_service_retry.healthy();
            return false;
        }
        // A service that exists but does not hold the name is queued behind another notification
        // daemon. That is someone else's name to give up, not a failure to recover from.
        if self.dbus.is_some() || !self.notification_service_retry.ready(now) {
            return false;
        }
        // Before the attempt, so a failure arms a fresh deadline rather than finding the expired
        // one already set and leaving this to be retried every turn.
        self.notification_service_retry.cancel();
        match create(&self.glib) {
            Ok(dbus) => {
                self.dbus = Some(dbus);
                self.log.state(
                    "notifications.dbus",
                    "notifications are being exported again",
                );
                true
            }
            Err(error) => {
                self.notification_service_retry.failed(now);
                self.log.error(
                    "notifications.dbus",
                    &format!("notifications could not be exported; retrying: {error}"),
                );
                false
            }
        }
    }

    /// Opens the expiry timer when notifications are running and the backoff allows another try.
    ///
    /// Also how the first one is opened. Startup and recovery are the same act here, so there is
    /// no second path that could disagree with this one about when a timer may exist.
    fn ensure_expiry_timer(&mut self, now: Duration) {
        if self.timer.is_some() || self.dbus.is_none() || !self.expiry_timer_retry.ready(now) {
            return;
        }
        // Before the attempt, so a failure arms a fresh deadline rather than finding the expired
        // one already set and leaving this to be retried every turn.
        self.expiry_timer_retry.cancel();
        match TimerFd::new() {
            // The accumulated delay is deliberately kept: what clears it is a descriptor that
            // arms, which is [`Self::rearm_expiry`]'s to say and not this one's.
            Ok(timer) => self.timer = Some(timer),
            Err(error) => {
                self.expiry_timer_retry.failed(now);
                self.log.error(
                    "notifications.expiry",
                    &format!("the expiry timer could not be opened; retrying: {error}"),
                );
            }
        }
    }
    fn lifecycle_for(&self, id: u32) -> Option<LifecycleToken> {
        self.state
            .records()
            .iter()
            .find(|record| record.lifecycle.id.get() == id)
            .map(|record| record.lifecycle)
    }
    fn now(&self) -> Duration {
        self.started.elapsed()
    }
    #[cfg(test)]
    fn uses_synthetic_proxies(&self) -> bool {
        self.synthetic_proxies
    }
    #[cfg(not(test))]
    fn uses_synthetic_proxies(&self) -> bool {
        false
    }
    /// Where the pairing question's parts are, when there is a question.
    ///
    /// Measured from the question itself rather than from the surface alone: how tall the dialog
    /// stands and how wide its answers are both follow from what is being asked, so nothing here
    /// can be answered without knowing that.
    fn prompt_layout(&self) -> Option<PromptLayout> {
        let request = self.pairing.pending()?;
        let scratch = PromptStrings::in_language(
            request,
            self.pairing_typed.text(),
            self.pairing_typed.cursor(),
            self.session_config.language(),
        );
        Some(PromptLayout::new(
            self.prompt.width,
            self.prompt.height,
            &scratch,
        ))
    }

    fn resolve_prompt_hover(&mut self, x: f32, y: f32) {
        let layout = self.prompt_layout();
        let hovered = layout.and_then(|layout| layout.zone_at(x, y));
        // Only the prompts that asked for something have a band to type into. On a code this
        // machine is displaying, a caret would offer typing that goes nowhere.
        let typing_band = layout.is_some_and(|layout| {
            self.pairing
                .pending()
                .is_some_and(|request| request.prompt.needs_input())
                && layout.band().contains(x, y)
        });
        let shape = cursor_shape_for_prompt_hover(hovered, typing_band);
        // Sent on change rather than on every motion, which is the rule the center's hover keeps:
        // a cursor request per pointer event is a request per pixel crossed.
        if std::mem::replace(&mut self.prompt_cursor, shape) != shape {
            self.apply_cursor_shape(shape);
        }
        if std::mem::replace(&mut self.prompt_hover, hovered) == hovered {
            return;
        }
        self.prompt.pacing.mark_dirty();
        self.try_render();
    }

    /// Answers the question with whichever button was pressed.
    ///
    /// Only the two buttons answer. A press anywhere else on the surface does nothing at all: a
    /// stray press near a pairing dialog must not be able to confirm one.
    fn press_prompt(&mut self, x: f32, y: f32) {
        let zone = self.prompt_layout().and_then(|layout| layout.zone_at(x, y));
        // Said out loud, because a question that cannot be pressed looks exactly like a question
        // nobody pressed. Which of the two it is has cost this surface four attempts to tell
        // apart, and the answer is one line either way.
        self.log.state(
            "bluetooth.prompt.press",
            &match zone {
                Some(PromptZone::Accept) => "pressed: accepting".to_owned(),
                Some(PromptZone::Reject) => "pressed: refusing".to_owned(),
                Some(PromptZone::Close) => "pressed: abandoning".to_owned(),
                None => format!("pressed at {x}x{y}, which is on neither answer"),
            },
        );
        match zone {
            Some(PromptZone::Accept) => self.accept_pairing(),
            // Abandoning refuses, because a device is waiting either way and silence is the one
            // answer BlueZ cannot act on. Both exits the panel's own dialog offers — its cross
            // and a press on the backdrop — arrive here.
            Some(PromptZone::Reject | PromptZone::Close) => {
                self.answer_pairing(PairingAnswer::Reject);
            }
            None => {
                if self
                    .prompt_layout()
                    .is_some_and(|layout| layout.dismisses(x, y))
                {
                    self.answer_pairing(PairingAnswer::Reject);
                }
            }
        }
    }

    /// Accepts, when there is something to accept with.
    ///
    /// A typed prompt with an empty or unusable field is left open rather than sent. An empty PIN
    /// is not the user choosing an empty PIN, and a passkey that is not a number is not a passkey
    /// — sending either would answer a question the user has not finished.
    fn accept_pairing(&mut self) {
        let Some(answer) = self.pairing_acceptance() else {
            return;
        };
        self.answer_pairing(answer);
    }

    /// Applies one translated key to the open question.
    fn press_prompt_key(&mut self, evdev_key: u32) {
        let Some(input) = self
            .xkb
            .as_mut()
            .and_then(|keyboard| keyboard.input_for_key(evdev_key))
        else {
            return;
        };
        // Only the prompts that asked for something take typing. On a code this machine is
        // displaying there is nothing to type here — the typing happens on the other device.
        let typing = self
            .pairing
            .pending()
            .is_some_and(|request| request.prompt.needs_input());
        let changed = match input {
            KeyInput::Action(KeyAction::Dismiss) => {
                self.answer_pairing(PairingAnswer::Reject);
                return;
            }
            KeyInput::Action(KeyAction::Activate) => {
                self.accept_pairing();
                return;
            }
            KeyInput::Action(action) if typing => match pairing_edit(action) {
                Some(edit) => self.pairing_typed.apply(edit),
                None => false,
            },
            KeyInput::Text(text) if typing => self.insert_pairing_text(&text.to_string()),
            KeyInput::ComposedText(text) if typing => self.insert_pairing_text(&text),
            _ => false,
        };
        if !changed {
            return;
        }
        self.prompt.pacing.mark_dirty();
        self.try_render();
    }

    /// Adds typed text, up to the longest code that can be sent.
    ///
    /// Bounded rather than trusted: what arrives here is keyboard input, but a held key and a
    /// composed sequence both repeat, and a field that grew without limit would be one more place
    /// an unattended keyboard can consume memory.
    fn insert_pairing_text(&mut self, text: &str) -> bool {
        let room = MAX_PAIRING_TYPED.saturating_sub(self.pairing_typed.text().chars().count());
        if room == 0 {
            return false;
        }
        let clipped: String = text.chars().take(room).collect();
        self.pairing_typed.insert(&clipped)
    }

    /// Brings the pairing surface up while a question is open, and takes it down when none is.
    ///
    /// Modelled on the center's own resolution, and separate from it on purpose: the two can be
    /// up at once, and a question that closed because somebody opened their notifications would
    /// be a device refused for a reason that has nothing to do with it.
    fn resolve_prompt(&mut self) {
        if self.pairing.pending().is_none() {
            self.destroy_prompt();
            return;
        }
        if !self.prompt.surface.is_null() {
            return;
        }
        // Every reason this cannot be shown, said once per question.
        //
        // A pairing question the machine cannot draw is the one failure nobody can see from the
        // outside: the other device shows a code and waits, this one shows nothing, and there is
        // no difference on screen between a shell that was never asked and one that was asked
        // and had nowhere to put it. Each of these used to return in silence.
        let blocked = if self.presentation_disabled {
            Some("presentation is switched off")
        } else if self.display.is_null() {
            Some("there is no display connection")
        } else if self.compositor.is_null() {
            Some("the compositor global is missing")
        } else if self.compositor_version < 3 {
            Some("the compositor is older than this needs")
        } else if self.layer_shell.is_null() {
            Some("the layer shell global is missing")
        } else if self.prompt_output().is_none() {
            Some("no output would take it")
        } else {
            None
        };
        if let Some(reason) = blocked {
            if !self.prompt_blocked {
                self.prompt_blocked = true;
                self.log.state(
                    "bluetooth.prompt",
                    &format!("a pairing question cannot be shown: {reason}"),
                );
            }
            return;
        }
        self.prompt_blocked = false;
        let Some((global, scale)) = self.prompt_output() else {
            return;
        };
        self.prompt.scale = SurfaceScale::Integer(scale.max(1));
        let output = self.output_proxy(global);
        // SAFETY: compositor, layer shell and target output are live proxies.
        unsafe {
            self.prompt.surface = compositor_create_surface(self.compositor);
            if self.prompt.surface.is_null() {
                return;
            }
            self.prompt.layer = layer_shell_get_surface(
                self.layer_shell,
                self.prompt.surface,
                output,
                PROMPT_LAYER,
                self.layer_shell_version,
            );
            let data = (self as *mut Self).cast();
            let listener = &self.layer_listener;
            if self.prompt.layer.is_null()
                || add_listener(self.prompt.layer.cast(), listener, data).is_err()
            {
                self.destroy_prompt();
                return;
            }
            // Zero on both, which layer-shell reads as "whatever the anchors give you".
            layer_set_size(self.prompt.layer, 0, 0);
            // Anchored to nothing, which is how layer-shell spells "center me".
            layer_set_anchor(self.prompt.layer, PROMPT_ANCHOR);
            layer_set_margin(self.prompt.layer, 0, 0, 0, 0);
            layer_set_exclusive_zone(self.prompt.layer, 0);
            layer_set_keyboard_interactivity(self.prompt.layer, PROMPT_KEYBOARD_MODE);
            surface_set_buffer_scale(self.prompt.surface, self.prompt.scale.buffer_scale());
            surface_commit(self.prompt.surface);
        }
        // Input moves to the question now that it has a surface to move to. Without this the
        // panel it opened over keeps every press, because that panel is a modal in a process of
        // its own and holds the compositor's grab.
        self.sync_focus_grab();
    }

    /// Which output the question opens on: the same one the center would use.
    fn prompt_output(&self) -> Option<(u32, i32)> {
        // No origin: a pairing question is raised by the machine, not pressed into being.
        let target = match resolve_target(&self.outputs, self.hypr_json.as_deref(), None) {
            TargetResolution::Pressed(name)
            | TargetResolution::Focused(name)
            | TargetResolution::Fallback(name) => name,
            TargetResolution::Unavailable => return None,
        };
        self.outputs
            .iter()
            .find(|output| output.name == target)
            .map(|output| (output.global, output.scale))
    }

    fn destroy_prompt(&mut self) {
        // The next question starts from silence rather than inheriting this one's complaint.
        self.prompt_blocked = false;
        let synthetic = self.uses_synthetic_proxies();
        if self.pointer_focus == PointerFocus::Prompt {
            self.pointer_focus = PointerFocus::None;
        }
        self.prompt_hover = None;
        self.prompt_cursor = WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT;
        self.keyboard_on_prompt = false;
        // SAFETY: the prompt surface owns every proxy it destroys here.
        unsafe { self.prompt.destroy(synthetic) };
        // And input goes back to whatever is still open rather than to nothing at all.
        self.sync_focus_grab();
    }

    fn destroy_center(&mut self) {
        self.release_focus_grab();
        // What the panel measured is the panel's, and it is gone. Replaced rather than cleared:
        // clearing a vector keeps the allocation it grew to, so a history of five hundred cards
        // would leave its rows behind for a panel nobody is looking at — tens of kilobytes of
        // outer rows plus every action label it had cloned and every link it had shaped.
        //
        // Nothing reads them while it is closed: hover and body resolution both return early
        // without a renderer, and the next open measures from scratch.
        self.center_body_lines = Vec::new();
        self.center_body_geometry = Vec::new();
        self.center_action_widths = Vec::new();
        self.center_actions = Vec::new();
        // An opening that will never finish, because there is no longer anything opening.
        self.center_openings = HashMap::new();
        let synthetic = self.uses_synthetic_proxies();
        // Only when the pointer was on the panel that is going. `resolve_presentation` runs
        // every turn of the loop and tears this down whenever the center is not open — which is
        // nearly always — so clearing the accumulator here cleared it a hundred times a second,
        // and what it cleared was travel the bar had gathered under a finger.
        //
        // A wheel never felt it: the compositor counts its detents and the gathered travel is
        // not what a wheel uses. A finger has nothing else, so a touchpad only ever worked when
        // one report was a whole step by itself — which is to say when the swipe was fast.
        if self.pointer_focus == PointerFocus::Center {
            self.pointer_focus = PointerFocus::None;
            self.pointer_axis.reset();
        }
        self.keyboard_on_center = false;
        // SAFETY: the center surface owns every proxy it destroys here.
        unsafe { self.center.destroy(synthetic) };
    }
    fn disable_presentation(&mut self) {
        self.destroy_toasts();
        self.destroy_prompt();
        self.destroy_center();
        self.destroy_bars();
        self.destroy_wallpapers();
        self.target = None;
        self.layer_shell = ptr::null_mut();
    }
    fn release_pointer(&mut self) {
        self.pointer_focus = PointerFocus::None;
        self.pointer_axis.reset();
        // An enter serial from a focus session whose pointer capability is gone must never be
        // reused for a later re-enter, and the device itself becomes protocol-inert the moment
        // the capability is lost.
        self.pointer_serial = 0;
        self.abandon_toast_hover();
        self.center_hover = None;
        let previous_bar = self.bars.hovered_output();
        if self.bars.set_hover(None)
            && let Some(output) = previous_bar
        {
            self.bars.mark_output_dirty(output);
        }
        self.destroy_cursor_shape_device();
        let pointer = std::mem::replace(&mut self.pointer, ptr::null_mut());
        if self.uses_synthetic_proxies() {
            return;
        }
        // SAFETY: the runtime owns this pointer proxy.
        unsafe { proxy_destroy(pointer.cast()) };
    }
    fn release_keyboard(&mut self) {
        self.keyboard_on_center = false;
        self.xkb = None;
        let keyboard = std::mem::replace(&mut self.keyboard, ptr::null_mut());
        if self.uses_synthetic_proxies() {
            return;
        }
        // SAFETY: the runtime owns this keyboard proxy.
        unsafe { proxy_destroy(keyboard.cast()) };
    }
    fn release_seat(&mut self) {
        self.release_pointer();
        self.release_keyboard();
        // Before the seat proxy goes: the notification was made against it, and the protocol
        // gives no meaning to one whose seat has been destroyed under it.
        self.release_idle_notification();
        self.seat_global = None;
        let seat = std::mem::replace(&mut self.seat, ptr::null_mut());
        if self.uses_synthetic_proxies() {
            return;
        }
        // SAFETY: the runtime owns this seat proxy.
        unsafe { proxy_destroy(seat.cast()) };
    }

    /// Lazily asks for the idle notification once a notifier, a seat and a timeout all exist.
    ///
    /// Called from both globals because either can arrive first, and idempotent because both do
    /// call it. A no-op in tests, which hold synthetic proxies and never reach real Wayland.
    fn sync_idle_notification(&mut self) {
        if self.uses_synthetic_proxies()
            || !self.idle_notification.is_null()
            || self.idle_notifier.is_null()
            || self.seat.is_null()
        {
            return;
        }
        let Some(timeout) = self.session_config.idle_timeout_ms() else {
            // Idle locking turned off. Not asking is the whole implementation of that: a
            // notification with a zero timeout would fire the moment the seat went quiet.
            return;
        };
        // SAFETY: the notifier and the seat are live proxies owned by this runtime, and the
        // notification the listener is attached to was just created by it.
        let listened = unsafe {
            let notification =
                idle_notifier_get_idle_notification(self.idle_notifier, timeout, self.seat);
            if notification.is_null() {
                None
            } else {
                let data = (self as *mut Self).cast();
                let listener = &self.idle_notification_listener;
                if add_listener(notification.cast(), listener, data).is_err() {
                    idle_notification_destroy(notification);
                    None
                } else {
                    Some(notification)
                }
            }
        };
        let Some(notification) = listened else {
            self.log.state(
                "session.idle",
                "the idle notification was refused; the screen will not lock itself",
            );
            return;
        };
        self.idle_notification = notification;
    }

    /// Drops the idle notification, which is how this runtime stops being told about quiet time.
    fn release_idle_notification(&mut self) {
        let notification = std::mem::replace(&mut self.idle_notification, ptr::null_mut());
        if notification.is_null() || self.uses_synthetic_proxies() {
            return;
        }
        // SAFETY: this runtime owns the notification proxy.
        unsafe { idle_notification_destroy(notification) };
    }

    /// Lazily creates the cursor-shape device once both the manager global and a live pointer
    /// exist. A no-op in tests, which hold a null pointer and never reach real Wayland calls.
    fn sync_cursor_shape_device(&mut self) {
        if self.uses_synthetic_proxies()
            || self.cursor_shape_manager.is_null()
            || self.pointer.is_null()
            || !self.cursor_shape_device.is_null()
        {
            return;
        }
        // SAFETY: the manager and the pointer are live proxies owned by this runtime.
        let device =
            unsafe { cursor_shape_manager_get_pointer(self.cursor_shape_manager, self.pointer) };
        if !device.is_null() {
            self.cursor_shape_device = device;
        }
    }

    fn destroy_cursor_shape_device(&mut self) {
        let device = std::mem::replace(&mut self.cursor_shape_device, ptr::null_mut());
        if device.is_null() || self.uses_synthetic_proxies() {
            return;
        }
        // SAFETY: the runtime owns this device proxy; `cursor_shape_device_destroy` sends the
        // destructor request and frees the local proxy.
        unsafe { cursor_shape_device_destroy(device) };
    }

    /// Sets the pointer's cursor shape using the serial [`pointer_enter`] captured. A no-op
    /// without a device to carry the request, including every synthetic-proxy test.
    fn apply_cursor_shape(&self, shape: u32) {
        if self.cursor_shape_device.is_null() || self.uses_synthetic_proxies() {
            return;
        }
        // SAFETY: the device is a live proxy owned by this runtime.
        unsafe {
            cursor_shape_device_set_shape(self.cursor_shape_device, self.pointer_serial, shape)
        };
    }
}

/// Boolean cursor policy for the bar, whose hover has already been filtered to real controls.
fn cursor_shape_for_hover(hovering: bool) -> u32 {
    if hovering {
        WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER
    } else {
        WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT
    }
}

fn cursor_shape_for_card_hover(hover: Option<CardZone>) -> u32 {
    match hover {
        Some(zone) if zone.uses_pointer_cursor() => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER,
        _ => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT,
    }
}

/// What the pointer looks like over a pairing question.
///
/// The same three answers the panel's own question gives, because it is the same question: a hand
/// over something that answers a press, a caret over a band being typed into, and the arrow
/// everywhere else. A dialog whose buttons never change the cursor is a dialog that looks painted
/// on, which is half of why its accepting answer read as unpressable.
fn cursor_shape_for_prompt_hover(hover: Option<PromptZone>, typing_band: bool) -> u32 {
    match (hover, typing_band) {
        (Some(_), _) => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER,
        (None, true) => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT,
        (None, false) => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT,
    }
}

fn cursor_shape_for_center_hover(hover: Option<CenterZone>) -> u32 {
    match hover {
        Some(zone) if zone.uses_pointer_cursor() => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER,
        _ => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT,
    }
}

/// Maps authoritative state onto the shared card view. Taking the state alone rather than the
/// whole runtime keeps the borrow narrow enough for the renderer to stay reachable.
///
/// A history entry is actionable only while its record is still active, so a closed one draws
/// no buttons rather than dead ones.
/// The age for one card, or an empty header field when the caller passed a list that does not
/// line up. An age is decoration; a card that refused to draw because of it would be worse.
fn age_at(ages: &[String], index: usize) -> &str {
    ages.get(index).map_or("", String::as_str)
}

/// The sender's drawn width for one card, or zero when it was not measured. Zero only moves the
/// age left; nothing about the card stops working, so a measurement failure never costs a frame.
fn width_at(widths: &[f32], index: usize) -> f32 {
    widths.get(index).copied().unwrap_or(0.0)
}

/// A card's measured line count, or the cap when nothing measured it. Falling back to the cap
/// reserves the tallest body rather than clipping one that had more to say.
fn lines_at(counts: &[u16], index: usize) -> u16 {
    counts.get(index).copied().unwrap_or(BODY_LINES)
}

/// The bodies of the visible toasts, index-parallel to [`toast_records`].
fn toast_bodies(state: &NotificationState) -> Vec<&str> {
    state
        .visible_toasts()
        .iter()
        .filter_map(|token| {
            state
                .records()
                .iter()
                .find(|record| record.lifecycle == *token)
        })
        .map(|record| record.body.as_str())
        .collect()
}

/// The bodies of the history entries, index-parallel to [`card_records`].
fn card_bodies(state: &NotificationState) -> Vec<&str> {
    state
        .history()
        .iter()
        .map(|entry| entry.body.as_str())
        .collect()
}

/// The sender names of the visible toasts, index-parallel to [`toast_records`].
fn toast_names(state: &NotificationState) -> Vec<&str> {
    state
        .visible_toasts()
        .iter()
        .filter_map(|token| {
            state
                .records()
                .iter()
                .find(|record| record.lifecycle == *token)
        })
        .map(|record| record.app_name.as_str())
        .collect()
}

/// The sender names of the history entries, index-parallel to [`card_records`].
fn card_names(state: &NotificationState) -> Vec<&str> {
    state
        .history()
        .iter()
        .map(|entry| entry.app_name.as_str())
        .collect()
}

/// Measures how many lines each body wraps onto at the card's body width.
///
/// Capped at what an *expanded* card draws rather than at what a collapsed one does. A count that
/// stopped at three could not tell a body that ends on its third line from one with ten more, and
/// that difference is exactly what decides whether the card offers to open at all.
/// How much measured text may accumulate before it is swept.
///
/// Above history's own cap with room for the toasts and some churn, so an ordinary session never
/// reaches it and the sweep stays off the frame path entirely.
const MEASURED_TEXT_CEILING: usize = 640;

/// What each distinct string measures, kept so the same words are shaped once.
///
/// Keyed by the text rather than by the record it came from. A notification that replaces another
/// keeps its identity and changes its words, so an id would hand the new message the old message's
/// shape. Every other input to the shaping — size, width, line cap, font — is a constant, which is
/// what makes the same string always measure the same.
///
/// Measuring is not cheap: five hundred bodies cost about seventeen milliseconds to shape, and the
/// frame they are shaped for has under seventeen to spend. Only a handful are ever visible, but
/// the scroll geometry needs every card's height to place any of them, so the answer is to measure
/// each one once rather than to measure fewer.
///
/// One type rather than two maps because the two are swept together and must be: sweeping either
/// alone against what is on screen would throw away what the other had just measured.
#[derive(Debug, Default)]
struct MeasuredText {
    bodies: HashMap<String, u16>,
    names: HashMap<String, f32>,
}

impl MeasuredText {
    /// How many lines each body wraps onto, measuring the ones not seen before.
    ///
    /// Without a renderer nothing can be measured and nothing is guessed: an empty answer is what
    /// a caller before the first paint gets, and what it already handles.
    fn body_lines(&mut self, renderer: Option<&mut Renderer>, bodies: &[&str]) -> Vec<u16> {
        let Some(renderer) = renderer else {
            return Vec::new();
        };
        bodies
            .iter()
            .map(|body| {
                if body.is_empty() {
                    return 0;
                }
                if let Some(lines) = self.bodies.get(*body) {
                    return *lines;
                }
                let lines = renderer
                    .wrapped_line_count(measured_body_text(body))
                    .unwrap_or(BODY_LINES);
                self.bodies.insert((*body).to_owned(), lines);
                lines
            })
            .collect()
    }

    /// How wide each sender name draws, measuring the ones not seen before.
    fn name_widths(&mut self, renderer: Option<&mut Renderer>, names: &[&str]) -> Vec<f32> {
        let Some(renderer) = renderer else {
            return Vec::new();
        };
        names
            .iter()
            .map(|name| {
                if name.is_empty() {
                    return 0.0;
                }
                if let Some(width) = self.names.get(*name) {
                    return *width;
                }
                let width = renderer
                    .constrained_cursor_map(app_name_text(name))
                    // Whole pixels with a hair of slack, the same as the bar's own readings. The
                    // card draws the name in a slot exactly this wide, so a fraction lost to the
                    // output's scale rounding is enough to ellipsize a name that plainly fits —
                    // which is what put "notify-send …" on a card with most of its header empty.
                    .map_or(0.0, |map| map.advance().ceil() + VALUE_MEASURE_SLACK);
                self.names.insert((*name).to_owned(), width);
                width
            })
            .collect()
    }

    /// Whether enough has accumulated to be worth sweeping.
    ///
    /// Asked before the caller gathers what is live, so an ordinary turn does not build those
    /// sets at all — the sweep stays off the frame path until a session actually churns.
    fn is_over_budget(&self) -> bool {
        self.bodies.len() > MEASURED_TEXT_CEILING || self.names.len() > MEASURED_TEXT_CEILING
    }

    /// Drops everything that is no longer on screen.
    ///
    /// Both halves together, never one at a time: they are measured on the same pass and a sweep
    /// of one alone would discard what the other had just paid to shape.
    fn keep_only(&mut self, bodies: &HashSet<&str>, names: &HashSet<&str>) {
        self.bodies.retain(|text, _| bodies.contains(text.as_str()));
        self.names.retain(|text, _| names.contains(text.as_str()));
    }

    fn clear(&mut self) {
        self.bodies.clear();
        self.names.clear();
    }
}

/// The body as the card would lay it out with its largest budget. Measuring at anything else
/// would answer a question about a different paragraph.
fn measured_body_text(body: &str) -> Text<'_> {
    Text {
        content: body,
        baseline: (0.0, 0.0),
        // Measurement only: wrapping depends on the font and its size, never on the ink, so
        // this asks for no palette rather than borrowing a colour it would not use.
        style: TextStyle::new(FontStack::UI, BODY_SIZE, Color::TRANSPARENT),
        constraint: Some(TextConstraint {
            maximum_width: body_width(),
            maximum_lines: EXPANDED_BODY_LINES,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: &[],
    }
}

/// One header-sized run, used only to ask how wide a sender's name draws.
fn app_name_text(app_name: &str) -> Text<'_> {
    Text {
        content: app_name,
        baseline: (0.0, 0.0),
        // Measurement only, as above.
        style: TextStyle::new(FontStack::UI, HEADER_SIZE, Color::TRANSPARENT),
        constraint: Some(TextConstraint {
            maximum_width: CARD_WIDTH,
            maximum_lines: 1,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::Clip,
        }),
        tints: &[],
    }
}

/// Measures each sender name at the header size, in logical units so the card can scale it like
/// every other coordinate it holds.
///
/// This is a Pango pass per card, on a surface that only redraws when something changed. An
/// unmeasurable name yields zero rather than dropping the frame.
/// The actions one card offers, which is not always the ones its sender sent.
///
/// Two rules meet here. A sender's actions die with the sender: a record that has closed cannot
/// invoke one without emitting `ActionInvoked` after `NotificationClosed`, so a card that is no
/// longer actionable offers none of them. A file does not die with the sender — it is still on
/// disk — so a record that named one offers to open it whether or not anything is left to answer.
#[cfg(test)]
fn card_actions(
    sender: &[NotificationAction],
    file: Option<&str>,
    actionable: bool,
) -> Vec<NotificationAction> {
    card_actions_in(sender, file, actionable, crate::shared::i18n::Language::En)
}

fn card_actions_in(
    sender: &[NotificationAction],
    file: Option<&str>,
    actionable: bool,
    language: crate::shared::i18n::Language,
) -> Vec<NotificationAction> {
    let mut actions = if actionable {
        sender.to_vec()
    } else {
        Vec::new()
    };
    if file.is_some() {
        actions.extend(
            FileAction::ALL
                .into_iter()
                .map(|action| NotificationAction {
                    key: action.key().to_owned(),
                    label: crate::shared::i18n::tr(language, action.label()).to_owned(),
                }),
        );
    }
    actions
}

/// Each visible toast's sender actions and the file it named, index-parallel to
/// [`toast_records`].
fn toast_files(state: &NotificationState) -> Vec<(&[NotificationAction], Option<&str>)> {
    state
        .visible_toasts()
        .iter()
        .filter_map(|token| {
            state
                .records()
                .iter()
                .find(|record| record.lifecycle == *token)
        })
        .map(|record| (record.actions.as_slice(), record.file.as_deref()))
        .collect()
}

/// Each card in history and what it offers, index-parallel to [`card_records`].
#[cfg(test)]
fn card_action_lists(state: &NotificationState) -> Vec<Vec<NotificationAction>> {
    card_action_lists_in(state, crate::shared::i18n::Language::En)
}

fn card_action_lists_in(
    state: &NotificationState,
    language: crate::shared::i18n::Language,
) -> Vec<Vec<NotificationAction>> {
    let actionable = actionable_ids(state);
    state
        .history()
        .iter()
        .map(|entry| {
            card_actions_in(
                &entry.actions,
                entry.file.as_deref(),
                actionable.contains(&entry.id),
                language,
            )
        })
        .collect()
}

/// The labels to measure, index-parallel to the lists they came from.
fn action_labels_of(actions: &[Vec<NotificationAction>]) -> Vec<Vec<&str>> {
    actions
        .iter()
        .map(|record| record.iter().map(|action| action.label.as_str()).collect())
        .collect()
}

/// Measures every action label at the size and weight its button draws it.
///
/// A button is sized from its own label, so the width has to come from the same shaping the text
/// does. Returned per record rather than flattened: a card asks for its own actions by the index
/// it already holds, and a flat slice would need every caller to carry offsets to do that.
fn action_label_widths(renderer: Option<&mut Renderer>, labels: &[Vec<&str>]) -> Vec<Vec<f32>> {
    let Some(renderer) = renderer else {
        return Vec::new();
    };
    labels
        .iter()
        .map(|record| {
            record
                .iter()
                .map(|label| {
                    if label.is_empty() {
                        return 0.0;
                    }
                    renderer
                        .text_width(label, action_label_style())
                        .unwrap_or(0.0)
                })
                .collect()
        })
        .collect()
}

/// Exactly the style a button draws its label in. Measuring at any other would answer a question
/// about text that is never drawn.
fn action_label_style() -> TextStyle {
    TextStyle::new(FontStack::UI, HEADER_SIZE, Color::TRANSPARENT).with_weight(FontWeight::Medium)
}

/// What one paint measured, index-parallel to the records it measured.
///
/// Passed as one value because these five are one fact: the shaping the last frame did. Hover
/// and press resolution test against exactly this, so a caller that took some of them and
/// defaulted the rest would be resolving against a card nobody drew.
#[derive(Clone, Copy, Default)]
struct Measured<'a> {
    /// How long ago each record arrived, already formatted.
    ages: &'a [String],
    /// Each sender name's drawn width.
    widths: &'a [f32],
    /// How many lines each body wraps onto.
    lines: &'a [u16],
    /// Each action label's drawn width.
    action_widths: &'a [Vec<f32>],
    /// The actions each card actually offers, which are not always its sender's.
    actions: &'a [Vec<NotificationAction>],
    /// How far each card has arrived. Empty where nothing is arriving, which is every frame but
    /// the fifth of a second after a toast appears.
    arrivals: &'a [f32],
    /// How far each card has opened. Empty where nothing is opening.
    openings: &'a [f32],
    /// The one toast the user opened, if the column has one. Nothing for the center, which names
    /// its open cards by identity instead, and nothing on the paths that only measure.
    expanded: Option<LifecycleToken>,
    /// When this frame is, for the cards whose position is a function of it rather than of the
    /// state. Zero everywhere nothing is moving, which is every path that only measures.
    now: Duration,
}

/// One card's own action list, or the sender's when nothing built one.
///
/// The fallback matters: several paths build records only to measure heights or resolve a press,
/// and none of them needs the file buttons. What they must not do is disagree with the paint
/// about how many buttons there are — so the fallback is exactly what the sender sent, which is
/// what those paths saw before this existed.
fn actions_at<'a>(
    actions: &'a [Vec<NotificationAction>],
    index: usize,
    fallback: &'a [NotificationAction],
) -> &'a [NotificationAction] {
    actions.get(index).map_or(fallback, Vec::as_slice)
}

/// One card's measured action widths, or an empty slice when nothing measured it. The card falls
/// back to its minimum button width, which is a narrow button rather than a missing one.
fn action_widths_at(widths: &[Vec<f32>], index: usize) -> &[f32] {
    widths.get(index).map_or(&[][..], Vec::as_slice)
}

/// The ages of the visible toasts, newest-first, index-parallel to [`toast_records`].
///
/// Formatting happens here rather than inside the card because a card borrows every string it
/// draws, and an age is the one field that has to be computed rather than read.
fn toast_ages(state: &NotificationState, now_unix: u64) -> Vec<String> {
    toast_ages_in(state, now_unix, crate::shared::i18n::Language::En)
}

fn toast_ages_in(
    state: &NotificationState,
    now_unix: u64,
    language: crate::shared::i18n::Language,
) -> Vec<String> {
    state
        .visible_toasts()
        .iter()
        .filter_map(|token| {
            state
                .records()
                .iter()
                .find(|record| record.lifecycle == *token)
        })
        .map(|record| {
            crate::shared::i18n::format_relative_age(language, now_unix, record.received_unix)
        })
        .collect()
}

/// The ages of the history entries, index-parallel to [`card_records`].
fn card_ages(state: &NotificationState, now_unix: u64) -> Vec<String> {
    card_ages_in(state, now_unix, crate::shared::i18n::Language::En)
}

fn card_ages_in(
    state: &NotificationState,
    now_unix: u64,
    language: crate::shared::i18n::Language,
) -> Vec<String> {
    state
        .history()
        .iter()
        .map(|entry| {
            crate::shared::i18n::format_relative_age(language, now_unix, entry.received_unix)
        })
        .collect()
}

/// One place in the toast column: a toast that is there, or one that is leaving.
#[derive(Clone, Copy)]
enum ColumnEntry {
    Visible(usize),
    Departing(usize),
}

/// The column's order, top to bottom, with each leaving toast back among the ones it left from.
///
/// One function, because the records that get drawn and the tokens a press resolves to have to
/// be the same list. Two lists built to agree are still two lists that can stop agreeing, and
/// the day they did, a press would dismiss the notification above the one under the pointer.
///
/// A leaving toast is placed by when it arrived, the same rule the column itself is ordered by,
/// rather than by the index it happened to hold on the frame it left. The two agree right up
/// until a toast arrives during an exit: the arrival goes on top and pushes every card below it
/// down, and a card holding a frozen index would stay where it was and stand on its neighbour
/// for as long as the exit lasts.
fn toast_order(state: &NotificationState, departing: &[DepartingToast]) -> Vec<ColumnEntry> {
    let visible = state.visible_toasts();
    let records = state.records();
    let arrival_of = |entry: &ColumnEntry| match entry {
        ColumnEntry::Visible(index) => visible
            .get(*index)
            .and_then(|token| records.iter().find(|record| record.lifecycle == *token))
            .map_or(Duration::ZERO, |record| record.received_at),
        ColumnEntry::Departing(index) => departing
            .get(*index)
            .map_or(Duration::ZERO, |leaving| leaving.record.received_at),
    };
    let mut order: Vec<_> = (0..visible.len()).map(ColumnEntry::Visible).collect();
    // Newest first, so each insertion lands below the ones already placed rather than
    // displacing them.
    let mut leaving: Vec<_> = (0..departing.len()).collect();
    leaving.sort_by_key(|index| Reverse(departing[*index].record.received_at));
    for index in leaving {
        let entry = ColumnEntry::Departing(index);
        let arrival = arrival_of(&entry);
        let at = order
            .iter()
            .position(|placed| arrival_of(placed) <= arrival)
            .unwrap_or(order.len());
        order.insert(at, entry);
    }
    order.truncate(state.visible_capacity());
    order
}

/// What a press at each place in the column resolves to, or nothing where a leaving toast sits.
fn toast_tokens(
    state: &NotificationState,
    departing: &[DepartingToast],
) -> Vec<Option<LifecycleToken>> {
    toast_order(state, departing)
        .into_iter()
        .map(|entry| match entry {
            ColumnEntry::Visible(index) => state.visible_toasts().get(index).copied(),
            // A leaving toast is not a notification any more, so nothing a press could name.
            ColumnEntry::Departing(_) => None,
        })
        .collect()
}

fn toast_records<'a>(
    state: &'a NotificationState,
    departing: &'a [DepartingToast],
    measured: Measured<'a>,
) -> Vec<CardRecord<'a>> {
    let Measured {
        ages,
        widths,
        lines,
        action_widths,
        actions,
        arrivals,
        openings,
        expanded,
        ..
    } = measured;
    let now = measured.now;
    toast_order(state, departing)
        .into_iter()
        .filter_map(|entry| match entry {
            ColumnEntry::Visible(index) => {
                let token = state.visible_toasts().get(index)?;
                let record = state
                    .records()
                    .iter()
                    .find(|record| record.lifecycle == *token)?;
                Some(CardRecord {
                    age: age_at(ages, index),
                    app_name_width: width_at(widths, index),
                    body_lines: lines_at(lines, index),
                    actions: actions_at(actions, index, record.actions.as_slice()),
                    action_widths: action_widths_at(action_widths, index),
                    arrival: arrivals.get(index).copied().unwrap_or(1.0),
                    // At most one card in the column answers to this, so at most one is ever
                    // drawn at its opened height.
                    expanded: expanded == Some(*token),
                    opening: openings.get(index).copied().unwrap_or(1.0),
                    departure: 0.0,
                    // Read off the record at this frame's clock, so a paused toast holds its
                    // frozen fraction and a replaced one starts over with its rebuilt record.
                    expiry_fraction: record.expiry_fraction(now),
                    ..toast_card(record)
                })
            }
            ColumnEntry::Departing(index) => {
                let leaving = departing.get(index)?;
                Some(CardRecord {
                    // A card the user is watching leave is not one they are still reading, so it
                    // takes the room it was opened into with it.
                    expanded: false,
                    age: leaving.age.as_str(),
                    app_name_width: leaving.app_name_width,
                    body_lines: leaving.body_lines,
                    actions: &[],
                    action_widths: &[],
                    arrival: 1.0,
                    departure: leaving.motion.at(now),
                    // The snapshot's own clock state, uninvented: an expired card slides out
                    // with the empty bar it earned, not with one drawn back from nothing.
                    expiry_fraction: leaving.record.expiry_fraction(now),
                    ..toast_card(&leaving.record)
                })
            }
        })
        .collect()
}

/// Everything a toast card reads straight off its record.
fn toast_card(record: &NotificationRecord) -> CardRecord<'_> {
    CardRecord {
        // A body with more to read than two lines gets the control that opens it. What bounds the
        // column is the one-at-a-time rule and the budget the screen has room for, not refusing
        // to offer it at all.
        allows_expansion: true,
        id: record.lifecycle.id,
        app_name: record.app_name.as_str(),
        age: "",
        app_name_width: 0.0,
        body_lines: 0,
        icon_name: record.app_icon.as_str(),
        image: record.image.as_ref(),
        // A toast takes no keyboard focus: it is not a list, and nothing can be aimed at it.
        focused: false,
        // Its cross puts the toast away. The record stays, in the center, to come back to.
        deletes: false,
        desktop_entry: record.desktop_entry.as_str(),
        summary: record.summary.as_str(),
        body: record.body.as_str(),
        actions: record.actions.as_slice(),
        action_widths: &[],
        arrival: 1.0,
        departure: 0.0,
        opening: 1.0,
        // The paint fills this in with the frame's clock; measurement and hit paths have no
        // clock, and the bar they would compute moves no geometry anyway.
        expiry_fraction: None,
        links: record.body_links.as_slice(),
        urgency: record.urgency,
        // A toast is a live record by definition: always actionable.
        actionable: true,
        // Filled in per column entry: the runtime holds the one open card, and a snapshot on its
        // way out holds none.
        expanded: false,
    }
}

/// The identities of every record still live, for asking whether one history entry is among them.
///
/// A set built once rather than a scan repeated per entry: both callers below ask the same
/// question of every card they build, and answering it by walking the active records made that
/// work the product of the two lists rather than the sum — five hundred cards against a hundred
/// live records is fifty thousand comparisons to answer five hundred questions.
fn actionable_ids(state: &NotificationState) -> HashSet<NotificationId> {
    state
        .records()
        .iter()
        .map(|record| record.lifecycle.id)
        .collect()
}

fn card_records<'a>(
    state: &'a NotificationState,
    measured: Measured<'a>,
    expanded: &HashSet<NotificationId>,
    focused: Option<NotificationId>,
) -> Vec<CardRecord<'a>> {
    let Measured {
        ages,
        widths,
        lines,
        action_widths,
        actions,
        openings,
        ..
    } = measured;
    let actionable = actionable_ids(state);
    state
        .history()
        .iter()
        .enumerate()
        .map(|(index, entry)| CardRecord {
            allows_expansion: true,
            id: entry.id,
            app_name: entry.app_name.as_str(),
            age: age_at(ages, index),
            app_name_width: width_at(widths, index),
            body_lines: lines_at(lines, index),
            icon_name: entry.app_icon.as_str(),
            image: entry.image.as_ref(),
            focused: focused == Some(entry.id),
            // In the center there is nothing to close — the record itself is what goes.
            deletes: true,
            desktop_entry: entry.desktop_entry.as_str(),
            summary: entry.summary.as_str(),
            body: entry.body.as_str(),
            actions: actions_at(actions, index, entry.actions.as_slice()),
            action_widths: action_widths_at(action_widths, index),
            links: entry.body_links.as_slice(),
            urgency: entry.urgency,
            actionable: actionable.contains(&entry.id),
            // Never in the center: a record being read in the panel is not on its way anywhere,
            // so no history card ever wears a countdown bar.
            expiry_fraction: None,
            expanded: expanded.contains(&entry.id),
            // Nothing in the center arrives: it is a list somebody opened, and every card in it
            // was already there.
            arrival: 1.0,
            departure: 0.0,
            opening: openings.get(index).copied().unwrap_or(1.0),
        })
        .collect()
}

/// The exact constrained body run both notification hosts draw. Measurement and drawing must
/// agree, so activation, underlines, and rendering all go through this description.
fn body_text(body: &str, maximum_lines: u16) -> Text<'_> {
    Text {
        content: body,
        baseline: (0.0, 0.0),
        // Measurement only: wrapping depends on the font and its size, never on the ink, so
        // this asks for no palette rather than borrowing a colour it would not use.
        style: TextStyle::new(FontStack::UI, BODY_SIZE, Color::TRANSPARENT),
        constraint: Some(TextConstraint {
            maximum_width: body_width(),
            maximum_lines,
            alignment: TextAlignment::Start,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: &[],
    }
}

/// Marks each link with a rule under the glyphs it actually covers. A link scrolled past the
/// ellipsis has no caret positions and is silently skipped, because it is not on screen.
fn underlines(
    geometry: &ConstrainedTextGeometry,
    links: &[BodyLink],
    body: Rect,
    host_clip: Option<Rect>,
    factor: f32,
    colors: CardColors,
) -> Vec<RoundedRect> {
    let Some(first_baseline) = geometry.first_baseline() else {
        return Vec::new();
    };
    let clip = host_clip
        .and_then(|host| rect_intersection(body, host))
        .unwrap_or(body);
    let spans: Vec<TextRangeSpan> = links
        .iter()
        .flat_map(|link| geometry.range_spans(link.range.clone()))
        .collect();
    spans
        .into_iter()
        .map(|span| {
            let mut underline = RoundedRect::new(
                Rect::new(
                    body.x + span.x.start,
                    body.y + UNDERLINE_OFFSET + span.baseline - first_baseline,
                    span.x.end - span.x.start,
                    UNDERLINE_HEIGHT,
                ),
                CornerRadii::all(0.0),
                // The link's own ink, so the rule and the words it sits under are one thing. It
                // was the body's muted tone, which read as a rule somebody drew rather than as
                // part of the link.
                colors.link,
            );
            underline.clip = Some(Clip {
                bounds: clip,
                radii: CornerRadii::all(0.0),
            });
            underline.scaled(factor)
        })
        .collect()
}

fn rect_intersection(left: Rect, right: Rect) -> Option<Rect> {
    let x = left.x.max(right.x);
    let y = left.y.max(right.y);
    let right_edge = (left.x + left.width).min(right.x + right.width);
    let bottom = (left.y + left.height).min(right.y + right.height);
    (right_edge > x && bottom > y).then(|| Rect::new(x, y, right_edge - x, bottom - y))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolvedBodyActivation {
    Link(String),
    DefaultAction,
    Inert,
}

fn resolved_body_activation(
    links: &[BodyLink],
    geometry: &ConstrainedTextGeometry,
    x: f32,
    y: f32,
    has_default_action: bool,
) -> ResolvedBodyActivation {
    match resolve_body_activation(links, geometry, x, y, has_default_action) {
        BodyActivation::Link(target) => ResolvedBodyActivation::Link(target.to_owned()),
        BodyActivation::DefaultAction => ResolvedBodyActivation::DefaultAction,
        BodyActivation::Inert => ResolvedBodyActivation::Inert,
    }
}

fn body_geometries(
    renderer: Option<&mut Renderer>,
    records: &[CardRecord<'_>],
) -> Vec<Option<ConstrainedTextGeometry>> {
    let Some(renderer) = renderer else {
        return Vec::new();
    };
    records
        .iter()
        .map(|record| {
            if record.links.is_empty() {
                None
            } else {
                renderer
                    .constrained_text_geometry(body_text(record.body, record.shaped_body_lines()))
                    .ok()
            }
        })
        .collect()
}

fn refined_card_hover(
    zone: CardZone,
    card: &crate::features::notifications::card::Card,
    record: &CardRecord<'_>,
    geometry: Option<&ConstrainedTextGeometry>,
    x: f32,
    y: f32,
) -> CardZone {
    if zone != CardZone::Body {
        return zone;
    }
    let has_default_action = record.actionable
        && record
            .actions
            .iter()
            .any(|action| action.key == DEFAULT_ACTION);
    let Some(geometry) = geometry else {
        return if has_default_action {
            CardZone::WholeCard
        } else {
            CardZone::Surface
        };
    };
    let (x, y) = card.body_position(x, y);
    match resolve_body_activation(record.links, geometry, x, y, has_default_action) {
        BodyActivation::Link(_) => CardZone::Body,
        BodyActivation::DefaultAction => CardZone::WholeCard,
        BodyActivation::Inert => CardZone::Surface,
    }
}

fn refined_toast_hover(
    stack: ToastStack,
    hover: Option<(usize, CardZone)>,
    records: &[CardRecord<'_>],
    geometries: &[Option<ConstrainedTextGeometry>],
    x: f32,
    y: f32,
) -> Option<(usize, CardZone)> {
    let (index, zone) = hover?;
    let cards = stack.cards(records);
    let card = cards.get(index)?;
    let record = records.get(index)?;
    Some((
        index,
        refined_card_hover(
            zone,
            card,
            record,
            geometries.get(index).and_then(Option::as_ref),
            x,
            y,
        ),
    ))
}

fn refined_center_hover(
    layout: CenterLayout,
    hover: Option<CenterZone>,
    records: &[CardRecord<'_>],
    geometries: &[Option<ConstrainedTextGeometry>],
    scroll_offset: f32,
    x: f32,
    y: f32,
) -> Option<CenterZone> {
    let Some(CenterZone::Card(index, zone)) = hover else {
        return hover;
    };
    let row = layout
        .rows(records, scroll_offset)
        .into_iter()
        .find(|row| row.index == index)?;
    let record = records.get(index)?;
    Some(CenterZone::Card(
        index,
        refined_card_hover(
            zone,
            &row.card,
            record,
            geometries.get(index).and_then(Option::as_ref),
            x,
            y,
        ),
    ))
}

/// Hands a validated target to the desktop handler with literal arguments and no shell. The
/// scheme was restricted when the body was sanitized; this is only the delivery.
fn open_target(target: &str) {
    let argv = [String::from("xdg-open"), target.to_owned()];
    match crate::platform::process::command_for(&argv, false, None) {
        Ok(command) => {
            if let Err(error) = crate::platform::process::spawn(command) {
                log::line(
                    Level::Error,
                    "notifications.link",
                    &format!("unable to open a link: {error}"),
                );
            }
        }
        Err(error) => log::line(
            Level::Error,
            "notifications.link",
            &format!("unable to open a link: {error}"),
        ),
    }
}

/// Builds the icon key for each placed card, submitting a decode when the cache has none.
///
/// It takes the cache and worker rather than the whole runtime so the caller can keep holding
/// the borrowed records it is drawing.
fn card_icons(
    cache: &mut IconCache,
    worker: Option<&IconWorker>,
    slots: &[(Rect, CardRecord<'_>)],
    factor: f32,
) -> Vec<Option<IconBitmapKey>> {
    slots
        .iter()
        .map(|(bounds, record)| {
            if record.icon_name.is_empty() && record.desktop_entry.is_empty() {
                return None;
            }
            let size = (bounds.width * factor).round().max(1.0) as u32;
            let key = IconBitmapKey {
                desktop_entry: record.desktop_entry.to_owned(),
                icon_name: record.icon_name.to_owned(),
                theme_dir: String::new(),
                width: size,
                height: size,
            };
            if cache.contains_pixels(&key) {
                cache.touch(&key);
            } else if !cache.contains_failure(&key)
                && !cache.contains_pending(&key)
                && let Some(worker) = worker
                && cache.begin_request(key.clone(), 0)
            {
                // One decode per key. A submission the queue refused is not in flight, so its
                // mark comes back off — left on, the key could never be asked for again, and
                // the fallback glyph would be permanent instead of momentary.
                if worker.submit(IconRequest {
                    key: key.clone(),
                    generation: 0,
                }) != Admission::Accepted
                {
                    cache.complete_request(&key, 0);
                }
            }
            Some(key)
        })
        .collect()
}

fn scaled_rect(rect: Rect, factor: f32) -> Rect {
    Rect::new(
        rect.x * factor,
        rect.y * factor,
        rect.width * factor,
        rect.height * factor,
    )
}

fn center_offset_for_focus(
    layout: CenterLayout,
    scroll_offset: f32,
    records: &[CardRecord<'_>],
    focus: Option<NotificationId>,
) -> f32 {
    focus
        .and_then(|focus| records.iter().position(|record| record.id == focus))
        .map_or_else(
            || layout.clamp_scroll_offset(scroll_offset, records),
            |index| layout.reveal(scroll_offset, index, records),
        )
}

/// Pairs each reserved slot with whatever the cache has for it. A missing bitmap is normal:
/// the glyph fallback covers both "still decoding" and "no icon exists".
fn render_icons<'a>(
    slots: &'a [(Rect, CardRecord<'a>)],
    keys: &'a [Option<IconBitmapKey>],
    cache: &'a IconCache,
    factor: f32,
    colors: CardColors,
) -> Vec<RenderIcon<'a>> {
    slots
        .iter()
        .zip(keys)
        .map(|((bounds, record), key)| RenderIcon {
            // An attached picture outranks the application's icon, and needs no cache: it
            // arrived decoded and is already held by the record it belongs to.
            bitmap: record.image.is_none().then_some(key.as_ref()).flatten(),
            pixels: match record.image {
                Some(image) => Some(image),
                None => key.as_ref().and_then(|key| cache.pixels(key)),
            },
            bounds: scaled_rect(*bounds, factor),
            clip: None,
            fallback: IconGlyph {
                rotation: 0.0,
                content: ICON_FALLBACK,
                visual_bounds: scaled_rect(*bounds, factor),
                style: TextStyle::new(
                    FontStack::SYMBOLS,
                    bounds.height * factor,
                    colors.text_muted,
                ),
            },
        })
        .collect()
}

/// Wall-clock seconds since the epoch, used only to describe how old a record is. A clock that
/// is unset or before the epoch yields zero rather than a wrapped age.
fn wall_clock_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn fixed_point(x: i32, y: i32) -> (f32, f32) {
    (
        (x >> WL_FIXED_FRACTION_BITS) as f32,
        (y >> WL_FIXED_FRACTION_BITS) as f32,
    )
}

fn close_reason_code(reason: CloseReason) -> u32 {
    match reason {
        CloseReason::Expired => 1,
        CloseReason::Dismissed => 2,
        CloseReason::Requested => 3,
        CloseReason::Undefined => 4,
    }
}

unsafe fn app(data: *mut c_void) -> Option<&'static mut ResidentRuntime> {
    unsafe { data.cast::<ResidentRuntime>().as_mut() }
}
unsafe extern "C" fn registry_global(
    data: *mut c_void,
    registry: *mut wl_registry,
    global: u32,
    interface: *const c_char,
    version: u32,
) {
    let Some(app) = (unsafe { app(data) }) else {
        return;
    };
    if interface.is_null() {
        return;
    }
    let Ok(interface) = (unsafe { CStr::from_ptr(interface) }).to_str() else {
        return;
    };
    unsafe {
        match interface {
            "wl_compositor" if app.compositor.is_null() => {
                let bound = version.min(3);
                app.compositor = registry_bind(
                    registry,
                    global,
                    c"wl_compositor".as_ptr(),
                    bound,
                    &raw const wl_compositor_interface,
                )
                .cast();
                if !app.compositor.is_null() {
                    app.compositor_version = bound;
                    app.compositor_global = Some(global);
                }
            }
            "zwlr_layer_shell_v1" if app.layer_shell.is_null() => {
                let bound = version.min(4);
                app.layer_shell = registry_bind(
                    registry,
                    global,
                    c"zwlr_layer_shell_v1".as_ptr(),
                    bound,
                    &raw const ZWLR_LAYER_SHELL_V1_INTERFACE,
                )
                .cast();
                if !app.layer_shell.is_null() {
                    app.layer_shell_version = bound;
                    app.layer_shell_global = Some(global);
                }
            }
            "hyprland_focus_grab_manager_v1" if app.focus_grab_manager.is_null() => {
                app.focus_grab_manager = registry_bind(
                    registry,
                    global,
                    c"hyprland_focus_grab_manager_v1".as_ptr(),
                    1,
                    &raw const HYPRLAND_FOCUS_GRAB_MANAGER_V1_INTERFACE,
                )
                .cast();
                app.focus_grab_manager_global = Some(global);
            }
            "wp_cursor_shape_manager_v1" if app.cursor_shape_manager.is_null() => {
                app.cursor_shape_manager = registry_bind(
                    registry,
                    global,
                    c"wp_cursor_shape_manager_v1".as_ptr(),
                    1,
                    &raw const WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
                )
                .cast();
                if !app.cursor_shape_manager.is_null() {
                    app.cursor_shape_manager_global = Some(global);
                    app.sync_cursor_shape_device();
                }
            }
            "ext_idle_notifier_v1" if app.idle_notifier.is_null() => {
                app.idle_notifier = idle_notifier_bind(registry, global, version);
                if app.idle_notifier.is_null() {
                    app.log.state(
                        "session.idle",
                        "the idle notifier could not be bound; the screen will not lock itself",
                    );
                } else {
                    app.idle_notifier_global = Some(global);
                    app.sync_idle_notification();
                }
            }
            "wl_seat" if app.seat.is_null() => {
                let bound = version.min(5);
                app.seat = registry_bind(
                    registry,
                    global,
                    c"wl_seat".as_ptr(),
                    bound,
                    &raw const wl_seat_interface,
                )
                .cast();
                let listener = &app.seat_listener;
                if app.seat.is_null() || add_listener(app.seat.cast(), listener, data).is_err() {
                    app.release_seat();
                } else {
                    app.seat_global = Some(global);
                    // The notification is tied to a seat, so it can only be asked for once there
                    // is one. A seat arriving after the notifier is the ordinary order.
                    app.sync_idle_notification();
                }
            }
            "wl_output" => {
                let proxy: *mut wl_output = registry_bind(
                    registry,
                    global,
                    c"wl_output".as_ptr(),
                    version.min(4),
                    &raw const wl_output_interface,
                )
                .cast();
                let listener = &app.output_listener;
                if proxy.is_null() {
                    return;
                }
                if add_listener(proxy.cast(), listener, data).is_err() {
                    // SAFETY: the output proxy was just bound and remains locally owned.
                    proxy_destroy(proxy.cast());
                    return;
                }
                app.register_output(global, proxy);
            }
            _ => {}
        }
    }
}
unsafe extern "C" fn registry_remove(data: *mut c_void, _: *mut wl_registry, global: u32) {
    if let Some(app) = unsafe { app(data) } {
        if app.seat_global == Some(global) {
            app.release_seat();
            return;
        }
        // Feature-local like the cursor shape beside it: losing the notifier costs the screen its
        // habit of covering itself, and nothing else this runtime draws or answers.
        if app.idle_notifier_global == Some(global) {
            app.release_idle_notification();
            // SAFETY: this global's proxy is being destroyed because the compositor removed it.
            unsafe { proxy_destroy(app.idle_notifier.cast()) };
            app.idle_notifier = ptr::null_mut();
            app.idle_notifier_global = None;
            return;
        }
        // Independent of presentation: losing the hint-only cursor-shape protocol degrades one
        // cosmetic affordance, not the notification or bar surfaces themselves.
        if app.cursor_shape_manager_global == Some(global) {
            app.destroy_cursor_shape_device();
            // SAFETY: this global's proxy is being destroyed because the compositor removed it.
            unsafe { proxy_destroy(app.cursor_shape_manager.cast()) };
            app.cursor_shape_manager = ptr::null_mut();
            app.cursor_shape_manager_global = None;
            return;
        }
        // Feature-local like the two above: losing the grab protocol costs a panel the click
        // outside it that closes it, and nothing this runtime draws.
        if app.focus_grab_manager_global == Some(global) {
            app.release_focus_grab_manager();
            return;
        }
        if app.compositor_global == Some(global) || app.layer_shell_global == Some(global) {
            if app.compositor_global == Some(global) {
                unsafe { proxy_destroy(app.compositor.cast()) };
                app.compositor = ptr::null_mut();
                // The name is forgotten with the proxy, as every other global here does: a
                // registry name can be handed out again, and a stale one would answer for
                // whatever takes it next.
                app.compositor_global = None;
            }
            if app.layer_shell_global == Some(global) {
                unsafe { proxy_destroy(app.layer_shell.cast()) };
                app.layer_shell = ptr::null_mut();
                app.layer_shell_global = None;
            }
            app.presentation_disabled = true;
            app.disable_presentation();
            return;
        }
        app.remove_output(global);
    }
}
unsafe extern "C" fn output_geometry(
    _: *mut c_void,
    _: *mut wl_output,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: *const c_char,
    _: *const c_char,
    _: i32,
) {
}
/// Records the height of an output's current mode, which is how long its toast column can be.
///
/// Only the current mode: a compositor advertises every mode it can drive, and the others are a
/// list of what the screen could be rather than what it is.
unsafe extern "C" fn output_mode(
    data: *mut c_void,
    output: *mut wl_output,
    flags: u32,
    _: i32,
    height: i32,
    _: i32,
) {
    if flags & WL_OUTPUT_MODE_CURRENT == 0 {
        return;
    }
    if let Some(app) = unsafe { app(data) }
        && let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output)
    {
        entry.height = height.max(0);
    }
}
unsafe extern "C" fn output_done(data: *mut c_void, _: *mut wl_output) {
    if let Some(app) = unsafe { app(data) } {
        app.resolve_presentation();
    }
}
unsafe extern "C" fn output_scale(data: *mut c_void, output: *mut wl_output, scale: i32) {
    if let Some(app) = unsafe { app(data) } {
        if let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output) {
            entry.scale = scale.max(1);
        }
        app.resolve_presentation();
    }
}
unsafe extern "C" fn output_name(data: *mut c_void, output: *mut wl_output, name: *const c_char) {
    if let Some(app) = unsafe { app(data) }
        && !name.is_null()
        && let Ok(name) = unsafe { CStr::from_ptr(name) }.to_str()
        && let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output)
        && entry.name != name
    {
        let global = entry.global;
        entry.name = name.to_owned();
        app.bars.mark_output_dirty(global);
    }
}
unsafe extern "C" fn output_description(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}
/// Which of this shell's surfaces a layer event is about.
///
/// A value rather than a chain of `else if`, because the chain had a hole in it: toasts, the
/// center and the bars were each named and the pairing question was not, so a configure meant for
/// it fell through to nothing. Nothing is a legitimate answer here — a layer this shell no longer
/// owns still sends its last events — which is exactly why a missing arm looked like one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayerOwner {
    Toast,
    Wallpaper,
    Center,
    Prompt,
    Bar,
    None,
}

fn layer_owner(app: &ResidentRuntime, layer: *mut zwlr_layer_surface_v1) -> LayerOwner {
    if app
        .toasts
        .toasts()
        .iter()
        .any(|t| t.surface.owns_layer(layer))
    {
        LayerOwner::Toast
    } else if app.center.owns_layer(layer) {
        LayerOwner::Center
    } else if app.prompt.owns_layer(layer) {
        LayerOwner::Prompt
    } else if app.bars.bars().iter().any(|b| b.surface.owns_layer(layer)) {
        LayerOwner::Bar
    } else if app.wallpapers.find_layer_ref(layer) {
        LayerOwner::Wallpaper
    } else {
        LayerOwner::None
    }
}

unsafe extern "C" fn layer_configure(
    data: *mut c_void,
    layer: *mut zwlr_layer_surface_v1,
    serial: u32,
    width: u32,
    height: u32,
) {
    let Some(app) = (unsafe { app(data) }) else {
        return;
    };
    // SAFETY: the acknowledged proxy is the live layer surface that sent this configure.
    unsafe {
        match layer_owner(app, layer) {
            LayerOwner::Toast => {
                if let Some(toast) = app.toasts.find_layer(layer) {
                    toast.surface.configure(serial, width, height);
                }
            }
            LayerOwner::Wallpaper => {
                if let Some(wallpaper) = app.wallpapers.find_layer(layer) {
                    wallpaper.surface.configure(serial, width, height);
                }
            }
            LayerOwner::Center => app.center.configure(serial, width, height),
            // The pairing question. Missing from this chain, its surface was created, given a
            // size and committed — and then never acknowledged, so it never counted as
            // configured, so it could never render. BlueZ asked, the shell answered nothing, and
            // the only place that showed was the other device timing out.
            LayerOwner::Prompt => app.prompt.configure(serial, width, height),
            LayerOwner::Bar => {
                if let Some(bar) = app.bars.find_layer(layer) {
                    bar.surface.configure(serial, width, height);
                }
            }
            LayerOwner::None => {}
        }
    }
}
unsafe extern "C" fn layer_closed(data: *mut c_void, layer: *mut zwlr_layer_surface_v1) {
    if let Some(app) = unsafe { app(data) } {
        // A closed center is a feature-local dismissal, not a presentation failure.
        if app.center.owns_layer(layer) {
            app.close_center_presentation();
            return;
        }
        // And a closed question is the compositor taking the dialog away, which is the same
        // thing as nobody answering it: the device is told rather than left waiting.
        if app.prompt.owns_layer(layer) {
            app.fail_pairing("the compositor closed the pairing question");
            return;
        }
        // A bar that the compositor closes takes only its own output's bar with it. Falling
        // through here would disable every notification surface instead.
        if let Some(global) = app.bars.find_layer(layer).map(|bar| bar.output_global) {
            app.destroy_bar(global);
            return;
        }
        // Likewise, a closed toast column takes only its own output's column with it.
        if let Some(global) = app
            .toasts
            .find_layer(layer)
            .map(|toast| toast.output_global)
        {
            app.destroy_toast(global);
            return;
        }
        // A background shares this listener, but its closure is local to that output too.
        if let Some(global) = app
            .wallpapers
            .find_layer(layer)
            .map(|wallpaper| wallpaper.output_global)
        {
            app.destroy_wallpaper(global);
            return;
        }
        app.presentation_disabled = true;
    }
}
unsafe extern "C" fn seat_capabilities(data: *mut c_void, seat: *mut wl_seat, capabilities: u32) {
    let Some(app) = (unsafe { app(data) }) else {
        return;
    };
    let has_pointer = capabilities & WL_SEAT_CAPABILITY_POINTER != 0;
    if has_pointer && app.pointer.is_null() {
        // SAFETY: the seat is live and this client owns the returned pointer proxy.
        app.pointer = unsafe { seat_get_pointer(seat) };
        let listener = &app.pointer_listener;
        if app.pointer.is_null()
            || unsafe { add_listener(app.pointer.cast(), listener, data) }.is_err()
        {
            app.release_pointer();
        } else {
            app.sync_cursor_shape_device();
        }
    } else if !has_pointer && !app.pointer.is_null() {
        app.release_pointer();
    }
    let has_keyboard = capabilities & WL_SEAT_CAPABILITY_KEYBOARD != 0;
    if has_keyboard && app.keyboard.is_null() {
        // SAFETY: the seat is live and this client owns the returned keyboard proxy.
        app.keyboard = unsafe { seat_get_keyboard(seat) };
        let listener = &app.keyboard_listener;
        if app.keyboard.is_null()
            || unsafe { add_listener(app.keyboard.cast(), listener, data) }.is_err()
        {
            app.release_keyboard();
            return;
        }
        match XkbKeyboard::new() {
            Ok(keyboard) => app.xkb = Some(keyboard),
            Err(error) => app.log.error(
                "notifications.keyboard",
                &format!("the center has no keyboard: {error}"),
            ),
        }
    } else if !has_keyboard && !app.keyboard.is_null() {
        app.release_keyboard();
    }
}
unsafe extern "C" fn seat_name(_: *mut c_void, _: *mut wl_seat, _: *const c_char) {}
/// The seat has been quiet for the configured stretch, so the screen covers itself.
///
/// A lock that is already up is not disturbed: `start_lock` answers `AlreadyRunning` and returns,
/// which is also why nothing here has to destroy the notification while the screen is covered.
/// The compositor will not send this twice without a `resumed` in between, so an idle stretch
/// that outlasts an unlock cannot arrive as a second request either.
unsafe extern "C" fn idle_notification_idled(data: *mut c_void, _: *mut ext_idle_notification_v1) {
    if let Some(app) = unsafe { app(data) } {
        app.log
            .state("session.idle", "the seat went quiet; covering the screen");
        app.start_lock(LockReason::Asked);
    }
}
/// Somebody touched the seat again. Nothing to do: the timeout restarts on its own, and the lock
/// screen — if this woke one — is opened by the password rather than by activity.
unsafe extern "C" fn idle_notification_resumed(_: *mut c_void, _: *mut ext_idle_notification_v1) {}
unsafe extern "C" fn pointer_enter(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    surface: *mut wl_surface,
    x: i32,
    y: i32,
) {
    if let Some(app) = unsafe { app(data) } {
        app.pointer_axis.reset();
        // The cursor-shape protocol requires the latest *enter* serial specifically; never a
        // later button or axis serial. This is the only place that ever writes it.
        app.pointer_serial = serial;
        app.pointer_focus = if surface.is_null() {
            PointerFocus::None
        } else if surface == app.prompt.surface {
            PointerFocus::Prompt
        } else if surface == app.center.surface {
            PointerFocus::Center
        } else if app.toasts.find_surface(surface).is_some() {
            PointerFocus::Toast(surface)
        } else if app.bars.find_surface(surface).is_some() {
            PointerFocus::Bar(surface)
        } else {
            PointerFocus::None
        };
        if app.pointer_focus == PointerFocus::Prompt {
            // The fact the last four attempts at this surface were all missing: whether the seat
            // ever offers it a pointer at all.
            app.log.state(
                "bluetooth.prompt.pointer",
                "the pointer reached the question",
            );
        }
        app.pointer_position = fixed_point(x, y);
        // On enter the cursor is undefined until this client announces one; the compositor
        // keeps showing the previous client's cursor otherwise. Hover resolution stays at
        // `pointer_frame` and only speaks on change, so the announcement must happen here.
        app.apply_cursor_shape(WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT);
    }
}
unsafe extern "C" fn pointer_leave(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app(data) } {
        // `clear_hover` drops the pointer focus itself, before it repaints anything.
        app.clear_hover();
        app.pointer_axis.reset();
    }
}
unsafe extern "C" fn pointer_motion(data: *mut c_void, _: *mut wl_pointer, _: u32, x: i32, y: i32) {
    if let Some(app) = unsafe { app(data) } {
        app.pointer_position = fixed_point(x, y);
    }
}
unsafe extern "C" fn pointer_button(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: u32,
    button: u32,
    state: u32,
) {
    if state != WL_POINTER_BUTTON_STATE_PRESSED {
        return;
    }
    let Some(app) = (unsafe { app(data) }) else {
        return;
    };
    let (x, y) = app.pointer_position;
    match (button, app.pointer_focus) {
        (BTN_LEFT, PointerFocus::Center) => app.press_center(x, y),
        (BTN_LEFT, PointerFocus::Prompt) => app.press_prompt(x, y),
        (BTN_LEFT, PointerFocus::Toast(surface)) => app.press_toast(surface, x, y),
        (BTN_LEFT, PointerFocus::Bar(surface)) => app.press_bar(surface, x, y),
        (BTN_RIGHT, PointerFocus::Bar(surface)) => app.press_bar_secondary(surface, x, y),
        // Only a tray item answers the middle button: the specification gives it its own
        // meaning there — `SecondaryActivate`, most often play/pause or a quick toggle.
        (BTN_MIDDLE, PointerFocus::Bar(surface)) => app.press_bar_tertiary(surface, x, y),
        _ => {}
    }
}
unsafe extern "C" fn pointer_axis(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    axis: u32,
    value: i32,
) {
    if let Some(app) = unsafe { app(data) }
        && crate::runtime::scroll::narrating()
    {
        let focus = app.pointer_focus;
        log::line(
            Level::Debug,
            "scroll",
            &format!("axis {axis} value {value} over {focus:?}"),
        );
    }
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL
        && let Some(app) = unsafe { app(data) }
        && matches!(
            app.pointer_focus,
            PointerFocus::Center | PointerFocus::Bar(_)
        )
    {
        app.pointer_axis.accumulate(value);
    }
}
unsafe extern "C" fn pointer_frame(data: *mut c_void, _: *mut wl_pointer) {
    if let Some(app) = unsafe { app(data) } {
        let steps = app.pointer_axis.frame(app.now());
        app.apply_axis_steps(steps);
        // The coalescing point every motion in this batch settles at, same as scroll above.
        // Resolved after scrolling, so hover reflects the center's post-scroll layout.
        app.resolve_hover();
    }
}
/// What the compositor says is about to scroll, which is the difference between fifteen units
/// meaning a wheel detent and fifteen units meaning fifteen pixels of finger.
///
/// It arrives before the batch it describes, and this used to throw it away — on both surfaces.
/// The one device whose numbers needed it was therefore the one device read as if it were the
/// other.
unsafe extern "C" fn pointer_axis_source(data: *mut c_void, _: *mut wl_pointer, source: u32) {
    if let Some(app) = unsafe { app(data) } {
        app.pointer_axis.source(AxisSource::from_wayland(source));
    }
}
unsafe extern "C" fn pointer_axis_stop(data: *mut c_void, _: *mut wl_pointer, _: u32, axis: u32) {
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL
        && let Some(app) = unsafe { app(data) }
    {
        // Noted, not acted on: a finger pausing is not a scroll, and what it gathered belongs to
        // whatever arrives next. Taking a step here is what made a slow swipe do nothing at all.
        app.pointer_axis.end_gesture();
        app.resolve_hover();
    }
}
unsafe extern "C" fn pointer_axis_discrete(
    data: *mut c_void,
    _: *mut wl_pointer,
    axis: u32,
    discrete: i32,
) {
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL
        && let Some(app) = unsafe { app(data) }
    {
        app.pointer_axis.discrete(discrete);
    }
}
/// The compositor reports that a press landed outside every whitelisted surface. That gesture
/// means dismiss, and it is the only way the center closes by pointer.
unsafe extern "C" fn focus_grab_cleared(data: *mut c_void, _: *mut hyprland_focus_grab_v1) {
    let Some(app) = (unsafe { app(data) }) else {
        return;
    };
    // Whose grab this was, before letting go of it. The proxy is inert once cleared, so holding
    // it would leave `sync_focus_grab` believing input is still ours to hand out.
    let was_center = app.focus_grabbed == app.center.surface;
    app.release_focus_grab();
    // Only the center's own grab dismisses the center. A question holds one too and covers the
    // whole output, so nothing about that one being cleared says a press landed outside a panel.
    if was_center && app.state.center_open() {
        app.close_center_presentation();
        app.try_render();
        return;
    }
    // A question outliving its grab would be a question nobody can press, so it asks again.
    app.sync_focus_grab();
}
unsafe extern "C" fn keyboard_keymap(
    data: *mut c_void,
    _: *mut wl_keyboard,
    format: u32,
    fd: i32,
    size: u32,
) {
    let Some(app) = (unsafe { app(data) }) else {
        XkbKeyboard::close_keymap_fd(fd);
        return;
    };
    let Some(keyboard) = app.xkb.as_mut() else {
        // Nothing can consume the keymap, so its descriptor must still be released.
        XkbKeyboard::close_keymap_fd(fd);
        return;
    };
    if let Err(error) = keyboard.install_keymap(format, fd, size) {
        app.log.error(
            "notifications.keyboard",
            &format!("the center keymap is unusable: {error}"),
        );
        app.xkb = None;
    }
}
unsafe extern "C" fn keyboard_enter(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    surface: *mut wl_surface,
    _: *mut c_void,
) {
    if let Some(app) = unsafe { app(data) } {
        app.keyboard_on_prompt = !surface.is_null() && surface == app.prompt.surface;
        app.keyboard_on_center = !surface.is_null() && surface == app.center.surface;
    }
}
unsafe extern "C" fn keyboard_leave(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app(data) } {
        app.keyboard_on_center = false;
        app.keyboard_on_prompt = false;
    }
}
unsafe extern "C" fn keyboard_key(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: u32,
    key: u32,
    state: u32,
) {
    if state != WL_KEYBOARD_KEY_STATE_PRESSED {
        return;
    }
    let Some(app) = (unsafe { app(data) }) else {
        return;
    };
    // The question wins where both are up. Something outside is waiting on it, and a keystroke
    // meant for an answer must not scroll a list instead.
    if app.keyboard_on_prompt {
        app.press_prompt_key(key);
    } else if app.keyboard_on_center {
        app.press_center_key(key);
    }
}
unsafe extern "C" fn keyboard_modifiers(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    depressed: u32,
    latched: u32,
    locked: u32,
    group: u32,
) {
    if let Some(app) = unsafe { app(data) }
        && let Some(keyboard) = app.xkb.as_mut()
    {
        keyboard.update_modifiers(depressed, latched, locked, group);
    }
}
unsafe extern "C" fn keyboard_repeat_info(_: *mut c_void, _: *mut wl_keyboard, _: i32, _: i32) {}
unsafe extern "C" fn shutdown_sync_done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
    if data.is_null() {
        // SAFETY: the callback is the live object which invoked this listener and fires once.
        unsafe { proxy_destroy(callback.cast()) };
        return;
    }
    // SAFETY: data points to the stack-owned ShutdownSync kept live by the bounded drain loop.
    let sync = unsafe { &*data.cast::<ShutdownSync>() };
    if sync.acknowledge(callback) {
        // SAFETY: the callback is the live object which invoked this listener and fires once.
        unsafe { proxy_destroy(callback.cast()) };
    }
}
unsafe extern "C" fn frame_done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
    if let Some(app) = unsafe { app(data) } {
        unsafe { proxy_destroy(callback.cast()) };
        if app.retire_frame(callback) {
            app.try_render();
        }
    }
}

#[cfg(test)]
mod tests {
    /// Every native/reducer recovery scenario runs in a spawned test process with private
    /// HOME/XDG and bus addresses. The parent never constructs a resident or bus owner.
    ///
    /// Its files live in a private directory of its own under the temporary directory, never in
    /// the build tree, which a checkout need not have. Without a bus daemon and a bus client
    /// installed there is nothing to recover against: it says so on standard error, where the
    /// summary shows it, and stops.
    #[test]
    fn notification_recovery_isolated() {
        use std::fs;
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        use std::process::{Command, Stdio};
        const TEST: &str = "runtime::resident::tests::notification_recovery_isolated";
        const DBUS_DAEMON: &str = "/usr/bin/dbus-daemon";
        const GDBUS: &str = "/usr/bin/gdbus";
        /// What every run directory is named for, so a child refuses one the parent did not make.
        const RUN_PREFIX: &str = "rhyven-recovery-";
        /// The whole scenario, in the child, from its first step to its last. Generous because
        /// it starts a bus daemon three times and a client and a contender besides, and the suite
        /// may be running at the lowest priority with every other test beside it.
        const SCENARIO_DEADLINE: Duration = Duration::from_secs(60);
        /// The parent's, well past the child's: the child's own deadline fails it first, and its
        /// unwinding stops the daemons and clients it started, which a kill from here would orphan.
        const CHILD_DEADLINE: Duration = Duration::from_secs(120);
        struct OwnedChild(std::process::Child);
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        fn until(context: Option<&GlibContext>, deadline: Instant, mut done: impl FnMut() -> bool) {
            loop {
                let dispatched = context.is_some_and(GlibContext::iterate);
                if done() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "isolated recovery deadline expired"
                );
                // Asleep rather than spinning while nothing is due: the daemon, the client and
                // the contender this waits on share the machine with the rest of the suite.
                if !dispatched {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        fn dispose(owner: NotificationDbus, context: &GlibContext, deadline: Instant) {
            let disposed = owner.test_lifetime();
            drop(owner);
            until(Some(context), deadline, disposed);
        }
        fn private_home(command: &mut Command, directory: &std::path::Path) {
            for key in [
                "HOME",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
                "XDG_CACHE_HOME",
                "XDG_RUNTIME_DIR",
            ] {
                let path = directory.join(key);
                fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
                command.env(key, path);
            }
        }
        fn wait(child: &mut OwnedChild, deadline: Instant) {
            loop {
                if let Some(status) = child.0.try_wait().unwrap() {
                    assert!(status.success(), "isolated child failed: {status}");
                    break;
                }
                assert!(Instant::now() < deadline, "isolated child deadline expired");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        fn executable(path: &str) -> bool {
            fs::metadata(path).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        }
        fn test_command() -> Command {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", TEST, "--nocapture"]);
            command
        }
        let role = std::env::var("RHYVEN_RECOVERY_ROLE").unwrap_or_default();
        if role.is_empty() {
            if let Some(missing) = [DBUS_DAEMON, GDBUS]
                .into_iter()
                .find(|program| !executable(program))
            {
                // Straight to the descriptor: libtest keeps what the print macros write for a
                // test that passes, and a skip nobody sees reads as a pass.
                use std::io::Write;
                let _ = writeln!(
                    std::io::stderr(),
                    "{TEST}: skipped, {missing} is not installed"
                );
                return;
            }
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let run =
                std::env::temp_dir().join(format!("{RUN_PREFIX}{}-{nonce}", std::process::id()));
            // `create`, never `create_all`: a collision, a planted symlink included, is refused
            // rather than followed — and only a directory this test created is one it removes.
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&run)
                .expect("a private fixture directory");
            struct OwnedRun(std::path::PathBuf);
            impl Drop for OwnedRun {
                fn drop(&mut self) {
                    // `remove_dir_all` unlinks a symlink inside the tree rather than following it.
                    let removed = fs::remove_dir_all(&self.0);
                    if !std::thread::panicking() {
                        removed.expect("owned fixture cleanup");
                    }
                }
            }
            let run = OwnedRun(run);
            let mut command = test_command();
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                // The child's temporary directory is the one its run directory was made in.
                .env("TMPDIR", std::env::temp_dir())
                .env("RHYVEN_RECOVERY_ROLE", "scenario")
                .env("RHYVEN_RECOVERY_RUN", &run.0);
            private_home(&mut command, &run.0);
            // Abstract sockets avoid sockaddr_un's pathname limit without another output path.
            let address = format!(
                "unix:abstract=rhyven-recovery-{}-{nonce}",
                std::process::id()
            );
            command
                .env("DBUS_SESSION_BUS_ADDRESS", &address)
                .env("DBUS_SYSTEM_BUS_ADDRESS", &address);
            let mut child = OwnedChild(command.spawn().unwrap());
            wait(&mut child, Instant::now() + CHILD_DEADLINE);
            return;
        }
        let run = std::path::PathBuf::from(std::env::var_os("RHYVEN_RECOVERY_RUN").unwrap());
        // Only a directory the parent made for this run: private, directly in the temporary
        // directory, under this fixture's prefix, and no symlink to somewhere else.
        let metadata = fs::symlink_metadata(&run).unwrap();
        assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
        assert_eq!(
            metadata.permissions().mode() & 0o077,
            0,
            "{}",
            run.display()
        );
        assert_eq!(run.parent(), Some(std::env::temp_dir().as_path()));
        assert!(
            run.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(RUN_PREFIX)),
            "{}",
            run.display()
        );
        let context = GlibContext::new().unwrap();
        let deadline = Instant::now() + SCENARIO_DEADLINE;
        if role == "contender" {
            let owner = NotificationDbus::new(&context).unwrap();
            until(Some(&context), deadline, || owner.owns_name());
            fs::write(run.join("contender-ready"), b"ready").unwrap();
            until(Some(&context), deadline, || {
                run.join("release-contender").exists()
            });
            dispose(owner, &context, deadline);
            return;
        }
        assert_eq!(role, "scenario");
        // This constructor cannot acquire any native name; private HOME also isolates theme reads.
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("inert startup".into())).unwrap();
        runtime.dbus = Some(NotificationDbus::inert());
        runtime.reduce_dbus_requests(vec![DbusRequest::NameReleased]);
        assert!(
            !runtime.attempt_notification_service(Duration::ZERO, |_| panic!("contended owner"))
        );
        runtime
            .state
            .receive(arriving_request(), Duration::ZERO, TEST_WALL_CLOCK);
        runtime.state.set_dnd_enabled(true, Duration::ZERO);
        assert!(!runtime.state.history().is_empty());
        runtime.tray_generation = 17;
        runtime.hypr_connection_epoch = 23;
        runtime.bars.push(crate::runtime::bar::Bar {
            output_global: 91,
            surface: LayerSurface::default(),
        });
        let mut tokens = [0u8; 4];
        let pointers: Vec<_> = tokens
            .iter_mut()
            .map(|token| (token as *mut u8).cast::<c_void>())
            .collect();
        let mut rejected = Vec::new();
        runtime.reduce_dbus_requests_with(
            vec![
                DbusRequest::Capabilities {
                    invocation: pointers[0],
                },
                DbusRequest::NameReleased,
                DbusRequest::TransportLost,
                DbusRequest::Notify {
                    invocation: pointers[3],
                    request: Box::new(arriving_request()),
                },
                DbusRequest::ServerInformation {
                    invocation: pointers[1],
                },
                DbusRequest::FeatureLost,
                DbusRequest::Close {
                    invocation: pointers[2],
                    id: 1,
                },
                DbusRequest::TransportLost,
            ],
            |invocation| rejected.push(invocation),
        );
        assert_eq!(
            rejected,
            vec![pointers[0], pointers[3], pointers[1], pointers[2]]
        );
        assert!(runtime.dbus.is_none());
        assert!(runtime.state.records().is_empty());
        assert!(runtime.bars.has_output(91));
        assert!(runtime.state.history().is_empty());
        assert!(!runtime.state.dnd_enabled());
        assert_eq!(
            (runtime.tray_generation, runtime.hypr_connection_epoch),
            (17, 23)
        );
        runtime.reduce_dbus_requests_with(vec![], |_| panic!("duplicate rejection"));
        runtime.notification_service_retry.healthy();
        runtime.notification_service_retry.failed(Duration::ZERO);
        let mut attempts = 0;
        let mut now = Duration::ZERO;
        for delay in [1, 2, 4, 8, 16, 30, 30] {
            let due = now + Duration::from_secs(delay);
            let early = due - Duration::from_nanos(1);
            assert!(!runtime.attempt_notification_service(early, |_| panic!("early attempt")));
            assert!(!runtime.attempt_notification_service(due, |_| {
                attempts += 1;
                Err("unavailable".into())
            }));
            now = due;
        }
        assert_eq!(attempts, 7);
        now += Duration::from_secs(30);
        assert!(runtime.attempt_notification_service(now, |_| {
            attempts += 1;
            Ok(NotificationDbus::inert())
        }));
        assert!(!runtime.attempt_notification_service(now, |_| panic!("duplicate owner")));
        assert_eq!(attempts, 8);
        // Constructor admission did not reset the delay; confirmed ownership does.
        assert_eq!(runtime.notification_service_retry.remaining(now), None);
        runtime.notification_service_retry.failed(now);
        assert_eq!(
            runtime.notification_service_retry.remaining(now),
            Some(Duration::from_secs(30))
        );
        runtime.dbus.as_ref().unwrap().confirm_inert_ownership();
        assert!(!runtime.attempt_notification_service(now, |_| panic!("healthy owner")));
        runtime.notification_service_retry.failed(now);
        assert_eq!(
            runtime.notification_service_retry.remaining(now),
            Some(Duration::from_secs(1))
        );
        drop(runtime);

        // Real GIO: absent bus produces transport failure, with no ambient bus fallback.
        let owner = NotificationDbus::new(&context).unwrap();
        until(Some(&context), deadline, || {
            owner
                .take_requests()
                .iter()
                .any(|r| matches!(r, DbusRequest::TransportLost))
        });
        dispose(owner, &context, deadline);
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        for cycle in 0..3 {
            let ready = run.join("bus-ready");
            let mut daemon = OwnedChild(
                Command::new(DBUS_DAEMON)
                    .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
                    .arg(format!("--address={address}"))
                    .stdout(fs::File::create(&ready).unwrap())
                    .stderr(Stdio::inherit())
                    .spawn()
                    .unwrap(),
            );
            until(None, deadline, || !fs::read(&ready).unwrap().is_empty());
            let mut contender = if cycle == 0 {
                let mut command = test_command();
                command.env("RHYVEN_RECOVERY_ROLE", "contender");
                let home = run.join("contender-home");
                fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
                private_home(&mut command, &home);
                let child = OwnedChild(command.spawn().unwrap());
                until(None, deadline, || run.join("contender-ready").exists());
                Some(child)
            } else {
                None
            };
            let owner = NotificationDbus::new(&context).unwrap();
            if let Some(contender) = contender.as_mut() {
                until(Some(&context), deadline, || {
                    owner
                        .take_requests()
                        .iter()
                        .any(|r| matches!(r, DbusRequest::NameReleased))
                });
                assert!(!owner.owns_name());
                assert!(owner.test_registered());
                fs::write(run.join("release-contender"), b"release").unwrap();
                wait(contender, deadline);
            }
            until(Some(&context), deadline, || owner.owns_name());
            assert!(owner.test_registered());
            let mut call = OwnedChild(
                Command::new(GDBUS)
                    .args([
                        "call",
                        "--session",
                        "--dest",
                        "org.freedesktop.Notifications",
                    ])
                    .args(["--object-path", "/org/freedesktop/Notifications"])
                    .args(["--method", "org.freedesktop.Notifications.Notify", "--"])
                    .args(["fixture", "0", "", "recovered", "body", "[]", "{}", "-1"])
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap(),
            );
            until(Some(&context), deadline, || {
                owner
                    .take_requests()
                    .into_iter()
                    .any(|request| match request {
                        DbusRequest::Notify {
                            invocation,
                            request,
                        } => {
                            assert_eq!(request.summary, "recovered");
                            owner.return_notification_id(invocation, 42);
                            true
                        }
                        _ => false,
                    })
            });
            wait(&mut call, deadline);
            use std::io::Read;
            let mut reply = String::new();
            call.0
                .stdout
                .take()
                .unwrap()
                .read_to_string(&mut reply)
                .unwrap();
            assert!(reply.contains("42"), "actual Notify reply: {reply}");
            daemon.0.kill().unwrap();
            daemon.0.wait().unwrap();
            until(Some(&context), deadline, || {
                owner
                    .take_requests()
                    .iter()
                    .any(|r| matches!(r, DbusRequest::TransportLost))
            });
            dispose(owner, &context, deadline);
            eprintln!("isolated cycle {cycle}: acquired, Notify replied, disconnected, disposed");
        }
    }
    #[test]
    fn repeated_service_loss_retains_one_blocked_writer_instead_of_detaching_it() {
        let mut runtime = runtime_with_notification();
        let (release, released) = std::sync::mpsc::sync_channel(1);
        struct Release(Option<std::sync::mpsc::SyncSender<()>>);
        impl Drop for Release {
            fn drop(&mut self) {
                if let Some(sender) = self.0.take() {
                    let _ = sender.try_send(());
                }
            }
        }
        let (entered, waiting) = std::sync::mpsc::sync_channel(1);
        let released = std::sync::Mutex::new(released);
        let mut worker = NotificationStoreWorker::with_test_saver(move |_| {
            entered.send(()).unwrap();
            released.lock().unwrap().recv().unwrap();
            Ok(0)
        })
        .unwrap();
        let release = Release(Some(release));
        let until = Instant::now() + Duration::from_secs(2);
        while worker.submit(1, Snapshot::default())
            != crate::platform::notification_store::SaveAdmission::Accepted
        {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        runtime.store_worker = Some(worker);
        runtime.disable_notifications("fixture loss");
        let fd = runtime.retired_store_worker.as_ref().unwrap().fd();
        for _ in 0..8 {
            runtime.start_store_worker();
            runtime.disable_notifications("fixture repeated loss");
            assert!(runtime.store_worker.is_none());
            assert!(!runtime.reap_retired_store_worker());
            assert_eq!(runtime.retired_store_worker.as_ref().unwrap().fd(), fd);
        }
        drop(release);
        let until = Instant::now() + Duration::from_secs(2);
        while !runtime.reap_retired_store_worker() {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        assert!(runtime.retired_store_worker.is_none());
    }

    /// Set in every child [`run_in_private_session`] starts.
    const PRIVATE_SESSION: &str = "RHYVEN_RESIDENT_PRIVATE_SESSION";

    /// What one child in a private session did.
    struct PrivateRun {
        /// How it exited, or `None` when it had not within ten seconds and was killed.
        status: Option<std::process::ExitStatus>,
        /// Everything it wrote, for the message that explains a failure.
        output: String,
    }

    /// Runs one test of this binary in a session of its own.
    ///
    /// The child starts from an empty environment: a private home, configuration, state, cache
    /// and runtime directory, a `PATH` with nothing on it, and both bus addresses naming a socket
    /// nobody listens on. One that inherited this process's environment would reach the bus, the
    /// compositor and the notification history of the session the tests were started from.
    /// `envs` is applied last, so a caller can hand the child a private location of its own in
    /// place of one of those.
    fn run_in_private_session(test: &str, envs: &[(&str, &str)]) -> PrivateRun {
        use std::os::unix::fs::DirBuilderExt;
        struct OwnedRoot(std::path::PathBuf);
        impl Drop for OwnedRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        // `create`, never `create_all`: a collision, a planted symlink included, is refused
        // rather than shared — and only a directory this test created is one it removes.
        let create = |path: &std::path::Path| {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(path)
                .expect("a private session directory");
        };
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("rhyven-session-{}-{nonce}", std::process::id()));
        create(&root);
        let root = OwnedRoot(root);
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", test, "--nocapture"])
            .env_clear()
            .env(PRIVATE_SESSION, "1");
        for key in [
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR",
            "PATH",
        ] {
            let path = root.0.join(key);
            create(&path);
            command.env(key, path);
        }
        let bus = format!("unix:path={}", root.0.join("no-bus").display());
        command
            .env("DBUS_SESSION_BUS_ADDRESS", &bus)
            .env("DBUS_SYSTEM_BUS_ADDRESS", &bus)
            .envs(envs.iter().copied());
        // Into a file rather than a pipe, so a talkative child never blocks on a reader and what
        // it said is still there to explain a failure.
        let output = root.0.join("output");
        let log = std::fs::File::create(&output).expect("a private session log");
        command
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().expect("a second handle on the log"))
            .stderr(log);
        let mut child = command.spawn().expect("the private session starts");
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child
                .try_wait()
                .expect("the private session can be waited on")
            {
                break Some(status);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        PrivateRun {
            status,
            output: std::fs::read_to_string(&output).unwrap_or_default(),
        }
    }

    /// Runs the calling test again in a private session, and says whether this process is the one
    /// that did: the caller then returns, so its body runs only where it can reach nothing real.
    fn rerun_in_private_session(test: &str) -> bool {
        if std::env::var_os(PRIVATE_SESSION).is_some() {
            return false;
        }
        let run = run_in_private_session(test, &[]);
        let outcome = run.status.map_or_else(
            || "no exit within ten seconds".to_owned(),
            |status| status.to_string(),
        );
        assert!(
            run.status.is_some_and(|status| status.success()),
            "{test} failed in its private session ({outcome}):\n{}",
            run.output
        );
        true
    }

    /// Set in the child [`a_test_runtime_neither_reads_watches_nor_writes_the_ambient_configuration`]
    /// starts, so [`ambient_configuration_fixture`] does nothing anywhere else.
    const AMBIENT_FIXTURE: &str = "RHYVEN_RESIDENT_AMBIENT_FIXTURE";

    /// A test build leaves the configuration of whoever runs it alone.
    ///
    /// The resident's test runtimes are built by the same constructor the service is, and that
    /// constructor reads the theme, `bar.toml`, `rhyven.toml` and the wallpaper choice and watches
    /// the directory holding them. Under a test that directory was the developer's own: a test of
    /// the default bar ran against their arrangement, and a write through the ambient path landed
    /// in their dotfiles. So the child here is handed a configuration directory that says
    /// something distinctive about every one of those, and must see none of it, watch none of it
    /// and change none of it.
    #[test]
    fn a_test_runtime_neither_reads_watches_nor_writes_the_ambient_configuration() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        struct OwnedRoot(std::path::PathBuf);
        impl Drop for OwnedRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let config = std::env::temp_dir().join(format!(
            "rhyven-ambient-config-{}-{nonce}",
            std::process::id()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&config)
            .expect("a private configuration root");
        let config = OwnedRoot(config);
        let rhyven = config.0.join("rhyven");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&rhyven)
            .expect("a private rhyven directory");
        let catalogue = crate::theme::Catalogue::built_in();
        let standard = catalogue.resolve(None).theme();
        let marker = catalogue
            .themes()
            .iter()
            .find(|entry| entry.theme() != standard)
            .expect("the built-in catalogue holds another theme");
        let marked_wallpaper = rhyven.join("bar.toml");
        for (name, contents) in [
            (
                "bar.toml",
                "[bar]\nleft = [\"clock\"]\ncenter = []\nright = []\n",
            ),
            (
                "rhyven.toml",
                "[session]\nidle_lock_minutes = 3\nlock_before_suspend = false\n",
            ),
            ("theme", marker.key()),
            ("wallpaper", marked_wallpaper.to_str().unwrap()),
        ] {
            let path = rhyven.join(name);
            std::fs::write(&path, format!("{contents}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let snapshot = || {
            let mut entries = Vec::new();
            for entry in std::fs::read_dir(&config.0)
                .unwrap()
                .chain(std::fs::read_dir(&rhyven).unwrap())
            {
                let path = entry.unwrap().path();
                entries.push((path.clone(), std::fs::read(&path).ok()));
            }
            entries.sort();
            entries
        };
        let before = snapshot();

        let run = run_in_private_session(
            "runtime::resident::tests::ambient_configuration_fixture",
            &[
                ("XDG_CONFIG_HOME", config.0.to_str().unwrap()),
                (AMBIENT_FIXTURE, "1"),
            ],
        );

        assert!(
            run.status.is_some_and(|status| status.success()),
            "the child picked up or changed the configuration it was handed ({:?}):\n{}",
            run.status,
            run.output
        );
        assert!(
            run.output.contains("ambient configuration: nothing seen"),
            "the fixture did not run in the child:\n{}",
            run.output
        );
        assert_eq!(snapshot(), before, "the child wrote into its configuration");
    }

    /// The child half of the test above: builds a test runtime against the configuration it was
    /// handed and says what reached it.
    #[test]
    fn ambient_configuration_fixture() {
        if std::env::var_os(PRIVATE_SESSION).is_none()
            || std::env::var_os(AMBIENT_FIXTURE).is_none()
        {
            return;
        }
        let catalogue = crate::theme::Catalogue::built_in();
        let standard = catalogue.resolve(None);
        let runtime = ResidentRuntime::isolated();
        let mut seen = Vec::new();
        if runtime.bar_config != crate::features::bar::config::BarConfig::standard() {
            seen.push("bar.toml arranged the bar".to_owned());
        }
        if runtime.session_config != SessionConfig::standard() {
            seen.push("rhyven.toml set the session policy".to_owned());
        }
        if runtime.theme != standard.theme() || runtime.theme_from_catalogue_file {
            seen.push("the stored theme was adopted".to_owned());
        }
        if let Some(path) = &runtime.wallpaper_chosen {
            seen.push(format!(
                "the stored wallpaper {} was adopted",
                path.display()
            ));
        }
        if runtime.theme_watch.is_some() {
            seen.push("the configuration directory is watched".to_owned());
        }
        // The readers the overlays and the lock screen go through, besides the resident's own.
        if let Some(key) = preferences::theme_key() {
            seen.push(format!("the theme key {key} was read"));
        }
        if preferences::current_theme() != standard.theme() {
            seen.push("the current theme is not the standard one".to_owned());
        }
        if let Some(path) = preferences::wallpaper() {
            seen.push(format!("the wallpaper {} was read", path.display()));
        }
        if preferences::set_wallpaper(std::path::Path::new("/nonexistent/written.png")).is_some() {
            seen.push("a wallpaper choice was written".to_owned());
        }
        // Storing a theme and publishing it to the compositor's configuration beside this one.
        if preferences::apply_theme(standard) != Err("unable to write or publish the theme".into())
        {
            seen.push("a theme was written or published".to_owned());
        }
        assert!(
            seen.is_empty(),
            "ambient configuration reached the test: {seen:#?}"
        );
        println!("ambient configuration: nothing seen");
    }

    #[test]
    fn shutdown_contains_a_blocked_save_and_a_blocked_field_destructor() {
        for mode in ["save", "field", "clean"] {
            let run = run_in_private_session(
                "runtime::resident::tests::shutdown_containment_fixture",
                &[("RHYVEN_RESIDENT_SHUTDOWN_FIXTURE", mode)],
            );
            let status = run
                .status
                .unwrap_or_else(|| panic!("resident teardown did not exit:\n{}", run.output));
            assert_eq!(
                status.code(),
                Some(if mode == "clean" { 0 } else { 70 }),
                "{mode}:\n{}",
                run.output
            );
        }
    }

    #[test]
    fn shutdown_containment_fixture() {
        let Ok(mode) = std::env::var("RHYVEN_RESIDENT_SHUTDOWN_FIXTURE") else {
            return;
        };
        let mut runtime = runtime_with_notification();
        runtime.exit_deadline = Some(crate::platform::shutdown::ExitDeadline::new().unwrap());
        let saved = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        runtime.history_dirty = true;
        runtime.store_worker = Some(
            NotificationStoreWorker::with_test_saver({
                let saved = std::sync::Arc::clone(&saved);
                let blocked = mode == "save";
                move |snapshot| {
                    assert!(!snapshot.records.is_empty());
                    if blocked {
                        loop {
                            std::thread::park();
                        }
                    }
                    saved.store(true, std::sync::atomic::Ordering::Release);
                    Ok(snapshot.records.len())
                }
            })
            .unwrap(),
        );
        if mode == "field" {
            let (entered, waiting) = std::sync::mpsc::sync_channel(0);
            let worker = AudioSnapshotWorker::with_reader(Box::new(move |_| {
                entered.send(()).unwrap();
                loop {
                    std::thread::park();
                }
            }))
            .unwrap();
            let demand = AudioSnapshotDemand {
                generation: 1,
                connection_epoch: 1,
                intent: 0,
                request: AudioRequest::Sample,
            };
            let until = Instant::now() + Duration::from_secs(2);
            worker.set_connection_epoch(demand.connection_epoch);
            while !worker.submit(demand) {
                assert!(Instant::now() < until);
                std::thread::yield_now();
            }
            waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            runtime.audio_worker = Some(worker);
        }
        drop(runtime);
        assert_eq!(mode, "clean", "blocked destructor unexpectedly returned");
        assert!(
            saved.load(std::sync::atomic::Ordering::Acquire),
            "normal shutdown lost the latest history"
        );
    }

    #[test]
    fn startup_failure_cleanup_releases_synthetic_wayland_resources() {
        let mut runtime = runtime_with_notification();
        let pointer = std::ptr::NonNull::<u8>::dangling().as_ptr();
        runtime.display = pointer.cast();
        runtime.registry = pointer.cast();
        runtime.compositor = pointer.cast();
        runtime.compositor_global = Some(1);
        runtime.layer_shell = pointer.cast();
        runtime.layer_shell_global = Some(2);
        runtime.seat = pointer.cast();
        runtime.seat_global = Some(3);
        runtime.pointer = pointer.cast();
        runtime.keyboard = pointer.cast();
        runtime.idle_notifier = pointer.cast();
        runtime.idle_notifier_global = Some(4);
        runtime.idle_notification = pointer.cast();
        runtime.cursor_shape_manager = pointer.cast();
        runtime.cursor_shape_manager_global = Some(5);
        runtime.cursor_shape_device = pointer.cast();
        runtime.focus_grab_manager = pointer.cast();
        runtime.focus_grab_manager_global = Some(6);
        runtime.focus_grab = pointer.cast();
        runtime.outputs.push(NamedOutput {
            global: 7,
            proxy: pointer.cast(),
            name: "synthetic".into(),
            scale: 1,
            height: 0,
        });

        runtime.cleanup_wayland_startup();
        runtime.cleanup_wayland_startup();

        assert!(runtime.display.is_null());
        assert!(runtime.registry.is_null());
        assert!(runtime.compositor.is_null());
        assert!(runtime.compositor_global.is_none());
        assert!(runtime.layer_shell.is_null());
        assert!(runtime.layer_shell_global.is_none());
        assert!(runtime.seat.is_null());
        assert!(runtime.pointer.is_null());
        assert!(runtime.keyboard.is_null());
        assert!(runtime.idle_notifier.is_null());
        assert!(runtime.idle_notifier_global.is_none());
        assert!(runtime.idle_notification.is_null());
        assert!(runtime.cursor_shape_manager.is_null());
        assert!(runtime.cursor_shape_manager_global.is_none());
        assert!(runtime.cursor_shape_device.is_null());
        assert!(runtime.focus_grab_manager.is_null());
        assert!(runtime.focus_grab_manager_global.is_none());
        assert!(runtime.focus_grab.is_null());
        assert!(runtime.outputs.is_empty());
    }

    #[test]
    fn wayland_startup_failure_does_not_abort_notification_service_setup() {
        let mut runtime = runtime_with_notification();
        let startup = runtime.connect_wayland_synthetic(SyntheticWaylandStartupFailure::Display);
        runtime.continue_after_wayland_startup(startup);

        assert!(runtime.presentation_disabled);
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn synthetic_startup_failures_report_the_stage_and_clean_up() {
        let failures = [
            (
                SyntheticWaylandStartupFailure::Display,
                "unable to connect to the Wayland compositor",
            ),
            (
                SyntheticWaylandStartupFailure::Registry,
                "unable to create the Wayland registry",
            ),
            (
                SyntheticWaylandStartupFailure::Listener,
                "unable to add the Wayland registry listener: synthetic listener failure",
            ),
            (
                SyntheticWaylandStartupFailure::Roundtrip,
                "initial Wayland roundtrip failed",
            ),
        ];
        for (failure, expected) in failures {
            let mut runtime = runtime_with_notification();
            let error = runtime
                .connect_wayland_synthetic(failure)
                .expect_err("synthetic startup failure");
            assert_eq!(error, expected);
            assert!(runtime.display.is_null());
            assert!(runtime.registry.is_null());
            assert!(runtime.compositor.is_null());
            assert!(runtime.layer_shell.is_null());
            assert!(runtime.seat.is_null());
            assert!(runtime.outputs.is_empty());
            runtime.cleanup_wayland_startup();
            assert!(runtime.display.is_null(), "cleanup must be idempotent");
        }
    }

    /// What a bar tells the overlays it opens is that bar's own end, not a number.
    ///
    /// The panel and the menu are separate processes and cannot look the bar up. The control
    /// center used to hold the height itself — forty-two, written in its own file — and the tray
    /// menu anchored to the icon's edge rather than the bar's, which is the same edge only while
    /// the bar keeps nothing below its row.
    #[test]
    fn a_bar_tells_the_overlays_it_opens_where_it_ends() {
        use crate::shared::ui::Rect;

        let mut runtime = runtime_with_notification();
        let icon = Rect::new(100.0, 9.0, 24.0, 30.0);

        let ends = |runtime: &ResidentRuntime| runtime.bar_reserved_height().to_string();
        let bare = ends(&runtime);
        assert!(
            runtime
                .control_center_argv("/w", Some(1620), None)
                .contains(&bare),
            "the panel is told this bar's own end"
        );
        assert!(
            runtime
                .tray_menu_argv("/w", "s", "/p", icon)
                .contains(&bare),
            "and so is the menu"
        );

        // A file that makes the bar taller changes what both are told, which is the whole reason
        // they are told at all.
        runtime.bar_config =
            crate::features::bar::config::parse("[bar]\n[bar.margin]\ntop = 30\nbottom = 30\n").0;
        let taller = ends(&runtime);
        assert_ne!(taller, bare, "a bar held further in ends further down");
        assert!(
            runtime
                .control_center_argv("/w", Some(1620), None)
                .contains(&taller)
        );
        assert!(
            runtime
                .tray_menu_argv("/w", "s", "/p", icon)
                .contains(&taller),
            "the menu is not anchored to the icon, which did not move"
        );

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// What a bar opens lands at the same height under it.
    ///
    /// Three surfaces, two of them in another process, and each was carrying its own idea of how
    /// far under the bar to sit — forty-five here, twenty-four on top of a strip the compositor
    /// had already moved past there, six from the pressed icon in the third. Each number is
    /// reasonable in the file that declares it. What is wrong is only visible with all three at
    /// once, which is why this is held with all three at once.
    ///
    /// The two halves of the arithmetic are worth stating because they are what makes it easy to
    /// get wrong again: an overlay covers the whole output and ignores what the bar reserves, so
    /// it adds the seam to the end the bar told it; a layer surface that respects that strip has
    /// already been moved to the bar's end, so its margin is the seam and nothing more.
    #[test]
    fn everything_a_bar_opens_hangs_at_the_same_height_under_it() {
        use crate::features::controlcenter;

        let runtime = runtime_with_notification();
        let bar_bottom = runtime.bar_reserved_height();

        // The layer surface: already at the bar's end, so it adds the seam to nothing.
        let center = bar_bottom as f32 + runtime.center_margin_from_the_bar() as f32;

        // The control center's overlay: the whole output, so it adds the seam to the end it was
        // told.
        let panel = controlcenter::scene::Layout::anchored_open(
            1920,
            1080,
            960.0,
            bar_bottom as f32,
            &[],
            0,
            None,
        );

        assert_eq!(
            panel.panel.y, center,
            "the control center and the center opened from one bar"
        );
        // The tray menu is the third and its scene is private to its own feature, which is right:
        // widening a module so a test elsewhere can see it is a worse trade than pinning each
        // surface to the shared seam where it lives. Its own test does that, and this holds the
        // half that makes them all one answer.
        assert_eq!(
            runtime.center_margin_from_the_bar() as f32,
            crate::shared::ui::seam::UNDER_THE_BAR,
            "every one of them measures from the same seam"
        );
    }

    /// A focus change still re-reads workspaces, now that its event carries a payload.
    ///
    /// `activewindowv2` was classified as a bare state change and rode the full-refresh route;
    /// giving it an address to carry must not quietly take it off that route, or a focus change
    /// stops updating the window counts the workspaces show.
    #[test]
    fn a_focus_change_still_rides_the_full_refresh_route() {
        use crate::platform::hyprland_ipc::HyprEvent;
        use crate::runtime::resident::bar::{WorkspaceEventRoute, workspace_event_route};

        assert_eq!(
            workspace_event_route(&[HyprEvent::ActiveClient {
                address: "5c32".into()
            }]),
            WorkspaceEventRoute::Full
        );
        // And its two companions are row-local: neither is a reason to re-read anything.
        assert_eq!(
            workspace_event_route(&[
                HyprEvent::ActiveWindow {
                    title: "Docs".into()
                },
                HyprEvent::WindowTitle {
                    address: "5c32".into(),
                    title: "New".into()
                },
            ]),
            WorkspaceEventRoute::EventLocal
        );
    }

    /// The focused window's name travels from the event socket to the row, and leaves it too.
    ///
    /// The whole chain a person sees: focus lands on a window and its title appears wherever a
    /// lane named `window-title`; the title changes in place and the row follows, but only for
    /// the window actually holding focus; focus lands on nothing and the module is gone rather
    /// than empty.
    #[test]
    fn the_focused_windows_name_reaches_the_row_and_leaves_it() {
        use crate::platform::hyprland_ipc::HyprEvent;

        let mut runtime = runtime_with_notification();
        runtime.bar_config =
            crate::features::bar::config::parse("[bar]\ncenter = [\"window-title\"]\n").0;
        let title_shown = |runtime: &mut ResidentRuntime| {
            runtime
                .bar_modules(Vec::new())
                .center
                .iter()
                .find(|module| module.id == crate::features::bar::model::ModuleId::WindowTitle)
                .and_then(|module| module.readings.first().map(|reading| reading.text.clone()))
        };

        assert_eq!(title_shown(&mut runtime), None, "no focus yet, no module");

        runtime.handle_compositor_events(&[
            HyprEvent::ActiveWindow {
                title: "Docs - Firefox".into(),
            },
            HyprEvent::ActiveClient {
                address: "5c32".into(),
            },
        ]);
        assert_eq!(title_shown(&mut runtime), Some("Docs - Firefox".into()));

        // A title changing in place follows only for the focused window.
        runtime.handle_compositor_events(&[HyprEvent::WindowTitle {
            address: "beef".into(),
            title: "somebody else".into(),
        }]);
        assert_eq!(
            title_shown(&mut runtime),
            Some("Docs - Firefox".into()),
            "another window renaming itself is not this row's news"
        );
        runtime.handle_compositor_events(&[HyprEvent::WindowTitle {
            address: "5c32".into(),
            title: "New Tab - Firefox".into(),
        }]);
        assert_eq!(title_shown(&mut runtime), Some("New Tab - Firefox".into()));

        // Focus on nothing takes the module with it.
        runtime.handle_compositor_events(&[HyprEvent::ActiveWindow { title: "".into() }]);
        assert_eq!(
            title_shown(&mut runtime),
            None,
            "absence, not an empty plate"
        );

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// A width measured at one weight never dresses the same words at another.
    ///
    /// The title is the row's one prose-weight reading and Medium is narrower than Semibold. A
    /// cache keyed by the words alone would hand a Semibold width to the Medium title the moment
    /// the same string appeared in both — a plate wider than its ink, or the ellipsis this
    /// measuring exists to prevent, depending on which was measured first.
    #[test]
    fn a_width_measured_at_one_weight_never_dresses_another() {
        use crate::features::bar::model::ModuleId;
        use crate::platform::hyprland_ipc::HyprEvent;
        use crate::shared::ui::FontWeight;

        let mut runtime = runtime_with_notification();
        runtime.bar_config =
            crate::features::bar::config::parse("[bar]\ncenter = [\"window-title\"]\n").0;
        runtime.handle_compositor_events(&[
            HyprEvent::ActiveWindow {
                title: "Firefox".into(),
            },
            HyprEvent::ActiveClient {
                address: "5c32".into(),
            },
        ]);
        let title_width = |runtime: &mut ResidentRuntime| {
            let arranged = runtime.bar_modules(Vec::new());
            let module = arranged
                .center
                .iter()
                .find(|module| module.id == ModuleId::WindowTitle)
                .cloned()
                .expect("the title is on the row");
            (module.readings[0].weight, module.readings[0].width)
        };

        // The same words, already measured for a Semibold reading elsewhere on the row.
        runtime
            .bar_value_widths
            .insert(("Firefox".to_owned(), FontWeight::Semibold), 100.0);
        assert_eq!(
            title_width(&mut runtime),
            (FontWeight::Medium, None),
            "a Semibold width is not this reading's"
        );

        runtime
            .bar_value_widths
            .insert(("Firefox".to_owned(), FontWeight::Medium), 90.0);
        assert_eq!(
            title_width(&mut runtime),
            (FontWeight::Medium, Some(90.0)),
            "its own weight's width is"
        );

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// The processor's heat reaches the row only while a sensor answers.
    ///
    /// Both halves of the hardware rule: a machine whose sysfs names no CPU sensor contributes
    /// no module — absence, not a dash — and one that does shows the sampled degree wherever a
    /// lane asked for it.
    #[test]
    fn the_processors_heat_reaches_the_row_only_while_a_sensor_answers() {
        use crate::features::bar::model::ModuleId;

        let mut runtime = runtime_with_notification();
        runtime.bar_config =
            crate::features::bar::config::parse("[bar]\nleft = [\"temperature\"]\n").0;
        assert!(
            runtime
                .bar_modules(Vec::new())
                .left
                .iter()
                .all(|module| module.id != ModuleId::Temperature),
            "no sensor, no module"
        );

        runtime.thermometer = crate::platform::cpu_temperature::CpuThermometer::holding(48);
        let arranged = runtime.bar_modules(Vec::new());
        let module = arranged
            .left
            .iter()
            .find(|module| module.id == ModuleId::Temperature)
            .expect("a sampled degree reaches the lane that asked");
        assert_eq!(module.readings[0].text, "48\u{b0}C");

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// A reading nobody displays is not gathered, and its events claim no redraw.
    ///
    /// The deterministic halves of the tick gate: title events arriving while no lane shows
    /// `window-title` leave no state behind, and a stats tick under a bar showing none of the
    /// sampled readings leaves the thermometer and the traffic untouched — on a machine with a
    /// real sensor and a real default route, an ungated tick would have filled both.
    #[test]
    fn a_reading_nobody_displays_is_not_gathered() {
        use crate::platform::hyprland_ipc::HyprEvent;

        let mut runtime = runtime_with_notification();
        runtime.bar_config = crate::features::bar::config::parse(
            "[bar]\nleft = [\"clock\"]\ncenter = []\nright = []\n",
        )
        .0;

        runtime.handle_compositor_events(&[
            HyprEvent::ActiveWindow {
                title: "Docs - Firefox".into(),
            },
            HyprEvent::ActiveClient {
                address: "5c32".into(),
            },
        ]);
        assert_eq!(
            runtime.window_title, None,
            "a title nobody shows is not stored"
        );

        runtime.advance_stats();
        assert_eq!(
            runtime.thermometer.celsius(),
            None,
            "a degree nobody shows is not read"
        );
        assert_eq!(
            runtime.traffic.interface(),
            None,
            "a route nobody shows is not sampled"
        );

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// The toast column lines up with its own bar's far edge, on its own screen.
    ///
    /// A toast is not opened by anybody, so it follows no module — but it still belongs to a bar,
    /// and with more than one screen it belongs to that screen's. Flushing it into the corner the
    /// compositor offers lines it up with the output rather than with the bar, which is only the
    /// same edge while the bar reaches it.
    #[test]
    fn the_toast_column_lines_up_with_its_own_bar() {
        use crate::runtime::bar::Bar;
        use crate::runtime::layer_surface::LayerSurface;

        let mut runtime = runtime_with_notification();
        runtime.bars.push(Bar {
            output_global: 7,
            surface: LayerSurface {
                width: 1920,
                ..LayerSurface::default()
            },
        });

        let held_in = runtime.bar_config.shape.margin.right as i32;
        assert!(held_in > 0, "this shell holds its bar in from the edge");
        assert_eq!(
            runtime.toast_margin_from_the_far_edge(7),
            held_in,
            "the column keeps the same margin the bar does"
        );

        // A screen with no bar on it has nothing to line up with, and keeps the corner.
        assert_eq!(runtime.toast_margin_from_the_far_edge(9), 0);

        // And a bar told to sit further in takes the column with it.
        runtime.bar_config =
            crate::features::bar::config::parse("[bar]\n[bar.margin]\nright = 40\n").0;
        assert_eq!(runtime.toast_margin_from_the_far_edge(7), 40);

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// A bar spanning `output`, held in from it by `inset` on each side.
    fn frame(output: f32, inset: f32) -> super::BarFrame {
        super::BarFrame::new(
            output,
            crate::shared::ui::Rect::new(inset, 6.0, output - inset * 2.0, 30.0),
        )
    }

    /// The center hangs under the module that opened it, the way the control center's does.
    ///
    /// Both are panels a bar module opens. One snapping to a corner while the other followed its
    /// module was a difference nothing justified, and it became wrong rather than merely odd when
    /// a lane could name `notifications` anywhere: the module could sit on the left and the panel
    /// still opened on the right.
    #[test]
    fn the_center_hangs_under_the_module_that_opened_it() {
        let bar = frame(1920.0, 0.0);
        let panel = CENTER_WIDTH as i32;

        let middle = super::center_right_margin(Some(960), bar);
        assert_eq!(middle, 1920 - 960 - panel / 2, "centered on the module");
        let left = super::center_right_margin(Some(760), bar);
        assert_eq!(
            left - middle,
            200,
            "the panel follows its module one for one"
        );
    }

    /// Nothing opened by a press lines up with the bar's own far edge, not the screen's.
    ///
    /// A panel flush with the screen when the bar is held in from it lines up with nothing a
    /// person can see. The bar is what the panel belongs to, so the bar is what it is placed
    /// against — and when a file moves the bar, the panel moves with it.
    #[test]
    fn a_center_with_no_module_behind_it_lines_up_with_its_bar() {
        for inset in [0.0, 6.0, 24.0] {
            assert_eq!(
                super::center_right_margin(None, frame(1920.0, inset)),
                inset as i32,
                "a bar held in by {inset} puts the panel there too"
            );
        }
    }

    /// Pressing the bell hands the center where the bell is.
    ///
    /// The anchor was already computed for every module press and this one arm threw it away —
    /// the arithmetic above would have been correct and reached nothing. That is the half of a
    /// change like this that no test of the placement can see.
    #[test]
    fn pressing_the_indicator_hands_the_center_where_it_was_pressed() {
        let mut runtime = runtime_with_notification();
        assert!(runtime.center_anchor_x.is_none(), "nothing has opened it");

        runtime.press_bar_module(
            crate::features::bar::model::ModuleId::Notifications,
            Some(640),
            7,
        );
        assert!(runtime.state.center_open(), "the bell opens the center");
        assert_eq!(
            runtime.center_anchor_x,
            Some(640),
            "and hands it the module's own place on the bar"
        );

        // Closing forgets it, so a center opened by the command next does not inherit a place
        // from a press nobody remembers making.
        runtime.press_bar_module(
            crate::features::bar::model::ModuleId::Notifications,
            Some(640),
            7,
        );
        assert!(!runtime.state.center_open());
        assert_eq!(runtime.center_anchor_x, None);

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// The surface's own margin is the placement, not a constant beside it.
    ///
    /// The arithmetic can be right and reach nothing. This holds the one method the Wayland call
    /// asks, against a bar on the output the center was opened from — which is also where the
    /// width comes from, because the anchor is a bar coordinate.
    #[test]
    fn the_margin_the_surface_keeps_is_the_placement_it_was_given() {
        use crate::runtime::bar::Bar;
        use crate::runtime::layer_surface::LayerSurface;

        let mut runtime = runtime_with_notification();
        runtime.bars.push(Bar {
            output_global: 7,
            surface: LayerSurface {
                width: 1920,
                ..LayerSurface::default()
            },
        });

        // No bar on the center's own output: nothing to measure against, so the corner.
        runtime.center_origin = Some(9);
        runtime.center_anchor_x = Some(400);
        assert_eq!(
            runtime.center_margin_from_the_far_edge(),
            CENTER_MARGIN,
            "a bar that is not there places nothing"
        );

        // And on the output that has one, the placement the anchor asks for.
        runtime.center_origin = Some(7);
        assert_eq!(
            runtime.center_margin_from_the_far_edge(),
            center_right_margin(
                Some(400),
                runtime.bar_frame(Some(7)).expect("a bar on that output")
            )
        );
        assert_ne!(
            runtime.center_margin_from_the_far_edge(),
            CENTER_MARGIN,
            "a module four hundred in does not put the panel in the corner"
        );

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// The panel is clamped to the bar it opens against.
    ///
    /// A module at either end would otherwise hang half the panel past the bar, which is the same
    /// clamp the control center keeps and for the same reason.
    #[test]
    fn the_center_is_clamped_to_the_bar_it_opens_against() {
        let output = 1920.0;
        let inset = 12.0;
        let bar = frame(output, inset);
        let panel = CENTER_WIDTH as i32;
        let (far, near) = (inset as i32, output as i32 - inset as i32 - panel);

        for anchor in [-500, 0, 20, 960, 1900, 1920, 2400] {
            let margin = super::center_right_margin(Some(anchor), bar);
            assert!(
                (far..=near).contains(&margin),
                "an anchor at {anchor} put the panel at {margin}, off its bar"
            );
        }
        assert_eq!(
            super::center_right_margin(Some(1920), bar),
            far,
            "hard against the bar's far edge"
        );
        assert_eq!(
            super::center_right_margin(Some(0), bar),
            near,
            "and its near one"
        );
    }

    /// A bar too narrow to hold the panel between its own edges keeps its far corner.
    ///
    /// There is no room to clamp into there — the near bound is past the far one — and a clamp
    /// with its bounds crossed is a panic, not a placement.
    #[test]
    fn a_bar_too_narrow_to_clamp_into_keeps_the_corner() {
        let panel = CENTER_WIDTH as f32;
        for output in [0.0, 1.0, panel, panel + 12.0] {
            let bar = frame(output, 6.0);
            assert_eq!(
                super::center_right_margin(Some(output as i32 / 2), bar),
                bar.margin_beyond_far_edge(),
                "a bar of {output} has nowhere to put a panel of {panel}"
            );
        }
    }

    use super::*;
    use crate::features::notifications::toast_stack::surface_height;
    use crate::platform::icon::IconPixels;

    #[test]
    fn a_stretch_is_charged_what_it_took_minus_what_it_spent_drawing() {
        let mut runtime = runtime_with_notification();
        let mut phases = Vec::new();
        let started = Instant::now();
        let mut mark = started;
        let mut rendered = Duration::ZERO;

        // Two hundred milliseconds of Wayland dispatch, a hundred and eighty of which was a
        // frame callback drawing bars.
        runtime.render_elapsed = Duration::from_millis(180);
        runtime.render_cost[4] = Duration::from_millis(180);
        runtime.note_phase(
            "wayland",
            &mut phases,
            &mut mark,
            &mut rendered,
            started + Duration::from_millis(200),
        );
        runtime.push_render_phases(&mut phases);

        // The dispatch is charged what is left once the drawing is handed over. Leaving it in
        // would have the stretch swallow the very thing a reader is looking for, and naming it
        // in both places would count it twice.
        assert_eq!(phases[0], ("wayland", Duration::from_millis(20)));
        assert_eq!(phases[1], ("render.bars", Duration::from_millis(180)));
        // The two clauses add up to the stretch, which is the property this exists to keep.
        assert_eq!(phases[0].1 + phases[1].1, Duration::from_millis(200));
        // And nothing that drew nothing is named at all.
        assert_eq!(phases.len(), 2);
    }

    #[test]
    fn a_later_stretch_is_only_charged_the_drawing_that_happened_inside_it() {
        let mut runtime = runtime_with_notification();
        let mut phases = Vec::new();
        let started = Instant::now();
        let mut mark = started;
        let mut rendered = Duration::ZERO;

        // A dispatch of a hundred, eighty of it drawing.
        runtime.render_elapsed = Duration::from_millis(80);
        runtime.note_phase(
            "wayland",
            &mut phases,
            &mut mark,
            &mut rendered,
            started + Duration::from_millis(100),
        );
        // Then upkeep of fifty, ten of it drawing — ninety on the cumulative total, which is not
        // what this stretch owes. Discounting the total rather than the stretch's own share
        // would charge upkeep for the dispatch's drawing and bring it to nothing.
        runtime.render_elapsed = Duration::from_millis(90);
        runtime.note_phase(
            "upkeep",
            &mut phases,
            &mut mark,
            &mut rendered,
            started + Duration::from_millis(150),
        );

        assert_eq!(phases[0], ("wayland", Duration::from_millis(20)));
        assert_eq!(phases[1], ("upkeep", Duration::from_millis(40)));
    }

    #[test]
    fn a_turn_spent_in_one_place_names_that_place_and_nothing_else() {
        let breakdown = turn_breakdown(&[
            ("wayland", Duration::from_millis(190)),
            ("dbus", Duration::from_millis(1)),
            ("timers", Duration::ZERO),
            ("workers", Duration::from_millis(2)),
            ("upkeep", Duration::ZERO),
        ]);

        // The whole point: 193ms and a reader who still has to guess is 193ms wasted twice.
        assert_eq!(breakdown, ", in wayland 190ms");
    }

    #[test]
    fn the_stretches_that_held_it_are_named_longest_first() {
        let breakdown = turn_breakdown(&[
            ("wayland", Duration::from_millis(40)),
            ("dbus", Duration::from_millis(60)),
            ("timers", Duration::ZERO),
            ("workers", Duration::ZERO),
            ("upkeep", Duration::ZERO),
        ]);

        assert_eq!(breakdown, ", in dbus 60ms then wayland 40ms");
    }

    #[test]
    fn a_turn_spread_evenly_names_every_stretch_because_none_of_them_stands_out() {
        // Five stretches of a fifth each all clear the share, so all five are named. That is the
        // honest answer rather than a failure of the filter: a turn with nothing dominating it
        // was not blocked in one place, and a reader who sees five clauses knows to stop looking
        // for the one call that did it.
        let even = Duration::from_millis(20);
        let breakdown = turn_breakdown(&[
            ("wayland", even),
            ("dbus", even),
            ("timers", even),
            ("workers", even),
            ("upkeep", even),
        ]);

        assert_eq!(breakdown.matches("then").count(), 4);
    }

    #[test]
    fn a_turn_that_took_no_time_has_nothing_to_say_about_where() {
        assert_eq!(turn_breakdown(&[("wayland", Duration::ZERO)]), "");
        assert_eq!(turn_breakdown(&[]), "");
    }

    #[test]
    fn stale_snapshot_epoch_is_rejected_after_reconnect() {
        let snapshot = HyprlandSnapshot {
            workspaces: Some("old".into()),
            monitors: Some("old".into()),
            clients: Some("old".into()),
            urgent_addresses: vec!["5c3287b0a690".into()],
            epoch: 1,
            kind: SnapshotKind::Full,
            connection_epoch: 3,
            failed: false,
        };
        assert!(!bar::snapshot_matches_connection(&snapshot, 4));
        assert!(bar::snapshot_matches_connection(&snapshot, 3));
    }

    /// A sample folded into a queued brightness change is answered, not owed.
    ///
    /// The worker refuses it because setting the brightness reads it afterwards, so the reading
    /// this sample wanted is already on its way. Holding it to offer again asks twice for one
    /// reading — and until the answers were told apart, "come back next cycle" and "you already
    /// have this coming" were the same `false`.
    #[test]
    fn a_sample_the_worker_folded_into_a_queued_change_stops_being_owed() {
        let mut runtime = runtime_with_notification();
        runtime.hypr_sockets = None;
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(0);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let worker = BacklightSnapshotWorker::with_test_executor(Box::new(move |demand| {
            entered_tx.send(demand).ok();
            release_rx.recv().ok();
            None
        }))
        .expect("test worker");

        // One change occupies the worker and a second occupies its mailbox, which is what makes
        // the sample below foldable rather than merely late.
        let change = |generation| BacklightSnapshotDemand {
            generation,
            worker_epoch: 0,
            intent: 0,
            request: BacklightRequest::Target(41),
        };
        for generation in [1, 2] {
            assert!(
                (0..10_000).any(|_| {
                    std::thread::yield_now();
                    worker.submit(change(generation))
                        == crate::platform::backlight_worker::Admission::Accepted
                }),
                "the worker never took change {generation}"
            );
            if generation == 1 {
                entered_rx.recv().expect("the first change is under way");
            }
        }

        runtime.backlight_worker = Some(worker);
        runtime.backlight_worker_epoch = 0;
        runtime.backlight_intent = 0;
        runtime.request_backlight_snapshot();

        assert!(
            runtime.pending_backlight_refresh.is_none(),
            "a folded sample is answered by the change that folded it, not owed again"
        );
        let _ = release_tx.try_send(());
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// The arrangement a file asked for is the arrangement the bar draws.
    ///
    /// The pure half of this is tested where it lives; what is tested here is the wiring, which
    /// was not: the call could be dropped entirely — every module handed to the left cluster and
    /// none to the right — and the whole suite still passed.
    #[test]
    fn the_bar_draws_the_lanes_the_configuration_asked_for() {
        use crate::features::bar::config;
        use crate::features::bar::model::ModuleId;

        let mut runtime = runtime_with_notification();
        let ids = |modules: &[crate::features::bar::model::ModuleContent]| {
            modules.iter().map(|module| module.id).collect::<Vec<_>>()
        };

        // Two readings this machine always has, swapped across the clusters.
        let (lanes, complaints) =
            config::parse("[bar]\nleft = [\"sound\"]\nright = [\"ram\", \"processor\"]\n");
        assert!(complaints.is_empty(), "{complaints:?}");
        runtime.bar_config = lanes;
        let arranged = runtime.bar_modules(Vec::new());
        let (left, right) = (arranged.left, arranged.right);
        assert_eq!(ids(&left), vec![ModuleId::Sound]);
        assert_eq!(ids(&right), vec![ModuleId::Ram, ModuleId::Processor]);

        // And a lane that names nothing draws nothing, which is how a module is removed.
        let (empty, _) = config::parse("[bar]\nleft = []\nright = []\n");
        runtime.bar_config = empty;
        let arranged = runtime.bar_modules(Vec::new());
        let (left, right) = (arranged.left, arranged.right);
        assert!(left.is_empty() && right.is_empty());

        // The default is not the empty case in disguise: it draws both clusters.
        runtime.bar_config = config::BarConfig::standard();
        let arranged = runtime.bar_modules(Vec::new());
        let (left, right) = (arranged.left, arranged.right);
        assert!(ids(&left).contains(&ModuleId::Processor));
        assert!(ids(&right).contains(&ModuleId::Sound));

        // And the center: the door and the stance are ordinary modules of the pool now, so a lane
        // that names them has to actually find them there.
        let (centered, complaints) = config::parse(
            "[bar]\ncenter = [\"control-center\", \"clock\", \"workspaces\"]\nleft = []\nright = []\n",
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        runtime.bar_config = centered;
        // The workspaces this bar's own output has, carried in like any other content.
        let arranged = runtime.bar_modules(vec![crate::features::bar::model::Workspace {
            id: 1,
            output: "DP-1".into(),
            focused: true,
            growth: 1.0,
            output_focused: true,
            windows: 0,
            urgent: false,
        }]);
        assert_eq!(
            ids(&arranged.center),
            vec![
                ModuleId::ControlCenter,
                ModuleId::Clock,
                ModuleId::Workspaces
            ],
            "the door, the time and the pills all have to actually be in the pool"
        );
        assert_eq!(
            arranged
                .center
                .iter()
                .find(|module| module.id == ModuleId::Workspaces)
                .map(|module| module.pills.len()),
            Some(1),
            "and the pills have to arrive with it"
        );

        // And the ground: the colours a frame is painted with have to come from the file too.
        // Every other half of this file is read by the arrangement, which a test can hold; this
        // one is read once at the paint and nothing else would notice it being ignored.
        let ground = runtime.theme.palette.background;
        let (grounded, complaints) = config::parse("[bar]\nbackground = true\n");
        assert!(complaints.is_empty(), "{complaints:?}");
        runtime.bar_config = grounded;
        assert_eq!(
            runtime.bar_colors().ground,
            Some(ground),
            "a file asking for a ground has to reach the colours a frame is painted with"
        );
        let (floating, _) = config::parse("[bar]\nbackground = false\n");
        runtime.bar_config = floating;
        assert_eq!(runtime.bar_colors().ground, None);

        // And the inset: the geometry every press, hover and frame is placed against has to be
        // built from the file too, not from this shell's own answer.
        let (held_in, complaints) = config::parse(
            "[bar]\nbackground = true\n[bar.margin]\ntop = 20\nleft = 20\nbottom = 20\nright = 20\n",
        );
        assert!(complaints.is_empty(), "{complaints:?}");
        runtime.bar_config = held_in;
        assert_ne!(
            runtime.bar_layout(1920.0),
            crate::features::bar::layout::BarLayout::new(1920.0),
            "a file holding the bar in has to reach the geometry it is placed against"
        );
        assert_eq!(
            runtime.bar_layout(1920.0),
            crate::features::bar::layout::BarLayout::sized(1920.0, runtime.bar_config.shape)
        );
        // And the padding, which only the geometry and the surface's own height ever read.
        let (padded, complaints) =
            config::parse("[bar]\nbackground = true\n[bar.padding]\ntop = 4\nbottom = 4\n");
        assert!(complaints.is_empty(), "{complaints:?}");
        // Measured against the same file without the padding, not against whatever was set
        // before — the margins differ there and the comparison would be about those.
        runtime.bar_config = config::parse("[bar]\nbackground = true\n").0;
        let bare_height = runtime.bar_surface_size().1;
        runtime.bar_config = padded;
        assert_eq!(
            runtime.bar_layout(1920.0),
            crate::features::bar::layout::BarLayout::sized(1920.0, runtime.bar_config.shape),
            "a file naming a padding has to reach the geometry that lays the row out"
        );
        assert_eq!(
            runtime.bar_surface_size().1,
            bare_height + 8,
            "and the height the surface asks for"
        );
        assert_eq!(
            runtime.bar_reserved_height(),
            runtime.bar_surface_size().1 as i32,
            "and the room it reserves"
        );

        // And the font's measured line anchor, which is a measurement rather than configuration
        // and so rides the layout the way the clock's text once did.
        runtime.bar_text_anchor = Some(0.3);
        assert_eq!(
            runtime.bar_layout(1920.0),
            crate::features::bar::layout::BarLayout::sized(1920.0, runtime.bar_config.shape)
                .with_text_anchor(Some(0.3)),
            "what the renderer measured has to reach the baselines the layout sets"
        );
        runtime.bar_text_anchor = None;

        // And the spacing, which rides the same shape the geometry is built from.
        let (spaced, complaints) = config::parse("[bar]\n[bar.spacing]\nmodule = 30\n");
        assert!(complaints.is_empty(), "{complaints:?}");
        runtime.bar_config = spaced;
        assert_eq!(
            runtime.bar_layout(1920.0),
            crate::features::bar::layout::BarLayout::sized(1920.0, runtime.bar_config.shape),
            "a file spreading the row out has to reach the geometry that lays it out"
        );
        assert_ne!(
            runtime.bar_config.shape.spacing,
            crate::features::bar::layout::Spacing::STANDARD,
            "and the shape it reaches through actually carries it"
        );

        // And the turn of the corners, which only the geometry ever reads.
        let (turned, complaints) = config::parse("[bar]\nrounded = 4\n");
        assert!(complaints.is_empty(), "{complaints:?}");
        runtime.bar_config = turned;
        assert_eq!(
            runtime.bar_layout(1920.0),
            crate::features::bar::layout::BarLayout::sized(1920.0, runtime.bar_config.shape),
            "a file naming a turn has to reach the geometry that draws it"
        );
        // Put back the held-in file, which is what the two below are about.
        runtime.bar_config = config::parse(
            "[bar]\nbackground = true\n[bar.margin]\ntop = 20\nleft = 20\nbottom = 20\nright = 20\n",
        )
        .0;

        // And the surface itself: a bar held further in is taller, and reserves that height.
        // Both read while the file is still the held-in one — checked after a reset they would
        // agree at this shell's own numbers whatever they had ignored.
        let held_in = runtime.bar_surface_size();
        assert_eq!(
            runtime.bar_reserved_height(),
            held_in.1 as i32,
            "the room a bar reserves is the room it takes"
        );
        runtime.bar_config = config::parse("[bar]\n").0;
        assert!(
            held_in.1 > runtime.bar_surface_size().1,
            "a file holding the bar in has to reach the size the surface asks for"
        );
        assert!(
            runtime.bar_reserved_height() < held_in.1 as i32,
            "and the room it reserves follows it"
        );

        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn backlight_worker_recovers_latest_demand_and_teardown_cancels() {
        let mut runtime = runtime_with_notification();
        runtime.hypr_sockets = None;
        let mut fail = true;
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        runtime.backlight_worker_start = Box::new(move || {
            if std::mem::take(&mut fail) {
                return Err("worker unavailable".into());
            }
            let seen_tx = seen_tx.clone();
            BacklightSnapshotWorker::with_test_executor(Box::new(move |demand| {
                seen_tx.send(demand).ok().and(None)
            }))
        });
        runtime.request_backlight_snapshot();
        assert!((0..=1_000).contains(&runtime.bounded_timeout(-1)));
        runtime.request_backlight_snapshot();
        assert!(runtime.backlight_worker.is_none());
        runtime.retry_backlight_worker(Duration::MAX);
        let demand = seen_rx.recv().expect("recovery demand");
        assert_eq!((demand.generation, demand.worker_epoch), (2, 1));
        let remaining = |r: &ResidentRuntime| r.backlight_worker_retry.remaining(Duration::ZERO);
        runtime.backlight_worker_retry.failed(Duration::ZERO);
        assert_eq!(remaining(&runtime), Some(Duration::from_secs(2)));
        let brightness = Some(Brightness { percentage: 42 });
        let mut result = BacklightSnapshotResult { demand, brightness };
        result.demand.generation = 1;
        runtime.apply_backlight_snapshot(result);
        assert!(runtime.backlight.is_none());
        (result.demand.generation, result.demand.worker_epoch) = (demand.generation, 0);
        runtime.apply_backlight_snapshot(result);
        assert!(runtime.backlight.is_none());
        (result.demand.worker_epoch, result.demand.intent) =
            (demand.worker_epoch, demand.intent.wrapping_add(1));
        runtime.apply_backlight_snapshot(result);
        assert!(runtime.backlight.is_none());
        result.demand = demand;
        runtime.apply_backlight_snapshot(result);
        runtime.backlight_worker_retry.failed(Duration::ZERO);
        assert_eq!(remaining(&runtime), Some(Duration::from_secs(1)));
        assert_eq!(runtime.backlight, Some(Brightness { percentage: 42 }));
        runtime.shutdown_backlight_worker();
        assert!(remaining(&runtime).is_none());
    }

    /// The other half of the gate the recovery reads.
    ///
    /// Its sibling above proves an attempt that has come due runs. Nothing proved that one still
    /// waiting stays waiting, so a gate stuck permanently open passed the whole suite — and a
    /// worker the machine cannot spawn would then be retried on every turn of the loop instead of
    /// once a second, which is the outcome the backoff exists to prevent.
    #[test]
    fn backlight_recovery_waits_out_the_deadline_it_armed() {
        let mut runtime = runtime_with_notification();
        runtime.hypr_sockets = None;
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&attempts);
        let taken = || attempts.load(std::sync::atomic::Ordering::Relaxed);
        runtime.backlight_worker_start = Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err("worker unavailable".into())
        });

        // The queued reading takes the first attempt, which fails and arms recovery.
        runtime.request_backlight_snapshot();
        assert_eq!(taken(), 1);
        assert!(runtime.pending_backlight_refresh.is_some());

        // That deadline was armed against the runtime's own elapsed clock. Re-arm it on the
        // test's, so the wait either side of it is exact rather than approximately a second.
        runtime.backlight_worker_retry.healthy();
        runtime.backlight_worker_retry.failed(Duration::ZERO);

        runtime.retry_backlight_worker(Duration::from_millis(999));
        assert_eq!(taken(), 1, "recovery ran a millisecond before it was owed");

        runtime.retry_backlight_worker(Duration::from_secs(1));
        assert_eq!(taken(), 2, "recovery did not run once its deadline came");
    }

    #[test]
    fn rapid_backlight_scroll_uses_and_coalesces_the_latest_desired_target() {
        let mut runtime = runtime_with_notification();
        runtime.backlight = Some(Brightness { percentage: 40 });
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        let mut release_rx = Some(release_rx);
        runtime.backlight_worker_start = Box::new(move || {
            let entered_tx = entered_tx.clone();
            let release_rx = release_rx
                .take()
                .ok_or_else(|| "worker unexpectedly restarted".to_owned())?;
            BacklightSnapshotWorker::with_test_executor(Box::new(move |demand| {
                entered_tx.send(demand).expect("test receiver");
                release_rx.recv().expect("release work");
                None
            }))
        });

        runtime.scroll_backlight(1);
        let first = entered_rx.recv().expect("first target");
        assert_eq!(first.request, BacklightRequest::Target(41));
        runtime.scroll_backlight(2);
        runtime.scroll_backlight(-1);
        assert_eq!(runtime.desired_backlight, Some(42));
        assert_eq!(runtime.backlight, Some(Brightness { percentage: 40 }));
        runtime.apply_backlight_snapshot(BacklightSnapshotResult {
            demand: first,
            brightness: Some(Brightness { percentage: 41 }),
        });
        assert_eq!(runtime.desired_backlight, Some(42));
        assert_eq!(runtime.backlight, Some(Brightness { percentage: 40 }));
        release_tx.send(()).expect("release first target");
        let latest = entered_rx.recv().expect("latest target");
        assert_eq!(latest.request, BacklightRequest::Target(42));
        release_tx.send(()).expect("release latest target");
    }

    #[test]
    fn failed_backlight_target_never_becomes_authoritative() {
        let mut runtime = runtime_with_notification();
        runtime.backlight = Some(Brightness { percentage: 40 });
        runtime.backlight_worker_epoch = 3;
        runtime.backlight_intent = 7;
        runtime.desired_backlight = Some(70);
        runtime.backlight_generation = 9;
        runtime.apply_backlight_snapshot(BacklightSnapshotResult {
            demand: BacklightSnapshotDemand {
                generation: 9,
                worker_epoch: 3,
                intent: 7,
                request: BacklightRequest::Target(70),
            },
            brightness: None,
        });

        assert!(runtime.backlight.is_none());
        assert!(runtime.desired_backlight.is_none());
    }

    /// A reading of the machine as it was before the last act is not worth drawing.
    ///
    /// The wheel is faster than the sound server. Ten notches arrive in the time one write takes,
    /// so readings land out of order with the acts that caused them — and a reading taken before
    /// the newest act describes a level the user has already moved past. Adopting it puts the
    /// number back where it was a moment ago, which is a bar arguing with the wheel turning it.
    ///
    /// Counted rather than timed, because "before" here is an order of acts and not a duration.
    #[test]
    fn a_reading_older_than_the_last_thing_asked_for_is_not_drawn() {
        let mut runtime = runtime_with_notification();
        let loud = AudioState {
            sink: audio::Endpoint {
                available: true,
                volume: 80,
                ..audio::Endpoint::default()
            },
            source: audio::Endpoint::default(),
        };
        let reading = |intent| AudioSnapshotResult {
            demand: AudioSnapshotDemand {
                generation: runtime_generation(),
                connection_epoch: 0,
                intent,
                request: AudioRequest::Sample,
            },
            state: loud,
        };
        fn runtime_generation() -> u64 {
            1
        }
        runtime.audio_generation = 1;
        runtime.audio_connection_epoch = 0;

        // Two acts asked for, and a reading that only knows about the first.
        runtime.audio_intent = 2;
        runtime.apply_audio_snapshot(reading(1));
        assert_eq!(
            runtime.audio,
            AudioState::default(),
            "a reading from before the last act was drawn anyway"
        );

        // The one that knows about both is the one worth having.
        runtime.apply_audio_snapshot(reading(2));
        assert_eq!(runtime.audio, loud);
    }

    #[test]
    fn stale_audio_snapshots_are_rejected_and_fresh_changes_dirty_only_bars() {
        let mut runtime = runtime_with_notification();
        runtime.bars = Bars::default();
        runtime.bars.push(Bar {
            output_global: 1,
            surface: LayerSurface::default(),
        });
        runtime.center.pacing.mark_render_succeeded();
        for toast in runtime.toasts.toasts_mut() {
            toast.surface.pacing.mark_render_succeeded();
        }
        runtime.audio_generation = 5;
        runtime.audio_connection_epoch = 2;
        let state = AudioState {
            sink: audio::Endpoint {
                volume: 37,
                muted: false,
                available: true,
            },
            source: audio::Endpoint::default(),
        };
        let result = |generation, connection_epoch| AudioSnapshotResult {
            demand: AudioSnapshotDemand {
                generation,
                connection_epoch,
                intent: 0,
                request: AudioRequest::Sample,
            },
            state,
        };

        runtime.apply_audio_snapshot(result(4, 2));
        runtime.apply_audio_snapshot(result(5, 1));
        assert_eq!(runtime.audio, AudioState::default());
        runtime.apply_audio_snapshot(result(5, 2));

        assert!(
            runtime.audio == state
                && runtime.bars.bars()[0].surface.pacing.is_dirty()
                && !runtime.center.pacing.is_dirty()
                && !runtime.toasts.toasts()[0].surface.pacing.is_dirty()
        );
    }

    /// Ten notches move a level ten steps, and the sound server's own echo does not undo them.
    ///
    /// The wheel is faster than the server. Every write it asks for is announced back by the
    /// server when it lands, and each announcement asks this shell to read the machine again — so
    /// a reading taken on the first announcement describes a server that has applied one notch
    /// and knows nothing of the nine behind it. It passes both freshness guards, because a sample
    /// performs no act and inherits whatever intent is standing, so it looks newer than the screen
    /// it replaces. Measured on the machine before this: ten notches moved the volume by one.
    ///
    /// Events coalesce while writing. After the latest act's reading, one trailing read covers
    /// changes that arrived too late for that reading, without asking in the middle of a burst.
    #[test]
    fn the_servers_echo_does_not_undo_the_notches_behind_it() {
        let mut runtime = runtime_with_notification();
        runtime.audio.sink = audio::Endpoint {
            volume: 40,
            muted: true,
            available: true,
        };
        // Asked for directly rather than through a wheel over a surface: what is under test is
        // what happens to a step after it is taken, and the hit test that finds the module has
        // cover of its own.
        for expected in 41..=43 {
            runtime.audio.sink.volume = expected;
            runtime.audio.sink.muted = false;
            runtime.queue_audio_request(AudioRequest::volume(audio::Direction::Output, expected));
        }
        assert!(
            runtime.audio_write_outstanding,
            "an act is still travelling"
        );

        // The server announces the first of them. Nothing is asked of the worker for it.
        let generation = runtime.audio_generation;
        runtime.request_audio_refresh();
        assert_eq!(
            runtime.audio_generation, generation,
            "the server's echo asked for a reading while our own act was still out"
        );

        // And once the act lands, the shell listens again.
        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: AudioSnapshotDemand {
                generation: runtime.audio_generation,
                connection_epoch: runtime.audio_connection_epoch,
                intent: runtime.audio_intent,
                request: AudioRequest::Sample,
            },
            state: runtime.audio,
        });
        assert!(!runtime.audio_write_outstanding);
        runtime.request_audio_refresh();
        assert_ne!(runtime.audio_generation, generation);
    }

    #[test]
    fn compositor_batch_routing_prefers_structural_events() {
        let events = [
            HyprEvent::FocusedWorkspace {
                output: "DP-1".into(),
                workspace: 1,
            },
            HyprEvent::WorkspaceChanged,
            HyprEvent::StateChanged,
        ];
        assert_eq!(
            bar::workspace_event_route(&events),
            bar::WorkspaceEventRoute::Full
        );
    }

    #[test]
    fn workspace_change_routes_monitor_refresh_without_state_change() {
        let events = [
            HyprEvent::FocusedWorkspace {
                output: "DP-1".into(),
                workspace: 1,
            },
            HyprEvent::WorkspaceChanged,
        ];
        assert_eq!(
            bar::workspace_event_route(&events),
            bar::WorkspaceEventRoute::MonitorsOnly
        );
    }

    #[test]
    fn focus_batch_keeps_latest_per_output_and_final_global_focus() {
        let events = [
            HyprEvent::FocusedWorkspace {
                output: "DP-1".into(),
                workspace: 1,
            },
            HyprEvent::FocusedWorkspace {
                output: "HDMI-A-1".into(),
                workspace: 2,
            },
            HyprEvent::FocusedWorkspace {
                output: "DP-1".into(),
                workspace: 3,
            },
        ];
        let batch = bar::collect_focus_batch(&events);
        assert_eq!(batch.latest.get("DP-1"), Some(&3));
        assert_eq!(batch.latest.get("HDMI-A-1"), Some(&2));
        assert_eq!(batch.focused_output.as_deref(), Some("DP-1"));
    }

    #[test]
    fn unknown_focus_requires_one_full_reconciliation() {
        assert!(bar::focus_requires_reconciliation([
            FocusAdoption::Changed,
            FocusAdoption::NeedsReconciliation,
            FocusAdoption::Unchanged,
        ]));
    }

    /// The center's records as a frame would build them, without a renderer to measure with.
    fn center_records(runtime: &ResidentRuntime) -> Vec<CardRecord<'_>> {
        let ages = card_ages(&runtime.state, wall_clock_seconds());
        // Leaking the ages keeps the borrow simple in a test helper; the process is about to end.
        card_records(
            &runtime.state,
            Measured {
                ages: Box::leak(ages.into_boxed_slice()),
                ..Measured::default()
            },
            &runtime.expanded,
            runtime.center_focus,
        )
    }
    use crate::features::notifications::model::{
        NotificationAction, NotificationRequest, Timeout, Urgency,
    };
    use crate::runtime::overlay::pacing::RenderPacing;

    /// Fixtures pin the wall clock so an assertion never depends on when the suite ran.
    const TEST_WALL_CLOCK: u64 = 1_700_000_000;

    /// The output global every synthetic single-toast fixture uses, matching `outputs()`'s
    /// first entry so target-output-removal scenarios exercise it meaningfully.
    const TOAST_OUTPUT_GLOBAL: u32 = 1;

    fn synthetic_toast_surface() -> LayerSurface {
        LayerSurface {
            surface: std::ptr::NonNull::<wl_surface>::dangling().as_ptr(),
            layer: std::ptr::NonNull::<zwlr_layer_surface_v1>::dangling().as_ptr(),
            frame: std::ptr::NonNull::<wl_callback>::dangling().as_ptr(),
            configured: true,
            ..LayerSurface::default()
        }
    }

    /// A runtime holding `count` notifications, newest first, for the navigation tests.
    #[test]
    fn a_theme_chosen_elsewhere_repaints_every_surface_exactly_once() {
        let mut runtime = runtime_with_notification();
        // A clean slate: whatever the fixture marked on its way up is not what this asserts.
        runtime.center.pacing.mark_render_succeeded();
        for toast in runtime.toasts.toasts_mut() {
            toast.surface.pacing.mark_render_succeeded();
        }
        let before = runtime.theme;
        let catalogue = crate::theme::Catalogue::built_in();
        let other = catalogue
            .themes()
            .iter()
            .find(|entry| entry.theme() != before)
            .expect("the catalogue holds more than one theme");

        assert!(runtime.adopt_theme(Some(other)));

        assert_eq!(runtime.theme, other.theme());
        assert!(runtime.center.pacing.can_render(400, 400));
        for toast in runtime.toasts.toasts() {
            assert!(toast.surface.pacing.can_render(400, 400));
        }

        // The same theme again is not a change. Every preference lives in one directory, so a
        // wallpaper written beside the theme must not cost a repaint of the whole shell.
        runtime.center.pacing.mark_render_succeeded();
        assert!(!runtime.adopt_theme(Some(other)));
        assert!(!runtime.center.pacing.can_render(400, 400));
    }

    #[test]
    fn a_preference_that_does_not_parse_leaves_the_panels_on_the_one_that_did() {
        let mut runtime = runtime_with_notification();
        let catalogue = crate::theme::Catalogue::built_in();
        let chosen = catalogue
            .themes()
            .iter()
            .find(|entry| entry.theme() != runtime.theme)
            .expect("the catalogue holds more than one theme");
        runtime.adopt_theme(Some(chosen));
        runtime.center.pacing.mark_render_succeeded();

        // What a truncated write, an empty file, or a name from a future version comes back as.
        // Snapping to a default nobody chose would make a half-finished write look like a theme
        // change, and the next repaint would be the one that put it right.
        assert_eq!(catalogue.find(""), None);
        assert_eq!(catalogue.find("catppuccin-mo"), None);
        assert!(!runtime.adopt_theme(None));

        assert_eq!(runtime.theme, chosen.theme());
        assert!(!runtime.center.pacing.can_render(400, 400));
    }

    #[test]
    fn repeated_status_ticks_do_not_request_theme_io() {
        let mut runtime = runtime_with_notification();
        runtime.tray_worker = None;
        let reloads = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = std::rc::Rc::clone(&reloads);
        runtime.theme_loader = Some(Box::new(move || {
            counted.set(counted.get() + 1);
            (preferences::CatalogueRead::Invalid, None)
        }));

        for _ in 0..4 {
            runtime.advance_stats();
        }
        assert_eq!(reloads.get(), 0);

        // Prove the counter is attached to the resident's real reload boundary, not a dead fake.
        let now = runtime.now();
        runtime.theme_settle.hint(now, Duration::ZERO);
        runtime.settle_theme();
        assert_eq!(reloads.get(), 1);
    }

    #[test]
    fn startup_installs_the_theme_watch_before_reading_preferences() {
        let step = std::cell::Cell::new(0);

        let (watch, snapshot) = watch_then_read(
            || {
                assert_eq!(step.get(), 0);
                step.set(1);
                Some(())
            },
            || {
                assert_eq!(step.get(), 1);
                step.set(2);
                "snapshot"
            },
        );

        assert_eq!(watch, Some(()));
        assert_eq!(snapshot, "snapshot");
        assert_eq!(step.get(), 2);
    }

    #[test]
    fn creating_an_absent_theme_directory_rearms_and_adopts_once() {
        const THEMES: &str = r##"{
            "rose-pine": {
                "displayName": "Rose Pine",
                "primary": "#c4a7e7", "on_primary": "#191724",
                "secondary": "#f6c177", "on_secondary": "#191724",
                "tertiary": "#9ccfd8", "on_tertiary": "#191724",
                "error": "#eb6f92", "on_error": "#191724",
                "surface": "#1f1d2e", "on_surface": "#e0def4",
                "surface_variant": "#26233a", "on_surface_variant": "#908caa",
                "outline": "#403d52", "shadow": "#191724",
                "hover": "#ebbcba", "on_hover": "#191724"
            }
        }"##;
        let root = std::env::temp_dir().join(format!(
            "rhyven-resident-theme-watch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let config = root.join("config");
        let target = config.join("rhyven");
        let mut runtime = runtime_with_notification();
        runtime.theme_watch = Some(DirectoryWatcher::open(&target).unwrap());
        runtime.theme = Theme::DEFAULT;

        let (catalogue, key) = preferences::read_theme_at(&config);
        assert!(matches!(catalogue, preferences::CatalogueRead::Missing));
        assert_eq!(key, None);
        assert!(!target.exists());

        std::fs::create_dir(&config).unwrap();
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&target)
            .unwrap();
        std::fs::write(target.join("themes.json"), THEMES).unwrap();
        let theme_path = target.join("theme");
        std::fs::write(&theme_path, "rose-pine\n").unwrap();
        std::fs::set_permissions(&theme_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        runtime.hint_theme_reload();
        // The parent event rearms the target watch; this second write must coalesce with it.
        std::fs::write(theme_path, "rose-pine\n").unwrap();
        runtime.hint_theme_reload();

        let mut reloads = 0;
        let due = runtime.now() + THEME_SETTLE;
        assert!(runtime.settle_theme_with(due, || {
            reloads += 1;
            preferences::read_theme_at(&config)
        }));

        assert_eq!(reloads, 1);
        assert_eq!(runtime.theme.palette, crate::theme::Palette::ROSE_PINE);
        runtime.theme_watch = None;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn one_theme_invalidation_reloads_and_adopts_once() {
        let mut runtime = runtime_with_notification();
        let catalogue = crate::theme::Catalogue::built_in();
        let chosen = catalogue
            .themes()
            .iter()
            .find(|entry| entry.theme() != runtime.theme)
            .expect("the built-in catalogue holds another theme");
        let key = chosen.key().to_owned();
        let expected = chosen.theme();
        let now = Duration::from_secs(10);
        let mut reloads = 0;
        runtime.theme_settle.hint(now, Duration::ZERO);

        assert!(runtime.settle_theme_with(now, || {
            reloads += 1;
            (preferences::CatalogueRead::Loaded(catalogue), Some(key))
        }));
        assert!(!runtime.settle_theme_with(now, || {
            reloads += 1;
            (preferences::CatalogueRead::Invalid, None)
        }));

        assert_eq!(runtime.theme, expected);
        assert_eq!(reloads, 1);
    }

    #[test]
    fn malformed_or_missing_reload_preserves_a_file_backed_theme() {
        let mut runtime = runtime_with_notification();
        let catalogue = crate::theme::Catalogue::built_in();
        let chosen = catalogue
            .themes()
            .iter()
            .find(|entry| entry.theme() != runtime.theme)
            .expect("the built-in catalogue holds another theme");
        runtime.adopt_theme(Some(chosen));
        runtime.theme_from_catalogue_file = true;
        let retained = runtime.theme;
        let now = Duration::from_secs(20);

        runtime.theme_settle.hint(now, Duration::ZERO);
        assert!(!runtime.settle_theme_with(now, || {
            (
                preferences::CatalogueRead::Invalid,
                Some("catppuccin".into()),
            )
        }));
        runtime.theme_settle.hint(now, Duration::ZERO);
        assert!(!runtime.settle_theme_with(now, || {
            (
                preferences::CatalogueRead::Missing,
                Some("catppuccin".into()),
            )
        }));

        assert_eq!(runtime.theme, retained);
    }

    #[test]
    fn coalesced_theme_events_perform_one_reload() {
        let mut runtime = runtime_with_notification();
        let first = Duration::from_secs(30);
        let due = first + THEME_SETTLE;
        let mut reloads = 0;
        runtime.theme_settle.hint(first, THEME_SETTLE);
        runtime
            .theme_settle
            .hint(first + Duration::from_millis(40), THEME_SETTLE);

        assert!(
            !runtime.settle_theme_with(due - Duration::from_millis(1), || {
                reloads += 1;
                (preferences::CatalogueRead::Invalid, None)
            })
        );
        assert!(!runtime.settle_theme_with(due, || {
            reloads += 1;
            (preferences::CatalogueRead::Invalid, None)
        }));
        assert!(!runtime.settle_theme_with(due + THEME_SETTLE, || {
            reloads += 1;
            (preferences::CatalogueRead::Invalid, None)
        }));

        assert_eq!(reloads, 1);
    }

    #[test]
    fn bar_and_session_config_reloads_apply_live_and_preserve_last_good_on_invalid() {
        let mut runtime = runtime_with_notification();
        runtime.synthetic_proxies = true;
        runtime.bars.push(Bar {
            output_global: 1,
            surface: LayerSurface {
                width: 1920,
                height: runtime.bar_reserved_height(),
                configured: true,
                ..LayerSurface::default()
            },
        });
        assert!(!runtime.bars.bars()[0].surface.pacing.is_dirty());

        let mut custom_bar = crate::features::bar::config::BarConfig::standard();
        custom_bar.shape.ground = true;
        custom_bar.shape.margin.top = 14.0;
        let custom_session = SessionConfig::new(20, false)
            .with_appearance(crate::shared::i18n::Language::Es, Some("Inter".into()));

        let now = Duration::from_secs(40);
        runtime.config_settle.hint(now, THEME_SETTLE);
        let due = now + THEME_SETTLE;
        assert!(!runtime.settle_config_with(
            due - Duration::from_millis(1),
            || preferences::BarConfigRead::Loaded(custom_bar.clone()),
            || preferences::SessionConfigRead::Loaded(custom_session.clone()),
        ));
        assert!(runtime.settle_config_with(
            due,
            || preferences::BarConfigRead::Loaded(custom_bar.clone()),
            || preferences::SessionConfigRead::Loaded(custom_session.clone()),
        ));
        assert_eq!(runtime.bar_config, custom_bar);
        assert_eq!(runtime.session_config, custom_session);
        assert!(runtime.bars.bars()[0].surface.pacing.is_dirty());

        // Re-reading an identical configuration must not mark bars dirty again.
        runtime.bars.bars_mut()[0]
            .surface
            .pacing
            .mark_render_succeeded();
        runtime.config_settle.hint(due, Duration::ZERO);
        assert!(!runtime.settle_config_with(
            due,
            || preferences::BarConfigRead::Loaded(custom_bar.clone()),
            || preferences::SessionConfigRead::Loaded(custom_session.clone()),
        ));
        assert!(!runtime.bars.bars()[0].surface.pacing.is_dirty());

        // Invalid reads preserve the last known-good configuration.
        runtime.config_settle.hint(due, Duration::ZERO);
        assert!(!runtime.settle_config_with(
            due,
            || preferences::BarConfigRead::Invalid,
            || preferences::SessionConfigRead::Invalid,
        ));
        assert_eq!(runtime.bar_config, custom_bar);
        assert_eq!(runtime.session_config, custom_session);

        // Missing files cleanly revert to shell defaults.
        runtime.config_settle.hint(due, Duration::ZERO);
        assert!(runtime.settle_config_with(
            due,
            || preferences::BarConfigRead::Missing,
            || preferences::SessionConfigRead::Missing,
        ));
        assert_eq!(
            runtime.bar_config,
            crate::features::bar::config::BarConfig::standard()
        );
        assert_eq!(runtime.session_config, SessionConfig::standard());
    }

    use crate::features::notifications::model::HistoryRecord;
    use crate::features::pairing::link::PairingRequest;

    #[test]
    fn toast_redraws_release_each_input_region() {
        const REDRAWS: usize = 16;
        let mut peer = frame_fixture::FramePeer::new();
        let mut runtime = runtime_with_notification();
        // Synthetic teardown leaves the two borrowed proxies with the wire peer.
        runtime.compositor = peer.compositor;
        runtime.toasts.toasts_mut()[0].surface.surface = peer.surface;

        for _ in 0..REDRAWS {
            runtime.apply_toast_input_region_for(0, Measured::default());
        }
        // An empty column needs an empty region, not a null (infinite) region.
        runtime.state = NotificationState::default();
        runtime.apply_toast_input_region_for(0, Measured::default());

        for _ in 0..REDRAWS {
            assert_eq!(peer.read_input_region().len(), 1);
        }
        assert!(peer.read_input_region().is_empty());
        peer.collect();
    }

    /// A frame callback belongs to whichever surface asked for it, and every one is asked.
    #[test]
    fn a_finished_frame_is_retired_from_the_surface_that_asked_for_it() {
        let mut runtime = runtime_with_notification();
        // Distinct addresses: every dangling pointer is the same one, and a fixture's toast
        // already holds it.
        let prompt = 0x3000 as *mut wl_callback;
        let center = 0x4000 as *mut wl_callback;
        runtime.prompt.frame = prompt;
        runtime.center.frame = center;

        // The question was missing from this chain. The handler destroys the callback whether or
        // not anybody claims it, so an unclaimed one stayed on its surface as a pointer to freed
        // memory — and went to `wl_proxy_destroy` a second time when the question was torn down.
        assert!(runtime.retire_frame(prompt), "nobody claimed the question");
        assert!(
            runtime.prompt.frame.is_null(),
            "claimed and still holding the freed pointer"
        );

        assert!(runtime.retire_frame(center));
        assert!(runtime.center.frame.is_null());
        // And one nobody asked for is nobody's, which is what an unclaimed callback has to stay.
        assert!(!runtime.retire_frame(0x5000 as *mut wl_callback));
    }

    /// A question with a device waiting on it outranks the panel somebody opened.
    #[test]
    fn a_pairing_question_sits_above_the_panel_rather_than_beside_it() {
        const {
            // They used to be the same level, and which landed on top was then whatever the
            // compositor did with two surfaces asking for the same thing. It put the question
            // under the panel, and a question nobody can see is a question nobody answers.
            assert!(PROMPT_LAYER > CENTER_LAYER);
            // And a question is at least as urgent as a toast, which is the other thing here
            // allowed to punch through a fullscreen client.
            assert!(PROMPT_LAYER >= TOAST_LAYER);
        }
    }

    /// The pointer says what a question offers, exactly as the panel's own question does.
    ///
    /// A dialog whose buttons never change the cursor looks painted on. It was half of why the
    /// accepting answer read as unpressable: it did not light up and the pointer did not change,
    /// so nothing at all said the button was under the hand.
    #[test]
    fn a_pairing_question_tells_the_pointer_what_it_is_over() {
        use crate::platform::wayland::{
            WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT as ARROW,
            WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER as HAND,
            WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT as CARET,
        };
        // A hand over either answer, whichever it is.
        for zone in [PromptZone::Accept, PromptZone::Reject] {
            assert_eq!(cursor_shape_for_prompt_hover(Some(zone), false), HAND);
            // An answer outranks the band under it, which cannot overlap it anyway.
            assert_eq!(cursor_shape_for_prompt_hover(Some(zone), true), HAND);
        }
        // A caret only over a band that takes typing.
        assert_eq!(cursor_shape_for_prompt_hover(None, true), CARET);
        assert_eq!(cursor_shape_for_prompt_hover(None, false), ARROW);

        // And the surface starts and ends with the arrow, so a question going away does not
        // leave a hand over the desktop it uncovered.
        let mut runtime = runtime_with_notification();
        assert_eq!(runtime.prompt_cursor, ARROW);
        runtime.prompt_cursor = HAND;
        runtime.destroy_prompt();
        assert_eq!(runtime.prompt_cursor, ARROW);
    }

    /// The question is laid out where a press is tested, which is the logical surface.
    ///
    /// The renderer is handed device pixels and the scene is scaled on its way out, so a layout
    /// measured from that pair would place the answers at twice their size on a doubled screen —
    /// drawn in one place and pressed in another.
    #[test]
    fn a_question_is_laid_out_in_the_units_a_press_arrives_in() {
        let mut runtime = runtime_with_notification();
        runtime.prompt.surface = 0x1000 as *mut wl_surface;
        runtime.prompt.width = 1920;
        runtime.prompt.height = 1080;
        runtime.prompt.scale = SurfaceScale::Integer(2);
        asking(&mut runtime, PairingPrompt::Confirm { passkey: 42 });

        let layout = runtime.prompt_layout().expect("a question is up");
        // The logical output, not the 3840x2160 buffer it is painted into.
        assert_eq!(layout.modal.scrim, Rect::new(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(runtime.prompt.physical_size(), Some((3840, 2160)));

        // And a press in the middle of the accepting answer lands on it.
        let accept = layout.button(PromptZone::Accept);
        assert_eq!(
            layout.zone_at(
                accept.x + accept.width * 0.5,
                accept.y + accept.height * 0.5
            ),
            Some(PromptZone::Accept)
        );
    }

    /// The question asks the seat for as much as the panel it opens over does.
    ///
    /// The control center is a separate process and a modal: it asks for exclusive keyboard
    /// interactivity. A compositor keeps its exclusive layer surfaces in its input manager and
    /// hands the pointer to one while any exists, so a question asking for less than that is a
    /// question the seat never offers a press to — however far above the panel it is drawn. It
    /// asked for on-demand, and the panel's own passphrase question, drawn inside that exclusive
    /// surface, was pressable the whole time this one was not.
    #[test]
    fn a_pairing_question_asks_the_seat_for_as_much_as_the_panel_it_opens_over() {
        const {
            assert!(PROMPT_KEYBOARD_MODE == KEYBOARD_EXCLUSIVE);
            // Strictly more than the notification center, which is content to be typed into when
            // somebody points at it and must not take the seat off whatever is already up.
            assert!(PROMPT_KEYBOARD_MODE != KEYBOARD_ON_DEMAND);
            assert!(PROMPT_KEYBOARD_MODE != KEYBOARD_NONE);
        }
        // And it asks for it whatever the compositor's layer-shell version is. On-demand arrived
        // in version four, so the center has to fall back to asking for nothing on an older one —
        // exclusive has been there since the first, and a question falling back to nothing is a
        // question that cannot be typed into.
        let mut runtime = runtime_with_notification();
        runtime.layer_shell_version = 1;
        assert_eq!(runtime.center_keyboard_mode(), KEYBOARD_NONE);
        assert_eq!(PROMPT_KEYBOARD_MODE, KEYBOARD_EXCLUSIVE);
    }

    /// The follow-up keeps the cycle awake, because nothing else will.
    ///
    /// What the link is worth waiting for, and when to look again, is the pairing module's to
    /// answer and tested there. What only the loop can answer is this: that its own sleep is
    /// shortened to meet the look the link is owed.
    #[test]
    fn a_pairing_being_followed_through_is_owed_a_look() {
        let mut runtime = runtime_with_notification();
        assert!(runtime.pairing_link.is_none());

        let now = runtime.now();
        let link = PairingLink::following("/org/bluez/hci0/dev_AA".to_owned(), now);
        let ceiling = i32::try_from(link.until_due(now).as_millis()).unwrap_or(i32::MAX);
        runtime.pairing_link = Some(link);

        // The cycle cannot sleep past the next look. Asked of this clause alone rather than of
        // the whole fold, because the fold is already at nought for its own reasons and a ceiling
        // that happens to sit under it would prove nothing.
        assert!(runtime.link_wakeup(60_000) <= ceiling);
        // Even a cycle with nothing else to wait for is brought back for this.
        assert_eq!(runtime.link_wakeup(-1), runtime.link_wakeup(60_000));

        // And it asks nothing of the cycle once there is nothing to follow through.
        runtime.pairing_link = None;
        assert_eq!(runtime.link_wakeup(60_000), 60_000);
        assert_eq!(runtime.link_wakeup(-1), -1);
    }

    /// Tearing down a panel that is not there does nothing, and touches nothing.
    ///
    /// `resolve_presentation` runs on every turn of the loop, and it tears the notification
    /// center down whenever the center is not open — which is nearly always. That teardown ran
    /// its whole body each time, and part of its body was clearing the scroll accumulator.
    ///
    /// So every turn of the loop threw away travel gathered on the bar. A wheel never noticed:
    /// its detents are counted by the compositor and the gathered travel is not what it uses. A
    /// finger has nothing else — so a touchpad only ever worked when one single report was a
    /// whole step by itself, which is to say when the swipe was fast. Reported exactly that way,
    /// four times, and this is what it was.
    #[test]
    fn tearing_down_a_panel_that_is_not_there_keeps_what_the_bar_was_gathering() {
        let mut runtime = runtime_with_notification();
        assert!(runtime.center.surface.is_null(), "no center is open here");

        // Half a step of finger, gathered on the bar.
        runtime
            .pointer_axis
            .source(crate::runtime::scroll::AxisSource::Finger);
        runtime.pointer_axis.accumulate(10 * 256);
        assert_eq!(runtime.pointer_axis.frame(Duration::from_millis(0)), 0);

        // A turn of the loop, which tears down a center that was never up.
        runtime.destroy_center();

        // The other half arrives and the two make a step, as they would have without the turn.
        runtime.pointer_axis.accumulate(10 * 256);
        assert_eq!(
            runtime.pointer_axis.frame(Duration::from_millis(10)),
            1,
            "a turn of the loop threw away what the bar had gathered"
        );
    }

    /// Input follows the question, because the panel it opens over holds a grab of its own.
    ///
    /// The control center is a separate process on the same layer, and it is a modal: it takes
    /// the compositor's focus grab, which routes every press to it and nothing to anyone else.
    /// A question drawn over that is a question that cannot be pressed — it looked like it was
    /// underneath, which is what was reported, and it was the input that was underneath.
    #[test]
    fn a_pairing_question_takes_the_input_grab_from_whatever_is_already_open() {
        let mut runtime = runtime_with_notification();
        runtime.center.surface = 0x2000 as *mut wl_surface;
        runtime.prompt.surface = 0x1000 as *mut wl_surface;

        // With nothing asked, the notification center owns input exactly as it always has.
        assert_eq!(runtime.focus_grab_surface(), runtime.center.surface);

        // A device waiting on an answer outranks a panel somebody opened.
        asking(&mut runtime, PairingPrompt::Confirm { passkey: 42 });
        assert_eq!(runtime.focus_grab_surface(), runtime.prompt.surface);

        // And when the question is gone, input goes back to whatever is still open rather than
        // to nothing at all.
        runtime.prompt.surface = std::ptr::null_mut();
        assert_eq!(runtime.focus_grab_surface(), runtime.center.surface);
        runtime.center.surface = std::ptr::null_mut();
        assert!(runtime.focus_grab_surface().is_null());
    }

    /// Every surface this shell puts on a layer has to be findable from a layer event.
    #[test]
    fn every_layer_this_shell_owns_is_recognised_from_its_own_layer() {
        let mut runtime = runtime_with_notification();
        // Distinct addresses, because every dangling pointer is the same one and a fixture's
        // toast already holds it.
        let prompt = 0x1000 as *mut zwlr_layer_surface_v1;
        let center = 0x2000 as *mut zwlr_layer_surface_v1;
        runtime.prompt.layer = prompt;

        // The one the chain used to drop. Toasts, the center and the bars were each named in it
        // and the question was not, so a configure meant for it fell through to nothing — and
        // nothing is a legitimate answer here, which is why the hole looked like one.
        assert_eq!(layer_owner(&runtime, prompt), LayerOwner::Prompt);

        // The center, on the same footing.
        runtime.prompt.layer = std::ptr::null_mut();
        runtime.center.layer = center;
        assert_eq!(layer_owner(&runtime, center), LayerOwner::Center);

        // And a layer nobody owns is still nobody's, which is the answer a hole imitates.
        runtime.center.layer = std::ptr::null_mut();
        assert_eq!(layer_owner(&runtime, center), LayerOwner::None);
    }

    fn asking(runtime: &mut ResidentRuntime, prompt: PairingPrompt) {
        assert!(runtime.pairing.ask(PairingRequest {
            name: None,
            device: "/org/bluez/hci0/dev_00_11_22_33_44_55".to_owned(),
            prompt,
        }));
        runtime.pairing_typed.clear();
        runtime.prompt_deadline = Some(runtime.now() + PAIRING_TIMEOUT);
    }

    #[test]
    fn a_question_that_asked_for_nothing_is_answered_by_a_press_alone() {
        let mut runtime = runtime_with_notification();
        asking(&mut runtime, PairingPrompt::Confirm { passkey: 42 });

        // Every prompt that carries its own code needs only a yes, and the accepting button is
        // what says it.
        assert_eq!(runtime.pairing_acceptance(), Some(PairingAnswer::Accept));
        runtime.accept_pairing();
        assert!(runtime.pairing.pending().is_none());
        assert!(runtime.prompt_deadline.is_none());
    }

    #[test]
    fn an_unfinished_code_is_not_an_answer() {
        // Sending an empty PIN would tell the device the user chose one, and a passkey that is
        // not a number is not a passkey. Both leave the question open so it can be finished.
        let mut runtime = runtime_with_notification();
        asking(&mut runtime, PairingPrompt::RequestPin);
        assert_eq!(runtime.pairing_acceptance(), None);
        runtime.accept_pairing();
        assert!(runtime.pairing.pending().is_some());

        runtime.end_pairing(PairingEnd::Cancelled);
        asking(&mut runtime, PairingPrompt::RequestPasskey);
        runtime.pairing_typed.insert("not a number");
        assert_eq!(runtime.pairing_acceptance(), None);
        runtime.accept_pairing();
        assert!(runtime.pairing.pending().is_some());

        // And a code that is one is.
        runtime.pairing_typed.clear();
        runtime.pairing_typed.insert("123456");
        assert_eq!(
            runtime.pairing_acceptance(),
            Some(PairingAnswer::Passkey(123_456))
        );
    }

    #[test]
    fn a_typed_code_stops_at_the_longest_one_that_can_be_sent() {
        // What arrives here is keyboard input, and a held key repeats. A field that grew without
        // limit would be one more place an unattended keyboard can consume memory.
        let mut runtime = runtime_with_notification();
        asking(&mut runtime, PairingPrompt::RequestPin);

        for _ in 0..MAX_PAIRING_TYPED + 8 {
            runtime.insert_pairing_text("7");
        }

        assert_eq!(
            runtime.pairing_typed.text().chars().count(),
            MAX_PAIRING_TYPED
        );
        // And one more press changes nothing rather than silently truncating what follows.
        assert!(!runtime.insert_pairing_text("7"));
    }

    #[test]
    fn a_second_device_is_refused_rather_than_replacing_the_first() {
        // BlueZ reads a refusal as "this agent is busy" and can fall back. Replacing would drop
        // the open question silently and leave the first device waiting on an answer nobody is
        // going to give.
        let mut runtime = runtime_with_notification();
        asking(&mut runtime, PairingPrompt::Confirm { passkey: 1 });

        assert!(!runtime.pairing.ask(PairingRequest {
            name: None,
            device: "/org/bluez/hci0/dev_66_77_88_99_aa_bb".to_owned(),
            prompt: PairingPrompt::Confirm { passkey: 2 },
        }));
        assert_eq!(
            runtime
                .pairing
                .pending()
                .map(|request| request.device.as_str()),
            Some("/org/bluez/hci0/dev_00_11_22_33_44_55")
        );
    }

    #[test]
    fn a_question_nobody_answered_gives_up_on_its_own() {
        // A device cannot be left holding a connection because nobody was at the machine, and a
        // dialog nobody dismissed must not sit over the desktop until the session ends.
        let mut runtime = runtime_with_notification();
        asking(&mut runtime, PairingPrompt::Authorize);
        let deadline = runtime.prompt_deadline.expect("the question is on a clock");

        // Until then the cycle is not allowed to sleep past it.
        assert!(runtime.bounded_timeout(-1) >= 0);
        runtime.prompt_deadline = Some(Duration::ZERO);
        runtime.drain_pairing();

        assert!(runtime.pairing.pending().is_none());
        assert!(runtime.prompt_deadline.is_none());
        assert!(deadline > Duration::ZERO);
    }

    #[test]
    fn closing_the_question_leaves_nothing_of_it_behind() {
        // A code typed into a pairing prompt is not a secret, but it is also nothing this
        // process has any reason to keep once the question it belonged to is gone.
        let mut runtime = runtime_with_notification();
        asking(&mut runtime, PairingPrompt::RequestPin);
        runtime.pairing_typed.insert("0000");

        runtime.end_pairing(PairingEnd::Cancelled);

        assert!(runtime.pairing.pending().is_none());
        assert!(runtime.pairing_typed.text().is_empty());
        assert!(runtime.prompt_deadline.is_none());
        assert!(runtime.prompt.surface.is_null());
    }

    #[test]
    fn a_file_outlives_the_sender_that_named_it() {
        let sender = [NotificationAction {
            key: "reply".to_owned(),
            label: "Reply".to_owned(),
        }];

        // While the record is live the sender's actions stand, and the file adds to them.
        let live = card_actions(&sender, Some("/tmp/capture.png"), true);
        assert_eq!(live.len(), 1 + FileAction::ALL.len());
        assert_eq!(live[0].key, "reply");

        // Once it has closed, the sender's actions go: invoking one would emit `ActionInvoked`
        // after `NotificationClosed`, to a sender that is not there. The file is still on disk,
        // so what it offers stays.
        let closed = card_actions(&sender, Some("/tmp/capture.png"), false);
        assert_eq!(closed.len(), FileAction::ALL.len());
        assert!(
            closed
                .iter()
                .all(|action| FileAction::parse(&action.key).is_some())
        );

        // And a record that named no file offers nothing once it has closed.
        assert!(card_actions(&sender, None, false).is_empty());
        assert_eq!(card_actions(&sender, None, true).len(), 1);
    }

    #[test]
    fn a_press_names_the_card_under_it_even_while_one_is_leaving() {
        // The one thing that can go wrong here and not be visible: a leaving toast still
        // occupies a place in the column, so counting only the visible ones would hand a press
        // meant for the card under the pointer to the one above it, for as long as anything was
        // on its way out.
        let mut runtime = runtime_with_notifications(3);
        let visible = runtime.state.visible_toasts().to_vec();
        assert_eq!(visible.len(), 3);

        // Nothing leaving: each place is the toast that is there.
        assert_eq!(
            (0..3)
                .map(|index| runtime.lifecycle_for_toast(index))
                .collect::<Vec<_>>(),
            visible.iter().copied().map(Some).collect::<Vec<_>>()
        );

        // The middle one leaves, and keeps its place while it goes.
        let leaving = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == visible[1])
            .expect("the record is live")
            .clone();
        runtime.departures.push_leaving(DepartingToast {
            record: leaving,
            age: "now".to_owned(),
            app_name_width: 64.0,
            body_lines: 1,
            motion: Motion::starting(runtime.now(), motion::SHORT),
        });

        // Its place answers nothing, and every other place still answers what is drawn there —
        // not what would be there if the leaving one had already gone.
        assert_eq!(runtime.lifecycle_for_toast(0), Some(visible[0]));
        assert_eq!(runtime.lifecycle_for_toast(1), None);
        assert_eq!(runtime.lifecycle_for_toast(2), Some(visible[1]));
        assert_eq!(runtime.lifecycle_for_toast(3), Some(visible[2]));
    }

    #[test]
    fn a_toast_arriving_during_an_exit_pushes_the_leaving_one_down() {
        let mut runtime = runtime_with_notifications(3);
        let visible = runtime.state.visible_toasts().to_vec();
        // Newest first, so the fixture's last arrival is at the top.
        assert_eq!(visible.len(), 3);
        // One pass so the column is known: only a toast that has been seen on screen can be
        // noticed leaving it.
        runtime.settle_toast_departures();

        // The middle one goes, and holds its place while it does.
        let _ = runtime
            .state
            .close(visible[1], CloseReason::Dismissed, runtime.now());
        runtime.settle_toast_departures();
        assert_eq!(runtime.lifecycle_for_toast(0), Some(visible[0]));
        assert_eq!(runtime.lifecycle_for_toast(1), None);
        assert_eq!(runtime.lifecycle_for_toast(2), Some(visible[2]));

        // A new one lands on top mid-exit. Everything under it moves down a place — the card on
        // its way out included, because it is still part of the column somebody is looking at.
        // Held to the index it left from, it would stand on the card below it until it faded.
        let outcome = runtime.state.receive(
            arriving_request(),
            Duration::from_millis(500),
            TEST_WALL_CLOCK,
        );
        let arrived = outcome.accepted.expect("the arrival is accepted");
        runtime.settle_toast_departures();

        assert_eq!(runtime.lifecycle_for_toast(0), Some(arrived));
        assert_eq!(runtime.lifecycle_for_toast(1), Some(visible[0]));
        assert_eq!(runtime.lifecycle_for_toast(2), None);
        assert_eq!(runtime.lifecycle_for_toast(3), Some(visible[2]));
    }

    fn arriving_request() -> NotificationRequest {
        NotificationRequest {
            image: None,
            replaces_id: None,
            app_name: "test app".into(),
            app_icon: "example".into(),
            desktop_entry: "org.example.App".into(),
            summary: "the newest".into(),
            body: "body".into(),
            actions: Vec::new(),
            urgency: Urgency::Normal,
            timeout: Timeout::SenderDefault,
            body_links: Vec::new(),
            resident: false,
            transient: false,
            file: None,
        }
    }

    #[test]
    fn a_toast_that_left_is_kept_only_until_it_has_finished_leaving() {
        // It belongs to the runtime and not to the state, because the state is right that it is
        // gone: nothing about it can be answered or expire. What is left is a picture, and a
        // picture nobody is drawing any more is a leak.
        let mut runtime = runtime_with_notification();
        let token = runtime.state.visible_toasts()[0];

        runtime.settle_toast_departures();
        assert!(runtime.departures.is_showing(&token));
        assert!(runtime.departures.leaving().is_empty());

        // Closed, so the state drops it and this is the turn that notices.
        let outcome = runtime
            .state
            .close(token, CloseReason::Dismissed, runtime.now());
        drop(outcome);
        runtime.settle_toast_departures();

        assert_eq!(runtime.departures.leaving().len(), 1);
        assert!(!runtime.departures.is_showing(&token));
        assert!(runtime.toast_departure_remaining().is_some());

        // And once the movement is over it is gone, rather than kept for a session.
        runtime.started = std::time::Instant::now() - motion::SHORT * 4;
        runtime.settle_toast_departures();
        assert!(runtime.departures.leaving().is_empty());
        assert_eq!(runtime.toast_departure_remaining(), None);
    }

    #[test]
    fn a_turn_writes_at_most_one_snapshot_however_much_arrived() {
        // History is written once per loop turn, not once per notification. A burst that arrived
        // together is one write, and a turn with nothing new is none at all — otherwise the
        // store is rewritten as fast as a sender can talk.
        let mut runtime = runtime_with_notification();

        // Several arrivals inside one turn still mark the same one flag.
        runtime.history_dirty = true;
        runtime.history_dirty = true;
        assert!(runtime.history_dirty);

        runtime.persist_history();
        assert!(
            !runtime.history_dirty,
            "what was handed over is no longer owed"
        );

        // And the turns after it have nothing to hand over, however many of them there are.
        let handed = runtime.history_generation;
        runtime.persist_history();
        runtime.persist_history();
        assert_eq!(runtime.history_generation, handed);
    }

    #[test]
    fn a_finished_save_does_not_ask_for_another_one() {
        // The defect this guards. A completion is delivered on an eventfd that wakes this very
        // loop, so it is read on a turn that has already submitted a newer generation. While the
        // flag was cleared by matching the acknowledgement against the latest generation, that
        // comparison could not hold, the history stayed owed, and the finish of one save became
        // the reason for the next — six a second against one notification a second, every one of
        // them rewriting every stored image.
        let mut runtime = runtime_with_notification();
        runtime.history_dirty = true;
        runtime.persist_history();
        let handed = runtime.history_generation;

        // An older generation reporting success, which is the ordinary case and not an error.
        runtime.apply_save_result(crate::platform::notification_store::SaveResult {
            generation: handed.wrapping_sub(1),
            requested: 1,
            retained: 1,
            error: None,
        });

        assert!(
            !runtime.history_dirty,
            "a save that finished is not a reason to save again"
        );
        runtime.persist_history();
        assert_eq!(runtime.history_generation, handed);
    }

    #[test]
    fn a_save_that_failed_stays_owed_and_is_offered_again_after_a_backoff() {
        // A store that broke says so, and the history stays owed. It used to be offered once more
        // and then let go, because the worker refused everything after a failure and a history
        // left marked would have been rebuilt -- every retained record's pixels with it -- on
        // every turn to be refused every time. The worker no longer leaves on a failure, so the
        // history is offered again -- but only once the backoff has run, which is what keeps the
        // rebuild off the turns in between.
        let mut runtime = runtime_with_notification();
        runtime.history_dirty = true;
        runtime.persist_history();

        runtime.apply_save_result(crate::platform::notification_store::SaveResult {
            generation: runtime.history_generation,
            requested: 1,
            retained: 1,
            error: Some("no room on the device".into()),
        });
        assert!(runtime.history_dirty, "a failure leaves the history owed");

        // Not on the next turn: the backoff has not run, and nothing is rebuilt for it.
        runtime.persist_history();
        assert!(
            runtime.history_dirty,
            "a history is not offered again before its backoff has run"
        );

        // Once it has, the offer is made. This fixture has no store to take it, and an offer
        // that meets no store clears the flag rather than owing a history to nobody.
        runtime.started -= Duration::from_secs(2);
        runtime.persist_history();
        assert!(
            !runtime.history_dirty,
            "a history is offered again once its backoff has run"
        );
    }

    #[test]
    fn pressing_the_button_that_is_drawn_is_what_reaches_the_file() {
        // Everything else about this feature is verified where the pixels are: the button is
        // drawn, at a width measured from its own label, on a record whose sender is long gone.
        // What that cannot show is that the rectangle under the pointer is the one wired to the
        // action — so this presses exactly where the paint put it and follows what happens.
        let mut runtime = runtime_with_notification();
        let entry = runtime.state.history()[0].clone();
        runtime.state.restore(
            vec![HistoryRecord {
                // Absent on purpose: pressing a button whose file has gone is the one outcome
                // this path can observe without opening something on somebody's desktop.
                file: Some("/nonexistent/rhyven/capture.png".to_owned()),
                ..entry
            }],
            false,
        );
        let id = runtime.state.history()[0].id;

        // Built the way a paint builds them, so the buttons are the ones a frame would draw.
        let actions = card_action_lists(&runtime.state);
        runtime.center_actions.clone_from(&actions);
        let records = card_records(
            &runtime.state,
            Measured {
                actions: &actions,
                ..Measured::default()
            },
            &runtime.expanded,
            None,
        );
        let row = CenterLayout::new()
            .rows(&records, 0.0)
            .into_iter()
            .find(|row| row.id == id)
            .expect("the record has a row");
        let open = row
            .card
            .actions()
            .iter()
            .find(|action| {
                FileAction::parse(&records[row.index].actions[action.index].key)
                    == Some(FileAction::Open)
            })
            .expect("a record that named a file offers to open it")
            .bounds;
        drop(records);

        // The middle of the button, which is where a person aims.
        runtime.press_center(open.x + open.width * 0.5, open.y + open.height * 0.5);

        // The press reached the file, found it gone, and stopped offering it — which is only
        // reachable through `open_record_file`.
        assert_eq!(runtime.state.history()[0].file, None);

        // And a press just outside the same button reaches nothing, so the hitbox is the button
        // rather than the card it sits on.
        runtime.state.restore(
            vec![HistoryRecord {
                file: Some("/nonexistent/rhyven/capture.png".to_owned()),
                ..runtime.state.history()[0].clone()
            }],
            false,
        );
        runtime.press_center(open.x - 4.0, open.y + open.height * 0.5);
        assert_eq!(
            runtime.state.history()[0].file.as_deref(),
            Some("/nonexistent/rhyven/capture.png")
        );
    }

    #[test]
    fn a_file_that_is_gone_stops_being_offered() {
        // What is on disk between one press and the next is not something this process wrote, so
        // the path is re-checked rather than trusted from when it was stored — and a path that
        // no longer names a file is dropped from the record, which takes the button with it.
        let mut runtime = runtime_with_notification();
        let id = runtime.state.history()[0].id;
        runtime.state.restore(
            vec![HistoryRecord {
                file: Some("/nonexistent/rhyven/capture.png".to_owned()),
                ..runtime.state.history()[0].clone()
            }],
            false,
        );

        runtime.open_record_file(id, FileAction::Open);

        assert_eq!(runtime.state.history()[0].file, None);
        assert!(card_actions(&[], runtime.state.history()[0].file.as_deref(), false).is_empty());
    }

    #[test]
    fn a_capture_deleted_between_sessions_is_not_restored_as_a_button() {
        let mut runtime = runtime_with_notification();
        runtime.state.restore(
            vec![HistoryRecord {
                file: Some("/nonexistent/rhyven/capture.png".to_owned()),
                ..runtime.state.history()[0].clone()
            }],
            false,
        );

        runtime.state.prune_missing_files();

        assert_eq!(runtime.state.history()[0].file, None);
    }

    fn runtime_with_notifications(count: usize) -> ResidentRuntime {
        let mut runtime = runtime_with_notification();
        for index in 1..count {
            let outcome = runtime.state.receive(
                NotificationRequest {
                    image: None,
                    replaces_id: None,
                    app_name: "test app".into(),
                    app_icon: "example".into(),
                    desktop_entry: "org.example.App".into(),
                    summary: format!("summary {index}"),
                    body: "body".into(),
                    actions: Vec::new(),
                    urgency: Urgency::Normal,
                    timeout: Timeout::SenderDefault,
                    body_links: Vec::new(),
                    resident: false,
                    transient: false,
                    file: None,
                },
                // Distinct and increasing, because the column is ordered by arrival: a fixture
                // where everything landed at the same instant could not express an order, let
                // alone tell a right one from a wrong one.
                Duration::from_millis(index as u64),
                TEST_WALL_CLOCK,
            );
            assert!(outcome.accepted.is_some());
        }
        assert_eq!(runtime.state.history().len(), count);
        runtime
    }

    fn runtime_with_notification() -> ResidentRuntime {
        let mut runtime = ResidentRuntime::isolated();
        runtime.synthetic_proxies = true;
        runtime.toasts.push(Toast {
            output_global: TOAST_OUTPUT_GLOBAL,
            surface: synthetic_toast_surface(),
        });
        let outcome = runtime.state.receive(
            NotificationRequest {
                image: None,
                replaces_id: None,
                app_name: "test app".into(),
                app_icon: "example".into(),
                desktop_entry: "org.example.App".into(),
                summary: "summary".into(),
                body: "body".into(),
                actions: Vec::new(),
                urgency: Urgency::Normal,
                timeout: Timeout::SenderDefault,
                body_links: Vec::new(),
                resident: false,
                transient: false,
                file: None,
            },
            Duration::ZERO,
            TEST_WALL_CLOCK,
        );
        assert!(outcome.accepted.is_some());
        runtime
    }

    fn assert_presentation_torn_down(runtime: &ResidentRuntime) {
        assert!(runtime.toasts.toasts().is_empty());
    }

    fn arm_center_surface(runtime: &mut ResidentRuntime) {
        runtime.state.open_center(runtime.now());
        runtime.center.surface = std::ptr::NonNull::<wl_surface>::dangling().as_ptr();
        runtime.center.layer = (&raw mut CENTER_LAYER_PLACEHOLDER).cast::<zwlr_layer_surface_v1>();
        runtime.center.configured = true;
    }

    /// A distinct address, so the center layer proxy never aliases the toast placeholder.
    static mut CENTER_LAYER_PLACEHOLDER: u8 = 0;

    fn assert_center_torn_down(runtime: &ResidentRuntime) {
        assert!(runtime.center.surface.is_null());
        assert!(runtime.center.layer.is_null());
        assert!(runtime.center.renderer.is_none());
        assert!(!runtime.center.configured);
    }

    #[test]
    fn shutdown_unmaps_every_configured_surface_before_destroying_ownership() {
        let mut runtime = runtime_with_notification();
        runtime.prompt = synthetic_toast_surface();
        arm_center_surface(&mut runtime);
        runtime.bars.push(Bar {
            output_global: 2,
            surface: synthetic_toast_surface(),
        });
        runtime.wallpapers.push(wallpaper::Wallpaper {
            output_global: 3,
            surface: synthetic_toast_surface(),
        });
        let toast_surface = runtime.toasts.toasts()[0].surface.surface;
        let center_surface = runtime.center.surface;

        assert_eq!(
            runtime.unmap_presentation_before_destroy(),
            QueuedUnmaps {
                count: 5,
                can_acknowledge: true,
            }
        );
        assert!(!runtime.toasts.toasts()[0].surface.configured);
        assert!(!runtime.prompt.configured);
        assert!(!runtime.center.configured);
        assert!(!runtime.bars.bars()[0].surface.configured);
        assert!(
            !runtime
                .wallpapers
                .at_mut(0)
                .expect("synthetic wallpaper remains owned")
                .surface
                .configured
        );
        assert_eq!(runtime.toasts.toasts()[0].surface.surface, toast_surface);
        assert_eq!(runtime.center.surface, center_surface);
        assert_eq!(
            runtime.unmap_presentation_before_destroy(),
            QueuedUnmaps {
                count: 0,
                can_acknowledge: true,
            }
        );
    }

    #[test]
    fn orderly_shutdown_enters_the_unmap_phase_once_before_drop() {
        let mut runtime = runtime_with_notification();
        let surface = runtime.toasts.toasts()[0].surface.surface;

        runtime.drain_presentation_before_shutdown();
        runtime.drain_presentation_before_shutdown();

        assert!(runtime.presentation_draining);
        assert!(!runtime.toasts.toasts()[0].surface.configured);
        assert_eq!(runtime.toasts.toasts()[0].surface.surface, surface);
    }

    #[test]
    fn shutdown_flushes_once_and_never_retries_a_failed_nonblocking_flush() {
        let display = std::ptr::NonNull::<wl_display>::dangling().as_ptr();
        let calls = std::cell::Cell::new(0);

        let result = flush_queued_unmaps_with(display, 6, false, |_| {
            calls.set(calls.get() + 1);
            -1
        });

        assert_eq!(result, Some(-1));
        assert_eq!(calls.get(), 1);
        assert_eq!(flush_queued_unmaps_with(display, 0, false, |_| 0), None);
        assert_eq!(flush_queued_unmaps_with(display, 6, true, |_| 0), None);
    }

    #[test]
    fn a_full_wayland_socket_polls_writable_without_losing_read_dispatch() {
        assert_eq!(wayland_poll_events_after_flush(0, None), Some(POLLIN));
        assert_eq!(
            wayland_poll_events_after_flush(-1, Some(11)),
            Some(POLLIN | POLLOUT)
        );
        assert_eq!(wayland_poll_events_after_flush(-1, Some(32)), None);
        assert!(!wayland_connection_failed(POLLIN | POLLOUT));
        for failure in [POLLERR, POLLHUP, POLLNVAL] {
            assert!(wayland_connection_failed(POLLIN | failure));
        }
    }

    #[test]
    fn shutdown_sync_accepts_only_its_callback_and_forgets_it_after_acknowledgement() {
        let mut expected_value = 0_u8;
        let mut foreign_value = 0_u8;
        let expected = (&raw mut expected_value).cast::<wl_callback>();
        let foreign = (&raw mut foreign_value).cast::<wl_callback>();
        let sync = ShutdownSync::new(expected);

        assert!(!sync.acknowledge(foreign));
        assert_eq!(sync.callback.get(), expected);
        assert!(!sync.acknowledged.get());
        assert!(sync.acknowledge(expected));
        assert!(sync.callback.get().is_null());
        assert!(sync.acknowledged.get());
        assert!(!sync.acknowledge(expected));
        assert!(sync.take_pending().is_null());
    }

    #[test]
    fn shutdown_wait_retries_until_the_compositor_acknowledges() {
        let started = Instant::now();
        let turns = Cell::new(0);

        let outcome = wait_for_shutdown_ack_with(
            started + Duration::from_millis(25),
            || started,
            |timeout| {
                assert_eq!(timeout, 25);
                turns.set(turns.get() + 1);
                Ok(turns.get() == 2)
            },
        );

        assert_eq!(outcome, ShutdownDrain::Acknowledged);
        assert_eq!(turns.get(), 2);
    }

    #[test]
    fn shutdown_wait_stops_at_its_deadline_without_polling_again() {
        let deadline = Instant::now();
        let turns = Cell::new(0);

        let outcome = wait_for_shutdown_ack_with(
            deadline,
            || deadline,
            |_| {
                turns.set(turns.get() + 1);
                Ok(false)
            },
        );

        assert_eq!(outcome, ShutdownDrain::TimedOut);
        assert_eq!(turns.get(), 0);
        assert_eq!(
            poll_timeout_until(deadline + Duration::from_nanos(1), deadline),
            1
        );
    }

    #[test]
    fn shutdown_wait_reports_a_wayland_failure_instead_of_retrying_it() {
        let started = Instant::now();
        let turns = Cell::new(0);

        let outcome = wait_for_shutdown_ack_with(
            started + Duration::from_millis(25),
            || started,
            |_| {
                turns.set(turns.get() + 1);
                Err("synthetic Wayland failure".into())
            },
        );

        assert_eq!(
            outcome,
            ShutdownDrain::Failed("synthetic Wayland failure".into())
        );
        assert_eq!(turns.get(), 1);
    }

    fn assert_toast_presentation_intact(runtime: &ResidentRuntime) {
        let toast = runtime
            .toasts
            .toasts()
            .first()
            .expect("the synthetic toast column should still exist");
        assert!(!toast.surface.surface.is_null());
        assert!(!toast.surface.layer.is_null());
        assert!(toast.surface.configured);
    }

    fn assert_notification_runtime_remains_alive(runtime: &mut ResidentRuntime) {
        assert_eq!(runtime.state.records().len(), 1);
        assert!(runtime.dbus.is_some());
        let plan = runtime
            .glib
            .prepare_poll()
            .expect("presentation teardown must not stop GLib polling");
        assert!(plan.timeout() >= -1);
    }

    #[test]
    fn notification_constructor_failure_keeps_the_resident_glib_loop_available() {
        let runtime = ResidentRuntime::new_with_notification_dbus(|_| {
            Err("synthetic notification export failure".into())
        })
        .expect("resident runtime");

        assert!(runtime.dbus.is_none());
        assert!(runtime.notification_ipc.is_none());
        assert!(runtime.timer.is_none());
        assert!(runtime.store.is_none());
        let plan = runtime.glib.prepare_poll().expect("shared GLib polling");
        assert!(plan.timeout() >= -1);
        drop(plan);
    }

    #[test]
    fn feature_lost_removes_only_notifications_and_is_idempotent() {
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.records()[0].lifecycle;
        runtime.notification_ipc = Some(NotificationIpc::test_stub());
        arm_center_surface(&mut runtime);
        runtime.bars.push(crate::runtime::bar::Bar {
            output_global: 91,
            surface: LayerSurface::default(),
        });
        runtime.tray_generation = 17;
        runtime.hypr_connection_epoch = 23;

        runtime.reduce_dbus_requests(vec![DbusRequest::FeatureLost]);

        assert!(runtime.dbus.is_none());
        assert!(runtime.notification_ipc.is_none());
        assert!(runtime.timer.is_none());
        assert!(runtime.store.is_none());
        assert!(runtime.store_worker.is_none());
        assert!(runtime.state.records().is_empty());
        assert_presentation_torn_down(&runtime);
        assert_center_torn_down(&runtime);
        assert!(runtime.bars.has_output(91));
        assert_eq!(runtime.tray_generation, 17);
        assert_eq!(runtime.hypr_connection_epoch, 23);
        assert!(runtime.glib.prepare_poll().is_ok());
        assert!(
            runtime
                .emit_effects(vec![NotificationEffect::Close {
                    lifecycle,
                    reason: CloseReason::Dismissed,
                }])
                .is_ok()
        );

        runtime.reduce_dbus_requests(vec![DbusRequest::FeatureLost]);
        assert!(runtime.bars.has_output(91));
        assert_eq!(runtime.tray_generation, 17);
    }

    /// A descriptor going bad used to end the session, taking the bar and the tray with it.
    #[test]
    fn a_failed_expiry_timer_is_given_up_and_scheduled_rather_than_ending_the_session() {
        let mut runtime = runtime_with_notification();
        runtime.timer = Some(TimerFd::new().expect("a timer descriptor"));

        runtime.lose_expiry_timer("synthetic descriptor failure");

        assert!(runtime.timer.is_none(), "a broken descriptor is let go");
        // Held rather than retried on the next turn: a descriptor that just failed is not one to
        // ask for again immediately, and a hot retry loop is its own outage.
        // Bounded against the live clock rather than pinned to it: what matters is that an
        // attempt is owed and is not yet allowed, not the microseconds this test took to ask.
        let remaining = runtime
            .expiry_timer_retry
            .remaining(runtime.now())
            .expect("a lost timer owes another attempt");
        assert!(remaining > Duration::ZERO && remaining <= Duration::from_secs(1));
        let now = runtime.now();
        assert!(!runtime.expiry_timer_retry.ready(now));

        // And nothing reopens it while the backoff stands, so the wait is real.
        runtime.ensure_expiry_timer(now);
        assert!(runtime.timer.is_none());
    }

    /// Answering it with a set instead of a scan must not change any of the answers.
    #[test]
    fn only_history_entries_with_a_live_record_are_actionable() {
        let mut runtime = runtime_with_notification();
        let live = runtime.state.records()[0].lifecycle;
        let retired = NotificationRequest {
            summary: "retired".into(),
            ..arriving_request()
        };
        let retired = runtime
            .state
            .receive(retired, runtime.now(), TEST_WALL_CLOCK)
            .accepted
            .expect("the second notification is admitted");
        // Closing it leaves the history entry and takes the live record, which is exactly the
        // difference this flag reports.
        runtime
            .state
            .close(retired, CloseReason::Dismissed, runtime.now());
        assert_eq!(runtime.state.history().len(), 2);

        let ids = actionable_ids(&runtime.state);
        assert!(ids.contains(&live.id));
        assert!(!ids.contains(&retired.id));

        let ages = card_ages(&runtime.state, TEST_WALL_CLOCK);
        let records = card_records(
            &runtime.state,
            Measured {
                ages: &ages,
                ..Measured::default()
            },
            &HashSet::new(),
            None,
        );
        for record in &records {
            assert_eq!(
                record.actionable,
                record.id == live.id,
                "a card offers its buttons only while there is something to invoke them on"
            );
        }
    }

    /// A closed panel is not a panel with a smaller list; it is one that measured nothing.
    #[test]
    fn closing_the_center_releases_what_it_measured() {
        let mut runtime = runtime_with_notification();
        runtime.center_body_lines = vec![3; 500];
        runtime.center_action_widths = vec![vec![40.0]; 500];
        runtime.center_actions = vec![
            vec![NotificationAction {
                key: "open".into(),
                label: "Open".into(),
            }];
            500
        ];
        runtime
            .center_openings
            .insert(runtime.state.history()[0].id, Duration::ZERO);

        runtime.close_center_presentation();

        // Capacity as well as length: clearing a vector keeps what it grew to, which is most of
        // what there was to give back.
        assert_eq!(runtime.center_body_lines.capacity(), 0);
        assert_eq!(runtime.center_action_widths.capacity(), 0);
        assert_eq!(runtime.center_actions.capacity(), 0);
        assert_eq!(runtime.center_body_geometry.capacity(), 0);
        assert!(runtime.center_openings.is_empty());
        assert!(!runtime.state.center_open());
    }

    /// The tray used to be read from the bus every second, which woke every application that
    /// published an item several times a second to ask about an icon that had not changed.
    #[test]
    fn the_tray_is_read_when_the_bus_says_so_and_not_on_a_clock() {
        // A read is a request to the real reader, whose thread connects to the session bus.
        if rerun_in_private_session(
            "runtime::resident::tests::the_tray_is_read_when_the_bus_says_so_and_not_on_a_clock",
        ) {
            return;
        }
        let mut runtime = runtime_with_notification();
        runtime.tray_worker = Some(TrayWorker::new().expect("a tray reader"));
        let before = runtime.tray_generation;

        // A turn with nothing announced reads nothing. This is the ordinary turn.
        runtime.refresh_tray();
        assert_eq!(
            runtime.tray_generation, before,
            "silence costs no round trips"
        );

        // A signal from an item or the watcher sets the flag the subscriptions write to.
        *runtime.tray_dirty = true;
        runtime.refresh_tray();
        assert!(
            !*runtime.tray_dirty,
            "the flag is consumed, so one signal asks for one read"
        );

        // And it stays consumed: a burst of signals between two turns is still one read.
        let after_first = runtime.tray_generation;
        runtime.refresh_tray();
        assert_eq!(runtime.tray_generation, after_first);
    }

    /// When this process is the watcher, a registration is something it is told directly — and
    /// whether the daemon hands a connection its own broadcast back is not a thing to depend on.
    #[test]
    fn the_watchers_own_list_moving_is_enough_to_read_the_tray_back() {
        let mut runtime = runtime_with_notification();
        assert!(!*runtime.tray_dirty, "no signal was announced");
        assert_eq!(runtime.tray_local_items, None);

        // Nothing local and nothing announced: nothing read.
        runtime.refresh_tray();
        assert_eq!(runtime.tray_local_items, None);

        // A list that moved is a read, with no signal involved at all.
        runtime.tray_local_items = Some(vec![":1.5".into()]);
        runtime.refresh_tray();
        assert_eq!(
            runtime.tray_local_items, None,
            "the read adopts what the watcher actually holds, which here is nothing"
        );
    }

    /// Signals keep the tray current; the slow read is what keeps it correct.
    #[test]
    fn the_tray_is_still_reconciled_for_applications_that_change_without_saying_so() {
        let mut runtime = runtime_with_notification();
        runtime.tray_reconcile_ticks = 0;

        // Twenty-nine sampler turns pass without reading anything back.
        for _ in 1..TRAY_RECONCILE_TICKS {
            runtime.reconcile_tray();
        }
        assert_eq!(runtime.tray_reconcile_ticks, TRAY_RECONCILE_TICKS - 1);

        // The thirtieth reads, and the count starts again.
        runtime.reconcile_tray();
        assert_eq!(runtime.tray_reconcile_ticks, 0);

        // A read driven by a signal counts as a reconciliation, so an active tray never pays for
        // both — the backstop is for silence, not for traffic.
        for _ in 0..5 {
            runtime.reconcile_tray();
        }
        *runtime.tray_dirty = true;
        runtime.refresh_tray();
        assert_eq!(runtime.tray_reconcile_ticks, 0);
    }

    /// A timer that draws a minute used to be able to end the whole session.
    #[test]
    fn a_failed_bar_timer_costs_its_cadence_precision_and_not_the_session() {
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        runtime.hypr_sockets = None;
        let now = runtime.now();

        // The descriptor goes bad. What used to happen here was `return Err`, out of the loop and
        // into `main`, which exits — the bar, the tray and every notification with it.
        let lost = runtime
            .clock
            .lose(now, "synthetic descriptor failure".into());
        runtime.note_timer("bar.clock", Some(lost));
        assert!(runtime.clock.fd().is_none());

        // The cadence is the loop's, not the descriptor's, so it survives losing one: the poll is
        // told to come back for the work, and for the attempt at another descriptor.
        let remaining = runtime
            .clock
            .remaining(now)
            .expect("a timerless cadence has to be honoured by the poll");
        assert!(remaining <= Duration::from_secs(60));
        let timeout = runtime.bounded_timeout(-1);
        assert!(
            timeout >= 0,
            "a loop with a cadence to keep must not sleep forever: got {timeout}"
        );

        // And the work still runs on the turn it comes due, with no descriptor to announce it.
        runtime.clock.arm(now, Duration::ZERO);
        assert!(runtime.clock.is_due(runtime.now()));
        runtime.advance_clock();

        // Which rearmed it, so it is not owed again immediately.
        assert!(!runtime.clock.is_due(runtime.now()));
    }

    /// A column allocates a screen-sized buffer for every card its output could hold, so one
    /// with nothing in it is a transparent rectangle costing megabytes per monitor.
    #[test]
    fn a_column_exists_only_while_it_has_something_to_present() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.synthetic_proxies = true;
        let output = std::ptr::NonNull::<wl_output>::dangling().as_ptr();
        runtime.display = std::ptr::NonNull::<wl_display>::dangling().as_ptr();
        runtime.compositor = std::ptr::NonNull::<wl_compositor>::dangling().as_ptr();
        runtime.compositor_version = 3;
        runtime.layer_shell = std::ptr::NonNull::<zwlr_layer_shell_v1>::dangling().as_ptr();
        runtime.register_output(TOAST_OUTPUT_GLOBAL, output);

        // Nothing has arrived, so nothing is allocated for it.
        runtime.resolve_toasts();
        assert!(
            runtime.toasts.toasts().is_empty(),
            "an idle column holds a screen-sized buffer for nothing"
        );

        let lifecycle = runtime
            .state
            .receive(arriving_request(), runtime.now(), TEST_WALL_CLOCK)
            .accepted
            .expect("the notification is admitted");
        runtime.resolve_toasts();
        assert!(
            runtime.toasts.has_output(TOAST_OUTPUT_GLOBAL),
            "a column comes back the same way a plugged-in output gets one"
        );

        // One turn of the loop with the card up, which is what puts it in the held content the
        // departure is later noticed against.
        runtime.settle_toast_departures();
        assert!(!runtime.departures.is_empty());

        // A close reduced from the mailbox lands after departures are settled and before the
        // presentation is resolved: gone from the state, not yet leaving. The column has to
        // survive that gap or the card vanishes instead of leaving.
        runtime
            .state
            .close(lifecycle, CloseReason::Dismissed, runtime.now());
        assert!(runtime.state.visible_toasts().is_empty());
        assert!(runtime.departures.leaving().is_empty());
        runtime.resolve_toasts();
        assert!(
            runtime.toasts.has_output(TOAST_OUTPUT_GLOBAL),
            "the column survives the turn between gone and leaving"
        );

        runtime.settle_toast_departures();
        assert!(runtime.state.visible_toasts().is_empty());
        assert!(
            !runtime.departures.leaving().is_empty(),
            "the card is leaving"
        );
        runtime.resolve_toasts();
        assert!(
            runtime.toasts.has_output(TOAST_OUTPUT_GLOBAL),
            "the column outlives the card that is still leaving it"
        );

        // Once the movement is over there is nothing left to present.
        runtime.departures.clear();
        runtime.resolve_toasts();
        assert!(runtime.toasts.toasts().is_empty());
        // And the capacity the state admits by is untouched by any of it: it is a property of
        // the screen, not of whether anything is currently on it.
        assert_eq!(runtime.state.visible_capacity(), runtime.toast_capacity());
    }

    /// Shaping five hundred bodies costs about seventeen milliseconds and a frame has under
    /// seventeen to spend, so the same string must never be shaped twice.
    #[test]
    fn measured_text_is_swept_against_everything_that_still_shows_it() {
        let mut runtime = runtime_with_notification();
        // A transient notification is presented and never retained, so its body is in the column
        // and never in history. That is the half a sweep run from the center alone would lose.
        let transient = NotificationRequest {
            body: "transient body".into(),
            transient: true,
            ..arriving_request()
        };
        runtime
            .state
            .receive(transient, runtime.now(), TEST_WALL_CLOCK);
        let bodies = card_bodies(&runtime.state);
        let toasts = toast_bodies(&runtime.state);
        assert!(bodies.contains(&"body"), "history holds the retained body");
        assert!(
            toasts.contains(&"transient body") && !bodies.contains(&"transient body"),
            "the transient body is presented without being retained"
        );

        runtime.measured.bodies.insert("body".into(), 2);
        runtime.measured.bodies.insert("transient body".into(), 3);
        runtime.measured.names.insert("test app".into(), 40.0);
        for index in 0..MEASURED_TEXT_CEILING + 1 {
            runtime
                .measured
                .bodies
                .insert(format!("evicted {index}"), 1);
            runtime
                .measured
                .names
                .insert(format!("departed {index}"), 1.0);
        }

        runtime.sweep_measurements();

        assert_eq!(
            runtime.measured.bodies.get("body").copied(),
            Some(2),
            "a body the center still lists keeps its shape"
        );
        assert_eq!(
            runtime.measured.bodies.get("transient body").copied(),
            Some(3),
            "so does one only the column is showing"
        );
        assert_eq!(runtime.measured.names.get("test app").copied(), Some(40.0));
        assert!(
            !runtime.measured.bodies.contains_key("evicted 0"),
            "text nothing shows any more is released"
        );
        assert!(!runtime.measured.names.contains_key("departed 0"));
    }

    /// The gate is what keeps the sweep off the frame path.
    #[test]
    fn an_ordinary_amount_of_measured_text_is_never_swept() {
        let mut runtime = runtime_with_notification();
        runtime
            .measured
            .bodies
            .insert("a body nothing shows".into(), 9);

        runtime.sweep_measurements();

        assert_eq!(
            runtime.measured.bodies.get("a body nothing shows").copied(),
            Some(9),
            "below the ceiling nothing is walked, stale entries included"
        );
    }

    /// Losing the exported object used to be permanent, alone among this loop's subsystems.
    #[test]
    fn a_lost_notification_service_is_rebuilt_rather_than_gone_for_the_session() {
        // Rebuilding runs the real export and opens the real store.
        if rerun_in_private_session(
            "runtime::resident::tests::a_lost_notification_service_is_rebuilt_rather_than_gone_for_the_session",
        ) {
            return;
        }
        let mut runtime = runtime_with_notification();
        assert!(runtime.dbus.is_some(), "the fixture exports a service");

        runtime.reduce_dbus_requests(vec![DbusRequest::FeatureLost]);
        assert!(runtime.dbus.is_none());

        // Held first: an export that just failed is not one to ask for again on the next turn.
        let armed = runtime
            .notification_service_retry
            .remaining(runtime.now())
            .expect("a lost service owes another attempt");
        assert!(armed > Duration::ZERO && armed <= Duration::from_secs(1));
        runtime.ensure_notification_service(runtime.now());
        assert!(runtime.dbus.is_none(), "the wait is real");

        runtime.ensure_notification_service(runtime.now() + Duration::from_secs(1));

        assert!(runtime.dbus.is_some(), "the service comes back on its own");
        // And with it everything it owns, through the same path startup uses.
        assert!(runtime.store_worker.is_some());

        // Repeating the attempt on a service that already exists must not build a second one.
        runtime.ensure_notification_service(runtime.now() + Duration::from_secs(600));
        assert!(runtime.dbus.is_some());
        assert_eq!(
            runtime.notification_service_retry.remaining(runtime.now()),
            None,
            "an existing service owes no attempt"
        );

        // The cycle repeats rather than being a single second chance, and this also hands the
        // store worker back before the fixture drops.
        runtime.reduce_dbus_requests(vec![DbusRequest::FeatureLost]);
        assert!(runtime.dbus.is_none());
        assert!(runtime.store_worker.is_none());
    }

    /// The same lesson the expiry timer taught, on the subsystem where it costs the most.
    #[test]
    fn rebuilding_the_service_does_not_by_itself_clear_the_accumulated_backoff() {
        // Rebuilding runs the real export and opens the real store.
        if rerun_in_private_session(
            "runtime::resident::tests::rebuilding_the_service_does_not_by_itself_clear_the_accumulated_backoff",
        ) {
            return;
        }
        let mut runtime = runtime_with_notification();

        runtime.reduce_dbus_requests(vec![DbusRequest::FeatureLost]);
        runtime.ensure_notification_service(runtime.now() + Duration::from_secs(1));
        assert!(runtime.dbus.is_some());

        // Constructing one says GLib took the request; the name is acquired later and
        // asynchronously, so nothing yet proves this export works. A second loss must therefore
        // wait longer than the first, not start over at one second.
        runtime.reduce_dbus_requests(vec![DbusRequest::FeatureLost]);

        let armed = runtime
            .notification_service_retry
            .remaining(runtime.now())
            .expect("a second loss owes another attempt");
        assert!(
            armed > Duration::from_secs(1) && armed <= Duration::from_secs(2),
            "a bus that keeps refusing must back off, not retry at a flat second: got {armed:?}"
        );
    }

    /// Which half of the recovery is allowed to call the descriptor healthy.
    ///
    /// Opening one says the kernel handed it out. Arming it is the only proof it works, and a
    /// timer that opens and will not arm would otherwise clear its own backoff on every attempt
    /// and retry at a flat second for as long as the session ran.
    #[test]
    fn only_an_armed_expiry_timer_clears_the_backoff_its_failures_accumulated() {
        let mut runtime = runtime_with_notification();
        runtime.timer = Some(TimerFd::new().expect("a timer descriptor"));
        runtime.expiry_timer_retry.failed(runtime.now());
        assert!(
            runtime
                .expiry_timer_retry
                .remaining(runtime.now())
                .is_some()
        );

        runtime.rearm_expiry();

        assert!(runtime.timer.is_some());
        assert_eq!(runtime.expiry_timer_retry.remaining(runtime.now()), None);
    }

    /// The reason losing the timer is survivable: the poll itself becomes the deadline.
    #[test]
    fn expiry_still_wakes_the_loop_while_the_timer_is_missing() {
        // The clock and the sampler are not what this measures.
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        // Neither of these is what this test is about, and both would bound the poll on their
        // own: a reconnection that is owed, and the countdown bar under a visible toast.
        runtime.hypr_sockets = None;
        runtime.state.open_center(runtime.now());
        assert!(runtime.state.visible_toasts().is_empty());
        assert!(runtime.state.next_deadline().is_some());

        // With the descriptor holding the deadline the loop has no reason of its own to return.
        runtime.timer = Some(TimerFd::new().expect("a timer descriptor"));
        assert!(only_the_compositor_look_is_owed(&runtime));

        // Without it, the poll has to be what brings the loop back when the record comes due.
        runtime.timer = None;
        let timeout = runtime.bounded_timeout(-1);
        assert!(
            timeout >= 0,
            "a record with a deadline must not be left to an unrelated wakeup: got {timeout}"
        );
    }

    /// What makes it safe to run expiry on every turn of a timerless loop.
    #[test]
    fn expiring_nothing_repaints_nothing() {
        let mut runtime = runtime_with_notification();
        runtime.toasts.toasts_mut()[0].surface.pacing.reset();
        let records = runtime.state.records().len();
        assert!(records > 0);

        // Nothing is due yet: this is the turn a timerless loop takes over and over.
        runtime.expire_due();

        assert_eq!(runtime.state.records().len(), records);
        assert!(
            !runtime.toasts.toasts()[0].surface.pacing.is_dirty(),
            "a turn that expired nothing must not cost the column a frame"
        );
    }

    /// Recovery belongs to a service that is still meant to be running.
    #[test]
    fn expiry_timer_recovery_stops_when_notifications_do() {
        let mut runtime = runtime_with_notification();
        runtime.timer = Some(TimerFd::new().expect("a timer descriptor"));
        runtime.lose_expiry_timer("synthetic descriptor failure");
        assert!(
            runtime
                .expiry_timer_retry
                .remaining(runtime.now())
                .is_some()
        );

        runtime.reduce_dbus_requests(vec![DbusRequest::FeatureLost]);

        assert!(runtime.dbus.is_none());
        assert!(runtime.timer.is_none());
        // Cleared with the feature it belonged to. Left armed it would keep shortening the poll
        // to wake this loop for an attempt whose own precondition now refuses it.
        assert_eq!(runtime.expiry_timer_retry.remaining(runtime.now()), None);
        assert_eq!(
            runtime.notification_ipc_retry.remaining(runtime.now()),
            None
        );

        // And the attempt itself refuses, however long the loop runs.
        runtime.ensure_expiry_timer(runtime.now() + Duration::from_secs(120));
        assert!(runtime.timer.is_none());
    }

    #[test]
    fn a_request_queued_before_feature_loss_is_rejected_without_state_admission() {
        let mut runtime = runtime_with_notification();
        runtime.state = NotificationState::default();
        let invocation = std::ptr::NonNull::<c_void>::dangling().as_ptr();
        let mut completed = Vec::new();

        runtime.reduce_dbus_requests_with(
            vec![
                DbusRequest::Notify {
                    invocation,
                    request: Box::new(arriving_request()),
                },
                DbusRequest::FeatureLost,
            ],
            |invocation| completed.push(invocation),
        );

        assert_eq!(completed, [invocation]);
        assert!(runtime.state.records().is_empty());
        assert!(runtime.dbus.is_none());
    }

    fn multiline_geometry() -> ConstrainedTextGeometry {
        use crate::shared::ui::{LineCursorStop, TextLineGeometry, VisibleTextSegment};

        ConstrainedTextGeometry::from_shaped(
            12,
            vec![
                TextLineGeometry {
                    top: 0.0,
                    bottom: 10.0,
                    baseline: 8.0,
                    stops: vec![
                        LineCursorStop { byte: 0, x: 0.0 },
                        LineCursorStop { byte: 5, x: 50.0 },
                    ],
                    segments: vec![VisibleTextSegment {
                        bytes: 0..5,
                        x: 0.0..50.0,
                    }],
                },
                TextLineGeometry {
                    top: 10.0,
                    bottom: 20.0,
                    baseline: 18.0,
                    stops: vec![
                        LineCursorStop { byte: 6, x: 0.0 },
                        LineCursorStop { byte: 12, x: 60.0 },
                    ],
                    segments: vec![VisibleTextSegment {
                        bytes: 6..12,
                        x: 0.0..60.0,
                    }],
                },
            ],
        )
    }

    #[test]
    fn body_activation_uses_both_axes_then_falls_through_to_default() {
        let geometry = multiline_geometry();
        let links = [BodyLink {
            range: 6..12,
            target: "https://example.com/second".into(),
        }];

        assert_eq!(
            resolved_body_activation(&links, &geometry, 25.0, 10.0, true),
            ResolvedBodyActivation::Link("https://example.com/second".into())
        );
        assert_eq!(
            resolved_body_activation(&links, &geometry, 25.0, 0.0, true),
            ResolvedBodyActivation::DefaultAction
        );
        assert_eq!(
            resolved_body_activation(&links, &geometry, 25.0, 0.0, false),
            ResolvedBodyActivation::Inert
        );
    }

    #[test]
    fn wrapped_underlines_share_body_clipping_and_add_center_viewport_clipping() {
        let geometry = multiline_geometry();
        let links = [BodyLink {
            range: 0..12,
            target: "https://example.com".into(),
        }];
        let body = Rect::new(10.0, 20.0, 100.0, 20.0);
        let colors = CardColors::resolve(&Theme::DEFAULT.palette);

        let toast = underlines(&geometry, &links, body, None, 1.0, colors);
        let center = underlines(
            &geometry,
            &links,
            body,
            Some(Rect::new(0.0, 25.0, 200.0, 10.0)),
            1.0,
            colors,
        );

        assert_eq!(toast.len(), 2);
        assert_eq!(toast[0].bounds.x, 10.0);
        assert_eq!(toast[1].bounds.x, 10.0);
        assert_eq!(toast[1].bounds.y - toast[0].bounds.y, 10.0);
        assert!(
            toast
                .iter()
                .all(|shape| { shape.clip.is_some_and(|clip| clip.bounds == body) })
        );
        assert!(center.iter().all(|shape| {
            shape
                .clip
                .is_some_and(|clip| clip.bounds == Rect::new(10.0, 25.0, 100.0, 10.0))
        }));
    }

    /// The rule and the words it sits under are one link, so they are one ink.
    ///
    /// This test did not exist while the rule was drawn in the body's muted tone and the words in
    /// the link's, and nothing else looked: the shell drew a blue link with a white line under it
    /// and every one of two thousand tests passed. The agreement is asserted against
    /// `card::body_tints`, which is what the run is actually given, rather than against a colour
    /// named again here — two constants restating each other would agree however wrong they were.
    #[test]
    fn a_link_and_the_rule_under_it_are_drawn_in_one_ink() {
        let geometry = multiline_geometry();
        let links = [BodyLink {
            range: 0..12,
            target: "https://example.com".into(),
        }];
        let body = Rect::new(10.0, 20.0, 100.0, 20.0);

        for theme in crate::theme::ThemeId::ALL {
            let palette = theme.palette();
            let colors = CardColors::resolve(&palette);
            let rules = underlines(&geometry, &links, body, None, 1.0, colors);
            let tints = crate::features::notifications::card::body_tints(&links, colors.link);

            assert!(!rules.is_empty(), "{}: a link is ruled", theme.label());
            assert_eq!(tints.len(), links.len());
            for rule in &rules {
                assert_eq!(
                    rule.fill,
                    tints[0].color,
                    "{}: the rule is not the ink of the words above it",
                    theme.label()
                );
                assert_ne!(
                    rule.fill,
                    colors.text_primary,
                    "{}: a link ruled in the body's own ink reads as an underlined sentence",
                    theme.label()
                );
            }
        }
    }

    #[test]
    fn toasts_are_addressed_by_the_output_they_belong_to() {
        let mut toasts = Toasts::default();
        toasts.push(Toast {
            output_global: 7,
            surface: LayerSurface::default(),
        });
        toasts.push(Toast {
            output_global: 9,
            surface: LayerSurface::default(),
        });

        assert!(toasts.has_output(7));
        assert!(!toasts.has_output(8));
        assert!(toasts.take_output(7).is_some());
        assert!(!toasts.has_output(7));
        // Removing one output leaves the other column untouched.
        assert!(toasts.has_output(9));
        assert_eq!(toasts.take_all().len(), 1);
        assert!(toasts.toasts().is_empty());
    }

    #[test]
    fn a_null_proxy_never_matches_a_toast() {
        let mut toasts = Toasts::default();
        toasts.push(Toast {
            output_global: 1,
            surface: LayerSurface::default(),
        });

        // Default surfaces hold null proxies, and a null must never be mistaken for a match.
        assert!(toasts.find_surface(std::ptr::null_mut()).is_none());
        assert!(toasts.find_layer(std::ptr::null_mut()).is_none());
        assert!(!toasts.retire_frame(std::ptr::null_mut()));
    }

    /// Puts the paced timers in the state a running loop keeps them in: a descriptor open and
    /// armed, so neither of them is what bounds the timeout an assertion is about.
    ///
    /// Without this they are exactly what a shell looks like before its first turn — owed
    /// immediately, and rightly asking the poll to come straight back.
    fn settle_paced_timers(runtime: &mut ResidentRuntime) {
        let now = runtime.now();
        runtime.clock.arm(now, Duration::from_secs(60));
        runtime.stats_timer.arm(now, Duration::from_secs(60));
        assert!(runtime.clock.ensure(now).is_none());
        assert!(runtime.stats_timer.ensure(now).is_none());
        assert_eq!(runtime.clock.remaining(now), None);
        assert_eq!(runtime.stats_timer.remaining(now), None);
        // The compositor retry as well. A runtime with no socket resolved is owed a look for
        // one, and that look bounds the poll like any other; a test measuring something else
        // pushes it out of the way, exactly as it does the clock and the sampler.
        runtime.hypr_retry_at = Instant::now() + Duration::from_secs(60);
    }

    /// Whether nothing of the runtime's own bounds the poll.
    ///
    /// What "nothing" means since a missing compositor socket became something to look for
    /// again: the only bound left is that look, which [`settle_paced_timers`] pushed a minute
    /// out. A runtime with a socket and a live stream would answer with no bound at all; this
    /// fixture has neither, so the minute is the floor an idle poll rests on.
    fn only_the_compositor_look_is_owed(runtime: &ResidentRuntime) -> bool {
        runtime.bounded_timeout(-1) >= 59_000
    }

    fn outputs() -> Vec<NamedOutput> {
        vec![
            NamedOutput {
                global: 1,
                proxy: ptr::null_mut(),
                name: "DP-1".into(),
                scale: 1,
                height: 1080,
            },
            NamedOutput {
                global: 2,
                proxy: ptr::null_mut(),
                name: "HDMI-A-1".into(),
                scale: 2,
                height: 2880,
            },
        ]
    }
    /// Exactly how Hyprland replies: pretty-printed, and with nested objects that carry their
    /// own `name` between the monitor's own fields.
    const PRETTY_MONITORS: &str = r#"[{
    "id": 1,
    "name": "HDMI-A-1",
    "activeWorkspace": {"id": 6, "name": "6"},
    "specialWorkspace": {"id": 0, "name": ""},
    "scale": 1.00,
    "focused": false
}, {
    "id": 0,
    "name": "DP-1",
    "activeWorkspace": {"id": 2, "name": "web"},
    "specialWorkspace": {"id": 0, "name": ""},
    "scale": 1.00,
    "focused": true
}]"#;

    #[test]
    fn the_focused_monitor_is_read_past_its_nested_objects() {
        // Read as flat text, `"focused":true` pairs with the empty name of a nested
        // specialWorkspace, so nothing resolved and every toast landed on a fixed screen.
        assert_eq!(
            resolve_target(&outputs(), Some(PRETTY_MONITORS), None),
            TargetResolution::Focused("DP-1".into())
        );
    }

    #[test]
    fn each_monitor_keeps_its_own_name_and_focus_despite_nested_prose() {
        let prose =
            PRETTY_MONITORS.replace("\"web\"", r#""dev{rust \"name\": \"not a connector\"""#);
        assert_eq!(focused_connector_name(&prose).as_deref(), Some("DP-1"));
        let first_only = PRETTY_MONITORS
            .replace("\"focused\": true", "\"focused\": false")
            .replacen("\"focused\": false", "\"focused\": true", 1);
        assert_eq!(
            focused_connector_name(&first_only).as_deref(),
            Some("HDMI-A-1")
        );
        assert!(focused_connector_name("").is_none());
        assert!(focused_connector_name("[]").is_none());
    }

    #[test]
    fn resolver_uses_one_focused_matching_connector() {
        assert_eq!(
            resolve_target(
                &outputs(),
                Some(r#"[{"name":"DP-1","focused":true}]"#),
                None
            ),
            TargetResolution::Focused("DP-1".into())
        );
    }
    #[test]
    fn resolver_falls_back_for_missing_or_multiple_focus() {
        assert_eq!(
            resolve_target(&outputs(), None, None),
            TargetResolution::Fallback("DP-1".into())
        );
        assert_eq!(
            resolve_target(
                &outputs(),
                Some(r#"[{"name":"DP-1","focused":true},{"name":"HDMI-A-1","focused":true}]"#),
                None
            ),
            TargetResolution::Fallback("DP-1".into())
        );
    }
    /// The panel belongs to the screen somebody pressed, not to the one a compositor calls
    /// focused — those are the same monitor only by coincidence.
    #[test]
    fn a_pressed_bar_decides_which_screen_the_center_opens_on() {
        // Hyprland says DP-1 is focused. The press came from the other monitor's bar.
        assert_eq!(
            resolve_target(
                &outputs(),
                Some(r#"[{"name":"DP-1","focused":true}]"#),
                Some(2)
            ),
            TargetResolution::Pressed("HDMI-A-1".into())
        );
        // And it still decides when nothing reports a focused monitor at all, which is every
        // compositor without Hyprland's IPC — where the fallback would otherwise pin the panel
        // to the same screen forever.
        assert_eq!(
            resolve_target(&outputs(), None, Some(2)),
            TargetResolution::Pressed("HDMI-A-1".into())
        );
    }

    /// An origin is a preference, not a promise: the bar that offered it can be gone by now.
    #[test]
    fn an_origin_naming_no_live_output_falls_through() {
        assert_eq!(
            resolve_target(
                &outputs(),
                Some(r#"[{"name":"DP-1","focused":true}]"#),
                Some(99)
            ),
            TargetResolution::Focused("DP-1".into())
        );
        assert_eq!(
            resolve_target(&outputs(), None, Some(99)),
            TargetResolution::Fallback("DP-1".into())
        );
    }

    #[test]
    fn resolver_is_unavailable_without_named_outputs() {
        assert_eq!(
            resolve_target(&[], Some("[]"), None),
            TargetResolution::Unavailable
        );
    }
    #[test]
    fn resolver_falls_back_for_malformed_or_unmatched_focus() {
        assert_eq!(
            resolve_target(
                &outputs(),
                Some(r#"[{"name":"not a connector","focused":true}]"#),
                None
            ),
            TargetResolution::Fallback("DP-1".into())
        );
        assert_eq!(
            resolve_target(
                &outputs(),
                Some(r#"[{"name":"eDP-2","focused":true}]"#),
                None
            ),
            TargetResolution::Fallback("DP-1".into())
        );
    }
    #[test]
    fn configure_gate_and_scale_are_explicit_state() {
        let mut pacing = RenderPacing::default();
        pacing.mark_dirty();
        assert!(!pacing.can_render(0, 0));
        assert_eq!(SurfaceScale::Integer(2).buffer_scale(), 2);
    }

    #[test]
    fn output_scale_callback_updates_existing_bar_once_across_output_churn() {
        let mut runtime = runtime_with_notification();
        let output = std::ptr::NonNull::<wl_output>::dangling().as_ptr();
        runtime.display = std::ptr::NonNull::<wl_display>::dangling().as_ptr();
        runtime.compositor = std::ptr::NonNull::<wl_compositor>::dangling().as_ptr();
        runtime.compositor_version = 3;
        runtime.layer_shell = std::ptr::NonNull::<zwlr_layer_shell_v1>::dangling().as_ptr();
        runtime.register_output(TOAST_OUTPUT_GLOBAL, output);
        let data = (&raw mut runtime).cast();
        // SAFETY: each listener receives this live runtime and its registered synthetic output.
        unsafe {
            output_name(data, output, c"DP-1".as_ptr());
            output_mode(data, output, WL_OUTPUT_MODE_CURRENT, 0, 1080, 0);
            output_done(data, output);
        }
        let old_surface = runtime.bars.bars()[0].surface.surface;

        // SAFETY: the callback receives this live test runtime and its matching synthetic output.
        unsafe { output_scale(data, output, 2) };
        assert_eq!(runtime.outputs[0].scale, 2);
        assert_eq!(
            runtime.bars.bars()[0].surface.scale,
            SurfaceScale::Integer(2)
        );
        assert_eq!(runtime.bar_buffer_scale_requests, vec![(old_surface, 2)]);

        // SAFETY: same callback data and output; this repeats an already-adopted state.
        unsafe { output_scale(data, output, 2) };
        assert_eq!(runtime.bar_buffer_scale_requests, vec![(old_surface, 2)]);

        // SAFETY: synthetic mode suppresses proxy FFI while preserving registry removal routing.
        unsafe { registry_remove(data, ptr::null_mut(), TOAST_OUTPUT_GLOBAL) };
        assert!(runtime.outputs.is_empty());
        assert!(runtime.bars.bars().is_empty());
        runtime.register_output(TOAST_OUTPUT_GLOBAL, output);
        // SAFETY: the re-added output follows the same listener sequence as its first admission.
        unsafe {
            output_name(data, output, c"DP-1".as_ptr());
            output_mode(data, output, WL_OUTPUT_MODE_CURRENT, 0, 1080, 0);
            output_done(data, output);
        }
        assert_eq!(
            runtime.bars.bars()[0].surface.scale,
            SurfaceScale::Integer(1)
        );
        let replacement_surface = runtime.bars.bars()[0].surface.surface;

        // SAFETY: the re-added output is again owned by this live test runtime.
        unsafe { output_scale(data, output, 2) };
        assert_eq!(
            runtime.bars.bars()[0].surface.scale,
            SurfaceScale::Integer(2)
        );
        assert_eq!(
            runtime.bar_buffer_scale_requests,
            vec![(old_surface, 2), (replacement_surface, 2)]
        );
    }

    #[test]
    fn the_column_is_as_long_as_the_shortest_screen_it_is_drawn_on() {
        let mut runtime = runtime_with_notification();
        runtime.outputs = outputs();

        // Both outputs report physical pixels: 1080 at scale 1, and 2880 at scale 2, which is
        // 1440 logical. Every column is the same column, so the smaller screen decides.
        assert_eq!(runtime.toast_capacity(), visible_cards(1080));
        assert!(visible_cards(1080) < visible_cards(1440));

        // With the short one gone, the tall one gets the length it has room for.
        runtime.outputs.retain(|output| output.name != "DP-1");
        assert_eq!(runtime.toast_capacity(), visible_cards(1440));
    }

    #[test]
    fn an_output_that_has_not_named_its_mode_yet_does_not_shorten_the_column() {
        let mut runtime = runtime_with_notification();
        runtime.outputs = outputs();
        runtime.outputs.push(NamedOutput {
            global: 3,
            proxy: ptr::null_mut(),
            name: "DP-2".into(),
            scale: 1,
            height: 0,
        });

        // Its height arrives moments later, and this runs again when it does. Counting the zero
        // would collapse the column to one card for that moment.
        assert_eq!(runtime.toast_capacity(), visible_cards(1080));
    }

    #[test]
    fn a_shell_that_has_seen_no_screen_yet_still_has_a_column() {
        let mut runtime = runtime_with_notification();
        runtime.outputs.clear();

        assert_eq!(runtime.toast_capacity(), DEFAULT_VISIBLE_CARDS);
    }

    #[test]
    fn target_output_removal_tears_down_only_toast_presentation() {
        let mut runtime = runtime_with_notification();
        runtime.outputs = outputs();
        runtime.target = Some("DP-1".into());

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime. All proxy
        // fields are null, so the lifecycle path performs no Wayland request or destruction.
        unsafe {
            registry_remove(
                (&mut runtime as *mut ResidentRuntime).cast(),
                ptr::null_mut(),
                1,
            );
        }

        assert_eq!(runtime.outputs.len(), 1);
        assert_eq!(runtime.outputs[0].name, "HDMI-A-1");
        assert!(runtime.target.is_none());
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn layer_closed_tears_down_only_that_toast_column() {
        let mut runtime = runtime_with_notification();
        let layer = runtime.toasts.toasts()[0].surface.layer;

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime with no
        // live Wayland proxies, exercising the terminal layer-surface transition only.
        unsafe {
            layer_closed((&mut runtime as *mut ResidentRuntime).cast(), layer);
        }

        // A recognized toast column's own layer closing is scoped to that column: it must not
        // read as "presentation is broken" the way an unrecognized layer does below.
        assert!(!runtime.presentation_disabled);
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn layer_closed_retires_only_its_wallpaper_and_recreates_unconfigured() {
        let mut runtime = runtime_with_notification();
        arm_center_surface(&mut runtime);
        let center_layer = runtime.center.layer;
        let mut proxies = [0_u8; 2];
        runtime.outputs = outputs();
        for (output, proxy) in runtime.outputs.iter_mut().zip(proxies.iter_mut()) {
            output.proxy = (proxy as *mut u8).cast();
        }
        runtime.display = std::ptr::NonNull::dangling().as_ptr();
        runtime.layer_shell = std::ptr::NonNull::dangling().as_ptr();
        runtime.resolve_wallpapers();
        let first = runtime.wallpapers.at_mut(0).expect("first wallpaper");
        first.surface.configured = true;
        let frame = std::ptr::NonNull::dangling().as_ptr();
        first.surface.frame = frame;
        let layer = first.surface.layer;
        let other_layer = runtime
            .wallpapers
            .at_mut(1)
            .expect("second wallpaper")
            .surface
            .layer;

        // SAFETY: this exclusively borrowed fixture uses only synthetic proxies.
        unsafe { layer_closed((&mut runtime as *mut ResidentRuntime).cast(), layer) };

        assert!(!runtime.presentation_disabled);
        assert!(!runtime.wallpapers.has_output(1));
        assert!(!runtime.wallpapers.retire_frame(frame));
        assert!(runtime.wallpapers.find_layer_ref(other_layer));
        assert_eq!(runtime.center.layer, center_layer);
        assert!(runtime.center.configured);
        assert_toast_presentation_intact(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);

        // The existing resolver may create a replacement, but never reuse configured/frame state.
        runtime.resolve_wallpapers();
        assert_eq!(runtime.wallpapers.len(), 2);
        let replacement = runtime
            .wallpapers
            .find_layer(layer)
            .expect("replacement wallpaper");
        assert!(!replacement.surface.configured);
        assert!(replacement.surface.frame.is_null());
        assert!(replacement.surface.renderer.is_none());
        runtime.outputs.retain(|output| output.global != 1);
        runtime.resolve_wallpapers();
        assert!(!runtime.wallpapers.has_output(1));
        assert!(runtime.wallpapers.find_layer_ref(other_layer));
        runtime.display = ptr::null_mut();
    }

    #[test]
    fn layer_closed_for_an_unrecognized_layer_disables_presentation_without_touching_the_toast() {
        let mut runtime = runtime_with_notification();

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime with no
        // live Wayland proxies, exercising the terminal layer-surface transition only.
        unsafe {
            layer_closed(
                (&mut runtime as *mut ResidentRuntime).cast(),
                ptr::null_mut(),
            );
        }

        assert!(runtime.presentation_disabled);
        assert_toast_presentation_intact(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn presentation_unavailable_does_not_stop_notification_service() {
        let mut runtime = runtime_with_notification();
        runtime.target = Some("DP-1".into());
        runtime.layer_shell_global = Some(8);

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime with no
        // live Wayland proxies, exercising layer-shell global removal only.
        unsafe {
            registry_remove(
                (&mut runtime as *mut ResidentRuntime).cast(),
                ptr::null_mut(),
                8,
            );
        }

        assert!(runtime.presentation_disabled);
        assert!(runtime.layer_shell.is_null());
        assert!(runtime.target.is_none());
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    /// A render failure on one toast column removes only that column — mirroring `render_bar`'s
    /// own failure handling — rather than the old single-toast behavior of disabling every
    /// notification surface for the rest of the session. `destroy_toast` is exactly what
    /// `render_toast`'s failure branch calls, so exercising it directly here stands in for a
    /// real EGL failure without needing a live renderer to actually fail.
    #[test]
    fn a_toast_columns_render_failure_keeps_the_notification_service_alive() {
        let mut runtime = runtime_with_notification();

        runtime.destroy_toast(TOAST_OUTPUT_GLOBAL);

        assert!(!runtime.presentation_disabled);
        assert_presentation_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    fn receive(runtime: &mut ResidentRuntime, summary: &str) -> LifecycleToken {
        runtime
            .state
            .receive(
                NotificationRequest {
                    image: None,
                    replaces_id: None,
                    app_name: "test app".into(),
                    app_icon: "example".into(),
                    desktop_entry: "org.example.App".into(),
                    summary: summary.into(),
                    body: "body".into(),
                    actions: Vec::new(),
                    urgency: Urgency::Normal,
                    timeout: Timeout::SenderDefault,
                    body_links: Vec::new(),
                    resident: false,
                    transient: false,
                    file: None,
                },
                Duration::ZERO,
                TEST_WALL_CLOCK,
            )
            .accepted
            .expect("notification should be accepted")
    }

    #[test]
    fn pressing_the_switch_toggles_do_not_disturb_and_redraws_both_surfaces() {
        let mut runtime = runtime_with_notification();
        let toggle = CenterLayout::new().dnd_bounds();

        runtime.press_center(toggle.x + 1.0, toggle.y + 1.0);
        assert!(runtime.state.dnd_enabled());

        runtime.press_center(toggle.x + 1.0, toggle.y + 1.0);
        assert!(!runtime.state.dnd_enabled());
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn pressing_clear_empties_history_without_closing_active_records() {
        let mut runtime = runtime_with_notification();
        receive(&mut runtime, "second");
        let clear = CenterLayout::new().clear_bounds();
        runtime.center_scroll_offset = 123.0;
        let focused = runtime.state.history()[0].id;
        runtime.center_focus = Some(focused);
        runtime.expanded.insert(focused);

        runtime.press_center(clear.x + 1.0, clear.y + 1.0);

        assert!(runtime.state.history().is_empty());
        assert_eq!(runtime.state.records().len(), 2);
        assert_eq!(runtime.center_scroll_offset, 0.0);
        assert!(runtime.center_focus.is_none());
        assert!(runtime.expanded.is_empty());
    }

    #[test]
    fn dismissing_a_center_card_deletes_the_record_and_ends_its_presentation() {
        let mut runtime = runtime_with_notification();
        receive(&mut runtime, "second");
        let layout = CenterLayout::new();
        let ages = card_ages(&runtime.state, wall_clock_seconds());
        let records = card_records(
            &runtime.state,
            Measured {
                ages: &ages,
                ..Measured::default()
            },
            &runtime.expanded,
            runtime.center_focus,
        );
        let rows = layout.rows(&records, 0.0);
        let (dismissed, kept) = (rows[0].id, rows[1].id);
        let dismiss = rows[0].card.dismiss;

        runtime.press_center(dismiss.x + 1.0, dismiss.y + 1.0);

        // Gone from history, and gone from the screen: a deleted record cannot keep toasting.
        assert_eq!(
            runtime
                .state
                .history()
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            vec![kept]
        );
        assert!(
            !runtime
                .state
                .records()
                .iter()
                .any(|record| record.lifecycle.id == dismissed)
        );
        assert!(
            !runtime
                .state
                .visible_toasts()
                .iter()
                .any(|token| token.id == dismissed)
        );
        // The untouched notification keeps both its record and its card.
        assert_eq!(runtime.state.records().len(), 1);
        assert_eq!(runtime.state.history().len(), 1);
        assert_eq!(runtime.state.history()[0].id, kept);
    }

    #[test]
    fn an_attached_picture_is_drawn_instead_of_the_applications_icon() {
        // A message from one contact and a message from another used to look the same, because
        // both drew the sending application's icon. The picture is why they no longer do.
        let avatar = IconPixels {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3, 4],
        };
        let record = CardRecord {
            allows_expansion: true,
            image: Some(&avatar),
            ..sample_card_record()
        };
        let slots = [(Rect::new(0.0, 0.0, 24.0, 24.0), record)];
        let key = IconBitmapKey {
            desktop_entry: "org.example.App".into(),
            icon_name: "example".into(),
            theme_dir: String::new(),
            width: 24,
            height: 24,
        };

        let keys = [Some(key)];
        let cache = IconCache::new();
        let icons = render_icons(
            &slots,
            &keys,
            &cache,
            1.0,
            CardColors::resolve(&Theme::DEFAULT.palette),
        );

        assert_eq!(icons.len(), 1);
        assert_eq!(
            icons[0].pixels.map(|pixels| pixels.pixels.as_slice()),
            Some(&[1u8, 2, 3, 4][..])
        );
        // And no bitmap is requested for it: the picture arrived decoded, so asking the cache
        // for an icon nobody is going to draw would be a decode for nothing.
        assert!(icons[0].bitmap.is_none());
    }

    #[test]
    fn a_notification_with_no_picture_still_draws_its_applications_icon() {
        let slots = [(Rect::new(0.0, 0.0, 24.0, 24.0), sample_card_record())];
        let key = IconBitmapKey {
            desktop_entry: "org.example.App".into(),
            icon_name: "example".into(),
            theme_dir: String::new(),
            width: 24,
            height: 24,
        };

        let keys = [Some(key.clone())];
        let cache = IconCache::new();
        let icons = render_icons(
            &slots,
            &keys,
            &cache,
            1.0,
            CardColors::resolve(&Theme::DEFAULT.palette),
        );

        assert_eq!(icons[0].bitmap, Some(&key));
    }

    /// A record with nothing attached, for the two tests above.
    fn sample_card_record() -> CardRecord<'static> {
        CardRecord {
            deletes: false,
            focused: false,
            allows_expansion: true,
            expiry_fraction: None,
            id: NotificationId::new(1).expect("nonzero identifier"),
            app_name: "Example App",
            age: "2m",
            app_name_width: 64.0,
            icon_name: "example",
            image: None,
            desktop_entry: "org.example.App",
            summary: "summary",
            body: "body",
            actions: &[],
            action_widths: &[],
            links: &[],
            urgency: Urgency::Normal,
            actionable: true,
            body_lines: 1,
            expanded: false,
            arrival: 1.0,
            departure: 0.0,
            opening: 1.0,
        }
    }

    /// Presses one key as the compositor would deliver it.
    fn press_key(runtime: &mut ResidentRuntime, action: KeyAction) {
        match action {
            KeyAction::Dismiss => runtime.close_center_presentation(),
            KeyAction::Up => runtime.move_center_focus(-1),
            KeyAction::Down | KeyAction::Tab => runtime.move_center_focus(1),
            KeyAction::Home { .. } => runtime.focus_center_edge(true),
            KeyAction::End { .. } => runtime.focus_center_edge(false),
            KeyAction::Activate => runtime.activate_center_focus(),
            KeyAction::Delete { .. } | KeyAction::Backspace { .. } => {
                runtime.dismiss_center_focus()
            }
            _ => {}
        }
    }

    #[test]
    fn one_notch_of_the_wheel_moves_a_level_by_one_step() {
        assert_eq!(bar::stepped_volume(40, 1), 40 + bar::VOLUME_STEP as u8);
        assert_eq!(bar::stepped_volume(40, -1), 40 - bar::VOLUME_STEP as u8);
        assert_eq!(bar::stepped_volume(40, 0), 40);
    }

    #[test]
    fn a_level_saturates_rather_than_wrapping() {
        // A wheel at zero jumping to full is the one mistake in a volume control that is heard
        // rather than seen.
        assert_eq!(bar::stepped_volume(0, -1), 0);
        assert_eq!(bar::stepped_volume(0, -3), 0);
        assert_eq!(bar::stepped_volume(100, 1), 100);
        assert_eq!(bar::stepped_volume(100, 3), 100);
    }

    #[test]
    fn a_gesture_large_enough_to_overflow_still_lands_on_a_level() {
        // The axis value is the compositor's, and nothing here should be able to panic on one.
        assert_eq!(bar::stepped_volume(50, i32::MAX), 100);
        assert_eq!(bar::stepped_volume(50, i32::MIN), 0);
    }

    #[test]
    fn scrolling_up_raises_and_scrolling_down_lowers() {
        // The wheel reports downward motion as positive, which is the opposite of what a level
        // does — so the sign is flipped exactly once, on the way in.
        let notches = |value: i32| {
            let mut axis = AxisStepAccumulator::default();
            axis.accumulate(value);
            -axis.frame(Duration::ZERO)
        };

        assert!(notches(-15 * 256) > 0, "a push away from the user raises");
        assert!(notches(15 * 256) < 0, "a pull toward the user lowers");
    }

    #[test]
    fn coupled_discrete_and_continuous_axis_events_reach_the_center_once() {
        let mut runtime = runtime_with_notifications(20);
        runtime.pointer_focus = PointerFocus::Center;
        let data = (&mut runtime as *mut ResidentRuntime).cast();

        // SAFETY: every callback receives the live test runtime and null, unused proxy values.
        unsafe {
            // The axis is given as the number that comes down the wire rather than as the
            // constant naming it, so this checks the constant too: passing the symbol to the
            // handler that compares against the same symbol agrees with itself whatever the
            // value is.
            const VERTICAL_SCROLL: u32 = 0;
            pointer_axis_discrete(data, ptr::null_mut(), VERTICAL_SCROLL, 3);
            pointer_axis(data, ptr::null_mut(), 0, VERTICAL_SCROLL, 15 * 256);
            pointer_frame(data, ptr::null_mut());
        }

        assert_eq!(
            runtime.center_scroll_offset,
            3.0 * crate::features::notifications::center::SCROLL_STEP
        );
    }

    #[test]
    fn the_keyboard_walks_the_list_and_stops_at_both_ends() {
        // Wrapping would take a user holding Down from the oldest card back to the newest, which
        // reads as the list having no end rather than as having reached it.
        let mut runtime = runtime_with_notifications(3);
        let ids = runtime.center_ids();

        press_key(&mut runtime, KeyAction::Down);
        assert_eq!(runtime.center_focus, Some(ids[0]));

        press_key(&mut runtime, KeyAction::Down);
        press_key(&mut runtime, KeyAction::Down);
        press_key(&mut runtime, KeyAction::Down);
        assert_eq!(runtime.center_focus, Some(ids[2]));

        for _ in 0..5 {
            press_key(&mut runtime, KeyAction::Up);
        }
        assert_eq!(runtime.center_focus, Some(ids[0]));
    }

    #[test]
    fn keyboard_focus_starts_on_the_first_visible_card_and_reveals_it_minimally() {
        let mut runtime = runtime_with_notifications(20);
        runtime.scroll_center(5);
        let before = runtime.center_scroll_offset;
        let records = center_records(&runtime);
        let layout = CenterLayout::new();
        let first = layout
            .rows(&records, before)
            .first()
            .expect("scrolled history has a visible card")
            .index;
        let expected = layout.reveal(before, first, &records);
        let id = records[first].id;
        drop(records);

        press_key(&mut runtime, KeyAction::Down);

        assert_eq!(runtime.center_focus, Some(id));
        assert_eq!(runtime.center_scroll_offset, expected);
    }

    #[test]
    fn the_ends_are_reachable_in_one_press() {
        let mut runtime = runtime_with_notifications(3);
        let ids = runtime.center_ids();

        press_key(&mut runtime, KeyAction::End { extend: false });
        assert_eq!(runtime.center_focus, Some(ids[2]));

        press_key(&mut runtime, KeyAction::Home { extend: false });
        assert_eq!(runtime.center_focus, Some(ids[0]));
    }

    #[test]
    fn home_and_end_leave_the_focused_card_fully_visible() {
        let mut runtime = runtime_with_notifications(20);
        let ids = runtime.center_ids();
        let layout = CenterLayout::new();

        press_key(&mut runtime, KeyAction::End { extend: false });
        let records = center_records(&runtime);
        let rows = layout.rows(&records, runtime.center_scroll_offset);
        assert_eq!(rows.last().map(|row| row.id), ids.last().copied());
        assert_eq!(
            runtime.center_scroll_offset,
            layout.max_scroll_offset(&records)
        );
        drop(records);

        press_key(&mut runtime, KeyAction::Home { extend: false });
        let records = center_records(&runtime);
        let rows = layout.rows(&records, runtime.center_scroll_offset);
        assert_eq!(rows.first().map(|row| row.id), ids.first().copied());
        assert_eq!(runtime.center_scroll_offset, 0.0);
    }

    #[test]
    fn deleting_the_focused_card_moves_the_keyboard_to_what_takes_its_place() {
        // The user is looking at a spot on screen. Skipping to the card after the one that slid
        // up would clear every second entry while they held the key.
        let mut runtime = runtime_with_notifications(3);
        let ids = runtime.center_ids();
        press_key(&mut runtime, KeyAction::Down);

        press_key(&mut runtime, KeyAction::Delete { by_word: false });

        assert_eq!(runtime.center_focus, Some(ids[1]));
        assert_eq!(runtime.state.history().len(), 2);
        let records = center_records(&runtime);
        assert!(runtime.center_scroll_offset <= CenterLayout::new().max_scroll_offset(&records));
        assert!(
            CenterLayout::new()
                .rows(&records, runtime.center_scroll_offset)
                .iter()
                .any(|row| row.id == ids[1])
        );
    }

    #[test]
    fn deleting_the_last_card_leaves_the_keyboard_on_the_one_before_it() {
        let mut runtime = runtime_with_notifications(2);
        let ids = runtime.center_ids();
        press_key(&mut runtime, KeyAction::End { extend: false });

        press_key(&mut runtime, KeyAction::Delete { by_word: false });

        assert_eq!(runtime.center_focus, Some(ids[0]));
    }

    #[test]
    fn emptying_the_list_leaves_the_keyboard_on_nothing() {
        // Left pointing at a deleted record, the next Enter would invoke an action on a
        // notification the user threw away.
        let mut runtime = runtime_with_notification();
        press_key(&mut runtime, KeyAction::Down);

        press_key(&mut runtime, KeyAction::Delete { by_word: false });

        assert!(runtime.center_focus.is_none());
        assert!(runtime.state.history().is_empty());
    }

    #[test]
    fn clearing_the_history_takes_the_keyboard_with_it() {
        let mut runtime = runtime_with_notifications(2);
        press_key(&mut runtime, KeyAction::Down);

        runtime.apply_center_intent(CenterIntent::ClearHistory);

        assert!(runtime.center_focus.is_none());
    }

    #[test]
    fn pressing_a_key_with_an_empty_list_does_nothing() {
        let mut runtime = runtime_with_notification();
        runtime.state.clear_history();

        for action in [
            KeyAction::Down,
            KeyAction::Up,
            KeyAction::Home { extend: false },
            KeyAction::End { extend: false },
            KeyAction::Activate,
            KeyAction::Delete { by_word: false },
        ] {
            press_key(&mut runtime, action);
        }

        assert!(runtime.center_focus.is_none());
    }

    #[test]
    fn the_focused_card_is_the_only_one_marked() {
        // The ring is what tells the user where Enter will land.
        let mut runtime = runtime_with_notifications(2);
        press_key(&mut runtime, KeyAction::Down);

        let records = center_records(&runtime);

        assert_eq!(records.iter().filter(|record| record.focused).count(), 1);
        assert!(records[0].focused);
    }

    #[test]
    fn a_toast_is_never_focused() {
        // It is not a list, and nothing can be aimed at it.
        let mut runtime = runtime_with_notification();
        press_key(&mut runtime, KeyAction::Down);
        let ages = toast_ages(&runtime.state, 0);

        let toasts = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                ages: &ages,
                ..Measured::default()
            },
        );

        assert!(toasts.iter().all(|record| !record.focused));
    }

    #[test]
    fn opening_a_card_and_closing_it_again_leaves_nothing_behind() {
        let mut runtime = runtime_with_notification();
        let id = runtime.state.history()[0].id;

        runtime.apply_center_intent(CenterIntent::ToggleExpanded(id));
        assert!(runtime.expanded.contains(&id));

        runtime.apply_center_intent(CenterIntent::ToggleExpanded(id));
        assert!(runtime.expanded.is_empty());
    }

    #[test]
    fn every_expansion_frame_keeps_the_focused_terminal_card_visible() {
        let layout = CenterLayout::new();
        let mut records: Vec<_> = (1..=20)
            .map(|id| CardRecord {
                allows_expansion: true,
                id: NotificationId::new(id).expect("nonzero identifier"),
                ..sample_card_record()
            })
            .collect();
        let target = records.len() - 1;
        let focus = Some(records[target].id);
        let mut scroll = layout.reveal(0.0, target, &records);
        let collapsed_scroll = scroll;
        records[target].body_lines = 12;
        records[target].expanded = true;

        for opening in [0.0, 0.25, 0.5, 0.75, 1.0] {
            records[target].opening = opening;
            scroll = center_offset_for_focus(layout, scroll, &records, focus);
            let row = layout
                .rows(&records, scroll)
                .into_iter()
                .find(|row| row.index == target)
                .expect("focused card stays in the rendered window");
            let viewport = layout.viewport();
            assert!(row.card.layout.bounds.y >= viewport.y);
            assert!(
                row.card.layout.bounds.y + row.card.layout.bounds.height
                    <= viewport.y + viewport.height
            );
            assert!(scroll <= layout.max_scroll_offset(&records));
        }

        assert!(scroll > collapsed_scroll);
    }

    #[test]
    fn a_notification_that_is_gone_cannot_still_be_open() {
        // Otherwise the set keeps one entry per card ever expanded, for as long as the shell runs.
        let mut runtime = runtime_with_notification();
        let id = runtime.state.history()[0].id;
        runtime.apply_center_intent(CenterIntent::ToggleExpanded(id));

        runtime.apply_center_intent(CenterIntent::Dismiss(id));

        assert!(runtime.expanded.is_empty());
    }

    #[test]
    fn clearing_the_history_closes_everything_with_it() {
        let mut runtime = runtime_with_notification();
        let id = runtime.state.history()[0].id;
        runtime.apply_center_intent(CenterIntent::ToggleExpanded(id));

        runtime.apply_center_intent(CenterIntent::ClearHistory);

        assert!(runtime.expanded.is_empty());
    }

    #[test]
    fn a_long_toast_offers_to_be_opened_and_starts_closed() {
        // The control is offered by overflow alone. Nothing is open until somebody presses it,
        // and the column names the open card rather than the record doing so for itself.
        let runtime = runtime_with_notification();
        let ages = toast_ages(&runtime.state, 0);

        let records = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                ages: &ages,
                lines: &[u16::MAX],
                ..Measured::default()
            },
        );

        assert!(!records.is_empty());
        assert_eq!(records[0].body_lines, u16::MAX);
        assert!(records.iter().all(|record| record.allows_expansion));
        assert!(records.iter().all(|record| record.can_expand()));
        assert!(records.iter().all(|record| !record.expanded));
    }

    #[test]
    fn a_short_toast_offers_no_control_to_open() {
        // Two lines is the whole message, so there is nothing behind the control to show.
        let runtime = runtime_with_notification();
        let ages = toast_ages(&runtime.state, 0);

        let records = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                ages: &ages,
                lines: &[BODY_LINES],
                ..Measured::default()
            },
        );

        assert!(records.iter().all(|record| !record.can_expand()));
    }

    /// The live record behind a lifecycle, for the tests that assert on its countdown.
    fn live_record(runtime: &ResidentRuntime, lifecycle: LifecycleToken) -> &NotificationRecord {
        runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record is still live")
    }

    #[test]
    fn an_open_and_close_cycle_never_moves_the_toast_surface() {
        // The regression this guards: a resize is a movement the compositor animates itself, and
        // a shrink landing after the card had already finished closing was drawn on top of the
        // card's own contraction as a second one — the bounce the column showed on collapse. The
        // surface carries the opened card's room from the start, so opening and closing move only
        // the card.
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.visible_toasts()[0];
        let allocated = runtime.toast_surface;
        assert_eq!(
            allocated,
            expanded_surface_height(runtime.state.visible_capacity(), EXPANDED_BODY_LINES),
            "the column is allocated for the one card it may open"
        );

        runtime.toggle_toast_expansion(lifecycle);

        assert_eq!(runtime.toast_expanded, Some(lifecycle));
        assert_eq!(runtime.toast_surface, allocated, "opening asks for no room");

        runtime.toggle_toast_expansion(lifecycle);

        assert!(runtime.toast_expanded.is_none());
        assert_eq!(runtime.toast_surface, allocated);

        // And nothing gives room back once the movement is over, because none was ever taken.
        runtime.toast_openings.clear();
        runtime.resolve_toast_surface();
        assert_eq!(runtime.toast_surface, allocated);
    }

    #[test]
    fn the_toast_surface_still_follows_a_capacity_change() {
        // The one thing that genuinely resizes the column: the screens it is drawn on. A taller
        // output holds more cards, and the surface has to be able to draw the last of them.
        let mut runtime = runtime_with_notification();
        runtime.outputs = outputs();
        runtime.resolve_toast_capacity();

        let shorter = runtime.toast_surface;
        assert_eq!(
            shorter,
            expanded_surface_height(visible_cards(1080), expanded_body_budget(1080))
        );

        runtime.outputs.retain(|output| output.height > 1080);
        runtime.resolve_toast_capacity();

        assert!(runtime.state.visible_capacity() > visible_cards(1080));
        assert!(
            runtime.toast_surface > shorter,
            "a column of {} cards is {} tall",
            runtime.state.visible_capacity(),
            runtime.toast_surface
        );
        assert_eq!(
            runtime.toast_surface,
            expanded_surface_height(
                runtime.state.visible_capacity(),
                runtime.toast_expanded_budget()
            )
        );
    }

    #[test]
    fn opening_a_second_toast_closes_the_first() {
        let mut runtime = runtime_with_notifications(2);
        let visible = runtime.state.visible_toasts().to_vec();
        runtime.toggle_toast_expansion(visible[0]);

        runtime.toggle_toast_expansion(visible[1]);

        // At most one open at a time, which is the whole reason one card's worth of room is
        // enough for the column to reserve.
        assert_eq!(runtime.toast_expanded, Some(visible[1]));
        // Both ends of the swap move, so the first is drawn closing rather than snapping shut.
        assert!(runtime.toast_openings.holds(&visible[0]));
        assert!(runtime.toast_openings.holds(&visible[1]));
    }

    #[test]
    fn pressing_a_toast_open_leaves_its_surface_the_size_it_was() {
        // The movement the permanent allocation exists to avoid: a surface resized on the press is
        // a compositor-driven animation of its own, drawn over the card's, and one landing a frame
        // after a close reads as a bounce. Every press below has to leave the height alone.
        let mut runtime = runtime_with_notifications(2);
        let visible = runtime.state.visible_toasts().to_vec();
        let allocated = runtime.toast_surface;

        runtime.toggle_toast_expansion(visible[0]);
        assert_eq!(runtime.toast_surface, allocated);

        runtime.toggle_toast_expansion(visible[1]);
        assert_eq!(runtime.toast_surface, allocated);

        runtime.toggle_toast_expansion(visible[1]);
        assert_eq!(runtime.toast_expanded, None);
        assert_eq!(runtime.toast_surface, allocated);
    }

    #[test]
    fn only_the_opened_toast_is_drawn_open() {
        let mut runtime = runtime_with_notifications(3);
        let visible = runtime.state.visible_toasts().to_vec();
        runtime.toggle_toast_expansion(visible[1]);
        let ages = toast_ages(&runtime.state, 0);

        let records = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                ages: &ages,
                lines: &[
                    EXPANDED_BODY_LINES,
                    EXPANDED_BODY_LINES,
                    EXPANDED_BODY_LINES,
                ],
                openings: &[1.0, 1.0, 1.0],
                expanded: runtime.toast_expanded,
                ..Measured::default()
            },
        );

        assert_eq!(records.iter().filter(|record| record.expanded).count(), 1);
        assert!(records[1].expanded);
        assert!(records[1].height() > records[0].height());
        assert_eq!(records[0].height(), records[2].height());
    }

    #[test]
    fn an_opened_toast_never_pushes_the_column_past_the_shortest_screen() {
        let mut runtime = runtime_with_notification();
        runtime.outputs = outputs();
        runtime.resolve_toast_capacity();
        let lifecycle = runtime.state.visible_toasts()[0];

        runtime.toggle_toast_expansion(lifecycle);

        assert_eq!(runtime.toast_expanded, Some(lifecycle));
        // Both outputs report physical pixels: 1080 at scale 1, and 2880 at scale 2, so the
        // shorter one decides what a card may open into just as it decides the count. The count
        // kept the room back, so what it decides is the whole budget rather than a remainder.
        assert_eq!(runtime.toast_expanded_budget(), expanded_body_budget(1080));
        assert_eq!(runtime.toast_expanded_budget(), EXPANDED_BODY_LINES);
        // The column that card opened inside still fits the screen that decided the budget.
        assert!(
            runtime.toast_surface <= 1080,
            "the surface is {} on a screen of 1080",
            runtime.toast_surface
        );
    }

    #[test]
    fn a_screen_with_nothing_to_spare_offers_no_toast_expansion() {
        let mut runtime = runtime_with_notification();
        runtime.outputs = outputs();
        runtime.outputs.push(NamedOutput {
            global: 3,
            proxy: ptr::null_mut(),
            name: "DP-2".into(),
            scale: 1,
            height: surface_height(1) as i32,
        });

        // A screen that cannot hold one more line clamps the budget back to the collapsed one,
        // which is a column with no expand control rather than one that draws past the edge.
        assert_eq!(runtime.toast_expanded_budget(), BODY_LINES);
    }

    #[test]
    fn an_opened_toast_holds_its_countdown() {
        // A countdown that ran out while somebody was reading would delete the message being read.
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.visible_toasts()[0];
        assert!(live_record(&runtime, lifecycle).deadline.is_some());

        runtime.toggle_toast_expansion(lifecycle);

        assert_eq!(runtime.toast_expiry_pause, Some(lifecycle));
        let record = live_record(&runtime, lifecycle);
        assert!(record.deadline.is_none());
        assert!(record.paused_remaining.is_some());
    }

    #[test]
    fn the_pointer_leaving_an_opened_toast_leaves_its_countdown_held() {
        // Two reasons hold one countdown, and the pointer leaving answers only its own.
        let mut runtime = runtime_with_notification();
        let surface = runtime.toasts.toasts()[0].surface.surface;
        let lifecycle = runtime.state.visible_toasts()[0];
        runtime.toggle_toast_expansion(lifecycle);
        runtime.update_toast_hover(
            surface,
            20.0,
            20.0,
            Measured {
                arrivals: &[1.0],
                expanded: runtime.toast_expanded,
                now: Duration::from_millis(100),
                ..Measured::default()
            },
        );
        assert_eq!(runtime.toast_hovered, Some(lifecycle));

        runtime.abandon_toast_hover();

        assert_eq!(runtime.toast_expiry_pause, Some(lifecycle));
        let record = live_record(&runtime, lifecycle);
        assert!(record.deadline.is_none());
        assert!(record.paused_remaining.is_some());
    }

    #[test]
    fn closing_a_toast_the_pointer_is_still_on_leaves_its_countdown_held() {
        let mut runtime = runtime_with_notification();
        let surface = runtime.toasts.toasts()[0].surface.surface;
        let lifecycle = runtime.state.visible_toasts()[0];
        runtime.toggle_toast_expansion(lifecycle);
        runtime.update_toast_hover(
            surface,
            20.0,
            20.0,
            Measured {
                arrivals: &[1.0],
                expanded: runtime.toast_expanded,
                now: Duration::from_millis(100),
                ..Measured::default()
            },
        );
        let held = live_record(&runtime, lifecycle).paused_remaining;

        runtime.toggle_toast_expansion(lifecycle);

        // Hover still holds it, and the hand-over resumes nothing: the remainder it was paused
        // with is the remainder it still has.
        assert!(runtime.toast_expanded.is_none());
        assert_eq!(runtime.toast_expiry_pause, Some(lifecycle));
        let record = live_record(&runtime, lifecycle);
        assert!(record.deadline.is_none());
        assert_eq!(record.paused_remaining, held);
    }

    #[test]
    fn a_closed_and_un_hovered_toast_runs_again_from_what_was_left() {
        let mut runtime = runtime_with_notification();
        let surface = runtime.toasts.toasts()[0].surface.surface;
        let lifecycle = runtime.state.visible_toasts()[0];
        runtime.toggle_toast_expansion(lifecycle);
        runtime.update_toast_hover(
            surface,
            20.0,
            20.0,
            Measured {
                arrivals: &[1.0],
                expanded: runtime.toast_expanded,
                now: Duration::from_millis(100),
                ..Measured::default()
            },
        );
        runtime.toggle_toast_expansion(lifecycle);
        let remaining = live_record(&runtime, lifecycle)
            .paused_remaining
            .expect("held while it was open");

        let before = runtime.now();
        runtime.abandon_toast_hover();
        let after = runtime.now();

        assert!(runtime.toast_expiry_pause.is_none());
        let record = live_record(&runtime, lifecycle);
        assert!(record.paused_remaining.is_none());
        let deadline = record.deadline.expect("its countdown runs again");
        // Resumed from the remainder rather than restarted from the sender's timeout.
        assert!(
            deadline >= before.saturating_add(remaining)
                && deadline <= after.saturating_add(remaining),
            "{deadline:?} is not {remaining:?} from now"
        );
    }

    #[test]
    fn a_toast_that_leaves_takes_its_expansion_with_it() {
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.visible_toasts()[0];
        let allocated = runtime.toast_surface;
        runtime.toggle_toast_expansion(lifecycle);
        assert_eq!(runtime.toast_expanded, Some(lifecycle));

        let now = runtime.now();
        let _ = runtime.state.close(lifecycle, CloseReason::Dismissed, now);
        // Entered through a caller rather than the helper: a prune nothing in production reaches
        // would leave both maps growing while every assertion below still passed.
        runtime.resolve_toast_capacity();

        assert!(runtime.toast_expanded.is_none());
        // Pruned against the column rather than accumulated: a map that kept one entry per toast
        // ever opened would grow for as long as the shell runs.
        assert!(runtime.toast_openings.is_empty());
        assert!(runtime.toast_expiry_pause.is_none());
        // The room it was holding was never the surface's to give back — it is reserved for good.
        assert_eq!(runtime.toast_surface, allocated);
    }

    #[test]
    fn tearing_down_the_column_closes_the_card_it_was_holding() {
        // Once no column presents it, nothing can press the control again — an expansion left
        // holding a countdown would be a record that never expires.
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.visible_toasts()[0];
        runtime.toggle_toast_expansion(lifecycle);

        runtime.destroy_toasts();

        assert!(runtime.toast_expanded.is_none());
        assert!(runtime.toast_expiry_pause.is_none());
        let record = live_record(&runtime, lifecycle);
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
    }

    #[test]
    fn center_records_allow_bounded_expansion_without_falsifying_measurement() {
        let runtime = runtime_with_notification();
        let records = card_records(
            &runtime.state,
            Measured {
                lines: &[u16::MAX],
                ..Measured::default()
            },
            &runtime.expanded,
            runtime.center_focus,
        );

        assert_eq!(records[0].body_lines, u16::MAX);
        assert!(records[0].allows_expansion);
        assert!(records[0].can_expand());
    }

    #[test]
    fn dismissing_an_already_closed_center_card_only_deletes_it() {
        let mut runtime = runtime_with_notification();
        let id = runtime.state.history()[0].id;
        let lifecycle = runtime.state.records()[0].lifecycle;
        let _ = runtime
            .state
            .close(lifecycle, CloseReason::Expired, Duration::ZERO);

        runtime.apply_center_intent(CenterIntent::Dismiss(id));

        assert!(runtime.state.history().is_empty());
        assert!(runtime.state.records().is_empty());
    }

    #[test]
    fn dismissing_a_toast_card_keeps_the_record_in_the_center() {
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.records()[0].lifecycle;
        let ages = toast_ages(&runtime.state, wall_clock_seconds());
        let records = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                ages: &ages,
                ..Measured::default()
            },
        );
        let dismiss = ToastStack::default().cards(&records)[0].dismiss;
        drop(records);
        let surface = runtime.toasts.toasts()[0].surface.surface;

        runtime.press_toast(surface, dismiss.x + 1.0, dismiss.y + 1.0);

        // Closing a presentation is not deleting a record: the card moves to the center only.
        assert!(
            !runtime
                .state
                .records()
                .iter()
                .any(|record| record.lifecycle == lifecycle)
        );
        assert!(runtime.state.visible_toasts().is_empty());
        assert_eq!(runtime.state.history().len(), 1);
        assert_eq!(runtime.state.history()[0].id, lifecycle.id);
    }

    /// A distinct address, so a second synthetic toast surface never aliases the first.
    static mut SECOND_TOAST_SURFACE_PLACEHOLDER: u8 = 0;

    #[test]
    fn a_toast_press_marks_every_columns_pacing_dirty() {
        let mut runtime = runtime_with_notification();
        runtime.toasts.push(Toast {
            output_global: 2,
            surface: LayerSurface {
                surface: (&raw mut SECOND_TOAST_SURFACE_PLACEHOLDER).cast::<wl_surface>(),
                ..synthetic_toast_surface()
            },
        });
        for toast in runtime.toasts.toasts_mut() {
            toast.surface.pacing.mark_render_succeeded();
        }
        let ages = toast_ages(&runtime.state, wall_clock_seconds());
        let records = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                ages: &ages,
                ..Measured::default()
            },
        );
        let dismiss = ToastStack::default().cards(&records)[0].dismiss;
        drop(records);
        let surface = runtime.toasts.toasts()[0].surface.surface;

        runtime.press_toast(surface, dismiss.x + 1.0, dismiss.y + 1.0);

        // The pressed instance's own surface identity does not matter here: content is global,
        // so every duplicate column must redraw, not only the one the press physically landed on.
        assert!(
            runtime
                .toasts
                .toasts()
                .iter()
                .all(|toast| toast.surface.pacing.can_render(1, 1))
        );
    }

    #[test]
    fn hover_for_only_shows_the_instance_the_pointer_is_actually_over() {
        let mut runtime = runtime_with_notification();
        let hovered_surface = runtime.toasts.toasts()[0].surface.surface;
        runtime.toasts.push(Toast {
            output_global: 2,
            surface: LayerSurface {
                surface: (&raw mut SECOND_TOAST_SURFACE_PLACEHOLDER).cast::<wl_surface>(),
                ..synthetic_toast_surface()
            },
        });
        runtime.pointer_focus = PointerFocus::Toast(hovered_surface);
        runtime.toast_hover = Some((0, CardZone::WholeCard));

        // Pause/resume stays global regardless, but the visual highlight belongs only to the
        // instance the pointer is physically over — it must not bleed onto every duplicate.
        assert_eq!(runtime.hover_for(0), Some((0, CardZone::WholeCard)));
        assert_eq!(runtime.hover_for(1), None);
    }

    #[test]
    fn a_toast_press_between_cards_changes_nothing() {
        let mut runtime = runtime_with_notification();
        let ages = toast_ages(&runtime.state, wall_clock_seconds());
        let records = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                ages: &ages,
                ..Measured::default()
            },
        );
        let card = ToastStack::default().cards(&records)[0].layout.bounds;
        drop(records);
        let surface = runtime.toasts.toasts()[0].surface.surface;

        runtime.press_toast(surface, 1.0, 1.0);
        runtime.press_toast(surface, card.x + 1.0, card.y + 1.0);

        assert_eq!(runtime.state.records().len(), 1);
        assert_eq!(runtime.state.history().len(), 1);
    }

    #[test]
    fn a_toast_card_carries_the_same_content_as_its_center_card() {
        let mut runtime = runtime_with_notification();
        let toast_age = toast_ages(&runtime.state, wall_clock_seconds());
        let center_age = card_ages(&runtime.state, wall_clock_seconds());
        let toast = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                ages: &toast_age,
                ..Measured::default()
            },
        );
        let center = card_records(
            &runtime.state,
            Measured {
                ages: &center_age,
                ..Measured::default()
            },
            &runtime.expanded,
            runtime.center_focus,
        );

        // One card, two hosts: the record they draw is the same in everything that matters.
        assert_eq!(toast.len(), 1);
        assert_eq!(center.len(), 1);
        assert_eq!(toast[0].id, center[0].id);
        assert_eq!(toast[0].summary, center[0].summary);
        assert_eq!(toast[0].body, center[0].body);
        assert_eq!(toast[0].actions, center[0].actions);
        assert!(toast[0].actionable && center[0].actionable);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn pressing_an_action_button_closes_the_record_it_belongs_to() {
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime
            .state
            .receive(
                NotificationRequest {
                    image: None,
                    replaces_id: None,
                    app_name: "test app".into(),
                    app_icon: "example".into(),
                    desktop_entry: "org.example.App".into(),
                    summary: "actionable".into(),
                    body: "body".into(),
                    actions: vec![NotificationAction {
                        key: "open".into(),
                        label: "Open".into(),
                    }],
                    urgency: Urgency::Normal,
                    timeout: Timeout::SenderDefault,
                    body_links: Vec::new(),
                    resident: false,
                    transient: false,
                    file: None,
                },
                Duration::ZERO,
                TEST_WALL_CLOCK,
            )
            .accepted
            .expect("notification should be accepted");
        let layout = CenterLayout::new();
        let ages = card_ages(&runtime.state, wall_clock_seconds());
        let records = card_records(
            &runtime.state,
            Measured {
                ages: &ages,
                ..Measured::default()
            },
            &runtime.expanded,
            runtime.center_focus,
        );
        let button = layout.rows(&records, 0.0)[0].card.actions()[0].bounds;

        runtime.press_center(button.x + 1.0, button.y + 1.0);

        // The active record is gone, while the untouched one and the whole history remain.
        assert!(
            !runtime
                .state
                .records()
                .iter()
                .any(|record| record.lifecycle == lifecycle)
        );
        assert_eq!(runtime.state.records().len(), 1);
        assert_eq!(runtime.state.history().len(), 2);
    }

    #[test]
    fn an_action_on_an_already_closed_record_is_inert() {
        let mut runtime = runtime_with_notification();

        // The seeded notification carries no action, so nothing on it can be invoked.
        runtime.apply_center_intent(CenterIntent::InvokeAction {
            id: runtime.state.history()[0].id,
            key: "open".into(),
        });

        assert_eq!(runtime.state.records().len(), 1);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn a_press_on_empty_center_space_changes_nothing() {
        let mut runtime = runtime_with_notification();
        let layout = CenterLayout::new();
        let title = layout.title();
        let ages = card_ages(&runtime.state, wall_clock_seconds());
        let records = card_records(
            &runtime.state,
            Measured {
                ages: &ages,
                ..Measured::default()
            },
            &runtime.expanded,
            runtime.center_focus,
        );
        let card = layout.rows(&records, 0.0)[0].card.layout.bounds;

        runtime.press_center(title.x + 1.0, title.y + 1.0);
        runtime.press_center(card.x + 1.0, card.y + 1.0);

        assert_eq!(runtime.state.history().len(), 1);
        assert!(!runtime.state.dnd_enabled());
        assert_eq!(runtime.center_scroll_offset, 0.0);
    }

    #[test]
    fn scrolling_the_center_moves_by_fixed_distance_and_is_bounded_by_its_history() {
        let mut runtime = runtime_with_notification();
        for index in 1..12 {
            receive(&mut runtime, &format!("entry {index}"));
        }
        let maximum = CenterLayout::new().max_scroll_offset(&center_records(&runtime));

        runtime.scroll_center(3);
        assert_eq!(
            runtime.center_scroll_offset,
            3.0 * crate::features::notifications::center::SCROLL_STEP
        );

        runtime.scroll_center(99);
        assert_eq!(runtime.center_scroll_offset, maximum);

        runtime.scroll_center(-99);
        assert_eq!(runtime.center_scroll_offset, 0.0);
    }

    #[test]
    fn a_history_shrink_preserves_live_focus_and_pulls_the_offset_inside_content() {
        let mut runtime = runtime_with_notification();
        for index in 1..12 {
            receive(&mut runtime, &format!("entry {index}"));
        }
        let layout = CenterLayout::new();
        runtime.center_scroll_offset = layout.max_scroll_offset(&center_records(&runtime));
        let focused = runtime.state.history()[runtime.state.history().len() - 2].id;
        runtime.set_center_focus(Some(focused));
        let last = runtime.state.history()[runtime.state.history().len() - 1].id;

        runtime.apply_center_intent(CenterIntent::Dismiss(last));

        assert_eq!(runtime.center_focus, Some(focused));
        assert_eq!(
            runtime.center_scroll_offset,
            layout.max_scroll_offset(&center_records(&runtime))
        );
        assert!(
            layout
                .rows(&center_records(&runtime), runtime.center_scroll_offset)
                .iter()
                .any(|row| row.id == focused)
        );
    }

    #[test]
    fn a_bus_that_was_missed_is_not_asked_for_again_before_its_backoff_has_run() {
        // Both buses used to be tried once, at startup. Now a miss arms a backoff, and the
        // ensuring paths must honour it: a bus asked for on every turn is the retry storm the
        // backoff exists to prevent. Standing a bus up or down is not something a test can do,
        // so what is proved is the gate — and the poll bound that makes the next try arrive.
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        runtime.drop_system_bus();
        runtime.tray_watcher = None;
        runtime.session_bus = None;

        let now = runtime.now();
        runtime.system_bus_retry.failed(now);
        runtime.tray_bus_retry.failed(now);
        runtime.ensure_system_bus(now);
        runtime.ensure_tray(now);
        assert!(
            runtime.system_bus.is_none(),
            "not before the backoff has run"
        );
        assert!(
            runtime.session_bus.is_none(),
            "not before the backoff has run"
        );

        // The wait bounds the poll, under the one-frame floor this fixture already has.
        runtime.started -= Duration::from_millis(995);
        let timeout = runtime.bounded_timeout(-1);
        assert!(
            (0..=5).contains(&timeout),
            "the poll is bounded by the bus backoff: {timeout}"
        );
    }

    #[test]
    fn a_bar_taken_down_by_a_render_failure_is_retried_on_a_backoff_the_poll_waits_for() {
        // A bar whose renderer failed was created again on the very next turn, one round trip
        // later, for as long as the failure lasted. Now the output is booked for a later try —
        // and the poll has to be bounded by it, or a quiet session would sleep past the moment.
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        runtime.bars = crate::runtime::bar::Bars::default();
        runtime.center_openings.clear();
        runtime.toast_arrivals.clear();
        runtime.departures.clear();
        runtime.hypr_sockets = None;
        runtime.center.pacing.mark_render_succeeded();
        runtime.prompt.pacing.mark_render_succeeded();
        for toast in runtime.toasts.toasts_mut() {
            toast.surface.pacing.mark_render_succeeded();
        }
        // Anything in motion caps the poll at one frame, and this fixture has a toast counting
        // down, so the floor here is sixteen milliseconds whatever else is owed. The retry is
        // proved by going under it: a bound below one frame can only be the retry's.
        let floor = runtime.bounded_timeout(-1);
        assert!(floor > 5, "the fixture's own floor: {floor}");

        let now = runtime.now();
        runtime.retire_bar_after_failure(7);
        let retry = runtime.bar_retries.get(&7).expect("the output is booked");
        assert!(!retry.ready(now), "not on the next turn");

        runtime.started -= Duration::from_millis(995);
        let timeout = runtime.bounded_timeout(-1);
        assert!(
            (0..=5).contains(&timeout),
            "the poll is bounded by the retry, under everything else: {timeout}"
        );

        // Once the wait has run, the output is worth trying; and an output that leaves owes
        // nothing at all.
        runtime.started -= Duration::from_secs(1);
        assert!(runtime.bar_retries[&7].ready(runtime.now()));
        runtime.remove_output(7);
        assert!(!runtime.bar_retries.contains_key(&7));
    }

    #[test]
    fn a_bar_recovery_deadline_bounds_an_infinite_poll_timeout() {
        // The clock and the sampler are not what this measures.
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        runtime.bars = crate::runtime::bar::Bars::default();
        runtime.center_openings.clear();
        runtime.toast_arrivals.clear();
        runtime.departures.clear();
        runtime.hypr_sockets = None;
        let mut surface = LayerSurface::default();
        surface.pacing.mark_dirty();
        surface.frame_submitted_at = Some(Duration::from_secs(10));
        runtime.bars.push(crate::runtime::bar::Bar {
            output_global: 1,
            surface,
        });
        runtime.center.pacing.mark_render_succeeded();
        runtime.prompt.pacing.mark_render_succeeded();
        for toast in runtime.toasts.toasts_mut() {
            toast.surface.pacing.mark_render_succeeded();
        }

        let timeout = runtime.bounded_timeout(-1);
        assert!(timeout > 0);
        assert!(timeout <= 150);

        let mut due_runtime = runtime_with_notification();
        settle_paced_timers(&mut due_runtime);
        due_runtime.bars = crate::runtime::bar::Bars::default();
        due_runtime.center_openings.clear();
        due_runtime.toast_arrivals.clear();
        due_runtime.departures.clear();
        due_runtime.hypr_sockets = None;
        let mut due_surface = LayerSurface::default();
        due_surface.pacing.mark_dirty();
        due_surface.frame_submitted_at = Some(Duration::ZERO);
        due_runtime.bars.push(crate::runtime::bar::Bar {
            output_global: 1,
            surface: due_surface,
        });
        assert!(due_runtime.bounded_timeout(-1) > 0);
        assert!(due_runtime.bounded_timeout(-1) <= 16);
    }

    #[test]
    fn a_dropped_compositor_stream_bounds_the_poll_so_it_can_retry() {
        // The clock and the sampler are not what this measures.
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        runtime.hypr_sockets = Some(crate::platform::hyprland_ipc::SocketPaths {
            request: "/nonexistent/.socket.sock".into(),
            event: "/nonexistent/.socket2.sock".into(),
        });
        runtime.hypr_events = None;
        runtime.hypr_retry_at = Instant::now() + Duration::from_millis(500);

        // Without a bound the loop would sleep on unrelated traffic and never retry, leaving the
        // workspaces empty for the rest of the session.
        assert!(runtime.bounded_timeout(-1) <= 500);
        assert!(runtime.bounded_timeout(10_000) <= 500);
        assert_eq!(runtime.bounded_timeout(10), 10);

        // With no socket resolved there is still something to wait for: the next look for one.
        // A shell started before the compositor's socket accepted a connection used to have no
        // workspaces for the rest of the session, because nothing ever looked again. The
        // visible toast's countdown is frozen so it stops bounding the poll, and what remains
        // is the retry alone.
        runtime.hypr_sockets = None;
        let token = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(token, runtime.now());
        let timeout = runtime.bounded_timeout(-1);
        assert!(
            (1..=500).contains(&timeout),
            "bounded by the next look: {timeout}"
        );
    }

    #[test]
    fn a_visible_countdown_bounds_the_poll_until_it_is_frozen() {
        // The clock and the sampler are not what this measures.
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        // Nothing else pending, so the countdown is the only thing bounding the wait.
        runtime.hypr_sockets = None;

        // A settled column with a ticking toast still owes frames: the bar is a movement, and
        // it is given frames rather than one wait the length of the timeout.
        assert!(runtime.toast_countdown_remaining().is_some());
        let timeout = runtime.bounded_timeout(-1);
        assert!(timeout > 0);
        assert!(timeout <= motion::FRAME.as_millis() as i32);

        // Hover freezes the countdown, and a frozen bar draws once: no idle repaints at all.
        let token = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(token, runtime.now());
        assert_eq!(runtime.toast_countdown_remaining(), None);
        assert!(only_the_compositor_look_is_owed(&runtime));

        // Resuming continues from the frozen remainder, so the frames come back with it.
        runtime.state.resume_expiry(token, runtime.now());
        assert!(runtime.toast_countdown_remaining().is_some());
        assert!(runtime.bounded_timeout(-1) > 0);
    }

    #[test]
    fn an_opening_toast_owes_the_column_a_frame_as_well_as_a_wait() {
        // The clock and the sampler are not what this measures.
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        // Nothing else moving, so the opening is the only thing either half can be answering.
        runtime.hypr_sockets = None;
        runtime.toast_arrivals.clear();
        runtime.departures.clear();
        let token = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(token, runtime.now());
        assert!(!runtime.toast_column_owes_a_frame());
        assert!(only_the_compositor_look_is_owed(&runtime));

        runtime.toast_openings.start(token, runtime.now());

        // Both halves or neither. The wait alone brings the loop round on time to draw nothing,
        // and the movement then advances only when unrelated traffic — a pointer crossing the
        // card — happens to mark the column instead.
        assert!(runtime.toast_opening_remaining().is_some());
        assert!(runtime.toast_column_owes_a_frame());
        assert!(runtime.bounded_timeout(-1) > 0);

        // And once it has finished it stops asking, so an opened card owes no idle repaints.
        runtime.started = std::time::Instant::now() - motion::SHORT * 4;
        assert_eq!(runtime.toast_opening_remaining(), None);
        assert!(!runtime.toast_column_owes_a_frame());
        assert!(only_the_compositor_look_is_owed(&runtime));
    }

    #[test]
    fn toast_records_carry_the_countdown_and_center_records_never_do() {
        let mut runtime = runtime_with_notification();
        let now = runtime.now();
        let measured = Measured {
            now,
            ..Measured::default()
        };

        // The visible timed toast wears its remaining fraction, read at this frame's clock.
        let records = toast_records(&runtime.state, runtime.departures.leaving(), measured);
        assert_eq!(records.len(), 1);
        let fraction = records[0]
            .expiry_fraction
            .expect("a timed toast counts down");
        assert!(fraction > 0.0 && fraction <= 1.0);

        // Paused, the card still sees a bar — the frozen remainder rather than a live clock.
        let token = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(token, now);
        let paused = toast_records(&runtime.state, runtime.departures.leaving(), measured);
        assert!(paused[0].expiry_fraction.is_some());

        // The center reads the very same state and never wears one: a record being read in the
        // panel is not on its way anywhere.
        assert!(
            center_records(&runtime)
                .iter()
                .all(|record| record.expiry_fraction.is_none())
        );
    }

    #[test]
    fn a_retry_adopts_the_freshly_resolved_instance() {
        // The compositor restarted: the remembered paths point into its old instance directory,
        // and the new one resolves somewhere else. A retry that reconnected to the remembered
        // paths would wait forever on a socket nothing listens to.
        fn fresh_paths() -> Option<crate::platform::hyprland_ipc::SocketPaths> {
            Some(crate::platform::hyprland_ipc::SocketPaths {
                request: "/fresh/.socket.sock".into(),
                event: "/fresh/.socket2.sock".into(),
            })
        }
        let mut runtime = runtime_with_notification();
        runtime.hypr_sockets = Some(crate::platform::hyprland_ipc::SocketPaths {
            request: "/stale/.socket.sock".into(),
            event: "/stale/.socket2.sock".into(),
        });
        runtime.hypr_resolve = fresh_paths;
        runtime.hypr_events = None;
        runtime.hypr_retry_at = Instant::now() - Duration::from_millis(1);

        runtime.retry_compositor();

        assert_eq!(runtime.hypr_sockets, fresh_paths());
    }

    #[test]
    fn a_retry_that_resolves_nothing_keeps_the_remembered_paths() {
        // Resolution failing outright — the instance directory momentarily gone mid-restart —
        // must not throw away the only paths there are; the next retry may still find them live.
        fn no_paths() -> Option<crate::platform::hyprland_ipc::SocketPaths> {
            None
        }
        let remembered = crate::platform::hyprland_ipc::SocketPaths {
            request: "/remembered/.socket.sock".into(),
            event: "/remembered/.socket2.sock".into(),
        };
        let mut runtime = runtime_with_notification();
        runtime.hypr_sockets = Some(remembered.clone());
        runtime.hypr_resolve = no_paths;
        runtime.hypr_events = None;
        runtime.hypr_retry_at = Instant::now() - Duration::from_millis(1);

        runtime.retry_compositor();

        assert_eq!(runtime.hypr_sockets, Some(remembered));
    }

    #[test]
    fn a_movement_is_given_frames_rather_than_one_wait_the_length_of_itself() {
        // The clock and the sampler are not what this measures.
        let mut runtime = runtime_with_notification();
        settle_paced_timers(&mut runtime);
        // Nothing else pending, so the movement is the only thing bounding the wait.
        runtime.hypr_sockets = None;
        let spaces = r#"[{"id": 1, "name": "1", "monitor": "DP-1"}, {"id": 2, "name": "2", "monitor": "DP-1"}]"#;
        runtime.bars.adopt_workspaces(
            spaces,
            r#"[{"name": "DP-1", "activeWorkspace": {"id": 1}}]"#,
            Some("DP-1"),
            runtime.now(),
        );
        runtime.bars.adopt_workspaces(
            spaces,
            r#"[{"name": "DP-1", "activeWorkspace": {"id": 2}}]"#,
            Some("DP-1"),
            runtime.now(),
        );

        let left = runtime
            .bars
            .motion_remaining(runtime.now())
            .expect("the pill is moving");
        let timeout = runtime.bounded_timeout(-1);

        // The movement is far longer than a frame, and the loop must not be told it may sleep
        // through it: that owes the whole thing two frames, and everything between them would
        // depend on unrelated traffic happening to wake the loop.
        assert!(left > motion::FRAME * 2, "{left:?}");
        assert!(timeout > 0);
        assert!(
            timeout <= motion::FRAME.as_millis() as i32,
            "a {left:?} movement was given a {timeout}ms wait"
        );
    }

    #[test]
    fn an_unresolvable_urgent_client_degrades_silently() {
        let mut runtime = runtime_with_notification();
        runtime.hypr_sockets = Some(crate::platform::hyprland_ipc::SocketPaths {
            request: "/nonexistent/.socket.sock".into(),
            event: "/nonexistent/.socket2.sock".into(),
        });
        runtime.bars.adopt_workspaces(
            r#"[{"id": 1, "name": "1", "monitor": "DP-1"}, {"id": 2, "name": "2", "monitor": "DP-1"}]"#,
            r#"[{"name": "DP-1", "activeWorkspace": {"id": 2}}]"#,
            Some("DP-1"),
            Duration::ZERO,
        );

        // A `j/clients` request that can never succeed must not panic, and must leave the
        // unfocused workspace's urgency untouched rather than guessing.
        runtime.handle_compositor_events(&[HyprEvent::Urgent {
            address: "deadbeef".into(),
        }]);

        assert!(!runtime.bars.workspaces_for("DP-1", Duration::ZERO)[0].urgent);
    }

    #[test]
    fn a_batch_with_only_an_urgent_event_is_still_resolved() {
        let mut runtime = runtime_with_notification();
        runtime.hypr_sockets = Some(crate::platform::hyprland_ipc::SocketPaths {
            request: "/nonexistent/.socket.sock".into(),
            event: "/nonexistent/.socket2.sock".into(),
        });
        runtime.bars.adopt_workspaces(
            r#"[{"id": 1, "name": "1", "monitor": "DP-1"}, {"id": 2, "name": "2", "monitor": "DP-1"}]"#,
            r#"[{"name": "DP-1", "activeWorkspace": {"id": 2}}]"#,
            Some("DP-1"),
            Duration::ZERO,
        );

        // No `StateChanged` in this batch — dispatch must not skip the urgent event just because
        // nothing alongside it asked for a refresh.
        runtime.handle_compositor_events(&[HyprEvent::Urgent {
            address: "deadbeef".into(),
        }]);

        assert!(!runtime.bars.workspaces_for("DP-1", Duration::ZERO)[0].urgent);
    }

    #[test]
    fn wayland_fixed_points_are_decoded_to_logical_coordinates() {
        assert_eq!(fixed_point(256, -512), (1.0, -2.0));
    }

    #[test]
    fn the_center_takes_on_demand_focus_only_where_layer_shell_supports_it() {
        let mut runtime = runtime_with_notification();

        runtime.layer_shell_version = 4;
        assert_eq!(runtime.center_keyboard_mode(), KEYBOARD_ON_DEMAND);

        runtime.layer_shell_version = 3;
        assert_eq!(runtime.center_keyboard_mode(), KEYBOARD_NONE);
    }

    #[test]
    fn keys_are_ignored_while_xkb_is_unavailable() {
        let mut runtime = runtime_with_notification();
        runtime.toggle_center(None, None);
        assert!(runtime.xkb.is_none());

        runtime.press_center_key(1);

        assert!(runtime.state.center_open());
        assert_eq!(runtime.center_scroll_offset, 0.0);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn destroying_the_center_drops_its_pointer_and_keyboard_focus() {
        let mut runtime = runtime_with_notification();
        arm_center_surface(&mut runtime);
        runtime.pointer_focus = PointerFocus::Center;
        runtime.keyboard_on_center = true;
        runtime.pointer_axis.accumulate(400);

        runtime.destroy_center();

        assert_eq!(runtime.pointer_focus, PointerFocus::None);
        assert!(!runtime.keyboard_on_center);
        assert_eq!(runtime.pointer_axis.frame(Duration::ZERO), 0);
        assert_center_torn_down(&runtime);
    }

    #[test]
    fn losing_the_grab_protocol_forgets_its_manager_and_the_name_it_was_bound_under() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.synthetic_proxies = true;
        runtime.focus_grab_manager =
            std::ptr::NonNull::<hyprland_focus_grab_manager_v1>::dangling().as_ptr();
        runtime.focus_grab_manager_global = Some(TOAST_OUTPUT_GLOBAL + 1);
        runtime.focus_grab = std::ptr::NonNull::<hyprland_focus_grab_v1>::dangling().as_ptr();

        runtime.release_focus_grab_manager();

        // The manager is gone, so nothing may ask it for another grab. The grab it already made
        // goes with it rather than outliving it and swallowing clicks nothing can release.
        assert!(runtime.focus_grab_manager.is_null());
        assert!(runtime.focus_grab.is_null());
        // And the name it answered to is forgotten. Keeping it would make this branch fire for
        // whatever global the compositor hands that number to next.
        assert_eq!(runtime.focus_grab_manager_global, None);
    }

    #[test]
    fn closing_the_center_always_releases_its_focus_grab() {
        let mut runtime = runtime_with_notification();
        arm_center_surface(&mut runtime);
        runtime.focus_grab = (&raw mut CENTER_LAYER_PLACEHOLDER).cast();

        runtime.destroy_center();

        // A grab that outlived its surface would keep swallowing every click on the desktop.
        assert!(runtime.focus_grab.is_null());
        assert_center_torn_down(&runtime);
    }

    #[test]
    fn without_the_protocol_the_center_still_opens_and_closes() {
        let mut runtime = runtime_with_notification();
        assert!(runtime.focus_grab_manager.is_null());

        runtime.toggle_center(None, None);
        assert!(runtime.state.center_open());
        // No manager means no grab, and the indicator keeps toggling rather than becoming inert.
        assert!(runtime.focus_grab.is_null());

        runtime.toggle_center(None, None);
        assert!(!runtime.state.center_open());
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn a_repeated_center_command_toggles_the_panel_and_marks_history_read() {
        let mut runtime = runtime_with_notification();
        assert!(!runtime.state.center_open());
        assert!(runtime.state.history()[0].unread);

        runtime.toggle_center(None, None);

        assert!(runtime.state.center_open());
        assert!(runtime.state.history().iter().all(|entry| !entry.unread));

        runtime.toggle_center(None, None);

        assert!(!runtime.state.center_open());
        assert_center_torn_down(&runtime);
        assert_toast_presentation_intact(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn a_closed_center_layer_leaves_toast_presentation_alive() {
        let mut runtime = runtime_with_notification();
        runtime.target = Some("DP-1".into());
        arm_center_surface(&mut runtime);
        let center_layer = runtime.center.layer;

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime whose
        // synthetic proxies are never destroyed or dereferenced.
        unsafe {
            layer_closed((&mut runtime as *mut ResidentRuntime).cast(), center_layer);
        }

        assert!(!runtime.state.center_open());
        assert_center_torn_down(&runtime);
        assert!(!runtime.presentation_disabled);
        assert_eq!(runtime.target.as_deref(), Some("DP-1"));
        assert_toast_presentation_intact(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn target_output_removal_tears_down_the_center_with_the_toast() {
        let mut runtime = runtime_with_notification();
        runtime.outputs = outputs();
        runtime.target = Some("DP-1".into());
        arm_center_surface(&mut runtime);

        // SAFETY: The callback receives a valid, exclusively borrowed test runtime. All proxy
        // fields are synthetic, so the lifecycle path performs no Wayland request.
        unsafe {
            registry_remove(
                (&mut runtime as *mut ResidentRuntime).cast(),
                ptr::null_mut(),
                1,
            );
        }

        assert!(runtime.target.is_none());
        assert_presentation_torn_down(&runtime);
        assert_center_torn_down(&runtime);
        assert_notification_runtime_remains_alive(&mut runtime);
    }

    #[test]
    fn a_surface_claims_only_its_own_layer_and_frame_proxies() {
        let mut surface = LayerSurface::default();
        let layer = std::ptr::NonNull::<zwlr_layer_surface_v1>::dangling().as_ptr();
        let owned_frame = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        let mut foreign = 0_u8;
        let foreign_frame = (&raw mut foreign).cast::<wl_callback>();

        assert!(!surface.owns_layer(ptr::null_mut()));
        surface.layer = layer;
        surface.frame = owned_frame;

        assert!(surface.owns_layer(layer));
        assert!(!surface.owns_layer(ptr::null_mut()));
        assert!(!surface.retire_frame(foreign_frame));
        assert_eq!(surface.frame, owned_frame);
        assert!(surface.retire_frame(owned_frame));
        assert!(surface.frame.is_null());
        assert!(!surface.retire_frame(ptr::null_mut()));
    }

    #[test]
    fn the_pointer_serial_is_captured_only_on_enter_never_on_button() {
        let mut runtime = runtime_with_notification();

        // SAFETY: the callback receives a valid, exclusively borrowed test runtime; a null
        // surface resolves to no pointer focus, which this test does not depend on.
        unsafe {
            pointer_enter(
                (&mut runtime as *mut ResidentRuntime).cast(),
                ptr::null_mut(),
                42,
                ptr::null_mut(),
                0,
                0,
            );
        }
        assert_eq!(runtime.pointer_serial, 42);

        // A button carries its own serial, which the cursor-shape protocol does not accept for
        // set_shape: capturing it here would violate the spec on the very next hover change.
        unsafe {
            pointer_button(
                (&mut runtime as *mut ResidentRuntime).cast(),
                ptr::null_mut(),
                99,
                0,
                BTN_LEFT,
                WL_POINTER_BUTTON_STATE_PRESSED,
            );
        }
        assert_eq!(runtime.pointer_serial, 42);
    }

    #[test]
    fn cursor_shape_calls_are_inert_under_synthetic_proxies() {
        // Every cursor-shape path a real seat would drive, exercised with no real Wayland
        // connection: the regression this guards is a null-proxy dereference in a unit test.
        let mut runtime = runtime_with_notification();

        runtime.sync_cursor_shape_device();
        assert!(runtime.cursor_shape_device.is_null());

        runtime.apply_cursor_shape(WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER);

        runtime.resolve_hover();
        runtime.clear_hover();
        runtime.release_pointer();

        assert!(runtime.cursor_shape_device.is_null());
        assert_eq!(runtime.pointer_serial, 0);
    }

    #[test]
    fn notification_cursor_shape_depends_on_the_typed_hover_zone() {
        for zone in [CardZone::Surface, CardZone::WholeCard] {
            assert_eq!(
                cursor_shape_for_card_hover(Some(zone)),
                WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT
            );
            assert_eq!(
                cursor_shape_for_center_hover(Some(CenterZone::Card(0, zone))),
                WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT
            );
        }
        for zone in [
            CardZone::Dismiss,
            CardZone::Expand,
            CardZone::Action(0),
            CardZone::Body,
        ] {
            assert_eq!(
                cursor_shape_for_card_hover(Some(zone)),
                WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER
            );
            assert_eq!(
                cursor_shape_for_center_hover(Some(CenterZone::Card(0, zone))),
                WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER
            );
        }
        for zone in [CenterZone::ClearButton, CenterZone::Dnd] {
            assert_eq!(
                cursor_shape_for_center_hover(Some(zone)),
                WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER
            );
        }
        assert_eq!(
            cursor_shape_for_card_hover(None),
            WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT
        );
        assert_eq!(
            cursor_shape_for_center_hover(None),
            WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT
        );
    }

    #[test]
    fn abandon_toast_hover_resumes_the_record_it_was_pausing() {
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(lifecycle, Duration::ZERO);
        runtime.toast_hover = Some((0, CardZone::WholeCard));
        runtime.toast_expiry_pause = Some(lifecycle);

        assert!(runtime.abandon_toast_hover());

        assert!(runtime.toast_hover.is_none());
        assert!(runtime.toast_expiry_pause.is_none());
        let record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
    }

    #[test]
    fn stationary_pointer_moves_pause_identity_with_arrival_geometry() {
        let mut runtime = runtime_with_notifications(2);
        let surface = runtime.toasts.toasts()[0].surface.surface;
        let visible = runtime.state.visible_toasts().to_vec();
        let newest = visible[0];
        let older = visible[1];
        let first_now = Duration::from_millis(100);

        assert!(runtime.update_toast_hover(
            surface,
            20.0,
            20.0,
            Measured {
                arrivals: &[0.0, 1.0],
                now: first_now,
                ..Measured::default()
            },
        ));
        assert_eq!(runtime.toast_hover, Some((1, CardZone::Surface)));
        assert_eq!(runtime.toast_expiry_pause, Some(older));
        let older_remaining = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == older)
            .and_then(|record| record.paused_remaining)
            .expect("older toast is paused");

        let second_now = Duration::from_millis(200);
        assert!(runtime.update_toast_hover(
            surface,
            20.0,
            20.0,
            Measured {
                arrivals: &[1.0, 1.0],
                now: second_now,
                ..Measured::default()
            },
        ));

        assert_eq!(runtime.toast_hover, Some((0, CardZone::Surface)));
        assert_eq!(runtime.toast_expiry_pause, Some(newest));
        let older_record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == older)
            .expect("older toast remains live");
        assert_eq!(older_record.paused_remaining, None);
        assert_eq!(
            older_record.deadline,
            Some(second_now.saturating_add(older_remaining))
        );
        let newest_record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == newest)
            .expect("newest toast remains live");
        assert!(newest_record.deadline.is_none());
        assert!(newest_record.paused_remaining.is_some());
    }

    #[test]
    fn replacement_during_arrival_cannot_inherit_hover_action_or_pause_identity() {
        let mut runtime = runtime_with_notification();
        let surface = runtime.toasts.toasts()[0].surface.surface;
        let replaced = runtime.state.visible_toasts()[0];
        runtime.update_toast_hover(
            surface,
            20.0,
            20.0,
            Measured {
                arrivals: &[1.0],
                now: Duration::from_millis(100),
                ..Measured::default()
            },
        );
        assert_eq!(runtime.toast_expiry_pause, Some(replaced));

        let mut request = arriving_request();
        request.replaces_id = Some(replaced.id);
        request.actions = vec![NotificationAction {
            key: "replacement-action".into(),
            label: "Open replacement".into(),
        }];
        let replacement = runtime
            .state
            .receive(request, Duration::from_millis(200), TEST_WALL_CLOCK)
            .accepted
            .expect("replacement is accepted");
        assert_ne!(replacement, replaced);

        runtime.update_toast_hover(
            surface,
            20.0,
            20.0,
            Measured {
                arrivals: &[0.0],
                now: Duration::from_millis(200),
                ..Measured::default()
            },
        );
        assert!(runtime.toast_hover.is_none());
        assert!(runtime.toast_expiry_pause.is_none());
        assert_eq!(runtime.lifecycle_for_toast(0), Some(replacement));

        let records = toast_records(
            &runtime.state,
            runtime.departures.leaving(),
            Measured {
                arrivals: &[1.0],
                now: Duration::from_millis(300),
                ..Measured::default()
            },
        );
        let stack = ToastStack::new(runtime.state.visible_capacity());
        let action = stack.cards(&records)[0].actions()[0].bounds;
        assert_eq!(
            stack.hit(action.x + 1.0, action.y + 1.0, &records),
            Some((
                0,
                CardIntent::InvokeAction {
                    key: "replacement-action".into()
                }
            ))
        );
        drop(records);

        runtime.update_toast_hover(
            surface,
            20.0,
            20.0,
            Measured {
                arrivals: &[1.0],
                now: Duration::from_millis(300),
                ..Measured::default()
            },
        );
        assert_eq!(runtime.toast_expiry_pause, Some(replacement));
    }

    #[test]
    fn toast_pause_is_resumed_even_without_a_visual_hover_zone() {
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(lifecycle, Duration::ZERO);
        runtime.toast_hover = None;
        runtime.toast_expiry_pause = Some(lifecycle);

        assert!(runtime.abandon_toast_hover());

        let record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
    }

    #[test]
    fn abandon_toast_hover_is_a_no_op_when_nothing_is_hovered() {
        let mut runtime = runtime_with_notification();

        assert!(!runtime.abandon_toast_hover());
    }

    #[test]
    fn clear_hover_resumes_a_paused_toast_rather_than_stranding_it() {
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(lifecycle, Duration::ZERO);
        runtime.toast_hover = Some((0, CardZone::WholeCard));
        runtime.toast_expiry_pause = Some(lifecycle);

        runtime.clear_hover();

        let record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
    }

    #[test]
    fn the_repaint_a_leave_asks_for_cannot_re_arm_the_hover_it_just_dropped() {
        let mut runtime = runtime_with_notification();
        let surface = runtime.toasts.toasts()[0].surface.surface;
        let lifecycle = runtime.state.visible_toasts()[0];
        let now = Duration::from_millis(100);
        let measured = || Measured {
            arrivals: &[1.0],
            now,
            ..Measured::default()
        };
        runtime.pointer_focus = PointerFocus::Toast(surface);
        runtime.pointer_position = (20.0, 20.0);
        assert!(runtime.update_toast_hover(surface, 20.0, 20.0, measured()));
        assert_eq!(runtime.toast_expiry_pause, Some(lifecycle));

        // Exactly what the compositor's leave runs, in order: `clear_hover` first, which marks
        // the column dirty and renders — and that paint re-resolves hover for whichever column
        // still holds pointer focus, from a pointer position the pointer has already left.
        runtime.clear_hover();
        runtime.resolve_toast_hover_for_frame(surface, measured());

        assert!(runtime.toast_hover.is_none());
        assert!(runtime.toast_expiry_pause.is_none());
        let record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
    }

    #[test]
    fn release_pointer_resumes_a_paused_toast_rather_than_stranding_it() {
        let mut runtime = runtime_with_notifications(2);
        let visible = runtime.state.visible_toasts().to_vec();
        let untouched = visible[0];
        let lifecycle = visible[1];
        let untouched_deadline = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == untouched)
            .and_then(|record| record.deadline);
        runtime.state.pause_expiry(lifecycle, Duration::ZERO);
        runtime.toast_hover = Some((1, CardZone::WholeCard));
        runtime.toast_expiry_pause = Some(lifecycle);

        runtime.release_pointer();

        let record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
        assert_eq!(
            runtime
                .state
                .records()
                .iter()
                .find(|record| record.lifecycle == untouched)
                .and_then(|record| record.deadline),
            untouched_deadline
        );
    }

    #[test]
    fn destroying_the_last_toast_output_resumes_exactly_the_paused_token() {
        let mut runtime = runtime_with_notifications(2);
        let visible = runtime.state.visible_toasts().to_vec();
        let untouched = visible[0];
        let paused = visible[1];
        let untouched_deadline = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == untouched)
            .and_then(|record| record.deadline);
        runtime.state.pause_expiry(paused, Duration::ZERO);
        runtime.toast_hover = Some((1, CardZone::WholeCard));
        runtime.toast_expiry_pause = Some(paused);

        runtime.destroy_toast(TOAST_OUTPUT_GLOBAL);

        assert!(runtime.toast_hover.is_none());
        assert!(runtime.toast_expiry_pause.is_none());
        let resumed = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == paused)
            .expect("paused token remains live");
        assert!(resumed.paused_remaining.is_none());
        assert!(resumed.deadline.is_some());
        assert_eq!(
            runtime
                .state
                .records()
                .iter()
                .find(|record| record.lifecycle == untouched)
                .and_then(|record| record.deadline),
            untouched_deadline
        );
    }

    #[test]
    fn removing_the_focused_output_resumes_pause_while_another_duplicate_remains() {
        let mut runtime = runtime_with_notifications(2);
        let paused = runtime.state.visible_toasts()[1];
        runtime.state.pause_expiry(paused, Duration::ZERO);
        runtime.toast_hover = Some((1, CardZone::WholeCard));
        runtime.toast_expiry_pause = Some(paused);
        let focused = runtime.toasts.toasts()[0].surface.surface;
        runtime.pointer_focus = PointerFocus::Toast(focused);
        let mut duplicate = synthetic_toast_surface();
        duplicate.surface = (&raw mut SECOND_TOAST_SURFACE_PLACEHOLDER).cast();
        runtime.toasts.push(Toast {
            output_global: 2,
            surface: duplicate,
        });

        runtime.destroy_toast(TOAST_OUTPUT_GLOBAL);

        assert_eq!(runtime.toasts.toasts().len(), 1);
        assert_eq!(runtime.pointer_focus, PointerFocus::None);
        assert!(runtime.toast_hover.is_none());
        assert!(runtime.toast_expiry_pause.is_none());
        let record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == paused)
            .expect("paused lifecycle remains live");
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
    }

    #[test]
    fn opening_center_drops_toast_hover_and_resumes_its_exact_lifecycle() {
        let mut runtime = runtime_with_notification();
        let paused = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(paused, Duration::ZERO);
        runtime.toast_hover = Some((0, CardZone::WholeCard));
        runtime.toast_expiry_pause = Some(paused);

        runtime.toggle_center(None, None);

        assert!(runtime.state.center_open());
        assert!(runtime.toast_hover.is_none());
        assert!(runtime.toast_expiry_pause.is_none());
        let record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == paused)
            .expect("center keeps notification history live");
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
    }

    #[test]
    fn destroy_toasts_resumes_a_paused_toast_rather_than_stranding_it() {
        // Once every column is gone, nothing will ever call resolve_toast_hover/clear_hover
        // again — without this, a still-paused record would never expire.
        let mut runtime = runtime_with_notification();
        let lifecycle = runtime.state.visible_toasts()[0];
        runtime.state.pause_expiry(lifecycle, Duration::ZERO);
        runtime.toast_hover = Some((0, CardZone::WholeCard));
        runtime.toast_expiry_pause = Some(lifecycle);

        runtime.destroy_toasts();

        let record = runtime
            .state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert!(record.paused_remaining.is_none());
        assert!(record.deadline.is_some());
    }
}
