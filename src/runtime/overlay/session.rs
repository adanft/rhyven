use super::clipboard_state::{
    CLIPBOARD_LIMIT, CONTENT_LIMIT, ClipboardContent, ClipboardSerialTransition, ClipboardState,
    OfferedFormats, bounded_clipboard_text, can_replace_clipboard_source,
    can_start_clipboard_write,
};
use super::editor::Interaction;
use super::input::{PointerButton, SessionInput};
use super::pacing::RenderPacing;
use super::pump::{PumpSource, SessionPump};
use super::registry::Bound;
use super::role::{RoleListeners, SurfaceRole, WindowSpec};
use super::scene::{
    BitmapIconSlot, OverlayIconGlyph, OverlayImage, OverlayRotatedIconGlyph, OverlayScene,
    OverlayText,
};
use crate::platform::clipboard::{ClipboardRead, ClipboardWrite, ReadProgress};
use crate::platform::control::{Response as ControlResponse, Server as ControlServer};
use crate::platform::icon::check_theme_changed;
use crate::platform::icon_worker::{
    Admission, DecodedIcon, IconBitmapKey, IconRequest, IconWorker, result_is_current,
};
use crate::platform::wayland::*;
use crate::platform::xkb::Modifiers;
use crate::render::{RenderIcon, RenderImage, RenderScene, Renderer};
use crate::runtime::icon_cache::IconCache;
use crate::runtime::overlay::SessionInputEvent;
use crate::runtime::scroll::{AxisSource, AxisStepAccumulator};
use crate::runtime::surface_scale::{SurfaceScale, select_surface_scale};
use crate::shared::ui::field;
use crate::shared::ui::{
    FontStack, IconGlyph, LineMetrics, Rect, Text, TextConstraint, TextCursorMap, TextStyle,
};
use std::ffi::{CStr, c_char, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;
use std::time::Duration;

mod drag;
use drag::Drag;
pub(crate) use drag::DragOver;

const ICON_THEME_POLL_INTERVAL: Duration = Duration::from_secs(60);
const MAX_ICON_DIMENSION: u32 = 512;
/// The only interaction results an overlay feature may request from its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverlayEffect {
    None,
    Redraw,
    Dismiss,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverlayBackgroundStart {
    None,
    Hide,
}

/// A clipboard operation requested by an overlay feature and performed by its session.
#[derive(Debug, Clone)]
pub(crate) enum OverlayClipboardIntent {
    Write {
        text: String,
        cut: bool,
    },
    Read,
    /// Puts something other than text there, and has the feature told once it no longer is.
    Offer(ClipboardContent),
    /// Asks for what is there in one format, in place of anything still being read.
    Fetch(&'static CStr),
    /// Leaves nothing there: what was cut has been pasted.
    Clear,
    /// Drags this from the press being held, until [`OverlayFeature::drag_ended`].
    Drag(ClipboardContent),
}

/// Completion reported only for clipboard work requested by the active feature.
#[derive(Debug)]
pub(crate) enum OverlayClipboardCompletion {
    Write {
        cut: bool,
        succeeded: bool,
    },
    Read(Option<String>),
    /// What [`OverlayClipboardIntent::Fetch`] brought. Nothing if it could not be read whole.
    Fetched(Option<Vec<u8>>),
    /// What was dropped here, in the format the feature asked for it in.
    Dropped(Option<Vec<u8>>),
}

/// What a feature reports being under the pointer, mapped to a protocol shape only at the one
/// call site that needs the wire constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerCursor {
    Pointer,
    Text,
}

impl PointerCursor {
    const fn shape(self) -> u32 {
        match self {
            Self::Pointer => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER,
            Self::Text => WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT,
        }
    }
}

/// Narrow feature contract. It deliberately exposes no Wayland, EGL, or renderer handle.
pub(crate) trait OverlayFeature: 'static {
    fn resized(&mut self, width: i32, height: i32);
    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect;
    fn scene(&self, width: i32, height: i32, caret_visible: bool) -> OverlayScene;

    /// The feature's own panel, in logical surface coordinates. The session restricts normal
    /// pointer hit testing to exactly this rect while the surface itself stays output-sized.
    /// Hyprland's focus grab keeps pointer focus on a modal long enough to deliver an outside
    /// press with surface-local coordinates before clearing the grab; the session uses this same
    /// rect to classify that press. No default: every implementor has a real panel, and there is
    /// no safe rect to fall back to.
    fn panel_bounds(&self, width: i32, height: i32) -> Rect;

    /// Whether this overlay is a modal, holding the compositor's focus grab — or a menu.
    ///
    /// A modal takes the Hyprland focus grab, and the grab being cleared dismisses it — which
    /// catches the outside click, and also means another overlay opening takes it down. A menu
    /// must survive that: it takes no grab, keeps its whole surface as input so an outside
    /// press still reaches it to dismiss, and simply loses the keyboard while something else
    /// holds it — the reference's own words for its control center: a menu, not a modal.
    fn is_modal(&self) -> bool {
        true
    }

    /// What the pointer currently sits over, for cursor feedback. `None` by default: most
    /// overlay content is not itself interactive the way a tile, button, or text field is.
    fn hovered_cursor(&self) -> Option<PointerCursor> {
        None
    }

    fn editor(&mut self) -> Option<&mut Interaction> {
        None
    }

    /// What is held down on the keyboard, told before every input it could change the meaning of.
    fn modifiers_changed(&mut self, _: Modifiers) {}

    /// The compositor was asked to close this window. A feature with something to finish can say
    /// anything but `Dismiss`, and is then expected to say why on screen.
    fn close_requested(&mut self) -> OverlayEffect {
        OverlayEffect::Dismiss
    }

    /// Takes the real widths of whatever text the feature places things by, just before a frame is
    /// composed. `width` answers in logical pixels for a string in a style, as it will be drawn.
    ///
    /// Each answer shapes the text, so a feature keeps the ones it has and asks only for new ones.
    fn measure_text(&mut self, _: &mut dyn FnMut(&str, TextStyle) -> Option<f32>) {}

    /// Whether a caret is on screen to blink. A panel is gone in seconds and can repaint for it
    /// regardless; a window that stays open all day must stand still while nothing changes.
    fn shows_caret(&self) -> bool {
        true
    }

    fn take_clipboard_intent(&mut self) -> Option<OverlayClipboardIntent> {
        self.editor()?.take_clipboard()
    }

    /// A clipboard transfer can outlive the field that requested it.
    fn paste_generation(&self) -> u64 {
        0
    }

    /// Optional live UI font family change to apply immediately on this overlay's EGL session
    /// (`Some(None)` restores the system default, `Some(Some(name))` switches to `name`).
    fn take_ui_font_change(&mut self) -> Option<Option<String>> {
        None
    }

    fn clipboard_completed(&mut self, _: OverlayClipboardCompletion) -> OverlayEffect {
        OverlayEffect::None
    }

    /// The clipboard holds something else now. `ours` is whether that is what this feature last
    /// offered, and `holds` answers whether it can be had in a format.
    ///
    /// Told while this surface has the keyboard, and whenever an offer of its own is replaced.
    fn clipboard_changed(&mut self, _ours: bool, _holds: &dyn Fn(&CStr) -> bool) -> OverlayEffect {
        OverlayEffect::None
    }

    /// Something is being dragged over this surface. Answers with the format it would be taken in
    /// where it is now, or none where it would not.
    fn drag_moved(&mut self, _: &DragOver<'_>) -> (OverlayEffect, Option<&'static CStr>) {
        (OverlayEffect::None, None)
    }

    /// It went elsewhere, or was given up.
    fn drag_left(&mut self) -> OverlayEffect {
        OverlayEffect::None
    }

    /// It was let go here, where it last moved. What it was follows as
    /// [`OverlayClipboardCompletion::Dropped`].
    fn drag_released(&mut self) -> OverlayEffect {
        OverlayEffect::None
    }

    /// What this feature dragged is over, wherever it went.
    fn drag_ended(&mut self) -> OverlayEffect {
        OverlayEffect::None
    }

    /// Stages feature-local work after the input handler has requested it.
    /// Returning `Hide` waits for the committed unmap synchronization barrier.
    fn start_background(&mut self, _: Option<&str>) -> OverlayBackgroundStart {
        OverlayBackgroundStart::None
    }

    /// Starts staged work only after the session's null-buffer unmap is acknowledged.
    fn overlay_unmapped(&mut self) -> OverlayEffect {
        OverlayEffect::None
    }

    fn background_active(&self) -> bool {
        false
    }

    /// Requests timer-driven completion polling without hiding the overlay.
    fn background_polling(&self) -> bool {
        false
    }

    fn poll_background(&mut self) -> OverlayEffect {
        OverlayEffect::None
    }

    /// Returns the feature-local worker completion FD while that worker has active work.
    fn background_fd(&self) -> Option<RawFd> {
        None
    }

    /// Consumes feature-local worker completions after `background_fd` becomes readable.
    fn background_ready(&mut self) -> OverlayEffect {
        OverlayEffect::None
    }

    /// Cancels feature-local work before a runtime control request dismisses this overlay.
    fn cancel_background(&mut self) {}

    /// Descriptors the feature needs watched for this one cycle.
    ///
    /// Separate from `background_fd`, which is one descriptor belonging to one worker. This is for
    /// a feature that owns an event source of its own — a bus connection, say — whose descriptor
    /// set and acceptable wait are decided fresh each time round. The session folds them into the
    /// `poll()` it was already making and hands the results back through `sources_ready`; what
    /// they mean is entirely the feature's business.
    fn prepare_sources(&mut self) -> FeatureSources {
        FeatureSources::default()
    }

    /// Consumes this cycle's results for whatever `prepare_sources` asked for, in the same order.
    ///
    /// Always called once per cycle when descriptors were requested, ready or not: an event source
    /// generally has to be told a quiet cycle happened, and a feature that only wants the ready
    /// ones can still ignore the rest.
    fn sources_ready(&mut self, _: &[i16]) -> OverlayEffect {
        OverlayEffect::None
    }
}

/// The soonest of the session's own deadline and whatever the feature asked to wait at most.
///
/// A feature's timeout may only shorten the wait. It is a ceiling on how long its own sources may
/// go unserviced, not a request to sleep through an input deadline that is already closer.
fn bounded_deadline(deadline: Duration, now: Duration, requested: Option<Duration>) -> Duration {
    match requested {
        Some(timeout) => deadline.min(now + timeout),
        None => deadline,
    }
}

/// What a feature wants watched, and how long the session may sleep before asking it again.
#[derive(Default)]
pub(crate) struct FeatureSources {
    /// Descriptor and the events wanted on it, in the order results come back.
    pub(crate) fds: Vec<(RawFd, i16)>,
    /// The longest this cycle may wait, when the feature has a deadline of its own. `None` leaves
    /// the wait to whatever else the session is already timing.
    pub(crate) timeout: Option<Duration>,
}

struct ClipboardOffer {
    proxy: *mut wl_data_offer,
    formats: OfferedFormats,
    /// What whoever drags it allows, and what the compositor made of that.
    source_actions: u32,
    action: u32,
}

struct ClipboardSource {
    proxy: *mut wl_data_source,
    content: ClipboardContent,
    /// Whether the feature offered it as its own, rather than as text out of a field.
    offered: bool,
}

/// One read in progress, for the field or the question it was asked for.
struct ClipboardTransfer {
    generation: u64,
    read: ClipboardRead,
    kind: TransferKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferKind {
    /// For a field, while it is being typed in.
    Text,
    /// For the feature, which asked by name.
    Format,
    /// Dropped on it.
    Drop,
}

struct Output {
    name: u32,
    proxy: *mut wl_output,
    scale: i32,
    output_name: Option<String>,
}

/// Whether a configure currently authorizes buffer attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SurfaceMapping {
    #[default]
    AwaitingConfigure,
    Mapped,
    // Configures arriving here are acknowledged but discarded as render authorization because
    // they could predate the committed NULL attach.
    Unmapping,
    AwaitingRemapConfigure,
}

impl SurfaceMapping {
    fn can_attach_buffer(self, background_active: bool) -> bool {
        self == Self::Mapped && !background_active
    }

    fn begin_unmap(&mut self) {
        *self = Self::Unmapping;
    }

    fn acknowledge_configure(&mut self) -> bool {
        match self {
            Self::AwaitingConfigure | Self::AwaitingRemapConfigure => {
                *self = Self::Mapped;
                true
            }
            Self::Mapped => true,
            Self::Unmapping => false,
        }
    }

    fn finish_unmap(&mut self) {
        *self = Self::AwaitingRemapConfigure;
    }
}

/// Owns the complete Wayland lifecycle of one surface for one pure feature.
pub(crate) struct OverlaySession<F> {
    feature: F,
    display: *mut wl_display,
    egl: crate::render::EglSession,
    registry: *mut wl_registry,
    compositor: Bound<wl_compositor>,
    compositor_version: u32,
    surface: *mut wl_surface,
    role: SurfaceRole,
    seat: Bound<wl_seat>,
    pointer: *mut wl_pointer,
    keyboard: *mut wl_keyboard,
    clipboard: ClipboardState,
    data_device_manager: Bound<wl_data_device_manager>,
    data_device: *mut wl_data_device,
    cursor_shape_manager: Bound<wp_cursor_shape_manager_v1>,
    cursor_shape_device: *mut wp_cursor_shape_device_v1,
    /// Present only on compositors that implement it. Hyprland keeps pointer focus on this
    /// surface while the pointer is outside its input region, delivers the closing press here,
    /// then clears the grab. Without it the press simply passes through to whatever is underneath,
    /// so the session loses outside-click-dismiss and keeps only Escape.
    focus_grab_manager: Bound<hyprland_focus_grab_manager_v1>,
    focus_grab: *mut hyprland_focus_grab_v1,
    focus_grab_listener: FocusGrabListener,
    /// Captured only at `pointer_enter`, per the protocol: `set_shape` must carry the latest
    /// enter serial, never a later button or axis serial.
    pointer_serial: u32,
    /// The shape last applied, so a motion event that changes nothing costs one comparison.
    cursor_hovering: Option<PointerCursor>,
    clipboard_source: Option<ClipboardSource>,
    retired_clipboard_sources: Vec<ClipboardSource>,
    clipboard_offers: Vec<ClipboardOffer>,
    selection_offer: *mut wl_data_offer,
    data_device_version: u32,
    drag: Drag,
    clipboard_read: Option<ClipboardTransfer>,
    clipboard_writes: Vec<ClipboardWrite>,
    viewporter: Bound<wp_viewporter>,
    fractional_scale_manager: Bound<wp_fractional_scale_manager_v1>,
    viewport: *mut wp_viewport,
    fractional_scale: *mut wp_fractional_scale_v1,
    preferred_fractional_scale: u32,
    outputs: Vec<Output>,
    entered_outputs: Vec<u32>,
    surface_scale: SurfaceScale,
    width: i32,
    height: i32,
    input: SessionInput,
    pointer_axis: AxisStepAccumulator,
    /// When this session started, which is what the scroll accumulator measures its rate from.
    /// A touchpad is held to one step per interval, and an interval needs a clock.
    started: std::time::Instant,
    frame_callback: *mut wl_callback,
    unmap_callback: *mut wl_callback,
    mapping: SurfaceMapping,
    pacing: RenderPacing,
    renderer: Option<Renderer>,
    icon_worker: Option<IconWorker>,
    next_icon_theme_check: Duration,
    icon_cache_generation: u64,
    icon_cache: IconCache,
    pump: Option<SessionPump>,
    control: Option<ControlServer>,
    control_shutdown_response: Option<ControlResponse>,
    running: bool,
    failure: Option<String>,
    registry_listener: RegistryListener,
    role_listeners: RoleListeners,
    surface_listener: SurfaceListener,
    seat_listener: SeatListener,
    pointer_listener: PointerListener,
    keyboard_listener: KeyboardListener,
    output_listener: OutputListener,
    frame_listener: CallbackListener,
    unmap_listener: CallbackListener,
    fractional_scale_listener: FractionalScaleListener,
    data_device_listener: DataDeviceListener,
    data_offer_listener: DataOfferListener,
    data_source_listener: DataSourceListener,
    // Last, so the feature's workers cannot outlive shutdown containment.
    exit_deadline: Option<crate::platform::shutdown::ExitDeadline>,
}

impl<F: OverlayFeature> OverlaySession<F> {
    pub(crate) fn with_control(feature: F, control: ControlServer) -> Self {
        Self::with_optional_control(feature, Some(control))
    }

    /// An ordinary window rather than a panel. It holds no control slot, so opening another one
    /// neither closes nor waits for this.
    pub(crate) fn window(feature: F, spec: WindowSpec) -> Self {
        let mut session = Self::with_optional_control(feature, None);
        session.role = SurfaceRole::window(spec);
        session
    }

    fn with_optional_control(feature: F, control: Option<ControlServer>) -> Self {
        let mut egl = crate::render::EglSession::default();
        egl.set_ui_font_family(
            crate::platform::preferences::session_config()
                .font_family()
                .map(str::to_owned),
        );
        Self {
            feature,
            display: ptr::null_mut(),
            egl,
            registry: ptr::null_mut(),
            compositor: Bound::absent(),
            compositor_version: 0,
            surface: ptr::null_mut(),
            role: SurfaceRole::panel(),
            seat: Bound::absent(),
            pointer: ptr::null_mut(),
            keyboard: ptr::null_mut(),
            clipboard: ClipboardState::new(),
            data_device_manager: Bound::absent(),
            data_device: ptr::null_mut(),
            cursor_shape_manager: Bound::absent(),
            cursor_shape_device: ptr::null_mut(),
            focus_grab_manager: Bound::absent(),
            focus_grab: ptr::null_mut(),
            focus_grab_listener: FocusGrabListener {
                cleared: focus_grab_cleared::<F>,
            },
            pointer_serial: 0,
            cursor_hovering: None,
            clipboard_source: None,
            retired_clipboard_sources: Vec::new(),
            clipboard_offers: Vec::new(),
            selection_offer: ptr::null_mut(),
            data_device_version: 0,
            drag: Drag::idle(),
            clipboard_read: None,
            clipboard_writes: Vec::new(),
            viewporter: Bound::absent(),
            fractional_scale_manager: Bound::absent(),
            viewport: ptr::null_mut(),
            fractional_scale: ptr::null_mut(),
            preferred_fractional_scale: 120,
            outputs: Vec::new(),
            entered_outputs: Vec::new(),
            surface_scale: SurfaceScale::Integer(1),
            width: 0,
            height: 0,
            input: SessionInput::default(),
            pointer_axis: AxisStepAccumulator::default(),
            started: std::time::Instant::now(),
            frame_callback: ptr::null_mut(),
            unmap_callback: ptr::null_mut(),
            mapping: SurfaceMapping::default(),
            pacing: RenderPacing::default(),
            renderer: None,
            icon_worker: None,
            next_icon_theme_check: ICON_THEME_POLL_INTERVAL,
            icon_cache_generation: 0,
            icon_cache: IconCache::new(),
            pump: None,
            control,
            control_shutdown_response: None,
            running: true,
            failure: None,
            registry_listener: RegistryListener {
                global: registry_global::<F>,
                global_remove: registry_remove::<F>,
            },
            role_listeners: RoleListeners {
                layer: LayerListener {
                    configure: layer_configure::<F>,
                    closed: layer_closed::<F>,
                },
                window_surface: XdgSurfaceListener {
                    configure: window_configured::<F>,
                },
                window: XdgToplevelListener {
                    configure: window_size_requested::<F>,
                    close: window_closed::<F>,
                },
            },
            surface_listener: SurfaceListener {
                enter: surface_enter::<F>,
                leave: surface_leave::<F>,
            },
            seat_listener: SeatListener {
                capabilities: seat_capabilities::<F>,
                name: seat_name,
            },
            pointer_listener: PointerListener {
                enter: pointer_enter::<F>,
                leave: pointer_leave::<F>,
                motion: pointer_motion::<F>,
                button: pointer_button::<F>,
                axis: pointer_axis::<F>,
                frame: pointer_frame::<F>,
                axis_source: pointer_axis_source::<F>,
                axis_stop: pointer_axis_stop::<F>,
                axis_discrete: pointer_axis_discrete::<F>,
            },
            keyboard_listener: KeyboardListener {
                keymap: keyboard_keymap::<F>,
                enter: keyboard_enter::<F>,
                leave: keyboard_leave::<F>,
                key: keyboard_key::<F>,
                modifiers: keyboard_modifiers::<F>,
                repeat_info: keyboard_repeat_info::<F>,
            },
            output_listener: OutputListener {
                geometry: output_geometry,
                mode: output_mode,
                done: output_done,
                scale: output_scale::<F>,
                name: output_name::<F>,
                description: output_description,
            },
            frame_listener: CallbackListener {
                done: frame_done::<F>,
            },
            unmap_listener: CallbackListener {
                done: unmap_done::<F>,
            },
            fractional_scale_listener: FractionalScaleListener {
                preferred_scale: fractional_scale_preferred_scale::<F>,
            },
            data_device_listener: DataDeviceListener {
                data_offer: data_device_offer::<F>,
                enter: drag::enter::<F>,
                leave: drag::leave::<F>,
                motion: drag::motion::<F>,
                drop: drag::dropped::<F>,
                selection: data_device_selection::<F>,
            },
            data_offer_listener: DataOfferListener {
                offer: data_offer_mime::<F>,
                source_actions: drag::offered_actions::<F>,
                action: drag::settled_action::<F>,
            },
            data_source_listener: DataSourceListener {
                target: data_source_target,
                send: data_source_send::<F>,
                cancelled: data_source_cancelled::<F>,
                dnd_drop_performed: drag::drop_performed,
                dnd_finished: drag::finished::<F>,
                action: drag::source_action,
            },
            exit_deadline: None,
        }
    }

    pub(crate) fn run(mut self) -> Result<(), String> {
        self.exit_deadline = Some(crate::platform::shutdown::ExitDeadline::new_or_exit());
        // SAFETY: `self` remains stack-pinned for the entire event loop and callbacks execute on it.
        unsafe {
            self.display = wl_display_connect(ptr::null());
            if self.display.is_null() {
                return Err("unable to connect to the Wayland compositor".into());
            }
            self.pump = Some(SessionPump::new()?);
            self.registry = display_get_registry(self.display);
            if self.registry.is_null() {
                return Err("unable to create the Wayland registry".into());
            }
            let data = (&mut self as *mut Self).cast();
            add_listener(self.registry.cast(), &self.registry_listener, data)?;
            if wl_display_roundtrip(self.display) < 0 || !self.running {
                return Err(self
                    .failure
                    .take()
                    .unwrap_or_else(|| "Wayland interface discovery failed".into()));
            }
            if !self.compositor.is_bound()
                || self.compositor_version < 3
                || !self.role.is_available()
                || !self.seat.is_bound()
            {
                return Err(format!(
                    "the compositor does not offer wl_compositor v3, {}, or wl_seat",
                    self.role.protocol()
                ));
            }
            self.icon_worker = Some(IconWorker::new()?);
            self.surface = compositor_create_surface(self.compositor.proxy());
            if self.surface.is_null() {
                return Err("unable to create the session surface".into());
            }
            let data = (&mut self as *mut Self).cast();
            add_listener(self.surface.cast(), &self.surface_listener, data)?;
            self.role.assign(self.surface, &self.role_listeners, data)?;
            self.sync_fractional_surface(data);
            self.apply_buffer_scale();
            // This null-buffer commit requests the initial configure; rendering starts only after it.
            surface_commit(self.surface);
            self.grab_focus_for_panel();
            self.event_loop();
        }
        self.shutdown_icon_worker();
        self.failure.take().map_or(Ok(()), Err)
    }

    fn fail(&mut self, message: impl Into<String>) {
        if self.failure.is_none() {
            self.failure = Some(message.into());
        }
        self.running = false;
        self.input.cancel();
        if let Some(pump) = &self.pump {
            pump.disarm();
        }
    }

    /// Asked for by a field that is gone. A drop was let go here, and no field asked for it.
    fn is_stale(&self, transfer: &ClipboardTransfer) -> bool {
        transfer.kind != TransferKind::Drop
            && transfer.generation != self.feature.paste_generation()
    }

    fn apply_effect(&mut self, effect: OverlayEffect) {
        if self
            .clipboard_read
            .as_ref()
            .is_some_and(|transfer| self.is_stale(transfer))
        {
            self.clipboard_read = None;
        }
        match effect {
            OverlayEffect::None => {}
            OverlayEffect::Redraw => {
                self.pacing.mark_dirty();
                self.try_render();
            }
            OverlayEffect::Dismiss if self.control_shutdown_response.is_some() => {
                self.advance_control_shutdown()
            }
            OverlayEffect::Dismiss => self.running = false,
        }
    }

    fn handle_input(&mut self, event: SessionInputEvent) {
        // The blink is this session's own clock ticking, so the repaint is decided here and the
        // event goes no further. Handed to the features instead, every panel had to remember the
        // same redraw arm — and three of the four forgot, leaving their carets frozen.
        if matches!(event, SessionInputEvent::CaretVisibilityChanged) {
            if self.feature.shows_caret() {
                self.apply_effect(OverlayEffect::Redraw);
            }
            return;
        }
        match &event {
            SessionInputEvent::PointerPressed { serial, .. }
            | SessionInputEvent::KeyboardFocused { serial }
            | SessionInputEvent::Key { serial, .. }
                if *serial != 0 =>
            {
                self.clipboard
                    .transition_serial(ClipboardSerialTransition::Authorized(*serial))
            }
            SessionInputEvent::PointerLeft | SessionInputEvent::KeyboardUnfocused => {
                if matches!(event, SessionInputEvent::KeyboardUnfocused) {
                    // Text was for a field that is no longer being typed in. Anything else was
                    // asked for by name, and looking at another window does not take that back.
                    self.clipboard_read
                        .take_if(|transfer| transfer.kind == TransferKind::Text);
                    if let Some(editor) = self.feature.editor() {
                        editor.cancel();
                    }
                }
                self.clipboard
                    .transition_serial(ClipboardSerialTransition::FocusLost);
            }
            _ => {}
        }
        match &event {
            SessionInputEvent::PointerPressed { serial, .. } => self.drag.pressed(*serial),
            SessionInputEvent::PointerReleased { .. } | SessionInputEvent::PointerLeft => {
                self.drag.released();
            }
            _ => {}
        }
        self.feature.modifiers_changed(self.input.modifiers());
        // Hyprland's focus grab keeps pointer focus on this output-sized surface while normal hit
        // testing sees the application beneath the panel. Its button event therefore arrives here
        // first with the last surface-local motion coordinates; clearing the grab follows. Keep
        // that compositor-specific ordering at the session boundary instead of making every modal
        // duplicate the same outside-panel policy.
        let outside_panel_press = matches!(
            &event,
            SessionInputEvent::PointerPressed { x, y, .. }
                if self.feature.is_modal()
                    && !self
                        .feature
                        .panel_bounds(self.width, self.height)
                        .contains(*x as f32, *y as f32)
        );
        let effect = if outside_panel_press {
            OverlayEffect::Dismiss
        } else {
            self.feature.handle_input(event)
        };
        self.apply_effect(effect);
        self.service_clipboard_intents();
        let output_name = self.active_output_name().map(str::to_owned);
        match self.feature.start_background(output_name.as_deref()) {
            OverlayBackgroundStart::None => {}
            OverlayBackgroundStart::Hide => {
                // The worker remains unstarted until this committed unmap reaches the compositor.
                unsafe { self.begin_background_unmap() };
            }
        }
    }

    unsafe fn begin_background_unmap(&mut self) {
        if !self.running {
            return;
        }
        if self.display.is_null() || self.surface.is_null() || !self.unmap_callback.is_null() {
            self.fail("unable to unmap the overlay before starting background work");
            return;
        }
        self.mapping.begin_unmap();
        // Hiding ends the interactive grab, not the confirmed background action. Release it
        // before the NULL commit so the hidden surface cannot retain compositor focus.
        if !self.focus_grab.is_null() {
            let grab = std::mem::replace(&mut self.focus_grab, ptr::null_mut());
            // SAFETY: the session owns this live grab and has removed its stored reference.
            unsafe { focus_grab_destroy(grab) };
        }
        // A callback from the old mapping can otherwise make a dirty renderer submit after
        // the NULL attach. Destroy it before committing the unmap and clear its pacing state.
        unsafe { proxy_destroy(self.frame_callback.cast()) };
        self.frame_callback = ptr::null_mut();
        self.pacing.reset();
        // A NULL attach becomes an unmap only when committed. Keep the surface alive until
        // `wl_display.sync` confirms the compositor processed that commit.
        unsafe {
            surface_attach_null(self.surface);
            surface_commit(self.surface);
        }
        let callback = unsafe { display_sync(self.display) };
        if callback.is_null() {
            self.fail("unable to synchronize the overlay unmap with the compositor");
            return;
        }
        let data = (self as *mut Self).cast();
        let listener = &self.unmap_listener;
        if unsafe { add_listener(callback.cast(), listener, data) }.is_err() {
            unsafe { proxy_destroy(callback.cast()) };
            self.fail("unable to register the overlay unmap synchronization listener");
            return;
        }
        self.unmap_callback = callback;
        self.renderer.take();
    }

    fn finish_background_unmap(&mut self, callback: *mut wl_callback) {
        if !callback.is_null() && self.unmap_callback == callback {
            self.unmap_callback = ptr::null_mut();
            self.complete_background_unmap();
        }
    }

    fn complete_background_unmap(&mut self) {
        if self.mapping != SurfaceMapping::Unmapping {
            return;
        }
        self.mapping.finish_unmap();
        // A close, failure or explicit cancellation can precede sync.done in the same batch.
        // The barrier still completes, but it must never authorize work after cancellation.
        if self.running && self.control_shutdown_response.is_none() {
            let effect = self.feature.overlay_unmapped();
            self.apply_effect(effect);
        }
        self.advance_control_shutdown();
    }

    fn handle_control_ready(&mut self, revents: i16) {
        let response = self
            .control
            .as_mut()
            .and_then(|control| control.receive(revents));
        let Some(response) = response else {
            if self.control_shutdown_response.is_some() {
                self.advance_control_shutdown();
            }
            return;
        };
        self.control_shutdown_response = Some(response);
        self.feature.cancel_background();
        self.advance_control_shutdown();
    }

    fn advance_control_shutdown(&mut self) {
        let Some(response) = self.control_shutdown_response else {
            return;
        };
        if self.feature.background_active() {
            return;
        }
        if !self.unmap_callback.is_null() {
            return;
        }
        if self.mapping == SurfaceMapping::Mapped {
            // Confirm the NULL attach before allowing another overlay to map.
            unsafe { self.begin_background_unmap() };
            return;
        }
        if self
            .control
            .as_mut()
            .is_some_and(|control| control.acknowledge(response))
        {
            self.running = false;
        }
    }

    fn active_output_name(&self) -> Option<&str> {
        self.entered_outputs.iter().find_map(|registry_name| {
            self.outputs
                .iter()
                .find(|output| output.name == *registry_name)?
                .output_name
                .as_deref()
        })
    }

    unsafe fn event_loop(&mut self) {
        while self.running {
            let deadline = self
                .input
                .next_deadline()
                .map_or(self.next_icon_theme_check, |input| {
                    input.min(self.next_icon_theme_check)
                })
                .min(
                    if self.feature.background_active() || self.feature.background_polling() {
                        self.input.now() + Duration::from_millis(25)
                    } else {
                        self.next_icon_theme_check
                    },
                );
            let requested = self.feature.prepare_sources();
            let deadline = bounded_deadline(deadline, self.input.now(), requested.timeout);
            let deadline = bounded_deadline(
                deadline,
                self.input.now(),
                self.control
                    .as_ref()
                    .and_then(|control| control.peer_remaining(std::time::Instant::now())),
            );
            let Some(pump) = &self.pump else {
                self.fail("input pump is unavailable");
                break;
            };
            if let Err(error) = pump.arm_after(deadline.saturating_sub(self.input.now())) {
                self.fail(error);
                continue;
            }
            let mut sources = Vec::with_capacity(3 + self.clipboard_writes.len() + 1);
            let control_index = self.control.as_ref().map(|control| {
                let index = sources.len();
                sources.push(PumpSource {
                    fd: control.fd(),
                    events: control.events(),
                });
                index
            });
            let icon_worker_index = self.icon_worker.as_ref().map(|worker| {
                let index = sources.len();
                sources.push(PumpSource {
                    fd: worker.fd(),
                    events: crate::platform::timer::POLLIN,
                });
                index
            });
            let background_index = self.feature.background_fd().map(|fd| {
                let index = sources.len();
                sources.push(PumpSource {
                    fd,
                    events: crate::platform::timer::POLLIN,
                });
                index
            });
            let clipboard_read_index = self.clipboard_read.as_ref().map(|transfer| {
                let index = sources.len();
                sources.push(PumpSource {
                    fd: transfer.read.fd(),
                    events: crate::platform::timer::POLLIN,
                });
                index
            });
            let clipboard_write_fds: Vec<_> = self
                .clipboard_writes
                .iter()
                .map(ClipboardWrite::fd)
                .collect();
            let feature_start = sources.len();
            for (fd, events) in &requested.fds {
                sources.push(PumpSource {
                    fd: *fd,
                    events: *events,
                });
            }
            let clipboard_write_indices: Vec<_> = clipboard_write_fds
                .iter()
                .map(|fd| {
                    let index = sources.len();
                    sources.push(PumpSource {
                        fd: *fd,
                        events: crate::platform::timer::POLLOUT,
                    });
                    index
                })
                .collect();
            match unsafe { pump.wait(self.display, &sources) } {
                Ok(ready) if ready.timer => {
                    if let Some(index) = control_index {
                        self.handle_control_ready(ready.sources[index]);
                    }
                    for event in self.input.on_timer() {
                        self.handle_input(event);
                    }
                    if self.input.now() >= self.next_icon_theme_check {
                        self.next_icon_theme_check = self.input.now() + ICON_THEME_POLL_INTERVAL;
                        if check_theme_changed() {
                            self.invalidate_icon_cache();
                            self.pacing.mark_dirty();
                            self.try_render();
                        }
                    }
                    if let Some(index) = icon_worker_index {
                        self.handle_icon_worker_ready(ready.sources[index]);
                    }
                    if let Some(index) = background_index {
                        self.handle_background_ready(ready.sources[index]);
                    }
                    if let Some(index) = clipboard_read_index {
                        self.handle_clipboard_read_ready(ready.sources[index]);
                    }
                    self.handle_clipboard_writes(
                        &clipboard_write_fds,
                        &clipboard_write_indices,
                        &ready.sources,
                    );
                    if self.feature.background_active() || self.feature.background_polling() {
                        let effect = self.feature.poll_background();
                        self.apply_effect(effect);
                    }
                    self.handle_feature_sources(feature_start, requested.fds.len(), &ready.sources);
                }
                Ok(ready) => {
                    if let Some(index) = control_index {
                        self.handle_control_ready(ready.sources[index]);
                    }
                    if let Some(index) = icon_worker_index {
                        self.handle_icon_worker_ready(ready.sources[index]);
                    }
                    if let Some(index) = background_index {
                        self.handle_background_ready(ready.sources[index]);
                    }
                    if let Some(index) = clipboard_read_index {
                        self.handle_clipboard_read_ready(ready.sources[index]);
                    }
                    self.handle_clipboard_writes(
                        &clipboard_write_fds,
                        &clipboard_write_indices,
                        &ready.sources,
                    );
                    if self.feature.background_active() || self.feature.background_polling() {
                        let effect = self.feature.poll_background();
                        self.apply_effect(effect);
                    }
                    self.handle_feature_sources(feature_start, requested.fds.len(), &ready.sources);
                }
                Err(error) => self.fail(error),
            }
        }
    }

    /// Hands this cycle's results back to whatever the feature asked to watch.
    ///
    /// Called even when the feature named no descriptor. A deadline is something it asked for
    /// too, and a feature woken for its own timeout and then never told about it would be one
    /// that can never act on the thing it set that timeout for.
    fn handle_feature_sources(&mut self, start: usize, count: usize, ready: &[i16]) {
        let effect = self.feature.sources_ready(&ready[start..start + count]);
        self.apply_effect(effect);
    }

    unsafe fn configure(&mut self, serial: u32, width: u32, height: u32) {
        // SAFETY: only the assigned role delivers a configure.
        unsafe { self.role.acknowledge(serial) };
        let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
            self.fail("configure size exceeds the supported i32 range");
            return;
        };
        self.width = width;
        self.height = height;
        self.feature.resized(width, height);
        unsafe { self.apply_buffer_scale() };
        if self.mapping.acknowledge_configure() {
            self.pacing.mark_dirty();
            self.try_render();
        }
    }

    fn try_render(&mut self) {
        if !self.running
            || !self
                .mapping
                .can_attach_buffer(self.feature.background_active())
            || !self.pacing.can_render(self.width, self.height)
        {
            return;
        }
        if let Some(next_font) = self.feature.take_ui_font_change() {
            self.egl.set_ui_font_family(next_font);
        }
        if self.renderer.is_none() {
            // SAFETY: the display and surface are live until the session teardown drops the renderer.
            match unsafe { Renderer::new(&mut self.egl, self.display) } {
                Ok(renderer) => self.renderer = Some(renderer),
                Err(error) => {
                    self.fail(format!("EGL initialization failed: {error}"));
                    return;
                }
            }
        }
        let Some(physical_width) = self.surface_scale.physical_size(self.width) else {
            self.fail("buffer width overflows while applying the surface scale");
            return;
        };
        let Some(physical_height) = self.surface_scale.physical_size(self.height) else {
            self.fail("buffer height overflows while applying the surface scale");
            return;
        };
        // Request exactly one callback before EGL submits the buffer.
        let callback = unsafe { surface_frame(self.surface) };
        if callback.is_null() {
            self.fail("unable to request a Wayland frame callback");
            return;
        }
        let callback_data = (self as *mut Self).cast();
        let frame_listener = &self.frame_listener;
        if unsafe { add_listener(callback.cast(), frame_listener, callback_data) }.is_err() {
            unsafe { proxy_destroy(callback.cast()) };
            self.fail("unable to register the Wayland frame listener");
            return;
        }
        self.frame_callback = callback;
        self.pacing.mark_frame_submitted();
        let scale = self.surface_scale.factor();
        if let Some(editor) = self.feature.editor()
            && let Some(renderer) = self.renderer.as_mut()
        {
            editor.metrics = field_metrics(renderer, scale);
        }
        if let Some(renderer) = self.renderer.as_mut() {
            self.feature.measure_text(&mut |content, mut style| {
                style.size *= scale;
                let width = renderer.text_width(content, style).ok()?;
                Some(width / scale)
            });
        }
        let mut scene = self
            .feature
            .scene(self.width, self.height, self.input.caret_is_visible());
        if let Some(request) = scene.text_cursor_map.as_ref()
            && let Some(run) = scene.clipped_text.get(request.run)
            && let Some(editor) = self.feature.editor()
            && let Some(renderer) = self.renderer.as_mut()
            && let Some(cursor_map) = field_map(
                renderer,
                scale,
                &run.content,
                request.revision,
                request.selection.clone(),
            )
        {
            editor.map = Some(cursor_map);
            scene = self
                .feature
                .scene(self.width, self.height, self.input.caret_is_visible());
        }
        // Must land before `render_scene`: its EGL swap performs the surface's actual commit,
        // and `wl_surface.set_input_region` only takes effect on the commit that follows it.
        // Setting the region afterward would leave it pending forever — always one commit late,
        // permanently masked by whatever was pending before.
        self.apply_panel_input_region();
        match self.render_scene(scene, physical_width, physical_height) {
            Ok(()) => self.pacing.mark_render_succeeded(),
            Err(error) => self.fail(format!("rhyven renderer: {error}")),
        }
    }

    /// Restricts pointer input to the feature's own panel. Everything else in this
    /// output-spanning surface becomes click-through, so a toast or the bar underneath stays
    /// reachable. Recomputed on every render turn, not only on resize: a panel like the
    /// wallpaper gallery's can grow once its content finishes loading, independent of any resize.
    fn apply_panel_input_region(&mut self) {
        if self.surface.is_null() || !self.compositor.is_bound() {
            return;
        }
        // A menu keeps its whole surface as input: with no focus grab to catch an outside
        // press, the surface itself has to see it to dismiss — exactly the reference's
        // full-screen close area.
        if !self.running
            || !self.feature.is_modal()
            || matches!(
                self.mapping,
                SurfaceMapping::Unmapping | SurfaceMapping::AwaitingRemapConfigure
            )
        {
            return;
        }
        let bounds = self.feature.panel_bounds(self.width, self.height);
        // SAFETY: the compositor and surface are live, and the region is destroyed after the
        // compositor has copied it.
        unsafe {
            let handle = compositor_create_region(self.compositor.proxy());
            if handle.is_null() {
                return;
            }
            region_add(
                handle,
                bounds.x as i32,
                bounds.y as i32,
                bounds.width as i32,
                bounds.height as i32,
            );
            surface_set_input_region(self.surface, handle);
            region_destroy(handle);
        }
    }

    /// Materializes a value-only feature scene at the session's active buffer scale.
    fn render_scene(
        &mut self,
        scene: OverlayScene,
        physical_width: i32,
        physical_height: i32,
    ) -> Result<(), String> {
        let scale = self.surface_scale.factor();
        let shapes: Vec<_> = scene
            .shapes
            .iter()
            .map(|shape| shape.scaled(scale))
            .collect();
        let text = physical_text(&scene.text, scale);
        let mut icon_glyphs = physical_icon_glyphs(&scene.icon_glyphs, scale);
        icon_glyphs.extend(physical_rotated_icon_glyphs(
            &scene.rotated_icon_glyphs,
            scale,
        ));
        // Both layers of icons share one cache and one trip to it.
        let all_icons: Vec<_> = scene.icons.iter().chain(&scene.overlay_icons).collect();
        let icon_keys: Vec<_> = all_icons
            .iter()
            .map(|icon| {
                icon.bitmap.as_ref().map(|bitmap| {
                    icon_bitmap_key(
                        bitmap,
                        icon.bounds.width * scale,
                        icon.bounds.height * scale,
                    )
                })
            })
            .collect();
        let icon_request_sources: Vec<_> = scene
            .icon_requests
            .iter()
            .map(|request| {
                icon_bitmap_key(
                    &request.bitmap,
                    request.width * scale,
                    request.height * scale,
                )
            })
            .collect();
        self.icon_cache
            .set_protected(&icon_keys, &icon_request_sources);
        for key in icon_keys.iter().flatten() {
            self.icon_cache.touch(key);
        }
        self.submit_icon_jobs(&icon_request_sources);
        let icon_bounds: Vec<_> = all_icons
            .iter()
            .map(|icon| scale_rect(icon.bounds, scale))
            .collect();
        let icon_fallbacks: Vec<_> = all_icons.iter().map(|icon| icon.fallback.clone()).collect();
        let icon_fallbacks = physical_icon_glyphs(&icon_fallbacks, scale);
        let icon_clips: Vec<_> = all_icons
            .iter()
            .map(|icon| icon.clip.map(|clip| scale_rect(clip, scale)))
            .collect();
        let mut icons: Vec<_> = all_icons
            .iter()
            .zip(icon_keys.iter())
            .zip(icon_bounds.iter())
            .zip(icon_fallbacks.iter())
            .zip(icon_clips.iter())
            .map(|((((icon, bitmap), bounds), fallback), clip)| RenderIcon {
                bitmap: if icon.pixels.is_some() {
                    None
                } else {
                    bitmap.as_ref()
                },
                pixels: icon.pixels.as_deref().or_else(|| {
                    bitmap
                        .as_ref()
                        .and_then(|bitmap| self.icon_cache.pixels(bitmap))
                }),
                bounds: *bounds,
                // Scaled with the bounds it cuts, or the two would disagree about where the fold
                // is on any display that is not one-to-one.
                clip: *clip,
                fallback: *fallback,
            })
            .collect();
        let overlay_icons = icons.split_off(scene.icons.len());
        // A confined glyph travels as an icon that owns no bitmap: the renderer scissors an icon
        // to its clip and draws the fallback when there are no pixels, which is a scissored glyph.
        icons.extend(physical_clipped_icon_glyphs(
            &scene.clipped_icon_glyphs,
            scale,
        ));
        let images = physical_images(&scene.images, scale);
        let confined_text = physical_pairs(&scene.confined_text, scale);
        let editor = physical_editor(&scene, scale);
        let overlays: Vec<_> = scene
            .overlays
            .iter()
            .map(|shape| shape.scaled(scale))
            .collect();
        let renderer = self
            .renderer
            .as_mut()
            .ok_or("the renderer could not be initialized")?;
        // SAFETY: the renderer owns EGL state for this still-live Wayland surface.
        unsafe {
            renderer.render(
                self.surface,
                physical_width,
                physical_height,
                RenderScene {
                    shapes: &shapes,
                    text: &text,
                    icon_glyphs: &icon_glyphs,
                    confined_text: &confined_text,
                    icons: &icons,
                    images: &images,
                    overlays: &overlays,
                    overlay_icons: &overlay_icons,
                    editor_clip: editor.clip,
                    underlays: &editor.underlays,
                    clipped_text: &editor.text,
                    scissored_text: &editor.selected,
                    editor_overlays: &editor.overlays,
                },
            )
        }
    }

    fn service_clipboard_intents(&mut self) {
        while let Some(intent) = self.feature.take_clipboard_intent() {
            match intent {
                OverlayClipboardIntent::Write { text, cut } => {
                    let succeeded = bounded_clipboard_text(&text).is_some_and(|text| {
                        self.offer_selection(ClipboardContent::default().with_text(text), false)
                    });
                    let effect = self
                        .feature
                        .clipboard_completed(OverlayClipboardCompletion::Write { cut, succeeded });
                    self.apply_effect(effect);
                }
                OverlayClipboardIntent::Read => self.begin_text_read(),
                OverlayClipboardIntent::Offer(content) => {
                    self.offer_selection(content, true);
                }
                OverlayClipboardIntent::Fetch(format) => {
                    self.abandon_read();
                    self.begin_clipboard_read(format, TransferKind::Format);
                }
                OverlayClipboardIntent::Clear => self.clear_selection(),
                OverlayClipboardIntent::Drag(content) => self.start_drag(content),
            }
        }
    }

    fn offer_selection(&mut self, content: ClipboardContent, offered: bool) -> bool {
        let Some(serial) = self.clipboard.selection_serial() else {
            return false;
        };
        if !content.fits()
            || !self.data_device_manager.is_bound()
            || self.data_device.is_null()
            || !can_replace_clipboard_source(
                self.clipboard_source.is_some(),
                self.retired_clipboard_sources.len(),
            )
        {
            return false;
        }
        let Some(source) = self.create_source(&content) else {
            return false;
        };
        // SAFETY: the device, the source and the serial all belong to this seat.
        unsafe { data_device_set_selection(self.data_device, source, serial) };
        let source = ClipboardSource {
            proxy: source,
            content,
            offered,
        };
        if let Some(previous) = self.clipboard_source.replace(source) {
            self.retired_clipboard_sources.push(previous);
        }
        true
    }

    /// A source offering every format of `content`.
    fn create_source(&mut self, content: &ClipboardContent) -> Option<*mut wl_data_source> {
        if !self.data_device_manager.is_bound() {
            return None;
        }
        // SAFETY: the manager is live, and belongs to this session.
        let source =
            unsafe { data_device_manager_create_data_source(self.data_device_manager.proxy()) };
        let data = (self as *mut Self).cast();
        if source.is_null()
            || unsafe { add_listener(source.cast(), &self.data_source_listener, data) }.is_err()
        {
            // SAFETY: a listener-less source is locally owned.
            unsafe { data_source_destroy(source) };
            return None;
        }
        for format in content.formats() {
            // SAFETY: the source is live, and only offers formats its content is found by.
            unsafe { data_source_offer(source, format.as_ptr()) };
        }
        Some(source)
    }

    fn clear_selection(&mut self) {
        let Some(serial) = self.clipboard.selection_serial() else {
            return;
        };
        if self.data_device.is_null() {
            return;
        }
        // SAFETY: the device and the serial belong to this seat, and no source means none.
        unsafe { data_device_set_selection(self.data_device, ptr::null_mut(), serial) };
        // It is cancelled like any other that was replaced, and destroyed then.
        self.retired_clipboard_sources
            .extend(self.clipboard_source.take());
    }

    fn selection(&self) -> Option<&ClipboardOffer> {
        let selection = self.selection_offer;
        let mut offers = self.clipboard_offers.iter();
        offers.find(|offer| !selection.is_null() && offer.proxy == selection)
    }

    fn begin_text_read(&mut self) {
        let formats = [c"text/plain;charset=utf-8", c"text/plain"];
        let offered = |format: &&CStr| self.selection().is_some_and(|it| it.formats.has(format));
        if let Some(format) = formats.into_iter().find(offered) {
            self.begin_clipboard_read(format, TransferKind::Text);
        }
    }

    fn begin_clipboard_read(&mut self, format: &CStr, kind: TransferKind) {
        let offered = self.selection().is_some_and(|it| it.formats.has(format));
        if self.clipboard_read.is_some() || !offered {
            return;
        }
        let text = kind == TransferKind::Text;
        if let Some(read) = self.receive(self.selection_offer, format, text) {
            self.clipboard_read = Some(ClipboardTransfer {
                generation: self.feature.paste_generation(),
                read,
                kind,
            });
        }
    }

    /// Asks whoever made an offer to write it, and gives the end it is read from.
    fn receive(
        &self,
        offer: *mut wl_data_offer,
        format: &CStr,
        text: bool,
    ) -> Option<ClipboardRead> {
        let limit = if text { CLIPBOARD_LIMIT } else { CONTENT_LIMIT };
        let (read, write) = ClipboardRead::new(limit).ok()?;
        if !offer.is_null() {
            // SAFETY: Wayland duplicates the descriptor; dropping our copy closes it locally.
            unsafe { data_offer_receive(offer, format.as_ptr(), write.as_raw_fd()) };
        }
        Some(read)
    }

    /// Gives up on whatever is being read, letting go of what it was read from.
    fn abandon_read(&mut self) {
        let abandoned = self.clipboard_read.take();
        if abandoned.is_some_and(|transfer| transfer.kind == TransferKind::Drop) {
            self.end_drop(None);
        }
    }

    /// Tells the feature what the clipboard holds.
    fn clipboard_changed(&mut self) {
        let ours = self
            .clipboard_source
            .as_ref()
            .is_some_and(|source| source.offered);
        let selection = self.selection_offer;
        let offer = self
            .clipboard_offers
            .iter()
            .find(|offer| !selection.is_null() && offer.proxy == selection);
        let holds = |format: &CStr| offer.is_some_and(|offer| offer.formats.has(format));
        let effect = self.feature.clipboard_changed(ours, &holds);
        self.apply_effect(effect);
    }

    fn handle_clipboard_read_ready(&mut self, events: i16) {
        if events
            & (crate::platform::timer::POLLIN
                | crate::platform::timer::POLLERR
                | crate::platform::timer::POLLHUP
                | crate::platform::timer::POLLNVAL)
            == 0
        {
            return;
        }
        if self
            .clipboard_read
            .as_ref()
            .is_some_and(|transfer| self.is_stale(transfer))
        {
            self.clipboard_read = None;
        }
        let Some(transfer) = self.clipboard_read.as_mut() else {
            return;
        };
        let kind = transfer.kind;
        let bytes = match transfer.read.consume() {
            ReadProgress::Pending => return,
            ReadProgress::Complete(bytes) => Some(bytes),
            ReadProgress::TooLarge | ReadProgress::Failed => None,
        };
        self.clipboard_read = None;
        let completion = match bytes {
            bytes if kind == TransferKind::Drop => {
                self.end_drop(bytes);
                self.service_clipboard_intents();
                return;
            }
            Some(bytes) if kind == TransferKind::Text => {
                OverlayClipboardCompletion::Read(String::from_utf8(bytes).ok())
            }
            None if kind == TransferKind::Text => return,
            bytes => OverlayClipboardCompletion::Fetched(bytes),
        };
        let effect = self.feature.clipboard_completed(completion);
        self.apply_effect(effect);
        // One format can be the reason to ask for another.
        self.service_clipboard_intents();
    }

    fn handle_clipboard_writes(&mut self, fds: &[i32], indices: &[usize], ready: &[i16]) {
        for (write_index, source_index) in indices.iter().copied().enumerate().rev() {
            let events = ready[source_index];
            if events
                & (crate::platform::timer::POLLOUT
                    | crate::platform::timer::POLLERR
                    | crate::platform::timer::POLLHUP
                    | crate::platform::timer::POLLNVAL)
                != 0
                && self
                    .clipboard_writes
                    .get_mut(write_index)
                    .is_some_and(|write| write.fd() == fds[write_index] && write.consume())
            {
                self.clipboard_writes.swap_remove(write_index);
            }
        }
    }

    fn handle_icon_worker_ready(&mut self, events: i16) {
        if events
            & (crate::platform::timer::POLLERR
                | crate::platform::timer::POLLHUP
                | crate::platform::timer::POLLNVAL)
            != 0
        {
            self.fail("icon worker eventfd became unavailable");
        } else if events & crate::platform::timer::POLLIN != 0 {
            self.drain_icon_results();
        }
    }

    fn handle_background_ready(&mut self, events: i16) {
        if events
            & (crate::platform::timer::POLLERR
                | crate::platform::timer::POLLHUP
                | crate::platform::timer::POLLNVAL)
            != 0
        {
            self.fail("feature background eventfd became unavailable");
        } else if events & crate::platform::timer::POLLIN != 0 {
            let effect = self.feature.background_ready();
            self.apply_effect(effect);
        }
    }

    fn drain_icon_results(&mut self) {
        let Some(worker) = &self.icon_worker else {
            return;
        };
        let results = worker.drain();
        let mut changed = false;
        for result in results {
            changed |= self.apply_icon_result(result);
        }
        if changed {
            self.pacing.mark_dirty();
            self.try_render();
        }
    }

    fn apply_icon_result(&mut self, result: DecodedIcon) -> bool {
        self.icon_cache
            .complete_request(&result.request.key, result.request.generation);
        if !result_is_current(&result.request, self.icon_cache_generation) {
            return false;
        }
        match result.pixels {
            Ok(pixels) => self.icon_cache.insert_pixels(result.request.key, pixels),
            Err(_) => {
                self.icon_cache.insert_failure(result.request.key);
                true
            }
        }
    }

    fn submit_icon_jobs(&mut self, sources: &[IconBitmapKey]) {
        let Some(worker) = &self.icon_worker else {
            return;
        };
        for key in sources {
            if self.icon_cache.contains_pixels(key)
                || self.icon_cache.contains_failure(key)
                || self.icon_cache.contains_pending(key)
            {
                continue;
            }
            if !self
                .icon_cache
                .begin_request(key.clone(), self.icon_cache_generation)
            {
                return;
            }
            let request = IconRequest {
                key: key.clone(),
                generation: self.icon_cache_generation,
            };
            if !matches!(worker.submit(request), Admission::Accepted) {
                self.icon_cache
                    .complete_request(key, self.icon_cache_generation);
            }
        }
    }

    fn invalidate_icon_cache(&mut self) {
        self.icon_cache_generation = self.icon_cache_generation.saturating_add(1);
        self.icon_cache.clear();
        self.egl.invalidate_icon_cache();
    }

    fn preferred_scale(&self) -> i32 {
        self.entered_outputs
            .iter()
            .filter_map(|name| self.outputs.iter().find(|output| output.name == *name))
            .map(|output| output.scale)
            .max()
            .unwrap_or(1)
            .max(1)
    }

    /// Gives up fractional scaling, whichever of its two protocols went away.
    ///
    /// It takes both to do it — a scale to be told, and a viewport to answer it with — so losing
    /// either manager ends the arrangement and both children go. Each belongs to a different
    /// manager, which is why the branch that removes one still destroys the other: the survivor's
    /// child is useless without its partner, and leaving it behind would leak it. Releasing the
    /// manager that was actually removed is the caller's half.
    ///
    /// # Safety
    /// Both children must be live and unreferenced elsewhere.
    unsafe fn release_fractional_scaling(&mut self) {
        let scale = std::mem::replace(&mut self.fractional_scale, ptr::null_mut());
        let viewport = std::mem::replace(&mut self.viewport, ptr::null_mut());
        // SAFETY: each belonged to this surface and nothing else refers to it now.
        unsafe {
            proxy_destroy(scale.cast());
            proxy_destroy(viewport.cast());
        }
    }

    unsafe fn apply_buffer_scale(&mut self) {
        let scale = select_surface_scale(
            self.preferred_scale(),
            !self.viewport.is_null() && !self.fractional_scale.is_null(),
            self.preferred_fractional_scale,
        );
        let changed = self.surface_scale != scale;
        self.surface_scale = scale;
        if !self.surface.is_null() {
            unsafe { surface_set_buffer_scale(self.surface, scale.buffer_scale()) };
            if matches!(scale, SurfaceScale::Fractional(_))
                && self.width > 0
                && self.height > 0
                && !self.viewport.is_null()
            {
                unsafe { viewport_set_destination(self.viewport, self.width, self.height) };
            }
        }
        if changed {
            self.pacing.mark_dirty();
            self.try_render();
        }
    }

    unsafe fn sync_fractional_surface(&mut self, data: *mut c_void) {
        if self.surface.is_null()
            || !self.viewporter.is_bound()
            || !self.fractional_scale_manager.is_bound()
            || !self.viewport.is_null()
        {
            return;
        }
        let viewport = unsafe { viewporter_get_viewport(self.viewporter.proxy(), self.surface) };
        let scale = unsafe {
            fractional_scale_manager_get_fractional_scale(
                self.fractional_scale_manager.proxy(),
                self.surface,
            )
        };
        if viewport.is_null()
            || scale.is_null()
            || unsafe { add_listener(scale.cast(), &self.fractional_scale_listener, data) }.is_err()
        {
            unsafe {
                proxy_destroy(viewport.cast());
                proxy_destroy(scale.cast());
            }
            return;
        }
        self.viewport = viewport;
        self.fractional_scale = scale;
    }

    /// Restricts input focus to this session's surface while it runs, mirroring the notification
    /// center's own outside-click dismissal. Idempotent and safe to call both once the surface
    /// exists (from `run()`'s setup) and, separately, whenever the manager global arrives later
    /// (from `registry_global`) — whichever happens second is the one that actually creates it.
    unsafe fn grab_focus_for_panel(&mut self) {
        // A menu holds no grab: the grab's clearing is a dismissal, and a menu must survive
        // another overlay opening. Its outside click arrives through its own full input region.
        if !self.feature.is_modal() {
            return;
        }
        if !self.focus_grab_manager.is_bound()
            || !self.focus_grab.is_null()
            || self.surface.is_null()
        {
            return;
        }
        // SAFETY: the manager and the surface are live proxies owned by this session.
        unsafe {
            self.focus_grab = focus_grab_create(self.focus_grab_manager.proxy());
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
            focus_grab_add_surface(self.focus_grab, self.surface);
            focus_grab_commit(self.focus_grab);
        }
    }

    unsafe fn sync_cursor_shape_device(&mut self) {
        if !self.cursor_shape_manager.is_bound()
            || self.pointer.is_null()
            || !self.cursor_shape_device.is_null()
        {
            return;
        }
        let device = unsafe {
            cursor_shape_manager_get_pointer(self.cursor_shape_manager.proxy(), self.pointer)
        };
        if !device.is_null() {
            self.cursor_shape_device = device;
        }
    }

    /// Applies the cursor shape for whatever the feature currently reports under the pointer,
    /// using the serial the last `pointer_enter` captured. A no-op once nothing has changed
    /// since the previous call, so cheap to call on every pointer event.
    unsafe fn sync_cursor_shape(&mut self) {
        if self.feature.hovered_cursor() == self.cursor_hovering {
            return;
        }
        unsafe { self.announce_cursor_shape() };
    }

    /// Announces the cursor unconditionally. On enter the cursor is undefined until this
    /// client sets one — the compositor keeps showing the previous client's cursor otherwise —
    /// so a fresh enter must speak even when the hover it reports is unchanged.
    unsafe fn announce_cursor_shape(&mut self) {
        let hovering = self.feature.hovered_cursor();
        self.cursor_hovering = hovering;
        if self.cursor_shape_device.is_null() {
            return;
        }
        let shape = hovering.map_or(
            WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT,
            PointerCursor::shape,
        );
        unsafe {
            cursor_shape_device_set_shape(self.cursor_shape_device, self.pointer_serial, shape)
        };
    }

    unsafe fn destroy_cursor_shape_device(&mut self) {
        if !self.cursor_shape_device.is_null() {
            unsafe { cursor_shape_device_destroy(self.cursor_shape_device) };
            self.cursor_shape_device = ptr::null_mut();
        }
    }

    unsafe fn destroy_surface(&mut self) {
        self.renderer.take();
        unsafe {
            focus_grab_destroy(self.focus_grab);
            proxy_destroy(self.frame_callback.cast());
            proxy_destroy(self.unmap_callback.cast());
            proxy_destroy(self.fractional_scale.cast());
            proxy_destroy(self.viewport.cast());
            self.role.destroy_surface();
            proxy_destroy(self.surface.cast());
        }
        self.focus_grab = ptr::null_mut();
        self.frame_callback = ptr::null_mut();
        self.unmap_callback = ptr::null_mut();
        self.fractional_scale = ptr::null_mut();
        self.viewport = ptr::null_mut();
        self.surface = ptr::null_mut();
    }
}

impl<F> OverlaySession<F> {
    fn shutdown_icon_worker(&mut self) {
        if let Some(mut worker) = self.icon_worker.take() {
            worker.shutdown();
        }
    }
}

impl<F> OverlaySession<F> {
    unsafe fn ensure_data_device(&mut self, data: *mut c_void) {
        if !self.seat.is_bound()
            || !self.data_device_manager.is_bound()
            || !self.data_device.is_null()
        {
            return;
        }
        let device = unsafe {
            data_device_manager_get_data_device(self.data_device_manager.proxy(), self.seat.proxy())
        };
        if device.is_null()
            || unsafe { add_listener(device.cast(), &self.data_device_listener, data) }.is_err()
        {
            unsafe { proxy_destroy(device.cast()) };
            if self.failure.is_none() {
                self.failure = Some("unable to register the wl_data_device listener".into());
            }
            self.running = false;
            return;
        }
        self.data_device = device;
    }

    unsafe fn destroy_clipboard(&mut self, transition: ClipboardSerialTransition) {
        self.clipboard_read = None;
        self.clipboard_writes.clear();
        if let Some(source) = self.clipboard_source.take() {
            unsafe { data_source_destroy(source.proxy) };
        }
        for source in self.retired_clipboard_sources.drain(..) {
            unsafe { data_source_destroy(source.proxy) };
        }
        self.destroy_drag();
        unsafe { data_device_release(self.data_device) };
        for offer in self.clipboard_offers.drain(..) {
            unsafe { data_offer_destroy(offer.proxy) };
        }
        self.clear_clipboard_bookkeeping(transition);
    }

    /// Clears only local bookkeeping after every owned clipboard proxy was destroyed.
    fn clear_clipboard_bookkeeping(&mut self, transition: ClipboardSerialTransition) {
        self.data_device = ptr::null_mut();
        self.selection_offer = ptr::null_mut();
        self.clipboard.transition_serial(transition);
    }

    fn take_cancelled_clipboard_source(
        &mut self,
        source: *mut wl_data_source,
    ) -> Option<ClipboardSource> {
        if self
            .clipboard_source
            .as_ref()
            .is_some_and(|entry| entry.proxy == source)
        {
            self.clipboard_source.take()
        } else {
            self.retired_clipboard_sources
                .iter()
                .position(|entry| entry.proxy == source)
                .map(|index| self.retired_clipboard_sources.swap_remove(index))
        }
    }
}

fn icon_bitmap_key(bitmap: &BitmapIconSlot, width: f32, height: f32) -> IconBitmapKey {
    IconBitmapKey {
        desktop_entry: bitmap.desktop_entry.clone(),
        icon_name: bitmap.icon_name.clone(),
        generic_icon_name: bitmap.generic_icon_name.clone(),
        fallback_app_name: bitmap.fallback_app_name.clone(),
        theme_dir: String::new(),
        width: icon_dimension(width),
        height: icon_dimension(height),
    }
}

pub(crate) fn physical_text(entries: &[OverlayText], scale: f32) -> Vec<Text<'_>> {
    entries
        .iter()
        .map(|entry| physical_run(entry, scale))
        .collect()
}

fn physical_run(entry: &OverlayText, scale: f32) -> Text<'_> {
    let mut style = entry.style;
    style.size *= scale;
    let constraint = entry.constraint.map(|constraint| TextConstraint {
        maximum_width: constraint.maximum_width * scale,
        ..constraint
    });
    Text {
        content: &entry.content,
        baseline: (entry.baseline.0 * scale, entry.baseline.1 * scale),
        style,
        constraint,
        // Byte ranges into the content, so they carry over to the physical run unscaled:
        // scaling moves where a run is drawn and how large, never where its bytes are.
        tints: &entry.tints,
    }
}

/// Borrow each run in place; the clip does not need a second copy of the text.
fn physical_pairs(entries: &[(Rect, OverlayText)], scale: f32) -> Vec<(Rect, Text<'_>)> {
    entries
        .iter()
        .map(|(clip, run)| (scale_rect(*clip, scale), physical_run(run, scale)))
        .collect()
}

fn field_style(scale: f32) -> TextStyle {
    TextStyle::new(
        FontStack::UI,
        field::TEXT_SIZE * scale,
        crate::shared::ui::Color::TRANSPARENT,
    )
}

pub(crate) fn field_metrics(renderer: &mut Renderer, scale: f32) -> Option<LineMetrics> {
    renderer
        .line_metrics(field_style(scale))
        .ok()?
        .scaled(scale.recip())
}

/// Measure the displayed string, never the underlying value of a masked field.
pub(crate) fn field_map(
    renderer: &mut Renderer,
    scale: f32,
    content: &str,
    revision: u64,
    selection: Option<std::ops::Range<usize>>,
) -> Option<TextCursorMap> {
    renderer
        .text_cursor_map(
            Text {
                content,
                baseline: (0.0, 0.0),
                style: field_style(scale),
                constraint: None,
                tints: &[],
            },
            revision,
            selection,
        )
        .ok()
        .map(|map| map.scaled(scale.recip()))
}

pub(crate) struct PhysicalEditor<'a> {
    pub clip: Option<Rect>,
    pub underlays: Vec<crate::shared::ui::RoundedRect>,
    pub text: Vec<Text<'a>>,
    pub selected: Vec<(Rect, Text<'a>)>,
    pub overlays: Vec<crate::shared::ui::RoundedRect>,
}

pub(crate) fn physical_editor(scene: &OverlayScene, scale: f32) -> PhysicalEditor<'_> {
    PhysicalEditor {
        clip: scene.editor_clip.map(|clip| scale_rect(clip, scale)),
        underlays: scene.underlays.iter().map(|s| s.scaled(scale)).collect(),
        text: physical_text(&scene.clipped_text, scale),
        selected: physical_pairs(&scene.scissored_text, scale),
        overlays: scene
            .editor_overlays
            .iter()
            .map(|s| s.scaled(scale))
            .collect(),
    }
}

fn physical_icon_glyphs(entries: &[OverlayIconGlyph], scale: f32) -> Vec<IconGlyph<'_>> {
    entries
        .iter()
        .map(|entry| {
            let mut style = entry.style;
            style.size *= scale;
            IconGlyph::new(
                &entry.content,
                scale_rect(entry.visual_bounds, scale),
                style,
            )
        })
        .collect()
}

fn physical_rotated_icon_glyphs(
    entries: &[OverlayRotatedIconGlyph],
    scale: f32,
) -> Vec<IconGlyph<'_>> {
    entries
        .iter()
        .map(|entry| {
            let mut style = entry.glyph.style;
            style.size *= scale;
            IconGlyph::new(
                &entry.glyph.content,
                scale_rect(entry.glyph.visual_bounds, scale),
                style,
            )
            .rotated(entry.turns)
        })
        .collect()
}

/// Confined glyphs as bitmapless icons, which is the one layer the renderer scissors per entry.
fn physical_clipped_icon_glyphs(
    entries: &[(Rect, OverlayRotatedIconGlyph)],
    scale: f32,
) -> Vec<RenderIcon<'_>> {
    entries
        .iter()
        .map(|(clip, entry)| {
            let mut style = entry.glyph.style;
            style.size *= scale;
            let bounds = scale_rect(entry.glyph.visual_bounds, scale);
            RenderIcon {
                bitmap: None,
                pixels: None,
                bounds,
                clip: Some(scale_rect(*clip, scale)),
                fallback: IconGlyph::new(&entry.glyph.content, bounds, style).rotated(entry.turns),
            }
        })
        .collect()
}

pub(crate) fn physical_images(entries: &[OverlayImage], scale: f32) -> Vec<RenderImage<'_>> {
    entries
        .iter()
        .map(|image| RenderImage {
            source: &image.source,
            data: match image.pixels.as_deref() {
                Some(pixels) => crate::render::ImageData::Decoded(pixels),
                None => crate::render::ImageData::LocalPreview,
            },
            bounds: scale_rect(image.bounds, scale),
            corner_radius: image.corner_radius * scale,
            opacity: image.opacity,
            reveal: crate::render::ImageReveal::Whole,
            progress: 1.0,
        })
        .collect()
}

fn scale_rect(rect: Rect, scale: f32) -> Rect {
    Rect::new(
        rect.x * scale,
        rect.y * scale,
        rect.width * scale,
        rect.height * scale,
    )
}

fn icon_dimension(value: f32) -> u32 {
    if !value.is_finite() {
        return 1;
    }
    value.ceil().clamp(1.0, MAX_ICON_DIMENSION as f32) as u32
}

impl<F> Drop for OverlaySession<F> {
    fn drop(&mut self) {
        if let Some(deadline) = &self.exit_deadline {
            deadline.arm_teardown();
        }
        self.shutdown_icon_worker();
        // SAFETY: all proxies are owned by this client and destroyed once. What requests this queues
        // go nowhere if the connection is already gone.
        unsafe {
            self.renderer.take();
            self.destroy_clipboard(ClipboardSerialTransition::SeatLost);
            proxy_destroy(self.frame_callback.cast());
            proxy_destroy(self.unmap_callback.cast());
            proxy_destroy(self.fractional_scale.cast());
            proxy_destroy(self.viewport.cast());
            self.role.destroy_surface();
            proxy_destroy(self.surface.cast());
            proxy_destroy(self.cursor_shape_device.cast());
            proxy_destroy(self.focus_grab.cast());
            proxy_destroy(self.pointer.cast());
            proxy_destroy(self.keyboard.cast());
            for output in &self.outputs {
                proxy_destroy(output.proxy.cast());
            }
            proxy_destroy(self.seat.proxy().cast());
            proxy_destroy(self.data_device_manager.proxy().cast());
            proxy_destroy(self.cursor_shape_manager.release_raw());
            proxy_destroy(self.focus_grab_manager.release_raw());
            proxy_destroy(self.fractional_scale_manager.release_raw());
            proxy_destroy(self.viewporter.release_raw());
            self.role.release();
            proxy_destroy(self.compositor.proxy().cast());
            proxy_destroy(self.registry.cast());
            self.egl.shutdown();
            if !self.display.is_null() {
                wl_display_disconnect(self.display);
            }
        }
    }
}

unsafe fn app_from_data<F: OverlayFeature>(
    data: *mut c_void,
) -> Option<&'static mut OverlaySession<F>> {
    unsafe { data.cast::<OverlaySession<F>>().as_mut() }
}

unsafe extern "C" fn registry_global<F: OverlayFeature>(
    data: *mut c_void,
    registry: *mut wl_registry,
    name: u32,
    interface: *const c_char,
    version: u32,
) {
    let Some(app) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    if interface.is_null() {
        app.fail("the Wayland registry sent a null interface name");
        return;
    }
    let interface = unsafe { CStr::from_ptr(interface) }.to_bytes();
    // SAFETY: the registry is live and this is a global it is announcing.
    match unsafe { app.role.bind(registry, name, interface, version) } {
        Ok(false) => {}
        Ok(true) => return,
        Err(error) => return app.fail(error),
    }
    unsafe {
        if interface == b"wl_compositor" && !app.compositor.is_bound() {
            app.compositor.bind(
                registry_bind(
                    registry,
                    name,
                    c"wl_compositor".as_ptr(),
                    version.min(4),
                    &raw const wl_compositor_interface,
                )
                .cast(),
                name,
            );
            app.compositor_version = version.min(4);
        } else if interface == b"wl_seat" && !app.seat.is_bound() {
            app.seat.bind(
                registry_bind(
                    registry,
                    name,
                    c"wl_seat".as_ptr(),
                    version.min(5),
                    &raw const wl_seat_interface,
                )
                .cast(),
                name,
            );
            if !app.seat.is_bound()
                || add_listener(app.seat.proxy().cast(), &app.seat_listener, data).is_err()
            {
                app.fail("unable to register the wl_seat listener");
            } else {
                app.ensure_data_device(data);
            }
        } else if interface == b"wl_data_device_manager" && !app.data_device_manager.is_bound() {
            app.data_device_manager.bind(
                registry_bind(
                    registry,
                    name,
                    c"wl_data_device_manager".as_ptr(),
                    version.min(drag::DRAG_VERSION),
                    &raw const wl_data_device_manager_interface,
                )
                .cast(),
                name,
            );
            if app.data_device_manager.is_bound() {
                app.data_device_version = version.min(drag::DRAG_VERSION);
                app.ensure_data_device(data);
            } else {
                app.fail("unable to bind wl_data_device_manager");
            }
        } else if interface == b"wl_output" {
            let output: *mut wl_output = registry_bind(
                registry,
                name,
                c"wl_output".as_ptr(),
                version.min(4),
                &raw const wl_output_interface,
            )
            .cast();
            if output.is_null() || add_listener(output.cast(), &app.output_listener, data).is_err()
            {
                proxy_destroy(output.cast());
                app.fail("unable to register the wl_output listener");
            } else {
                app.outputs.push(Output {
                    name,
                    proxy: output,
                    scale: 1,
                    output_name: None,
                });
            }
        } else if interface == b"wp_viewporter" && !app.viewporter.is_bound() {
            app.viewporter.bind(
                registry_bind(
                    registry,
                    name,
                    c"wp_viewporter".as_ptr(),
                    version.min(1),
                    &raw const WP_VIEWPORTER_INTERFACE,
                )
                .cast(),
                name,
            );
            if app.viewporter.is_bound() {
                app.sync_fractional_surface(data);
                app.apply_buffer_scale();
            }
        } else if interface == b"wp_fractional_scale_manager_v1"
            && !app.fractional_scale_manager.is_bound()
        {
            app.fractional_scale_manager.bind(
                registry_bind(
                    registry,
                    name,
                    c"wp_fractional_scale_manager_v1".as_ptr(),
                    version.min(1),
                    &raw const WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
                )
                .cast(),
                name,
            );
            if app.fractional_scale_manager.is_bound() {
                app.sync_fractional_surface(data);
                app.apply_buffer_scale();
            }
        } else if interface == b"wp_cursor_shape_manager_v1" && !app.cursor_shape_manager.is_bound()
        {
            app.cursor_shape_manager.bind(
                registry_bind(
                    registry,
                    name,
                    c"wp_cursor_shape_manager_v1".as_ptr(),
                    version.min(1),
                    &raw const WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
                )
                .cast(),
                name,
            );
            if app.cursor_shape_manager.is_bound() {
                app.sync_cursor_shape_device();
            }
        } else if interface == b"hyprland_focus_grab_manager_v1"
            && !app.focus_grab_manager.is_bound()
        {
            app.focus_grab_manager.bind(
                registry_bind(
                    registry,
                    name,
                    c"hyprland_focus_grab_manager_v1".as_ptr(),
                    version.min(1),
                    &raw const HYPRLAND_FOCUS_GRAB_MANAGER_V1_INTERFACE,
                )
                .cast(),
                name,
            );
            if app.focus_grab_manager.is_bound() {
                app.grab_focus_for_panel();
            }
        }
    }
}

unsafe extern "C" fn registry_remove<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_registry,
    name: u32,
) {
    let Some(app) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    unsafe {
        if app.compositor.is(name) {
            app.destroy_surface();
            proxy_destroy(app.compositor.release_raw());
            app.fail("wl_compositor was removed");
        } else if app.role.is(name) {
            app.destroy_surface();
            app.role.release();
            app.fail(format!("{} was removed", app.role.protocol()));
        } else if app.seat.is(name) {
            app.destroy_clipboard(ClipboardSerialTransition::SeatLost);
            app.drag_lost();
            proxy_destroy(app.cursor_shape_device.cast());
            proxy_destroy(app.pointer.cast());
            proxy_destroy(app.keyboard.cast());
            proxy_destroy(app.seat.release_raw());
            app.pointer = ptr::null_mut();
            app.cursor_shape_device = ptr::null_mut();
            app.keyboard = ptr::null_mut();
            app.fail("wl_seat was removed");
        } else if app.data_device_manager.is(name) {
            app.destroy_clipboard(ClipboardSerialTransition::ManagerRemoved);
            app.drag_lost();
            proxy_destroy(app.data_device_manager.release_raw());
        } else if app.cursor_shape_manager.is(name) {
            proxy_destroy(app.cursor_shape_device.cast());
            app.cursor_shape_device = ptr::null_mut();
            proxy_destroy(app.cursor_shape_manager.release_raw());
        } else if app.focus_grab_manager.is(name) {
            focus_grab_destroy(app.focus_grab);
            app.focus_grab = ptr::null_mut();
            proxy_destroy(app.focus_grab_manager.release_raw());
        } else if app.viewporter.is(name) {
            app.release_fractional_scaling();
            proxy_destroy(app.viewporter.release_raw());
            app.apply_buffer_scale();
        } else if app.fractional_scale_manager.is(name) {
            app.release_fractional_scaling();
            proxy_destroy(app.fractional_scale_manager.release_raw());
            app.apply_buffer_scale();
        } else if let Some(index) = app.outputs.iter().position(|output| output.name == name) {
            let output = app.outputs.swap_remove(index);
            app.entered_outputs.retain(|entry| *entry != name);
            proxy_destroy(output.proxy.cast());
            app.apply_buffer_scale();
        }
    }
}

unsafe extern "C" fn layer_configure<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut zwlr_layer_surface_v1,
    serial: u32,
    width: u32,
    height: u32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        unsafe { app.configure(serial, width, height) };
    }
}

unsafe extern "C" fn layer_closed<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut zwlr_layer_surface_v1,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        app.running = false;
    }
}

/// The first half of a window configure: a size, in force only once the surface's own arrives.
unsafe extern "C" fn window_size_requested<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut xdg_toplevel,
    width: i32,
    height: i32,
    _: *mut c_void,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        app.role.request_size(width, height);
    }
}

unsafe extern "C" fn window_configured<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut xdg_surface,
    serial: u32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        let (width, height) = app.role.window_size((app.width, app.height));
        unsafe { app.configure(serial, width.unsigned_abs(), height.unsigned_abs()) };
    }
}

unsafe extern "C" fn window_closed<F: OverlayFeature>(data: *mut c_void, _: *mut xdg_toplevel) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        let effect = app.feature.close_requested();
        app.apply_effect(effect);
    }
}

unsafe extern "C" fn surface_enter<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_surface,
    output: *mut wl_output,
) {
    let Some(app) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    if let Some(name) = app
        .outputs
        .iter()
        .find(|entry| entry.proxy == output)
        .map(|entry| entry.name)
        && !app.entered_outputs.contains(&name)
    {
        app.entered_outputs.push(name);
    }
    unsafe { app.apply_buffer_scale() };
}

unsafe extern "C" fn surface_leave<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_surface,
    output: *mut wl_output,
) {
    let Some(app) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    if let Some(name) = app
        .outputs
        .iter()
        .find(|entry| entry.proxy == output)
        .map(|entry| entry.name)
    {
        app.entered_outputs.retain(|entry| *entry != name);
    }
    unsafe { app.apply_buffer_scale() };
}

unsafe extern "C" fn frame_done<F: OverlayFeature>(
    data: *mut c_void,
    callback: *mut wl_callback,
    _: u32,
) {
    let Some(app) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    unsafe { proxy_destroy(callback.cast()) };
    if app.frame_callback == callback {
        app.frame_callback = ptr::null_mut();
        app.pacing.accept_frame_completion();
        app.try_render();
    }
}

unsafe extern "C" fn unmap_done<F: OverlayFeature>(
    data: *mut c_void,
    callback: *mut wl_callback,
    _: u32,
) {
    let Some(app) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    unsafe { proxy_destroy(callback.cast()) };
    app.finish_background_unmap(callback);
}

unsafe extern "C" fn fractional_scale_preferred_scale<F: OverlayFeature>(
    data: *mut c_void,
    object: *mut wp_fractional_scale_v1,
    scale: u32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) }
        && app.fractional_scale == object
    {
        app.preferred_fractional_scale = scale.max(1);
        unsafe { app.apply_buffer_scale() };
    }
}

unsafe extern "C" fn seat_capabilities<F: OverlayFeature>(
    data: *mut c_void,
    seat: *mut wl_seat,
    capabilities: u32,
) {
    let Some(app) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    unsafe {
        if capabilities & WL_SEAT_CAPABILITY_POINTER != 0 && app.pointer.is_null() {
            app.pointer = seat_get_pointer(seat);
            if app.pointer.is_null()
                || add_listener(app.pointer.cast(), &app.pointer_listener, data).is_err()
            {
                app.fail("unable to register the wl_pointer listener");
            } else {
                app.sync_cursor_shape_device();
            }
        } else if capabilities & WL_SEAT_CAPABILITY_POINTER == 0 && !app.pointer.is_null() {
            app.pointer_axis.reset();
            app.destroy_cursor_shape_device();
            proxy_destroy(app.pointer.cast());
            app.pointer = ptr::null_mut();
            app.clipboard
                .transition_serial(ClipboardSerialTransition::CapabilityLost);
            let event = app.input.pointer_leave();
            app.handle_input(event);
        }
        if capabilities & WL_SEAT_CAPABILITY_KEYBOARD != 0 && app.keyboard.is_null() {
            app.keyboard = seat_get_keyboard(seat);
            if app.keyboard.is_null()
                || add_listener(app.keyboard.cast(), &app.keyboard_listener, data).is_err()
            {
                app.fail("unable to register the wl_keyboard listener");
            } else if let Err(error) = app.input.acquire_keyboard() {
                app.fail(error);
            }
        } else if capabilities & WL_SEAT_CAPABILITY_KEYBOARD == 0 && !app.keyboard.is_null() {
            proxy_destroy(app.keyboard.cast());
            app.keyboard = ptr::null_mut();
            if let Some(event) = app.input.release_keyboard() {
                app.handle_input(event);
            }
            app.clipboard
                .transition_serial(ClipboardSerialTransition::CapabilityLost);
        }
    }
}

unsafe extern "C" fn seat_name(_: *mut c_void, _: *mut wl_seat, _: *const c_char) {}

unsafe extern "C" fn pointer_enter<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    surface: *mut wl_surface,
    x: i32,
    y: i32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) }
        && surface == app.surface
    {
        app.pointer_axis.reset();
        // The cursor-shape protocol requires the latest *enter* serial specifically; never a
        // later button or axis serial. This is the only place that ever writes it.
        app.pointer_serial = serial;
        let event = app.input.pointer_enter(x >> 8, y >> 8);
        app.handle_input(event);
        unsafe { app.announce_cursor_shape() };
    }
}
/// The compositor reports that the active modal grab was cleared. An outside press is the usual
/// cause, but the protocol also permits another compositor action to replace the grab.
unsafe extern "C" fn focus_grab_cleared<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut hyprland_focus_grab_v1,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        // A cleared event already queued when we released the grab belongs to the intentional
        // hide. Only an interactive surface interprets losing its grab as dismissal.
        if !matches!(
            app.mapping,
            SurfaceMapping::Unmapping | SurfaceMapping::AwaitingRemapConfigure
        ) {
            app.apply_effect(OverlayEffect::Dismiss);
        }
    }
}
unsafe extern "C" fn pointer_leave<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        app.pointer_axis.reset();
        let event = app.input.pointer_leave();
        app.handle_input(event);
        // Nothing is under the pointer anywhere once it has left this surface. The shape itself
        // is moot — whatever surface it enters next belongs to a different client's cursor
        // requests — but the bookkeeping still needs resetting so a later re-entry is not
        // mistaken for no change.
        app.cursor_hovering = None;
    }
}
unsafe extern "C" fn pointer_motion<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    x: i32,
    y: i32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        let event = app.input.pointer_motion(x >> 8, y >> 8);
        app.handle_input(event);
        unsafe { app.sync_cursor_shape() };
    }
}
unsafe extern "C" fn pointer_button<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    time_millis: u32,
    button: u32,
    state: u32,
) {
    // Every button is delivered, named; what a button means is the feature's decision. Most
    // features act only on the left one, but a menu's outside press closes it whichever button
    // made it, and filtering here would take that choice away.
    let button = match button {
        BTN_LEFT => PointerButton::Left,
        BTN_RIGHT => PointerButton::Right,
        BTN_MIDDLE => PointerButton::Middle,
        BTN_SIDE | BTN_BACK => PointerButton::Back,
        BTN_EXTRA | BTN_FORWARD => PointerButton::Forward,
        _ => PointerButton::Other,
    };
    if let Some(app) = unsafe { app_from_data::<F>(data) }
        && let Some(event) = app.input.pointer_button(
            serial,
            time_millis,
            button,
            state == WL_POINTER_BUTTON_STATE_PRESSED,
        )
    {
        app.handle_input(event);
    }
}
unsafe extern "C" fn pointer_axis<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    axis: u32,
    value: i32,
) {
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL
        && let Some(app) = unsafe { app_from_data::<F>(data) }
    {
        app.pointer_axis.accumulate(value);
    }
}
unsafe extern "C" fn pointer_frame<F: OverlayFeature>(data: *mut c_void, _: *mut wl_pointer) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        let rows = app.pointer_axis.frame(app.started.elapsed());
        if rows != 0 {
            app.handle_input(app.input.pointer_scroll(rows));
            if let Some((x, y)) = app.input.pointer_position() {
                app.handle_input(SessionInputEvent::PointerMoved { x, y });
            }
            unsafe { app.sync_cursor_shape() };
        }
    }
}
/// What the compositor says is about to scroll, which is the difference between fifteen units
/// meaning a wheel detent and fifteen units meaning fifteen pixels of finger.
///
/// It arrives before the batch it describes, and this used to throw it away — on both surfaces.
/// The one device whose numbers needed it was therefore the one device read as if it were the
/// other.
unsafe extern "C" fn pointer_axis_source<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_pointer,
    source: u32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        app.pointer_axis.source(AxisSource::from_wayland(source));
    }
}
unsafe extern "C" fn pointer_axis_stop<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    axis: u32,
) {
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL
        && let Some(app) = unsafe { app_from_data::<F>(data) }
    {
        // Noted, not acted on: a finger pausing is not a scroll, and what it gathered belongs to
        // whatever arrives next. Taking a step here is what made a slow swipe do nothing at all,
        // so this callback ends the gesture and dispatches nothing.
        app.pointer_axis.end_gesture();
    }
}
unsafe extern "C" fn pointer_axis_discrete<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_pointer,
    axis: u32,
    discrete: i32,
) {
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL
        && let Some(app) = unsafe { app_from_data::<F>(data) }
    {
        app.pointer_axis.discrete(discrete);
    }
}

unsafe extern "C" fn keyboard_keymap<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_keyboard,
    format: u32,
    fd: i32,
    size: u32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        if let Err(error) = app.input.install_keymap(format, fd, size) {
            app.fail(error);
        }
    } else {
        crate::platform::xkb::Keyboard::close_keymap_fd(fd);
    }
}
unsafe extern "C" fn keyboard_enter<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_keyboard,
    serial: u32,
    surface: *mut wl_surface,
    _: *mut c_void,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) }
        && let Some(event) = app.input.keyboard_enter(surface == app.surface, serial)
    {
        app.handle_input(event);
    }
}
unsafe extern "C" fn keyboard_leave<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) }
        && let Some(event) = app.input.keyboard_leave()
    {
        app.handle_input(event);
    }
}
unsafe extern "C" fn keyboard_key<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_keyboard,
    serial: u32,
    _: u32,
    key: u32,
    state: u32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) }
        && let Some(event) =
            app.input
                .keyboard_key(serial, key, state == WL_KEYBOARD_KEY_STATE_PRESSED)
    {
        app.handle_input(event);
    }
}
unsafe extern "C" fn keyboard_modifiers<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    depressed: u32,
    latched: u32,
    locked: u32,
    group: u32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        app.input
            .keyboard_modifiers(depressed, latched, locked, group);
    }
}
unsafe extern "C" fn keyboard_repeat_info<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_keyboard,
    rate: i32,
    delay: i32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        app.input.keyboard_repeat_info(rate, delay);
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
unsafe extern "C" fn output_mode(
    _: *mut c_void,
    _: *mut wl_output,
    _: u32,
    _: i32,
    _: i32,
    _: i32,
) {
}
unsafe extern "C" fn output_done(_: *mut c_void, _: *mut wl_output) {}
unsafe extern "C" fn output_scale<F: OverlayFeature>(
    data: *mut c_void,
    output: *mut wl_output,
    scale: i32,
) {
    if let Some(app) = unsafe { app_from_data::<F>(data) } {
        if let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output) {
            entry.scale = scale.max(1);
        }
        unsafe { app.apply_buffer_scale() };
    }
}
unsafe extern "C" fn output_name<F: OverlayFeature>(
    data: *mut c_void,
    output: *mut wl_output,
    name: *const c_char,
) {
    let Some(app) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    if name.is_null() {
        return;
    }
    // SAFETY: Wayland owns this NUL-terminated event string for the callback duration.
    let Ok(name) = (unsafe { CStr::from_ptr(name) }).to_str() else {
        return;
    };
    if let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output) {
        entry.output_name = Some(name.into());
    }
}
unsafe extern "C" fn output_description(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}

unsafe extern "C" fn data_device_offer<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_data_device,
    offer: *mut wl_data_offer,
) {
    let Some(session) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    if offer.is_null()
        || unsafe { add_listener(offer.cast(), &session.data_offer_listener, data) }.is_err()
    {
        unsafe { data_offer_destroy(offer) };
        return;
    }
    session.clipboard_offers.push(ClipboardOffer {
        proxy: offer,
        formats: OfferedFormats::default(),
        source_actions: 0,
        action: 0,
    });
}

unsafe extern "C" fn data_offer_mime<F: OverlayFeature>(
    data: *mut c_void,
    offer: *mut wl_data_offer,
    mime: *const c_char,
) {
    let Some(session) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    if mime.is_null() {
        return;
    }
    // SAFETY: Wayland owns this NUL-terminated event string for the callback duration.
    let mime = unsafe { CStr::from_ptr(mime) };
    if let Some(entry) = session
        .clipboard_offers
        .iter_mut()
        .find(|entry| entry.proxy == offer)
    {
        entry.formats.add(mime);
    }
}

unsafe extern "C" fn data_device_selection<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_data_device,
    offer: *mut wl_data_offer,
) {
    let Some(session) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    let old = std::mem::replace(&mut session.selection_offer, offer);
    session.clipboard_changed();
    if old != offer && old != session.drag.offer {
        session.destroy_offer(old);
    }
}

unsafe extern "C" fn data_source_target(_: *mut c_void, _: *mut wl_data_source, _: *const c_char) {}

unsafe extern "C" fn data_source_send<F: OverlayFeature>(
    data: *mut c_void,
    source: *mut wl_data_source,
    mime: *const c_char,
    fd: i32,
) {
    if fd < 0 {
        return;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let Some(session) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    if mime.is_null() {
        return;
    }
    // SAFETY: Wayland owns this NUL-terminated event string for the callback duration.
    let mime = unsafe { CStr::from_ptr(mime) };
    let Some(bytes) = session
        .clipboard_source
        .iter()
        .chain(session.retired_clipboard_sources.iter())
        .chain(session.drag.source.iter())
        .find(|entry| entry.proxy == source)
        .and_then(|entry| entry.content.get(mime).cloned())
    else {
        return;
    };
    if !can_start_clipboard_write(session.clipboard_writes.len()) {
        return;
    }
    if let Ok(write) = ClipboardWrite::new(fd, bytes) {
        session.clipboard_writes.push(write);
    }
}

unsafe extern "C" fn data_source_cancelled<F: OverlayFeature>(
    data: *mut c_void,
    source: *mut wl_data_source,
) {
    let Some(session) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    if session.end_drag_source(source) {
        return;
    }
    let source = session.take_cancelled_clipboard_source(source);
    if let Some(source) = source {
        unsafe { data_source_destroy(source.proxy) };
        if source.offered {
            session.clipboard_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn final_deadline_outlives_the_overlay_feature_destructor() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "runtime::overlay::session::tests::blocked_feature_teardown_fixture",
                "--nocapture",
            ])
            .env("RHYVEN_OVERLAY_SHUTDOWN_FIXTURE", "1");
        let status = crate::platform::process::status_until(
            command,
            std::time::Instant::now() + Duration::from_secs(10),
        )
        .unwrap()
        .expect("overlay teardown did not exit");
        assert_eq!(status.code(), Some(70));
    }

    #[test]
    fn blocked_feature_teardown_fixture() {
        if std::env::var_os("RHYVEN_OVERLAY_SHUTDOWN_FIXTURE").is_none() {
            return;
        }
        struct BlockedFeature;
        impl OverlayFeature for BlockedFeature {
            fn panel_bounds(&self, width: i32, height: i32) -> Rect {
                Rect::new(0.0, 0.0, width as f32, height as f32)
            }
            fn resized(&mut self, _: i32, _: i32) {}
            fn handle_input(&mut self, _: SessionInputEvent) -> OverlayEffect {
                OverlayEffect::None
            }
            fn scene(&self, _: i32, _: i32, _: bool) -> OverlayScene {
                OverlayScene::default()
            }
        }
        impl Drop for BlockedFeature {
            fn drop(&mut self) {
                loop {
                    std::thread::park();
                }
            }
        }
        // No compositor connection or service is opened by this fixture.
        let mut session = OverlaySession::with_optional_control(BlockedFeature, None);
        session.exit_deadline = Some(crate::platform::shutdown::ExitDeadline::new().unwrap());
        drop(session);
        panic!("blocked feature unexpectedly finished");
    }

    use super::super::registry::Bound;
    use super::{
        CLIPBOARD_LIMIT, CONTENT_LIMIT, ClipboardContent, ClipboardOffer, ClipboardRead,
        ClipboardSerialTransition, ClipboardSource, ClipboardTransfer, OfferedFormats,
        OverlayClipboardCompletion, OverlayEffect, OverlayFeature, OverlayIconGlyph,
        OverlayRotatedIconGlyph, OverlayScene, OverlaySession, OverlayText, SurfaceMapping,
        TransferKind, bounded_deadline, icon_dimension, physical_images,
        physical_rotated_icon_glyphs, physical_text, registry_remove,
    };
    use crate::{
        runtime::overlay::{OverlayImage, PointerButton, SessionInputEvent},
        shared::ui::{Color, FontStack, Rect, TextStyle},
    };
    use std::ffi::{CStr, c_void};
    use std::os::fd::IntoRawFd;
    use std::ptr;
    use std::time::Duration;

    #[test]
    fn physical_text_preserves_multiline_constraints() {
        use crate::shared::ui::{TextAlignment, TextConstraint, TextOverflow};

        let entries = [OverlayText {
            content: "line one\nline two\nline three".into(),
            baseline: (10.0, 20.0),
            style: TextStyle::new(FontStack::UI, 14.0, Color::TRANSPARENT),
            constraint: Some(TextConstraint {
                maximum_width: 200.0,
                maximum_lines: 12,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
            tints: Vec::new(),
        }];
        let physical = physical_text(&entries, 2.0);
        let constraint = physical[0].constraint.expect("constraint preserved");
        assert_eq!(constraint.maximum_width, 400.0);
        assert_eq!(constraint.maximum_lines, 12);
        assert_eq!(physical[0].style.size, 28.0);
    }

    #[test]
    fn physical_rotated_icon_glyph_scaling_preserves_turns() {
        let glyph = OverlayIconGlyph {
            content: "x".into(),
            visual_bounds: Rect::new(1.0, 2.0, 3.0, 4.0),
            style: TextStyle::new(FontStack::UI, 5.0, Color::TRANSPARENT),
        };
        let entry = OverlayRotatedIconGlyph::new(glyph, 0.25);
        let entries = [entry];
        let physical = physical_rotated_icon_glyphs(&entries, 2.0);
        assert_eq!(physical[0].rotation, 0.25);
        assert_eq!(physical[0].visual_bounds, Rect::new(2.0, 4.0, 6.0, 8.0));
        assert_eq!(physical[0].style.size, 10.0);
    }

    #[test]
    fn a_feature_timeout_only_ever_shortens_the_wait() {
        // A feature naming a ceiling on how long its own sources may go unserviced must not be
        // able to sleep through an input deadline that is already closer — a held key repeating
        // has to keep repeating while a bus connection sits idle.
        // The session times against its own monotonic clock, not the wall.
        let now = Duration::from_secs(9);
        let deadline = now + Duration::from_millis(50);

        assert_eq!(bounded_deadline(deadline, now, None), deadline);
        assert_eq!(
            bounded_deadline(deadline, now, Some(Duration::from_millis(10))),
            now + Duration::from_millis(10)
        );
        assert_eq!(
            bounded_deadline(deadline, now, Some(Duration::from_secs(30))),
            deadline
        );
    }

    #[test]
    fn a_feature_asking_for_nothing_is_watched_for_nothing() {
        // The default must stay empty: every existing overlay relies on it, and one that grew a
        // descriptor by accident would be polled on a source nobody reads.
        let requested = super::FeatureSources::default();

        assert!(requested.fds.is_empty());
        assert!(requested.timeout.is_none());
    }

    #[derive(Default)]
    struct Feature {
        paste_generation: u64,
        size: (i32, i32),
        unmap_completions: usize,
        scrolls: Vec<i32>,
        inputs: Vec<SessionInputEvent>,
        panel: Option<Rect>,
        non_modal: bool,
        background_active: bool,
        fetched: Vec<Option<Vec<u8>>>,
        /// Whether the clipboard was still this feature's, and held files, at each change.
        changes: Vec<(bool, bool)>,
        dropped: Vec<Option<Vec<u8>>>,
        /// How often a drag was said to have left, and one of its own to be over.
        left: usize,
        ended: usize,
    }

    impl OverlayFeature for Feature {
        fn clipboard_completed(&mut self, completion: OverlayClipboardCompletion) -> OverlayEffect {
            match completion {
                OverlayClipboardCompletion::Fetched(bytes) => self.fetched.push(bytes),
                OverlayClipboardCompletion::Dropped(bytes) => self.dropped.push(bytes),
                _ => {}
            }
            OverlayEffect::None
        }

        fn drag_left(&mut self) -> OverlayEffect {
            self.left += 1;
            OverlayEffect::None
        }

        fn drag_ended(&mut self) -> OverlayEffect {
            self.ended += 1;
            OverlayEffect::None
        }

        fn clipboard_changed(
            &mut self,
            ours: bool,
            holds: &dyn Fn(&CStr) -> bool,
        ) -> OverlayEffect {
            self.changes.push((ours, holds(c"text/uri-list")));
            OverlayEffect::None
        }

        fn paste_generation(&self) -> u64 {
            self.paste_generation
        }

        fn resized(&mut self, width: i32, height: i32) {
            self.size = (width, height);
        }

        fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
            self.inputs.push(event.clone());
            match event {
                SessionInputEvent::PointerPressed { .. } => OverlayEffect::Redraw,
                SessionInputEvent::Key { .. } => OverlayEffect::Dismiss,
                SessionInputEvent::PointerScrolled { rows } => {
                    self.scrolls.push(rows);
                    OverlayEffect::None
                }
                _ => OverlayEffect::None,
            }
        }

        fn scene(&self, _: i32, _: i32, _: bool) -> OverlayScene {
            OverlayScene::default()
        }

        fn panel_bounds(&self, width: i32, height: i32) -> Rect {
            self.panel
                .unwrap_or_else(|| Rect::new(0.0, 0.0, width as f32, height as f32))
        }

        fn is_modal(&self) -> bool {
            !self.non_modal
        }

        fn overlay_unmapped(&mut self) -> OverlayEffect {
            self.unmap_completions += 1;
            OverlayEffect::None
        }

        fn background_active(&self) -> bool {
            self.background_active
        }
    }

    #[test]
    fn coupled_discrete_and_continuous_axis_events_reach_an_overlay_once() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        let data = (&mut session as *mut OverlaySession<Feature>).cast();

        // SAFETY: every callback receives the live test session and null, unused proxy values.
        unsafe {
            // The axis is given as the number that comes down the wire rather than as the
            // constant naming it, so this checks the constant too: passing the symbol to the
            // handler that compares against the same symbol agrees with itself whatever the
            // value is.
            const VERTICAL_SCROLL: u32 = 0;
            super::pointer_axis_discrete::<Feature>(data, ptr::null_mut(), VERTICAL_SCROLL, 3);
            super::pointer_axis::<Feature>(data, ptr::null_mut(), 0, VERTICAL_SCROLL, 15 * 256);
            super::pointer_frame::<Feature>(data, ptr::null_mut());
        }

        assert_eq!(session.feature.scrolls, vec![3]);
    }

    #[test]
    fn feature_effects_only_request_session_owned_lifecycle_changes() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.apply_effect(OverlayEffect::Redraw);
        assert!(session.pacing.can_render(1, 1));
        assert!(session.running);
        session.apply_effect(OverlayEffect::Dismiss);
        assert!(!session.running);
    }

    #[test]
    fn modal_panel_redraws_release_each_input_region() {
        let mut peer = crate::platform::wayland::frame_fixture::FramePeer::new();
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        // The session owns these proxies and drops before the peer disconnects.
        session
            .compositor
            .bind(std::mem::take(&mut peer.compositor), 1);
        session.surface = std::mem::take(&mut peer.surface);

        session.feature.panel = Some(Rect::new(10.0, 20.0, 100.0, 80.0));
        session.apply_panel_input_region();
        session.feature.panel = Some(Rect::new(12.0, 25.0, 140.0, 90.0));
        session.apply_panel_input_region();
        assert_eq!(peer.read_input_region(), [[10, 20, 100, 80]]);
        assert_eq!(peer.read_input_region(), [[12, 25, 140, 90]]);
        peer.collect();
    }

    #[test]
    fn a_grabbed_press_outside_the_panel_dismisses_at_the_session_boundary() {
        let panel = Rect::new(100.0, 100.0, 200.0, 200.0);
        let mut session = OverlaySession::with_optional_control(
            Feature {
                panel: Some(panel),
                ..Feature::default()
            },
            None,
        );
        session.width = 800;
        session.height = 600;

        // Hyprland keeps the grabbed surface focused while the pointer crosses its input-region
        // boundary, so Rhyven receives this motion and then the button with the same coordinates.
        let motion = session.input.pointer_motion(10, 10);
        session.handle_input(motion);
        let press = session
            .input
            .pointer_button(7, 11, PointerButton::Left, true)
            .expect("the grabbed pointer remains focused");
        session.handle_input(press);

        assert!(!session.running);
        assert!(
            !session
                .feature
                .inputs
                .iter()
                .any(|event| matches!(event, SessionInputEvent::PointerPressed { .. })),
            "outside-modal policy belongs to the session, not the feature"
        );
    }

    #[test]
    fn the_panel_input_rect_corner_is_not_an_outside_press() {
        let panel = Rect::new(100.0, 100.0, 200.0, 200.0);
        let mut session = OverlaySession::with_optional_control(
            Feature {
                panel: Some(panel),
                ..Feature::default()
            },
            None,
        );
        session.width = 800;
        session.height = 600;

        let motion = session.input.pointer_motion(100, 100);
        session.handle_input(motion);
        let press = session
            .input
            .pointer_button(7, 11, PointerButton::Left, true)
            .expect("the pointer is focused");
        session.handle_input(press);

        assert!(session.running);
        assert!(session.feature.inputs.iter().any(|event| matches!(
            event,
            SessionInputEvent::PointerPressed { x: 100, y: 100, .. }
        )));
    }

    #[test]
    fn a_non_modal_keeps_its_full_surface_outside_press() {
        let mut session = OverlaySession::with_optional_control(
            Feature {
                panel: Some(Rect::new(100.0, 100.0, 200.0, 200.0)),
                non_modal: true,
                ..Feature::default()
            },
            None,
        );
        session.width = 800;
        session.height = 600;

        session.handle_input(SessionInputEvent::PointerPressed {
            serial: 7,
            time_millis: 11,
            x: 10,
            y: 10,
            button: PointerButton::Left,
        });

        assert!(session.running);
        assert!(
            session
                .feature
                .inputs
                .iter()
                .any(|event| matches!(event, SessionInputEvent::PointerPressed { .. }))
        );
    }

    #[test]
    fn focus_grab_clear_dismisses_the_session() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        let data = (&mut session as *mut OverlaySession<Feature>).cast();

        // SAFETY: the callback receives the live test session and does not use the null proxy.
        unsafe { super::focus_grab_cleared::<Feature>(data, ptr::null_mut()) };

        assert!(!session.running);
    }

    #[test]
    fn background_work_starts_only_after_its_unmap_callback() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.complete_background_unmap();
        assert_eq!(session.feature.unmap_completions, 0);
        session.mapping.begin_unmap();
        session.finish_background_unmap(ptr::null_mut());
        assert_eq!(session.feature.unmap_completions, 0);
        session.complete_background_unmap();
        assert_eq!(session.feature.unmap_completions, 1);
        assert!(session.unmap_callback.is_null());
    }

    #[test]
    fn intentional_unmap_clear_keeps_the_session_alive_through_one_launch() {
        let mut session = OverlaySession::with_optional_control(
            Feature {
                background_active: true,
                ..Feature::default()
            },
            None,
        );
        session.mapping = SurfaceMapping::Mapped;
        // The production transition immediately before the committed NULL attach.
        session.mapping.begin_unmap();
        let data = (&mut session as *mut OverlaySession<Feature>).cast();

        // SAFETY: the session is live; the cleared callback does not use its proxy argument.
        unsafe { super::focus_grab_cleared::<Feature>(data, ptr::null_mut()) };
        assert!(session.running, "intentional unmap is not cancellation");
        assert_eq!(session.feature.unmap_completions, 0);
        session.complete_background_unmap();
        assert_eq!(session.feature.unmap_completions, 1);
        assert!(
            session.running,
            "the session must own the unfinished action"
        );
        // SAFETY: the same live session and unused proxy argument, now after sync.done.
        unsafe { super::focus_grab_cleared::<Feature>(data, ptr::null_mut()) };
        assert!(session.running);
        assert!(session.feature.background_active());
        session.complete_background_unmap();
        assert_eq!(session.feature.unmap_completions, 1);
    }

    #[test]
    fn genuine_grab_clear_still_dismisses_an_interactive_overlay() {
        let mut session = OverlaySession::with_optional_control(
            Feature {
                background_active: true,
                ..Feature::default()
            },
            None,
        );
        session.mapping = SurfaceMapping::Mapped;
        // Even staged work is not permission to ignore a clear before intentional hiding.
        let data = (&mut session as *mut OverlaySession<Feature>).cast();
        // SAFETY: the session is live and the proxy argument is unused.
        unsafe { super::focus_grab_cleared::<Feature>(data, ptr::null_mut()) };
        assert!(!session.running);
        assert_eq!(session.feature.unmap_completions, 0);
    }

    #[test]
    fn cancellation_before_unmap_sync_never_launches_background_work() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.mapping.begin_unmap();
        session.apply_effect(OverlayEffect::Dismiss);
        session.complete_background_unmap();
        assert!(!session.running);
        assert_eq!(session.feature.unmap_completions, 0);
    }

    #[test]
    fn failed_unmap_never_launches_background_work_on_late_completion() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.mapping.begin_unmap();
        session.fail("unable to synchronize the overlay unmap with the compositor");
        session.complete_background_unmap();
        assert!(!session.running);
        assert_eq!(session.feature.unmap_completions, 0);
    }

    #[test]
    fn closed_layer_before_unmap_sync_never_launches_background_work() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.mapping.begin_unmap();
        let data = (&mut session as *mut OverlaySession<Feature>).cast();
        // SAFETY: the session is live and the layer proxy argument is unused.
        unsafe { super::layer_closed::<Feature>(data, ptr::null_mut()) };
        session.complete_background_unmap();
        assert!(!session.running);
        assert_eq!(session.feature.unmap_completions, 0);
    }

    #[test]
    fn control_shutdown_before_unmap_sync_never_launches_background_work() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.mapping.begin_unmap();
        session.control_shutdown_response = Some(super::ControlResponse::Handoff);
        session.complete_background_unmap();
        assert_eq!(session.feature.unmap_completions, 0);
        assert_eq!(session.mapping, SurfaceMapping::AwaitingRemapConfigure);
    }

    #[test]
    fn absent_display_fails_unmap_without_launching_work() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        // SAFETY: absent display/surface are rejected before any Wayland operation.
        unsafe { session.begin_background_unmap() };
        session.finish_background_unmap(ptr::null_mut());
        session.complete_background_unmap();
        assert!(!session.running);
        assert!(session.failure.is_some());
        assert_eq!(session.feature.unmap_completions, 0);
    }

    #[test]
    fn unmap_configure_does_not_authorize_rendering_before_sync() {
        let mut mapping = SurfaceMapping::Mapped;
        mapping.begin_unmap();

        assert!(!mapping.acknowledge_configure());
        assert!(!mapping.can_attach_buffer(false));

        mapping.finish_unmap();
        assert!(!mapping.can_attach_buffer(false));

        assert!(mapping.acknowledge_configure());
        assert!(mapping.can_attach_buffer(false));
        assert!(!mapping.can_attach_buffer(true));
    }

    #[test]
    fn remap_waits_for_configure_when_sync_arrives_first() {
        let mut mapping = SurfaceMapping::Mapped;
        mapping.begin_unmap();

        mapping.finish_unmap();
        assert!(!mapping.can_attach_buffer(false));

        assert!(mapping.acknowledge_configure());
        assert!(mapping.can_attach_buffer(false));
    }

    #[test]
    fn physical_images_scale_the_propagated_corner_radius() {
        let source = [
            OverlayImage::new("preview.png", Rect::new(1.0, 2.0, 30.0, 40.0))
                .with_corner_radius(6.0),
        ];
        let images = physical_images(&source[..], 2.0);

        assert_eq!(images[0].bounds, Rect::new(2.0, 4.0, 60.0, 80.0));
        assert_eq!(images[0].corner_radius, 12.0);
    }

    #[test]
    fn physical_text_scales_the_run_and_leaves_its_tinted_ranges_where_they_are() {
        let tint = crate::shared::ui::Tint {
            start: 2,
            end: 5,
            color: crate::shared::ui::Color::srgb8(0xcb, 0xa6, 0xf7),
        };
        let mut source = OverlayText::new(
            "a tinted run",
            (10.0, 20.0),
            TextStyle::new(
                crate::shared::ui::FontStack::UI,
                16.0,
                Color::srgb8(0xff, 0xff, 0xff),
            ),
        );
        source.tints = vec![tint];

        let runs = physical_text(std::slice::from_ref(&source), 2.0);

        // The run doubles; the ranges do not. They are offsets into bytes, and no amount of
        // scaling moves a byte — a tint that scaled with the size would colour the wrong word.
        assert_eq!(runs[0].baseline, (20.0, 40.0));
        assert_eq!(runs[0].style.size, 32.0);
        assert_eq!(runs[0].tints, [tint]);
    }

    #[test]
    fn icon_dimension_sanitizes_non_finite_and_oversized_physical_sizes() {
        assert_eq!(icon_dimension(-1.0), 1);
        assert_eq!(icon_dimension(f32::NAN), 1);
        assert_eq!(icon_dimension(f32::INFINITY), 1);
        assert_eq!(icon_dimension(48.1), 49);
        assert_eq!(icon_dimension(10_000.0), 512);
    }

    #[test]
    fn focus_loss_discards_the_selection_serial() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.handle_input(SessionInputEvent::KeyboardFocused { serial: 17 });
        assert_eq!(session.clipboard.selection_serial(), Some(17));

        let (read, _write) = ClipboardRead::new(CLIPBOARD_LIMIT).unwrap();
        session.clipboard_read = Some(ClipboardTransfer {
            generation: session.feature.paste_generation(),
            read,
            kind: TransferKind::Text,
        });
        session.handle_input(SessionInputEvent::KeyboardUnfocused);
        assert_eq!(session.clipboard.selection_serial(), None);
        assert!(session.clipboard_read.is_none());
    }

    #[test]
    fn changing_fields_cancels_an_unfinished_paste_even_before_the_writer_responds() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        let (read, _write) = ClipboardRead::new(CLIPBOARD_LIMIT).unwrap();
        session.clipboard_read = Some(ClipboardTransfer {
            generation: session.feature.paste_generation(),
            read,
            kind: TransferKind::Text,
        });
        session.apply_effect(OverlayEffect::None);
        assert!(session.clipboard_read.is_some());
        session.feature.paste_generation += 1;
        session.apply_effect(OverlayEffect::None);
        assert!(session.clipboard_read.is_none());
    }

    #[test]
    fn clipboard_teardown_clears_bookkeeping_idempotently() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session
            .clipboard
            .transition_serial(ClipboardSerialTransition::Authorized(17));
        session.clipboard_source = Some(ClipboardSource {
            proxy: ptr::null_mut(),
            content: ClipboardContent::default().with_text(*b"active"),
            offered: false,
        });
        session.retired_clipboard_sources.push(ClipboardSource {
            proxy: ptr::null_mut(),
            content: ClipboardContent::default().with_text(*b"retired"),
            offered: false,
        });
        session.clipboard_offers.push(ClipboardOffer {
            proxy: ptr::null_mut(),
            formats: OfferedFormats::default(),
            source_actions: 0,
            action: 0,
        });

        // SAFETY: this test gives teardown only null proxy values, which `proxy_destroy` ignores.
        unsafe { session.destroy_clipboard(ClipboardSerialTransition::ManagerRemoved) };
        assert!(session.clipboard_source.is_none());
        assert!(session.retired_clipboard_sources.is_empty());
        assert!(session.clipboard_offers.is_empty());
        assert!(session.selection_offer.is_null());
        assert!(session.drag.offer.is_null());
        assert!(session.data_device.is_null());
        assert_eq!(session.clipboard.selection_serial(), None);

        // SAFETY: the first teardown left only null proxy values behind.
        unsafe { session.destroy_clipboard(ClipboardSerialTransition::ManagerRemoved) };
        assert!(session.clipboard_source.is_none());
        assert!(session.clipboard_offers.is_empty());
    }

    #[test]
    fn data_device_manager_removal_tears_down_clipboard_state() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.data_device_manager = Bound::claimed(29);
        session
            .clipboard
            .transition_serial(ClipboardSerialTransition::Authorized(17));
        session.clipboard_source = Some(ClipboardSource {
            proxy: ptr::null_mut(),
            content: ClipboardContent::default().with_text(*b"active"),
            offered: false,
        });

        // SAFETY: this invokes the callback with a valid session pointer and no Wayland proxies.
        unsafe {
            registry_remove::<Feature>(
                (&mut session as *mut OverlaySession<Feature>).cast(),
                ptr::null_mut(),
                29,
            )
        };

        assert!(!session.data_device_manager.is_bound());
        assert!(
            !session.data_device_manager.is(29),
            "the name goes with the proxy, so a reused one cannot match this global again"
        );
        assert!(session.clipboard_source.is_none());
        assert_eq!(session.clipboard.selection_serial(), None);
    }

    #[test]
    fn losing_either_half_of_fractional_scaling_releases_both_of_its_children() {
        // It takes two protocols to scale fractionally, and each contributes one child: the
        // viewporter a viewport, the scale manager a fractional scale. Losing either ends the
        // arrangement, so both children go and the manager still standing is left alone — its
        // child would be useless without the partner that just left.
        for removed in [41_u32, 42] {
            let mut session = OverlaySession::with_optional_control(Feature::default(), None);
            session.viewporter = Bound::claimed(41);
            session.fractional_scale_manager = Bound::claimed(42);

            // SAFETY: this invokes the callback with a valid session pointer; both children are
            // null, which `proxy_destroy` ignores.
            unsafe {
                registry_remove::<Feature>(
                    (&mut session as *mut OverlaySession<Feature>).cast(),
                    ptr::null_mut(),
                    removed,
                )
            };

            assert!(session.viewport.is_null(), "removed {removed}");
            assert!(session.fractional_scale.is_null(), "removed {removed}");
            // Only the manager that was actually removed is released. The branches used to reach
            // across and take down the other one's child instead of their own.
            // The name goes with the proxy, so a reused one cannot match this global again.
            let (viewporter, manager) = (
                session.viewporter.is(41),
                session.fractional_scale_manager.is(42),
            );
            let (gone, standing) = if removed == 41 {
                (viewporter, manager)
            } else {
                (manager, viewporter)
            };
            assert!(
                !gone,
                "the removed manager still answers to its name: {removed}"
            );
            assert!(
                standing,
                "the surviving manager was released too: {removed}"
            );
        }
    }

    /// Asks a session for its clipboard the way the compositor does, into a read of `limit` bytes.
    fn requested(
        session: &mut OverlaySession<Feature>,
        format: &CStr,
        limit: usize,
    ) -> ClipboardTransfer {
        let (read, write) = ClipboardRead::new(limit).unwrap();
        // SAFETY: a valid session pointer, a null proxy that is only compared, and a descriptor
        // given away as the protocol does.
        unsafe {
            super::data_source_send::<Feature>(
                (session as *mut OverlaySession<Feature>).cast::<c_void>(),
                ptr::null_mut(),
                format.as_ptr(),
                write.into_raw_fd(),
            )
        };
        ClipboardTransfer {
            generation: 0,
            read,
            kind: TransferKind::Format,
        }
    }

    #[test]
    fn what_one_session_offers_another_fetches_whole_through_a_real_pipe() {
        use crate::platform::timer::{POLLIN, POLLOUT};
        // More than a pipe holds, so both ends have to take turns.
        let list: Vec<u8> = (0..300_000_u32).map(|byte| byte as u8).collect();
        let mut from = OverlaySession::with_optional_control(Feature::default(), None);
        from.clipboard_source = Some(ClipboardSource {
            proxy: ptr::null_mut(),
            content: ClipboardContent::default().with(c"text/uri-list", list.clone()),
            offered: true,
        });
        let turns = |from: &mut OverlaySession<Feature>, limit| {
            let mut to = OverlaySession::with_optional_control(Feature::default(), None);
            to.clipboard_read = Some(requested(from, c"text/uri-list", limit));
            for _ in 0..1000 {
                if let Some(fd) = from.clipboard_writes.first().map(|write| write.fd()) {
                    from.handle_clipboard_writes(&[fd], &[0], &[POLLOUT]);
                }
                to.handle_clipboard_read_ready(POLLIN);
                if to.clipboard_read.is_none() {
                    break;
                }
            }
            std::mem::take(&mut to.feature.fetched)
        };
        assert_eq!(turns(&mut from, CONTENT_LIMIT), [Some(list)]);
        assert!(from.clipboard_writes.is_empty());
        assert_eq!(turns(&mut from, 1000), [None], "all of it or none");
        from.clipboard_writes.clear();

        requested(&mut from, c"image/png", 10);
        assert!(from.clipboard_writes.is_empty(), "never offered");
    }

    #[test]
    fn a_fetch_outlives_the_keyboard_leaving_and_text_for_a_field_does_not() {
        for text in [true, false] {
            let mut session = OverlaySession::with_optional_control(Feature::default(), None);
            let (read, _write) = ClipboardRead::new(CLIPBOARD_LIMIT).unwrap();
            session.clipboard_read = Some(ClipboardTransfer {
                generation: 0,
                read,
                kind: if text {
                    TransferKind::Text
                } else {
                    TransferKind::Format
                },
            });
            session.handle_input(SessionInputEvent::KeyboardUnfocused);
            assert_eq!(session.clipboard_read.is_none(), text);
        }
    }

    #[test]
    fn a_feature_hears_when_its_files_leave_the_clipboard_and_not_when_it_replaces_them() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        let cancel = |session: &mut OverlaySession<Feature>| {
            // SAFETY: a valid session pointer and a null proxy, which is only compared.
            unsafe {
                super::data_source_cancelled::<Feature>(
                    (session as *mut OverlaySession<Feature>).cast::<c_void>(),
                    ptr::null_mut(),
                )
            };
        };
        let source = |offered| ClipboardSource {
            proxy: ptr::null_mut(),
            content: ClipboardContent::default(),
            offered,
        };
        session.clipboard_source = Some(source(true));
        cancel(&mut session);
        assert_eq!(session.feature.changes, [(false, false)]);

        // Text copied out of a field was never the feature's to lose.
        session.clipboard_source = Some(source(false));
        cancel(&mut session);
        assert_eq!(session.feature.changes.len(), 1);

        session.clipboard_source = Some(source(true));
        session.clipboard_changed();
        assert_eq!(session.feature.changes[1], (true, false));
    }

    #[test]
    fn cancelled_sources_are_removed_before_they_can_be_reused() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        session.clipboard_source = Some(ClipboardSource {
            proxy: ptr::null_mut(),
            content: ClipboardContent::default().with_text(*b"active"),
            offered: false,
        });
        assert!(
            session
                .take_cancelled_clipboard_source(ptr::null_mut())
                .is_some()
        );
        assert!(session.clipboard_source.is_none());

        session.retired_clipboard_sources.push(ClipboardSource {
            proxy: ptr::null_mut(),
            content: ClipboardContent::default().with_text(*b"retired"),
            offered: false,
        });
        assert!(
            session
                .take_cancelled_clipboard_source(ptr::null_mut())
                .is_some()
        );
        assert!(session.retired_clipboard_sources.is_empty());
    }

    #[test]
    fn a_drop_is_read_to_its_end_whatever_happens_to_the_window_meanwhile() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        let mut from = OverlaySession::with_optional_control(Feature::default(), None);
        from.drag.source = Some(ClipboardSource {
            proxy: ptr::null_mut(),
            content: ClipboardContent::default().with(c"text/uri-list", *b"file:///a"),
            offered: false,
        });
        let mut transfer = requested(&mut from, c"text/uri-list", CONTENT_LIMIT);
        transfer.kind = TransferKind::Drop;
        session.clipboard_read = Some(transfer);
        // The compositor says it left as soon as it was let go, and a question opens.
        let data = (&mut session as *mut OverlaySession<Feature>).cast::<c_void>();
        // SAFETY: a valid session pointer and no proxies.
        unsafe { super::drag::leave::<Feature>(data, ptr::null_mut()) };
        session.feature.paste_generation += 1;
        session.handle_input(SessionInputEvent::KeyboardUnfocused);
        assert_eq!(session.feature.left, 0);

        let fd = from.clipboard_writes[0].fd();
        from.handle_clipboard_writes(&[fd], &[0], &[crate::platform::timer::POLLOUT]);
        session.handle_clipboard_read_ready(crate::platform::timer::POLLIN);
        assert_eq!(session.feature.dropped, [Some(b"file:///a".to_vec())]);
        assert!(session.clipboard_read.is_none());
    }

    #[test]
    fn a_drag_that_cannot_start_or_is_over_is_told_once() {
        let mut session = OverlaySession::with_optional_control(Feature::default(), None);
        let content = || ClipboardContent::default().with_text(*b"a");
        // No press is held, so there is nothing to drag from.
        session.start_drag(content());
        assert_eq!(session.feature.ended, 1);
        session.drag.source = Some(ClipboardSource {
            proxy: ptr::null_mut(),
            content: content(),
            offered: false,
        });
        assert!(session.end_drag_source(ptr::null_mut()));
        assert_eq!(session.feature.ended, 2);
        assert!(!session.end_drag_source(ptr::null_mut()));
        assert_eq!(session.feature.ended, 2);
    }
}
